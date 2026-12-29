//! A [`serde`] deserializer that decodes values according to the description of
//! their type.

use serde::de::value::U32Deserializer;
use serde::de::{DeserializeSeed, Deserializer, EnumAccess, SeqAccess, VariantAccess, Visitor};
use serde::forward_to_deserialize_any;

use crate::cdr_bounds::Padding;
use crate::internal::cdr::default::{DefaultDeserializer, variant_index};
use crate::internal::cdr::encoder::{
    XCDR1_LONG_MUST_UNDERSTAND, XCDR1_PID_EXTENDED, XCDR1_PID_LIST_END,
    XCDR1_SHORT_MUST_UNDERSTAND, XCDR2_MUST_UNDERSTAND, encoding_identifier, is_u8,
};
use crate::internal::cdr::layout::key_holder_order;
use crate::internal::codec_error::CodecError;
use crate::internal::ffi::serdata_ops::DDSI_RTPS_HEADER_SIZE;
use crate::xtypes::schema::{EnumType, StructMember, UnionCase, is_within_bound};
use crate::xtypes::{Extensibility, Primitive, StructType, Type, TypeKind, Version};

type Result<T, E = CodecError> = std::result::Result<T, E>;

/// The positions of the members of a struct that are present.
type MemberRanges = Vec<Option<std::ops::Range<usize>>>;

/// The bits of a parameter id in XCDR1 that identify the parameter.
const XCDR1_PID_MASK: u16 = 0x3fff;

/// The first parameter id in XCDR1 that is reserved.
const XCDR1_PID_FIRST_RESERVED: u16 = 0x3f03;

/// The bits that contain the id of a member.
const MEMBER_ID_MASK: u32 = 0x0fff_ffff;

const UNKNOWN_DISCRIMINATOR: CodecError = CodecError::Malformed("no variant for the discriminator");

/// The encoding that is stored in the header of a serialized sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Encapsulation {
    pub(crate) version: Version,
    big_endian: bool,
}

impl Encapsulation {
    /// Splits the serialized data of a type with the given extensibility into
    /// the encoding and the payload without padding.
    ///
    /// The header also contains the format, i.e. whether the data is plain CDR,
    /// delimited CDR or a parameter list. Any other format than the one of the
    /// type is rejected because the data would be misinterpreted.
    pub(crate) fn split(data: &[u8], extensibility: Extensibility) -> Result<(Self, &[u8])> {
        let (header, payload) = data
            .split_at_checked(DDSI_RTPS_HEADER_SIZE)
            .ok_or(CodecError::UnexpectedEnd)?;
        let &[0, identifier, _, options] = header else {
            return Err(CodecError::Malformed("unknown encapsulation"));
        };
        let version = match identifier {
            0x00..=0x03 => Version::Xcdr1,
            0x06..=0x0b => Version::Xcdr2,
            _ => return Err(CodecError::Malformed("unknown encapsulation")),
        };
        let big_endian = identifier % 2 == 0;
        let expected = encoding_identifier(version, extensibility);
        if identifier != expected + u8::from(!big_endian) {
            return Err(CodecError::Malformed(
                "the encapsulation does not match the extensibility of the type",
            ));
        }
        let padding = usize::from(options & 0x03);
        let length = payload
            .len()
            .checked_sub(padding)
            .ok_or(CodecError::UnexpectedEnd)?;
        Ok((
            Self {
                version,
                big_endian,
            },
            payload.get(..length).unwrap_or_default(),
        ))
    }
}

/// Decodes data for which the position of the members may be known up front.
#[derive(Clone, Debug)]
pub(crate) struct Decoder<'de> {
    data: &'de [u8],
    position: usize,
    end: usize,
    /// The position that the alignment is relative to.
    origin: usize,
    encapsulation: Encapsulation,
    prevent_type_widening: bool,
    /// Whether structs and unions are serialized as if they were final with
    /// members that are ordered by their id.
    is_key_hash: bool,
}

impl<'de> Decoder<'de> {
    /// Creates a decoder for a sample or a key.
    pub(crate) const fn new(
        encapsulation: Encapsulation,
        payload: &'de [u8],
        prevent_type_widening: bool,
    ) -> Self {
        Self {
            data: payload,
            position: 0,
            end: payload.len(),
            origin: 0,
            encapsulation,
            prevent_type_widening,
            is_key_hash: false,
        }
    }

    /// Creates a decoder for the contents of a key hash that is not an MD5
    /// digest.
    pub(crate) const fn from_key_hash(key_hash: &'de [u8]) -> Self {
        let encapsulation = Encapsulation {
            version: Version::Xcdr2,
            big_endian: true,
        };
        let mut decoder = Self::new(encapsulation, key_hash, false);
        decoder.is_key_hash = true;
        decoder
    }

    /// Returns the deserializer for the value that is encoded in the data.
    #[inline]
    pub(crate) const fn deserializer<'a, 'ty>(
        &'a mut self,
        ty: &'ty Type,
    ) -> ValueDeserializer<'a, 'de, 'ty> {
        ValueDeserializer {
            decoder: self,
            ty,
            slot: Slot::Value,
        }
    }

    /// Checks that all of the data was used after decoding a value of type `ty`.
    ///
    /// Final types can't be extended by the writer, so any remaining data means
    /// that the writer uses a different encoding, e.g. because its type has no
    /// description. Padding up to a multiple of 4 is accepted since not every
    /// writer stores its size in the encapsulation header.
    pub(crate) fn finish(&self, ty: &Type) -> Result<()> {
        if ty.extensibility() == Extensibility::Final && self.end > self.position.with_padding(4) {
            Err(CodecError::Malformed("unexpected data after the value"))
        } else {
            Ok(())
        }
    }

    const fn version(&self) -> Version {
        self.encapsulation.version
    }

    const fn remaining(&self) -> usize {
        self.end.saturating_sub(self.position)
    }

    #[inline]
    const fn align(&mut self, alignment: usize) {
        let position = self.position - self.origin;
        self.position += self.version().padding(position, alignment);
    }

    #[inline]
    fn take(&mut self, length: usize) -> Result<&'de [u8]> {
        // Creating an error is expensive compared to reading a primitive value,
        // so only do this if it is needed.
        let end = self.position.saturating_add(length);
        match self.data.get(self.position..end) {
            Some(bytes) if end <= self.end => {
                self.position = end;
                Ok(bytes)
            }
            _ => Err(CodecError::UnexpectedEnd),
        }
    }

    /// Reads an aligned value and returns its little-endian representation.
    #[inline]
    fn get<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.align(N);
        let Some(bytes) = self.take(N)?.first_chunk::<N>() else {
            return Err(CodecError::UnexpectedEnd);
        };
        let mut bytes = *bytes;
        if self.encapsulation.big_endian {
            bytes.reverse();
        }
        Ok(bytes)
    }

    fn get_u16(&mut self) -> Result<u16> {
        self.get().map(u16::from_le_bytes)
    }

    fn get_u32(&mut self) -> Result<u32> {
        self.get().map(u32::from_le_bytes)
    }

    fn get_length(&mut self) -> Result<usize> {
        self.get_u32()
            .and_then(|length| usize::try_from(length).map_err(|_error| CodecError::TooLong))
    }

    fn get_bool(&mut self) -> Result<bool> {
        match self.get()? {
            [0] => Ok(false),
            [1] => Ok(true),
            [_] => Err(CodecError::Malformed("invalid boolean")),
        }
    }

    /// Reads an enum and returns the index of the literal and its value.
    fn get_literal(&mut self, ty: &EnumType) -> Result<(usize, i32)> {
        let value = match ty.size() {
            1 => i8::from_le_bytes(self.get()?).into(),
            2 => i16::from_le_bytes(self.get()?).into(),
            _ => i32::from_le_bytes(self.get()?),
        };
        ty.literals
            .iter()
            .position(|literal| literal.value == value)
            .map(|index| (index, value))
            .ok_or(CodecError::Malformed("unknown enum literal"))
    }

    fn get_discriminator(&mut self, ty: &Type) -> Result<i64> {
        match &ty.0 {
            TypeKind::Primitive(primitive) => match primitive {
                Primitive::Boolean => self.get_bool().map(i64::from),
                Primitive::Byte | Primitive::Char8 | Primitive::UInt8 => {
                    self.get().map(u8::from_le_bytes).map(i64::from)
                }
                Primitive::Int8 => self.get().map(i8::from_le_bytes).map(i64::from),
                Primitive::Int16 => self.get().map(i16::from_le_bytes).map(i64::from),
                Primitive::UInt16 => self.get().map(u16::from_le_bytes).map(i64::from),
                Primitive::Int32 => self.get().map(i32::from_le_bytes).map(i64::from),
                Primitive::UInt32 => self.get().map(u32::from_le_bytes).map(i64::from),
                Primitive::Int64 => self.get().map(i64::from_le_bytes),
                Primitive::UInt64 => self
                    .get()
                    .map(u64::from_le_bytes)
                    // Labels never exceed the range of an `i32`.
                    .map(|value| i64::try_from(value).unwrap_or(i64::MAX)),
                Primitive::Float32 | Primitive::Float64 => {
                    Err(CodecError::Mismatch("invalid discriminator"))
                }
            },
            TypeKind::Enum(ty) => self.get_literal(ty).map(|(_index, value)| value.into()),
            _ => Err(CodecError::Mismatch("invalid discriminator")),
        }
    }

    fn get_str(&mut self, bound: Option<u32>) -> Result<&'de str> {
        let length = self.get_length()?;
        // The length includes the terminator, but accept strings without one if
        // they are empty.
        let bytes = match self.take(length)? {
            [] => &[],
            [bytes @ .., 0] => bytes,
            _ => return Err(CodecError::Malformed("unterminated string")),
        };
        if !is_within_bound(bytes.len(), bound) {
            return Err(CodecError::TooLong);
        }
        // The encoder rejects these strings as well. Every sample that is received
        // has to be serializable, because Cyclone DDS requests its size.
        if bytes.contains(&0) {
            return Err(CodecError::NullCharacter);
        }
        std::str::from_utf8(bytes).map_err(|_error| CodecError::Malformed("invalid UTF-8"))
    }

    /// Reads consecutive elements that are represented by a [`u8`].
    fn get_bytes(&mut self, ty: &Type) -> Result<&'de [u8]> {
        let length = match &ty.0 {
            TypeKind::Sequence(element, bound) if is_u8(element) => {
                let length = self.get_length()?;
                if !is_within_bound(length, *bound) {
                    return Err(CodecError::TooLong);
                }
                length
            }
            TypeKind::Array(element, length) if is_u8(element) => {
                usize::try_from(*length).map_err(|_error| CodecError::TooLong)?
            }
            _ => return Err(CodecError::Mismatch("unexpected bytes")),
        };
        self.take(length)
    }

    /// Restricts the decoder to the next `length` bytes while calling
    /// `decode` and skips the rest of them afterwards.
    fn with_limit<R>(
        &mut self,
        length: usize,
        decode: impl FnOnce(&mut Self) -> Result<R>,
    ) -> Result<R> {
        if length > self.remaining() {
            return Err(CodecError::UnexpectedEnd);
        }
        let outer_end = self.end;
        self.end = self.position + length;
        let result = decode(self);
        self.position = self.end;
        self.end = outer_end;
        result
    }

    /// Like [`with_limit`](Self::with_limit), but `decode` has to use all of the
    /// bytes.
    ///
    /// Only appendable and mutable types can contain additional data from a
    /// newer version of the type. Everywhere else a different length means that
    /// the data is malformed.
    fn with_exact_length<R>(
        &mut self,
        length: usize,
        decode: impl FnOnce(&mut Self) -> Result<R>,
    ) -> Result<R> {
        self.with_limit(length, |decoder| {
            let value = decode(decoder)?;
            if decoder.remaining() == 0 {
                Ok(value)
            } else {
                Err(CodecError::Malformed(
                    "the value is shorter than its length",
                ))
            }
        })
    }

    /// Calls `decode` for the contents of a sequence or an array, which is
    /// preceded by its length if the encoding requires it.
    fn collection<R>(
        &mut self,
        is_delimited: bool,
        decode: impl FnOnce(&mut Self) -> Result<R>,
    ) -> Result<R> {
        if is_delimited && self.version() == Version::Xcdr2 {
            let length = self.get_length()?;
            self.with_exact_length(length, decode)
        } else {
            decode(self)
        }
    }

    /// Calls `decode` for a value that is preceded by its length if the
    /// encoding requires it.
    fn delimited<R>(
        &mut self,
        is_delimited: bool,
        decode: impl FnOnce(&mut Self) -> Result<R>,
    ) -> Result<R> {
        if is_delimited && self.version() == Version::Xcdr2 {
            let length = self.get_length()?;
            self.with_limit(length, decode)
        } else {
            decode(self)
        }
    }

    /// Reads the header of a parameter in XCDR1.
    fn get_parameter(&mut self) -> Result<Parameter> {
        self.align(4);
        let short_id = self.get_u16()?;
        let short_length = self.get_u16()?;
        let parameter = match short_id & XCDR1_PID_MASK {
            XCDR1_PID_LIST_END => return Ok(Parameter::ListEnd),
            XCDR1_PID_EXTENDED => {
                if short_length != 8 {
                    return Err(CodecError::Malformed("invalid parameter header"));
                }
                let id = self.get_u32()?;
                Parameter::Member {
                    id: Some(id & MEMBER_ID_MASK),
                    must_understand: id & XCDR1_LONG_MUST_UNDERSTAND != 0,
                    length: self.get_length()?,
                }
            }
            id => Parameter::Member {
                id: (id < XCDR1_PID_FIRST_RESERVED).then(|| id.into()),
                must_understand: short_id & XCDR1_SHORT_MUST_UNDERSTAND != 0,
                length: short_length.into(),
            },
        };
        Ok(parameter)
    }

    /// Reads the header of a member of a mutable type in XCDR2.
    fn get_member_header(&mut self) -> Result<Parameter> {
        let header = self.get_u32()?;
        let code = (header >> 28) & 0x7;
        let length = match code {
            0..=3 => 1 << code,
            4 => self.get_length()?,
            _ => {
                // The length is part of the value.
                let position = self.position;
                let length = self.get_length()?;
                self.position = position;
                let element_size = match code {
                    5 => 1,
                    6 => 4,
                    _ => 8,
                };
                length
                    .checked_mul(element_size)
                    .and_then(|length| length.checked_add(4))
                    .ok_or(CodecError::TooLong)?
            }
        };
        Ok(Parameter::Member {
            id: Some(header & MEMBER_ID_MASK),
            must_understand: header & XCDR2_MUST_UNDERSTAND != 0,
            length,
        })
    }

    /// Determines the positions of the members of a mutable struct.
    fn scan_members(&mut self, ty: &StructType) -> Result<MemberRanges> {
        let mut ranges = vec![None; ty.members.len()];
        let mut next_index = 0;
        loop {
            let parameter = match self.version() {
                Version::Xcdr1 => self.get_parameter()?,
                Version::Xcdr2 if self.remaining() == 0 => Parameter::ListEnd,
                Version::Xcdr2 => self.get_member_header()?,
            };
            let Parameter::Member {
                id,
                must_understand,
                length,
            } = parameter
            else {
                return Ok(ranges);
            };

            let start = self.position;
            self.take(length)?;
            // The members usually have the same order as in the type.
            let is_member = |member: &StructMember| Some(member.id) == id;
            let index = if ty.members.get(next_index).is_some_and(is_member) {
                Some(next_index)
            } else {
                ty.members.iter().position(is_member)
            };
            if let Some(index) = index {
                next_index = index + 1;
            }
            let range = index.and_then(|index| ranges.get_mut(index));
            match range {
                Some(Some(_)) => return Err(CodecError::Malformed("duplicate member")),
                Some(range) => *range = Some(start..self.position),
                None if must_understand => {
                    return Err(CodecError::Malformed("unknown member must be understood"));
                }
                None => {}
            }
        }
    }

    /// Determines the positions of the members of a struct in a key hash and
    /// moves to its end.
    fn scan_key_holder(&mut self, ty: &StructType) -> Result<MemberRanges> {
        let mut ranges = vec![None; ty.members.len()];
        for index in key_holder_order(ty) {
            if let (Some(member), Some(range)) = (ty.members.get(index), ranges.get_mut(index)) {
                let start = self.position;
                self.skip(&member.ty)?;
                *range = Some(start..self.position);
            }
        }
        Ok(ranges)
    }

    /// Skips a value in a key hash or in at most 3 bytes of XCDR1.
    ///
    /// The latter are not sufficient for any value that starts with a length or
    /// a header, so these are only supported in key hashes.
    fn skip(&mut self, ty: &Type) -> Result<()> {
        match &ty.0 {
            TypeKind::Primitive(primitive) => self.skip_elements(primitive.size(), 1),
            TypeKind::Enum(ty) => self.get_literal(ty).map(|_literal| ()),
            TypeKind::String(_) => {
                let length = self.get_length()?;
                self.skip_elements(1, length)
            }
            TypeKind::Sequence(element, _) => {
                // This is either the number of elements or the size in bytes.
                let length = self.get_length()?;
                match &element.0 {
                    TypeKind::Primitive(primitive) => self.skip_elements(primitive.size(), length),
                    _ => self.skip_elements(1, length),
                }
            }
            TypeKind::Array(element, length) => {
                if self.version() == Version::Xcdr1 || ty.innermost_element().is_primitive() {
                    (0..*length).try_for_each(|_index| self.skip(element))
                } else {
                    let length = self.get_length()?;
                    self.skip_elements(1, length)
                }
            }
            TypeKind::Struct(ty) if self.is_key_hash => self.scan_key_holder(ty).map(|_ranges| ()),
            TypeKind::Struct(ty) => {
                if ty.extensibility == Extensibility::Mutable
                    || ty.members.iter().any(|member| member.is_optional)
                {
                    return Err(CodecError::UnexpectedEnd);
                }
                ty.members
                    .iter()
                    .try_for_each(|member| self.skip(&member.ty))
            }
            TypeKind::Union(ty) => {
                let discriminator = self.get_discriminator(&ty.discriminator)?;
                let index = ty.select(discriminator).ok_or(UNKNOWN_DISCRIMINATOR)?;
                ty.cases
                    .get(index)
                    .and_then(|case| case.ty.as_ref())
                    .map_or(Ok(()), |ty| self.skip(ty))
            }
            TypeKind::Optional(_) => Err(CodecError::Mismatch("unexpected option")),
        }
    }

    fn skip_elements(&mut self, size: usize, length: usize) -> Result<()> {
        if length > 0 {
            self.align(size);
            self.take(size.checked_mul(length).ok_or(CodecError::TooLong)?)?;
        }
        Ok(())
    }

    /// Calls `decode` for a struct or a union.
    fn aggregate<R>(
        &mut self,
        extensibility: Extensibility,
        decode: impl FnOnce(&mut Self) -> Result<R>,
    ) -> Result<R> {
        let is_delimited = extensibility != Extensibility::Final && !self.is_key_hash;
        self.delimited(is_delimited, decode)
    }

    /// Calls `decode` for the value of a parameter in XCDR1.
    fn parameter_value<R>(
        &mut self,
        length: usize,
        decode: impl FnOnce(&mut Self) -> Result<R>,
    ) -> Result<R> {
        let origin = std::mem::replace(&mut self.origin, self.position);
        let result = self.with_limit(length, decode);
        self.origin = origin;
        result
    }

    /// Whether the data of an appendable struct ends in front of a member.
    ///
    /// In XCDR1 the length can include up to 3 bytes of padding, since earlier
    /// versions of the specification required that it is a multiple of 4. They
    /// can't be distinguished from a small member that is 0, so only treat them
    /// as padding if they are not a valid value of the member.
    fn is_at_end_before(&self, member: &StructMember) -> bool {
        let remaining = self.data.get(self.position..self.end).unwrap_or_default();
        remaining.is_empty()
            || (self.version() == Version::Xcdr1
                && remaining.len() < 4
                && (self.end - self.origin).is_multiple_of(4)
                && remaining.iter().all(|byte| *byte == 0)
                && (member.is_optional || self.clone().skip(&member.ty).is_err()))
    }

    /// Checks whether it is acceptable that a member is missing.
    const fn check_missing(&self, member: &StructMember) -> Result<()> {
        if member.is_key
            || (!member.is_optional && (member.must_understand || self.prevent_type_widening))
        {
            Err(CodecError::Malformed("missing member"))
        } else {
            Ok(())
        }
    }
}

/// The header of a member.
#[derive(Clone, Copy, Debug)]
enum Parameter {
    Member {
        /// The id of the member unless it is reserved.
        id: Option<u32>,
        must_understand: bool,
        length: usize,
    },
    ListEnd,
}

/// The context in which a value appears.
#[derive(Clone, Copy, Debug)]
enum Slot<'ty> {
    Value,
    /// The value is an array in a multi-dimensional array.
    InnerArray,
    /// The value is an optional member and its header was not read yet.
    Optional(&'ty StructMember),
    /// The value is an optional member that is known to be present.
    Present,
}

/// Deserializes a single value.
#[derive(Debug)]
pub(crate) struct ValueDeserializer<'a, 'de, 'ty> {
    decoder: &'a mut Decoder<'de>,
    ty: &'ty Type,
    slot: Slot<'ty>,
}

impl<'de, 'ty> ValueDeserializer<'_, 'de, 'ty> {
    fn optional<V>(self, member: &StructMember, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        let Self { decoder, ty, .. } = self;
        match decoder.version() {
            Version::Xcdr1 => match decoder.get_parameter()? {
                Parameter::Member { id, length, .. } if id == Some(member.id) => {
                    if length == 0 {
                        visitor.visit_none()
                    } else {
                        decoder.parameter_value(length, |decoder| {
                            visitor.visit_some(decoder.deserializer(ty))
                        })
                    }
                }
                _ => Err(CodecError::Malformed("unexpected parameter")),
            },
            Version::Xcdr2 => {
                if decoder.get_bool()? {
                    visitor.visit_some(decoder.deserializer(ty))
                } else {
                    visitor.visit_none()
                }
            }
        }
    }

    fn structure<V>(decoder: &mut Decoder<'de>, ty: &'ty StructType, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        decoder.aggregate(ty.extensibility, |decoder| {
            let ranges = if decoder.is_key_hash {
                Some(decoder.scan_key_holder(ty)?)
            } else if ty.extensibility == Extensibility::Mutable {
                Some(decoder.scan_members(ty)?)
            } else {
                None
            };
            let end = decoder.position;
            let value = visitor.visit_seq(Members {
                decoder,
                ty,
                index: 0,
                ranges: ranges.as_deref(),
            })?;
            if ranges.is_some() {
                decoder.position = end;
            }
            Ok(value)
        })
    }
}

/// Deserializes numbers without considering any other type first.
macro_rules! deserialize_number {
    ($($primitive:pat => $method:ident, $visit:ident, $ty:ty);* $(;)?) => {
        $(
            #[inline]
            fn $method<V>(self, visitor: V) -> Result<V::Value>
            where
                V: Visitor<'de>,
            {
                match (self.slot, &self.ty.0) {
                    (Slot::Value | Slot::InnerArray, TypeKind::Primitive($primitive)) => {
                        visitor.$visit(<$ty>::from_le_bytes(self.decoder.get()?))
                    }
                    _ => self.deserialize_any(visitor),
                }
            }
        )*
    };
}

impl<'de> Deserializer<'de> for ValueDeserializer<'_, 'de, '_> {
    type Error = CodecError;

    // The description of the type determines how the data is interpreted, so the
    // hints can be ignored for most of the types.
    forward_to_deserialize_any! {
        bool i128 u128 char str string option unit unit_struct seq tuple
        tuple_struct map struct enum identifier ignored_any
    }

    // Use the hints for numbers because large collections of them are common.
    deserialize_number! {
        Primitive::Int8 => deserialize_i8, visit_i8, i8;
        Primitive::Int16 => deserialize_i16, visit_i16, i16;
        Primitive::Int32 => deserialize_i32, visit_i32, i32;
        Primitive::Int64 => deserialize_i64, visit_i64, i64;
        Primitive::Byte | Primitive::Char8 | Primitive::UInt8 => deserialize_u8, visit_u8, u8;
        Primitive::UInt16 => deserialize_u16, visit_u16, u16;
        Primitive::UInt32 => deserialize_u32, visit_u32, u32;
        Primitive::UInt64 => deserialize_u64, visit_u64, u64;
        Primitive::Float32 => deserialize_f32, visit_f32, f32;
        Primitive::Float64 => deserialize_f64, visit_f64, f64;
    }

    fn is_human_readable(&self) -> bool {
        false
    }

    fn deserialize_any<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        let is_inner_array = match self.slot {
            Slot::Value => false,
            Slot::InnerArray => true,
            Slot::Optional(member) => return self.optional(member, visitor),
            Slot::Present => return visitor.visit_some(self.decoder.deserializer(self.ty)),
        };
        let Self { decoder, ty, .. } = self;

        match &ty.0 {
            TypeKind::Primitive(primitive) => match primitive {
                Primitive::Boolean => visitor.visit_bool(decoder.get_bool()?),
                Primitive::Byte | Primitive::Char8 | Primitive::UInt8 => {
                    visitor.visit_u8(u8::from_le_bytes(decoder.get()?))
                }
                Primitive::Int8 => visitor.visit_i8(i8::from_le_bytes(decoder.get()?)),
                Primitive::Int16 => visitor.visit_i16(i16::from_le_bytes(decoder.get()?)),
                Primitive::UInt16 => visitor.visit_u16(u16::from_le_bytes(decoder.get()?)),
                Primitive::Int32 => visitor.visit_i32(i32::from_le_bytes(decoder.get()?)),
                Primitive::UInt32 => visitor.visit_u32(u32::from_le_bytes(decoder.get()?)),
                Primitive::Int64 => visitor.visit_i64(i64::from_le_bytes(decoder.get()?)),
                Primitive::UInt64 => visitor.visit_u64(u64::from_le_bytes(decoder.get()?)),
                Primitive::Float32 => visitor.visit_f32(f32::from_le_bytes(decoder.get()?)),
                Primitive::Float64 => visitor.visit_f64(f64::from_le_bytes(decoder.get()?)),
            },
            TypeKind::String(bound) => visitor.visit_borrowed_str(decoder.get_str(*bound)?),
            TypeKind::Sequence(element, bound) => {
                decoder.collection(!element.is_primitive(), |decoder| {
                    let remaining = decoder.get_length()?;
                    // Every element takes at least one byte, so this detects
                    // lengths that are obviously wrong early.
                    if remaining > decoder.remaining() {
                        return Err(CodecError::UnexpectedEnd);
                    }
                    if !is_within_bound(remaining, *bound) {
                        return Err(CodecError::TooLong);
                    }
                    visitor.visit_seq(Elements {
                        decoder,
                        element,
                        remaining,
                        slot: Slot::Value,
                    })
                })
            }
            TypeKind::Array(element, length) => {
                let is_delimited = !is_inner_array && !ty.innermost_element().is_primitive();
                decoder.collection(is_delimited, |decoder| {
                    visitor.visit_seq(Elements {
                        decoder,
                        element,
                        remaining: usize::try_from(*length)
                            .map_err(|_error| CodecError::TooLong)?,
                        slot: Slot::InnerArray,
                    })
                })
            }
            TypeKind::Optional(_) => Err(CodecError::Mismatch("unexpected option")),
            TypeKind::Struct(ty) => Self::structure(decoder, ty, visitor),
            TypeKind::Enum(ty) => {
                let (index, _value) = decoder.get_literal(ty)?;
                visitor.visit_enum(EnumVariant {
                    decoder,
                    index: variant_index(index)?,
                    case: None,
                })
            }
            TypeKind::Union(ty) => decoder.aggregate(ty.extensibility, |decoder| {
                let discriminator = decoder.get_discriminator(&ty.discriminator)?;
                let index = ty.select(discriminator).ok_or(UNKNOWN_DISCRIMINATOR)?;
                visitor.visit_enum(EnumVariant {
                    decoder,
                    index: variant_index(index)?,
                    case: ty.cases.get(index),
                })
            }),
        }
    }

    fn deserialize_bytes<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        match self.slot {
            Slot::Value | Slot::InnerArray => {
                visitor.visit_borrowed_bytes(self.decoder.get_bytes(self.ty)?)
            }
            Slot::Optional(_) | Slot::Present => Err(CodecError::Mismatch("expected an option")),
        }
    }

    fn deserialize_byte_buf<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        self.deserialize_bytes(visitor)
    }

    fn deserialize_newtype_struct<V>(self, _: &'static str, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        visitor.visit_newtype_struct(self)
    }
}

/// Provides the elements of a sequence or an array.
struct Elements<'a, 'de, 'ty> {
    decoder: &'a mut Decoder<'de>,
    element: &'ty Type,
    remaining: usize,
    slot: Slot<'ty>,
}

impl<'de> SeqAccess<'de> for Elements<'_, 'de, '_> {
    type Error = CodecError;

    #[inline]
    fn next_element_seed<T>(&mut self, seed: T) -> Result<Option<T::Value>>
    where
        T: DeserializeSeed<'de>,
    {
        let Some(remaining) = self.remaining.checked_sub(1) else {
            return Ok(None);
        };
        self.remaining = remaining;
        seed.deserialize(ValueDeserializer {
            decoder: self.decoder,
            ty: self.element,
            slot: self.slot,
        })
        .map(Some)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.remaining)
    }
}

/// Provides the members of a struct.
struct Members<'a, 'de, 'ty, 'r> {
    decoder: &'a mut Decoder<'de>,
    ty: &'ty StructType,
    index: usize,
    /// The positions of the members unless they directly follow each other.
    ranges: Option<&'r [Option<std::ops::Range<usize>>]>,
}

impl<'de, 'ty> Members<'_, 'de, 'ty, '_> {
    /// Decodes the member with the given index.
    fn member<T>(&mut self, member: &'ty StructMember, index: usize, seed: T) -> Result<T::Value>
    where
        T: DeserializeSeed<'de>,
    {
        if member.is_omitted {
            return seed.deserialize(DefaultDeserializer::member(member));
        }

        if let Some(ranges) = self.ranges {
            let range = ranges.get(index).cloned().flatten();
            return self.mutable_member(member, range, seed);
        }
        if self.ty.extensibility == Extensibility::Appendable
            && self.decoder.is_at_end_before(member)
        {
            // The writer does not know about this member or any of the following ones.
            self.decoder.position = self.decoder.end;
            self.decoder.check_missing(member)?;
            return seed.deserialize(DefaultDeserializer::member(member));
        }
        seed.deserialize(ValueDeserializer {
            decoder: self.decoder,
            ty: &member.ty,
            slot: if member.is_optional {
                Slot::Optional(member)
            } else {
                Slot::Value
            },
        })
    }

    fn mutable_member<T>(
        &mut self,
        member: &'ty StructMember,
        range: Option<std::ops::Range<usize>>,
        seed: T,
    ) -> Result<T::Value>
    where
        T: DeserializeSeed<'de>,
    {
        let Some(range) = range else {
            self.decoder.check_missing(member)?;
            return seed.deserialize(DefaultDeserializer::member(member));
        };
        self.decoder.position = range.start;
        let decode = |decoder: &mut Decoder<'de>| {
            seed.deserialize(ValueDeserializer {
                decoder,
                ty: &member.ty,
                slot: if member.is_optional {
                    Slot::Present
                } else {
                    Slot::Value
                },
            })
        };
        match self.decoder.version() {
            Version::Xcdr1 => self.decoder.parameter_value(range.len(), decode),
            Version::Xcdr2 => self.decoder.with_exact_length(range.len(), decode),
        }
    }
}

impl<'de> SeqAccess<'de> for Members<'_, 'de, '_, '_> {
    type Error = CodecError;

    #[inline]
    fn next_element_seed<T>(&mut self, seed: T) -> Result<Option<T::Value>>
    where
        T: DeserializeSeed<'de>,
    {
        let Some(member) = self.ty.members.get(self.index) else {
            return Ok(None);
        };
        let index = self.index;
        self.index += 1;
        self.member(member, index, seed)
            .map(Some)
            .map_err(|error| error.in_member(&member.name))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.ty.members.len() - self.index)
    }
}

/// Provides the value of an enum or a union.
struct EnumVariant<'a, 'de, 'ty> {
    decoder: &'a mut Decoder<'de>,
    index: u32,
    /// The selected case of a union or [`None`] for enums.
    case: Option<&'ty UnionCase>,
}

impl<'de> EnumAccess<'de> for EnumVariant<'_, 'de, '_> {
    type Error = CodecError;
    type Variant = Self;

    fn variant_seed<V>(self, seed: V) -> Result<(V::Value, Self)>
    where
        V: DeserializeSeed<'de>,
    {
        let variant = seed.deserialize(U32Deserializer::new(self.index))?;
        Ok((variant, self))
    }
}

impl<'de> VariantAccess<'de> for EnumVariant<'_, 'de, '_> {
    type Error = CodecError;

    fn unit_variant(self) -> Result<()> {
        if self.case.is_none_or(|case| case.ty.is_none()) {
            Ok(())
        } else {
            Err(CodecError::Mismatch("unexpected unit variant"))
        }
    }

    fn newtype_variant_seed<T>(self, seed: T) -> Result<T::Value>
    where
        T: DeserializeSeed<'de>,
    {
        let (case, ty) = self
            .case
            .and_then(|case| Some((case, case.ty.as_ref()?)))
            .ok_or(CodecError::Mismatch("expected a unit variant"))?;
        seed.deserialize(self.decoder.deserializer(ty))
            .map_err(|error| error.in_member(&case.name))
    }

    fn tuple_variant<V>(self, _: usize, _: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        Err(CodecError::Mismatch("unexpected tuple variant"))
    }

    fn struct_variant<V>(self, _: &'static [&'static str], _: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        Err(CodecError::Mismatch("unexpected struct variant"))
    }
}
