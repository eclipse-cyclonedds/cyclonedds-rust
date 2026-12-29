//! Descriptions of topic types following the [DDS-XTypes specification].
//!
//! A type that implements [`XType`] can be described to Cyclone DDS. This makes
//! it possible to:
//!
//! - exchange samples in the XCDR2 [data representation](#data-representation),
//! - evolve types by making them [`Appendable`](Extensibility::Appendable) or
//!   [`Mutable`](Extensibility::Mutable),
//! - use optional members (through [`Option`]), IDL enums and IDL unions, and
//! - publish the type information during discovery so that remote applications can check that the
//!   types are compatible.
//!
//! Topic types are not described by default. Use `#[dds(extensibility = "...")]`
//! when deriving [`Topicable`](macro@crate::Topicable), which is required for any
//! of the other attributes for the type system. Types that are nested in such a
//! topic type derive [`XType`](macro@crate::XType) instead. If they are used in the
//! key they also need [`CdrBounds`](macro@crate::cdr_bounds::CdrBounds).
//!
//! # Examples
//!
//! ```
//! use cyclonedds::{Topicable, XType};
//! use serde::{Deserialize, Serialize};
//!
//! #[derive(XType, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
//! enum Unit {
//!     #[default]
//!     Celsius,
//!     Fahrenheit,
//! }
//!
//! #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
//! #[dds(extensibility = "mutable", autoid = "hash")]
//! struct Temperature {
//!     #[dds(key)]
//!     sensor_id: u32,
//!     value: f64,
//!     unit: Unit,
//!     location: Option<String>,
//! }
//! ```
//!
//! # Mapping
//!
//! | Rust | IDL |
//! |------|-----|
//! | `bool`, `i8` … `i64`, `u8` … `u64`, `f32`, `f64` | `boolean`, `int8` … `int64`, `uint8` … `uint64`, `float`, `double` |
//! | `u8` with `#[dds(octet)]` or `#[dds(char8)]` | `octet` or `char` |
//! | [`String`] | `string` |
//! | [`Vec<T>`] | `sequence<T>` |
//! | `[T; N]`, `[[T; N]; M]` | `T[N]`, `T[M][N]` |
//! | [`Option<T>`] as a struct member | `@optional T` |
//! | [`Box<T>`] and newtype structs | `T` |
//! | structs with named fields | `struct` |
//! | enums with only unit variants | `enum` |
//! | enums with newtype variants | `union` |
//!
//! Enums are [`Final`](Extensibility::Final) by default like all nested types. They
//! have to be [`Appendable`](Extensibility::Appendable) if literals may be added
//! later. Samples with a literal that the reader does not know are discarded.
//!
//! The unit variants of a union correspond to values of the discriminator that do
//! not select a member. IDL has no equivalent for them, so they are not part of
//! the published type and types that only differ in them match. Samples are
//! discarded if the reader has no variant for the discriminator. Use
//! `#[dds(default)]` for a unit variant that should be used for such values.
//!
//! Strings can't contain null characters in IDL, so writing such a sample is an
//! error and received ones are discarded.
//!
//! Maps, bit masks, bit sets, wide strings, struct inheritance and recursive
//! types are not supported.
//!
//! # Data representation
//!
//! Use [`QoS::with_data_representation`](crate::QoS::with_data_representation) to
//! select XCDR1 or XCDR2. Without it, XCDR2 is used if the type contains optional
//! members or types that are not [`Final`](Extensibility::Final), and XCDR1
//! otherwise.
//!
//! Cyclone DDS does not support XCDR1 for types that contain another type which is
//! [`Appendable`](Extensibility::Appendable), unless it is the type of an optional
//! member. Creating a reader or a writer with XCDR1 fails in this case.
//!
//! Topic types without a description are limited to XCDR1. If their key contains
//! collections of strings or structs then the topic type has to be described for
//! the key hash to follow the RTPS specification.
//!
//! # Missing members
//!
//! If the type of the writer lacks a member then the reader uses the default
//! value of the DDS type system: 0, `false`, an empty string or sequence,
//! [`None`], or the default literal of an enum. This is independent of the
//! [`Default`] implementation of the Rust type and of `#[serde(default)]`. Use
//! an [`Option`] to detect that a member is missing.
//!
//! The default value of a union is the variant for the default value of its
//! discriminator, which is 0 by default. The sample is discarded if there is no
//! such variant. Use `#[dds(default)]` for a unit variant or an [`Option`] to
//! avoid this when adding a union to an existing type.
//!
//! # Compatibility
//!
//! Types without a description are serialized as [`serde`] describes them. This
//! is the same as XCDR1 for many types, but not for [`Option`], for arrays with
//! `#[serde(with = "serde_bytes")]`, and for types that are not
//! [`Final`](Extensibility::Final).
//!
//! Applications which use the previous encoding can match after a description
//! has been added to an existing topic type, but they may discard or
//! misinterpret the samples. Use a different topic name or a different
//! `#[dds(type_name = "...")]` until all of them have been updated.
//!
//! [DDS-XTypes specification]: https://www.omg.org/spec/DDS-XTypes/1.3/

mod error;
pub(crate) mod schema;

#[cfg(test)]
mod tests;

pub use error::DescribeError;
pub use schema::{
    EnumBuilder, Extensibility, Member, Primitive, StructBuilder, Type, UnionBuilder, Variant,
};
pub(crate) use schema::{StructType, TypeKind};

use crate::cdr_bounds::MAX_ALIGNMENT;

type Result<T, E = DescribeError> = std::result::Result<T, E>;

/// The version of the extended CDR encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Version {
    /// XCDR version 1.
    Xcdr1,
    /// XCDR version 2.
    Xcdr2,
}

impl Version {
    /// The largest alignment that is used in this encoding.
    pub(crate) const fn max_alignment(self) -> usize {
        match self {
            Self::Xcdr1 => 8,
            Self::Xcdr2 => MAX_ALIGNMENT,
        }
    }

    /// The number of bytes that are needed in front of a value at `position`
    /// given its natural alignment, which has to be a power of two.
    #[inline]
    pub(crate) const fn padding(self, position: usize, alignment: usize) -> usize {
        debug_assert!(
            alignment.is_power_of_two(),
            "the alignment should be a power of two"
        );
        // This is called for every value, so avoid a division.
        position.wrapping_neg() & (alignment - 1) & (self.max_alignment() - 1)
    }
}

/// The level of nesting from which on a type is considered to be recursive.
const MAX_DEPTH: usize = 64;

/// Keeps track of the state while a type is being described.
#[derive(Debug, Default)]
#[expect(
    missing_copy_implementations,
    reason = "a copy would not keep track of the state correctly"
)]
pub struct Describer {
    depth: usize,
}

impl Describer {
    /// Describes `T`, which is contained in the type currently being described.
    ///
    /// # Errors
    ///
    /// Returns an error if the type is recursive, if it can't be represented or
    /// if its description is invalid.
    pub fn describe<T>(&mut self) -> Result<Type, DescribeError>
    where
        T: XType + ?Sized,
    {
        if self.depth >= MAX_DEPTH {
            return Err(DescribeError::unsupported(
                "recursive types are not supported",
            ));
        }
        self.depth += 1;
        let result = T::describe(self);
        self.depth -= 1;
        result
    }
}

/// A Rust type that corresponds to a type in the DDS type system.
///
/// This is usually derived with [`XType`](macro@crate::XType) or
/// [`Topicable`](macro@crate::Topicable).
///
/// The [`serde`] implementation of the type has to match the returned
/// description: members are serialized and deserialized in the order in which
/// they are described. A mismatch is reported as an error while serializing or
/// deserializing a sample.
///
/// # Examples
///
/// ```
/// use cyclonedds::xtypes::{DescribeError, Describer, Extensibility, Member, Type, XType};
///
/// #[derive(serde::Serialize, serde::Deserialize)]
/// struct Point {
///     x: f64,
///     y: f64,
/// }
///
/// impl XType for Point {
///     fn describe(describer: &mut Describer) -> Result<Type, DescribeError> {
///         Type::structure("geometry::Point", Extensibility::Final)
///             .member(Member::new("x", describer.describe::<f64>()?))
///             .member(Member::new("y", describer.describe::<f64>()?))
///             .build()
///     }
/// }
/// ```
pub trait XType {
    /// Describes this type.
    ///
    /// # Errors
    ///
    /// Returns an error if the type can't be represented or if the description
    /// is invalid.
    fn describe(describer: &mut Describer) -> Result<Type, DescribeError>;
}

/// Describes `T`.
///
/// # Errors
///
/// Returns an error if the type can't be represented or if the description is
/// invalid.
///
/// # Examples
///
/// ```
/// use cyclonedds::xtypes::{Primitive, Type, describe};
///
/// assert_eq!(
///     describe::<Vec<i32>>()?,
///     Type::sequence(Type::primitive(Primitive::Int32))?
/// );
/// # Ok::<_, cyclonedds::xtypes::DescribeError>(())
/// ```
pub fn describe<T>() -> Result<Type, DescribeError>
where
    T: XType + ?Sized,
{
    Describer::default().describe::<T>()
}

/// Returns the path of a type without the name of the crate.
#[doc(hidden)]
#[must_use]
pub fn default_type_name<T>() -> &'static str
where
    T: ?Sized,
{
    let full_type_path = std::any::type_name::<T>();

    // Strip out the leading module if it exists or leave it as the full type
    // path otherwise.
    full_type_path
        .split_once("::")
        .map_or(full_type_path, |(_, type_path)| type_path)
}

macro_rules! impl_xtype_for_primitive {
    ($($ty:ty => $primitive:ident),* $(,)?) => {
        $(
            impl XType for $ty {
                fn describe(_: &mut Describer) -> Result<Type> {
                    Ok(Type::primitive(Primitive::$primitive))
                }
            }
        )*
    };
}

impl_xtype_for_primitive! {
    bool => Boolean,
    i8 => Int8,
    i16 => Int16,
    i32 => Int32,
    i64 => Int64,
    u8 => UInt8,
    u16 => UInt16,
    u32 => UInt32,
    u64 => UInt64,
    f32 => Float32,
    f64 => Float64,
}

impl XType for String {
    fn describe(_: &mut Describer) -> Result<Type> {
        Ok(Type::string())
    }
}

impl<T> XType for Vec<T>
where
    T: XType,
{
    fn describe(describer: &mut Describer) -> Result<Type> {
        Type::sequence(describer.describe::<T>()?)
    }
}

impl<T, const N: usize> XType for [T; N]
where
    T: XType,
{
    fn describe(describer: &mut Describer) -> Result<Type> {
        Type::array(describer.describe::<T>()?, N)
    }
}

impl<T> XType for Option<T>
where
    T: XType,
{
    fn describe(describer: &mut Describer) -> Result<Type> {
        Type::optional(describer.describe::<T>()?)
    }
}

impl<T> XType for Box<T>
where
    T: XType,
{
    fn describe(describer: &mut Describer) -> Result<Type> {
        describer.describe::<T>()
    }
}
