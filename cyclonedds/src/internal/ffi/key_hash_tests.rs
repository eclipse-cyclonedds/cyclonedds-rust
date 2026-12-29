//! Tests for key hashes, including an example in RTPS 2.5, 9.6.4.8.

use serde::{Deserialize, Serialize};

use super::serdata_ops::{eqkey, from_keyhash, get_keyhash};
use crate::Topicable;
use crate::internal::key_hash::KeyHash;
use crate::internal::serdata::Serdata;
use crate::internal::sertype::Sertype;
use crate::sample::SampleOrKeyInner as SampleOrKey;

/// A topic type with a key that consists of a single value.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct Keyed<K, const FORCE_MD5: bool>(K);

impl<K, const FORCE_MD5: bool> Topicable for Keyed<K, FORCE_MD5>
where
    K: serde::ser::Serialize
        + serde::de::DeserializeOwned
        + std::default::Default
        + std::clone::Clone
        + std::fmt::Debug
        + std::cmp::PartialEq
        + std::hash::Hash
        + crate::cdr_bounds::CdrBounds
        + PartialEq
        + std::fmt::Debug,
{
    type Key = K;

    const FORCE_MD5_KEYHASH: bool = FORCE_MD5;

    fn from_key(key: &K) -> Self {
        Self(key.clone())
    }

    fn as_key(&self) -> K {
        self.0.clone()
    }
}

/// Computes the key hash in the same way as Cyclone DDS does and checks
/// that the key can be restored from it unless it is an MD5 digest.
#[track_caller]
fn check_key_hash<T>(sample: &T, is_md5: bool, data: &[u8])
where
    T: Topicable,
{
    let mut sertype = Box::new(Sertype::<T>::new(c"Type", true));
    let serdata = Serdata::new(&sertype, SampleOrKey::new_key(sample.as_key()));
    let mut key_hash = cyclonedds_sys::ddsi_keyhash { value: [0xff; 16] };
    unsafe { get_keyhash::<T>(&raw const serdata.inner, &raw mut key_hash, false) };
    assert_eq!(key_hash.value, KeyHash::from_data(data, is_md5).unwrap().0);

    let restored = unsafe { from_keyhash::<T>(sertype.inner.get(), &raw const key_hash) };
    assert_eq!(restored.is_null(), is_md5);
    if !is_md5 {
        let restored = unsafe { Box::from_raw(restored.cast::<Serdata<T>>()) };
        assert!(unsafe { eqkey::<T>(&raw const restored.inner, &raw const serdata.inner) });
    }

    drop(serdata);
    crate::internal::ffi::ddsi_sertype_unref(sertype.inner.get_mut());
    let _ = Box::into_raw(sertype);
}

#[test]
fn example_2() {
    #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default)]
    struct Example2 {
        #[dds(key)]
        label: String,
        #[dds(key)]
        id: i64,
    }

    let sample = Example2 {
        label: "BLUE".into(),
        id: 0x1234_5678_9abc_def0,
    };
    let data = [
        0, 0, 0, 5, b'B', b'L', b'U', b'E', 0, 0, 0, 0, 0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde,
        0xf0,
    ];
    check_key_hash(&sample, true, &data);
}

#[test]
fn alignment_is_limited_to_4_bytes() {
    #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default)]
    struct Aligned {
        #[dds(key)]
        a: u32,
        #[dds(key)]
        b: u64,
        #[dds(key)]
        c: u32,
    }

    let data = [0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 3];
    check_key_hash(&Aligned { a: 1, b: 2, c: 3 }, false, &data);
}

#[test]
fn bounds_do_not_include_trailing_padding() {
    let key: ([(u32, u8); 2], u8) = ([(1, 2), (1, 2)], 3);
    let data = [0, 0, 0, 1, 2, 0, 0, 0, 0, 0, 0, 1, 2, 3];
    check_key_hash(&Keyed::<_, false>(key), false, &data);
}

#[test]
fn md5_can_be_forced() {
    check_key_hash(&Keyed::<_, false>(1_u32), false, &[0, 0, 0, 1]);
    check_key_hash(&Keyed::<_, true>(1_u32), true, &[0, 0, 0, 1]);
}

/// The key hash must never be left uninitialized.
#[test]
fn incorrect_bounds_result_in_md5() {
    #[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Hash)]
    struct Incorrect([u32; 5]);

    impl crate::cdr_bounds::CdrBounds for Incorrect {
        fn max_serialized_cdr_size() -> crate::cdr_bounds::CdrSize {
            crate::cdr_bounds::CdrSize::Bounded(4)
        }

        fn alignment() -> usize {
            4
        }
    }

    #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    struct Undescribed {
        #[dds(key)]
        key: Incorrect,
    }

    let mut sertype = Box::new(Sertype::<Undescribed>::new(c"Type", true));
    let sample = SampleOrKey::new_sample(Undescribed::default());
    let serdata = Serdata::new(&sertype, sample);
    let mut key_hash = cyclonedds_sys::ddsi_keyhash { value: [0xff; 16] };
    unsafe { get_keyhash::<Undescribed>(&raw const serdata.inner, &raw mut key_hash, false) };
    assert_eq!(
        key_hash.value,
        KeyHash::from_data(&[0; 20], true).unwrap().0
    );

    drop(serdata);
    crate::internal::ffi::ddsi_sertype_unref(sertype.inner.get_mut());
    let _ = Box::into_raw(sertype);
}
