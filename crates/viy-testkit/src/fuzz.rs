//! Generated inputs for the recorded tests ([`crate::oracle`]): a seeded
//! splitmix64 generator and strings built from pieces chosen to hit the
//! edges of what is tested (quotes, operators and wrappers in shell
//! commands).
//!
//! The seed is fixed: rpctl's answers were recorded for the inputs it
//! gives, so another seed or case count would have none (kb d226).
//! proptest is not used: Codex does without it.

/// The seed the recordings were made with.
pub const SEED: u64 = 0x0005_eed0_f797;

/// A splitmix64 generator.
#[derive(Debug, Clone)]
pub struct Gen {
    state: u64,
}

impl Default for Gen {
    /// Seeded with [`SEED`].
    fn default() -> Self {
        Self::new(SEED)
    }
}

impl Gen {
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number in `0..n`; `n` must not be 0.
    pub fn below(&mut self, n: usize) -> usize {
        let n = u64::try_from(n).unwrap_or(u64::MAX);
        usize::try_from(self.next_u64() % n).unwrap_or(0)
    }

    /// One of `items`, which must not be empty.
    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }

    /// Up to `max_pieces` of `pieces`, concatenated.
    pub fn string(&mut self, pieces: &[&str], max_pieces: usize) -> String {
        let n = self.below(max_pieces + 1);
        (0..n).map(|_| *self.pick(pieces)).collect()
    }
}

/// Pieces for shell-ish commands: quotes, escapes, every punctuation and
/// comment character shlex knows, its four whitespace characters and near
/// misses, and words.
pub const SHELL_PIECES: &[&str] = &[
    " ", "  ", "\t", "\n", "\r", "\x0b", "\x1c", "\u{a0}", "\u{3000}", "'", "\"", "\\", "\\\"",
    "''", "\"\"", "&", "&&", "|", "||", ";", ";;", "(", ")", "<", ">", ">&", "2>", "#", "$", "$(",
    "`", "*", "?", "~", "=", "-", "--", ".", "/", "/tmp", "rm", "-rf", "git", "curl", "x.com", "a",
    "b1", "ы", "😀", "ß", "é",
];

#[cfg(test)]
#[path = "fuzz_tests.rs"]
mod tests;
