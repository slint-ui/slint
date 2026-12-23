// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Two numbers that share `BYTES` bytes.

/// Two numbers, `left` and `right`, in `BYTES` bytes (1 to 8).
///
/// The bytes hold a code for `left`, followed by `right`.
/// The code is `left + 1` in binary, with one zero in front of it for each bit beyond its first.
/// A small `left` has a short code and leaves more bits for `right`.
/// The code of a `left` never changes when other values are added, so a stored pair stays valid.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SplitPrecisionNumberPair<const BYTES: usize>([u8; BYTES]);

impl<const BYTES: usize> SplitPrecisionNumberPair<BYTES> {
    const BITS: u32 = {
        assert!(BYTES >= 1 && BYTES <= 8);
        BYTES as u32 * u8::BITS
    };

    /// The number of bits of the code of `left`.
    const fn code_bits(left: u32) -> u32 {
        let value_bits = u64::BITS - (left as u64 + 1).leading_zeros();
        2 * value_bits - 1
    }

    /// The largest `right` that fits next to `left`, or `None` if `left` doesn't fit.
    pub const fn max_right(left: u32) -> Option<u32> {
        let Some(right_bits) = Self::BITS.checked_sub(Self::code_bits(left)) else {
            return None;
        };
        if right_bits >= u32::BITS { Some(u32::MAX) } else { Some((1u32 << right_bits) - 1) }
    }

    /// Returns `None` if `left` or `right` doesn't fit.
    pub const fn new(left: u32, right: u32) -> Option<Self> {
        let Some(max_right) = Self::max_right(left) else { return None };
        if right > max_right {
            return None;
        }
        let right_bits = Self::BITS - Self::code_bits(left);
        let packed = ((left as u64 + 1) << right_bits) | right as u64;
        let bytes = packed.to_le_bytes();
        let mut out = [0u8; BYTES];
        let mut i = 0;
        while i < BYTES {
            out[i] = bytes[i];
            i += 1;
        }
        Some(Self(out))
    }

    fn bits(self) -> u64 {
        let mut bytes = [0u8; 8];
        bytes[..BYTES].copy_from_slice(&self.0);
        u64::from_le_bytes(bytes)
    }

    /// Returns `(left, right)`.
    pub fn split(self) -> (u32, u32) {
        let bits = self.bits();
        let zeros = bits.leading_zeros() - (u64::BITS - Self::BITS);
        let right_bits = Self::BITS.saturating_sub(2 * zeros + 1);
        let left = (bits >> right_bits) - 1;
        let right = bits & ((1u64 << right_bits) - 1);
        (left as u32, right as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::SplitPrecisionNumberPair;

    type Pair = SplitPrecisionNumberPair<3>;
    type Wide = SplitPrecisionNumberPair<7>;

    #[test]
    fn size() {
        assert_eq!(core::mem::size_of::<SplitPrecisionNumberPair<1>>(), 1);
        assert_eq!(core::mem::size_of::<Pair>(), 3);
        assert_eq!(core::mem::size_of::<Wide>(), 7);
        assert_eq!(core::mem::size_of::<SplitPrecisionNumberPair<8>>(), 8);
    }

    #[test]
    fn items_per_window() {
        for (left, max_right) in [
            (0, (1 << 23) - 1),
            (1, (1 << 21) - 1),
            (2, (1 << 21) - 1),
            (3, (1 << 19) - 1),
            (6, (1 << 19) - 1),
            (7, (1 << 17) - 1),
            (24, (1 << 15) - 1),
            (30, (1 << 15) - 1),
            (31, (1 << 13) - 1),
            (2046, 7),
            (2047, 1),
            (4094, 1),
        ] {
            assert_eq!(Pair::max_right(left), Some(max_right), "window {left}");
        }
        assert_eq!(Pair::max_right(4095), None);
        assert_eq!(Wide::max_right(0), Some(u32::MAX));
    }

    #[test]
    fn round_trip() {
        for left in 0..=4094 {
            let max_right = Pair::max_right(left).unwrap();
            for right in [0, max_right / 2, max_right] {
                assert_eq!(Pair::new(left, right).unwrap().split(), (left, right));
            }
        }
        for left in [0, 1, 2, 3, 100, 100_000, 1 << 20] {
            let max_right = Wide::max_right(left).unwrap();
            for right in [0, 1, max_right / 2, max_right] {
                assert_eq!(Wide::new(left, right).unwrap().split(), (left, right));
            }
        }
        assert_eq!(SplitPrecisionNumberPair::<1>::new(1, 1).unwrap().split(), (1, 1));
    }

    #[test]
    fn out_of_range() {
        assert!(Pair::new(0, 1 << 23).is_none());
        assert!(Pair::new(1, 1 << 21).is_none());
        assert!(Pair::new(4095, 0).is_none());
        assert!(SplitPrecisionNumberPair::<1>::new(0, 1 << 7).is_none());
    }

    #[test]
    fn pairs_are_distinct() {
        let mut seen = std::collections::HashSet::new();
        for left in 0..=200 {
            for right in [0, 1, 2, 3, 100, 1000] {
                if let Some(pair) = Pair::new(left, right) {
                    assert!(seen.insert(pair.bits()), "({left}, {right})");
                }
            }
        }
    }
}
