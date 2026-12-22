// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Two numbers that share `BYTES` bytes.

/// Two numbers in `BYTES` bytes (1 to 4).
///
/// `left` is stored in unary, as `left` ones and a zero, and `right` fills the remaining bits.
/// A larger `left` leaves fewer bits for `right`.
/// The code of a `left` never changes when other values are added, so a stored pair stays valid.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SplitPrecisionNumberPair<const BYTES: usize>([u8; BYTES]);

impl<const BYTES: usize> SplitPrecisionNumberPair<BYTES> {
    const BITS: u32 = {
        assert!(BYTES >= 1 && BYTES <= 4);
        core::mem::size_of::<Self>() as u32 * u8::BITS
    };

    /// The largest `right` that fits next to `left`, or `None` if `left` doesn't fit.
    pub const fn max_right(left: u32) -> Option<u32> {
        match (Self::BITS - 1).checked_sub(left) {
            Some(right_bits) => Some((1u32 << right_bits) - 1),
            None => None,
        }
    }

    /// Returns `None` if `left` or `right` doesn't fit.
    pub const fn new(left: u32, right: u32) -> Option<Self> {
        let Some(max_right) = Self::max_right(left) else { return None };
        if right > max_right {
            return None;
        }
        let right_bits = Self::BITS - 1 - left;
        let ones = (1u32 << left) - 1;
        let packed = ((ones as u64) << (right_bits + 1)) as u32 | right;
        let bytes = packed.to_le_bytes();
        let mut out = [0u8; BYTES];
        let mut i = 0;
        while i < BYTES {
            out[i] = bytes[i];
            i += 1;
        }
        Some(Self(out))
    }

    fn bits(self) -> u32 {
        let mut bytes = [0u8; 4];
        bytes[..BYTES].copy_from_slice(&self.0);
        u32::from_le_bytes(bytes)
    }

    pub fn left(self) -> u32 {
        (self.bits() << (u32::BITS - Self::BITS)).leading_ones()
    }

    /// Returns `(left, right)`.
    pub fn split(self) -> (u32, u32) {
        let left = self.left();
        (left, self.bits() & Self::max_right(left).unwrap_or(0))
    }
}

#[cfg(test)]
mod tests {
    use super::SplitPrecisionNumberPair;

    type Pair = SplitPrecisionNumberPair<3>;

    #[test]
    fn size() {
        assert_eq!(core::mem::size_of::<Pair>(), 3);
        assert_eq!(core::mem::size_of::<SplitPrecisionNumberPair<1>>(), 1);
        assert_eq!(core::mem::size_of::<SplitPrecisionNumberPair<4>>(), 4);
    }

    #[test]
    fn round_trip() {
        for (left, right) in
            [(0, 0), (0, (1 << 23) - 1), (1, 5), (2, (1 << 21) - 1), (16, 127), (23, 0)]
        {
            let pair = Pair::new(left, right).unwrap();
            assert_eq!(pair.split(), (left, right));
        }
    }

    #[test]
    fn round_trip_wide() {
        let pair = SplitPrecisionNumberPair::<4>::new(31, 0).unwrap();
        assert_eq!(pair.split(), (31, 0));
        let pair = SplitPrecisionNumberPair::<4>::new(0, (1 << 31) - 1).unwrap();
        assert_eq!(pair.split(), (0, (1 << 31) - 1));
        let pair = SplitPrecisionNumberPair::<1>::new(3, 15).unwrap();
        assert_eq!(pair.split(), (3, 15));
    }

    #[test]
    fn out_of_range() {
        assert!(Pair::new(0, 1 << 23).is_none());
        assert!(Pair::new(1, 1 << 22).is_none());
        assert!(Pair::new(24, 0).is_none());
        assert_eq!(Pair::max_right(0), Some((1 << 23) - 1));
        assert_eq!(Pair::max_right(23), Some(0));
        assert_eq!(Pair::max_right(24), None);
    }

    #[test]
    fn pairs_are_distinct() {
        let mut seen = std::collections::HashSet::new();
        for left in 0..=3 {
            for right in [0, 1, 2, 3, 100, 4095] {
                let pair = Pair::new(left, right).unwrap();
                assert!(seen.insert(pair.bits()));
            }
        }
    }
}
