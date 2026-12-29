//! The data model for the description of types.

use std::collections::HashSet;

use md5::Digest;

use crate::xtypes::{DescribeError, Version};

type Result<T, E = DescribeError> = std::result::Result<T, E>;

/// The length of a name, including the terminator, has to fit in 256 bytes.
const MAX_NAME_LENGTH: usize = 254;

/// The largest valid member id.
const MAX_MEMBER_ID: u32 = 0x0fff_ffff;

/// The largest number of members of a mutable type that Cyclone DDS supports.
const MAX_MUTABLE_MEMBERS: usize = 512;

/// Defines in what way a type may evolve while remaining compatible with other
/// versions of the same type.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Extensibility {
    /// The type can't be changed.
    #[default]
    Final,
    /// Members may be added at the end of the type.
    Appendable,
    /// Members may be added, removed and reordered. They are identified by
    /// their member id.
    Mutable,
}

/// The primitive types.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Primitive {
    /// The IDL type `boolean`.
    Boolean,
    /// The IDL type `octet`, which is represented by [`u8`].
    Byte,
    /// The IDL type `char`, which is represented by [`u8`].
    Char8,
    /// The IDL type `int8`.
    Int8,
    /// The IDL type `uint8`.
    UInt8,
    /// The IDL type `int16`.
    Int16,
    /// The IDL type `uint16`.
    UInt16,
    /// The IDL type `int32`.
    Int32,
    /// The IDL type `uint32`.
    UInt32,
    /// The IDL type `int64`.
    Int64,
    /// The IDL type `uint64`.
    UInt64,
    /// The IDL type `float`.
    Float32,
    /// The IDL type `double`.
    Float64,
}

impl Primitive {
    /// The size of the serialized value, which is also its natural alignment.
    pub(crate) const fn size(self) -> usize {
        match self {
            Self::Boolean | Self::Byte | Self::Char8 | Self::Int8 | Self::UInt8 => 1,
            Self::Int16 | Self::UInt16 => 2,
            Self::Int32 | Self::UInt32 | Self::Float32 => 4,
            Self::Int64 | Self::UInt64 | Self::Float64 => 8,
        }
    }

    /// Whether the value is represented by a [`u8`].
    pub(crate) const fn is_u8(self) -> bool {
        matches!(self, Self::Byte | Self::Char8 | Self::UInt8)
    }

    /// Whether `value` is a valid value for a discriminator of this type.
    fn contains(self, value: i32) -> bool {
        match self {
            Self::Boolean => (0..=1).contains(&value),
            Self::Byte | Self::Char8 | Self::UInt8 => u8::try_from(value).is_ok(),
            Self::Int8 => i8::try_from(value).is_ok(),
            Self::Int16 => i16::try_from(value).is_ok(),
            Self::UInt16 => u16::try_from(value).is_ok(),
            Self::UInt32 | Self::UInt64 => value >= 0,
            Self::Int32 | Self::Int64 => true,
            Self::Float32 | Self::Float64 => false,
        }
    }
}

/// The description of a type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Type(pub(crate) TypeKind);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TypeKind {
    Primitive(Primitive),
    /// A string with the maximum number of bytes excluding the terminator.
    String(Option<u32>),
    /// A sequence with the maximum number of elements.
    Sequence(Box<Type>, Option<u32>),
    Array(Box<Type>, u32),
    Optional(Box<Type>),
    Enum(EnumType),
    Struct(StructType),
    Union(UnionType),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EnumType {
    pub(crate) name: String,
    pub(crate) extensibility: Extensibility,
    pub(crate) bit_bound: u16,
    pub(crate) literals: Vec<Literal>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Literal {
    pub(crate) name: String,
    pub(crate) value: i32,
    pub(crate) is_default: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StructType {
    pub(crate) name: String,
    pub(crate) extensibility: Extensibility,
    pub(crate) hash_ids: bool,
    pub(crate) members: Vec<StructMember>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools, reason = "these are independent flags")]
pub(crate) struct StructMember {
    pub(crate) name: String,
    pub(crate) id: u32,
    pub(crate) ty: Type,
    pub(crate) is_key: bool,
    pub(crate) is_optional: bool,
    pub(crate) must_understand: bool,
    /// Whether the member is not part of the serialized data because this is
    /// the description of a key and the member does not belong to it.
    pub(crate) is_omitted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UnionType {
    pub(crate) name: String,
    pub(crate) extensibility: Extensibility,
    pub(crate) hash_ids: bool,
    pub(crate) discriminator: Box<Type>,
    pub(crate) cases: Vec<UnionCase>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UnionCase {
    pub(crate) name: String,
    pub(crate) id: u32,
    pub(crate) labels: Vec<i32>,
    pub(crate) is_default: bool,
    /// The value of the discriminator that is used when writing this case.
    pub(crate) discriminator: i32,
    pub(crate) ty: Option<Type>,
}

impl EnumType {
    /// The size of the serialized value, which is also its natural alignment.
    pub(crate) const fn size(&self) -> usize {
        match self.bit_bound {
            0..=8 => 1,
            9..=16 => 2,
            _ => 4,
        }
    }

    /// Returns the index of the literal that is used if a value is missing.
    ///
    /// Like in IDL, this is the first literal in the order of their definition
    /// unless another one is selected explicitly.
    pub(crate) fn default_index(&self) -> usize {
        self.literals
            .iter()
            .position(|literal| literal.is_default)
            .unwrap_or(0)
    }
}

impl UnionType {
    /// Returns the index of the case that is selected by `discriminator`.
    pub(crate) fn select(&self, discriminator: i64) -> Option<usize> {
        self.cases
            .iter()
            .position(|case| {
                case.labels
                    .iter()
                    .any(|label| i64::from(*label) == discriminator)
            })
            .or_else(|| self.cases.iter().position(|case| case.is_default))
    }

    /// Whether the discriminator can always be restored from the selected case,
    /// i.e. every case is selected by exactly one value.
    pub(crate) fn has_unique_discriminators(&self) -> bool {
        let values = match &self.discriminator.0 {
            TypeKind::Primitive(Primitive::Boolean) => Some(2),
            TypeKind::Enum(ty) => Some(ty.literals.len()),
            _ => None,
        };
        let labels: usize = self.cases.iter().map(|case| case.labels.len()).sum();
        self.cases.iter().all(|case| {
            if case.is_default {
                // This includes all of the values that are not a label.
                values.is_some_and(|values| values + case.labels.len() == labels + 1)
            } else {
                case.labels.len() == 1
            }
        })
    }
}

impl Type {
    /// Creates a primitive type.
    #[must_use]
    pub const fn primitive(primitive: Primitive) -> Self {
        Self(TypeKind::Primitive(primitive))
    }

    /// Creates an unbounded string.
    #[must_use]
    pub const fn string() -> Self {
        Self(TypeKind::String(None))
    }

    /// Creates an unbounded sequence of `element`.
    ///
    /// # Errors
    ///
    /// Returns an error that corresponds to
    /// [`Error::Unsupported`](crate::Error::Unsupported) if `element` is
    /// optional.
    pub fn sequence(element: Self) -> Result<Self, DescribeError> {
        Ok(Self(TypeKind::Sequence(
            Box::new(element.not_optional()?),
            None,
        )))
    }

    /// Creates an array with `length` elements. An array of arrays corresponds
    /// to a multi-dimensional array.
    ///
    /// # Errors
    ///
    /// Returns an error that corresponds to
    /// [`Error::Unsupported`](crate::Error::Unsupported) if `element` is
    /// optional or if the array is empty or too large.
    pub fn array(element: Self, length: usize) -> Result<Self, DescribeError> {
        let length = u32::try_from(length)
            .ok()
            .filter(|length| *length > 0)
            .ok_or_else(|| DescribeError::unsupported("arrays can't be empty or too large"))?;
        Ok(Self(TypeKind::Array(
            Box::new(element.not_optional()?),
            length,
        )))
    }

    /// Creates an optional type, which can only be used for the members of a
    /// struct.
    ///
    /// # Errors
    ///
    /// Returns an error that corresponds to
    /// [`Error::Unsupported`](crate::Error::Unsupported) if `ty` is already
    /// optional.
    pub fn optional(ty: Self) -> Result<Self, DescribeError> {
        Ok(Self(TypeKind::Optional(Box::new(ty.not_optional()?))))
    }

    /// Starts the description of a struct.
    #[must_use]
    pub fn structure(name: impl Into<String>, extensibility: Extensibility) -> StructBuilder {
        StructBuilder {
            name: name.into(),
            extensibility,
            hash_ids: false,
            members: Vec::new(),
        }
    }

    /// Starts the description of an enum. Literals can only be added in later
    /// versions if it is [`Appendable`](Extensibility::Appendable).
    #[must_use]
    pub fn enumeration(name: impl Into<String>, extensibility: Extensibility) -> EnumBuilder {
        EnumBuilder {
            inner: EnumType {
                name: name.into(),
                extensibility,
                bit_bound: 32,
                literals: Vec::new(),
            },
        }
    }

    /// Starts the description of a union. The `discriminator` has to be a
    /// boolean, an integer or an enum.
    #[must_use]
    pub fn union(
        name: impl Into<String>,
        extensibility: Extensibility,
        discriminator: Self,
    ) -> UnionBuilder {
        UnionBuilder {
            name: name.into(),
            extensibility,
            hash_ids: false,
            discriminator,
            variants: Vec::new(),
        }
    }

    /// Replaces the [`UInt8`](Primitive::UInt8) in a possibly nested collection
    /// with a different type that is also represented by a [`u8`].
    ///
    /// # Errors
    ///
    /// Returns an error that corresponds to
    /// [`Error::Unsupported`](crate::Error::Unsupported) if either of the types
    /// is not represented by a [`u8`].
    pub fn with_u8_as(self, primitive: Primitive) -> Result<Self, DescribeError> {
        let element = |element: Box<Self>| (*element).with_u8_as(primitive).map(Box::new);
        Ok(Self(match self.0 {
            TypeKind::Primitive(Primitive::UInt8) if primitive.is_u8() => {
                TypeKind::Primitive(primitive)
            }
            TypeKind::Sequence(ty, bound) => TypeKind::Sequence(element(ty)?, bound),
            TypeKind::Array(ty, length) => TypeKind::Array(element(ty)?, length),
            TypeKind::Optional(ty) => TypeKind::Optional(element(ty)?),
            _ => {
                return Err(DescribeError::unsupported(
                    "`octet` and `char8` require a `u8` or a collection of `u8`",
                ));
            }
        }))
    }

    /// Limits the length of a string or a sequence, which may be optional or the
    /// element of an array.
    ///
    /// The length of a string is its number of bytes. Values that exceed the
    /// bound can't be serialized or deserialized.
    ///
    /// # Errors
    ///
    /// Returns an error that corresponds to
    /// [`Error::Unsupported`](crate::Error::Unsupported) if the type is neither
    /// a string nor a sequence, and to
    /// [`Error::BadParameter`](crate::Error::BadParameter) if the bound is 0 or
    /// too large.
    pub fn with_bound(self, bound: u32) -> Result<Self, DescribeError> {
        if bound == 0 || bound == u32::MAX {
            return Err(DescribeError::invalid(format!(
                "the bound {bound} is out of range"
            )));
        }
        let nested = |ty: Box<Self>| (*ty).with_bound(bound).map(Box::new);
        Ok(Self(match self.0 {
            TypeKind::String(_) => TypeKind::String(Some(bound)),
            TypeKind::Sequence(element, _) => TypeKind::Sequence(element, Some(bound)),
            TypeKind::Array(ty, length) => TypeKind::Array(nested(ty)?, length),
            TypeKind::Optional(ty) => TypeKind::Optional(nested(ty)?),
            _ => {
                return Err(DescribeError::unsupported(
                    "only strings and sequences can have a bound",
                ));
            }
        }))
    }

    /// The encoding that Cyclone DDS uses by default, which is XCDR2 if the type
    /// contains optional members or types that are not final.
    ///
    /// Cyclone DDS determines this from its own representation of the type, but
    /// shared libraries do not export the corresponding functions. The same
    /// applies to [`supports_xcdr1`](Self::supports_xcdr1).
    pub(crate) fn default_version(&self) -> Version {
        let uses_xcdr2 = self.extensibility() != Extensibility::Final
            || self
                .nested_types()
                .any(|(ty, is_optional)| is_optional || ty.default_version() == Version::Xcdr2);
        if uses_xcdr2 {
            Version::Xcdr2
        } else {
            Version::Xcdr1
        }
    }

    /// Whether Cyclone DDS supports XCDR1 for this type.
    ///
    /// The size of appendable types is not part of the data in XCDR1. If they
    /// are nested in another type then the end is only known for optional
    /// members, because these have a header.
    pub(crate) fn supports_xcdr1(&self) -> bool {
        self.nested_types().all(|(ty, is_optional)| {
            (is_optional || ty.extensibility() != Extensibility::Appendable) && ty.supports_xcdr1()
        })
    }

    /// The extensibility of a struct or a union, which determines how it is
    /// serialized.
    ///
    /// All other types are treated as final. This includes enums, because their
    /// extensibility only affects which types are compatible.
    pub(crate) const fn extensibility(&self) -> Extensibility {
        match &self.0 {
            TypeKind::Struct(ty) => ty.extensibility,
            TypeKind::Union(ty) => ty.extensibility,
            _ => Extensibility::Final,
        }
    }

    /// The types that this type directly consists of and whether they are the
    /// type of an optional member.
    fn nested_types(&self) -> impl Iterator<Item = (&Self, bool)> {
        let (element, members, cases) = match &self.0 {
            TypeKind::Primitive(_) | TypeKind::String(_) | TypeKind::Enum(_) => {
                (None, &[][..], &[][..])
            }
            TypeKind::Sequence(ty, _) | TypeKind::Array(ty, _) => {
                (Some((&**ty, false)), &[][..], &[][..])
            }
            TypeKind::Optional(ty) => (Some((&**ty, true)), &[][..], &[][..]),
            TypeKind::Struct(ty) => (None, ty.members.as_slice(), &[][..]),
            TypeKind::Union(ty) => (None, &[][..], ty.cases.as_slice()),
        };
        let members = members
            .iter()
            .map(|member| (&member.ty, member.is_optional));
        let cases = cases
            .iter()
            .filter_map(|case| case.ty.as_ref().map(|ty| (ty, false)));
        element.into_iter().chain(members).chain(cases)
    }

    fn not_optional(self) -> Result<Self> {
        match self.0 {
            TypeKind::Optional(_) => Err(DescribeError::unsupported(
                "only the members of a struct can be optional",
            )),
            _ => Ok(self),
        }
    }

    /// The type of the elements of a possibly multi-dimensional array.
    pub(crate) fn innermost_element(&self) -> &Self {
        match &self.0 {
            TypeKind::Array(element, _) => element.innermost_element(),
            _ => self,
        }
    }

    pub(crate) const fn is_primitive(&self) -> bool {
        matches!(self.0, TypeKind::Primitive(_))
    }
}

/// Checks that a length does not exceed the bound of a type.
pub(crate) fn is_within_bound(length: usize, bound: Option<u32>) -> bool {
    bound.is_none_or(|bound| u32::try_from(length).is_ok_and(|length| length <= bound))
}

/// Checks that a name is not too long and that it can be passed to C.
fn validate_name(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > MAX_NAME_LENGTH || name.contains('\0') {
        Err(DescribeError::invalid(
            "the name is empty, too long or contains a null character",
        ))
    } else {
        Ok(())
    }
}

/// Checks the name of a member or a literal, which has to be unique.
fn validate_member_name(name: &str, names: &mut HashSet<String>) -> Result<()> {
    validate_name(name)?;
    if names.insert(name.to_owned()) {
        Ok(())
    } else {
        Err(DescribeError::invalid("the name is used more than once"))
    }
}

/// Computes a member id from the name of a member.
fn hash_id(name: &str) -> u32 {
    let [a, b, c, d, ..]: [u8; 16] = md5::Md5::digest(name.as_bytes()).into();
    u32::from_le_bytes([a, b, c, d]) & MAX_MEMBER_ID
}

/// Assigns the ids of the members of a struct or a union.
#[derive(Debug)]
struct IdAssigner {
    hash_ids: bool,
    next: u32,
    used: HashSet<u32>,
}

impl IdAssigner {
    fn new(hash_ids: bool, first: u32) -> Self {
        Self {
            hash_ids,
            next: first,
            used: HashSet::new(),
        }
    }

    fn assign(&mut self, name: &str, explicit: Option<u32>) -> Result<u32> {
        let id = explicit.unwrap_or_else(|| {
            if self.hash_ids {
                hash_id(name)
            } else {
                self.next
            }
        });
        self.next = id.saturating_add(1);

        if id > MAX_MEMBER_ID {
            Err(DescribeError::invalid(format!(
                "the member id {id} is out of range"
            )))
        } else if self.used.insert(id) {
            Ok(id)
        } else {
            Err(DescribeError::invalid(format!(
                "the member id {id} is used more than once"
            )))
        }
    }
}

/// The description of a member of a struct.
#[derive(Clone, Debug)]
pub struct Member {
    name: String,
    ty: Type,
    id: Option<u32>,
    is_key: bool,
    must_understand: bool,
}

impl Member {
    /// Creates the description of a member.
    #[must_use]
    pub fn new(name: impl Into<String>, ty: Type) -> Self {
        Self {
            name: name.into(),
            ty,
            id: None,
            is_key: false,
            must_understand: false,
        }
    }

    /// Sets the member id. By default the ids are assigned automatically.
    #[must_use]
    pub const fn id(mut self, id: u32) -> Self {
        self.id = Some(id);
        self
    }

    /// Makes the member part of the key.
    #[must_use]
    pub const fn key(mut self) -> Self {
        self.is_key = true;
        self
    }

    /// Requires readers to discard samples if they do not know this member.
    #[must_use]
    pub const fn must_understand(mut self) -> Self {
        self.must_understand = true;
        self
    }
}

/// Builds the description of a struct, see [`Type::structure`].
#[derive(Clone, Debug)]
pub struct StructBuilder {
    name: String,
    extensibility: Extensibility,
    hash_ids: bool,
    members: Vec<Member>,
}

impl StructBuilder {
    /// Derives the member ids from the names of the members instead of
    /// numbering the members sequentially.
    #[must_use]
    pub const fn hash_ids(mut self) -> Self {
        self.hash_ids = true;
        self
    }

    /// Adds a member.
    #[must_use]
    pub fn member(mut self, member: Member) -> Self {
        self.members.push(member);
        self
    }

    /// Finishes the description.
    ///
    /// # Errors
    ///
    /// Returns an error that corresponds to
    /// [`Error::Unsupported`](crate::Error::Unsupported) if the struct does not
    /// have any members or if it has too many of them, and to
    /// [`Error::BadParameter`](crate::Error::BadParameter) if
    /// - a name is empty, too long or used more than once,
    /// - a member id is out of range or used more than once, or
    /// - an optional member is part of the key.
    pub fn build(self) -> Result<Type, DescribeError> {
        let type_name = &self.name;
        validate_name(type_name).map_err(|error| error.in_type(type_name))?;
        if self.members.is_empty() {
            return Err(
                DescribeError::unsupported("the struct does not have any members")
                    .in_type(type_name),
            );
        }
        if self.extensibility == Extensibility::Mutable && self.members.len() > MAX_MUTABLE_MEMBERS
        {
            return Err(DescribeError::unsupported(format!(
                "mutable types can't have more than {MAX_MUTABLE_MEMBERS} members"
            ))
            .in_type(type_name));
        }

        let mut ids = IdAssigner::new(self.hash_ids, 0);
        let mut names = HashSet::new();
        let members = self
            .members
            .into_iter()
            .map(|member| {
                let in_member = |error: DescribeError| error.in_member(type_name, &member.name);
                validate_member_name(&member.name, &mut names).map_err(in_member)?;

                let (ty, is_optional) = match member.ty.0 {
                    TypeKind::Optional(ty) => (*ty, true),
                    ty => (Type(ty), false),
                };
                if is_optional && member.is_key {
                    return Err(in_member(DescribeError::invalid(
                        "optional members can't be part of a key",
                    )));
                }

                Ok(StructMember {
                    id: ids.assign(&member.name, member.id).map_err(in_member)?,
                    name: member.name,
                    ty,
                    is_key: member.is_key,
                    is_optional,
                    must_understand: member.must_understand,
                    is_omitted: false,
                })
            })
            .collect::<Result<Vec<_>>>()?;

        Ok(Type(TypeKind::Struct(StructType {
            name: self.name,
            extensibility: self.extensibility,
            hash_ids: self.hash_ids,
            members,
        })))
    }
}

/// Builds the description of an enum, see [`Type::enumeration`].
#[derive(Clone, Debug)]
pub struct EnumBuilder {
    inner: EnumType,
}

impl EnumBuilder {
    /// Sets the number of bits that are needed to represent all of the values,
    /// which determines the size of the serialized value. This is 32 by
    /// default.
    #[must_use]
    pub const fn bit_bound(mut self, bit_bound: u16) -> Self {
        self.inner.bit_bound = bit_bound;
        self
    }

    /// Adds a literal.
    #[must_use]
    pub fn literal(mut self, name: impl Into<String>, value: i32) -> Self {
        self.inner.literals.push(Literal {
            name: name.into(),
            value,
            is_default: false,
        });
        self
    }

    /// Adds the literal that is used if a value is missing. If there is no such
    /// literal the first one is used instead.
    #[must_use]
    pub fn default_literal(mut self, name: impl Into<String>, value: i32) -> Self {
        self.inner.literals.push(Literal {
            name: name.into(),
            value,
            is_default: true,
        });
        self
    }

    /// Finishes the description.
    ///
    /// # Errors
    ///
    /// Returns an error that corresponds to
    /// [`Error::Unsupported`](crate::Error::Unsupported) if the enum is mutable
    /// or does not have any literals, and to
    /// [`Error::BadParameter`](crate::Error::BadParameter) if
    /// - a name is empty, too long or used more than once,
    /// - a value is used more than once or does not fit in the bit bound,
    /// - the bit bound is not between 1 and 32, or
    /// - there is more than one default literal.
    pub fn build(self) -> Result<Type, DescribeError> {
        self.validate()
            .map_err(|error| error.in_type(&self.inner.name))?;
        Ok(Type(TypeKind::Enum(self.inner)))
    }

    fn validate(&self) -> Result<()> {
        validate_name(&self.inner.name)?;
        if self.inner.extensibility == Extensibility::Mutable {
            return Err(DescribeError::unsupported("enums can't be mutable"));
        }
        if self.inner.literals.is_empty() {
            return Err(DescribeError::unsupported(
                "the enum does not have any literals",
            ));
        }
        if !(1..=32).contains(&self.inner.bit_bound) {
            return Err(DescribeError::invalid(
                "the bit bound has to be between 1 and 32",
            ));
        }

        let limit = 1_i64 << (self.inner.bit_bound - 1);
        let mut names = HashSet::new();
        let mut values = HashSet::new();
        for literal in &self.inner.literals {
            let in_literal =
                |error: DescribeError| error.in_member(&self.inner.name, &literal.name);
            validate_member_name(&literal.name, &mut names).map_err(in_literal)?;
            let value = literal.value;
            if !values.insert(value) {
                return Err(in_literal(DescribeError::invalid(format!(
                    "the value {value} is used more than once"
                ))));
            }
            if !(-limit..limit).contains(&i64::from(value)) {
                return Err(in_literal(DescribeError::invalid(format!(
                    "the value {value} does not fit in the bit bound"
                ))));
            }
        }
        if self
            .inner
            .literals
            .iter()
            .filter(|literal| literal.is_default)
            .count()
            > 1
        {
            return Err(DescribeError::invalid(
                "there is more than one default literal",
            ));
        }
        Ok(())
    }
}

/// The description of a variant of a Rust enum that corresponds to a union.
#[derive(Clone, Debug)]
pub struct Variant {
    name: String,
    ty: Option<Type>,
    id: Option<u32>,
    labels: Vec<i32>,
    is_default: bool,
}

impl Variant {
    /// Creates the description of a newtype variant, which corresponds to a
    /// member of the union.
    #[must_use]
    pub fn new(name: impl Into<String>, ty: Type) -> Self {
        Self {
            name: name.into(),
            ty: Some(ty),
            id: None,
            labels: Vec::new(),
            is_default: false,
        }
    }

    /// Creates the description of a unit variant, which corresponds to values
    /// of the discriminator that do not select any member of the union.
    #[must_use]
    pub fn unit(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ty: None,
            id: None,
            labels: Vec::new(),
            is_default: false,
        }
    }

    /// Sets the member id. By default the ids are assigned automatically.
    #[must_use]
    pub const fn id(mut self, id: u32) -> Self {
        self.id = Some(id);
        self
    }

    /// Adds a value of the discriminator that selects this variant.
    #[must_use]
    pub fn label(mut self, label: i32) -> Self {
        self.labels.push(label);
        self
    }

    /// Selects this variant for all of the values of the discriminator which
    /// are not a label of any variant.
    #[must_use]
    pub const fn default_case(mut self) -> Self {
        self.is_default = true;
        self
    }
}

/// Builds the description of a union, see [`Type::union`].
#[derive(Clone, Debug)]
pub struct UnionBuilder {
    name: String,
    extensibility: Extensibility,
    hash_ids: bool,
    discriminator: Type,
    variants: Vec<Variant>,
}

impl UnionBuilder {
    /// Derives the member ids from the names of the members instead of
    /// numbering the members sequentially.
    #[must_use]
    pub const fn hash_ids(mut self) -> Self {
        self.hash_ids = true;
        self
    }

    /// Adds a variant. All of the variants of the Rust enum have to be added in
    /// the order of their definition.
    #[must_use]
    pub fn variant(mut self, variant: Variant) -> Self {
        self.variants.push(variant);
        self
    }

    /// Finishes the description.
    ///
    /// # Errors
    ///
    /// Returns an error that corresponds to
    /// [`Error::Unsupported`](crate::Error::Unsupported) if the union is
    /// mutable, if it does not have any members, if a member is optional or if
    /// there is a unit variant even though the default case has a value, and to
    /// [`Error::BadParameter`](crate::Error::BadParameter) if
    /// - a name is empty, too long or used more than once,
    /// - a member id is out of range or used more than once,
    /// - a label is used more than once or is not a value of the discriminator,
    /// - a variant can't be selected by any value of the discriminator, or
    /// - there is more than one default case.
    pub fn build(self) -> Result<Type, DescribeError> {
        let type_name = &self.name;
        let labels = self.validate().map_err(|error| error.in_type(type_name))?;

        // The id 0 is reserved for the discriminator.
        let mut ids = IdAssigner::new(self.hash_ids, 1);
        let mut names = HashSet::new();
        let cases = self
            .variants
            .into_iter()
            .map(|variant| {
                let in_member = |error: DescribeError| error.in_member(type_name, &variant.name);
                validate_member_name(&variant.name, &mut names).map_err(in_member)?;

                let discriminator = match variant.labels.first() {
                    Some(label) => *label,
                    None if variant.is_default => {
                        unused_label(&self.discriminator, &labels).map_err(in_member)?
                    }
                    None => {
                        return Err(in_member(DescribeError::invalid(
                            "no value of the discriminator selects the variant",
                        )));
                    }
                };
                // Unit variants are not a member of the union.
                let id = if variant.ty.is_some() {
                    ids.assign(&variant.name, variant.id).map_err(in_member)?
                } else {
                    0
                };

                let ty = variant
                    .ty
                    .map(Type::not_optional)
                    .transpose()
                    .map_err(in_member)?;
                Ok(UnionCase {
                    name: variant.name,
                    id,
                    labels: variant.labels,
                    is_default: variant.is_default,
                    discriminator,
                    ty,
                })
            })
            .collect::<Result<Vec<_>>>()?;

        Ok(Type(TypeKind::Union(UnionType {
            name: self.name,
            extensibility: self.extensibility,
            hash_ids: self.hash_ids,
            discriminator: Box::new(self.discriminator),
            cases,
        })))
    }

    /// Checks everything that affects more than one variant and returns the
    /// labels that are used.
    fn validate(&self) -> Result<HashSet<i32>> {
        validate_name(&self.name)?;
        if self.extensibility == Extensibility::Mutable {
            return Err(DescribeError::unsupported("unions can't be mutable"));
        }
        if self.variants.iter().all(|variant| variant.ty.is_none()) {
            return Err(DescribeError::unsupported(
                "the union does not have any members",
            ));
        }
        // Unit variants are not part of the type that is published. Other
        // applications would select the default case for them and expect a value.
        let has_unit_variant = self.variants.iter().any(|variant| variant.ty.is_none());
        let has_default_value = self
            .variants
            .iter()
            .any(|variant| variant.is_default && variant.ty.is_some());
        if has_unit_variant && has_default_value {
            return Err(DescribeError::unsupported(
                "variants without data can't be combined with a default variant that has data",
            ));
        }

        let mut labels = HashSet::new();
        for label in self.variants.iter().flat_map(|variant| &variant.labels) {
            if !is_discriminator_value(&self.discriminator, *label) {
                return Err(DescribeError::invalid(format!(
                    "the case {label} is not a value of the discriminator"
                )));
            }
            if !labels.insert(*label) {
                return Err(DescribeError::invalid(format!(
                    "the case {label} is used more than once"
                )));
            }
        }
        if self
            .variants
            .iter()
            .filter(|variant| variant.is_default)
            .count()
            > 1
        {
            return Err(DescribeError::invalid(
                "there is more than one default variant",
            ));
        }

        Ok(labels)
    }
}

fn is_discriminator_value(discriminator: &Type, value: i32) -> bool {
    match &discriminator.0 {
        TypeKind::Primitive(primitive) => primitive.contains(value),
        TypeKind::Enum(ty) => ty.literals.iter().any(|literal| literal.value == value),
        _ => false,
    }
}

/// Finds a value for the discriminator that selects the default case.
fn unused_label(discriminator: &Type, labels: &HashSet<i32>) -> Result<i32> {
    let is_unused = |value: &i32| !labels.contains(value);
    let is_value = |value: &i32| is_discriminator_value(discriminator, *value);
    match &discriminator.0 {
        TypeKind::Enum(ty) => ty
            .literals
            .iter()
            .map(|literal| literal.value)
            .find(is_unused),
        // The values of a primitive type are contiguous, so only the first unused
        // one in each direction has to be considered.
        _ => (0..=i32::MAX)
            .find(is_unused)
            .filter(is_value)
            .or_else(|| (i32::MIN..0).rev().find(is_unused).filter(is_value)),
    }
    .ok_or_else(|| DescribeError::invalid("no value of the discriminator selects the variant"))
}
