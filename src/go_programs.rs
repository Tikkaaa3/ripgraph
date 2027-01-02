//! Go: which code is in one program. A test is one with the packages that its folder imports, and so is a `package main`. What
//! only the tests of one folder have is never met by those of another.

use crate::graph::IdMap;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

/// The programs that have a file.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Part {
    /// All that import its package.
    Library,
    /// The one that starts in its folder.
    Main,
    /// The tests of its folder.
    Test,
}

#[derive(Default)]
struct Folder {
    /// What its files import, and what its tests import too.
    imports: [HashSet<u32>; 2],
    /// A bit for each folder that the program or the test of this one has.
    reach: OnceLock<Box<[u64]>>,
}

#[derive(Default)]
pub(crate) struct GoPrograms {
    files: IdMap<(u32, Part)>,
    folders: Vec<Folder>,
}

impl GoPrograms {
    /// `files` with their folders, and `imports`: a file and the folder of a package that it takes in.
    pub(crate) fn new<'a>(files: impl Iterator<Item = (i64, &'a str, Part)>, imports: impl Iterator<Item = (i64, &'a str)>) -> Self {
        let mut programs = Self::default();
        let mut numbers: HashMap<&str, u32> = HashMap::new();
        for (file, folder, part) in files {
            let next = numbers.len() as u32;
            programs.files.insert(file, (*numbers.entry(folder).or_insert(next), part));
        }
        programs.folders.resize_with(numbers.len(), Folder::default);
        for (file, folder) in imports {
            if let (Some(&(of, part)), Some(&folder)) = (programs.files.get(&file), numbers.get(folder)) {
                programs.folders[of as usize].imports[usize::from(part == Part::Test)].insert(folder);
            }
        }
        programs
    }

    /// The tests of a program have all of it, so they stand for both.
    fn reach(&self, folder: u32) -> &[u64] {
        self.folders[folder as usize].reach.get_or_init(|| {
            let mut reach = vec![0u64; self.folders.len().div_ceil(64)];
            let of_tests = self.folders[folder as usize].imports[1].iter().copied();
            let mut next: Vec<u32> = of_tests.chain([folder]).collect();
            while let Some(folder) = next.pop() {
                let (at, bit) = (folder as usize / 64, 1 << (folder % 64));
                if reach[at] & bit == 0 {
                    reach[at] |= bit;
                    next.extend(&self.folders[folder as usize].imports[0]);
                }
            }
            reach.into()
        })
    }

    /// Whether each program that has the one file can have the other.
    fn has(&self, (folder, part): (u32, Part), (other, other_part): (u32, Part)) -> bool {
        match part {
            Part::Library => true,
            _ if folder == other => true,
            _ => other_part == Part::Library && self.reach(folder)[other as usize / 64] >> (other % 64) & 1 == 1,
        }
    }

    /// Whether one program can have both files.
    pub(crate) fn has_both(&self, one: i64, other: i64) -> bool {
        match (self.files.get(&one), self.files.get(&other)) {
            (Some(&one), Some(&other)) => self.has(one, other) && self.has(other, one),
            _ => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_of_one_program() {
        use Part::*;
        let files = [
            (1, "store", Library),
            (2, "store", Test),
            (3, "agent", Library),
            (4, "agent", Test),
            (5, "cmd", Main),
            (6, "cmd", Test),
            (7, "mock", Library),
            (8, "other", Main),
        ];
        // The program has the store, and its tests also the mock. All that have the store have what it imports.
        let imports = [(5, "store"), (6, "mock"), (1, "base"), (2, "store"), (4, "store"), (3, "store")];
        let programs = GoPrograms::new(files.into_iter().chain([(9, "base", Library)]), imports.into_iter());
        for (one, other, expected) in [
            (1, 3, true),
            (1, 2, true),
            (2, 3, false),
            (2, 4, false),
            (4, 1, true),
            (4, 9, true),
            (5, 9, true),
            (5, 3, false),
            (5, 7, true),
            (6, 7, true),
            (5, 6, true),
            (1, 5, true),
            (3, 5, false),
            (5, 8, false),
            (8, 7, false),
            (7, 6, true),
            (1, 99, true),
        ] {
            assert_eq!((programs.has_both(one, other), programs.has_both(other, one)), (expected, expected), "{one} {other}");
        }
    }
}
