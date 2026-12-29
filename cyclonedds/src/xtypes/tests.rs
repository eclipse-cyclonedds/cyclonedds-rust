#![allow(
    clippy::duplicated_attributes,
    reason = "a union member can have several `case` attributes"
)]

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::{
    Extensibility, Member, Primitive, StructType, Type, TypeKind, UnionBuilder, Variant, Version,
    describe,
};
use crate::cdr_bounds::CdrBounds;
use crate::internal::cdr::decoder::{Decoder, Encapsulation};
use crate::internal::cdr::encoder;
use crate::internal::cdr::layout::KeyLayout;
use crate::internal::codec_error::CodecError;
use crate::internal::ffi::oracle::{Endpoints, Oracle};
use crate::qos::policy;
use crate::tests::{domain, topic};
use crate::{Domain, Error, Participant, QoS, Reader, Topic, Topicable, Writer, XType};

const VERSIONS: [Version; 2] = [Version::Xcdr1, Version::Xcdr2];

fn structure(ty: &Type) -> &StructType {
    match &ty.0 {
        TypeKind::Struct(ty) => ty,
        _ => panic!("expected a struct"),
    }
}

fn decode<T: DeserializeOwned>(data: &[u8], ty: &Type) -> Result<T, CodecError> {
    let (encapsulation, payload) = Encapsulation::split(data, ty.extensibility())?;
    let mut decoder = Decoder::new(encapsulation, payload, false);
    let value = T::deserialize(decoder.deserializer(ty))?;
    decoder.finish(ty)?;
    Ok(value)
}

fn payload<'a>(data: &'a [u8], ty: &Type) -> &'a [u8] {
    Encapsulation::split(data, ty.extensibility()).unwrap().1
}

/// The encodings that can be used for the type, starting with the default.
fn representations(ty: &Type) -> Vec<Version> {
    let default = ty.default_version();
    let is_supported = |version: &Version| *version == Version::Xcdr2 || ty.supports_xcdr1();
    let mut versions: Vec<_> = VERSIONS.into_iter().filter(is_supported).collect();
    versions.sort_by_key(|version| *version != default);
    versions
}

/// Compares the encoding of the samples with the one of Cyclone DDS.
#[track_caller]
fn check<T>(samples: &[T])
where
    T: Topicable + Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
    T::Key: PartialEq + std::fmt::Debug,
{
    let domain = Domain::new(domain::unique_id()).unwrap();
    let participant = Participant::new(&domain).unwrap();
    let ty = T::type_description().unwrap().unwrap();
    let oracle = Oracle::new(participant.inner, &ty);
    assert_eq!(representations(&ty), oracle.representations());
    let layout = KeyLayout::new(structure(&ty)).unwrap();
    assert_eq!(layout.is_some(), T::IS_KEYED);

    for (sample, version) in samples
        .iter()
        .flat_map(|sample| VERSIONS.map(|version| (sample, version)))
    {
        let little = encoder::to_vec_with_endianness(sample, &ty, version, false).unwrap();
        let big = encoder::to_vec_with_endianness(sample, &ty, version, true).unwrap();
        assert_eq!(little.len() % 4, 0);
        assert_eq!(
            encoder::to_vec(sample, &ty, version).unwrap(),
            if cfg!(target_endian = "big") {
                big.clone()
            } else {
                little.clone()
            }
        );
        assert_eq!(&decode::<T>(&little, &ty).unwrap(), sample, "{version:?}");
        assert_eq!(&decode::<T>(&big, &ty).unwrap(), sample, "{version:?}");

        let native_is_big = cfg!(target_endian = "big");
        let (native, foreign) = if native_is_big {
            (&big, &little)
        } else {
            (&little, &big)
        };
        let native_payload = payload(native, &ty);
        // Cyclone DDS does not support XCDR1 if the length of a nested appendable
        // type can't be determined.
        if !oracle.supports(version) {
            assert_eq!(version, Version::Xcdr1);
            continue;
        }
        assert_eq!(
            oracle.round_trip(native_payload, version),
            native_payload,
            "{version:?}: {sample:?}"
        );
        assert_eq!(
            oracle
                .normalize(payload(foreign, &ty), true, version, false)
                .as_deref(),
            Some(native_payload),
            "{version:?}: {sample:?}"
        );

        // Invalid data must never cause a panic.
        for length in 0..little.len() {
            let _ = decode::<T>(&little[..length], &ty);
        }
        for index in 0..little.len() {
            for value in [0, 1, 0x7f, 0x80, 0xff] {
                let mut data = little.clone();
                data[index] = value;
                let _ = decode::<T>(&data, &ty);
            }
        }

        let Some(layout) = &layout else { continue };
        let key = sample.as_key();
        let serialized = encoder::to_vec(&key, &layout.ty, version).unwrap();
        let hash_data = encoder::key_hash_data(&key, layout).unwrap();
        // The key can contain data that is not serialized.
        let check_restored = |restored: T::Key| {
            assert_eq!(
                encoder::key_hash_data(&restored, layout).unwrap(),
                hash_data
            );
        };
        check_restored(decode(&serialized, &layout.ty).unwrap());
        assert_eq!(
            payload(&serialized, &layout.ty),
            oracle.key(native_payload, version),
            "key {version:?}: {sample:?}"
        );
        assert_eq!(
            hash_data,
            oracle.key_hash_data(payload(&serialized, &layout.ty), version),
            "key hash {version:?}: {sample:?}"
        );
        if layout.fits_key_hash {
            let mut hash = hash_data.clone();
            hash.resize(16, 0);
            let restored =
                T::Key::deserialize(Decoder::from_key_hash(&hash).deserializer(&layout.ty));
            check_restored(restored.unwrap());
        }
    }
}

/// Nests types with each extensibility in all possible ways, up to a depth of
/// two, and compares the encodings that can be used with the ones of Cyclone DDS.
#[test]
fn test_data_representations_match_cyclonedds() {
    use Extensibility::{Appendable, Final, Mutable};

    fn int() -> Type {
        Type::primitive(Primitive::Int32)
    }

    fn wrap(name: &str, extensibility: Extensibility, ty: Type) -> Type {
        // The position of a member must not make a difference.
        Type::structure(name, extensibility)
            .member(Member::new("before", int()))
            .member(Member::new("value", ty))
            .member(Member::new("after", int()))
            .build()
            .unwrap()
    }

    /// Returns types that contain `ty`.
    fn containers(name: &str, ty: &Type) -> Vec<Type> {
        let mut types = vec![
            Type::sequence(ty.clone()).unwrap(),
            Type::array(ty.clone(), 2).unwrap(),
            Type::optional(ty.clone()).unwrap(),
            Type::optional(Type::sequence(ty.clone()).unwrap()).unwrap(),
        ];
        for extensibility in [Final, Appendable, Mutable] {
            types.push(wrap(
                &format!("{name}Struct{extensibility:?}"),
                extensibility,
                ty.clone(),
            ));
        }
        for extensibility in [Final, Appendable] {
            let name = format!("{name}Union{extensibility:?}");
            let union = Type::union(name, extensibility, int())
                .variant(Variant::new("value", ty.clone()).label(0))
                .variant(Variant::new("other", int()).label(1))
                .build()
                .unwrap();
            types.push(Type::optional(union.clone()).unwrap());
            types.push(union);
        }
        types
    }

    let domain = Domain::new(domain::unique_id()).unwrap();
    let participant = Participant::new(&domain).unwrap();
    let mut results = std::collections::HashSet::new();
    for inner in containers("Inner", &int()) {
        let is_optional = matches!(inner.0, TypeKind::Optional(_));
        let mut types = vec![inner.clone()];
        if !is_optional {
            types.extend(containers("Middle", &inner));
        }
        for ty in types {
            for extensibility in [Final, Appendable, Mutable] {
                let ty = wrap("Outer", extensibility, ty.clone());
                let expected = Oracle::new(participant.inner, &ty);
                assert_eq!(representations(&ty), expected.representations(), "{ty:#?}");
                results.insert(representations(&ty));
            }
        }
    }
    // Make sure that all of the possible results are covered.
    assert_eq!(results.len(), 3);
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "final")]
struct Primitives {
    boolean: bool,
    int8: i8,
    float64: f64,
    uint8: u8,
    int16: i16,
    int64: i64,
    uint16: u16,
    uint32: u32,
    character: u8,
    uint64: u64,
    int32: i32,
    float32: f32,
    #[dds(octet)]
    octet: u8,
    #[dds(char8)]
    char8: u8,
    string: String,
    last: u64,
}

fn primitives() -> Primitives {
    Primitives {
        boolean: true,
        int8: -5,
        float64: 1.25,
        uint8: 200,
        int16: -1234,
        int64: i64::MIN + 7,
        uint16: 54321,
        uint32: 0xdead_beef,
        character: 1,
        uint64: 0x0123_4567_89ab_cdef,
        int32: -7,
        float32: -0.5,
        octet: 0xff,
        char8: b'x',
        string: "grüße".to_string(),
        last: 42,
    }
}

#[test]
fn test_primitives_match_cyclonedds() {
    check(&[Primitives::default(), primitives()]);
}

#[derive(XType, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[dds(bit_bound = 8)]
enum Small {
    Negative = 1,
    #[default]
    #[dds(default)]
    Other = 5,
}

#[derive(
    XType, CdrBounds, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Hash,
)]
#[dds(bit_bound = 16)]
enum Medium {
    #[default]
    A,
    #[dds(name = "Renamed")]
    B = 300,
}

#[derive(XType, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
enum Large {
    #[default]
    Zero,
    One,
    Big = 0x1234_5678,
}

#[derive(XType, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct Meters(f64);

#[derive(XType, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct FinalInner {
    a: u8,
    b: u64,
}

#[derive(XType, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "appendable")]
struct AppendableInner {
    a: u8,
    text: String,
}

#[derive(XType, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "mutable", autoid = "hash")]
struct MutableInner {
    a: u8,
    b: u64,
    #[dds(id = 3)]
    list: Vec<u16>,
    maybe: Option<i64>,
}

#[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq)]
enum FinalUnion {
    Number(u64),
    Text(String),
    Nothing,
}

impl Default for FinalUnion {
    fn default() -> Self {
        Self::Number(0)
    }
}

#[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq)]
#[dds(extensibility = "appendable", discriminator = "Small")]
enum EnumUnion {
    #[dds(case = Small::Other)]
    Inner(AppendableInner),
    #[dds(case = Small::Negative)]
    Array([u16; 3]),
}

#[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq)]
#[dds(discriminator = "u8")]
enum DefaultUnion {
    #[dds(case = 1, case = 2)]
    Float(f64),
    #[dds(default)]
    Other(u8),
}

#[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq)]
#[dds(discriminator = "bool")]
enum BoolUnion {
    #[dds(case = true)]
    Yes(Vec<u8>),
    #[dds(case = false)]
    No(i64),
}

macro_rules! composite {
    ($name:ident, $extensibility:literal) => {
        #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
        #[dds(extensibility = $extensibility)]
        struct $name {
            first: u8,
            small: Small,
            medium: Medium,
            large: Large,
            meters: Meters,
            bytes: Vec<u8>,
            longs: Vec<u64>,
            strings: Vec<String>,
            enums: Vec<Small>,
            nested: Vec<Vec<u64>>,
            array: [u16; 3],
            matrix: [[u64; 2]; 2],
            string_array: [String; 2],
            enum_array: [Medium; 3],
            final_inner: FinalInner,
            appendable_inner: AppendableInner,
            mutable_inner: MutableInner,
            finals: Vec<FinalInner>,
            appendables: Vec<AppendableInner>,
            mutables: [MutableInner; 2],
            final_union: FinalUnion,
            unions: Vec<EnumUnion>,
            defaults: Vec<DefaultUnion>,
            bools: Vec<BoolUnion>,
            boxed: Box<u32>,
            flag: bool,
            flags: Vec<bool>,
            last: u64,
        }

        impl $name {
            fn example() -> Self {
                let mutable = MutableInner {
                    a: 9,
                    b: 10,
                    list: vec![1, 2, 3],
                    maybe: Some(-1),
                };
                Self {
                    first: 1,
                    small: Small::Negative,
                    medium: Medium::B,
                    large: Large::Big,
                    meters: Meters(2.5),
                    bytes: vec![1, 2, 3],
                    longs: vec![4, 5],
                    strings: vec!["a".into(), "".into(), "abcd".into()],
                    enums: vec![Small::Negative, Small::Other, Small::Other],
                    nested: vec![vec![1], vec![], vec![2, 3]],
                    array: [1, 2, 3],
                    matrix: [[1, 2], [3, 4]],
                    string_array: ["x".into(), "yz".into()],
                    enum_array: [Medium::A, Medium::B, Medium::A],
                    final_inner: FinalInner { a: 1, b: 2 },
                    appendable_inner: AppendableInner {
                        a: 3,
                        text: "text".into(),
                    },
                    mutable_inner: mutable.clone(),
                    finals: vec![FinalInner { a: 5, b: 6 }, FinalInner { a: 7, b: 8 }],
                    appendables: vec![AppendableInner {
                        a: 1,
                        text: "t".into(),
                    }],
                    mutables: [MutableInner::default(), mutable],
                    final_union: FinalUnion::Text("union".into()),
                    unions: vec![
                        EnumUnion::Array([1, 2, 3]),
                        EnumUnion::Inner(AppendableInner::default()),
                    ],
                    defaults: vec![DefaultUnion::Float(1.0), DefaultUnion::Other(3)],
                    bools: vec![BoolUnion::Yes(vec![1]), BoolUnion::No(-1)],
                    boxed: Box::new(77),
                    flag: true,
                    flags: vec![true, false, true],
                    last: u64::MAX,
                }
            }
        }
    };
}

composite!(FinalComposite, "final");
composite!(AppendableComposite, "appendable");
composite!(MutableComposite, "mutable");

#[test]
fn test_final_types_match_cyclonedds() {
    check(&[FinalComposite::default(), FinalComposite::example()]);
}

#[test]
fn test_appendable_types_match_cyclonedds() {
    check(&[
        AppendableComposite::default(),
        AppendableComposite::example(),
    ]);
}

#[test]
fn test_mutable_types_match_cyclonedds() {
    check(&[MutableComposite::default(), MutableComposite::example()]);
}

macro_rules! optionals {
    ($name:ident, $extensibility:literal) => {
        #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
        #[dds(extensibility = $extensibility)]
        struct $name {
            byte: Option<u8>,
            before: u8,
            long: Option<u64>,
            text: Option<String>,
            list: Option<Vec<u64>>,
            inner: Option<MutableInner>,
            appendable: Option<AppendableInner>,
            array: Option<[u16; 3]>,
            small: Option<Small>,
            union: Option<FinalUnion>,
            after: u64,
        }

        impl $name {
            fn example() -> Self {
                Self {
                    byte: Some(1),
                    before: 2,
                    long: Some(3),
                    text: Some("four".into()),
                    list: Some(vec![5, 6]),
                    inner: Some(MutableInner::default()),
                    appendable: Some(AppendableInner::default()),
                    array: Some([7, 8, 9]),
                    small: Some(Small::Negative),
                    union: Some(FinalUnion::Number(10)),
                    after: 11,
                }
            }
        }
    };
}

optionals!(FinalOptionals, "final");
optionals!(AppendableOptionals, "appendable");
optionals!(MutableOptionals, "mutable");

#[test]
fn test_optional_members_match_cyclonedds() {
    check(&[FinalOptionals::default(), FinalOptionals::example()]);
    check(&[
        AppendableOptionals::default(),
        AppendableOptionals::example(),
    ]);
    check(&[MutableOptionals::default(), MutableOptionals::example()]);
}

/// The extensibility of an enum does not affect how it is serialized.
#[test]
fn test_appendable_enums_match_cyclonedds() {
    #[derive(
        XType, CdrBounds, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Hash,
    )]
    #[dds(extensibility = "appendable", bit_bound = 16)]
    enum State {
        #[default]
        Idle,
        Running = 300,
    }

    #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    #[dds(extensibility = "final")]
    struct Machine {
        #[dds(key)]
        state: State,
        history: Vec<State>,
        last: u64,
    }

    check(&[
        Machine::default(),
        Machine {
            state: State::Running,
            history: vec![State::Idle, State::Running],
            last: 1,
        },
    ]);
}

/// Unit variants are not part of the type that Cyclone DDS knows.
#[test]
fn test_unit_variants_match_cyclonedds() {
    #[derive(XType, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    #[dds(extensibility = "appendable")]
    enum UnitDefault {
        #[dds(case = 1)]
        Number(u64),
        #[dds(case = 2)]
        Empty,
        #[default]
        #[dds(default)]
        Other,
    }

    #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    #[dds(extensibility = "final")]
    struct Units {
        union: FinalUnion,
        default: Option<UnitDefault>,
        last: u8,
    }

    let sample = |union, default| Units {
        union,
        default: Some(default),
        last: 1,
    };
    check(&[
        sample(FinalUnion::Nothing, UnitDefault::Empty),
        sample(FinalUnion::Number(1), UnitDefault::Other),
        sample(FinalUnion::Nothing, UnitDefault::Number(1)),
    ]);
}

#[test]
fn test_unions_with_unit_variants_round_trip() {
    let ty = describe::<FinalUnion>().unwrap();
    for version in VERSIONS {
        for value in [
            FinalUnion::Number(1),
            FinalUnion::Text("a".into()),
            FinalUnion::Nothing,
        ] {
            let data = encoder::to_vec(&value, &ty, version).unwrap();
            assert_eq!(decode::<FinalUnion>(&data, &ty).unwrap(), value);
        }
    }
}

macro_rules! keyed {
    ($name:ident, $extensibility:literal, $string:ty, $value:expr) => {
        #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
        #[dds(extensibility = $extensibility)]
        struct $name {
            #[dds(id = 40)]
            before: u64,
            #[dds(key, id = 30)]
            late: u8,
            payload: String,
            #[dds(key, id = 10)]
            early: $string,
            #[dds(key, id = 20)]
            small: Medium,
        }

        impl $name {
            fn example() -> Self {
                Self {
                    before: 1,
                    late: 2,
                    payload: "payload".into(),
                    early: $value,
                    small: Medium::B,
                }
            }
        }
    };
}

keyed!(FinalKeyed, "final", u32, 7);
keyed!(AppendableKeyed, "appendable", u64, 7);
keyed!(MutableKeyed, "mutable", [u16; 3], [1, 2, 3]);
keyed!(StringKeyed, "appendable", String, "a longer key".into());
keyed!(MutableStringKeyed, "mutable", String, "key".into());

#[test]
fn test_keys_match_cyclonedds() {
    check(&[FinalKeyed::default(), FinalKeyed::example()]);
    check(&[AppendableKeyed::default(), AppendableKeyed::example()]);
    check(&[MutableKeyed::default(), MutableKeyed::example()]);
    check(&[StringKeyed::default(), StringKeyed::example()]);
    check(&[MutableStringKeyed::default(), MutableStringKeyed::example()]);
}

#[derive(XType, CdrBounds, Serialize, Deserialize, Clone, Debug, Default, PartialEq, Hash)]
#[dds(extensibility = "mutable")]
struct KeyPart {
    #[dds(id = 5, key)]
    second: u32,
    #[dds(id = 2, key)]
    first: u16,
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "final")]
struct NestedKey {
    #[dds(key)]
    part: KeyPart,
    value: String,
}

#[test]
fn test_nested_keys_match_cyclonedds() {
    check(&[
        NestedKey::default(),
        NestedKey {
            part: KeyPart {
                second: 1,
                first: 2,
            },
            value: "v".into(),
        },
    ]);
}

/// A described topic type that is also used as a key of other topic types.
#[derive(Topicable, CdrBounds, Serialize, Deserialize, Clone, Debug, Default, PartialEq, Hash)]
#[dds(extensibility = "final")]
struct Identity {
    #[dds(key)]
    id: u32,
    revision: u16,
}

#[test]
fn test_topic_types_can_be_used_as_a_key() {
    use crate::cdr_bounds::CdrSize;

    #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    #[dds(extensibility = "final")]
    struct Described {
        #[dds(key)]
        identity: Identity,
        value: String,
    }

    #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    struct Plain {
        #[dds(key)]
        identity: Identity,
        value: String,
    }

    let identity = Identity { id: 1, revision: 2 };
    check(&[
        Described::default(),
        Described {
            identity: identity.clone(),
            value: "v".into(),
        },
    ]);

    let plain = Plain {
        identity,
        value: "v".into(),
    };
    assert_eq!(plain.as_key().identity, plain.identity);
    assert_eq!(
        <<Plain as Topicable>::Key as CdrBounds>::max_serialized_cdr_size(),
        CdrSize::Bounded(6)
    );
}

#[test]
fn test_encapsulation_identifies_the_encoding() {
    use Version::{Xcdr1, Xcdr2};

    fn header<T: XType + Default + Serialize>(version: Version, big_endian: bool) -> [u8; 2] {
        let ty = describe::<T>().unwrap();
        let data =
            encoder::to_vec_with_endianness(&T::default(), &ty, version, big_endian).unwrap();
        [data[0], data[1]]
    }

    /// Checks that only the format of the type is accepted.
    fn check_formats<T: XType + Default + Serialize + DeserializeOwned>() {
        let ty = describe::<T>().unwrap();
        for version in VERSIONS {
            for big_endian in [false, true] {
                let mut data =
                    encoder::to_vec_with_endianness(&T::default(), &ty, version, big_endian)
                        .unwrap();
                let expected = data[1];
                let identifiers = match version {
                    Xcdr1 => 0x00..=0x03,
                    Xcdr2 => 0x06..=0x0b,
                };
                for identifier in identifiers.filter(|value| value % 2 == expected % 2) {
                    data[1] = identifier;
                    assert_eq!(decode::<T>(&data, &ty).is_ok(), identifier == expected);
                }
            }
        }
    }
    assert_eq!(header::<FinalInner>(Xcdr1, true), [0, 0]);
    assert_eq!(header::<FinalInner>(Xcdr1, false), [0, 1]);
    assert_eq!(header::<AppendableInner>(Xcdr1, false), [0, 1]);
    assert_eq!(header::<MutableInner>(Xcdr1, true), [0, 2]);
    assert_eq!(header::<MutableInner>(Xcdr1, false), [0, 3]);
    assert_eq!(header::<FinalInner>(Xcdr2, true), [0, 6]);
    assert_eq!(header::<FinalInner>(Xcdr2, false), [0, 7]);
    assert_eq!(header::<AppendableInner>(Xcdr2, true), [0, 8]);
    assert_eq!(header::<AppendableInner>(Xcdr2, false), [0, 9]);
    assert_eq!(header::<MutableInner>(Xcdr2, true), [0, 10]);
    assert_eq!(header::<MutableInner>(Xcdr2, false), [0, 11]);

    check_formats::<FinalInner>();
    check_formats::<AppendableInner>();
    check_formats::<MutableInner>();

    let ty = describe::<FinalInner>().unwrap();
    assert!(decode::<FinalInner>(&[], &ty).is_err());
    assert!(decode::<FinalInner>(&[0xff, 0xff, 0, 0], &ty).is_err());
}

#[test]
fn test_unexpected_data_after_final_types_is_rejected() {
    #[derive(XType, Deserialize, Debug, PartialEq)]
    struct Final {
        id: u16,
    }

    #[derive(XType, Deserialize, Debug, PartialEq)]
    #[dds(extensibility = "appendable")]
    struct Appendable {
        id: u16,
    }

    let ty = describe::<Final>().unwrap();
    let decode_final = |data: &[u8]| decode::<Final>(data, &ty);
    assert_eq!(decode_final(&[0, 1, 0, 0, 7, 0]), Ok(Final { id: 7 }));
    // The size of the padding may be missing from the header.
    let padded = [0, 1, 0, 0, 7, 0, 0, 0];
    assert_eq!(decode_final(&padded), Ok(Final { id: 7 }));
    let too_long = [0, 1, 0, 0, 7, 0, 0, 0, 1];
    assert!(decode_final(&too_long).is_err());

    // The writer may know about additional members.
    let ty = describe::<Appendable>().unwrap();
    assert_eq!(
        decode::<Appendable>(&too_long, &ty),
        Ok(Appendable { id: 7 })
    );
}

/// The writer may use plain CDR because its type has no description. Its data
/// could look like an empty parameter list.
#[test]
fn test_undescribed_samples_are_not_misinterpreted_as_mutable() {
    #[derive(XType, Deserialize, Debug, PartialEq)]
    #[dds(extensibility = "mutable")]
    struct Mutable {
        id: u32,
    }

    let ty = describe::<Mutable>().unwrap();
    assert_eq!(
        decode::<Mutable>(&[0, 3, 0, 0, 0x02, 0x3f, 0, 0], &ty),
        Ok(Mutable { id: 0 })
    );
    assert!(decode::<Mutable>(&[0, 1, 0, 0, 0x02, 0x3f, 0, 0], &ty).is_err());
}

/// The [`Option`] of a writer whose type has no description looks like an
/// optional member that is missing. The sample has to be discarded instead of
/// losing the value.
#[test]
fn test_undescribed_options_are_not_misinterpreted() {
    #[derive(XType, Serialize, Deserialize, Debug, PartialEq)]
    struct Optional {
        id: u32,
        value: Option<u32>,
    }

    let sample = Optional {
        id: 1,
        value: Some(5),
    };
    let mut data = vec![0, 1, 0, 0];
    data.extend(cdr_encoding::to_vec::<_, byteorder::LittleEndian>(&sample).unwrap());
    assert_eq!(data, [0, 1, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 5, 0, 0, 0]);
    assert_eq!(
        decode::<Optional>(&data, &describe::<Optional>().unwrap()),
        Err(CodecError::Malformed("unexpected data after the value"))
    );
}

/// Serializes one type and deserializes another one.
fn convert<A, B>(value: &A, version: Version) -> Result<B, CodecError>
where
    A: XType + Serialize,
    B: XType + DeserializeOwned,
{
    let data = encoder::to_vec(value, &describe::<A>().unwrap(), version).unwrap();
    decode(&data, &describe::<B>().unwrap())
}

#[test]
fn test_appendable_types_can_be_extended() {
    #[derive(XType, Serialize, Deserialize, Debug, Default, PartialEq)]
    #[dds(extensibility = "appendable")]
    struct Old {
        a: u32,
    }

    #[derive(XType, Serialize, Deserialize, Debug, Default, PartialEq)]
    #[dds(extensibility = "appendable")]
    struct New {
        a: u32,
        b: String,
        c: Option<u8>,
        d: Small,
        e: [u16; 2],
        f: FinalInner,
        g: Vec<u32>,
        h: bool,
        i: f32,
    }

    let new = New {
        a: 1,
        b: "b".into(),
        c: Some(2),
        ..Default::default()
    };
    for version in VERSIONS {
        assert_eq!(
            convert::<_, New>(&Old { a: 1 }, version).unwrap(),
            New {
                a: 1,
                ..Default::default()
            }
        );
        assert_eq!(convert::<_, Old>(&new, version).unwrap(), Old { a: 1 });
    }
    // Elements of a sequence have a length in XCDR2.
    let list = vec![Old { a: 1 }, Old { a: 2 }];
    let ty = Type::sequence(describe::<Old>().unwrap()).unwrap();
    let new_ty = Type::sequence(describe::<New>().unwrap()).unwrap();
    let data = encoder::to_vec(&list, &ty, Version::Xcdr2).unwrap();
    let list = decode::<Vec<New>>(&data, &new_ty).unwrap();
    assert_eq!(list.iter().map(|new| new.a).collect::<Vec<_>>(), [1, 2]);
}

/// The reader must not make up a value that was not sent.
#[test]
fn test_missing_unions_require_a_default_variant() {
    #[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq)]
    enum Union {
        #[dds(case = 1)]
        Left(u32),
        #[dds(case = 2)]
        Empty,
    }

    #[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq)]
    enum WithDefault {
        #[dds(case = 1)]
        Left(u32),
        #[dds(default)]
        Empty,
    }

    #[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq)]
    struct Nested {
        unions: [Union; 1],
    }

    macro_rules! check {
        ($extensibility:literal, $ty:ty, $expected:expr) => {{
            #[derive(XType, Serialize, Deserialize, Debug, PartialEq)]
            #[dds(extensibility = $extensibility)]
            struct Old {
                a: u32,
            }

            #[derive(XType, Serialize, Deserialize, Debug, PartialEq)]
            #[dds(extensibility = $extensibility)]
            struct New {
                a: u32,
                added: $ty,
            }

            let expected: Result<$ty, CodecError> = $expected;
            for version in VERSIONS {
                assert_eq!(
                    convert::<_, New>(&Old { a: 1 }, version).map(|new| new.added),
                    expected
                );
            }
        }};
    }
    macro_rules! check_all {
        ($extensibility:literal) => {
            let error = CodecError::Malformed("no default variant for the missing union");
            check!($extensibility, Union, Err(error.clone().in_member("added")));
            check!($extensibility, Nested, Err(error.in_member("added")));
            check!($extensibility, WithDefault, Ok(WithDefault::Empty));
            check!($extensibility, Option<Union>, Ok(None));
            check!($extensibility, Vec<Union>, Ok(vec![]));
        };
    }
    check_all!("appendable");
    check_all!("mutable");
}

/// Data that does not belong to the key is never part of a serialized key, which
/// must not prevent that instances are disposed.
#[test]
fn test_keys_can_contain_unions_without_a_default_variant() {
    #[derive(XType, CdrBounds, Serialize, Deserialize, Clone, Debug, PartialEq, Hash)]
    enum Union {
        #[dds(case = 1)]
        Left(u32),
        #[dds(case = 2)]
        Right(u32),
    }

    #[derive(XType, CdrBounds, Serialize, Deserialize, Clone, Debug, PartialEq, Hash)]
    struct Part {
        #[dds(key)]
        id: u32,
        union: Union,
        unions: [Union; 1],
    }

    impl Default for Part {
        fn default() -> Self {
            Self {
                id: 0,
                union: Union::Right(0),
                unions: [Union::Right(0)],
            }
        }
    }

    #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    #[dds(extensibility = "final")]
    struct Sample {
        #[dds(key)]
        part: Part,
    }

    let mut sample = Sample::default();
    sample.part.id = 7;
    let ty = Sample::type_description().unwrap().unwrap();
    let layout = KeyLayout::new(structure(&ty)).unwrap().unwrap();
    for version in VERSIONS {
        let data = encoder::to_vec(&sample.as_key(), &layout.ty, version).unwrap();
        let key = decode::<<Sample as Topicable>::Key>(&data, &layout.ty).unwrap();
        assert_eq!(key.part.id, 7);
    }
}

/// Cyclone DDS has to use the same default values for missing members.
#[test]
fn test_default_literals_match_cyclonedds() {
    #[derive(XType, Serialize, Deserialize, Debug, PartialEq)]
    enum Implicit {
        High = 5,
        Low = 1,
    }

    #[derive(XType, Serialize, Deserialize, Debug, PartialEq)]
    enum Explicit {
        High = 5,
        Low = 1,
        #[dds(default)]
        Middle = 3,
    }

    #[derive(XType, Serialize, Deserialize, Debug, PartialEq)]
    #[dds(discriminator = "Implicit")]
    enum Union {
        #[dds(case = 1)]
        Low(u8),
        #[dds(case = 5)]
        High(u16),
    }

    #[derive(XType, Serialize, Deserialize, Debug, PartialEq)]
    #[dds(extensibility = "appendable")]
    struct Old {
        a: u32,
    }

    #[derive(XType, Serialize, Deserialize, Debug, PartialEq)]
    #[dds(extensibility = "appendable")]
    struct New {
        a: u32,
        implicit: Implicit,
        explicit: Explicit,
        union: Union,
    }

    let domain = Domain::new(domain::unique_id()).unwrap();
    let participant = Participant::new(&domain).unwrap();
    let old_ty = describe::<Old>().unwrap();
    let ty = describe::<New>().unwrap();
    let oracle = Oracle::new(participant.inner, &ty);
    let version = Version::Xcdr2;

    let data = encoder::to_vec(&Old { a: 1 }, &old_ty, version).unwrap();
    let new = decode::<New>(&data, &ty).unwrap();
    assert_eq!(
        new,
        New {
            a: 1,
            implicit: Implicit::High,
            explicit: Explicit::Middle,
            union: Union::High(0),
        }
    );
    let expected = encoder::to_vec(&new, &ty, version).unwrap();
    let actual = oracle.round_trip(payload(&data, &old_ty), version);
    assert_eq!(actual, payload(&expected, &ty));
}

#[test]
fn test_mutable_members_can_be_reordered() {
    #[derive(XType, Serialize, Deserialize, Debug, Default, PartialEq)]
    #[dds(extensibility = "mutable", autoid = "hash")]
    struct Reordered {
        list: Vec<u16>,
        b: u64,
        added: Option<String>,
    }

    let hash = describe::<MutableInner>().unwrap();
    let list_id = structure(&hash).members[2].id;
    assert_eq!(list_id, 3);

    let value = MutableInner {
        a: 1,
        b: 2,
        list: vec![3],
        maybe: Some(4),
    };
    for version in VERSIONS {
        let result = convert::<_, Reordered>(&value, version).unwrap();
        // The explicit id of `list` differs, so it is not the same member.
        assert_eq!(
            result,
            Reordered {
                b: 2,
                ..Default::default()
            }
        );
    }
}

#[test]
fn test_unknown_members_must_be_understood() {
    #[derive(XType, Serialize, Deserialize, Debug, Default, PartialEq)]
    #[dds(extensibility = "mutable")]
    struct Writer {
        a: u32,
        #[dds(must_understand)]
        b: u32,
    }

    #[derive(XType, Serialize, Deserialize, Debug, Default, PartialEq)]
    #[dds(extensibility = "mutable")]
    struct Reader {
        a: u32,
    }

    for version in VERSIONS {
        assert!(convert::<_, Reader>(&Writer { a: 1, b: 2 }, version).is_err());
        assert!(convert::<_, Writer>(&Reader { a: 1 }, version).is_err());
    }
}

#[test]
fn test_type_widening_can_be_prevented() {
    let ty = describe::<AppendableInner>().unwrap();
    let data = [0, 9, 0, 3, 1, 0, 0, 0, 1, 0, 0, 0];
    assert_eq!(decode::<AppendableInner>(&data, &ty).unwrap().a, 1);
    let (encapsulation, payload) = Encapsulation::split(&data, ty.extensibility()).unwrap();
    let mut decoder = Decoder::new(encapsulation, payload, true);
    assert!(AppendableInner::deserialize(decoder.deserializer(&ty)).is_err());
}

#[test]
fn test_invalid_descriptions_are_rejected() {
    let int = || Type::primitive(Primitive::Int32);
    let build = |members: Vec<Member>, extensibility| {
        members
            .into_iter()
            .fold(Type::structure("T", extensibility), |ty, member| {
                ty.member(member)
            })
            .build()
    };
    // Duplicate names and ids.
    assert!(
        build(
            vec![Member::new("a", int()), Member::new("a", int())],
            Extensibility::Final
        )
        .is_err()
    );
    assert!(
        build(
            vec![Member::new("a", int()).id(1), Member::new("b", int()).id(1)],
            Extensibility::Final
        )
        .is_err()
    );
    assert!(build(vec![Member::new("a\0", int())], Extensibility::Final).is_err());
    assert!(
        build(
            vec![Member::new("a", int()).id(u32::MAX)],
            Extensibility::Final
        )
        .is_err()
    );
    assert_eq!(
        Error::from(build(vec![], Extensibility::Final).unwrap_err()),
        Error::Unsupported
    );
    assert!(Type::array(int(), 0).is_err());
    assert!(Type::sequence(Type::optional(int()).unwrap()).is_err());
    assert!(int().with_u8_as(Primitive::Byte).is_err());

    assert!(
        Type::enumeration("E", Extensibility::Final)
            .build()
            .is_err()
    );
    assert!(
        Type::enumeration("E", Extensibility::Final)
            .literal("A", 1)
            .literal("B", 1)
            .build()
            .is_err()
    );
    assert!(
        Type::enumeration("E", Extensibility::Final)
            .bit_bound(8)
            .literal("A", 300)
            .build()
            .is_err()
    );
    assert!(
        Type::enumeration("E", Extensibility::Final)
            .bit_bound(33)
            .literal("A", 0)
            .build()
            .is_err()
    );
    assert_eq!(
        Type::enumeration("E", Extensibility::Mutable)
            .literal("A", 0)
            .build()
            .map_err(Error::from),
        Err(Error::Unsupported)
    );

    let union = |discriminator| Type::union("U", Extensibility::Final, discriminator);
    assert!(union(int()).build().is_err());
    assert!(
        union(int())
            .variant(Variant::new("A", int()).label(1))
            .variant(Variant::new("B", int()).label(1))
            .build()
            .is_err()
    );
    assert!(
        union(Type::string())
            .variant(Variant::new("A", int()).label(1))
            .build()
            .is_err()
    );
    assert!(
        Type::union("U", Extensibility::Mutable, int())
            .variant(Variant::new("A", int()).label(1))
            .build()
            .is_err()
    );
    // Cyclone DDS would select the default case for the unit variant.
    assert_eq!(
        union(int())
            .variant(Variant::unit("A").label(1))
            .variant(Variant::new("B", int()).default_case())
            .build()
            .map_err(Error::from),
        Err(Error::Unsupported)
    );
}

#[test]
fn test_recursive_types_are_not_supported() {
    #[derive(XType, Serialize, Deserialize)]
    struct Node {
        children: Vec<Node>,
    }
    assert_eq!(
        Error::from(describe::<Node>().unwrap_err()),
        Error::Unsupported
    );
}

#[test]
fn test_mismatched_values_are_errors() {
    let ty = describe::<FinalInner>().unwrap();
    for version in VERSIONS {
        assert!(encoder::to_vec(&1_u8, &ty, version).is_err());
        assert!(encoder::to_vec(&"text", &ty, version).is_err());
        assert!(encoder::to_vec(&(1_u8,), &ty, version).is_err());
        assert!(encoder::to_vec(&(1_u8, 2_u64, 3_u8), &ty, version).is_err());
        assert!(encoder::to_vec(&(1_u8, 2_u32), &ty, version).is_err());
        assert_eq!(
            encoder::to_vec(&(1_u8, 2_u64), &ty, version).unwrap(),
            encoder::to_vec(&FinalInner { a: 1, b: 2 }, &ty, version).unwrap()
        );
        let string = Type::string();
        assert!(encoder::to_vec(&'a', &string, version).is_err());
    }
}

/// Sequences of primitive types are encoded separately if the length does not
/// have to be provided by the implementation of [`Serialize`].
#[test]
fn test_sequences_do_not_depend_on_how_they_are_serialized() {
    /// Serializes the elements one by one.
    struct Elements<'a, T>(&'a [T]);

    impl<T: Serialize> Serialize for Elements<'_, T> {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            use serde::ser::SerializeSeq;

            let mut sequence = serializer.serialize_seq(None)?;
            for element in self.0 {
                sequence.serialize_element(element)?;
            }
            sequence.end()
        }
    }

    /// Serializes an iterator of unknown length.
    struct Filtered<'a, T>(&'a [T]);

    impl<T: Serialize> Serialize for Filtered<'_, T> {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.collect_seq(self.0.iter().filter(|_element| true))
        }
    }

    #[track_caller]
    fn check<T: Serialize>(elements: &[T], element: Primitive, other: Primitive) {
        let outer = |sequence: Type| {
            Type::structure("Outer", Extensibility::Final)
                .member(Member::new("first", Type::primitive(Primitive::UInt16)))
                .member(Member::new("sequence", sequence))
                .build()
                .unwrap()
        };
        let sequence = |element| Type::sequence(Type::primitive(element)).unwrap();
        let ty = outer(sequence(element));
        let mismatched = outer(sequence(other));
        let bounded = outer(sequence(element).with_bound(1).unwrap());

        for (version, big_endian) in VERSIONS
            .into_iter()
            .flat_map(|version| [false, true].map(|big_endian| (version, big_endian)))
        {
            let encode = |ty| {
                let results = [
                    encoder::to_vec_with_endianness(&(1_u16, elements), ty, version, big_endian),
                    encoder::to_vec_with_endianness(
                        &(1_u16, Elements(elements)),
                        ty,
                        version,
                        big_endian,
                    ),
                    encoder::to_vec_with_endianness(
                        &(1_u16, Filtered(elements)),
                        ty,
                        version,
                        big_endian,
                    ),
                ];
                assert_eq!(results[0], results[1]);
                assert_eq!(results[0], results[2]);
                let [result, ..] = results;
                result
            };
            assert!(encode(&ty).is_ok());
            assert_eq!(
                encode(&bounded),
                Err(CodecError::TooLong.in_member("sequence"))
            );
            assert_eq!(
                encode(&mismatched),
                Err(CodecError::Mismatch("unexpected primitive type").in_member("sequence"))
            );
            assert!(encode(&outer(Type::string())).is_err());
        }
    }

    check(&[true, false], Primitive::Boolean, Primitive::UInt8);
    check(&[1_u8, 2, 3], Primitive::Byte, Primitive::Int8);
    check(&[1_i16, -2, 3], Primitive::Int16, Primitive::UInt16);
    check(&[1_f32, -2.5], Primitive::Float32, Primitive::Float64);
    check(&[1_u64, 1 << 40], Primitive::UInt64, Primitive::Int64);
}

/// Waits until `f` returns a value.
#[track_caller]
fn wait_for<R>(mut f: impl FnMut() -> Option<R>) -> R {
    let start = std::time::Instant::now();
    loop {
        if let Some(result) = f() {
            return result;
        }
        assert!(start.elapsed().as_secs() < 20, "timeout");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// The value of the discriminator for the default case can be negative.
#[test]
fn test_default_cases_can_use_any_value() {
    let build = |discriminator, labels: std::ops::RangeInclusive<i32>| {
        let int = || Type::primitive(Primitive::Int32);
        let variant = labels.fold(Variant::new("a", int()), Variant::label);
        Type::union(
            "Union",
            Extensibility::Final,
            Type::primitive(discriminator),
        )
        .variant(variant)
        .variant(Variant::new("b", int()).default_case())
        .build()
        .map(|ty| match ty.0 {
            TypeKind::Union(ty) => ty.cases[1].discriminator,
            _ => panic!("expected a union"),
        })
    };

    assert_eq!(build(Primitive::Int8, 1..=5), Ok(0));
    assert_eq!(build(Primitive::Int8, -128..=126), Ok(127));
    assert_eq!(build(Primitive::Int8, 0..=127), Ok(-1));
    assert_eq!(build(Primitive::Int8, -127..=127), Ok(-128));
    assert_eq!(build(Primitive::Int16, 0..=32767), Ok(-1));
    assert_eq!(build(Primitive::Boolean, 0..=0), Ok(1));
    // All of the values are used.
    assert!(build(Primitive::Int8, -128..=127).is_err());
    assert!(build(Primitive::UInt8, 0..=255).is_err());
    assert!(build(Primitive::Boolean, 0..=1).is_err());
}

/// Exchanges samples with endpoints that are created with the C API and which
/// belong to another domain, so that the type information and the samples are
/// transferred over the network.
#[track_caller]
fn check_interoperability<T>(sample: &T)
where
    T: Topicable + Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let ids = [domain::unique_id(), domain::unique_id()];
    let config = format!(
        "<Domain>
           <General><Interfaces><NetworkInterface address='127.0.0.1' /></Interfaces></General>
           <Discovery><ExternalDomainId>{}</ExternalDomainId></Discovery>
           <Internal><GenerateKeyhash>true</GenerateKeyhash></Internal>
         </Domain>",
        ids[1]
    );
    let [rust_domain, c_domain] = ids.map(|id| Domain::new_with_xml_config(id, &config).unwrap());
    let participant = Participant::new(&rust_domain).unwrap();
    let c_participant = Participant::new(&c_domain).unwrap();
    let ty = T::type_description().unwrap().unwrap();
    let oracle = Oracle::new(c_participant.inner, &ty);

    for representation in [
        None,
        Some(policy::DataRepresentationKind::Xcdr1),
        Some(policy::DataRepresentationKind::Xcdr2),
    ] {
        let version = match representation {
            Some(policy::DataRepresentationKind::Xcdr1) => Version::Xcdr1,
            _ => Version::Xcdr2,
        };
        if !oracle.supports(version) {
            continue;
        }

        let mut qos = QoS::new()
            .with_reliability(policy::Reliability::Reliable {
                max_blocking_time: crate::Duration::from_secs(1),
            })
            .with_durability(policy::Durability::TransientLocal)
            .with_history(policy::History::KeepAll)
            .with_type_consistency_enforcement(
                policy::TypeConsistencyEnforcement::DisallowTypeCoercion {
                    force_type_validation: true,
                },
            );
        if let Some(representation) = representation {
            qos = qos.with_data_representation(policy::DataRepresentation {
                value: vec![representation],
            });
        }

        let name = topic::unique_name();
        let topic = Topic::<T>::builder(&participant, &name)
            .with_qos(&qos)
            .build()
            .unwrap();
        let payload = encoder::to_vec(sample, &ty, version).unwrap();
        let payload = self::payload(&payload, &ty);

        let c = Endpoints::new(c_participant.inner, &oracle, &name, &qos.inner);
        let writer = Writer::builder(&topic).with_qos(&qos).build().unwrap();
        writer.write(sample).unwrap();
        assert_eq!(wait_for(|| c.take(version)), payload, "{representation:?}");
        writer.dispose(&sample.as_key()).unwrap();
        assert_eq!(
            wait_for(|| c.take_instance_state()),
            cyclonedds_sys::dds_instance_state_DDS_IST_NOT_ALIVE_DISPOSED,
            "{representation:?}"
        );
        drop(writer);

        // The C writer also has its own reader in the same domain.
        let reader = Reader::builder(&topic).with_qos(&qos).build().unwrap();
        let take = || {
            wait_for(|| {
                let samples = reader.take().unwrap();
                (!samples.is_empty()).then_some(samples)
            })
        };
        c.write(payload, version);
        let samples = take();
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].sample(), Some(sample), "{representation:?}");
        c.dispose(payload, version);
        let samples = take();
        assert_eq!(samples.len(), 1);
        assert!(samples[0].is_key(), "{representation:?}");
    }
}

#[test]
fn test_primitives_are_interoperable() {
    check_interoperability(&primitives());
}

#[test]
fn test_final_types_are_interoperable() {
    check_interoperability(&FinalComposite::example());
}

#[test]
fn test_appendable_types_are_interoperable() {
    check_interoperability(&AppendableComposite::example());
}

#[test]
fn test_mutable_types_are_interoperable() {
    check_interoperability(&MutableComposite::example());
}

#[test]
fn test_optional_members_are_interoperable() {
    check_interoperability(&FinalOptionals::example());
    check_interoperability(&MutableOptionals::default());
}

#[test]
fn test_types_without_a_key_are_interoperable() {
    #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    #[dds(extensibility = "final")]
    struct Final {
        value: u32,
    }

    #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    #[dds(extensibility = "appendable")]
    struct Appendable {
        value: u32,
    }

    #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    #[dds(extensibility = "mutable")]
    struct Mutable {
        value: u32,
    }

    check_interoperability(&Final { value: 1 });
    check_interoperability(&Appendable { value: 1 });
    check_interoperability(&Mutable { value: 1 });
}

#[test]
fn test_keyed_types_are_interoperable() {
    check_interoperability(&FinalKeyed::example());
    check_interoperability(&MutableStringKeyed::example());
    check_interoperability(&NestedKey::default());
}

#[derive(XType, CdrBounds, Serialize, Deserialize, Clone, Debug, PartialEq, Hash)]
#[dds(extensibility = "mutable")]
struct PartialKey {
    #[dds(id = 9)]
    ignored: String,
    #[dds(id = 5, key)]
    second: u32,
    #[dds(id = 2, key, bound = 4)]
    first: String,
}

/// This differs from the default values in the type system.
impl Default for PartialKey {
    fn default() -> Self {
        Self {
            ignored: "default".into(),
            second: 1,
            first: String::new(),
        }
    }
}

impl PartialKey {
    fn new(ignored: &str) -> Self {
        Self {
            ignored: ignored.into(),
            second: 2,
            first: "key".into(),
        }
    }
}

#[derive(XType, CdrBounds, Serialize, Deserialize, Clone, Debug, Default, PartialEq, Hash)]
struct AllMembers {
    part: PartialKey,
    value: u8,
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "final")]
struct PartialKeys {
    #[dds(key)]
    direct: PartialKey,
    #[dds(key)]
    indirect: AllMembers,
    #[dds(key)]
    id: u8,
    value: String,
}

impl PartialKeys {
    fn new(ignored: &str) -> Self {
        Self {
            direct: PartialKey::new(ignored),
            indirect: AllMembers {
                part: PartialKey::new(ignored),
                value: 3,
            },
            id: 4,
            value: ignored.into(),
        }
    }
}

#[test]
fn test_partial_keys_match_cyclonedds() {
    check(&[PartialKeys::default(), PartialKeys::new("a")]);
}

#[test]
fn test_partial_keys_are_interoperable() {
    check_interoperability(&PartialKeys::new("a"));
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "appendable")]
struct Bounded {
    #[dds(key, bound = 3)]
    string: String,
    #[dds(bound = 2)]
    bytes: Vec<u8>,
    #[dds(bound = 2)]
    strings: Vec<String>,
    #[dds(bound = 2)]
    array: [String; 2],
    #[dds(bound = 2)]
    optional: Option<String>,
}

impl Bounded {
    fn example() -> Self {
        Self {
            string: "abc".into(),
            bytes: vec![1, 2],
            strings: vec!["long string".into(), String::new()],
            array: ["ab".into(), "c".into()],
            optional: Some("ab".into()),
        }
    }
}

#[test]
fn test_bounded_types_match_cyclonedds() {
    check(&[Bounded::default(), Bounded::example()]);
    check_interoperability(&Bounded::example());
}

/// Applications in C would only receive the part before a null character.
#[test]
fn test_null_characters_in_strings_are_errors() {
    #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    #[dds(extensibility = "appendable")]
    struct Sample {
        #[dds(key)]
        id: String,
        list: Vec<String>,
        optional: Option<String>,
    }

    let ty = Sample::type_description().unwrap().unwrap();
    let layout = KeyLayout::new(structure(&ty)).unwrap().unwrap();
    for text in ["\0", "a\0", "\0a", "before\0after"] {
        let text = String::from(text);
        let samples = [
            (
                "id",
                Sample {
                    id: text.clone(),
                    ..Default::default()
                },
            ),
            (
                "list",
                Sample {
                    list: vec![String::new(), text.clone()],
                    ..Default::default()
                },
            ),
            (
                "optional",
                Sample {
                    optional: Some(text),
                    ..Default::default()
                },
            ),
        ];
        for (name, sample) in &samples {
            for version in VERSIONS {
                assert_eq!(
                    encoder::to_vec(sample, &ty, version),
                    Err(CodecError::NullCharacter.in_member(name)),
                    "{version:?}"
                );
            }
        }
        let [(_, sample), ..] = &samples;
        assert!(encoder::key_hash_data(&sample.as_key(), &layout).is_err());
    }

    let domain = Domain::new(domain::unique_id()).unwrap();
    let participant = Participant::new(&domain).unwrap();
    let topic = Topic::<Sample>::new(&participant, &topic::unique_name()).unwrap();
    let writer = Writer::new(&topic).unwrap();
    let mut sample = Sample::default();
    assert!(writer.write(&sample).is_ok());
    sample.list.push("before\0after".into());
    assert!(writer.write(&sample).is_err());
}

#[test]
fn test_bounds_are_enforced() {
    let ty = Bounded::type_description().unwrap().unwrap();
    let mut unbounded = structure(&ty).clone();
    for member in &mut unbounded.members {
        member.ty = match &member.ty.0 {
            TypeKind::String(_) => Type::string(),
            TypeKind::Sequence(element, _) => Type::sequence((**element).clone()).unwrap(),
            _ => Type::array(Type::string(), 2).unwrap(),
        };
    }
    let unbounded = Type(TypeKind::Struct(unbounded));

    let example = Bounded::example();
    let invalid = [
        (
            "string",
            Bounded {
                string: "abcd".into(),
                ..example.clone()
            },
        ),
        (
            "bytes",
            Bounded {
                bytes: vec![0; 3],
                ..example.clone()
            },
        ),
        (
            "strings",
            Bounded {
                strings: vec![String::new(); 3],
                ..example.clone()
            },
        ),
        (
            "array",
            Bounded {
                array: ["abc".into(), String::new()],
                ..example.clone()
            },
        ),
        (
            "optional",
            Bounded {
                optional: Some("abc".into()),
                ..example
            },
        ),
    ];
    for version in VERSIONS {
        for (name, sample) in &invalid {
            assert_eq!(
                encoder::to_vec(sample, &ty, version),
                Err(CodecError::TooLong.in_member(name))
            );
            let data = encoder::to_vec(sample, &unbounded, version).unwrap();
            assert_eq!(&decode::<Bounded>(&data, &unbounded).unwrap(), sample);
            assert!(decode::<Bounded>(&data, &ty).is_err());
        }
    }
}

#[test]
fn test_invalid_bounds_are_rejected() {
    for bound in [0, u32::MAX] {
        assert_eq!(
            Type::string().with_bound(bound).map_err(Error::from),
            Err(Error::BadParameter)
        );
    }
    assert_eq!(
        Type::primitive(Primitive::Int32)
            .with_bound(1)
            .map_err(Error::from),
        Err(Error::Unsupported)
    );
}

#[test]
fn test_keys_with_ambiguous_unions_are_rejected() {
    fn is_supported(discriminator: Type, variants: Vec<Variant>) -> bool {
        let union = variants
            .into_iter()
            .fold(
                Type::union("Union", Extensibility::Final, discriminator),
                UnionBuilder::variant,
            )
            .build()
            .unwrap();
        let ty = Type::structure("Struct", Extensibility::Final)
            .member(Member::new("key", Type::array(union, 2).unwrap()).key())
            .build()
            .unwrap();
        match KeyLayout::new(structure(&ty)) {
            Ok(layout) => layout.is_some(),
            Err(error) => {
                assert_eq!(Error::from(error), Error::BadParameter);
                false
            }
        }
    }

    let int = || Type::primitive(Primitive::Int32);
    let boolean = || Type::primitive(Primitive::Boolean);
    let literals = || {
        Type::enumeration("Enum", Extensibility::Final)
            .literal("A", 1)
            .literal("B", 2)
            .literal("C", 3)
            .build()
            .unwrap()
    };
    let a = || Variant::new("a", int()).label(1);
    let b = || Variant::unit("b");

    assert!(is_supported(int(), vec![a(), b().label(2)]));
    assert!(!is_supported(int(), vec![a().label(3), b().label(2)]));
    assert!(!is_supported(int(), vec![a(), b().label(2).label(3)]));
    assert!(!is_supported(int(), vec![a(), b().default_case()]));

    // The default case is selected by exactly one value.
    assert!(is_supported(boolean(), vec![a(), b().default_case()]));
    assert!(is_supported(
        boolean(),
        vec![a(), b().label(0).default_case()]
    ));
    assert!(is_supported(
        literals(),
        vec![a(), b().label(2), Variant::unit("c").default_case()]
    ));
    assert!(!is_supported(literals(), vec![a(), b().default_case()]));
    assert!(!is_supported(
        literals(),
        vec![a(), b().label(2).default_case()]
    ));
}

/// Errors contain the names of the types and members that cause them.
#[test]
fn test_errors_describe_the_location() {
    #[derive(XType, Serialize, Deserialize, Clone, Debug, Default)]
    #[dds(type_name = "Inner")]
    struct Inner {
        #[dds(bound = 2)]
        text: String,
        #[dds(id = 0)]
        duplicate: u8,
    }

    #[derive(XType, Serialize, Deserialize)]
    #[dds(type_name = "Outer")]
    struct Outer {
        inner: Vec<Inner>,
    }

    #[derive(XType, Serialize, Deserialize)]
    #[dds(type_name = "Bound")]
    struct Bound {
        #[dds(bound = 1)]
        number: u32,
    }

    #[derive(XType, Serialize, Deserialize)]
    #[dds(type_name = "Recursive")]
    struct Recursive {
        children: Vec<Recursive>,
    }

    #[derive(XType, Serialize, Deserialize, Default)]
    struct Valid {
        #[dds(bound = 2)]
        text: String,
    }

    #[derive(XType, Serialize, Deserialize, Default)]
    struct Container {
        valid: Vec<Valid>,
    }

    assert_eq!(
        describe::<Outer>().unwrap_err().to_string(),
        "`Outer.inner`: `Inner.duplicate`: the member id 0 is used more than once"
    );
    assert_eq!(
        describe::<Bound>().unwrap_err().to_string(),
        "`Bound.number`: only strings and sequences can have a bound"
    );
    assert_eq!(
        describe::<Recursive>().unwrap_err().to_string(),
        "`Recursive.children`: recursive types are not supported"
    );

    let sample = Container {
        valid: vec![Valid { text: "abc".into() }],
    };
    let ty = describe::<Container>().unwrap();
    for version in VERSIONS {
        assert_eq!(
            encoder::to_vec(&sample, &ty, version)
                .unwrap_err()
                .to_string(),
            "member `valid.text`: the length exceeds the limit"
        );
    }
}

/// Errors contain the names of the members in which they occur.
#[test]
fn test_decoding_errors_describe_the_location() {
    macro_rules! types {
        ($module:ident, $extensibility:literal $(, $bound:meta)?) => {
            mod $module {
                use super::{Deserialize, Serialize, XType};

                #[derive(XType, Serialize, Deserialize, Debug)]
                pub(super) enum Union {
                    $(#[$bound])?
                    Text(String),
                }

                #[derive(XType, Serialize, Deserialize, Debug)]
                #[dds(extensibility = $extensibility)]
                pub(super) struct Outer {
                    pub(super) before: u8,
                    pub(super) unions: Vec<Union>,
                }
            }
        };
    }
    types!(final_writer, "final");
    types!(final_reader, "final", dds(bound = 2));
    types!(mutable_writer, "mutable");
    types!(mutable_reader, "mutable", dds(bound = 2));

    macro_rules! check_error {
        ($writer:ident, $reader:ident) => {
            let sample = $writer::Outer {
                before: 1,
                unions: vec![$writer::Union::Text("abc".into())],
            };
            for version in VERSIONS {
                assert_eq!(
                    convert::<_, $reader::Outer>(&sample, version)
                        .unwrap_err()
                        .to_string(),
                    "member `unions.Text`: the length exceeds the limit"
                );
            }
        };
    }
    #[derive(XType, Serialize, Deserialize, Debug)]
    #[dds(extensibility = "mutable")]
    struct Old {
        a: u8,
    }

    #[derive(XType, Serialize, Deserialize, Debug)]
    #[dds(extensibility = "mutable")]
    struct New {
        a: u8,
        #[dds(must_understand)]
        added: u8,
    }

    check_error!(final_writer, final_reader);
    check_error!(mutable_writer, mutable_reader);

    assert_eq!(
        convert::<_, New>(&Old { a: 1 }, Version::Xcdr2)
            .unwrap_err()
            .to_string(),
        "member `added`: malformed data: missing member"
    );
}

/// The padding of a parameter in XCDR1 must not be mistaken for a member that
/// the writer does not know.
#[test]
fn test_parameter_padding_is_not_a_member() {
    #[derive(XType, Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
    #[dds(bit_bound = 8)]
    enum WithoutZero {
        One = 1,
        #[dds(default)]
        Two = 2,
    }

    #[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq)]
    #[dds(discriminator = "u8")]
    enum Choice {
        Number(u32),
        #[dds(default)]
        Nothing,
    }

    #[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq)]
    struct Pair {
        a: u8,
        b: u32,
    }

    macro_rules! check {
        ($ty:ty, $default:expr, $value:expr) => {
            check!($ty, $default, $value, u8, 7);
            check!($ty, $default, $value, u16, 7);
            check!($ty, $default, $value, [u8; 3], [7; 3]);
            check!($ty, $default, $value, u32, 7);
        };
        ($ty:ty, $default:expr, $value:expr, $known_ty:ty, $known:expr) => {{
            #[derive(XType, Serialize, Deserialize, Debug)]
            #[dds(extensibility = "appendable")]
            struct Old {
                known: $known_ty,
            }

            #[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq)]
            #[dds(extensibility = "appendable")]
            struct New {
                known: $known_ty,
                added: $ty,
                last: u8,
            }

            #[derive(XType, Serialize, Deserialize, Debug)]
            #[dds(extensibility = "mutable")]
            struct OldOuter {
                inner: Option<Old>,
                tail: u8,
            }

            #[derive(XType, Serialize, Deserialize, Debug, PartialEq)]
            #[dds(extensibility = "mutable")]
            struct NewOuter {
                inner: Option<New>,
                tail: u8,
            }

            let old = OldOuter {
                inner: Some(Old { known: $known }),
                tail: 9,
            };
            let with_new = |added, last| NewOuter {
                inner: Some(New {
                    known: $known,
                    added,
                    last,
                }),
                tail: 9,
            };
            let old_ty = describe::<OldOuter>().unwrap();
            let new_ty = describe::<NewOuter>().unwrap();
            for version in VERSIONS {
                let data = encoder::to_vec(&old, &old_ty, version).unwrap();
                assert_eq!(
                    decode::<NewOuter>(&data, &new_ty),
                    Ok(with_new($default, 0)),
                    "{version:?}"
                );
                let sample = with_new($value, 3);
                let data = encoder::to_vec(&sample, &new_ty, version).unwrap();
                assert_eq!(decode::<NewOuter>(&data, &new_ty), Ok(sample));
            }
        }};
    }

    check!(u8, 0, 1);
    check!(u16, 0, 1);
    check!(u32, 0, 1);
    check!(u64, 0, 1);
    check!([u8; 4], [0; 4], [1; 4]);
    check!(String, String::new(), String::from("a"));
    check!(Vec<u8>, vec![], vec![1]);
    check!(Option<u8>, None, Some(1));
    check!(WithoutZero, WithoutZero::Two, WithoutZero::One);
    check!(Pair, Pair { a: 0, b: 0 }, Pair { a: 1, b: 2 });
    check!(Choice, Choice::Number(0), Choice::Nothing);
}

/// Only zeros are treated as padding, so that truncated data is detected.
#[test]
fn test_truncated_members_are_not_padding() {
    #[derive(XType, Deserialize, Debug, PartialEq)]
    #[dds(extensibility = "appendable")]
    struct Sample {
        first: u8,
        second: u32,
    }

    let ty = describe::<Sample>().unwrap();
    let decode = |data: &[u8]| decode::<Sample>(data, &ty);
    let expected = Sample {
        first: 7,
        second: 0,
    };
    // The size of the padding may be missing from the header.
    assert_eq!(decode(&[0, 1, 0, 0, 7, 0, 0, 0]), Ok(expected));
    assert!(decode(&[0, 1, 0, 0, 7, 0, 0, 1]).is_err());
    assert!(decode(&[0, 1, 0, 0, 7, 0, 0]).is_err());
    assert!(decode(&[0, 1, 0, 0, 7, 0, 0, 0, 1, 0]).is_err());
}

/// Cyclone DDS requests the size of received samples, which must not fail.
#[test]
fn test_received_null_characters_are_rejected() {
    #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    #[dds(type_name = "Sample", extensibility = "final")]
    struct Described {
        #[dds(key)]
        id: String,
        value: String,
    }

    /// The strings are not checked without a description.
    #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    #[dds(type_name = "Sample")]
    struct Plain {
        #[dds(key)]
        id: String,
        value: String,
    }

    let domain = Domain::new(domain::unique_id()).unwrap();
    let participants = [(); 2].map(|()| Participant::new(&domain).unwrap());
    let name = crate::tests::topic::unique_name();
    let reader_topic = crate::Topic::<Described>::new(&participants[0], &name).unwrap();
    let reader = crate::Reader::new(&reader_topic).unwrap();
    let writer_topic = crate::Topic::<Plain>::new(&participants[1], &name).unwrap();
    let writer = crate::Writer::new(&writer_topic).unwrap();

    let ty = describe::<Described>().unwrap();
    for (id, value, member) in [("a", "b\0c", "value"), ("a\0b", "c", "id")] {
        let sample = Plain {
            id: id.into(),
            value: value.into(),
        };
        let mut data = vec![0, 1, 0, 0];
        cdr_encoding::to_writer::<_, byteorder::LittleEndian, _>(&mut data, &sample).unwrap();
        assert_eq!(
            decode::<Described>(&data, &ty),
            Err(CodecError::NullCharacter.in_member(member))
        );
        writer.write(&sample).unwrap();
        assert!(reader.take().unwrap().is_empty());
    }

    // The reader is still able to receive other samples.
    writer
        .write(&Plain {
            id: "a".into(),
            value: "b".into(),
        })
        .unwrap();
    let expected = Described {
        id: "a".into(),
        value: "b".into(),
    };
    assert_eq!(reader.take().unwrap()[0].sample(), Some(&expected));
}

/// Everything that can be received has to be serializable, see
/// [`test_received_null_characters_are_rejected`].
#[test]
fn test_malformed_data_can_be_serialized_if_it_is_accepted() {
    #[derive(XType, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
    #[dds(extensibility = "appendable")]
    enum Literal {
        #[default]
        A,
        B = 5,
    }

    #[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq)]
    #[dds(discriminator = "u8")]
    enum Union {
        #[dds(case = 1, case = 2)]
        Text(String),
        #[dds(default)]
        Empty,
    }

    #[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq)]
    #[dds(extensibility = "mutable")]
    struct Sample {
        #[dds(bound = 3)]
        text: String,
        #[dds(bound = 2)]
        list: Vec<String>,
        optional: Option<Literal>,
        array: [Literal; 2],
        flag: bool,
        union: Union,
    }

    let sample = Sample {
        text: "abc".into(),
        list: vec!["de".into(), String::new()],
        optional: Some(Literal::B),
        array: [Literal::A, Literal::B],
        flag: true,
        union: Union::Text("f".into()),
    };
    let ty = describe::<Sample>().unwrap();
    for version in VERSIONS {
        let data = encoder::to_vec(&sample, &ty, version).unwrap();
        for index in 4..data.len() {
            for value in 0..=u8::MAX {
                let mut data = data.clone();
                data[index] = value;
                if let Ok(actual) = decode::<Sample>(&data, &ty) {
                    let result = encoder::to_vec(&actual, &ty, version);
                    assert!(
                        result.is_ok(),
                        "{version:?}, byte {index} is {value}: {actual:?}: {result:?}"
                    );
                }
            }
        }
    }
}

/// A length that does not match the contents means that the data is malformed.
#[test]
fn test_lengths_must_match_the_contents() {
    #[derive(XType, Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
    enum Literal {
        A,
        B,
    }

    #[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq)]
    struct Sequence {
        value: Vec<Literal>,
    }

    #[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq)]
    struct Array {
        value: [Literal; 1],
    }

    #[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq)]
    #[dds(extensibility = "mutable")]
    struct Mutable {
        value: FinalInner,
    }

    #[track_caller]
    fn check<T: XType + DeserializeOwned + std::fmt::Debug>(data: &[u8]) {
        let error = decode::<T>(data, &describe::<T>().unwrap()).unwrap_err();
        let expected = CodecError::Malformed("the value is shorter than its length");
        assert_eq!(error, expected.in_member("value"));
    }

    // The length includes additional bytes.
    check::<Sequence>(&[0, 7, 0, 0, 12, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
    check::<Array>(&[0, 7, 0, 0, 8, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
    // There are more elements than specified.
    check::<Sequence>(&[0, 7, 0, 0, 12, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0]);

    let ty = describe::<Mutable>().unwrap();
    let sample = Mutable {
        value: FinalInner { a: 1, b: 2 },
    };
    let mut data = encoder::to_vec_with_endianness(&sample, &ty, Version::Xcdr2, false).unwrap();
    assert_eq!(decode::<Mutable>(&data, &ty), Ok(sample));
    data.extend([0; 4]);
    // The length of the struct and the one of the member.
    data[4] += 4;
    data[12] += 4;
    check::<Mutable>(&data);
}

/// Malformed data must not result in a different value unless Cyclone DDS also
/// accepts it.
#[test]
fn test_malformed_data_is_detected_like_in_cyclonedds() {
    #[derive(XType, Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
    enum Literal {
        A,
        B = 5,
    }

    #[derive(XType, Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
    #[dds(extensibility = "appendable")]
    struct Appendable {
        a: u8,
        b: u32,
    }

    #[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq)]
    enum Union {
        Byte(u8),
        Struct(FinalInner),
    }

    #[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq)]
    #[dds(extensibility = "mutable")]
    struct Mutable {
        literals: Vec<Literal>,
        inner: FinalInner,
        optional: Option<FinalInner>,
        union: Union,
    }

    #[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq)]
    struct Nested {
        structs: Vec<FinalInner>,
        sequences: Vec<Vec<u8>>,
        array: [[Literal; 2]; 2],
        optional: Option<Vec<Literal>>,
        mutable: Mutable,
    }

    #[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq)]
    struct NestedAppendable {
        structs: Vec<Appendable>,
        array: [Appendable; 2],
        last: u8,
    }

    #[track_caller]
    fn check<T>(sample: &T)
    where
        T: XType + Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
    {
        let domain = Domain::new(domain::unique_id()).unwrap();
        let participant = Participant::new(&domain).unwrap();
        let ty = describe::<T>().unwrap();
        let oracle = Oracle::new(participant.inner, &ty);
        for version in representations(&ty) {
            let data = encoder::to_vec(sample, &ty, version).unwrap();
            for (index, value) in
                (4..data.len()).flat_map(|index| (0..=u8::MAX).map(move |value| (index, value)))
            {
                let mut data = data.clone();
                data[index] = value;
                if let Ok(actual) = decode::<T>(&data, &ty)
                    && actual != *sample
                {
                    let normalized = oracle.normalize(payload(&data, &ty), false, version, false);
                    assert!(
                        normalized.is_some(),
                        "{version:?}, byte {index} is {value}: {actual:?}"
                    );
                }
            }
        }
    }

    let inner = || FinalInner { a: 1, b: 2 };
    let appendable = Appendable { a: 1, b: 2 };
    check(&Nested {
        structs: vec![inner(), inner()],
        sequences: vec![vec![1, 2], vec![3]],
        array: [[Literal::A, Literal::B]; 2],
        optional: Some(vec![Literal::B]),
        mutable: Mutable {
            literals: vec![Literal::A, Literal::B],
            inner: inner(),
            optional: Some(inner()),
            union: Union::Struct(inner()),
        },
    });
    check(&NestedAppendable {
        structs: vec![appendable; 2],
        array: [appendable; 2],
        last: 3,
    });
}

/// Values must not be truncated to the range that DDS supports.
#[test]
fn test_values_out_of_range_are_errors() {
    const LABEL: u64 = 1 << 32;
    const MAX_LABEL: u64 = i32::MAX as u64;

    #[derive(XType, Serialize, Deserialize)]
    #[dds(type_name = "Large")]
    #[repr(u64)]
    enum Large {
        Zero = 0,
        Max = u64::MAX,
    }

    #[derive(XType, Serialize, Deserialize)]
    #[dds(type_name = "Limits")]
    #[repr(i64)]
    enum Limits {
        Min = i32::MIN as i64,
        Max = i32::MAX as i64,
    }

    #[derive(XType, Serialize, Deserialize)]
    #[dds(type_name = "Invalid")]
    enum Invalid {
        #[dds(case = LABEL)]
        Number(u8),
    }

    #[derive(XType, Serialize, Deserialize)]
    #[dds(type_name = "Valid")]
    enum Valid {
        #[dds(case = MAX_LABEL)]
        Number(u8),
    }

    assert_eq!(
        describe::<Large>().unwrap_err().to_string(),
        "`Large.Max`: the discriminant does not fit in 32 bits"
    );
    assert_eq!(
        describe::<Invalid>().unwrap_err().to_string(),
        "`Invalid.Number`: the case does not fit in 32 bits"
    );
    let TypeKind::Enum(limits) = describe::<Limits>().unwrap().0 else {
        panic!("expected an enum");
    };
    assert_eq!(
        limits
            .literals
            .iter()
            .map(|it| it.value)
            .collect::<Vec<_>>(),
        [i32::MIN, i32::MAX]
    );
    let TypeKind::Union(valid) = describe::<Valid>().unwrap().0 else {
        panic!("expected a union");
    };
    assert_eq!(valid.cases.first().unwrap().labels, [i32::MAX]);
}

/// The types of fields can originate from a different macro than the derive
/// attribute, which affects the visibility of local variables.
#[test]
fn test_types_can_be_generated_by_macros() {
    macro_rules! define {
        ($($fields:tt)*) => {
            #[derive(XType, Serialize, Deserialize)]
            struct Generated {
                $($fields)*
            }
        };
    }

    define! {
        id: u32,
        #[dds(bound = 4)]
        name: String,
    }

    let ty = describe::<Generated>().unwrap();
    assert_eq!(structure(&ty).members.len(), 2);
}
