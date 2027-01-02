//! How the resolver left each call of a file: one byte per call, in the order of the file's call
//! blob. The links say what a call reaches; this says why it has none, or why they may not be all.

/// First byte of a stored list. Never the marker of a packed blob.
const FORMAT_VERSION: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum CallResult {
    /// Nothing is known. Also a call of a file without a stored list.
    Unknown = 0,
    /// The links are the answer.
    Linked = 1,
    /// Linked by name alone, or one of several that fit.
    Guessed = 2,
    /// Linked, but more overrides fit than are linked.
    Capped = 3,
    /// Proven to leave the repo: an import, a package or a type of a library.
    Outside = 4,
    /// The type of the receiver names nothing in the repo, but that type is a guess.
    OutsideGuess = 5,
    /// The class of the receiver is known and has no such member. It has a base outside the repo.
    LibraryMember = 6,
    /// The class of the receiver is declared, all its bases are known, and none has such a member.
    NoMember = 7,
    /// Calls a local variable or a parameter.
    LocalValue = 8,
    /// The type of the receiver is not known.
    NoType = 9,
    /// The receiver's type is known by name only: no class, or several, fit it. In Go a value of a type that is not known.
    UnclearType = 10,
    /// A bare name, and nothing of that name is visible to the caller.
    NotVisible = 11,
    /// A reference the parser stores beside the calls (a type, a value, a property).
    Reference = 12,
    /// The class of the receiver is known and may have such a member, but not which one: overloads,
    /// a function in a field, an abstract member.
    MemberUnclear = 13,
    /// In the body of a C macro: the places that name the macro make the call.
    InMacro = 14,
    /// Linked, and it can also reach what only a test hands to it, or the function that makes the call in another object.
    LeftOut = 15,
}

impl CallResult {
    pub fn from_code(code: u8) -> Self {
        use CallResult::*;
        [
            Unknown, Linked, Guessed, Capped, Outside, OutsideGuess, LibraryMember, NoMember, LocalValue,
            NoType, UnclearType, NotVisible, Reference, MemberUnclear, InMacro, LeftOut,
        ]
        .get(code as usize)
        .copied()
        .unwrap_or(Unknown)
    }
}

/// The results of one file while it is resolved, and then as stored.
pub(crate) struct CallResults(Vec<u8>);

impl CallResults {
    pub(crate) fn new() -> Self {
        CallResults(vec![FORMAT_VERSION])
    }

    /// Starts the next call.
    pub(crate) fn next(&mut self) {
        self.0.push(CallResult::Unknown as u8);
    }

    /// The result of the call started last.
    pub(crate) fn set(&mut self, result: CallResult) {
        if let [_, .., last] = self.0.as_mut_slice() {
            *last = result as u8;
        }
    }

    /// The result of call `index` of the file.
    pub(crate) fn set_at(&mut self, index: usize, result: CallResult) {
        self.0[index + 1] = result as u8;
    }

    pub(crate) fn last(&self) -> CallResult {
        if self.0.len() > 1 { CallResult::from_code(self.0[self.0.len() - 1]) } else { CallResult::Linked }
    }

    pub(crate) fn into_blob(self) -> Vec<u8> {
        self.0
    }
}

/// The result of call `index` in a stored list.
pub fn at(blob: &[u8], index: usize) -> CallResult {
    match blob.first() {
        Some(&FORMAT_VERSION) => CallResult::from_code(blob.get(index + 1).copied().unwrap_or(0)),
        _ => CallResult::Unknown,
    }
}

#[test]
fn stored_results_come_back() {
    let mut results = CallResults::new();
    results.set(CallResult::Outside);
    for code in 0..17 {
        results.next();
        results.set(CallResult::from_code(code));
    }
    let blob = results.into_blob();
    for code in 0..16 {
        assert_eq!(at(&blob, code) as usize, code);
    }
    assert_eq!(at(&blob, 16), CallResult::Unknown);
    assert_eq!(at(&blob, 99), CallResult::Unknown);
    assert_eq!(at(&[], 0), CallResult::Unknown);
}
