use super::{resblob, GraphStore};
use crate::model::{Language, StrCc};
use anyhow::Result;
use rusqlite::OptionalExtension;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(crate) struct SyncInputs {
    symbols: HashMap<String, Vec<Definition>>,
    receiver_types: HashMap<String, Vec<(i64, String, String)>>,
    /// The types that C and C++ `using` and `typedef` names stand for.
    aliases: HashMap<String, Vec<(i64, String)>>,
    /// The default arguments that C++ prototypes give, by the name of the function, and the functions that TypeScript
    /// objects have for a declared type, by the name of the member.
    defaults: HashMap<String, Vec<(i64, String, String)>>,
    /// What Rust iterators give, and smart pointers point to, by their name.
    items: HashMap<String, Vec<(i64, String)>>,
    routes: HashSet<(i64, String)>,
    supertypes: Vec<(String, String)>,
    /// What each file with such a class imports: the base has the meaning that this gives its name.
    imports: HashMap<String, Vec<(i64, Vec<String>)>>,
    go_files: HashMap<i64, GoFile>,
    go_modules: crate::resolver::GoModules,
}

/// What decides which programs have a Go file.
struct GoFile {
    path: String,
    is_main: bool,
    imports: HashSet<String>,
}

#[derive(PartialEq)]
struct Definition {
    file: i64,
    qualified_name: String,
    kind: String,
    signature: String,
    exported: bool,
    test: bool,
    module: bool,
    language: Language,
}

fn changed_keys<T: PartialEq>(a: &HashMap<String, T>, b: &HashMap<String, T>) -> Vec<String> {
    let mut keys: Vec<_> = a
        .keys()
        .chain(b.keys())
        .filter(|k| a.get(*k) != b.get(*k))
        .cloned()
        .collect();
    keys.sort_unstable();
    keys.dedup();
    keys
}

fn last_segment(name: &str) -> &str {
    name.rsplit(|c: char| matches!(c, ':' | '.' | '\\')).next().unwrap_or(name)
}

/// Every name reached from `start` over `steps`, `start` itself only if a step leads back to it.
fn reach<'p>(start: &HashSet<String>, steps: impl Iterator<Item = (&'p String, &'p String)>) -> HashSet<String> {
    let start = start.iter().map(String::as_str).collect();
    walk(start, &by_start(steps)).into_iter().map(str::to_owned).collect()
}

fn by_start<'p>(steps: impl Iterator<Item = (&'p String, &'p String)>) -> HashMap<&'p str, Vec<&'p str>> {
    let mut next: HashMap<&str, Vec<&str>> = HashMap::new();
    for (from, to) in steps {
        next.entry(from).or_default().push(to);
    }
    next
}

fn walk<'p>(mut open: Vec<&'p str>, next: &HashMap<&'p str, Vec<&'p str>>) -> HashSet<&'p str> {
    let mut seen = HashSet::new();
    while let Some(name) = open.pop() {
        for &to in next.get(name).into_iter().flatten() {
            if seen.insert(to) {
                open.push(to);
            }
        }
    }
    seen
}

fn names_any(text: &str, names: &HashSet<String>) -> bool {
    !names.is_empty() && text.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|word| names.contains(word))
}

impl GraphStore {
    // Keep ownership, multiplicity and declaration order. A set of bare signatures
    // loses changes such as moving the same method between two implementations.
    pub(crate) fn sync_inputs(&self, fids: &[i64]) -> Result<SyncInputs> {
        let mut inputs = SyncInputs::default();
        let mut symbols = self.conn.prepare(
            "SELECT s.name, s.qualified_name, s.kind, s.signature, s.exported, s.is_test, f.is_module, f.language
             FROM symbols s JOIN files f ON f.id=s.file_id WHERE s.file_id=?1 ORDER BY s.id")?;
        let mut resolver_input = match self.has_resolver_inputs()? {
            true => Some(self.conn.prepare("SELECT blob FROM resolver_inputs WHERE file_id=?1")?),
            false => None,
        };
        let mut literals = self.conn.prepare(
            "SELECT DISTINCT value FROM literals JOIN files ON files.id=literals.file_id
             WHERE file_id=?1 AND files.is_test=0",
        )?;
        let mut imports = self.conn.prepare("SELECT raw_module FROM imports WHERE file_id=?1")?;
        let mut go_path = self.conn.prepare("SELECT path FROM files WHERE id=?1 AND language='go'")?;
        let mut ids = fids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        for file in ids {
            if let Some(path) = go_path.query_row([file], |r| r.get(0)).optional()? {
                let imports = imports.query_map([file], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                inputs.go_files.insert(file, GoFile { path, is_main: false, imports });
            }
            // Go: for which build the file is, which decides who can call what it declares.
            let mut build = String::new();
            let blob: Option<Option<Vec<u8>>> =
                resolver_input.as_mut().map(|q| q.query_row([file], |r| r.get(0)).optional()).transpose()?;
            if let Some(blob) = blob.flatten() {
                let decoded = resblob::decode(file, 0, &blob, resblob::ImportRows::None)?;
                for f in &decoded.fn_returns {
                    let entry = (file, f.qualified_name().to_owned(), f.return_type().to_owned());
                    inputs.receiver_types.entry(f.name().to_owned()).or_default().push(entry);
                }
                for (_, owner, field, ty) in decoded.field_types {
                    if owner == crate::parser::GO_BUILD {
                        build = ty;
                        continue;
                    }
                    if owner == crate::parser::GO_MAIN {
                        inputs.go_files.entry(file).and_modify(|f| f.is_main = true);
                        continue;
                    }
                    if field == "=" {
                        inputs.aliases.entry(last_segment(&owner).to_owned()).or_default().push((file, ty));
                        continue;
                    }
                    if field == crate::parser::CPP_DEFAULTS {
                        inputs.defaults.entry(last_segment(&owner).to_owned()).or_default().push((file, owner, ty));
                        continue;
                    }
                    if let Some(member) = field.strip_prefix(crate::parser::TS_MEMBER_OF) {
                        // An import gives the type its meaning.
                        let from = imports.query_map([file], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
                        let ty = format!("{ty} {}", from.join(" "));
                        inputs.defaults.entry(member.to_owned()).or_default().push((file, owner, ty));
                        continue;
                    }
                    if matches!(field.as_str(), crate::parser::RUST_ITEM | crate::parser::RUST_DEREF) {
                        inputs.items.entry(last_segment(&owner).to_owned()).or_default().push((file, ty));
                        continue;
                    }
                    let field = field.trim_start_lit(crate::parser::CPP_CLASS_LIKE_FIELD).trim_start_lit(crate::parser::RETURNED).trim_start_lit(crate::parser::RUST_OWN).to_owned();
                    inputs.receiver_types.entry(field).or_default().push((file, owner, ty));
                }
                for (var, ty) in decoded.module_bindings {
                    let name = var.trim_end_matches("()").to_owned();
                    inputs.receiver_types.entry(name).or_default().push((file, var, ty));
                }
                if !decoded.supertypes.is_empty() {
                    let mut names = imports.query_map([file], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
                    names.sort_unstable();
                    for (_, class, _) in &decoded.supertypes {
                        inputs.imports.entry(last_segment(class).to_owned()).or_default().push((file, names.clone()));
                    }
                }
                for (_, class, base) in &decoded.supertypes {
                    inputs.supertypes.push((last_segment(class).to_owned(), last_segment(base).to_owned()));
                }
            }
            let mut rows = symbols.query([file])?;
            while let Some(row) = rows.next()? {
                let name: String = row.get(0)?;
                let def = Definition {
                    file,
                    qualified_name: row.get(1)?,
                    kind: row.get(2)?,
                    signature: row.get::<_, String>(3)? + &build,
                    exported: row.get(4)?,
                    test: row.get(5)?,
                    module: row.get(6)?,
                    language: Language::from_str(row.get_ref(7)?.as_str()?),
                };
                if crate::model::is_nested_sig(&def.signature) {
                    continue;
                }
                inputs.symbols.entry(name).or_default().push(def);
            }
            for value in literals.query_map([file], |row| row.get::<_, String>(0))? {
                inputs.routes.insert((file, value?));
            }
        }
        Ok(inputs)
    }

    pub(crate) fn extend_sync_scope(
        &self,
        old: &SyncInputs,
        new: &SyncInputs,
        affected: &mut HashSet<i64>,
    ) -> Result<usize> {
        let mut names = changed_keys(&old.symbols, &new.symbols);
        let changed_defs = || {
            names.iter().flat_map(|name| [old, new].into_iter().filter_map(move |i| i.symbols.get(name)).flatten())
        };
        let mut classes: HashSet<String> = changed_defs()
            .filter(|d| matches!(d.kind.as_str(), "class" | "struct" | "interface" | "trait" | "enum" | "module"))
            .map(|d| last_segment(&d.qualified_name).to_owned())
            .collect();
        // The classes with another base now, and those below them, inherit other members.
        let mut rebased: HashSet<String> = HashSet::new();
        for (a, b) in [(old, new), (new, old)] {
            let other: HashSet<_> = b.supertypes.iter().collect();
            rebased.extend(a.supertypes.iter().filter(|p| !other.contains(p)).map(|p| p.0.clone()));
        }
        classes.extend(rebased.iter().cloned());
        let reimported = changed_keys(&old.imports, &new.imports);
        classes.extend(reimported.iter().cloned());
        let mut interfaces = HashSet::new();
        // `for ig in ignore.parents()` names neither the iterator nor what it gives.
        classes.extend(changed_keys(&old.items, &new.items));
        // A constructor is called by the name of its type, or of a type that inherits it.
        let built: HashSet<String> = changed_defs()
            .filter_map(|d| d.qualified_name.rsplit_once_cc())
            .filter(|(_, name)| super::is_constructor_name(name))
            .map(|(owner, _)| last_segment(owner).to_owned())
            .collect();
        // C++ `X() : rng(seed)` builds the type of the field `rng`.
        let cpp_built: HashSet<String> = changed_defs()
            .filter(|d| d.language == Language::Cpp)
            .filter_map(|d| d.qualified_name.rsplit_once_cc())
            .filter(|(owner, name)| last_segment(owner) == *name)
            .map(|(_, name)| name.to_owned())
            .collect();
        let go_methods: HashSet<(String, String)> = changed_defs()
            .filter(|d| d.language == Language::Go && d.kind == "method")
            .filter_map(|d| d.qualified_name.rsplit_once_cc())
            .map(|(owner, name)| (owner.to_owned(), name.to_owned()))
            .collect();
        names.extend(changed_keys(&old.defaults, &new.defaults));
        // `using Input = A;`: another type of that name.
        let mut renamed: HashSet<String> = changed_keys(&old.aliases, &new.aliases).into_iter().collect();
        if [old, new].iter().any(|i| i.symbols.values().flatten().any(|d| d.language == Language::Go)) {
            affected.extend(self.file_ids_of_go_interfaces(go_methods, &renamed, &rebased, &old.supertypes)?);
        }
        if self.has_other_go_programs(old, new)? {
            let mut callers = self.conn.prepare(
                "SELECT DISTINCT e.src_file_id FROM symbols s JOIN files f ON f.id = s.file_id JOIN edges e ON e.dst_symbol_id = s.id
                 WHERE f.language = 'go' AND s.kind = 'method' AND s.signature NOT LIKE 'func %' AND e.kind = 0",
            )?;
            for file in callers.query_map([], |row| row.get(0))? {
                affected.insert(file?);
            }
        }
        classes.extend(renamed.iter().cloned());
        if !classes.is_empty() || !built.is_empty() {
            let aliases = self.cpp_aliases(old)?;
            // A name for a changed class is changed too, and one for that name.
            let names_for = || aliases.iter().map(|(alias, class)| (class, alias));
            classes.extend(reach(&classes, names_for()));
            renamed.extend(reach(&renamed, names_for()));
            let mut bases = self.supertype_pairs(&old.supertypes)?;
            bases.extend(aliases);
            let moved: HashSet<String> = rebased.iter().chain(&reimported).cloned().collect();
            interfaces = self.bare_interfaces(reach(&moved, bases.iter().map(|(class, base)| (class, base))))?;
            if !rebased.is_empty() {
                affected.extend(self.file_ids_of_classes_below(&rebased)?);
                // `self.on_open()` in a class can mean a member that the ones below it get from elsewhere.
                let above = reach(&rebased, bases.iter().map(|(class, base)| (class, base)));
                affected.extend(self.file_ids_of_open_classes(&above)?);
                rebased.extend(reach(&rebased, bases.iter().map(|(class, base)| (base, class))));
                affected.extend(self.file_ids_of_partial_classes(&rebased)?);
            }
            if !renamed.is_empty() {
                // `class Sub : public Input` has another base now, and what sees `Sub` other members.
                let below = self.file_ids_of_classes_below(&renamed)?;
                affected.extend(self.file_ids_including(below.clone())?);
                affected.extend(below);
                names.extend(renamed);
            }
            names.extend(reach(&built, bases.iter().map(|(class, base)| (base, class))));
            names.extend(built);
            names.sort_unstable();
            names.dedup();
            self.extend_override_callers(&classes, &bases, affected)?;
        }
        affected.extend(self.file_ids_referencing_names(&names)?);

        // A Kotlin `actual` declaration links to its `expect` one without naming a file.
        let mut actuals = self.conn.prepare(
            "SELECT file_id FROM symbols WHERE name=?1 COLLATE NOCASE AND signature LIKE '%actual %'",
        )?;
        for name in &names {
            let expected = |i: &SyncInputs| {
                i.symbols.get(name).is_some_and(|defs| defs.iter().any(|d| d.signature.contains("expect ")))
            };
            if expected(old) || expected(new) {
                for file in actuals.query_map([name], |r| r.get::<_, i64>(0))? {
                    affected.insert(file?);
                }
            }
        }

        // A heading with no previous outgoing edge can gain one when a name
        // becomes unambiguous. Match tokens with the resolver's exact rules.
        let mentions: HashSet<_> = names
            .iter()
            .filter(|name| {
                name.len() >= 6
                    && [old, new].iter().any(|inputs| {
                        inputs.symbols.get(*name).is_some_and(|defs| {
                            defs.iter().any(|d| d.exported && d.kind != "heading")
                        })
                    })
            })
            .map(String::as_str)
            .collect();
        if !mentions.is_empty() {
            let mut stmt = self
                .conn
                .prepare("SELECT file_id, name, doc FROM symbols WHERE kind='heading'")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let name = row.get_ref(1)?.as_str()?;
                let doc = row.get_ref(2)?.as_str()?;
                if crate::resolver::mention_tokens(name, doc).any(|s| mentions.contains(s)) {
                    affected.insert(row.get(0)?);
                }
            }
        }

        // A route crossing the fan-out cap changes links between two untouched
        // files. Recompute all peers, including ones left after a deletion.
        let mut changes = HashMap::<&str, isize>::new();
        for (_, value) in old.routes.difference(&new.routes) {
            *changes.entry(value).or_default() -= 1;
        }
        for (_, value) in new.routes.difference(&old.routes) {
            *changes.entry(value).or_default() += 1;
        }
        let mut peers = self.conn.prepare(
            "SELECT DISTINCT file_id FROM literals JOIN files ON files.id=file_id
             WHERE value=?1 AND files.is_test=0",
        )?;
        for (value, delta) in changes {
            if delta == 0 {
                continue;
            }
            let ids = peers
                .query_map([value], |row| row.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let now = ids.len() as isize;
            let cap = crate::resolver::MAX_ROUTE_FILES as isize;
            if (now > cap) != (now - delta > cap) {
                affected.extend(ids);
            }
        }

        // A changed global type hint can redirect x.method() even when neither
        // the method name nor any existing destination was edited. So can a class that comes or
        // goes: for a variable of that type, and for what a function or field of that type gives.
        let mut types = changed_keys(&old.receiver_types, &new.receiver_types);
        classes.extend(rebased);
        classes.extend(interfaces);
        if !cpp_built.is_empty() {
            types.extend(self.members_of_type(&cpp_built)?);
        }
        if !classes.is_empty() {
            types.extend(self.members_of_type(&classes)?);
            types.extend(classes.iter().cloned());
        }
        // `clone()` returns `this.copy()`, and `copy()` gives another type now.
        // `getFiles: App["getFiles"]` is a function that is another one now.
        let js_members = names.iter().filter(|name| [old, new].iter().any(|i| i.symbols.get(*name).is_some_and(|defs| defs.iter().any(|d| d.language.is_js() && d.kind == "method"))));
        let mut found: HashSet<String> = types.iter().chain(js_members).cloned().collect();
        for _ in 0..4 {
            if found.is_empty() {
                break;
            }
            let more = self.members_by_path(&found)?;
            found = more.into_iter().filter(|name| !types.contains(name)).collect();
            types.extend(found.iter().cloned());
        }
        if !types.is_empty() {
            let types: HashSet<_> = types.iter().map(String::as_str).collect();
            let mut stmt = self
                .conn
                .prepare("SELECT file_id, blob FROM file_calls WHERE n_calls>0")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let fid = row.get(0)?;
                if !affected.contains(&fid)
                    && crate::callblob::uses_receiver(&super::unpack_blob(row.get_ref(1)?.as_blob()?)?, &types)?
                {
                    affected.insert(fid);
                }
            }
            let hint_changed = |hint: &str| match hint.strip_prefix("@ret:").or_else(|| hint.strip_prefix("@field:")) {
                // Go: `store/Open` for `store.Open()`.
                Some(name) => types.contains(name.rsplit('/').next().unwrap_or(name)),
                None => {
                    names_any(hint, &classes)
                        // C++: `@made:12:GetTip`, `@of:12:block.header`, Swift: `@path:self.get()`, Go:
                        // `@go:Case.list.[]`, and any of them on some lines only.
                        || hint.contains('@')
                            && hint.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|name| types.contains(name))
                }
            };
            let mut stmt = self.conn.prepare("SELECT file_id, type_hint FROM bindings")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                if hint_changed(row.get_ref(1)?.as_str()?) {
                    affected.insert(row.get(0)?);
                }
            }
            let mut stmt = self
                .conn
                .prepare("SELECT file_id, blob FROM file_bindings")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let fid = row.get(0)?;
                if !affected.contains(&fid)
                    && super::bindblob::uses_hint(&super::unpack_blob(row.get_ref(1)?.as_blob()?)?, hint_changed)?
                {
                    affected.insert(fid);
                }
            }
        }
        Ok(names.len())
    }

    /// `(name, class)` for every C++ `using` and `typedef` and Swift `typealias` name and the classes in its type, those of
    /// `old` included.
    fn cpp_aliases(&self, old: &SyncInputs) -> Result<Vec<(String, String)>> {
        let mut out = Vec::new();
        let mut add = |alias: &str, ty: &str| {
            let words = ty.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|word| !matches!(*word, "" | "std"));
            out.extend(words.map(|class| (alias.to_owned(), class.to_owned())));
        };
        for (alias, types) in &old.aliases {
            types.iter().for_each(|(_, ty)| add(alias, ty));
        }
        if self.has_resolver_inputs()? {
            let mut stmt = self.conn.prepare(
                "SELECT r.blob FROM resolver_inputs r JOIN files f ON f.id=r.file_id WHERE f.language IN ('c','cpp','swift')",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                for (alias, ty) in resblob::aliases(row.get_ref(0)?.as_blob()?)? {
                    add(last_segment(&alias), &ty);
                }
            }
        }
        Ok(out)
    }

    /// The files with a class that has one of these names as its base, itself or through others.
    fn file_ids_of_classes_below(&self, names: &HashSet<String>) -> Result<Vec<i64>> {
        let mut stmt = self.conn.prepare("SELECT file_id, symbol_qname, supertype_name FROM supertypes")?;
        let rows = stmt.query_map([], |row| {
            let last = |name: String| last_segment(&name).to_owned();
            Ok((row.get(0)?, last(row.get(1)?), last(row.get(2)?)))
        })?;
        let rows = rows.collect::<rusqlite::Result<Vec<(i64, String, String)>>>()?;
        let below = reach(names, rows.iter().map(|(_, class, base)| (base, class)));
        let is_below = |base: &String| names.contains(base) || below.contains(base);
        Ok(rows.iter().filter(|(_, _, base)| is_below(base)).map(|(file, _, _)| *file).collect())
    }

    /// The files with a class of one of these names, in a language where a class can call members on
    /// itself that only a class below it has.
    fn file_ids_of_open_classes(&self, names: &HashSet<String>) -> Result<Vec<i64>> {
        let mut stmt = self.conn.prepare(
            "SELECT s.file_id FROM symbols s JOIN files f ON f.id = s.file_id
             WHERE s.name = ?1 COLLATE NOCASE AND s.kind IN ('class', 'trait', 'module', 'interface')
             AND f.language IN ('python', 'ruby', 'php', 'javascript', 'typescript', 'tsx')",
        )?;
        let mut out = Vec::new();
        for name in names {
            let ids = stmt.query_map([name], |r| r.get(0))?;
            out.extend(ids.collect::<rusqlite::Result<Vec<i64>>>()?);
        }
        Ok(out)
    }

    /// Those of the names that are an interface whose members are no symbols: a call on one leads to
    /// the classes below it, and no link tells which files have such a call.
    fn bare_interfaces(&self, mut names: HashSet<String>) -> Result<HashSet<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT 1 FROM symbols s JOIN files f ON f.id = s.file_id
             WHERE s.name = ?1 COLLATE NOCASE AND s.kind = 'interface' AND f.language IN ('typescript', 'tsx')",
        )?;
        let mut kept = HashSet::new();
        for name in names.drain() {
            if stmt.exists([&name])? {
                kept.insert(name);
            }
        }
        Ok(kept)
    }

    /// The files with a part of a C# `partial` class with one of these names.
    fn file_ids_of_partial_classes(&self, names: &HashSet<String>) -> Result<Vec<i64>> {
        let mut stmt = self.conn.prepare(
            "SELECT s.file_id FROM symbols s JOIN files f ON f.id = s.file_id
             WHERE s.name = ?1 COLLATE NOCASE AND s.signature LIKE '%partial %' AND f.language = 'csharp'",
        )?;
        let mut out = Vec::new();
        for name in names {
            let ids = stmt.query_map([name], |r| r.get(0))?;
            out.extend(ids.collect::<rusqlite::Result<Vec<i64>>>()?);
        }
        Ok(out)
    }

    /// `(class, base)` for every class, by last name, with the pairs in `old` added. A base known
    /// by an import alias gets a pair to its own name.
    fn supertype_pairs(&self, old: &[(String, String)]) -> Result<Vec<(String, String)>> {
        let mut pairs = old.to_vec();
        let mut stmt = self.conn.prepare("SELECT symbol_qname, supertype_name FROM supertypes")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let class = last_segment(row.get_ref(0)?.as_str()?);
            pairs.push((class.to_owned(), last_segment(row.get_ref(1)?.as_str()?).to_owned()));
        }
        let bases: HashSet<&str> = pairs.iter().map(|(_, base)| base.as_str()).collect();
        let mut aliases = Vec::new();
        let mut stmt =
            self.conn.prepare("SELECT alias, imported_name FROM imports WHERE alias IS NOT NULL AND imported_name IS NOT NULL")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let (alias, name) = (row.get_ref(0)?.as_str()?, row.get_ref(1)?.as_str()?);
            if alias != name && bases.contains(alias) {
                aliases.push((alias.to_owned(), name.to_owned()));
            }
        }
        pairs.extend(aliases);
        Ok(pairs)
    }

    /// Go: a type fits an interface by its methods, so with one more or less the calls of the others reach it too or no more.
    /// The files with such calls after a change of these methods (type and name), of what these aliases stand for, or of the
    /// types in these. By name, so each type stands for its namesakes too.
    fn file_ids_of_go_interfaces(
        &self,
        mut changed: HashSet<(String, String)>,
        aliases: &HashSet<String>,
        rebased: &HashSet<String>,
        old_bases: &[(String, String)],
    ) -> Result<HashSet<i64>> {
        let mut out = HashSet::new();
        if !aliases.is_empty() {
            let mut stmt = self.conn.prepare(
                "SELECT s.qualified_name, s.signature FROM symbols s JOIN files f ON f.id = s.file_id WHERE f.language = 'go' AND s.kind = 'method'",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let (method, signature) = (row.get_ref(0)?.as_str()?, row.get_ref(1)?.as_str()?);
                let named = method.rsplit_once_cc().filter(|_| names_any(signature, aliases));
                changed.extend(named.map(|(owner, name)| (owner.to_owned(), name.to_owned())));
            }
        }
        if changed.is_empty() && rebased.is_empty() {
            return Ok(out);
        }
        // The methods that the interfaces declare.
        let mut declared: HashMap<String, Vec<(i64, String)>> = HashMap::new();
        let mut stmt = self.conn.prepare(
            "SELECT s.qualified_name, s.id FROM symbols s JOIN files f ON f.id = s.file_id
             WHERE f.language = 'go' AND s.kind = 'method' AND s.signature NOT LIKE 'func %'",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            if let Some((interface, name)) = row.get_ref(0)?.as_str()?.rsplit_once_cc() {
                declared.entry(interface.to_owned()).or_default().push((row.get(1)?, name.to_owned()));
            }
        }
        let bases = self.supertype_pairs(old_bases)?;
        let (above, below) = (by_start(bases.iter().map(|(ty, base)| (ty, base))), by_start(bases.iter().map(|(ty, base)| (base, ty))));
        let with_above = |ty: &str| walk(vec![ty], &above).into_iter().map(str::to_owned).chain([ty.to_owned()]).collect::<Vec<_>>();
        let mut own = self.conn.prepare("SELECT name FROM symbols WHERE qualified_name COLLATE NOCASE BETWEEN ?1 || '::' AND ?1 || ':;' AND kind = 'method'")?;
        let mut methods_of = |ty: &str| -> Result<HashSet<String>> {
            let mut methods = HashSet::new();
            for ty in with_above(ty) {
                for name in own.query_map([ty], |row| row.get(0))? {
                    methods.insert(name?);
                }
            }
            Ok(methods)
        };
        let mut changed_names: HashSet<String> = changed.iter().map(|(_, name)| name.clone()).collect();
        for ty in rebased {
            changed_names.extend(methods_of(ty)?);
        }
        let changed_types: Vec<&str> = changed.iter().map(|(ty, _)| ty).chain(rebased).map(String::as_str).collect();
        let mut types = walk(changed_types.clone(), &below);
        types.extend(changed_types);
        // What each of these types has now or had before.
        let has = types.iter().map(|ty| Ok(&methods_of(ty)? | &changed_names)).collect::<Result<Vec<_>>>()?;
        let mut callers = self.conn.prepare("SELECT DISTINCT src_file_id FROM edges WHERE dst_symbol_id = ?1 AND kind = 0")?;
        for interface in declared.keys() {
            let needed: Vec<&(i64, String)> = with_above(interface).iter().filter_map(|i| declared.get(i)).flatten().collect();
            let fits = |has: &HashSet<String>| needed.iter().all(|(_, name)| has.contains(name));
            let may_change = needed.iter().any(|(_, name)| changed_names.contains(name)) && has.iter().any(fits);
            for (id, _) in needed.iter().filter(|_| may_change || types.contains(interface.as_str())) {
                for file in callers.query_map([id], |row| row.get(0))? {
                    out.insert(file?);
                }
            }
        }
        Ok(out)
    }

    /// Whether a Go program can have other packages now, which decides the types that a call on an interface meets.
    fn has_other_go_programs(&self, old: &SyncInputs, new: &SyncInputs) -> Result<bool> {
        use crate::open_calls::folder;
        if old.go_files.iter().any(|(id, file)| new.go_files.get(id).is_some_and(|f| f.is_main != file.is_main)) {
            return Ok(true);
        }
        let of_folders = |inputs: &SyncInputs| -> HashSet<(String, bool, Option<String>)> {
            let all = inputs.go_files.values().flat_map(|f| {
                let (of, is_test) = (folder(&f.path), f.path.ends_with("_test.go"));
                let imports = f.imports.iter().map(move |i| (of.to_owned(), is_test, Some(i.clone())));
                imports.chain([(of.to_owned(), false, None)])
            });
            all.collect()
        };
        let (before, now) = (of_folders(old), of_folders(new));
        if before == now {
            return Ok(false);
        }
        let mut others = self.conn.prepare("SELECT id, path FROM files WHERE language = 'go'")?;
        let others = others.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<Vec<(i64, String)>>>()?;
        let modules = &old.go_modules;
        let folders: HashSet<&str> = others.iter().map(|(_, path)| folder(path)).chain(before.iter().map(|b| b.0.as_str())).collect();
        let is_unchanged = |id: &i64| !new.go_files.contains_key(id);
        let mut has_import = self.conn.prepare("SELECT 1 FROM imports WHERE file_id = ?1 AND raw_module = ?2")?;
        for (of, is_test, import) in before.symmetric_difference(&now) {
            let in_folder = others.iter().filter(|(id, path)| is_unchanged(id) && folder(path) == of);
            let Some(import) = import else {
                // The first or the last file of a package.
                if in_folder.count() == 0 && !self.file_ids_importing_go(modules, &HashSet::from([of.clone()]))?.is_empty() {
                    return Ok(true);
                }
                continue;
            };
            if !modules.folders(of, import).any(|folder| folders.contains(&*folder)) {
                continue;
            }
            let mut has_it_still = false;
            for (id, _) in in_folder.filter(|(_, path)| path.ends_with("_test.go") == *is_test) {
                has_it_still |= has_import.exists((id, import))?;
            }
            if !has_it_still {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Functions that return one of these classes, and fields that hold one.
    fn members_of_type(&self, classes: &HashSet<String>) -> Result<HashSet<String>> {
        let mut out = HashSet::new();
        if !self.has_resolver_inputs()? {
            return Ok(out);
        }
        let mut stmt = self.conn.prepare("SELECT blob FROM resolver_inputs")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            out.extend(resblob::members_of_type(row.get_ref(0)?.as_blob()?, |t| names_any(t, classes))?);
        }
        Ok(out)
    }

    /// JS, Python: functions that return the member `names` of something: `return this.copy()`, and TypeScript fields with its
    /// type: `view: App["scene"]`.
    fn members_by_path(&self, names: &HashSet<String>) -> Result<HashSet<String>> {
        let mut out = HashSet::new();
        if !self.has_resolver_inputs()? {
            return Ok(out);
        }
        let mut stmt = self.conn.prepare(
            "SELECT r.blob FROM resolver_inputs r JOIN files f ON f.id=r.file_id WHERE f.language IN ('python','javascript','typescript','tsx')",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let is_path = |ty: &str| ty.starts_with(crate::parser::VALUE_PATH) && names_any(ty, names);
            let found = resblob::members_of_type(row.get_ref(0)?.as_blob()?, is_path)?;
            out.extend(found.into_iter().map(|name| name.trim_start_lit(crate::parser::RETURNED).to_owned()));
        }
        Ok(out)
    }

    /// A call on a base class also links to the overrides below it. When a class between the two
    /// comes, goes or changes, those links change although no file on either side did.
    /// `classes` changed. They are matched by name, so each stands for its namesakes too.
    fn extend_override_callers(
        &self,
        classes: &HashSet<String>,
        bases: &[(String, String)],
        affected: &mut HashSet<i64>,
    ) -> Result<()> {
        let mut subs = reach(classes, bases.iter().map(|(class, base)| (base, class)));
        let mut bases = reach(classes, bases.iter().map(|(class, base)| (class, base)));
        subs.extend(classes.iter().cloned());
        bases.extend(classes.iter().cloned());
        let mut methods = self.conn.prepare(
            "SELECT m.id, m.name, m.qualified_name FROM symbols c JOIN symbols m ON m.file_id=c.file_id
             WHERE c.name=?1 COLLATE NOCASE AND m.kind='method'",
        )?;
        let mut methods_of = |class: &str| -> Result<Vec<(i64, String)>> {
            let mut out = Vec::new();
            let mut rows = methods.query([class])?;
            while let Some(row) = rows.next()? {
                let owner = row.get_ref(2)?.as_str()?.rsplit_once_cc().map(|(o, _)| last_segment(o));
                if owner == Some(class) {
                    out.push((row.get(0)?, row.get(1)?));
                }
            }
            out.sort_unstable();
            out.dedup();
            Ok(out)
        };
        let mut overriding: HashSet<String> = HashSet::new();
        for class in &subs {
            overriding.extend(methods_of(class)?.into_iter().map(|(_, name)| name));
        }
        let calls_code = crate::model::EdgeKind::Calls.as_code();
        let mut callers = self.conn.prepare(&format!(
            "SELECT DISTINCT src_file_id FROM edges WHERE dst_symbol_id=?1 AND kind={calls_code}"
        ))?;
        for class in &bases {
            for (id, _) in methods_of(class)?.iter().filter(|(_, name)| overriding.contains(name)) {
                for file in callers.query_map([id], |r| r.get::<_, i64>(0))? {
                    affected.insert(file?);
                }
            }
        }
        Ok(())
    }

    /// The files whose imports may go through the package file (`__init__.py`, `index.ts`) of one of
    /// these folders, directly or through other package files. An import is matched on the
    /// folder's own name, or on `.` or Rust's `super` from inside the folder.
    fn file_ids_importing_packages(&self, mut dirs: HashSet<String>) -> Result<HashSet<i64>> {
        let mut stmt = self.conn.prepare(
            "SELECT i.file_id, f.path, i.raw_module FROM imports i JOIN files f ON f.id=i.file_id",
        )?;
        let mut out = HashSet::new();
        let mut seen = dirs.clone();
        while !dirs.is_empty() {
            let names: HashSet<&str> = dirs.iter().filter_map(|d| d.rsplit('/').next()).filter(|n| !n.is_empty()).collect();
            let mut next = HashSet::new();
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let file: i64 = row.get(0)?;
                let path = row.get_ref(1)?.as_str()?;
                let module = row.get_ref(2)?.as_str()?;
                let inside = || dirs.iter().any(|d| path.strip_prefix(d.as_str()).is_some_and(|p| d.is_empty() || p.starts_with('/')));
                if out.contains(&file)
                    || !(module.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-'))).any(|part| names.contains(part))
                        || ((module.starts_with('.') || relative_rust(module)) && inside()))
                {
                    continue;
                }
                out.insert(file);
                let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
                if is_package_file(name) && seen.insert(dir.to_owned()) {
                    next.insert(dir.to_owned());
                }
            }
            drop(rows);
            dirs = next;
        }
        Ok(out)
    }

    fn file_ids_importing(&self, fids: &[i64]) -> Result<HashSet<i64>> {
        let imports_code = crate::model::EdgeKind::Imports.as_code().to_string();
        let mut out = HashSet::new();
        for chunk in fids.chunks(400) {
            let mut stmt = self.conn.prepare(&format!(
                "SELECT DISTINCT e.src_file_id FROM edges e WHERE {} AND e.kind = {imports_code}",
                super::edges_into_files_of("e.", &super::numbered_ph(chunk.len()), &imports_code)
            ))?;
            for id in stmt.query_map(rusqlite::params_from_iter(chunk), |r| r.get::<_, i64>(0))? {
                out.insert(id?);
            }
        }
        Ok(out)
    }

    /// The files that include one of these C or C++ files, directly or through others: each sees the
    /// headers behind it.
    fn file_ids_including(&self, files: Vec<i64>) -> Result<HashSet<i64>> {
        let mut out = HashSet::new();
        let mut next = files;
        while !next.is_empty() {
            next = self.file_ids_importing(&next)?.into_iter().filter(|id| out.insert(*id)).collect();
        }
        Ok(out)
    }

    /// The files with an `#include` of a file of one of these names.
    fn file_ids_naming_headers(&self, names: &HashSet<String>) -> Result<Vec<i64>> {
        let mut stmt = self.conn.prepare("SELECT DISTINCT file_id, raw_module FROM imports")?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            if row.get_ref(1)?.as_str()?.rsplit(['/', '\\']).next().is_some_and(|name| names.contains(name)) {
                out.push(row.get(0)?);
            }
        }
        Ok(out)
    }

    /// The Go modules, as they were when the index was written.
    fn go_modules(&self, repo_root: &std::path::Path) -> Result<crate::resolver::GoModules> {
        let files: Vec<String> = self.get_meta("config_files")?.and_then(|files| serde_json::from_str(&files).ok()).unwrap_or_default();
        Ok(crate::resolver::GoModules::load(files.iter().map(|rel| (repo_root.join(rel), rel.as_str()))))
    }

    /// The Go files with an import that can mean one of these folders.
    fn file_ids_importing_go(&self, modules: &crate::resolver::GoModules, folders: &HashSet<String>) -> Result<HashSet<i64>> {
        let mut out = HashSet::new();
        let mut stmt = self.conn.prepare("SELECT i.file_id, f.path, i.raw_module FROM imports i JOIN files f ON f.id = i.file_id WHERE f.language = 'go'")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let of = crate::open_calls::folder(row.get_ref(1)?.as_str()?);
            if modules.folders(of, row.get_ref(2)?.as_str()?).any(|folder| folders.contains(&*folder)) {
                out.insert(row.get(0)?);
            }
        }
        Ok(out)
    }

    /// The files with an import of one of these packages: `pack`, `pack/part`.
    fn file_ids_importing_js(&self, packages: &HashSet<String>) -> Result<Vec<i64>> {
        let mut stmt = self.conn.prepare("SELECT DISTINCT file_id, raw_module FROM imports")?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let module = row.get_ref(1)?.as_str()?;
            if packages.iter().any(|name| module.strip_prefix(name.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))) {
                out.push(row.get(0)?);
            }
        }
        Ok(out)
    }

    /// The names that these files give functions and types.
    fn names_defined_in(&self, files: &[i64]) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare("SELECT DISTINCT name FROM symbols WHERE file_id=?1 AND exported=1")?;
        let mut out = Vec::new();
        for file in files {
            for name in stmt.query_map([file], |row| row.get(0))? {
                out.push(name?);
            }
        }
        Ok(out)
    }

    /// Whether the file imports what the stored one of that id does.
    fn same_imports(&self, id: i64, file: &crate::model::ParsedFile) -> Result<bool> {
        let mut stmt = self.conn.prepare_cached("SELECT raw_module FROM imports WHERE file_id=?1")?;
        let mut old = stmt.query_map([id], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut new: Vec<&str> = file.imports.iter().map(|import| import.raw_module.as_str()).collect();
        old.sort_unstable();
        new.sort_unstable();
        Ok(old == new)
    }

    // Traverse the old inheritance graph before symbol replacement cascades
    // delete its edges. UNION deduplicates cycles and diamonds.
    pub(crate) fn inherited_callers(&self, changed: &[i64]) -> Result<Vec<i64>> {
        if changed.is_empty() {
            return Ok(Vec::new());
        }
        let inherits_code = crate::model::EdgeKind::Inherits.as_code();
        // A base class is a symbol, so each step goes through the file's symbols
        // (edges are indexed by file only where the symbol id is NULL).
        let mut stmt = self.conn.prepare(&format!(
            "WITH RECURSIVE descendants(fid) AS (
                SELECT e.src_file_id FROM edges e WHERE e.kind={inherits_code} AND {}
                UNION
                SELECT e.src_file_id FROM descendants d
                JOIN symbols s ON s.file_id=d.fid
                JOIN edges e ON e.dst_symbol_id=s.id AND e.kind={inherits_code}
             ) SELECT fid FROM descendants",
            super::edges_into_files_of(
                "e.",
                &super::numbered_ph(changed.len()),
                &inherits_code.to_string()
            )
        ))?;
        let mut ids = stmt
            .query_map(rusqlite::params_from_iter(changed), |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        ids.extend(self.file_ids_pointing_to(&ids, &[])?);
        Ok(ids)
    }
}

// Capture dependencies before replacing symbols or deleting files. Sync and
// incremental index use the same rules, including the expansion limits.
pub(crate) struct ChangeSet {
    before: SyncInputs,
    importers: HashSet<i64>,
    matching: HashMap<i64, bool>,
    deleted: HashSet<i64>,
    stems: Vec<String>,
    packages: HashSet<String>,
    go_dirs: HashSet<String>,
    /// The names of new C and C++ files.
    headers: HashSet<String>,
    /// The JS packages with a new or removed source file.
    js_packages: HashSet<String>,
    /// C and C++ files that include other files than before.
    including: Vec<i64>,
    added: bool,
}

fn is_c_path(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| crate::model::Language::from_extension(ext).is_c())
}

/// Files that stand for their folder: an import names the folder, and what it finds there is
/// often defined in another file.
fn is_package_file(name: &str) -> bool {
    matches!(name, "__init__.py" | "index.ts" | "index.tsx" | "index.js" | "index.jsx" | "mod.rs" | "lib.rs")
}

fn js_manifest(repo_root: &std::path::Path, dir: &str) -> Option<serde_json::Value> {
    let text = std::fs::read_to_string(repo_root.join(dir).join("package.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// The folders above the JS file `rel` that stand for it: it is the `main` of their `package.json`.
fn folders_with_main(repo_root: &std::path::Path, rel: &str) -> Vec<String> {
    let stem = |path: &str| path.rsplit_once('.').filter(|(_, ext)| !ext.contains('/')).map_or(path, |(stem, _)| stem).to_owned();
    let file = stem(rel);
    let is_main = |dir: &str| {
        let mains = js_manifest(repo_root, dir).map(|manifest| crate::resolver::folder_mains(dir, &manifest));
        mains.into_iter().flatten().any(|main| stem(&main) == file || file.strip_suffix("/index") == Some(main.as_str()))
    };
    let above = rel.match_indices('/').map(|(at, _)| &rel[..at]);
    std::iter::once("").chain(above).filter(|dir| is_main(dir)).map(str::to_owned).collect()
}

/// The name of the JS package in a folder (`""` or `packages/pack/`).
fn js_package_name(repo_root: &std::path::Path, dir: &str) -> Option<String> {
    let manifest = js_manifest(repo_root, dir)?;
    Some(manifest.get("name")?.as_str()?.trim().to_owned()).filter(|name| !name.is_empty())
}

/// `super::x` and `crate::x` name no folder: the module file above the importing one answers.
fn relative_rust(module: &str) -> bool {
    matches!(module.split("::").next(), Some("super" | "crate" | "self"))
}

impl ChangeSet {
    pub(crate) fn capture(
        store: &GraphStore,
        repo_root: &std::path::Path,
        files: &[super::PreparedParsedFile],
        removed: &[String],
    ) -> Result<Option<Self>> {
        if !(1..=100).contains(&(files.len() + removed.len())) || !store.has_edges()? {
            return Ok(None);
        }
        let matching = store.matching_inputs(files)?;
        let mut changed = Vec::new();
        let mut barrels = Vec::new();
        let mut deleted = HashSet::new();
        let mut stems = Vec::new();
        let mut packages = HashSet::new();
        let mut go_dirs = HashSet::new();
        let mut go_packages = HashSet::new();
        let mut headers = HashSet::new();
        let mut js_sources = HashSet::new();
        // C and C++ files that go, or that include other files than before.
        let mut chains = Vec::new();
        let mut added = false;
        let mut find = store
            .conn
            .prepare_cached("SELECT id FROM files WHERE path=?1")?;
        for (rel, file) in files
            .iter()
            .map(|f| (&f.parsed.rel_path, Some(&f.parsed)))
            .chain(removed.iter().map(|p| (p, None)))
        {
            let removing = file.is_none();
            let id = find
                .query_row([rel], |row| row.get::<_, i64>(0))
                .optional()?;
            let (dir, name) = rel.rsplit_once('/').unwrap_or(("", rel));
            // Coming or going, it changes imports that have no link to the file itself.
            if is_package_file(name) && (removing || id.is_none()) {
                packages.insert(dir.to_owned());
            }
            // It may be the source that `import 'pack'` means: see `find_sources`.
            if removing || id.is_none() {
                let is_js = std::path::Path::new(rel).extension().and_then(|ext| ext.to_str()).is_some_and(|ext| ext.contains("js") || ext.contains("ts"));
                let sources = rel.match_indices("src/").filter(|(at, _)| is_js && (*at == 0 || rel.as_bytes()[at - 1] == b'/'));
                js_sources.extend(sources.map(|(at, _)| rel[..at].to_owned()));
                if is_js {
                    packages.extend(folders_with_main(repo_root, rel));
                }
            }
            if is_c_path(rel) {
                match (id, file) {
                    (Some(id), Some(file)) if store.same_imports(id, file)? => {}
                    (Some(id), _) => chains.push(id),
                    (None, _) => {
                        headers.insert(name.to_owned());
                    }
                }
            }
            if let Some(id) = id {
                if removing {
                    deleted.insert(id);
                } else if matching.contains_key(&id) {
                    continue;
                }
                changed.push(id);
                if is_package_file(name) {
                    barrels.push(id);
                }
            } else if !removing {
                added = true;
                if let Some(stem) = std::path::Path::new(rel)
                    .file_stem()
                    .and_then(|v| v.to_str())
                {
                    if !stem.is_empty() {
                        stems.push(stem.to_owned());
                    }
                }
            }
            if rel.ends_with(".go") {
                go_dirs.insert(dir.to_owned());
                if removing || id.is_none() {
                    go_packages.insert(dir.to_owned());
                }
            }
        }
        let mut importers: HashSet<_> = store
            .file_ids_pointing_to(&changed, &barrels)?
            .into_iter()
            .collect();
        importers.extend(store.inherited_callers(&changed)?);
        importers.extend(store.file_ids_including(chains.clone())?);
        chains.retain(|id| !deleted.contains(id));
        // A Go import links to every file of the package folder.
        let go_modules = if go_dirs.is_empty() { Default::default() } else { store.go_modules(repo_root)? };
        if !go_packages.is_empty() {
            importers.extend(store.file_ids_importing_go(&go_modules, &go_packages)?);
        }
        Ok(Some(Self {
            before: SyncInputs { go_modules, ..store.sync_inputs(&changed)? },
            importers,
            matching,
            deleted,
            stems,
            packages,
            go_dirs,
            headers,
            js_packages: js_sources.iter().filter_map(|dir| js_package_name(repo_root, dir)).collect(),
            including: chains,
            added,
        }))
    }

    pub(crate) fn membership_changed(&self) -> bool {
        self.added || !self.deleted.is_empty()
    }

    // None means full resolution. An empty scope is safe only when every
    // edited file also preserves the inputs for its own outgoing edges.
    pub(crate) fn targets(
        self,
        store: &GraphStore,
        files: &[super::PreparedParsedFile],
        timer: Option<&mut crate::StageTimer>,
    ) -> Result<Option<Vec<i64>>> {
        let paths: Vec<_> = files.iter().map(|f| f.parsed.rel_path.as_str()).collect();
        let ids = store.file_ids_for_paths(&paths)?;
        if ids.len() != files.len() {
            return Ok(None);
        }
        let unchanged =
            !self.membership_changed() && ids.iter().all(|id| self.matching.get(id) == Some(&true));
        let changed: Vec<_> = ids
            .iter()
            .copied()
            .filter(|id| !self.matching.contains_key(id))
            .collect();
        let mut affected = self.importers;
        if !unchanged {
            affected.extend(ids.iter().copied());
        }
        let delta_names = if changed.is_empty() && self.deleted.is_empty() {
            0
        } else {
            store.extend_sync_scope(&self.before, &store.sync_inputs(&changed)?, &mut affected)?
        };
        if !self.stems.is_empty() {
            affected.extend(store.file_ids_with_imports_matching_stems(&self.stems)?);
        }
        if !self.headers.is_empty() {
            affected.extend(store.file_ids_including(store.file_ids_naming_headers(&self.headers)?)?);
        }
        if !self.js_packages.is_empty() {
            affected.extend(store.file_ids_importing_js(&self.js_packages)?);
        }
        // A call sees `policy.cpp` through `policy.h` once that file includes it.
        affected.extend(store.file_ids_referencing_names(&store.names_defined_in(&self.including)?)?);
        if !self.packages.is_empty() {
            affected.extend(store.file_ids_importing_packages(self.packages)?);
        }
        if !self.go_dirs.is_empty() {
            affected.extend(store.go_file_ids_in_dirs(&self.go_dirs)?);
        }
        affected.retain(|fid| !self.deleted.contains(fid));
        let scoped = unchanged || (1..=1500).contains(&affected.len());
        if let Some(timer) = timer {
            timer.mark(
                "affected_set",
                &[
                    ("scoped", scoped as u128),
                    ("affected_files", affected.len() as u128),
                    ("changed_files", ids.len() as u128),
                    ("delta_names", delta_names as u128),
                    ("matching_interfaces", self.matching.len() as u128),
                ],
            );
        }
        if !scoped {
            return Ok(None);
        }
        let mut targets: Vec<_> = affected.into_iter().collect();
        targets.sort_unstable();
        Ok(Some(targets))
    }
}
