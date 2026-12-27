//! Compact bitset for precomputed signal flags.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BitSet {
    words: Vec<u64>,
    len: usize,
}

impl BitSet {
    pub fn new(len: usize) -> Self {
        Self {
            words: vec![0; len.div_ceil(64)],
            len,
        }
    }

    pub fn from_bools(flags: &[bool]) -> Self {
        let mut bs = Self::new(flags.len());
        for (i, &v) in flags.iter().enumerate() {
            if v {
                bs.set(i);
            }
        }
        bs
    }

    pub fn from_u8(flags: &[u8]) -> Self {
        let mut bs = Self::new(flags.len());
        for (i, &v) in flags.iter().enumerate() {
            if v != 0 {
                bs.set(i);
            }
        }
        bs
    }

    pub fn from_words(words: Vec<u64>, len: usize) -> Self {
        let mut w = words;
        w.resize(len.div_ceil(64), 0);
        let tail = len % 64;
        if tail != 0 {
            if let Some(last) = w.last_mut() {
                *last &= (1u64 << tail) - 1;
            }
        }
        Self { words: w, len }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn set(&mut self, i: usize) {
        debug_assert!(i < self.len);
        self.words[i >> 6] |= 1u64 << (i & 63);
    }

    #[inline]
    pub fn get(&self, i: usize) -> bool {
        if i >= self.len {
            return false;
        }
        (self.words[i >> 6] >> (i & 63)) & 1 != 0
    }

    /// Fast unchecked bit read used by the hot engine after length validation.
    #[inline(always)]
    pub(crate) fn get_fast(&self, i: usize) -> bool {
        debug_assert!(i < self.len);
        // Safety: callers validate signals.len() == n and iterate i < n; the
        // bitset words vector is non-empty whenever len > 0.
        unsafe { (*self.words.get_unchecked(i >> 6) >> (i & 63)) & 1 != 0 }
    }

    /// Number of set bits.
    pub fn count(&self) -> usize {
        self.words.iter().map(|w| w.count_ones() as usize).sum()
    }

    pub fn words(&self) -> &[u64] {
        &self.words
    }

    pub fn or_assign(&mut self, other: &BitSet) {
        debug_assert_eq!(self.len, other.len);
        for (a, b) in self.words.iter_mut().zip(other.words.iter()) {
            *a |= *b;
        }
    }

    pub fn and_assign(&mut self, other: &BitSet) {
        debug_assert_eq!(self.len, other.len);
        for (a, b) in self.words.iter_mut().zip(other.words.iter()) {
            *a &= *b;
        }
    }

    pub fn not(&self) -> BitSet {
        let mut words: Vec<u64> = self.words.iter().map(|w| !w).collect();
        let tail = self.len % 64;
        if tail != 0 {
            if let Some(last) = words.last_mut() {
                *last &= (1u64 << tail) - 1;
            }
        }
        BitSet {
            words,
            len: self.len,
        }
    }
}

/// Four precomputed signal bitsets for one symbol.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalBits {
    pub long_entry: BitSet,
    pub long_exit: BitSet,
    pub short_entry: BitSet,
    pub short_exit: BitSet,
}

impl SignalBits {
    pub fn new(len: usize) -> Self {
        Self {
            long_entry: BitSet::new(len),
            long_exit: BitSet::new(len),
            short_entry: BitSet::new(len),
            short_exit: BitSet::new(len),
        }
    }

    pub fn len(&self) -> usize {
        self.long_entry.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
