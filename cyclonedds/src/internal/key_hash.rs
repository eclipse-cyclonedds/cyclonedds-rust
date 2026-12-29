use md5::Digest;

use crate::cdr_bounds::{CdrBounds, CdrSize};
use crate::internal::cdr::plain_cdr2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyHash(pub(crate) [u8; 16]);

impl KeyHash {
    /// Computes the key hash of a key whose type has no description.
    pub(crate) fn from_key<T>(key: &T::Key, force_md5: bool) -> Option<Self>
    where
        T: crate::Topicable,
    {
        let use_md5 = force_md5
            || T::FORCE_MD5_KEYHASH
            || T::Key::max_serialized_cdr_size() > CdrSize::Bounded(16);
        plain_cdr2::to_vec(key)
            .ok()
            .and_then(|data| Self::from_data(&data, use_md5))
    }

    /// Creates the key hash from a key in the big-endian XCDR2 encoding.
    ///
    /// Returns [`None`] if the key does not fit even though it is not supposed
    /// to be hashed. This only happens if `max_serialized_cdr_size()` is
    /// incorrect.
    pub(crate) fn from_data(data: &[u8], use_md5: bool) -> Option<Self> {
        if use_md5 {
            Some(Self(md5::Md5::digest(data).into()))
        } else {
            // The remaining bytes must be zeroed.
            let mut key_hash = [0; 16];
            key_hash.get_mut(..data.len())?.copy_from_slice(data);
            Some(Self(key_hash))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Topicable;

    #[test]
    fn test_keyhash() {
        #[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Default)]
        struct Data {
            x: i32,
        }

        #[derive(Debug, serde::Serialize, serde::Deserialize, Clone, PartialEq, Hash, Default)]
        struct DataKey {
            x: Vec<i32>,
        }

        static MOCKED_MAX_SERIALIZED_CDR_SIZE: std::sync::Mutex<usize> = std::sync::Mutex::new(0);

        impl CdrBounds for DataKey {
            fn max_serialized_cdr_size() -> CdrSize {
                let size = *MOCKED_MAX_SERIALIZED_CDR_SIZE.lock().unwrap();
                CdrSize::Bounded(size)
            }

            fn alignment() -> usize {
                8
            }
        }

        impl crate::Topicable for Data {
            type Key = DataKey;

            fn from_key(key: &Self::Key) -> Self {
                Self {
                    x: key.x.iter().copied().next().unwrap_or_default(),
                }
            }

            fn as_key(&self) -> Self::Key {
                DataKey { x: vec![self.x] }
            }
        }

        let sample = Data { x: 11 };
        let key = sample.as_key();

        // Deliberately miscalculated.
        *MOCKED_MAX_SERIALIZED_CDR_SIZE.lock().unwrap() = DataKey::alignment();

        // Check that the computed keyhash from the vec is the Big Endian CDR encoded
        // form of the vec.
        let cdr_key_hash = KeyHash::from_key::<Data>(&key, false).unwrap();

        let deserialized_key = cdr_encoding::from_bytes::<_, byteorder::BigEndian>(&cdr_key_hash.0)
            .unwrap()
            .0;
        assert_eq!(key, deserialized_key);
        assert_eq!(sample, Data::from_key(&deserialized_key));

        let key = DataKey { x: vec![0; 32] };
        // Check that since the serialized form would be over the 16-byte bound
        // the result was None.
        let cdr_key_hash = KeyHash::from_key::<Data>(&key, false);
        assert_eq!(cdr_key_hash, None);

        // Check that even with the invalid serialization limit the keyhash under md5
        // still succeeds.
        let md5_key_hash_01 = KeyHash::from_key::<Data>(&key, true).unwrap();

        *MOCKED_MAX_SERIALIZED_CDR_SIZE.lock().unwrap() = 4 * 32 + 4;

        // Check that with a serialization limit over the bound the keyhash
        // without forced md5 still succeeds.
        let md5_key_hash_02 = KeyHash::from_key::<Data>(&key, false).unwrap();

        // Check that the results of both of these are the same md5 keyhash.
        assert_eq!(md5_key_hash_01, md5_key_hash_02);
    }
}
