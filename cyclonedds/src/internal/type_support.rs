//! The information about a type that is needed to serialize samples in the
//! extended CDR encoding and to exchange type information.

use crate::internal::cdr::decoder::{Decoder, Encapsulation};
use crate::internal::cdr::encoder;
use crate::internal::cdr::layout::KeyLayout;
use crate::internal::codec_error::CodecError;
use crate::internal::ffi::type_object::TypeObject;
use crate::xtypes::{DescribeError, Type, TypeKind, Version};
use crate::{Result, Topicable};

/// The part of a [`Sertype`](crate::internal::sertype::Sertype) that depends on
/// the [description](crate::Topicable::type_description) of the type.
pub struct TypeSupport {
    ty: Type,
    key: Option<KeyLayout>,
    pub(crate) type_object: TypeObject,
}

impl std::fmt::Debug for TypeSupport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Samples contain a reference to this and the complete description would
        // make the output unreadable.
        f.debug_struct("TypeSupport").finish_non_exhaustive()
    }
}

impl TypeSupport {
    /// Registers the topic type `T` with the description `ty` in the domain of
    /// the participant.
    pub(crate) fn new<T>(participant: cyclonedds_sys::dds_entity_t, ty: Type) -> Result<Self>
    where
        T: Topicable,
    {
        let key = Self::key_layout::<T>(&ty).map_err(DescribeError::log)?;
        let type_object = TypeObject::new(participant, &ty)?;
        Ok(Self {
            ty,
            key,
            type_object,
        })
    }

    fn key_layout<T>(ty: &Type) -> Result<Option<KeyLayout>, DescribeError>
    where
        T: Topicable,
    {
        let TypeKind::Struct(ty) = &ty.0 else {
            return Err(DescribeError::invalid("the topic type is not a struct"));
        };
        let key = KeyLayout::new(ty)?;
        if key.is_some() != T::IS_KEYED {
            return Err(DescribeError::invalid(
                "the key members do not match the key of the topic type",
            )
            .in_type(&ty.name));
        }
        // Otherwise a mismatch would only be noticed when the first sample is
        // written. Any other error depends on the value of the key.
        if let Some(layout) = &key
            && let Err(error) = encoder::key_hash_data(&T::Key::default(), layout)
            && error.is_mismatch()
        {
            return Err(DescribeError::invalid(format!("invalid key: {error}")).in_type(&ty.name));
        }
        Ok(key)
    }

    /// The encoding that is used unless the `QoS` selects a different one.
    pub(crate) fn default_version(&self) -> Version {
        self.ty.default_version()
    }

    /// The data representations which can be used for the type.
    pub(crate) fn data_representations(&self) -> u32 {
        if self.ty.supports_xcdr1() {
            cyclonedds_sys::DDS_DATA_REPRESENTATION_FLAG_XCDR1
                | cyclonedds_sys::DDS_DATA_REPRESENTATION_FLAG_XCDR2
        } else {
            cyclonedds_sys::DDS_DATA_REPRESENTATION_FLAG_XCDR2
        }
    }

    pub(crate) fn serialize_sample<T>(
        &self,
        sample: &T,
        version: Version,
    ) -> Result<Vec<u8>, CodecError>
    where
        T: serde::Serialize,
    {
        encoder::to_vec(sample, &self.ty, version)
    }

    pub(crate) fn serialize_key<K>(&self, key: &K, version: Version) -> Result<Vec<u8>, CodecError>
    where
        K: serde::Serialize,
    {
        self.key.as_ref().map_or_else(
            || {
                Ok(encoder::encapsulation_header(
                    version,
                    self.ty.extensibility(),
                    cfg!(target_endian = "big"),
                )
                .to_vec())
            },
            |layout| encoder::to_vec(key, &layout.ty, version),
        )
    }

    pub(crate) fn deserialize_sample<T>(
        &self,
        data: &[u8],
        prevent_type_widening: bool,
    ) -> Result<(Box<T>, Version), CodecError>
    where
        T: serde::de::DeserializeOwned + Default,
    {
        let (encapsulation, payload) = Encapsulation::split(data, self.ty.extensibility())?;
        let mut decoder = Decoder::new(encapsulation, payload, prevent_type_widening);
        let sample = deserialize_boxed(decoder.deserializer(&self.ty))?;
        decoder.finish(&self.ty)?;
        Ok((sample, encapsulation.version))
    }

    pub(crate) fn deserialize_key<K>(&self, data: &[u8]) -> Result<(Box<K>, Version), CodecError>
    where
        K: serde::de::DeserializeOwned + Default,
    {
        let (encapsulation, payload) = Encapsulation::split(data, self.ty.extensibility())?;
        let key = self.key.as_ref().map_or_else(
            || Ok(Box::default()),
            |layout| {
                let mut decoder = Decoder::new(encapsulation, payload, false);
                let key = deserialize_boxed(decoder.deserializer(&layout.ty))?;
                decoder.finish(&layout.ty)?;
                Ok(key)
            },
        )?;
        Ok((key, encapsulation.version))
    }

    /// Serializes a key in the form that key hashes are based on.
    pub(crate) fn key_hash_data<K>(&self, key: &K) -> Result<Vec<u8>, CodecError>
    where
        K: serde::Serialize,
    {
        self.key.as_ref().map_or_else(
            || Ok(Vec::new()),
            |layout| encoder::key_hash_data(key, layout),
        )
    }

    /// Whether key hashes have to be an MD5 digest because the key does not
    /// always fit.
    pub(crate) fn requires_md5(&self) -> bool {
        self.key.as_ref().is_some_and(|key| !key.fits_key_hash)
    }

    /// Restores the key from a key hash, which is only possible if the key hash
    /// is not an MD5 digest.
    pub(crate) fn key_from_key_hash<K>(&self, key_hash: &[u8]) -> Option<Box<K>>
    where
        K: serde::de::DeserializeOwned + Default,
    {
        let Some(layout) = &self.key else {
            return Some(Box::default());
        };
        if !layout.fits_key_hash {
            return None;
        }
        deserialize_boxed(Decoder::from_key_hash(key_hash).deserializer(&layout.ty)).ok()
    }
}

/// Deserializes a value directly into a [`Box`].
pub(crate) fn deserialize_boxed<'de, T, D>(deserializer: D) -> Result<Box<T>, D::Error>
where
    T: serde::Deserialize<'de> + Default,
    D: serde::Deserializer<'de>,
{
    // NOTE: `extern "C"` tells the caller that this function cannot unwind,
    // even when `T::default()` is compiled in another codegen unit. Keeping
    // the call out of line lets the optimizer use the box as the return slot.
    #[inline(never)]
    extern "C" fn default_value<T: Default>() -> T {
        T::default()
    }

    let mut value = Box::write(Box::new_uninit(), default_value::<T>());
    T::deserialize_in_place(deserializer, &mut value)?;
    Ok(value)
}
