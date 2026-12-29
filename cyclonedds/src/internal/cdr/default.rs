//! A [`serde`] deserializer that provides the default value for a type.
//!
//! This is used for members that are missing from the serialized data because
//! the writer uses a different version of the type.

use serde::de::value::U32Deserializer;
use serde::de::{DeserializeSeed, Deserializer, EnumAccess, SeqAccess, VariantAccess, Visitor};
use serde::forward_to_deserialize_any;

use crate::internal::codec_error::CodecError;
use crate::xtypes::schema::StructMember;
use crate::xtypes::{Primitive, Type, TypeKind};

type Result<T, E = CodecError> = std::result::Result<T, E>;

/// Provides the default value as defined in section 7.2.2.4.4.4.7 of the
/// DDS-XTypes specification.
#[derive(Clone, Copy, Debug)]
pub(super) struct DefaultDeserializer<'ty> {
    ty: &'ty Type,
    is_optional: bool,
    /// Whether the value is a placeholder for data that does not belong to a
    /// key, see [`StructMember::is_omitted`].
    is_omitted: bool,
}

impl<'ty> DefaultDeserializer<'ty> {
    pub(super) const fn member(member: &'ty StructMember) -> Self {
        Self {
            ty: &member.ty,
            is_optional: member.is_optional,
            is_omitted: member.is_omitted,
        }
    }

    /// Provides a value that is a part of this one.
    const fn nested(self, ty: &'ty Type, is_optional: bool) -> Self {
        Self {
            ty,
            is_optional,
            is_omitted: self.is_omitted,
        }
    }
}

impl<'de> Deserializer<'de> for DefaultDeserializer<'_> {
    type Error = CodecError;

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        option unit unit_struct seq tuple tuple_struct map struct enum
        identifier ignored_any
    }

    fn is_human_readable(&self) -> bool {
        false
    }

    fn deserialize_any<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        if self.is_optional {
            return visitor.visit_none();
        }
        match &self.ty.0 {
            TypeKind::Primitive(primitive) => match primitive {
                Primitive::Boolean => visitor.visit_bool(false),
                Primitive::Byte | Primitive::Char8 | Primitive::UInt8 => visitor.visit_u8(0),
                Primitive::Int8 => visitor.visit_i8(0),
                Primitive::Int16 => visitor.visit_i16(0),
                Primitive::UInt16 => visitor.visit_u16(0),
                Primitive::Int32 => visitor.visit_i32(0),
                Primitive::UInt32 => visitor.visit_u32(0),
                Primitive::Int64 => visitor.visit_i64(0),
                Primitive::UInt64 => visitor.visit_u64(0),
                Primitive::Float32 => visitor.visit_f32(0.0),
                Primitive::Float64 => visitor.visit_f64(0.0),
            },
            TypeKind::String(_) => visitor.visit_borrowed_str(""),
            TypeKind::Sequence(element, _) => visitor.visit_seq(DefaultElements {
                parent: self,
                element,
                remaining: 0,
            }),
            TypeKind::Array(element, length) => visitor.visit_seq(DefaultElements {
                parent: self,
                element,
                remaining: *length,
            }),
            TypeKind::Optional(_) => visitor.visit_none(),
            TypeKind::Struct(ty) => visitor.visit_seq(DefaultMembers {
                parent: self,
                members: ty.members.iter(),
            }),
            TypeKind::Enum(ty) => visitor.visit_enum(DefaultVariant {
                parent: self,
                index: variant_index(ty.default_index())?,
                ty: None,
            }),
            TypeKind::Union(ty) => {
                let discriminator = match &ty.discriminator.0 {
                    TypeKind::Enum(ty) => ty
                        .literals
                        .get(ty.default_index())
                        .map_or(0, |literal| literal.value),
                    _ => 0,
                };
                // An enum always has a value, but there must not be one that the
                // writer has never sent. Placeholders are not part of the data, so
                // any value is fine for them.
                let index = ty
                    .select(discriminator.into())
                    .or_else(|| self.is_omitted.then_some(0))
                    .ok_or(CodecError::Malformed(
                        "no default variant for the missing union",
                    ))?;
                visitor.visit_enum(DefaultVariant {
                    parent: self,
                    index: variant_index(index)?,
                    ty: ty.cases.get(index).and_then(|case| case.ty.as_ref()),
                })
            }
        }
    }

    fn deserialize_bytes<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        match &self.ty.0 {
            TypeKind::Array(_, length) => {
                visitor.visit_byte_buf(vec![
                    0;
                    usize::try_from(*length)
                        .map_err(|_error| CodecError::TooLong)?
                ])
            }
            _ => visitor.visit_borrowed_bytes(&[]),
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

pub(super) fn variant_index(index: usize) -> Result<u32> {
    u32::try_from(index).map_err(|_error| CodecError::TooLong)
}

struct DefaultElements<'ty> {
    parent: DefaultDeserializer<'ty>,
    element: &'ty Type,
    remaining: u32,
}

impl<'de> SeqAccess<'de> for DefaultElements<'_> {
    type Error = CodecError;

    fn next_element_seed<T>(&mut self, seed: T) -> Result<Option<T::Value>>
    where
        T: DeserializeSeed<'de>,
    {
        let Some(remaining) = self.remaining.checked_sub(1) else {
            return Ok(None);
        };
        self.remaining = remaining;
        seed.deserialize(self.parent.nested(self.element, false))
            .map(Some)
    }
}

struct DefaultMembers<'ty> {
    parent: DefaultDeserializer<'ty>,
    members: std::slice::Iter<'ty, StructMember>,
}

impl<'de> SeqAccess<'de> for DefaultMembers<'_> {
    type Error = CodecError;

    fn next_element_seed<T>(&mut self, seed: T) -> Result<Option<T::Value>>
    where
        T: DeserializeSeed<'de>,
    {
        self.members
            .next()
            .map(|member| seed.deserialize(self.parent.nested(&member.ty, member.is_optional)))
            .transpose()
    }
}

struct DefaultVariant<'ty> {
    parent: DefaultDeserializer<'ty>,
    index: u32,
    ty: Option<&'ty Type>,
}

impl<'de> EnumAccess<'de> for DefaultVariant<'_> {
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

impl<'de> VariantAccess<'de> for DefaultVariant<'_> {
    type Error = CodecError;

    fn unit_variant(self) -> Result<()> {
        Ok(())
    }

    fn newtype_variant_seed<T>(self, seed: T) -> Result<T::Value>
    where
        T: DeserializeSeed<'de>,
    {
        let ty = self
            .ty
            .ok_or(CodecError::Mismatch("expected a unit variant"))?;
        seed.deserialize(self.parent.nested(ty, false))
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
