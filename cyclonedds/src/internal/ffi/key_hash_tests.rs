//! Tests for key hashes, including the examples in RTPS 2.5, 9.6.4.8.

use serde::{Deserialize, Serialize};

use super::serdata_ops::{eqkey, from_keyhash, get_keyhash};
use crate::cdr_bounds::CdrBounds;
use crate::internal::cdr::encoder;
use crate::internal::cdr::layout::KeyLayout;
use crate::internal::key_hash::KeyHash;
use crate::internal::serdata::Serdata;
use crate::internal::sertype::Sertype;
use crate::internal::type_support::TypeSupport;
use crate::sample::SampleOrKeyInner as SampleOrKey;
use crate::tests::domain;
use crate::xtypes::{DescribeError, Extensibility, Member, Primitive, Type, TypeKind, Version};
use crate::{Domain, Participant, Topicable, XType};

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "final")]
struct Example1 {
    #[dds(key)]
    id: i32,
    x: i32,
    y: i32,
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "final")]
struct Example2 {
    #[dds(key, bound = 12)]
    label: String,
    #[dds(key)]
    id: i64,
    x: i32,
    y: i32,
}

#[derive(XType, CdrBounds, Serialize, Deserialize, Clone, Debug, Default, PartialEq, Hash)]
#[dds(extensibility = "mutable")]
struct Nested {
    #[dds(key)]
    m_long: i32,
    u: i32,
    w: i32,
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "mutable")]
struct Example3 {
    #[dds(key, id = 40, bound = 12)]
    label: String,
    #[dds(key, id = 30)]
    m_nested: Nested,
    #[dds(id = 20)]
    x: i32,
    #[dds(id = 10)]
    y: i32,
}

/// The key takes exactly 16 bytes in XCDR2 but 20 bytes in XCDR1.
#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "final")]
struct Aligned {
    #[dds(key)]
    a: u32,
    #[dds(key)]
    b: u64,
    #[dds(key)]
    c: u32,
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct UntypedAligned {
    #[dds(key)]
    a: u32,
    #[dds(key)]
    b: u64,
    #[dds(key)]
    c: u32,
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct UntypedExample2 {
    #[dds(key)]
    label: String,
    #[dds(key)]
    id: i64,
}

#[derive(XType, CdrBounds, Serialize, Deserialize, Clone, Debug, Default, PartialEq, Hash)]
#[dds(extensibility = "appendable")]
struct Element {
    #[dds(id = 2)]
    second: u8,
    #[dds(id = 1)]
    first: u32,
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "final")]
struct Collection {
    #[dds(key)]
    elements: [Element; 1],
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "final")]
struct UnboundedCollection {
    #[dds(key)]
    elements: Vec<Element>,
}

/// Computes the key hash in the same way as Cyclone DDS does and checks
/// that the key can be restored from it unless it is an MD5 digest.
#[track_caller]
fn check_key_hash<T>(sample: &T, is_md5: bool, expected: [u8; 16])
where
    T: Topicable + PartialEq + std::fmt::Debug,
    T::Key: PartialEq + std::fmt::Debug,
{
    let domain = Domain::new(domain::unique_id()).unwrap();
    let participant = Participant::new(&domain).unwrap();
    let type_support = T::type_description()
        .unwrap()
        .map(|ty| TypeSupport::new::<T>(participant.inner, ty).unwrap());
    let mut sertype = Box::new(Sertype::<T>::new(c"Type", true, type_support));

    for version in [Version::Xcdr1, Version::Xcdr2] {
        // The representation of the sample must not affect the key hash.
        sertype.version = version;
        let sample = SampleOrKey::from_boxed_key(Box::new(sample.as_key()));
        let serdata = Box::into_raw(Box::new(Serdata::new(&sertype, sample).unwrap()));
        let mut key_hash = cyclonedds_sys::ddsi_keyhash { value: [0xff; 16] };
        unsafe { get_keyhash::<T>(serdata.cast(), &raw mut key_hash, false) };
        assert_eq!(key_hash.value, expected, "{version:?}");

        let restored = unsafe { from_keyhash::<T>(sertype.inner.get(), &raw const key_hash) };
        let serdata = unsafe { Box::from_raw(serdata) };
        if is_md5 {
            assert!(restored.is_null());
        } else {
            let restored = unsafe { Box::from_raw(restored.cast::<Serdata<T>>()) };
            assert!(unsafe { eqkey::<T>(restored.inner.get(), serdata.inner.get()) });
        }
    }

    crate::internal::ffi::ddsi_sertype_unref(sertype.inner.get_mut());
    let _ = Box::into_raw(sertype);
}

#[test]
fn test_example_1() {
    check_key_hash(
        &Example1 {
            id: 0x1234_5678,
            x: 10,
            y: 20,
        },
        false,
        [0x12, 0x34, 0x56, 0x78, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    );
}

const EXAMPLE_2: [u8; 16] = [
    0xf9, 0x1a, 0x59, 0xe3, 0x2e, 0x45, 0x35, 0xd9, 0xa6, 0x9c, 0xd5, 0xd9, 0xf5, 0xb6, 0xe3, 0x6e,
];

#[test]
fn test_example_2() {
    check_key_hash(
        &Example2 {
            label: "BLUE".into(),
            id: 0x1234_5678_9abc_def0,
            x: 10,
            y: 20,
        },
        true,
        EXAMPLE_2,
    );
}

#[test]
fn test_example_3() {
    check_key_hash(
        &Example3 {
            label: "BLUE".into(),
            m_nested: Nested {
                m_long: 0x1234_5678,
                u: 10,
                w: 20,
            },
            x: 100,
            y: 200,
        },
        true,
        [
            0x37, 0x4b, 0x96, 0xe2, 0xe7, 0x27, 0x23, 0x7f, 0x01, 0x6c, 0xc4, 0xce, 0xbb, 0x6e,
            0xb7, 0x1e,
        ],
    );
}

#[test]
fn test_alignment_is_limited_to_4_bytes() {
    let expected = [0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 3];
    check_key_hash(&Aligned { a: 1, b: 2, c: 3 }, false, expected);
    check_key_hash(&UntypedAligned { a: 1, b: 2, c: 3 }, false, expected);
}

#[test]
fn test_types_without_description_follow_the_specification() {
    check_key_hash(
        &UntypedExample2 {
            label: "BLUE".into(),
            id: 0x1234_5678_9abc_def0,
        },
        true,
        EXAMPLE_2,
    );
}

#[test]
fn test_elements_of_collections_are_key_holders() {
    // The header of the array is followed by the members ordered by their
    // id. There is no header for the appendable element.
    let element = Element {
        second: 2,
        first: 1,
    };
    check_key_hash(
        &Collection {
            elements: [element.clone()],
        },
        false,
        [0, 0, 0, 5, 0, 0, 0, 1, 2, 0, 0, 0, 0, 0, 0, 0],
    );

    let sample = UnboundedCollection {
        elements: vec![element.clone(), element],
    };
    let ty = UnboundedCollection::type_description().unwrap().unwrap();
    let TypeKind::Struct(ty) = &ty.0 else {
        panic!("expected a struct");
    };
    let layout = KeyLayout::new(ty).unwrap().unwrap();
    assert!(!layout.fits_key_hash);
    assert_eq!(
        encoder::key_hash_data(&sample.as_key(), &layout).unwrap(),
        [
            0, 0, 0, 17, 0, 0, 0, 2, 0, 0, 0, 1, 2, 0, 0, 0, 0, 0, 0, 1, 2
        ]
    );
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "final")]
struct ShortString {
    #[dds(key, bound = 11)]
    label: String,
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "final")]
struct LongString {
    #[dds(key, bound = 12)]
    label: String,
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "final")]
struct ShortSequence {
    #[dds(key, id = 2)]
    last: u8,
    #[dds(key, id = 1, bound = 5)]
    values: Vec<u16>,
}

#[test]
fn test_bounds_determine_whether_md5_is_used() {
    // The maximum size is exactly 16 bytes.
    check_key_hash(
        &ShortString { label: "ab".into() },
        false,
        [0, 0, 0, 3, b'a', b'b', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    );
    // This is the MD5 digest of the same data as above.
    check_key_hash(
        &LongString { label: "ab".into() },
        true,
        md5::Digest::finalize(md5::Digest::chain_update(
            <md5::Md5 as md5::Digest>::new(),
            [0, 0, 0, 3, b'a', b'b', 0],
        ))
        .into(),
    );
    // The position of the last member depends on the length of the sequence.
    check_key_hash(
        &ShortSequence {
            last: 9,
            values: vec![1, 2],
        },
        false,
        [0, 0, 0, 2, 0, 1, 0, 2, 9, 0, 0, 0, 0, 0, 0, 0],
    );
}

#[derive(XType, CdrBounds, Serialize, Deserialize, Clone, Debug, PartialEq, Hash)]
#[dds(extensibility = "appendable")]
enum Choice {
    #[dds(case = 3)]
    Number(u64),
    #[dds(case = 5)]
    Nested(Nested),
    #[dds(case = 6)]
    Ordered(Element),
    #[dds(case = 0)]
    Nothing,
}

impl Default for Choice {
    fn default() -> Self {
        Self::Number(0)
    }
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "final")]
struct UnionKey {
    #[dds(key, id = 2)]
    choice: Choice,
    #[dds(key, id = 1)]
    id: u8,
}

#[test]
fn test_unions_are_key_holders() {
    check_key_hash(
        &UnionKey {
            choice: Choice::Number(7),
            id: 1,
        },
        false,
        [1, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 7],
    );
    check_key_hash(
        &UnionKey {
            choice: Choice::Nested(Nested {
                m_long: 7,
                u: 8,
                w: 9,
            }),
            id: 1,
        },
        false,
        [1, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0, 7, 0, 0, 0, 0],
    );
    check_key_hash(
        &UnionKey {
            choice: Choice::Ordered(Element {
                second: 2,
                first: 7,
            }),
            id: 1,
        },
        false,
        [1, 0, 0, 0, 0, 0, 0, 6, 0, 0, 0, 7, 2, 0, 0, 0],
    );
    check_key_hash(
        &UnionKey {
            choice: Choice::Nothing,
            id: 1,
        },
        false,
        [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    );
}

#[derive(
    XType, CdrBounds, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Hash,
)]
#[dds(bit_bound = 8)]
enum SmallEnum {
    #[default]
    A,
    B,
}

#[derive(XType, CdrBounds, Serialize, Deserialize, Clone, Debug, Default, PartialEq, Hash)]
struct PartialKey {
    #[dds(key)]
    id: u32,
    name: String,
}

#[derive(XType, CdrBounds, Serialize, Deserialize, Clone, Debug, Default, PartialEq, Hash)]
struct PaddedKey {
    id: u32,
    kind: u8,
}

#[derive(XType, CdrBounds, Serialize, Deserialize, Clone, Debug, Default, PartialEq, Hash)]
struct FixedKey {
    #[dds(key)]
    id: u8,
    union: PlainUnion,
}

#[derive(XType, CdrBounds, Serialize, Deserialize, Clone, Debug, Default, PartialEq, Hash)]
#[dds(discriminator = "u8")]
enum PlainUnion {
    #[default]
    Nothing,
    Number(u64),
}

#[derive(XType, CdrBounds, Serialize, Deserialize, Clone, Debug, Default, PartialEq, Hash)]
struct OptionalKey {
    first: Option<u32>,
    second: Option<u32>,
}

/// All of the fields of nested types belong to the key if the topic type has no
/// description, and they are serialized as `serde` describes them.
#[test]
fn test_bounds_of_nested_types_without_description() {
    macro_rules! check {
        ($ty:ty, $key:expr, $is_md5:expr, $data:expr) => {{
            #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
            struct Undescribed {
                #[dds(key)]
                key: $ty,
            }
            let data: &[u8] = &$data;
            let expected = KeyHash::from_data(data, $is_md5).unwrap().0;
            check_key_hash(&Undescribed { key: $key }, $is_md5, expected);
        }};
    }

    let name = String::from("a");
    let data = [0, 0, 0, 1, 0, 0, 0, 2, b'a', 0];
    check!(PartialKey, PartialKey { id: 1, name }, true, data);

    let data = [0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
    let [a, b] = [SmallEnum::A, SmallEnum::B];
    check!([SmallEnum; 4], [b, a, b, a], false, data);
    check!([SmallEnum; 5], [a; 5], true, [0; 20]);

    // There is no padding after the elements of the array.
    let element = Element {
        second: 2,
        first: 1,
    };
    let data = [2, 0, 0, 0, 0, 0, 0, 1, 2, 0, 0, 0, 0, 0, 0, 1, 3];
    let key = ([element.clone(), element.clone()], 3);
    check!(([Element; 2], u8), key, true, data);
    let data = [1, 2, 0, 0, 0, 0, 0, 1];
    check!((u8, [Element; 1]), (1, [element]), false, data);

    let element = PaddedKey { id: 1, kind: 2 };
    let key = ([element.clone(), element], 3);
    let data = [0, 0, 0, 1, 2, 0, 0, 0, 0, 0, 0, 1, 2, 3];
    check!(([PaddedKey; 2], u8), key, false, data);

    let key = FixedKey {
        id: 9,
        union: PlainUnion::Number(7),
    };
    let data = [9, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 7];
    check!(FixedKey, key, false, data);

    let key = OptionalKey {
        first: None,
        second: Some(5),
    };
    let data = [0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 5];
    check!(OptionalKey, key, false, data);
}

/// The key hash must never be left uninitialized.
#[test]
fn test_incorrect_bounds_result_in_md5() {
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

    let mut sertype = Box::new(Sertype::<Undescribed>::new(c"Type", true, None));
    let sample = SampleOrKey::new_sample(Undescribed::default());
    let serdata = Serdata::new(&sertype, sample).unwrap();
    let mut key_hash = cyclonedds_sys::ddsi_keyhash { value: [0xff; 16] };
    unsafe { get_keyhash::<Undescribed>(serdata.inner.get(), &raw mut key_hash, false) };
    assert_eq!(
        key_hash.value,
        KeyHash::from_data(&[0; 20], true).unwrap().0
    );

    drop(serdata);
    crate::internal::ffi::ddsi_sertype_unref(sertype.inner.get_mut());
    let _ = Box::into_raw(sertype);
}

/// The key hash has to be the same regardless of whether the type is described.
#[test]
fn test_md5_can_be_forced() {
    macro_rules! check {
        ($type_description:expr) => {{
            #[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
            struct Forced {
                id: u32,
            }

            impl Topicable for Forced {
                type Key = (u32,);

                const FORCE_MD5_KEYHASH: bool = true;

                fn from_key(key: &Self::Key) -> Self {
                    Self { id: key.0 }
                }

                fn as_key(&self) -> Self::Key {
                    (self.id,)
                }

                fn type_description() -> Result<Option<Type>, DescribeError> {
                    $type_description
                }
            }

            let expected = KeyHash::from_data(&[0, 0, 0, 1], true).unwrap().0;
            check_key_hash(&Forced { id: 1 }, true, expected);
        }};
    }

    check!(Ok(None));
    check!(
        Type::structure("Forced", Extensibility::Final)
            .member(Member::new("id", Type::primitive(Primitive::UInt32)).key())
            .build()
            .map(Some)
    );
}

/// Describing a type must not conflict with a manual implementation of
/// [`CdrBounds`].
#[test]
fn test_described_types_can_implement_bounds_manually() {
    #[derive(XType, Serialize, Deserialize, Clone, Debug, Default, PartialEq, Hash)]
    struct Manual {
        id: u32,
    }

    impl CdrBounds for Manual {
        fn max_serialized_cdr_size() -> crate::cdr_bounds::CdrSize {
            u32::max_serialized_cdr_size()
        }

        fn alignment() -> usize {
            u32::alignment()
        }
    }

    #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    #[dds(extensibility = "final")]
    struct Described {
        #[dds(key)]
        key: Manual,
    }

    let sample = Described {
        key: Manual { id: 1 },
    };
    let expected = [0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    check_key_hash(&sample, false, expected);
}
