//! Traits and types for describing the serialized CDR size bounds of keys.
//!
//! DDS requires a maximum serialized size for keyed topic types when
//! computing keyhashes. Derive or implement [`CdrBounds`] on your key type to
//! provide this information.
//!
//! Keyhashes are always based on the XCDR2 encoding, in which values are
//! aligned to at most 4 bytes.
//!
//! # Examples
//!
//! ## Deriving bounds
//!
//! ```
//! use cyclonedds::cdr_bounds::{CdrBounds, CdrSize};
//!
//! #[derive(CdrBounds)]
//! struct Location {
//!     building: u32,
//!     floor: i8,
//! }
//!
//! assert_eq!(Location::max_serialized_cdr_size(), CdrSize::Bounded(5));
//! ```
//!
//! ## Implementing bounds for bounded data
//!
//! ```
//! use cyclonedds::cdr_bounds::{CdrBounds, CdrSize};
//!
//! struct BoundedData {
//!     w: f64,
//!     x: i32,
//!     y: u16,
//!     z: bool,
//! }
//!
//! impl CdrBounds for BoundedData {
//!     fn max_serialized_cdr_size() -> CdrSize {
//!         // This corresponds to (f64 max serialized CDR size padded to the i32 alignment
//!         //                        + i32 max serialized CDR size padded to the u16 alignment
//!         //                          + u16 max serialized CDR size padded to the bool alignment
//!         //                            + bool max serialized CDR size)
//!         //
//!         // There is no padding after the last field.
//!         <(f64, i32, u16, bool)>::max_serialized_cdr_size()
//!     }
//!
//!     fn alignment() -> usize {
//!         // This corresponds to the max alignment of the four fields (i.e. f64::alignment()).
//!         <(f64, i32, u16, bool)>::alignment()
//!     }
//! }
//!
//! assert_eq!(BoundedData::max_serialized_cdr_size(), CdrSize::Bounded(15));
//! assert_eq!(BoundedData::alignment(), 4);
//! ```
//!
//! ## Implementing bounds for unbounded data
//!
//! ```
//! use cyclonedds::cdr_bounds::{CdrBounds, CdrSize};
//!
//! struct UnboundedData {
//!     data: Vec<u8>,
//! }
//!
//! impl CdrBounds for UnboundedData {
//!     fn max_serialized_cdr_size() -> CdrSize {
//!         Vec::<u8>::max_serialized_cdr_size()
//!     }
//!
//!     fn alignment() -> usize {
//!         // This corresponds to the max alignment of the length and element type.
//!         // u32::alignment().max(u8::alignment())
//!         Vec::<u8>::alignment()
//!     }
//! }
//!
//! assert_eq!(UnboundedData::max_serialized_cdr_size(), CdrSize::Unbounded);
//! assert_eq!(UnboundedData::alignment(), 4);
//! ```

pub use cyclonedds_macros::CdrBounds;

/// The maximum serialized CDR size of a type.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
pub enum CdrSize {
    /// The type has a known maximum serialized size in bytes.
    Bounded(usize),
    /// The type has no fixed upper bound on its serialized size.
    Unbounded,
}

/// The largest alignment in XCDR2.
pub(crate) const MAX_ALIGNMENT: usize = 4;

pub(crate) trait Padding {
    /// Returns `self` rounded up to the nearest multiple of `align`.
    fn with_padding(self, align: usize) -> Self;
}

impl Padding for usize {
    #[inline]
    fn with_padding(self, align: usize) -> usize {
        self + (align - (self % align)) % align
    }
}

impl Padding for CdrSize {
    #[inline]
    fn with_padding(self, align: usize) -> Self {
        match self {
            CdrSize::Bounded(size) => CdrSize::Bounded(size.with_padding(align)),
            CdrSize::Unbounded => CdrSize::Unbounded,
        }
    }
}

macro_rules! impl_cdr_size_op {
    ($trait:ident, $method:ident, $op:tt) => {
        // CdrSize {op} CdrSize
        impl $trait<CdrSize> for CdrSize {
            type Output = Self;

            fn $method(self, rhs: CdrSize) -> Self::Output {
                match (self, rhs) {
                    (CdrSize::Bounded(lhs), CdrSize::Bounded(rhs)) => CdrSize::Bounded(lhs $op rhs),
                    _ => CdrSize::Unbounded,
                }
            }
        }

        // CdrSize {op} usize
        impl $trait<usize> for CdrSize {
            type Output = Self;

            fn $method(self, rhs: usize) -> Self::Output {
                match self {
                    CdrSize::Bounded(lhs) => CdrSize::Bounded(lhs $op rhs),
                    _ => CdrSize::Unbounded,
                }
            }
        }

        // usize {op} CdrSize
        impl $trait<CdrSize> for usize {
            type Output = CdrSize;

            fn $method(self, rhs: CdrSize) -> Self::Output {
                match rhs {
                    CdrSize::Bounded(r) => CdrSize::Bounded(self $op r),
                    _ => CdrSize::Unbounded,
                }
            }
        }
    };
}

use std::ops::{Add, Div, Mul, Sub};
impl_cdr_size_op!(Add, add, +);
impl_cdr_size_op!(Sub, sub, -);
impl_cdr_size_op!(Mul, mul, *);
impl_cdr_size_op!(Div, div, /);

macro_rules! impl_cdr_size_op_assign {
    ($trait:ident, $method:ident, $op:tt) => {
        // CdrSize {op}= CdrSize
        impl $trait<CdrSize> for CdrSize {
            fn $method(&mut self, rhs: CdrSize) {
                *self = *self $op rhs;
            }
        }

        // CdrSize {op}= usize
        impl $trait<usize> for CdrSize {
            fn $method(&mut self, rhs: usize) {
                *self = *self $op rhs;
            }
        }
    }
}

use std::ops::{AddAssign, DivAssign, MulAssign, SubAssign};
impl_cdr_size_op_assign!(AddAssign, add_assign, +);
impl_cdr_size_op_assign!(DivAssign, div_assign, /);
impl_cdr_size_op_assign!(MulAssign, mul_assign, *);
impl_cdr_size_op_assign!(SubAssign, sub_assign, -);

/// Describes the CDR serialization bounds of a topic key.
///
/// This information is used when computing keyhashes. If the maximum serialized
/// size of a topic type is 16 bytes or fewer the keyhash is based on the
/// big-endian XCDR2 serialized form of the key. Otherwise, it is based on the md5
/// hash of the data. If the key type contains unbounded fields (e.g. `Vec`,
/// `String`), return [`CdrSize::Unbounded`].
#[diagnostic::on_unimplemented(
    note = "types in a key can derive this trait with `#[derive(cyclonedds::cdr_bounds::CdrBounds)]`"
)]
pub trait CdrBounds {
    /// Returns the maximum serialized CDR size of this type.
    fn max_serialized_cdr_size() -> CdrSize;
    /// Returns the required XCDR2 alignment of this type in bytes, which is at
    /// most 4.
    fn alignment() -> usize;

    /// Returns the maximum size of `size` bytes of data after appending a value
    /// of this type.
    ///
    /// By default the value is assumed to start at a multiple of its
    /// [`alignment`](Self::alignment). Types that consist of multiple values can
    /// override this to be exact, because only the individual values are
    /// aligned: a `(u8, u32)` that follows a `u8` does not need any padding in
    /// front of it.
    #[must_use]
    fn append_to(size: CdrSize) -> CdrSize {
        // The alignment of types without any data can be 0.
        size.with_padding(Self::alignment().clamp(1, MAX_ALIGNMENT))
            + Self::max_serialized_cdr_size()
    }
}

macro_rules! impl_cdr_bounds_by_size {
    ($t:ty, $size:expr) => {
        impl CdrBounds for $t {
            fn max_serialized_cdr_size() -> CdrSize {
                CdrSize::Bounded($size)
            }

            fn alignment() -> usize {
                let size: usize = $size;
                if size > MAX_ALIGNMENT {
                    MAX_ALIGNMENT
                } else {
                    size
                }
            }
        }
    };
}

impl_cdr_bounds_by_size!((), 0);
// A `char` is serialized as a Unicode code point instead of an IDL `char`.
impl_cdr_bounds_by_size!(char, 4);
impl_cdr_bounds_by_size!(bool, 1);
impl_cdr_bounds_by_size!(u8, 1);
impl_cdr_bounds_by_size!(u16, 2);
impl_cdr_bounds_by_size!(u32, 4);
impl_cdr_bounds_by_size!(u64, 8);
impl_cdr_bounds_by_size!(i8, 1);
impl_cdr_bounds_by_size!(i16, 2);
impl_cdr_bounds_by_size!(i32, 4);
impl_cdr_bounds_by_size!(i64, 8);
impl_cdr_bounds_by_size!(f32, 4);
impl_cdr_bounds_by_size!(f64, 8);

impl<T, const N: usize> CdrBounds for [T; N]
where
    T: CdrBounds,
{
    fn max_serialized_cdr_size() -> CdrSize {
        Self::append_to(CdrSize::Bounded(0))
    }

    fn alignment() -> usize {
        T::alignment()
    }

    fn append_to(size: CdrSize) -> CdrSize {
        // The space that an element takes only depends on its position relative to
        // the largest alignment.
        let mut element_sizes = [None; MAX_ALIGNMENT];
        (0..N).fold(size, |size, _index| {
            let CdrSize::Bounded(end) = size else {
                return CdrSize::Unbounded;
            };
            let offset = end % MAX_ALIGNMENT;
            element_sizes.get_mut(offset).map_or(size, |element_size| {
                size + *element_size
                    .get_or_insert_with(|| T::append_to(CdrSize::Bounded(offset)) - offset)
            })
        })
    }
}

macro_rules! impl_cdr_bounds_tuple {
    ($head:ident $(, $tail:ident)* $(,)?) => {
        impl<$head: CdrBounds $(, $tail: CdrBounds)*> CdrBounds for ($head, $($tail, )*) {
            fn max_serialized_cdr_size() -> CdrSize {
                Self::append_to(CdrSize::Bounded(0))
            }

            fn alignment() -> usize {
                let alignment = $head::alignment();
                $(let alignment = alignment.max($tail::alignment());)*
                    alignment
            }

            fn append_to(size: CdrSize) -> CdrSize {
                let size = $head::append_to(size);
                $(let size = $tail::append_to(size);)*
                size
            }
        }

        impl_cdr_bounds_tuple!($($tail),*);
    };

    () => {};
}

impl_cdr_bounds_tuple! { T0, T1, T2, T3, T4, T5, T6, T7, T8, T9, T10, T11, T12, T13, T14, T15, }

impl<T> CdrBounds for Vec<T>
where
    T: CdrBounds,
{
    fn max_serialized_cdr_size() -> CdrSize {
        CdrSize::Unbounded
    }

    fn alignment() -> usize {
        // max between alignment of length and type.
        u32::alignment().max(T::alignment())
    }
}

/// An [`Option`] is serialized as a 32-bit flag that is followed by the value.
impl<T> CdrBounds for Option<T>
where
    T: CdrBounds,
{
    fn max_serialized_cdr_size() -> CdrSize {
        Self::append_to(CdrSize::Bounded(0))
    }

    fn alignment() -> usize {
        u32::alignment().max(T::alignment())
    }

    fn append_to(size: CdrSize) -> CdrSize {
        T::append_to(u32::append_to(size))
    }
}

impl<T> CdrBounds for Box<T>
where
    T: CdrBounds,
{
    fn max_serialized_cdr_size() -> CdrSize {
        T::max_serialized_cdr_size()
    }

    fn alignment() -> usize {
        T::alignment()
    }

    fn append_to(size: CdrSize) -> CdrSize {
        T::append_to(size)
    }
}

impl CdrBounds for String {
    fn max_serialized_cdr_size() -> CdrSize {
        CdrSize::Unbounded
    }

    fn alignment() -> usize {
        // length field as alignment
        u32::alignment()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cdr_size_bounds_comparisons() {
        let min_bounded = CdrSize::Bounded(usize::MIN);
        let max_bounded = CdrSize::Bounded(usize::MAX);
        let unbounded = CdrSize::Unbounded;

        assert!(min_bounded < max_bounded);
        assert!(min_bounded < unbounded);

        assert!(max_bounded > min_bounded);
        assert!(max_bounded < unbounded);

        assert!(unbounded > min_bounded);
        assert!(unbounded > max_bounded);
    }

    #[test]
    fn test_cdr_size_bounds_arithmetic() {
        let lhs = 10;
        let rhs = 5;

        assert_eq!(
            CdrSize::Bounded(lhs + rhs),
            CdrSize::Bounded(lhs) + CdrSize::Bounded(rhs)
        );
        assert_eq!(
            CdrSize::Unbounded,
            CdrSize::Bounded(lhs) + CdrSize::Unbounded
        );
        assert_eq!(CdrSize::Bounded(lhs + rhs), CdrSize::Bounded(lhs) + rhs);
        assert_eq!(CdrSize::Bounded(lhs + rhs), lhs + CdrSize::Bounded(rhs));
        assert_eq!(CdrSize::Unbounded, CdrSize::Unbounded + rhs);
        assert_eq!(CdrSize::Unbounded, lhs + CdrSize::Unbounded);

        assert_eq!(
            CdrSize::Bounded(lhs - rhs),
            CdrSize::Bounded(lhs) - CdrSize::Bounded(rhs)
        );
        assert_eq!(
            CdrSize::Unbounded,
            CdrSize::Bounded(lhs) - CdrSize::Unbounded
        );
        assert_eq!(CdrSize::Bounded(lhs - rhs), CdrSize::Bounded(lhs) - rhs);
        assert_eq!(CdrSize::Unbounded, CdrSize::Unbounded - rhs);
        assert_eq!(CdrSize::Unbounded, CdrSize::Unbounded - rhs);
        assert_eq!(CdrSize::Unbounded, lhs - CdrSize::Unbounded);

        assert_eq!(
            CdrSize::Bounded(lhs * rhs),
            CdrSize::Bounded(lhs) * CdrSize::Bounded(rhs)
        );
        assert_eq!(
            CdrSize::Unbounded,
            CdrSize::Bounded(lhs) * CdrSize::Unbounded
        );
        assert_eq!(CdrSize::Bounded(lhs * rhs), CdrSize::Bounded(lhs) * rhs);
        assert_eq!(CdrSize::Unbounded, CdrSize::Unbounded * rhs);
        assert_eq!(CdrSize::Unbounded, CdrSize::Unbounded * rhs);
        assert_eq!(CdrSize::Unbounded, lhs * CdrSize::Unbounded);

        assert_eq!(
            CdrSize::Bounded(lhs / rhs),
            CdrSize::Bounded(lhs) / CdrSize::Bounded(rhs)
        );
        assert_eq!(
            CdrSize::Unbounded,
            CdrSize::Bounded(lhs) / CdrSize::Unbounded
        );
        assert_eq!(CdrSize::Bounded(lhs / rhs), CdrSize::Bounded(lhs) / rhs);
        assert_eq!(CdrSize::Unbounded, CdrSize::Unbounded / rhs);
        assert_eq!(CdrSize::Unbounded, CdrSize::Unbounded / rhs);
        assert_eq!(CdrSize::Unbounded, lhs / CdrSize::Unbounded);

        let mut size = CdrSize::Bounded(10);

        size += CdrSize::Bounded(1);
        assert_eq!(size, CdrSize::Bounded(11));
        size += 1;
        assert_eq!(size, CdrSize::Bounded(12));

        size -= CdrSize::Bounded(1);
        assert_eq!(size, CdrSize::Bounded(11));
        size -= 1;
        assert_eq!(size, CdrSize::Bounded(10));

        size *= CdrSize::Bounded(10);
        assert_eq!(size, CdrSize::Bounded(100));
        size *= 10;
        assert_eq!(size, CdrSize::Bounded(1000));

        size /= CdrSize::Bounded(10);
        assert_eq!(size, CdrSize::Bounded(100));
        size /= 10;
        assert_eq!(size, CdrSize::Bounded(10));

        size = CdrSize::Bounded(1);
        size += CdrSize::Unbounded;
        assert_eq!(size, CdrSize::Unbounded);

        size = CdrSize::Bounded(1);
        size -= CdrSize::Unbounded;
        assert_eq!(size, CdrSize::Unbounded);

        size = CdrSize::Bounded(1);
        size *= CdrSize::Unbounded;
        assert_eq!(size, CdrSize::Unbounded);

        size = CdrSize::Bounded(1);
        size /= CdrSize::Unbounded;
        assert_eq!(size, CdrSize::Unbounded);
    }

    #[test]
    fn test_cdr_size_bounds_various_types() {
        assert_eq!(CdrSize::Unbounded, <Vec<i32>>::max_serialized_cdr_size());
        assert_eq!(4, <Vec<i32>>::alignment());

        assert_eq!(CdrSize::Unbounded, <Vec<i64>>::max_serialized_cdr_size());
        assert_eq!(4, <Vec<i64>>::alignment());

        assert_eq!(CdrSize::Unbounded, <String>::max_serialized_cdr_size());
        assert_eq!(4, <String>::alignment());

        assert_eq!(CdrSize::Bounded(4), <i32>::max_serialized_cdr_size());
        assert_eq!(4, <i32>::alignment());

        assert_eq!(
            CdrSize::Bounded(12),
            <(i32, i64)>::max_serialized_cdr_size()
        );
        assert_eq!(4, <(i32, i64)>::alignment());

        assert_eq!(
            CdrSize::Bounded(12 * 10),
            <[(i32, i64); 10]>::max_serialized_cdr_size()
        );
        assert_eq!(4, <[(i32, i64); 10]>::alignment());

        assert_eq!(
            CdrSize::Unbounded,
            <(Vec<i32>, i64)>::max_serialized_cdr_size()
        );
        assert_eq!(4, <(Vec<i32>, i64)>::alignment());

        assert_eq!(
            CdrSize::Bounded(17),
            <(u32, u32, u32, u32, u8)>::max_serialized_cdr_size()
        );
    }

    /// Only the individual values are aligned, but not the types that contain
    /// them.
    #[test]
    fn test_cdr_size_bounds_do_not_include_trailing_padding() {
        assert_eq!(CdrSize::Bounded(5), <(u32, u8)>::max_serialized_cdr_size());
        assert_eq!(
            CdrSize::Bounded(13),
            <[(u32, u8); 2]>::max_serialized_cdr_size()
        );
        assert_eq!(
            CdrSize::Bounded(14),
            <([(u32, u8); 2], u8)>::max_serialized_cdr_size()
        );
        assert_eq!(
            CdrSize::Bounded(8),
            <(u8, (u8, u32))>::max_serialized_cdr_size()
        );
        assert_eq!(
            CdrSize::Bounded(8),
            <(u8, [(u8, u16); 2])>::max_serialized_cdr_size()
        );
        assert_eq!(CdrSize::Bounded(0), <[u32; 0]>::max_serialized_cdr_size());
        assert_eq!(CdrSize::Unbounded, <[String; 2]>::max_serialized_cdr_size());
    }

    #[test]
    fn test_cdr_size_bounds_limit_the_alignment() {
        struct Overaligned;

        impl CdrBounds for Overaligned {
            fn max_serialized_cdr_size() -> CdrSize {
                CdrSize::Bounded(12)
            }

            fn alignment() -> usize {
                8
            }
        }

        assert_eq!(
            CdrSize::Bounded(16),
            <(u32, Overaligned)>::max_serialized_cdr_size()
        );
    }

    /// The bounds have to match the encoding that key hashes are based on.
    #[test]
    fn test_derived_bounds_are_exact() {
        use serde::Serialize;

        use crate::internal::cdr::plain_cdr2;

        #[derive(CdrBounds, Serialize)]
        struct Unit;

        #[derive(CdrBounds, Serialize)]
        struct Tuple(u8, Unit, u64);

        #[derive(CdrBounds, Serialize)]
        struct Named {
            tuple: Tuple,
            #[serde(skip)]
            _skipped: std::cell::Cell<u8>,
            boxed: Box<u16>,
            option: Option<u8>,
        }

        #[derive(CdrBounds, Serialize)]
        enum Variants {
            Unit,
            Newtype(u8),
            Tuple(u8, u64),
            Struct { a: u16, b: u8 },
        }

        #[track_caller]
        fn check<T: CdrBounds + Serialize>(largest: &T, alignment: usize) {
            let size = plain_cdr2::to_vec(largest).unwrap().len();
            assert_eq!(T::max_serialized_cdr_size(), CdrSize::Bounded(size));
            assert_eq!(T::alignment(), alignment);
        }

        check(&Unit, 0);
        check(&Tuple(1, Unit, 2), 4);
        check(
            &Named {
                tuple: Tuple(1, Unit, 2),
                _skipped: 0.into(),
                boxed: Box::new(3),
                option: Some(4),
            },
            4,
        );
        check(&Variants::Tuple(1, 2), 4);
        for variant in [
            Variants::Unit,
            Variants::Newtype(1),
            Variants::Struct { a: 1, b: 2 },
        ] {
            let size = plain_cdr2::to_vec(&variant).unwrap().len();
            assert!(CdrSize::Bounded(size) < Variants::max_serialized_cdr_size());
        }
    }

    #[test]
    fn test_derived_bounds_include_the_length_of_bytes() {
        #[derive(CdrBounds, serde::Serialize)]
        struct Bytes {
            id: u8,
            #[serde(with = "serde_bytes")]
            bytes: [u8; 3],
        }

        /// Has the same serialized form as the `serde_bytes` crate.
        mod serde_bytes {
            #[expect(
                clippy::trivially_copy_pass_by_ref,
                reason = "serde requires a reference"
            )]
            pub(super) fn serialize<S>(value: &[u8; 3], serializer: S) -> Result<S::Ok, S::Error>
            where
                S: serde::Serializer,
            {
                serializer.serialize_bytes(value)
            }
        }

        let bytes = Bytes {
            id: 1,
            bytes: [2; 3],
        };
        let size = crate::internal::cdr::plain_cdr2::to_vec(&bytes)
            .unwrap()
            .len();
        assert_eq!(size, 11);
        assert_eq!(Bytes::max_serialized_cdr_size(), CdrSize::Bounded(size));
    }
}
