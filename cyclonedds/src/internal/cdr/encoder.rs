//! A [`serde`] serializer that encodes values according to the description of
//! their type.

use serde::ser::{
    Impossible, Serialize, SerializeSeq, SerializeStruct, SerializeTuple, Serializer,
};

use crate::cdr_bounds::Padding;
use crate::internal::cdr::layout::{KeyLayout, key_holder_order};
use crate::internal::codec_error::CodecError;
use crate::internal::ffi::serdata_ops::DDSI_RTPS_HEADER_SIZE;
use crate::xtypes::schema::{EnumType, StructMember, UnionCase, UnionType, is_within_bound};
use crate::xtypes::{Extensibility, Primitive, StructType, Type, TypeKind, Version};

type Result<T, E = CodecError> = std::result::Result<T, E>;

/// Marks the parameters in XCDR1 that must be understood by the reader.
pub(crate) const XCDR1_SHORT_MUST_UNDERSTAND: u16 = 0x4000;
/// The parameter id in XCDR1 that indicates that an extended header follows.
pub(crate) const XCDR1_PID_EXTENDED: u16 = 0x3f01;
/// The parameter id in XCDR1 that indicates the end of a list of parameters.
pub(crate) const XCDR1_PID_LIST_END: u16 = 0x3f02;
/// Marks the parameters with an extended header in XCDR1 that must be
/// understood by the reader.
pub(crate) const XCDR1_LONG_MUST_UNDERSTAND: u32 = 0x4000_0000;
/// Marks the members in XCDR2 that must be understood by the reader.
pub(crate) const XCDR2_MUST_UNDERSTAND: u32 = 0x8000_0000;

const EXPECTED_OPTION: CodecError = CodecError::Mismatch("expected an option");

/// Encodes a sample or a key including the encapsulation header using the
/// native endianness.
pub(crate) fn to_vec<T>(value: &T, ty: &Type, version: Version) -> Result<Vec<u8>>
where
    T: Serialize + ?Sized,
{
    to_vec_with_endianness(value, ty, version, cfg!(target_endian = "big"))
}

pub(crate) fn to_vec_with_endianness<T>(
    value: &T,
    ty: &Type,
    version: Version,
    big_endian: bool,
) -> Result<Vec<u8>>
where
    T: Serialize + ?Sized,
{
    let mut encoder = Encoder::new(
        version,
        big_endian,
        encapsulation_header(version, ty.extensibility(), big_endian).to_vec(),
    );
    value.serialize(encoder.value(ty))?;

    let mut out = encoder.out;
    // The number of padding bytes is stored in the options of the header.
    let padding = out.len().with_padding(4) - out.len();
    out.resize(out.len() + padding, 0);
    if let (Some(options), Ok(padding)) = (out.get_mut(3), u8::try_from(padding)) {
        *options = padding;
    }
    Ok(out)
}

/// Encodes the data that a key hash is based on.
///
/// As specified in RTPS 2.5, 9.6.4.8 this is always XCDR2 in big-endian byte
/// order, regardless of the representation of the sample.
pub(crate) fn key_hash_data<K>(key: &K, layout: &KeyLayout) -> Result<Vec<u8>>
where
    K: Serialize + ?Sized,
{
    let mut encoder = Encoder::new(Version::Xcdr2, true, Vec::new());
    encoder.is_key_hash = true;
    encoder.write(key, &layout.ty)?;
    Ok(encoder.out)
}

/// Returns the identifier of the encoding in big-endian byte order. The one for
/// little-endian byte order is greater by one.
pub(crate) const fn encoding_identifier(version: Version, extensibility: Extensibility) -> u8 {
    match (version, extensibility) {
        (Version::Xcdr1, Extensibility::Final | Extensibility::Appendable) => 0x00,
        (Version::Xcdr1, Extensibility::Mutable) => 0x02,
        (Version::Xcdr2, Extensibility::Final) => 0x06,
        (Version::Xcdr2, Extensibility::Appendable) => 0x08,
        (Version::Xcdr2, Extensibility::Mutable) => 0x0a,
    }
}

/// Returns the header that precedes a serialized sample.
pub(crate) const fn encapsulation_header(
    version: Version,
    extensibility: Extensibility,
    big_endian: bool,
) -> [u8; DDSI_RTPS_HEADER_SIZE] {
    let identifier = encoding_identifier(version, extensibility);
    [
        0,
        if big_endian {
            identifier
        } else {
            identifier + 1
        },
        0,
        0,
    ]
}

#[derive(Debug)]
struct Encoder {
    out: Vec<u8>,
    /// The position that the alignment is relative to.
    origin: usize,
    version: Version,
    big_endian: bool,
    /// Whether structs and unions are serialized as if they were final with
    /// members that are ordered by their id.
    is_key_hash: bool,
}

/// The location of a length which is not known until the value was written.
#[derive(Clone, Copy, Debug)]
struct Length {
    position: usize,
}

/// A member with a header that has not been completed yet.
#[derive(Debug)]
struct OpenMember {
    length: Option<Length>,
    origin: usize,
}

impl Encoder {
    const fn new(version: Version, big_endian: bool, out: Vec<u8>) -> Self {
        Self {
            origin: out.len(),
            out,
            version,
            big_endian,
            is_key_hash: false,
        }
    }

    const fn value<'a, 'ty>(&'a mut self, ty: &'ty Type) -> ValueSerializer<'a, 'ty> {
        ValueSerializer {
            encoder: self,
            ty,
            slot: Slot::Value,
        }
    }

    /// Writes a value that is not optional.
    #[inline]
    fn write<T>(&mut self, value: &T, ty: &Type) -> Result<()>
    where
        T: Serialize + ?Sized,
    {
        match &ty.0 {
            TypeKind::Struct(struct_ty) if self.is_key_hash => {
                let order = key_holder_order(struct_ty);
                if order.is_sorted() {
                    return value.serialize(self.value(ty));
                }
                // Serde always visits the fields in the order of their
                // definition, so use a separate pass for each of them.
                order.into_iter().try_for_each(|index| {
                    value.serialize(ValueSerializer {
                        encoder: self,
                        ty,
                        slot: Slot::OnlyMember(index),
                    })
                })
            }
            _ => value.serialize(self.value(ty)),
        }
    }

    #[inline]
    fn align(&mut self, alignment: usize) {
        let position = self.out.len() - self.origin;
        let padding = self.version.padding(position, alignment);
        if padding > 0 {
            self.out.resize(self.out.len() + padding, 0);
        }
    }

    /// Writes an aligned value given its big-endian and little-endian
    /// representations.
    #[inline]
    fn put<const N: usize>(&mut self, big_endian: [u8; N], little_endian: [u8; N]) {
        self.align(N);
        let bytes = if self.big_endian {
            big_endian
        } else {
            little_endian
        };
        self.out.extend_from_slice(&bytes);
    }

    fn put_u16(&mut self, value: u16) {
        self.put(value.to_be_bytes(), value.to_le_bytes());
    }

    #[inline]
    fn put_u32(&mut self, value: u32) {
        self.put(value.to_be_bytes(), value.to_le_bytes());
    }

    /// Writes an integer that is known to fit in `size` bytes.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the upper bytes only contain the sign"
    )]
    fn put_integer(&mut self, value: i64, size: usize) {
        match size {
            1 => self.out.push(value as u8),
            2 => self.put_u16(value as u16),
            4 => self.put_u32(value as u32),
            _ => self.put(value.to_be_bytes(), value.to_le_bytes()),
        }
    }

    fn put_length(&mut self, length: usize) -> Result<()> {
        self.put_u32(u32::try_from(length).map_err(|_error| CodecError::TooLong)?);
        Ok(())
    }

    fn reserve_length(&mut self) -> Length {
        self.put_u32(0);
        Length {
            position: self.out.len() - 4,
        }
    }

    /// Starts a delimited value if the encoding requires it.
    fn delimit(&mut self, is_needed: bool) -> Option<Length> {
        (is_needed && self.version == Version::Xcdr2).then(|| self.reserve_length())
    }

    /// Starts a struct or a union.
    fn delimit_aggregate(&mut self, extensibility: Extensibility) -> Option<Length> {
        self.delimit(extensibility != Extensibility::Final && !self.is_key_hash)
    }

    fn patch(&mut self, length: Length, value: usize) -> Result<()> {
        let value = u32::try_from(value).map_err(|_error| CodecError::TooLong)?;
        let bytes = if self.big_endian {
            value.to_be_bytes()
        } else {
            value.to_le_bytes()
        };
        if let Some(target) = self.out.get_mut(length.position..length.position + 4) {
            target.copy_from_slice(&bytes);
        }
        Ok(())
    }

    /// Stores the number of bytes that were written since the length was
    /// reserved.
    fn close(&mut self, length: Option<Length>) -> Result<()> {
        length.map_or(Ok(()), |length| {
            self.patch(length, self.out.len() - length.position - 4)
        })
    }

    /// Writes the header of a member of a mutable type or of an optional member
    /// in XCDR1.
    fn open_member(&mut self, member: &StructMember) -> OpenMember {
        let origin = self.origin;
        let length = match self.version {
            Version::Xcdr1 => {
                self.align(4);
                self.put_u16(XCDR1_SHORT_MUST_UNDERSTAND | XCDR1_PID_EXTENDED);
                self.put_u16(8);
                self.put_u32(if member.must_understand {
                    XCDR1_LONG_MUST_UNDERSTAND | member.id
                } else {
                    member.id
                });
                let length = self.reserve_length();
                self.origin = self.out.len();
                Some(length)
            }
            Version::Xcdr2 => {
                let code = LengthCode::of(&member.ty);
                let header = (code as u32) << 28 | member.id;
                self.put_u32(if member.must_understand {
                    XCDR2_MUST_UNDERSTAND | header
                } else {
                    header
                });
                (code == LengthCode::NextInt).then(|| self.reserve_length())
            }
        };
        OpenMember { length, origin }
    }

    fn close_member(&mut self, member: &OpenMember, is_mutable: bool) -> Result<()> {
        // The length should be exact, but earlier versions of the specification
        // required that it is a multiple of 4. Cyclone DDS does the same to be
        // compatible with other implementations.
        if is_mutable && self.version == Version::Xcdr1 {
            self.align(4);
        }
        self.close(member.length)?;
        self.origin = member.origin;
        Ok(())
    }

    fn put_enum(&mut self, ty: &EnumType, variant_index: u32) -> Result<()> {
        let literal = usize::try_from(variant_index)
            .ok()
            .and_then(|index| ty.literals.get(index))
            .ok_or(CodecError::Mismatch("unknown enum variant"))?;
        self.put_integer(literal.value.into(), ty.size());
        Ok(())
    }

    fn put_discriminator(&mut self, ty: &UnionType, case: &UnionCase) -> Result<()> {
        let size = match &ty.discriminator.0 {
            TypeKind::Primitive(primitive) => primitive.size(),
            TypeKind::Enum(ty) => ty.size(),
            _ => return Err(CodecError::Mismatch("invalid discriminator")),
        };
        self.put_integer(case.discriminator.into(), size);
        Ok(())
    }

    /// Writes consecutive elements that are represented by a [`u8`].
    fn put_bytes(&mut self, ty: &Type, bytes: &[u8]) -> Result<()> {
        match &ty.0 {
            TypeKind::Sequence(element, bound) if is_u8(element) => {
                if !is_within_bound(bytes.len(), *bound) {
                    return Err(CodecError::TooLong);
                }
                self.put_length(bytes.len())?;
            }
            TypeKind::Array(element, length)
                if is_u8(element) && usize::try_from(*length) == Ok(bytes.len()) => {}
            _ => return Err(CodecError::Mismatch("unexpected bytes")),
        }
        self.out.extend_from_slice(bytes);
        Ok(())
    }
}

pub(crate) const fn is_u8(ty: &Type) -> bool {
    matches!(&ty.0, TypeKind::Primitive(primitive) if primitive.is_u8())
}

/// Defines how the length of a member of a mutable type is determined in XCDR2.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LengthCode {
    Bytes1 = 0,
    Bytes2 = 1,
    Bytes4 = 2,
    Bytes8 = 3,
    /// The length is stored in front of the value.
    NextInt = 4,
    /// The value starts with its length in bytes.
    AlsoNextInt = 5,
    /// The value starts with its length in multiples of 4 bytes.
    AlsoNextInt4 = 6,
    /// The value starts with its length in multiples of 8 bytes.
    AlsoNextInt8 = 7,
}

impl LengthCode {
    /// Returns the same length codes as Cyclone DDS does.
    fn of(ty: &Type) -> Self {
        let with_size = |size| match size {
            1 => Self::Bytes1,
            2 => Self::Bytes2,
            4 => Self::Bytes4,
            _ => Self::Bytes8,
        };
        match &ty.0 {
            TypeKind::Primitive(primitive) => with_size(primitive.size()),
            TypeKind::Enum(ty) => with_size(ty.size()),
            TypeKind::String(_) => Self::AlsoNextInt,
            TypeKind::Sequence(element, _) => match &element.0 {
                TypeKind::Primitive(primitive) => match primitive.size() {
                    1 => Self::AlsoNextInt,
                    2 => Self::NextInt,
                    4 => Self::AlsoNextInt4,
                    _ => Self::AlsoNextInt8,
                },
                _ => Self::AlsoNextInt,
            },
            TypeKind::Array(..) if !ty.innermost_element().is_primitive() => Self::AlsoNextInt,
            TypeKind::Array(..)
            | TypeKind::Struct(_)
            | TypeKind::Union(_)
            | TypeKind::Optional(_) => Self::NextInt,
        }
    }
}

/// The context in which a value appears.
#[derive(Clone, Copy, Debug)]
enum Slot<'ty> {
    Value,
    /// The value is an array in a multi-dimensional array.
    InnerArray,
    /// The value is an optional member, whose header was not written yet.
    Optional {
        member: &'ty StructMember,
        is_mutable: bool,
    },
    /// The value is a struct of which only the member with this index is
    /// serialized.
    OnlyMember(usize),
}

#[derive(Debug)]
struct ValueSerializer<'a, 'ty> {
    encoder: &'a mut Encoder,
    ty: &'ty Type,
    slot: Slot<'ty>,
}

impl<'a, 'ty> ValueSerializer<'a, 'ty> {
    /// Checks that the value is not optional.
    #[inline]
    const fn required(self) -> Result<Self> {
        match self.slot {
            Slot::Optional { .. } => Err(EXPECTED_OPTION),
            Slot::Value | Slot::InnerArray | Slot::OnlyMember(_) => Ok(self),
        }
    }

    #[inline]
    fn put<const N: usize>(
        self,
        primitive: Primitive,
        big_endian: [u8; N],
        little_endian: [u8; N],
    ) -> Result<()> {
        match (self.slot, &self.ty.0) {
            (Slot::Value | Slot::InnerArray, TypeKind::Primitive(expected))
                if *expected == primitive =>
            {
                self.encoder.put(big_endian, little_endian);
                Ok(())
            }
            (Slot::Optional { .. }, _) => Err(EXPECTED_OPTION),
            _ => Err(CodecError::Mismatch("unexpected primitive type")),
        }
    }

    fn structure(self) -> Result<Compound<'a, 'ty>> {
        let Self { encoder, ty, slot } = self.required()?;
        let TypeKind::Struct(ty) = &ty.0 else {
            return Err(CodecError::Mismatch("unexpected struct"));
        };
        let length = encoder.delimit_aggregate(ty.extensibility);
        Ok(Compound {
            encoder,
            length,
            state: CompoundState::Struct {
                ty,
                index: 0,
                selected: match slot {
                    Slot::OnlyMember(index) => Some(index),
                    _ => None,
                },
            },
        })
    }
}

macro_rules! serialize_primitive {
    ($($method:ident, $ty:ty, $primitive:ident);* $(;)?) => {
        $(
            #[inline]
            fn $method(self, value: $ty) -> Result<()> {
                self.put(
                    Primitive::$primitive,
                    value.to_be_bytes(),
                    value.to_le_bytes(),
                )
            }
        )*
    };
}

impl<'a, 'ty> Serializer for ValueSerializer<'a, 'ty> {
    type Error = CodecError;
    type Ok = ();
    type SerializeMap = Impossible<(), CodecError>;
    type SerializeSeq = Compound<'a, 'ty>;
    type SerializeStruct = Compound<'a, 'ty>;
    type SerializeStructVariant = Impossible<(), CodecError>;
    type SerializeTuple = Compound<'a, 'ty>;
    type SerializeTupleStruct = Impossible<(), CodecError>;
    type SerializeTupleVariant = Impossible<(), CodecError>;

    serialize_primitive! {
        serialize_i8, i8, Int8;
        serialize_i16, i16, Int16;
        serialize_i32, i32, Int32;
        serialize_i64, i64, Int64;
        serialize_u16, u16, UInt16;
        serialize_u32, u32, UInt32;
        serialize_u64, u64, UInt64;
        serialize_f32, f32, Float32;
        serialize_f64, f64, Float64;
    }

    fn is_human_readable(&self) -> bool {
        false
    }

    fn serialize_bool(self, value: bool) -> Result<()> {
        let value = [u8::from(value)];
        self.put(Primitive::Boolean, value, value)
    }

    #[inline]
    fn serialize_u8(self, value: u8) -> Result<()> {
        match (self.slot, is_u8(self.ty)) {
            (Slot::Value | Slot::InnerArray, true) => {
                self.encoder.out.push(value);
                Ok(())
            }
            (Slot::Optional { .. }, _) => Err(EXPECTED_OPTION),
            _ => Err(CodecError::Mismatch("unexpected primitive type")),
        }
    }

    fn serialize_char(self, _: char) -> Result<()> {
        Err(CodecError::Mismatch("unexpected character"))
    }

    fn serialize_str(self, value: &str) -> Result<()> {
        let this = self.required()?;
        let TypeKind::String(bound) = this.ty.0 else {
            return Err(CodecError::Mismatch("unexpected string"));
        };
        if !is_within_bound(value.len(), bound) {
            return Err(CodecError::TooLong);
        }
        // Applications in C would consider this to be the end of the string.
        if value.as_bytes().contains(&0) {
            return Err(CodecError::NullCharacter);
        }
        this.encoder.put_length(value.len() + 1)?;
        this.encoder.out.extend_from_slice(value.as_bytes());
        this.encoder.out.push(0);
        Ok(())
    }

    fn serialize_bytes(self, value: &[u8]) -> Result<()> {
        let this = self.required()?;
        this.encoder.put_bytes(this.ty, value)
    }

    fn serialize_none(self) -> Result<()> {
        let Slot::Optional { member, is_mutable } = self.slot else {
            return Err(CodecError::Mismatch("unexpected option"));
        };
        match (is_mutable, self.encoder.version) {
            (true, _) => {}
            (false, Version::Xcdr1) => {
                let member = self.encoder.open_member(member);
                self.encoder.close_member(&member, false)?;
            }
            (false, Version::Xcdr2) => self.encoder.out.push(0),
        }
        Ok(())
    }

    fn serialize_some<T>(self, value: &T) -> Result<()>
    where
        T: Serialize + ?Sized,
    {
        let Slot::Optional { member, is_mutable } = self.slot else {
            return Err(CodecError::Mismatch("unexpected option"));
        };
        if !is_mutable && self.encoder.version == Version::Xcdr2 {
            self.encoder.out.push(1);
            value.serialize(self.encoder.value(self.ty))
        } else {
            let member = self.encoder.open_member(member);
            value.serialize(self.encoder.value(self.ty))?;
            self.encoder.close_member(&member, is_mutable)
        }
    }

    fn serialize_unit(self) -> Result<()> {
        Err(CodecError::Mismatch("unexpected unit"))
    }

    fn serialize_unit_struct(self, _: &'static str) -> Result<()> {
        self.serialize_unit()
    }

    fn serialize_unit_variant(
        self,
        _: &'static str,
        variant_index: u32,
        _: &'static str,
    ) -> Result<()> {
        let this = self.required()?;
        match &this.ty.0 {
            TypeKind::Enum(ty) => this.encoder.put_enum(ty, variant_index),
            TypeKind::Union(ty) => {
                let case = union_case(ty, variant_index)?;
                if case.ty.is_some() {
                    return Err(CodecError::Mismatch("expected a value for the variant"));
                }
                let length = this.encoder.delimit_aggregate(ty.extensibility);
                this.encoder.put_discriminator(ty, case)?;
                this.encoder.close(length)
            }
            _ => Err(CodecError::Mismatch("unexpected enum variant")),
        }
    }

    fn serialize_newtype_struct<T>(self, _: &'static str, value: &T) -> Result<()>
    where
        T: Serialize + ?Sized,
    {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T>(
        self,
        _: &'static str,
        variant_index: u32,
        _: &'static str,
        value: &T,
    ) -> Result<()>
    where
        T: Serialize + ?Sized,
    {
        let this = self.required()?;
        let TypeKind::Union(ty) = &this.ty.0 else {
            return Err(CodecError::Mismatch("unexpected enum variant"));
        };
        let case = union_case(ty, variant_index)?;
        let case_ty = case
            .ty
            .as_ref()
            .ok_or(CodecError::Mismatch("unexpected value for the variant"))?;
        let length = this.encoder.delimit_aggregate(ty.extensibility);
        this.encoder.put_discriminator(ty, case)?;
        this.encoder
            .write(value, case_ty)
            .map_err(|error| error.in_member(&case.name))?;
        this.encoder.close(length)
    }

    fn serialize_seq(self, _: Option<usize>) -> Result<Compound<'a, 'ty>> {
        let Self { encoder, ty, .. } = self.required()?;
        let TypeKind::Sequence(element, bound) = &ty.0 else {
            return Err(CodecError::Mismatch("unexpected sequence"));
        };
        let length = encoder.delimit(!element.is_primitive());
        let count = encoder.reserve_length();
        Ok(Compound {
            encoder,
            length,
            state: CompoundState::Sequence {
                element,
                bound: *bound,
                count,
                written: 0,
            },
        })
    }

    /// Avoids the overhead of [`Compound`] for sequences of primitive types,
    /// which can be very long.
    fn collect_seq<I>(self, iter: I) -> Result<()>
    where
        I: IntoIterator<Item: Serialize>,
    {
        let iter = iter.into_iter();
        let (minimum, _) = iter.size_hint();
        match &self.ty.0 {
            TypeKind::Sequence(element, bound)
                if let TypeKind::Primitive(primitive) = &element.0 =>
            {
                let Self { encoder, .. } = self.required()?;
                let count = encoder.reserve_length();
                encoder
                    .out
                    .reserve(minimum.saturating_mul(primitive.size()));
                let mut written = 0;
                for value in iter {
                    value.serialize(encoder.value(element))?;
                    written += 1;
                }
                if !is_within_bound(written, *bound) {
                    return Err(CodecError::TooLong);
                }
                encoder.patch(count, written)
            }
            _ => {
                let mut sequence = self.serialize_seq(Some(minimum))?;
                for value in iter {
                    sequence.element(&value)?;
                }
                sequence.finish()
            }
        }
    }

    fn serialize_tuple(self, length: usize) -> Result<Compound<'a, 'ty>> {
        match &self.ty.0 {
            TypeKind::Array(element, expected) if usize::try_from(*expected) == Ok(length) => {
                let Self { encoder, ty, slot } = self.required()?;
                // Only the outermost array has a header.
                let is_outermost = !matches!(slot, Slot::InnerArray);
                Ok(Compound {
                    length: encoder.delimit(is_outermost && !ty.innermost_element().is_primitive()),
                    encoder,
                    state: CompoundState::Array { element },
                })
            }
            // Keys may be represented by a tuple.
            TypeKind::Struct(_) => self.structure(),
            _ => Err(CodecError::Mismatch("unexpected tuple")),
        }
    }

    fn serialize_tuple_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Impossible<(), CodecError>> {
        Err(CodecError::Mismatch("unexpected tuple struct"))
    }

    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Impossible<(), CodecError>> {
        Err(CodecError::Mismatch("unexpected tuple variant"))
    }

    fn serialize_map(self, _: Option<usize>) -> Result<Impossible<(), CodecError>> {
        Err(CodecError::Mismatch("unexpected map"))
    }

    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Compound<'a, 'ty>> {
        self.structure()
    }

    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Impossible<(), CodecError>> {
        Err(CodecError::Mismatch("unexpected struct variant"))
    }
}

fn union_case(ty: &UnionType, variant_index: u32) -> Result<&UnionCase> {
    usize::try_from(variant_index)
        .ok()
        .and_then(|index| ty.cases.get(index))
        .ok_or(CodecError::Mismatch("unknown enum variant"))
}

/// Serializes the elements of a collection or the members of a struct.
#[derive(Debug)]
struct Compound<'a, 'ty> {
    encoder: &'a mut Encoder,
    /// The length in bytes for delimited values.
    length: Option<Length>,
    state: CompoundState<'ty>,
}

#[derive(Debug)]
enum CompoundState<'ty> {
    Sequence {
        element: &'ty Type,
        bound: Option<u32>,
        count: Length,
        written: usize,
    },
    Array {
        element: &'ty Type,
    },
    Struct {
        ty: &'ty StructType,
        index: usize,
        /// The index of the only member to serialize or [`None`] for all of
        /// them.
        selected: Option<usize>,
    },
}

impl Compound<'_, '_> {
    #[inline]
    fn element<T>(&mut self, value: &T) -> Result<()>
    where
        T: Serialize + ?Sized,
    {
        match &mut self.state {
            CompoundState::Sequence {
                element, written, ..
            } => {
                *written += 1;
                self.encoder.write(value, element)
            }
            CompoundState::Array { element } if matches!(element.0, TypeKind::Struct(_)) => {
                self.encoder.write(value, element)
            }
            CompoundState::Array { element } => value.serialize(ValueSerializer {
                encoder: self.encoder,
                ty: element,
                slot: Slot::InnerArray,
            }),
            CompoundState::Struct {
                ty,
                index,
                selected,
            } => {
                let Some(member) = ty.members.get(*index) else {
                    return Err(CodecError::Mismatch("too many struct members"));
                };
                let is_selected = selected.is_none_or(|selected| selected == *index);
                *index += 1;
                if !is_selected {
                    return Ok(());
                }
                Self::member(self.encoder, ty, member, value)
                    .map_err(|error| error.in_member(&member.name))
            }
        }
    }

    fn member<T>(
        encoder: &mut Encoder,
        ty: &StructType,
        member: &StructMember,
        value: &T,
    ) -> Result<()>
    where
        T: Serialize + ?Sized,
    {
        if member.is_omitted {
            return Ok(());
        }
        if encoder.is_key_hash {
            return encoder.write(value, &member.ty);
        }

        let is_mutable = ty.extensibility == Extensibility::Mutable;
        if member.is_optional {
            value.serialize(ValueSerializer {
                encoder,
                ty: &member.ty,
                slot: Slot::Optional { member, is_mutable },
            })
        } else if is_mutable {
            let open = encoder.open_member(member);
            value.serialize(encoder.value(&member.ty))?;
            encoder.close_member(&open, true)
        } else {
            value.serialize(encoder.value(&member.ty))
        }
    }

    fn finish(self) -> Result<()> {
        match self.state {
            CompoundState::Sequence {
                bound,
                count,
                written,
                ..
            } => {
                if !is_within_bound(written, bound) {
                    return Err(CodecError::TooLong);
                }
                self.encoder.patch(count, written)?;
            }
            CompoundState::Array { .. } => {}
            CompoundState::Struct { ty, index, .. } => {
                if index != ty.members.len() {
                    return Err(CodecError::Mismatch("missing struct members"));
                }
                if ty.extensibility == Extensibility::Mutable
                    && self.encoder.version == Version::Xcdr1
                {
                    self.encoder.align(4);
                    self.encoder
                        .put_u16(XCDR1_SHORT_MUST_UNDERSTAND | XCDR1_PID_LIST_END);
                    self.encoder.put_u16(0);
                }
            }
        }
        self.encoder.close(self.length)
    }
}

impl SerializeSeq for Compound<'_, '_> {
    type Error = CodecError;
    type Ok = ();

    fn serialize_element<T>(&mut self, value: &T) -> Result<()>
    where
        T: Serialize + ?Sized,
    {
        self.element(value)
    }

    fn end(self) -> Result<()> {
        self.finish()
    }
}

impl SerializeTuple for Compound<'_, '_> {
    type Error = CodecError;
    type Ok = ();

    fn serialize_element<T>(&mut self, value: &T) -> Result<()>
    where
        T: Serialize + ?Sized,
    {
        self.element(value)
    }

    fn end(self) -> Result<()> {
        self.finish()
    }
}

impl SerializeStruct for Compound<'_, '_> {
    type Error = CodecError;
    type Ok = ();

    fn serialize_field<T>(&mut self, _: &'static str, value: &T) -> Result<()>
    where
        T: Serialize + ?Sized,
    {
        self.element(value)
    }

    fn skip_field(&mut self, _: &'static str) -> Result<()> {
        Err(CodecError::Mismatch("struct members can't be skipped"))
    }

    fn end(self) -> Result<()> {
        self.finish()
    }
}
