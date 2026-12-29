//! The [`Serdata`] represents the extension point for language-bindings to
//! interact with serialized sample data in Cyclone.

use std::cell::UnsafeCell;
use std::sync::{Arc, OnceLock};

use crate::internal::ffi;
use crate::internal::sertype::Sertype;
use crate::internal::traits::{CdrHeader, Hash32};
use crate::sample::SampleOrKeyInner as SampleOrKey;

/// The reason why a sample could not be serialized.
#[derive(Debug)]
pub struct SerializationError(String);

impl std::fmt::Display for SerializationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<cdr_encoding::Error> for SerializationError {
    fn from(error: cdr_encoding::Error) -> Self {
        Self(error.to_string())
    }
}

/// The maximum number of bytes after the end of a serialized sample that Cyclone
/// DDS can request, because it rounds the size of fragments up to a multiple of
/// 4.
pub(crate) const MAX_PADDING: usize = 3;

/// A serialized sample that is followed by [`MAX_PADDING`] zeros.
#[derive(Debug)]
struct SerializedSample {
    padded: Vec<u8>,
}

impl SerializedSample {
    fn new(mut data: Vec<u8>) -> Self {
        data.resize(data.len() + MAX_PADDING, 0);
        Self { padded: data }
    }

    /// The serialized sample without the padding.
    fn data(&self) -> &[u8] {
        let length = self.padded.len().saturating_sub(MAX_PADDING);
        self.padded.get(..length).unwrap_or_default()
    }
}

/// The extension point for wrapping [`cyclonedds_sys::ddsi_serdata`].
#[repr(C)]
#[derive(Debug)]
pub struct Serdata<T>
where
    T: crate::Topicable,
{
    /// The part that is shared with Cyclone DDS.
    ///
    /// Other threads can change the reference count at any time, even while
    /// there is a shared reference to the [`Serdata`]. So this requires an
    /// [`UnsafeCell`], and there must not be any reference to its contents
    /// unless the [`Serdata`] is not shared.
    pub(crate) inner: UnsafeCell<cyclonedds_sys::ddsi_serdata>,
    serialized_sample: OnceLock<SerializedSample>,
    pub(crate) sample: Arc<SampleOrKey<T>>,
}

impl<T> Serdata<T>
where
    T: crate::Topicable,
{
    /// Create a new [`Serdata`] of a specific kind associated with a
    /// corresponding [`Sertype`].
    pub fn new(sertype: &Sertype<T>, sample: SampleOrKey<T>) -> Self {
        let kind = match sample {
            SampleOrKey::Sample { .. } => Kind::Data,
            SampleOrKey::Key { .. } => Kind::Key,
        };

        let mut inner = ffi::ddsi_serdata_new(&sertype.inner, kind.into());
        inner.hash = sample.key().hash32();

        Self {
            inner: inner.into(),
            sample: Arc::new(sample),
            serialized_sample: OnceLock::new(),
        }
    }

    /// Get a reference to the sample stored by the [`Serdata`].
    pub fn sample(&self) -> &T {
        self.sample.as_ref().sample()
    }

    pub fn key(&self) -> &T::Key {
        self.sample.as_ref().key()
    }

    /// Serializes the sample including the encapsulation header.
    fn serialize(&self) -> Result<Vec<u8>, SerializationError> {
        let mut serialized: Vec<_> = byteorder::NativeEndian::cdr_header().into_iter().collect();
        match self.sample.as_ref() {
            SampleOrKey::Sample { sample, .. } => {
                cdr_encoding::to_writer::<_, byteorder::NativeEndian, _>(&mut serialized, sample)
            }
            SampleOrKey::Key { key, .. } => {
                cdr_encoding::to_writer::<_, byteorder::NativeEndian, _>(&mut serialized, key)
            }
        }
        .map_err(SerializationError::from)?;
        Ok(serialized)
    }

    /// The serialized sample including the encapsulation header.
    ///
    /// Cyclone DDS refers to the result while other threads use the [`Serdata`],
    /// so it is never modified after it was created.
    fn serialized_sample(&self) -> Result<&SerializedSample, SerializationError> {
        // TODO: swap this out for `get_or_try_init()` when that is available.
        if let Some(serialized) = self.serialized_sample.get() {
            return Ok(serialized);
        }
        // Another thread may do the same at the same time. All of them use the
        // result of the first one.
        let serialized = SerializedSample::new(self.serialize()?);
        Ok(self.serialized_sample.get_or_init(|| serialized))
    }

    /// The serialized sample including the encapsulation header.
    ///
    /// # Errors
    ///
    /// Returns an error if the sample can't be serialized.
    pub fn serialized(&self) -> Result<&[u8], SerializationError> {
        self.serialized_sample().map(SerializedSample::data)
    }

    /// Returns a part of the serialized sample, which can include up to
    /// [`MAX_PADDING`] bytes after its end.
    ///
    /// Returns [`None`] if it is out of range or if the sample can't be
    /// serialized.
    pub(crate) fn fragment(&self, offset: usize, size: usize) -> Option<&[u8]> {
        let end = offset.checked_add(size)?;
        self.serialized_sample().ok()?.padded.get(offset..end)
    }

    /// Get the kind associated with this serdata.
    pub fn kind(&self) -> Kind {
        match &self.sample.as_ref() {
            SampleOrKey::Sample { .. } => Kind::Data,
            SampleOrKey::Key { .. } => Kind::Key,
        }
    }
}

/// The possible states for a [`Serdata`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// Contains the serialized key-hash.
    Key,
    /// Contains the serialized data.
    Data,
}

impl TryFrom<cyclonedds_sys::ddsi_serdata_kind> for Kind {
    type Error = crate::Error;

    #[inline]
    fn try_from(
        value: cyclonedds_sys::ddsi_serdata_kind,
    ) -> std::result::Result<Self, Self::Error> {
        match value {
            // Was added in OpenSlice when coherency support was added Because a
            // way to pass through just metadata was needed (perhaps just for
            // group coherency). For example, to send a message that this is the
            // end of a coherent set. This should not be exposed by the C
            // library.
            cyclonedds_sys::ddsi_serdata_kind_SDK_EMPTY => {
                unreachable!("SDK EMPTY should never be exposed by the C library")
            }
            cyclonedds_sys::ddsi_serdata_kind_SDK_KEY => Ok(Kind::Key),
            cyclonedds_sys::ddsi_serdata_kind_SDK_DATA => Ok(Kind::Data),
            _ => Err(crate::Error::BadParameter),
        }
    }
}

impl From<Kind> for cyclonedds_sys::ddsi_serdata_kind {
    #[inline]
    fn from(val: Kind) -> Self {
        match val {
            Kind::Key => cyclonedds_sys::ddsi_serdata_kind_SDK_KEY,
            Kind::Data => cyclonedds_sys::ddsi_serdata_kind_SDK_DATA,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_serdata_kind_conversion() {
        let actual = cyclonedds_sys::ddsi_serdata_kind_SDK_KEY.try_into();
        let expected = Ok(Kind::Key);
        assert_eq!(actual, expected);

        let actual = cyclonedds_sys::ddsi_serdata_kind_SDK_DATA.try_into();
        let expected = Ok(Kind::Data);
        assert_eq!(actual, expected);

        let actual: Result<Kind, _> = cyclonedds_sys::ddsi_serdata_kind::MAX.try_into();
        let expected = Err(crate::Error::BadParameter);
        assert_eq!(actual, expected);
    }

    #[test]
    #[should_panic = "internal error: entered unreachable code: SDK EMPTY should never be exposed \
                      by the C library"]
    fn test_serdata_kind_sdk_empty_conversion_panics() {
        let _ = Kind::try_from(cyclonedds_sys::ddsi_serdata_kind_SDK_EMPTY);
    }

    /// The buffer must neither move nor change its size while Cyclone DDS refers
    /// to it.
    #[test]
    fn test_fragments_do_not_modify_the_serialized_sample() {
        use crate::Topicable;
        use crate::tests::topic::Data;

        let mut sertype = Box::new(Sertype::<Data>::new(c"Data", Data::IS_KEYED));
        let serdata = Serdata::new(&sertype, SampleOrKey::new_sample(Data::default()));

        let start = serdata.serialized().unwrap().as_ptr();
        let length = serdata.serialized().unwrap().len();
        for padding in 0..=MAX_PADDING {
            let fragment = serdata.fragment(0, length + padding).unwrap();
            assert_eq!(fragment.as_ptr(), start);
            assert!(fragment.iter().skip(length).all(|byte| *byte == 0));
        }
        assert_eq!(serdata.fragment(1, length + MAX_PADDING), None);
        assert_eq!(serdata.fragment(usize::MAX, 1), None);
        assert_eq!(serdata.serialized().unwrap().len(), length);

        drop(serdata);
        ffi::ddsi_sertype_unref(sertype.inner.get_mut());
        let _ = Box::into_raw(sertype);
    }
}
