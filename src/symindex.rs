//! Compact read-only symbol indexes for the resolver.
//!
//! The resolver looks symbols up by id, by `(file, name)`, by name, by `(type, method)` and so
//! on. As `HashMap<Key, Vec<&ResolverSymbol>>` every group costs a key copy, a `Vec` header and a
//! separate heap block (at least 4 pointers), and every bucket is sized for the key and the `Vec`.
//! Here a hash bucket holds one `u32` (a group number); the key is read back from the group's
//! first symbol, groups are ranges of one shared pointer array, and lookups return the same
//! slices and references as before, in the same insertion order.

use crate::model::{FastMap as HashMap, StrCc as _};
use crate::store::ResolverSymbol;
use hashbrown::HashTable;
use std::hash::{BuildHasher, Hash};

type Sym<'a> = &'a ResolverSymbol;

#[inline]
fn hash_of<K: Hash + ?Sized>(k: &K) -> u64 {
    crate::model::FastBuildHasher::default().hash_one(k)
}

/// Symbols grouped by a derived key, each group in insertion order.
struct Groups<'a> {
    table: HashTable<u32>,
    /// `starts[g]..starts[g + 1]` is group `g` in `items`.
    starts: Vec<u32>,
    items: Vec<Sym<'a>>,
}

impl<'a> Groups<'a> {
    fn build<K: Hash + Eq>(syms: impl Iterator<Item = Sym<'a>>, key: impl Fn(Sym<'a>) -> K) -> Self {
        let mut table: HashTable<u32> = HashTable::new();
        // Each group's hash and first symbol. Growing and shrinking the table reuse the stored
        // hash instead of reading the key back through the symbol and hashing it again.
        let mut firsts: Vec<(u64, Sym<'a>)> = Vec::new();
        let mut counts: Vec<u32> = Vec::new();
        let mut order: Vec<(u32, Sym<'a>)> = Vec::new();
        for s in syms {
            let k = key(s);
            let hash = hash_of(&k);
            let g = match table.find(hash, |&g| {
                let (h, first) = firsts[g as usize];
                h == hash && key(first) == k
            }) {
                Some(&g) => g,
                None => {
                    let g = firsts.len() as u32;
                    firsts.push((hash, s));
                    counts.push(0);
                    table.insert_unique(hash, g, |&g| firsts[g as usize].0);
                    g
                }
            };
            counts[g as usize] += 1;
            order.push((g, s));
        }
        table.shrink_to_fit(|&g| firsts[g as usize].0);
        drop(firsts);
        let mut starts = Vec::with_capacity(counts.len() + 1);
        let mut at = 0u32;
        for c in &mut counts {
            starts.push(at);
            at += *c;
            // `counts` becomes each group's fill cursor.
            *c = at - *c;
        }
        starts.push(at);
        let mut items: Vec<Sym<'a>> = match order.first() {
            Some(&(_, s)) => vec![s; order.len()],
            None => Vec::new(),
        };
        for (g, s) in order {
            let cursor = &mut counts[g as usize];
            items[*cursor as usize] = s;
            *cursor += 1;
        }
        Groups { table, starts, items }
    }

    #[inline]
    fn find(&self, hash: u64, eq: impl Fn(Sym<'a>) -> bool) -> Option<&[Sym<'a>]> {
        let &g = self
            .table
            .find(hash, |&g| eq(self.items[self.starts[g as usize] as usize]))?;
        Some(&self.items[self.starts[g as usize] as usize..self.starts[g as usize + 1] as usize])
    }
}

/// One symbol per key; a later insert replaces the earlier one unless the caller keeps it.
struct Unique<'a> {
    table: HashTable<u32>,
    items: Vec<Sym<'a>>,
}

impl<'a> Unique<'a> {
    fn with_capacity(n: usize) -> Self {
        Unique { table: HashTable::with_capacity(n), items: Vec::with_capacity(n) }
    }

    /// Insert `s` under `hash`/`eq`, or replace the current entry when `replace(current)` is true.
    #[inline]
    fn upsert(
        &mut self,
        s: Sym<'a>,
        hash: u64,
        eq: impl Fn(Sym<'a>) -> bool,
        rehash: impl Fn(Sym<'a>) -> u64,
        replace: impl FnOnce(Sym<'a>) -> bool,
    ) {
        let items = &mut self.items;
        match self.table.find(hash, |&i| eq(items[i as usize])) {
            Some(&i) => {
                if replace(items[i as usize]) {
                    items[i as usize] = s;
                }
            }
            None => {
                let i = items.len() as u32;
                items.push(s);
                self.table.insert_unique(hash, i, |&i| rehash(items[i as usize]));
            }
        }
    }

    #[inline]
    fn find(&self, hash: u64, eq: impl Fn(Sym<'a>) -> bool) -> Option<&Sym<'a>> {
        let &i = self.table.find(hash, |&i| eq(self.items[i as usize]))?;
        Some(&self.items[i as usize])
    }

    fn shrink_to_fit(&mut self, rehash: impl Fn(Sym<'a>) -> u64) {
        let items = &self.items;
        self.table.shrink_to_fit(|&i| rehash(items[i as usize]));
        self.items.shrink_to_fit();
    }
}

/// `(owner short name, member name)` of a qualified name such as `pkg.Owner.method` or
/// `Owner::method`, as the type-method index keys it.
pub(crate) fn type_method_key(qualified_name: &str) -> Option<(&str, &str)> {
    let (owner, meth) = qualified_name
        .rsplit_once_cc()
        .or_else(|| qualified_name.rsplit_once('.'))?;
    let owner_short = owner
        .rsplit_cc()
        .next()
        .unwrap_or(owner)
        .rsplit('.')
        .next()
        .unwrap_or(owner);
    Some((owner_short, meth))
}

/// Symbols by `name`.
pub(crate) struct SymsByName<'a>(Groups<'a>);

impl<'a> SymsByName<'a> {
    pub(crate) fn build(syms: impl Iterator<Item = Sym<'a>>) -> Self {
        SymsByName(Groups::build(syms, |s| s.name()))
    }
    #[inline]
    pub(crate) fn get(&self, name: &str) -> Option<&[Sym<'a>]> {
        self.0.find(hash_of(&name), |s| s.name() == name)
    }
    #[inline]
    pub(crate) fn contains_key(&self, name: &str) -> bool {
        self.get(name).is_some()
    }
}

/// Symbols by `(file_id, name)`.
pub(crate) struct SymsByFileName<'a>(Groups<'a>);

impl<'a> SymsByFileName<'a> {
    pub(crate) fn build(syms: impl Iterator<Item = Sym<'a>>) -> Self {
        SymsByFileName(Groups::build(syms, |s| (s.file_id, s.name())))
    }
    #[inline]
    pub(crate) fn get(&self, key: &(i64, &str)) -> Option<&[Sym<'a>]> {
        self.0.find(hash_of(key), |s| s.file_id == key.0 && s.name() == key.1)
    }
    #[inline]
    pub(crate) fn contains_key(&self, key: &(i64, &str)) -> bool {
        self.get(key).is_some()
    }
}

fn plain_key<'k>(aliases: &HashMap<&'k str, &'k str>, (ty, name): (&'k str, &'k str)) -> (&'k str, &'k str) {
    let of = if aliases.is_empty() { None } else { aliases.get(ty) };
    (of.copied().unwrap_or(ty), name)
}

/// Symbols by [`type_method_key`] of their qualified name; symbols without one are skipped.
/// Other names of a type (`typealias`) stand for the type.
pub(crate) struct SymsByTypeMethod<'a>(Groups<'a>, HashMap<&'a str, &'a str>);

impl<'a> SymsByTypeMethod<'a> {
    pub(crate) fn build(syms: impl Iterator<Item = Sym<'a>>, aliases: HashMap<&'a str, &'a str>) -> Self {
        let groups = Groups::build(
            syms.filter(|s| type_method_key(&s.qualified_name()).is_some()),
            |s| type_method_key(&s.qualified_name()).map(|key| plain_key(&aliases, key)),
        );
        SymsByTypeMethod(groups, aliases)
    }
    #[inline]
    pub(crate) fn get(&self, key: &(&str, &str)) -> Option<&[Sym<'a>]> {
        // Keys are hashed as `Option<(&str, &str)>` at build time.
        let key = Some(plain_key(&self.1, *key));
        self.0.find(hash_of(&key), |s| type_method_key(&s.qualified_name()).map(|key| plain_key(&self.1, key)) == key)
    }
    #[inline]
    pub(crate) fn contains_key(&self, key: &(&str, &str)) -> bool {
        self.get(key).is_some()
    }
}

/// Symbols by `file_id`.
pub(crate) struct SymsByFile<'a>(Groups<'a>);

impl<'a> SymsByFile<'a> {
    pub(crate) fn build(syms: impl Iterator<Item = Sym<'a>>) -> Self {
        SymsByFile(Groups::build(syms, |s| s.file_id))
    }
    #[inline]
    pub(crate) fn get(&self, file_id: &i64) -> Option<&[Sym<'a>]> {
        self.0.find(hash_of(file_id), |s| s.file_id == *file_id)
    }
    #[inline]
    pub(crate) fn contains_key(&self, file_id: &i64) -> bool {
        self.get(file_id).is_some()
    }
}

/// One symbol per id.
pub(crate) struct SymById<'a>(Unique<'a>);

impl<'a> SymById<'a> {
    pub(crate) fn build(syms: impl ExactSizeIterator<Item = Sym<'a>>) -> Self {
        let mut u = Unique::with_capacity(syms.len());
        for s in syms {
            // Ids are unique; a repeat would replace, like `HashMap::insert`.
            u.upsert(s, hash_of(&s.id), |p| p.id == s.id, |p| hash_of(&p.id), |_| true);
        }
        SymById(u)
    }
    #[inline]
    pub(crate) fn get(&self, id: &i64) -> Option<&Sym<'a>> {
        self.0.find(hash_of(id), |s| s.id == *id)
    }
}

/// One symbol per `(file_id, qualified_name)`.
pub(crate) struct SymByFileQname<'a>(Unique<'a>);

impl<'a> SymByFileQname<'a> {
    pub(crate) fn with_capacity(n: usize) -> Self {
        SymByFileQname(Unique::with_capacity(n))
    }
    /// Insert `s`, or replace the current symbol for its key unless `keep(current)` is true.
    #[inline]
    pub(crate) fn insert_unless(&mut self, s: Sym<'a>, keep: impl FnOnce(Sym<'a>) -> bool) {
        let hash = hash_of(&(s.file_id, s.qualified_name()));
        self.0.upsert(
            s,
            hash,
            |p| p.file_id == s.file_id && p.qualified_name() == s.qualified_name(),
            |p| hash_of(&(p.file_id, p.qualified_name())),
            |cur| !keep(cur),
        );
    }
    pub(crate) fn shrink_to_fit(&mut self) {
        self.0.shrink_to_fit(|p| hash_of(&(p.file_id, p.qualified_name())));
    }
    #[inline]
    pub(crate) fn get(&self, key: &(i64, &str)) -> Option<&Sym<'a>> {
        self.0.find(hash_of(key), |s| s.file_id == key.0 && s.qualified_name() == key.1)
    }
}

/// One file's import bindings: local name -> (bound file id, original name).
///
/// Replaces a per-file `HashMap<String, (i64, Option<String>)>`, which cost a hash table plus two
/// heap strings per binding, with one sorted array and one string buffer per file.
#[derive(Default)]
pub(crate) struct ImportBinds {
    /// Sorted by key text.
    entries: Box<[BindEntry]>,
    text: Box<str>,
    /// Functions, by first and last line, that import a name of the file from another place.
    inside: Box<[((usize, usize), ImportBinds)]>,
}

#[derive(Clone, Copy)]
struct BindEntry {
    key: (u32, u32),
    fid: i64,
    /// `(start, len)` in `text`; `len == u32::MAX` means no original name.
    orig: (u32, u32),
}

impl ImportBinds {
    /// `more`: further bindings of names already in `map` (Java imports `Sets.filter` and
    /// `Collections2.filter` side by side, and the arguments choose).
    pub(crate) fn from_map<S: std::hash::BuildHasher>(
        map: std::collections::HashMap<String, (i64, Option<String>), S>,
        more: Vec<(String, i64)>,
    ) -> Self {
        let rows = map.into_iter().map(|(k, (fid, orig))| (k, fid, orig));
        Self::from_rows(rows.chain(more.into_iter().map(|(k, fid)| (k, fid, None))).collect())
    }

    fn from_rows(mut rows: Vec<(String, i64, Option<String>)>) -> Self {
        rows.sort_unstable();
        let mut text = String::with_capacity(
            rows.iter()
                .map(|(k, _, o)| k.len() + o.as_ref().filter(|o| *o != k).map_or(0, |o| o.len()))
                .sum(),
        );
        let mut push = |s: &str| {
            let start = text.len() as u32;
            text.push_str(s);
            (start, s.len() as u32)
        };
        let entries = rows
            .iter()
            .map(|(k, fid, orig)| {
                let key = push(k);
                let orig = match orig {
                    None => (0, u32::MAX),
                    Some(o) if o == k => key,
                    Some(o) => push(o),
                };
                BindEntry { key, fid: *fid, orig }
            })
            .collect();
        ImportBinds { entries, text: text.into_boxed_str(), inside: Box::default() }
    }

    pub(crate) fn with_functions(mut self, inside: Vec<((usize, usize), ImportBinds)>) -> Self {
        self.inside = inside.into_boxed_slice();
        self
    }

    pub(crate) fn functions(&self) -> &[((usize, usize), ImportBinds)] {
        &self.inside
    }

    #[inline]
    fn str_at(&self, (start, len): (u32, u32)) -> &str {
        &self.text[start as usize..start as usize + len as usize]
    }

    /// The bound file and original name of local `key`.
    pub(crate) fn get(&self, key: &str) -> Option<(i64, Option<&str>)> {
        let i = self
            .entries
            .binary_search_by(|e| self.str_at(e.key).cmp(key))
            .ok()?;
        let e = self.entries[i];
        let orig = (e.orig.1 != u32::MAX).then(|| self.str_at(e.orig));
        Some((e.fid, orig))
    }

    pub(crate) fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// Every file local `key` is bound to. Only Java binds a name more than once.
    pub(crate) fn files<'a>(&'a self, key: &'a str) -> impl Iterator<Item = i64> + 'a {
        let start = self.entries.partition_point(|e| self.str_at(e.key) < key);
        self.entries[start..].iter().take_while(move |e| self.str_at(e.key) == key).map(|e| e.fid)
    }

    /// Each binding as (bound file, name in that file).
    pub(crate) fn targets(&self) -> impl Iterator<Item = (i64, &str)> + '_ {
        self.entries.iter().map(|e| {
            let name = if e.orig.1 != u32::MAX { e.orig } else { e.key };
            (e.fid, self.str_at(name))
        })
    }

    fn iter(&self) -> impl Iterator<Item = (&str, Option<&str>)> + '_ {
        self.entries
            .iter()
            .map(|e| (self.str_at(e.key), (e.orig.1 != u32::MAX).then(|| self.str_at(e.orig))))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// One file's named re-exports: exported name -> (defining file id, original name). Same compact
/// layout as [`ImportBinds`], replacing a per-file `HashMap<String, (i64, String)>`.
#[derive(Default)]
pub(crate) struct BarrelBinds(ImportBinds);

impl BarrelBinds {
    pub(crate) fn from_map<S: std::hash::BuildHasher>(
        map: std::collections::HashMap<String, (i64, String), S>,
    ) -> Self {
        BarrelBinds(ImportBinds::from_rows(
            map.into_iter().map(|(k, (fid, orig))| (k, fid, Some(orig))).collect(),
        ))
    }

    /// The defining file and original name of exported `key`.
    #[inline]
    pub(crate) fn get(&self, key: &str) -> Option<(i64, &str)> {
        let (fid, orig) = self.0.get(key)?;
        Some((fid, orig.unwrap_or_default()))
    }
}
/// One file's set of names, as one sorted array of spans into one string buffer. Replaces a
/// per-file `HashSet<String>` (a hash table plus one heap string per name).
#[derive(Default)]
pub(crate) struct NameSet {
    /// Sorted by text.
    spans: Box<[(u32, u32)]>,
    text: Box<str>,
}

impl NameSet {
    pub(crate) fn from_set<S>(set: std::collections::HashSet<String, S>) -> Self {
        let mut names: Vec<String> = set.into_iter().collect();
        names.sort_unstable();
        let mut text = String::with_capacity(names.iter().map(String::len).sum());
        let spans = names
            .iter()
            .map(|n| {
                let start = text.len() as u32;
                text.push_str(n);
                (start, n.len() as u32)
            })
            .collect();
        NameSet { spans, text: text.into_boxed_str() }
    }

    #[inline]
    pub(crate) fn contains(&self, name: &str) -> bool {
        self.spans
            .binary_search_by(|&(start, len)| {
                self.text[start as usize..start as usize + len as usize].cmp(name)
            })
            .is_ok()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }
}
/// A string -> string map in the compact layout of [`ImportBinds`] (one sorted array and one
/// string buffer), replacing a `HashMap<String, String>`.
#[derive(Default)]
pub(crate) struct StrMap(ImportBinds);

impl StrMap {
    pub(crate) fn from_map<S>(map: std::collections::HashMap<String, String, S>) -> Self {
        StrMap(ImportBinds::from_rows(map.into_iter().map(|(k, v)| (k, 0, Some(v))).collect()))
    }

    #[inline]
    pub(crate) fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(|(_, v)| v.unwrap_or_default())
    }

    /// Entries in key order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, &str)> + '_ {
        self.0.iter().map(|(k, v)| (k, v.unwrap_or_default()))
    }
}
/// One import row as the resolver reads it: `(file id, raw module, imported name, alias, line)`.
pub(crate) type ImportRef<'a> = (i64, &'a str, Option<&'a str>, Option<&'a str>, usize);

/// Every import row of a resolve, with all their strings in one shared buffer.
///
/// Replaces `Vec<(i64, String, Option<String>, Option<String>, usize)>`: up to three heap strings
/// per import (Dify: 212k imports, ~430k blocks) that were allocated between the long-lived
/// symbol strings during load and freed after Layer 1, leaving the small-block heap full of holes.
#[derive(Default)]
pub(crate) struct RawImports {
    rows: Vec<RawImportRow>,
    text: String,
}

#[derive(Clone, Copy)]
struct RawImportRow {
    file_id: i64,
    line: usize,
    module: (u32, u32),
    /// `(start, len)` in `text`; `len == u32::MAX` means absent.
    name: (u32, u32),
    alias: (u32, u32),
}

const NO_SPAN: (u32, u32) = (0, u32::MAX);

impl RawImports {
    fn span(&mut self, s: &str) -> (u32, u32) {
        let start = u32::try_from(self.text.len()).expect("import text over 4 GiB");
        self.text.push_str(s);
        (start, s.len() as u32)
    }

    pub(crate) fn push(
        &mut self,
        file_id: i64,
        module: &str,
        name: Option<&str>,
        alias: Option<&str>,
        line: usize,
    ) {
        let module = self.span(module);
        let name = name.map_or(NO_SPAN, |s| self.span(s));
        let alias = alias.map_or(NO_SPAN, |s| self.span(s));
        self.rows.push(RawImportRow { file_id, line, module, name, alias });
    }

    pub(crate) fn from_rows(rows: Vec<(i64, String, Option<String>, Option<String>, usize)>) -> Self {
        let mut out = RawImports {
            rows: Vec::with_capacity(rows.len()),
            text: String::with_capacity(
                rows.iter()
                    .map(|r| r.1.len() + r.2.as_ref().map_or(0, String::len) + r.3.as_ref().map_or(0, String::len))
                    .sum(),
            ),
        };
        for (fid, module, name, alias, line) in rows {
            out.push(fid, &module, name.as_deref(), alias.as_deref(), line);
        }
        out
    }

    /// Makes room for exactly `rows` more rows and `text` more bytes of text, so a caller that
    /// appends many small parts grows the large buffers once instead of once per part.
    /// Room for `rows` more rows and `text` more bytes. Amortized: callers reserve once per chunk,
    /// and exact reservations would reallocate and copy the whole buffer every chunk.
    pub(crate) fn reserve(&mut self, rows: usize, text: usize) {
        self.rows.reserve(rows);
        self.text.reserve(text);
    }

    pub(crate) fn text_len(&self) -> usize {
        self.text.len()
    }

    /// Moves `other`'s rows to the end of `self`.
    pub(crate) fn append(&mut self, other: &mut RawImports) {
        let shift = u32::try_from(self.text.len()).expect("import text over 4 GiB");
        let shift_span = |(start, len): (u32, u32)| if len == u32::MAX { NO_SPAN } else { (start + shift, len) };
        self.text.push_str(&other.text);
        self.rows.extend(other.rows.iter().map(|r| RawImportRow {
            module: shift_span(r.module),
            name: shift_span(r.name),
            alias: shift_span(r.alias),
            ..*r
        }));
        *other = RawImports::default();
    }

    /// Stable sort of the rows by `key(file id)`.
    pub(crate) fn sort_by_file_key<K: Ord + Send>(&mut self, key: impl Fn(i64) -> K + Sync) {
        use rayon::slice::ParallelSliceMut;
        self.rows.par_sort_by_cached_key(|r| key(r.file_id));
    }

    pub(crate) fn shrink_to_fit(&mut self) {
        self.rows.shrink_to_fit();
        self.text.shrink_to_fit();
    }

    pub(crate) fn len(&self) -> usize {
        self.rows.len()
    }

    #[inline]
    fn opt(&self, (start, len): (u32, u32)) -> Option<&str> {
        (len != u32::MAX).then(|| &self.text[start as usize..start as usize + len as usize])
    }

    #[inline]
    pub(crate) fn get(&self, i: usize) -> ImportRef<'_> {
        let r = &self.rows[i];
        let (ms, ml) = r.module;
        (
            r.file_id,
            &self.text[ms as usize..ms as usize + ml as usize],
            self.opt(r.name),
            self.opt(r.alias),
            r.line,
        )
    }

    pub(crate) fn iter(&self) -> impl ExactSizeIterator<Item = ImportRef<'_>> + '_ {
        (0..self.rows.len()).map(move |i| self.get(i))
    }
}