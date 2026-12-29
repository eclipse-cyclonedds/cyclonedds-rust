//! The big-endian XCDR2 encoding of keys whose type has no description, which
//! is what their key hash is based on.
//!
//! The members are in the order of their definition because their ids are not
//! known. Collections of non-primitive elements lack the header that XCDR2
//! requires since [`serde`] does not provide enough information to detect them.

use serde::de::value::U32Deserializer;
use serde::de::{DeserializeSeed, EnumAccess, MapAccess, SeqAccess, VariantAccess, Visitor};
use serde::ser::{self, Serialize};

use crate::cdr_bounds::{MAX_ALIGNMENT, Padding};
use crate::internal::codec_error::CodecError;

type Result<T, E = CodecError> = std::result::Result<T, E>;

pub(crate) fn to_vec<T>(value: &T) -> Result<Vec<u8>>
where
    T: Serialize + ?Sized,
{
    let mut serializer = Serializer { out: Vec::new() };
    value.serialize(&mut serializer)?;
    Ok(serializer.out)
}

#[derive(Debug)]
struct Serializer {
    out: Vec<u8>,
}

impl Serializer {
    fn put<const N: usize>(&mut self, bytes: [u8; N]) {
        let position = self.out.len().with_padding(N.min(MAX_ALIGNMENT));
        self.out.resize(position, 0);
        self.out.extend_from_slice(&bytes);
    }

    fn put_length(&mut self, length: usize) -> Result<()> {
        let length = u32::try_from(length).map_err(|_error| CodecError::TooLong)?;
        self.put(length.to_be_bytes());
        Ok(())
    }
}

macro_rules! serialize_primitive {
    ($($method:ident: $ty:ty),* $(,)?) => {
        $(
            fn $method(self, value: $ty) -> Result<()> {
                self.put(value.to_be_bytes());
                Ok(())
            }
        )*
    };
}

impl ser::Serializer for &mut Serializer {
    type Error = CodecError;
    type Ok = ();
    type SerializeMap = Self;
    type SerializeSeq = Self;
    type SerializeStruct = Self;
    type SerializeStructVariant = Self;
    type SerializeTuple = Self;
    type SerializeTupleStruct = Self;
    type SerializeTupleVariant = Self;

    serialize_primitive! {
        serialize_i8: i8,
        serialize_i16: i16,
        serialize_i32: i32,
        serialize_i64: i64,
        serialize_i128: i128,
        serialize_u8: u8,
        serialize_u16: u16,
        serialize_u32: u32,
        serialize_u64: u64,
        serialize_u128: u128,
        serialize_f32: f32,
        serialize_f64: f64,
    }

    fn is_human_readable(&self) -> bool {
        false
    }

    fn serialize_bool(self, value: bool) -> Result<()> {
        self.serialize_u8(value.into())
    }

    fn serialize_char(self, value: char) -> Result<()> {
        self.serialize_u32(value.into())
    }

    fn serialize_str(self, value: &str) -> Result<()> {
        self.put_length(value.len() + 1)?;
        self.out.extend_from_slice(value.as_bytes());
        self.out.push(0);
        Ok(())
    }

    fn serialize_bytes(self, value: &[u8]) -> Result<()> {
        self.put_length(value.len())?;
        self.out.extend_from_slice(value);
        Ok(())
    }

    fn serialize_none(self) -> Result<()> {
        self.serialize_u32(0)
    }

    fn serialize_some<T>(self, value: &T) -> Result<()>
    where
        T: Serialize + ?Sized,
    {
        self.serialize_u32(1)?;
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<()> {
        Ok(())
    }

    fn serialize_unit_struct(self, _: &'static str) -> Result<()> {
        Ok(())
    }

    fn serialize_unit_variant(
        self,
        _: &'static str,
        variant_index: u32,
        _: &'static str,
    ) -> Result<()> {
        self.serialize_u32(variant_index)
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
        self.serialize_u32(variant_index)?;
        value.serialize(self)
    }

    fn serialize_seq(self, length: Option<usize>) -> Result<Self> {
        self.put_length(length.ok_or(CodecError::Mismatch("unknown sequence length"))?)?;
        Ok(self)
    }

    fn serialize_tuple(self, _: usize) -> Result<Self> {
        Ok(self)
    }

    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Self> {
        Ok(self)
    }

    fn serialize_tuple_variant(
        self,
        _: &'static str,
        variant_index: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self> {
        self.serialize_u32(variant_index)?;
        Ok(self)
    }

    fn serialize_map(self, length: Option<usize>) -> Result<Self> {
        self.serialize_seq(length)
    }

    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Self> {
        Ok(self)
    }

    fn serialize_struct_variant(
        self,
        _: &'static str,
        variant_index: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self> {
        self.serialize_u32(variant_index)?;
        Ok(self)
    }
}

macro_rules! impl_compound {
    ($($trait:ident { $($method:ident($($name:ty)?)),* }),* $(,)?) => {
        $(
            impl ser::$trait for &mut Serializer {
                type Error = CodecError;
                type Ok = ();

                $(
                    fn $method<T>(&mut self, $(_: $name,)? value: &T) -> Result<()>
                    where
                        T: Serialize + ?Sized,
                    {
                        value.serialize(&mut **self)
                    }
                )*

                fn end(self) -> Result<()> {
                    Ok(())
                }
            }
        )*
    };
}

impl_compound! {
    SerializeMap { serialize_key(), serialize_value() },
    SerializeSeq { serialize_element() },
    SerializeStruct { serialize_field(&'static str) },
    SerializeStructVariant { serialize_field(&'static str) },
    SerializeTuple { serialize_element() },
    SerializeTupleStruct { serialize_field() },
    SerializeTupleVariant { serialize_field() },
}

#[derive(Debug)]
pub(crate) struct Deserializer<'de> {
    data: &'de [u8],
    position: usize,
}

impl<'de> Deserializer<'de> {
    pub(crate) const fn new(data: &'de [u8]) -> Self {
        Self { data, position: 0 }
    }

    fn take(&mut self, length: usize) -> Result<&'de [u8]> {
        let bytes = self
            .data
            .get(self.position..)
            .and_then(|data| data.get(..length))
            .ok_or(CodecError::UnexpectedEnd)?;
        self.position += length;
        Ok(bytes)
    }

    fn get<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.position = self.position.with_padding(N.min(MAX_ALIGNMENT));
        self.take(N)?
            .try_into()
            .map_err(|_error| CodecError::UnexpectedEnd)
    }

    fn get_u32(&mut self) -> Result<u32> {
        self.get().map(u32::from_be_bytes)
    }

    fn get_length(&mut self) -> Result<usize> {
        self.get_u32()
            .and_then(|length| usize::try_from(length).map_err(|_error| CodecError::TooLong))
    }
}

macro_rules! deserialize_primitive {
    ($($method:ident: $ty:ty => $visit:ident),* $(,)?) => {
        $(
            fn $method<V>(self, visitor: V) -> Result<V::Value>
            where
                V: Visitor<'de>,
            {
                visitor.$visit(<$ty>::from_be_bytes(self.get()?))
            }
        )*
    };
}

impl<'de> serde::Deserializer<'de> for &mut Deserializer<'de> {
    type Error = CodecError;

    deserialize_primitive! {
        deserialize_i8: i8 => visit_i8,
        deserialize_i16: i16 => visit_i16,
        deserialize_i32: i32 => visit_i32,
        deserialize_i64: i64 => visit_i64,
        deserialize_i128: i128 => visit_i128,
        deserialize_u8: u8 => visit_u8,
        deserialize_u16: u16 => visit_u16,
        deserialize_u32: u32 => visit_u32,
        deserialize_u64: u64 => visit_u64,
        deserialize_u128: u128 => visit_u128,
        deserialize_f32: f32 => visit_f32,
        deserialize_f64: f64 => visit_f64,
    }

    fn is_human_readable(&self) -> bool {
        false
    }

    fn deserialize_any<V>(self, _: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        Err(CodecError::Mismatch("the data is not self-describing"))
    }

    fn deserialize_ignored_any<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_identifier<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        self.deserialize_u32(visitor)
    }

    fn deserialize_bool<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        match self.get()? {
            [0] => visitor.visit_bool(false),
            [1] => visitor.visit_bool(true),
            [_] => Err(CodecError::Malformed("invalid boolean")),
        }
    }

    fn deserialize_char<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        let value = self.get_u32()?;
        visitor.visit_char(
            value
                .try_into()
                .map_err(|_error| CodecError::Malformed("invalid character"))?,
        )
    }

    fn deserialize_str<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        let length = self.get_length()?;
        let [bytes @ .., 0] = self.take(length)? else {
            return Err(CodecError::Malformed("unterminated string"));
        };
        visitor.visit_borrowed_str(
            std::str::from_utf8(bytes).map_err(|_error| CodecError::Malformed("invalid UTF-8"))?,
        )
    }

    fn deserialize_string<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        self.deserialize_str(visitor)
    }

    fn deserialize_bytes<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        let length = self.get_length()?;
        visitor.visit_borrowed_bytes(self.take(length)?)
    }

    fn deserialize_byte_buf<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        self.deserialize_bytes(visitor)
    }

    fn deserialize_option<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        match self.get_u32()? {
            0 => visitor.visit_none(),
            1 => visitor.visit_some(self),
            _ => Err(CodecError::Malformed("invalid option")),
        }
    }

    fn deserialize_unit<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        visitor.visit_unit()
    }

    fn deserialize_unit_struct<V>(self, _: &'static str, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        visitor.visit_unit()
    }

    fn deserialize_newtype_struct<V>(self, _: &'static str, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        let remaining = self.get_length()?;
        visitor.visit_seq(Elements {
            deserializer: self,
            remaining,
        })
    }

    fn deserialize_tuple<V>(self, length: usize, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        visitor.visit_seq(Elements {
            deserializer: self,
            remaining: length,
        })
    }

    fn deserialize_tuple_struct<V>(
        self,
        _: &'static str,
        length: usize,
        visitor: V,
    ) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        self.deserialize_tuple(length, visitor)
    }

    fn deserialize_map<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        let remaining = self.get_length()?;
        visitor.visit_map(Elements {
            deserializer: self,
            remaining,
        })
    }

    fn deserialize_struct<V>(
        self,
        _: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        self.deserialize_tuple(fields.len(), visitor)
    }

    fn deserialize_enum<V>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        visitor.visit_enum(self)
    }
}

struct Elements<'a, 'de> {
    deserializer: &'a mut Deserializer<'de>,
    remaining: usize,
}

impl<'de> SeqAccess<'de> for Elements<'_, 'de> {
    type Error = CodecError;

    fn next_element_seed<T>(&mut self, seed: T) -> Result<Option<T::Value>>
    where
        T: DeserializeSeed<'de>,
    {
        let Some(remaining) = self.remaining.checked_sub(1) else {
            return Ok(None);
        };
        self.remaining = remaining;
        seed.deserialize(&mut *self.deserializer).map(Some)
    }
}

impl<'de> MapAccess<'de> for Elements<'_, 'de> {
    type Error = CodecError;

    fn next_key_seed<K>(&mut self, seed: K) -> Result<Option<K::Value>>
    where
        K: DeserializeSeed<'de>,
    {
        self.next_element_seed(seed)
    }

    fn next_value_seed<V>(&mut self, seed: V) -> Result<V::Value>
    where
        V: DeserializeSeed<'de>,
    {
        seed.deserialize(&mut *self.deserializer)
    }
}

impl<'de> EnumAccess<'de> for &mut Deserializer<'de> {
    type Error = CodecError;
    type Variant = Self;

    fn variant_seed<V>(self, seed: V) -> Result<(V::Value, Self)>
    where
        V: DeserializeSeed<'de>,
    {
        let index = self.get_u32()?;
        Ok((seed.deserialize(U32Deserializer::new(index))?, self))
    }
}

impl<'de> VariantAccess<'de> for &mut Deserializer<'de> {
    type Error = CodecError;

    fn unit_variant(self) -> Result<()> {
        Ok(())
    }

    fn newtype_variant_seed<T>(self, seed: T) -> Result<T::Value>
    where
        T: DeserializeSeed<'de>,
    {
        seed.deserialize(self)
    }

    fn tuple_variant<V>(self, length: usize, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        serde::Deserializer::deserialize_tuple(self, length, visitor)
    }

    fn struct_variant<V>(self, fields: &'static [&'static str], visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        serde::Deserializer::deserialize_tuple(self, fields.len(), visitor)
    }
}

#[cfg(test)]
mod tests {
    use serde::{Deserialize, Serialize};

    use super::*;

    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    struct Unit;

    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    struct Newtype(u16);

    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    struct Tuple(u8, u16);

    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    enum Variants {
        Unit,
        Newtype(u8),
        Tuple(u8, u64),
        Struct { a: u8, b: i16 },
    }

    /// Bytes that use the dedicated functions of [`serde`].
    #[derive(Clone, Debug, PartialEq)]
    struct Bytes(Vec<u8>);

    impl Serialize for Bytes {
        fn serialize<S: ser::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_bytes(&self.0)
        }
    }

    impl<'de> Deserialize<'de> for Bytes {
        fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct BytesVisitor;

            impl Visitor<'_> for BytesVisitor {
                type Value = Bytes;

                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("bytes")
                }

                fn visit_bytes<E>(self, value: &[u8]) -> Result<Bytes, E> {
                    Ok(Bytes(value.to_vec()))
                }
            }

            deserializer.deserialize_byte_buf(BytesVisitor)
        }
    }

    #[track_caller]
    fn check<T>(value: &T, expected: &[u8])
    where
        T: Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
    {
        assert_eq!(to_vec(value).unwrap(), expected);
        let decode = |data| T::deserialize(&mut Deserializer::new(data));
        assert_eq!(&decode(expected).unwrap(), value);
        for length in 0..expected.len() {
            assert!(
                decode(expected.get(..length).unwrap()).is_err(),
                "{length} bytes"
            );
        }
    }

    #[test]
    fn test_primitives() {
        check(
            &(1_u8, 2_u16, 3_u8, 4_u32, 5_u8, 6_u64),
            &[
                1, 0, 0, 2, 3, 0, 0, 0, 0, 0, 0, 4, 5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 6,
            ],
        );
        check(
            &(-1_i8, -2_i16, -3_i32, -4_i64),
            &[
                255, 0, 255, 254, 255, 255, 255, 253, 255, 255, 255, 255, 255, 255, 255, 252,
            ],
        );
        check(
            &(true, false, 1_f32, 1_f64),
            &[1, 0, 0, 0, 0x3f, 0x80, 0, 0, 0x3f, 0xf0, 0, 0, 0, 0, 0, 0],
        );
        check(&(1_u8, 'a'), &[1, 0, 0, 0, 0, 0, 0, 97]);
        check(&1_u128, &1_u128.to_be_bytes());
        check(&-1_i128, &[255; 16]);
    }

    #[test]
    fn test_compound_types() {
        check(&"ab".to_owned(), &[0, 0, 0, 3, 97, 98, 0]);
        check(&vec![1_u16, 2], &[0, 0, 0, 2, 0, 1, 0, 2]);
        check(&Bytes(vec![1, 2]), &[0, 0, 0, 2, 1, 2]);
        check(&[1_u8, 2], &[1, 2]);
        check(&None::<u8>, &[0; 4]);
        check(&Some(1_u8), &[0, 0, 0, 1, 1]);
        check(&((), Unit, Newtype(1), Tuple(2, 3)), &[0, 1, 2, 0, 0, 3]);
        check(
            &std::collections::BTreeMap::from([(1_u8, 2_u16)]),
            &[0, 0, 0, 1, 1, 0, 0, 2],
        );
        check(&Variants::Unit, &[0; 4]);
        check(&Variants::Newtype(1), &[0, 0, 0, 1, 1]);
        check(
            &Variants::Tuple(1, 2),
            &[0, 0, 0, 2, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2],
        );
        check(&Variants::Struct { a: 1, b: 2 }, &[0, 0, 0, 3, 1, 0, 0, 2]);
    }

    #[test]
    fn test_invalid_data_is_rejected() {
        fn decode<'de, T: Deserialize<'de>>(data: &'de [u8]) -> Result<T> {
            T::deserialize(&mut Deserializer::new(data))
        }

        assert!(decode::<bool>(&[2]).is_err());
        assert!(decode::<char>(&[255; 4]).is_err());
        assert!(decode::<Option<u8>>(&[0, 0, 0, 2, 0]).is_err());
        assert!(decode::<Variants>(&[0, 0, 0, 4]).is_err());
        assert!(decode::<String>(&[0; 4]).is_err());
        assert!(decode::<String>(&[0, 0, 0, 1, 97]).is_err());
        assert!(decode::<String>(&[0, 0, 0, 2, 255, 0]).is_err());
        assert!(decode::<Vec<u8>>(&[255; 8]).is_err());
        assert!(decode::<serde::de::IgnoredAny>(&[0; 4]).is_err());
    }
}
