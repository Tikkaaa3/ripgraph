//! Swift and Kotlin files with a syntax error: the error costs only the statement it is in.
//!
//! The grammars are behind the languages, and one line they cannot read (`is X if y ->`) often
//! costs the types around it: their members then look like free functions. So the text is split
//! into its declarations, and each is parsed alone inside `class Name { .. }` of its types. One
//! that fails is split again, block by block, down to the statement that has the error. The file's
//! tree is made without these, and the nodes of their own trees go back in at the same place.

use std::ops::Range;
use tree_sitter::{Node, Tree};

/// Types in types, blocks in blocks, and texts in the `${ .. }` of texts. Deeper ones are left as
/// they are.
const MAX_DEPTH: usize = 24;

struct Type {
    /// `class Name`, without what may stand around it.
    name: Range<usize>,
    open: usize,
    close: usize,
}

struct Declaration {
    at: Range<usize>,
    /// The types around it, the outer one first.
    types: Vec<usize>,
}

/// A statement or declaration with an error, and its own tree.
pub(crate) struct Broken {
    at: Range<usize>,
    tree: Tree,
}

impl Broken {
    /// Where its nodes belong in the file's tree.
    pub(crate) fn host<'t>(&self, root: Node<'t>) -> Node<'t> {
        root.descendant_for_byte_range(self.at.start, self.at.end).unwrap_or(root)
    }

    /// The largest nodes of its text, without what it was parsed in.
    pub(crate) fn nodes(&self) -> Vec<Node<'_>> {
        let mut out = Vec::new();
        let mut open = vec![self.tree.root_node()];
        while let Some(node) = open.pop() {
            if node.start_byte() >= self.at.start && node.end_byte() <= self.at.end {
                out.push(node);
            } else if node.start_byte() < self.at.end && node.end_byte() > self.at.start {
                open.extend(node.children(&mut node.walk()));
            }
        }
        out
    }
}

/// Parses a text, or only these parts of it, or what is new in it since a tree was made.
type Parse<'p> = &'p mut dyn FnMut(&[u8], &[Range<usize>], Option<&Tree>) -> Option<Tree>;

/// The tree of a file without the statements that have an error, and these. `tree` has the errors.
/// `None`: the text cannot be split.
pub(crate) fn read_apart(swift: bool, text: &str, mut tree: Tree, parse: Parse) -> Option<(Tree, Vec<Broken>)> {
    let mut scan = Scan::new(swift, text.as_bytes(), 0);
    scan.body(&mut Vec::new())?;
    let Scan { types, found, .. } = scan;
    let mut file = File::new(swift, text, parse);
    for Declaration { at, types: around } in found {
        if is_read(&tree, &at) {
            continue;
        }
        let before = around.iter().map(|&t| &types[t]).flat_map(|t| [t.name.clone(), t.open..t.open + 1]).collect();
        let after = around.iter().rev().map(|&t| types[t].close..types[t].close + 1).collect();
        let around = Around { before, after };
        let alone = file.parse(&around, &at)?;
        if alone.root_node().has_error() {
            file.split(at, alone, &around, 0)?;
        }
    }
    if !file.broken.is_empty() {
        let left_out: Vec<Range<usize>> = file.broken.iter().map(|b| b.at.clone()).collect();
        tree = file.parse_rest(tree, &left_out)?;
    }
    if tree.root_node().has_error() {
        // A type whose head cannot be read keeps its name and its members.
        let mut bodies = std::collections::HashSet::new();
        let mut open = vec![tree.root_node()];
        while let Some(node) = open.pop() {
            if node.kind().ends_with("_body") {
                bodies.insert(node.start_byte());
            }
            open.extend(node.named_children(&mut node.walk()));
        }
        let heads: Vec<Range<usize>> =
            types.iter().filter(|t| !bodies.contains(&t.open)).map(|t| t.name.end..t.open).collect();
        if !heads.is_empty() {
            heads.iter().for_each(|head| blank(&mut file.rest[head.clone()]));
            tree = file.parse_rest(tree, &heads)?;
        }
    }
    if !swift {
        tree = file.leave_out(misread_annotations(text, &tree), tree)?;
    }
    Some((tree, file.broken))
}

/// The tree of a Kotlin file without these annotations, and their nodes.
pub(crate) fn read_without(text: &str, tree: Tree, annotations: Vec<Range<usize>>, parse: Parse) -> Option<(Tree, Vec<Broken>)> {
    let mut file = File::new(false, text, parse);
    let tree = file.leave_out(annotations, tree)?;
    Some((tree, file.broken))
}

/// Annotations that make the Kotlin grammar read what follows as an expression: `actual class Text`
/// after a line `@Test` looks like `a shl b`, and the class would have no name.
pub(crate) fn misread_annotations(text: &str, tree: &Tree) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    for keyword in ["class ", "interface ", "object ", "fun "] {
        for at in memchr::memmem::find_iter(text.as_bytes(), keyword) {
            let line = text[..at].rfind('\n').map_or(0, |n| n + 1);
            let above = text[..line].trim_end().lines().next_back().unwrap_or("").trim_start();
            if !text[line..at].contains('@') && !above.starts_with(['@', ')']) {
                continue;
            }
            let mut node = tree.root_node().descendant_for_byte_range(at, at + keyword.len() - 1);
            if node.is_none_or(|n| n.kind() != "identifier" || n.start_byte() != at) {
                continue;
            }
            while node.is_some_and(|n| n.kind() != "annotated_expression") {
                node = node.and_then(|n| n.parent()).filter(|p| p.kind().ends_with("_expression"));
            }
            let Some(node) = node else { continue };
            let last = node.children(&mut node.walk()).filter(|c| c.kind() == "annotation").last();
            found.extend(last.map(|last| node.start_byte()..last.end_byte()));
        }
    }
    found.sort_by_key(|at| at.start);
    found.dedup();
    found
}

/// The tree has nodes without an error for all of this part, and not one text that goes over it.
fn is_read(tree: &Tree, at: &Range<usize>) -> bool {
    let Some(around) = tree.root_node().descendant_for_byte_range(at.start, at.end) else { return false };
    let mut cursor = around.walk();
    if cursor.goto_first_child_for_byte(at.start).is_none() {
        return false;
    }
    let mut any = false;
    loop {
        let node = cursor.node();
        if node.start_byte() >= at.end {
            return any;
        }
        if node.has_error() || node.start_byte() < at.start || node.end_byte() > at.end {
            return false;
        }
        // In a part with an error only a whole declaration is sure: its words can be nodes too.
        if around.is_error() && !node.is_extra() && (any || !node.kind().ends_with("_declaration")) {
            return false;
        }
        any |= node.is_named() && !node.is_extra();
        if !cursor.goto_next_sibling() {
            return any;
        }
    }
}

/// What is parsed with a part of the file: the heads of the types and blocks it is in, and their
/// ends.
struct Around {
    before: Vec<Range<usize>>,
    after: Vec<Range<usize>>,
}

struct File<'f> {
    swift: bool,
    text: &'f [u8],
    /// The text without what is broken.
    rest: Vec<u8>,
    parse: Parse<'f>,
    broken: Vec<Broken>,
    /// Bytes that may still be parsed.
    budget: usize,
}

impl<'f> File<'f> {
    fn new(swift: bool, text: &'f str, parse: Parse<'f>) -> Self {
        let text = text.as_bytes();
        File { swift, text, rest: text.to_vec(), parse, broken: Vec::new(), budget: text.len().saturating_mul(24) }
    }

    fn parse(&mut self, around: &Around, at: &Range<usize>) -> Option<Tree> {
        let parts = [&around.before[..], std::slice::from_ref(at), &around.after[..]].concat();
        self.budget = self.budget.saturating_sub(parts.iter().map(Range::len).sum());
        (self.parse)(&self.rest, &parts, None)
    }

    /// The tree of the file, from the one it had before these parts were left out.
    fn parse_rest(&mut self, mut tree: Tree, left_out: &[Range<usize>]) -> Option<Tree> {
        for part in left_out {
            let point = |at: usize| {
                let lines = self.text[..at].iter().filter(|b| **b == b'\n').count();
                tree_sitter::Point::new(lines, self.text[..at].iter().rev().take_while(|b| **b != b'\n').count())
            };
            tree.edit(&tree_sitter::InputEdit {
                start_byte: part.start,
                old_end_byte: part.end,
                new_end_byte: part.end,
                start_position: point(part.start),
                old_end_position: point(part.end),
                new_end_position: point(part.end),
            });
        }
        (self.parse)(&self.rest, &[], Some(&tree))
    }

    /// The tree without these parts, whose nodes in `tree` are kept.
    fn leave_out(&mut self, parts: Vec<Range<usize>>, tree: Tree) -> Option<Tree> {
        if parts.is_empty() {
            return Some(tree);
        }
        for at in &parts {
            blank(&mut self.rest[at.clone()]);
            self.broken.push(Broken { at: at.clone(), tree: tree.clone() });
        }
        self.parse_rest(tree, &parts)
    }

    /// Takes what has the error out of `at`, which `tree` could not read: the statement in its
    /// blocks, or all of it if the error is outside of them.
    fn split(&mut self, at: Range<usize>, tree: Tree, around: &Around, depth: usize) -> Option<()> {
        let blocks = Scan::new(self.swift, &self.text[..at.end], at.start).blocks()?;
        for block in &blocks {
            blank(&mut self.rest[block.clone()]);
        }
        if blocks.is_empty()
            || depth >= MAX_DEPTH
            || self.budget == 0
            || self.parse(around, &at)?.root_node().has_error()
        {
            blank(&mut self.rest[at.clone()]);
            self.broken.push(Broken { at, tree });
            return Some(());
        }
        for block in blocks {
            self.rest[block.clone()].copy_from_slice(&self.text[block.clone()]);
            let whole = self.parse(around, &at)?;
            if !whole.root_node().has_error() {
                continue;
            }
            let mut inner = Around { before: around.before.clone(), after: vec![block.end..at.end] };
            inner.before.push(at.start..block.start);
            inner.after.extend(around.after.iter().cloned());
            let known = self.broken.len();
            for part in Scan::new(self.swift, &self.text[..block.end], block.start).statements()? {
                let tree = self.parse(&inner, &part)?;
                if tree.root_node().has_error() {
                    self.split(part, tree, &inner, depth + 1)?;
                }
            }
            // The statements were not the right parts.
            if self.parse(around, &at)?.root_node().has_error() {
                self.broken.truncate(known);
                blank(&mut self.rest[block.clone()]);
                self.broken.push(Broken { at: block, tree: whole });
            }
        }
        Some(())
    }
}

fn blank(text: &mut [u8]) {
    text.iter_mut().filter(|b| !matches!(b, b'\n' | b'\r')).for_each(|b| *b = b' ');
}

#[derive(Clone, Copy, PartialEq)]
enum Word {
    Modifier,
    Type,
    Member,
    /// `import`, `case`: stands between declarations and is none.
    Line,
    Other,
}

struct Scan<'s> {
    text: &'s [u8],
    at: usize,
    swift: bool,
    depth: usize,
    types: Vec<Type>,
    found: Vec<Declaration>,
}

impl<'s> Scan<'s> {
    fn new(swift: bool, text: &'s [u8], at: usize) -> Self {
        Scan { text, at, swift, depth: 0, types: Vec::new(), found: Vec::new() }
    }

    /// The insides of the outer `{ .. }`, up to the end of the text.
    fn blocks(&mut self) -> Option<Vec<Range<usize>>> {
        let mut out = Vec::new();
        while let Some(b) = self.text.get(self.at) {
            match b {
                b'{' => {
                    let start = self.at + 1;
                    self.group()?;
                    if self.text[start..self.at - 1].iter().any(|b| !b.is_ascii_whitespace()) {
                        out.push(start..self.at - 1);
                    }
                }
                b'(' | b'[' | b')' | b']' => self.at += 1,
                _ => self.other()?,
            }
        }
        Some(out)
    }

    /// The statements of a block, up to the end of the text.
    fn statements(&mut self) -> Option<Vec<Range<usize>>> {
        let mut out: Vec<Range<usize>> = Vec::new();
        let mut start = self.next(self.at).0;
        // In a `switch`, everything up to the next `case` is one part.
        let cases = self.swift && self.is_word(start, &["case", "default"]);
        let mut fresh = false;
        // The last character, without comments. 0: nothing but comments and annotations so far.
        let mut last = 0;
        while let Some(&b) = self.text.get(self.at) {
            match b {
                b'\n' => {
                    self.at += 1;
                    fresh = true;
                }
                b' ' | b'\t' | b'\r' => self.at += 1,
                b'/' if self.is("//") || self.is("/*") => self.other()?,
                b'@' if last == 0 => self.modifier()?,
                _ => {
                    let goes_on = !fresh
                        || last == 0
                        || matches!(last, b'=' | b',' | b'+' | b'-' | b'*' | b'&' | b'|' | b'>' | b'<' | b':' | b'.' | b'?')
                        || matches!(b, b'.' | b'?' | b':' | b'&' | b'|' | b'=' | b'{' | b'+' | b'*' | b'/' | b'<' | b'>' | b',')
                        || self.is_word(self.at, &["else", "catch", "finally", "where", "get", "set", "as"])
                            && !self.text[self.next(self.word_end(self.at)).0..].starts_with(b"->")
                        || cases && !self.is_word(self.at, &["case", "default"]);
                    if !goes_on {
                        out.push(start..self.at);
                        start = self.at;
                    }
                    fresh = false;
                    last = b;
                    if b.is_ascii_alphanumeric() || b == b'_' {
                        self.at = self.word_end(self.at);
                    } else {
                        self.other()?;
                    }
                }
            }
        }
        if start < self.at {
            out.push(start..self.at);
        }
        Some(out)
    }

    fn is_word(&self, at: usize, words: &[&str]) -> bool {
        words.iter().any(|w| self.text[at..self.word_end(at)] == *w.as_bytes())
    }

    fn is(&self, what: &str) -> bool {
        self.text[self.at..].starts_with(what.as_bytes())
    }

    fn word_end(&self, from: usize) -> usize {
        let ends = |b: &u8| !(b.is_ascii_alphanumeric() || *b == b'_' || *b >= 0x80);
        self.text[from..].iter().position(ends).map_or(self.text.len(), |n| from + n)
    }

    /// The first character after spaces and lines.
    fn next(&self, from: usize) -> (usize, u8) {
        let at = self.text[from..].iter().position(|b| !b.is_ascii_whitespace()).map_or(self.text.len(), |n| from + n);
        (at, self.text.get(at).copied().unwrap_or(0))
    }

    /// What the word here means at the start of a line, and where it ends.
    fn word(&self) -> (Word, usize) {
        let end = self.word_end(self.at);
        let (next_at, next) = self.next(end);
        let named = next.is_ascii_alphabetic() || matches!(next, b'_' | b'`') || next >= 0x80;
        let word = &self.text[self.at..end];
        let kind = if self.swift {
            match word {
                b"class" if matches!(&self.text[next_at..self.word_end(next_at)], b"func" | b"var" | b"let" | b"subscript" | b"override" | b"final") => Word::Modifier,
                b"class" | b"struct" | b"enum" | b"actor" | b"protocol" | b"extension" if named => Word::Type,
                b"func" | b"var" | b"let" | b"typealias" | b"associatedtype" if named || word == b"func" || word == b"let" || word == b"var" => Word::Member,
                b"init" if matches!(next, b'(' | b'?' | b'!' | b'<') => Word::Member,
                b"subscript" if matches!(next, b'(' | b'<') => Word::Member,
                b"deinit" if next == b'{' => Word::Member,
                b"public" | b"private" | b"fileprivate" | b"internal" | b"open" | b"package" | b"final" | b"static" | b"override"
                | b"mutating" | b"nonmutating" | b"lazy" | b"weak" | b"unowned" | b"dynamic" | b"required" | b"convenience"
                | b"optional" | b"indirect" | b"nonisolated" | b"prefix" | b"postfix" | b"infix" | b"borrowing" | b"consuming"
                | b"distributed" => Word::Modifier,
                b"import" | b"case" => Word::Line,
                _ => Word::Other,
            }
        } else {
            match word {
                b"fun" if self.text[next_at..self.word_end(next_at)] == *b"interface" => Word::Modifier,
                b"class" | b"interface" | b"object" if named => Word::Type,
                b"fun" | b"val" | b"var" => Word::Member,
                b"typealias" if named => Word::Member,
                b"init" if next == b'{' => Word::Member,
                b"constructor" if next == b'(' => Word::Member,
                b"public" | b"private" | b"internal" | b"protected" | b"open" | b"abstract" | b"final" | b"override" | b"lateinit"
                | b"suspend" | b"inline" | b"operator" | b"infix" | b"tailrec" | b"external" | b"const" | b"data" | b"sealed"
                | b"enum" | b"annotation" | b"value" | b"inner" | b"companion" | b"expect" | b"actual" => Word::Modifier,
                b"import" | b"package" => Word::Line,
                _ => Word::Other,
            }
        };
        (kind, end)
    }

    /// Steps over an annotation or a modifier with what is in its brackets (`private(set)`).
    fn modifier(&mut self) -> Option<()> {
        self.at += 1;
        while self.text.get(self.at).is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':')) {
            self.at += 1;
        }
        if self.text.get(self.at).is_some_and(|b| matches!(b, b'(' | b'[')) {
            self.group()?;
        }
        Some(())
    }

    /// The declarations up to the `}` of this body, or the end of the file.
    fn body(&mut self, around: &mut Vec<usize>) -> Option<()> {
        // At the start of a line, only comments, annotations and modifiers since `lead`.
        let mut fresh = true;
        let mut lead: Option<usize> = None;
        let mut member: Option<usize> = None;
        let mut last_modifier = 0;
        loop {
            let at = self.at;
            let mut ends_member = None;
            match self.text.get(at) {
                None | Some(b'}') => {
                    if self.text.get(at).is_none() != around.is_empty() {
                        return None;
                    }
                    if let Some(start) = member {
                        self.found.push(Declaration { at: start..at, types: around.clone() });
                    }
                    return Some(());
                }
                Some(b'\n' | b';') => {
                    self.at += 1;
                    fresh = true;
                }
                Some(b' ' | b'\t' | b'\r') => self.at += 1,
                Some(b'/') if self.is("//") || self.is("/*") => {
                    if fresh {
                        lead.get_or_insert(at);
                    }
                    self.other()?;
                }
                Some(b'@') if fresh => {
                    lead.get_or_insert(at);
                    self.modifier()?;
                }
                Some(b'#') if fresh && (self.is("#if") || self.is("#else") || self.is("#end")) => {
                    ends_member = Some((at, None));
                    while self.text.get(self.at).is_some_and(|b| *b != b'\n') {
                        self.at += 1;
                    }
                }
                Some(b) if fresh && b.is_ascii_alphabetic() => {
                    let (word, end) = self.word();
                    let start = lead.unwrap_or(at);
                    let nameless = !self.swift && self.is("object") && self.text[last_modifier..at].starts_with(b"companion");
                    match word {
                        Word::Modifier => {
                            lead = Some(start);
                            last_modifier = at;
                            self.modifier()?;
                        }
                        Word::Member => {
                            ends_member = Some((start, Some(start)));
                            self.at = end;
                        }
                        Word::Line => {
                            ends_member = Some((start, None));
                            self.at = end;
                        }
                        _ if word == Word::Type || nameless => {
                            if let Some(member) = member.take() {
                                self.found.push(Declaration { at: member..start, types: around.clone() });
                            }
                            self.at = end;
                            self.type_from(if nameless { last_modifier } else { at }, around)?;
                            lead = None;
                        }
                        _ => {
                            self.at = end;
                            fresh = false;
                            lead = None;
                        }
                    }
                }
                Some(_) => {
                    self.other()?;
                    fresh = false;
                    lead = None;
                }
            }
            if let Some((end, next)) = ends_member {
                if let Some(start) = member {
                    self.found.push(Declaration { at: start..end, types: around.clone() });
                }
                member = next;
                fresh = false;
                lead = None;
            }
        }
    }

    /// A type, from behind its `class`: its name, its head and its members.
    fn type_from(&mut self, keyword: usize, around: &mut Vec<usize>) -> Option<()> {
        let mut name_end = self.at;
        let (name, first) = self.next(self.at);
        if first == b'`' {
            self.at = name;
            self.other()?;
            name_end = self.at;
        } else if first != b'{' && first != b':' {
            name_end = self.word_end(name);
            while self.swift && self.text.get(name_end) == Some(&b'.') {
                name_end = self.word_end(name_end + 1);
            }
            self.at = name_end;
        }
        let mut fresh = false;
        loop {
            match self.text.get(self.at) {
                None | Some(b'}' | b';') => return Some(()),
                Some(b'\n') => {
                    self.at += 1;
                    fresh = true;
                }
                Some(b' ' | b'\t' | b'\r') => self.at += 1,
                Some(b'{') => break,
                Some(b) if fresh && (*b == b'@' || *b == b'#' || b.is_ascii_alphabetic()) => {
                    if self.starts_declaration()? {
                        return Some(());
                    }
                    self.at += 1;
                    self.at = self.word_end(self.at);
                    fresh = false;
                }
                Some(b'/') if self.is("//") || self.is("/*") => self.other()?,
                Some(_) => {
                    self.other()?;
                    fresh = false;
                }
            }
        }
        if self.depth >= MAX_DEPTH {
            return None;
        }
        let open = self.at;
        self.at += 1;
        around.push(self.types.len());
        self.types.push(Type { name: keyword..name_end, open, close: open });
        self.depth += 1;
        self.body(around)?;
        self.depth -= 1;
        let this = around.pop()?;
        self.types[this].close = self.at;
        self.at += 1;
        Some(())
    }

    /// The type before has no body: what stands here is the next declaration. Not the constructor
    /// of its head (`class A` / `internal constructor(`).
    fn starts_declaration(&mut self) -> Option<bool> {
        let start = self.at;
        let is_next = loop {
            match self.text.get(self.at) {
                Some(b' ' | b'\t' | b'\r' | b'\n') => self.at += 1,
                Some(b'/') if self.is("//") || self.is("/*") => self.other()?,
                Some(b'@') => self.modifier()?,
                Some(b'#') => break true,
                Some(b) if b.is_ascii_alphabetic() => match self.word().0 {
                    Word::Modifier => self.modifier()?,
                    Word::Member => break !self.is("constructor"),
                    Word::Type | Word::Line => break true,
                    Word::Other => break self.is("object"),
                },
                _ => break false,
            }
        };
        self.at = start;
        Some(is_next)
    }

    /// Steps over brackets and all in them.
    fn group(&mut self) -> Option<()> {
        let mut open = Vec::new();
        loop {
            match *self.text.get(self.at)? {
                b'(' => open.push(b')'),
                b'[' => open.push(b']'),
                b'{' => open.push(b'}'),
                b @ (b')' | b']' | b'}') => {
                    if open.pop()? != b {
                        return None;
                    }
                }
                _ => {
                    self.other()?;
                    continue;
                }
            }
            self.at += 1;
            if open.is_empty() {
                return Some(());
            }
        }
    }

    /// Steps over a comment, a text, a name in backticks, brackets or one character. `None`: it
    /// has no end.
    fn other(&mut self) -> Option<()> {
        match self.text[self.at] {
            b'(' | b'[' | b'{' => return self.group(),
            b')' | b']' | b'}' => return None,
            b'/' if self.is("//") => {
                while self.text.get(self.at).is_some_and(|b| *b != b'\n') {
                    self.at += 1;
                }
                return Some(());
            }
            b'/' if self.is("/*") => {
                let mut depth = 0;
                loop {
                    if self.at >= self.text.len() {
                        return None;
                    } else if self.is("/*") {
                        depth += 1;
                        self.at += 2;
                    } else if self.is("*/") {
                        depth -= 1;
                        self.at += 2;
                        if depth == 0 {
                            return Some(());
                        }
                    } else {
                        self.at += 1;
                    }
                }
            }
            b'"' => return self.string(0),
            b'#' if self.swift => {
                let hashes = self.text[self.at..].iter().take_while(|b| **b == b'#').count();
                if self.text.get(self.at + hashes) == Some(&b'"') {
                    self.at += hashes;
                    return self.string(hashes);
                }
            }
            b'`' => {
                let end = self.text[self.at + 1..].iter().position(|b| matches!(b, b'`' | b'\n'))?;
                self.at += end + 1;
                if self.text[self.at] != b'`' {
                    return None;
                }
            }
            // `'{'`, `'\''`, `'\u0041'`
            b'\'' if !self.swift => {
                let from = if self.text.get(self.at + 1) == Some(&b'\\') { self.at + 3 } else { self.at + 1 };
                let len = self.text.get(from..)?.iter().take(8).position(|b| *b == b'\'')?;
                self.at = from + len;
            }
            _ => {}
        }
        self.at += 1;
        Some(())
    }

    /// Steps over a text, from its first quote. `hashes`: `#"` in Swift.
    fn string(&mut self, hashes: usize) -> Option<()> {
        // `$$"{ $a }"` in Kotlin: only `$${` starts a value.
        let dollars = self.text[..self.at].iter().rev().take_while(|b| **b == b'$').count().max(1);
        let long = self.is("\"\"\"");
        let quotes = if long { 3 } else { 1 };
        self.at += quotes;
        loop {
            match *self.text.get(self.at)? {
                b'"' if !long || self.is("\"\"\"") => {
                    let end = self.at + quotes;
                    if self.text[end..].iter().take(hashes).filter(|b| **b == b'#').count() < hashes {
                        self.at += 1;
                        continue;
                    }
                    self.at = end + hashes;
                    // The text may end with quotes of its own: `""""`.
                    while long && !self.swift && self.text.get(self.at) == Some(&b'"') {
                        self.at += 1;
                    }
                    return Some(());
                }
                b'\n' if !long => return None,
                b'\\' if self.swift => {
                    let end = self.at + 1 + hashes;
                    if self.text.get(self.at + 1..end).is_some_and(|h| h.iter().all(|b| *b == b'#')) {
                        self.at = end;
                        if self.text.get(end) == Some(&b'(') {
                            self.value()?;
                            continue;
                        }
                        // `\` and a Windows line end
                        if self.is("\r\n") {
                            continue;
                        }
                    }
                    self.at += 1;
                }
                b'\\' if !long => self.at += 2,
                b'$' if !self.swift => {
                    let run = self.text[self.at..].iter().take_while(|b| **b == b'$').count();
                    self.at += run;
                    if run >= dollars && self.text.get(self.at) == Some(&b'{') {
                        self.value()?;
                    }
                }
                _ => self.at += 1,
            }
        }
    }

    /// The code in a text.
    fn value(&mut self) -> Option<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        self.group()?;
        self.depth -= 1;
        Some(())
    }
}
