//! Integration tests for the XCDR2 data representation and the type system.

#![allow(
    clippy::duplicated_attributes,
    reason = "a union member can have several `case` attributes"
)]
// NOTE: active lint levels are defined in the top-level workspace `Cargo.toml`.
// These `allow`s for tests exists for lints that significantly reduce test
// readability or ergonomics.
#![cfg_attr(test, allow(clippy::indexing_slicing))]

use cyclonedds as dds;
use dds::cdr_bounds::CdrBounds;
use dds::qos::policy::{
    DataRepresentation, DataRepresentationKind, Durability, History, Reliability,
    TypeConsistencyEnforcement,
};
use dds::{Topicable, XType};
use serde::{Deserialize, Serialize};

mod common;

/// Two versions of the same types.
mod old {
    use super::{Deserialize, Serialize, Topicable, XType};

    #[derive(XType, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    #[dds(type_name = "Position", extensibility = "mutable")]
    pub(super) struct Position {
        pub(super) x: f64,
        pub(super) y: f64,
    }

    #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    #[dds(type_name = "Vehicle", extensibility = "mutable")]
    pub(super) struct Vehicle {
        #[dds(key, id = 1)]
        pub(super) id: u32,
        #[dds(id = 2)]
        pub(super) position: Position,
        #[dds(id = 3)]
        pub(super) removed: String,
    }
}

mod new {
    use super::{Deserialize, Serialize, Topicable, XType};

    #[derive(XType, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    #[dds(type_name = "Position", extensibility = "mutable")]
    pub(super) struct Position {
        pub(super) x: f64,
        pub(super) y: f64,
        pub(super) z: f64,
    }

    #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    #[dds(type_name = "Vehicle", extensibility = "mutable")]
    pub(super) struct Vehicle {
        #[dds(id = 10)]
        pub(super) tags: Vec<String>,
        #[dds(id = 2)]
        pub(super) position: Position,
        #[dds(id = 11)]
        pub(super) name: Option<String>,
        #[dds(key, id = 1)]
        pub(super) id: u32,
    }
}

/// A type that has the same name but is not compatible.
mod incompatible {
    use super::{Deserialize, Serialize, Topicable};

    #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    #[dds(type_name = "Vehicle", extensibility = "mutable")]
    pub(super) struct Vehicle {
        #[dds(key, id = 1)]
        pub(super) id: String,
    }
}

fn qos() -> dds::QoS {
    dds::QoS::new()
        .with_reliability(Reliability::Reliable {
            max_blocking_time: dds::Duration::from_secs(1),
        })
        .with_durability(Durability::TransientLocal)
        .with_history(History::KeepAll)
}

fn representation(kinds: &[DataRepresentationKind]) -> dds::QoS {
    qos().with_data_representation(DataRepresentation {
        value: kinds.to_vec(),
    })
}

/// Creates a reader and a writer in the same domain and returns the samples
/// that are available after writing `sample`.
fn transfer<W, R>(
    sample: &W,
    writer_qos: &dds::QoS,
    reader_qos: &dds::QoS,
) -> dds::Result<Vec<dds::sample::SampleOrKey<R>>>
where
    W: Topicable + Serialize + serde::de::DeserializeOwned,
    R: Topicable + Serialize + serde::de::DeserializeOwned,
{
    let domain = dds::Domain::new(common::domain::unique_id())?;
    let name = common::topic::unique_name();
    let writer_participant = dds::Participant::new(&domain)?;
    let writer_topic = dds::Topic::<W>::new(&writer_participant, &name)?;
    let writer = dds::Writer::builder(&writer_topic)
        .with_qos(writer_qos)
        .build()?;
    let reader_participant = dds::Participant::new(&domain)?;
    let reader_topic = dds::Topic::<R>::new(&reader_participant, &name)?;
    let reader = dds::Reader::builder(&reader_topic)
        .with_qos(reader_qos)
        .build()?;
    writer.write(sample)?;
    reader.take()
}

fn old_vehicle() -> old::Vehicle {
    old::Vehicle {
        id: 7,
        position: old::Position { x: 1.0, y: 2.0 },
        removed: "removed".to_string(),
    }
}

#[test]
fn test_types_can_evolve() -> dds::Result<()> {
    for kind in [DataRepresentationKind::Xcdr1, DataRepresentationKind::Xcdr2] {
        let qos = representation(&[kind]);
        let samples = transfer::<_, new::Vehicle>(&old_vehicle(), &qos, &qos)?;
        assert_eq!(samples.len(), 1);
        assert_eq!(
            samples[0].sample(),
            Some(&new::Vehicle {
                id: 7,
                position: new::Position {
                    x: 1.0,
                    y: 2.0,
                    z: 0.0
                },
                ..Default::default()
            })
        );

        let vehicle = new::Vehicle {
            id: 8,
            position: new::Position {
                x: 1.0,
                y: 2.0,
                z: 3.0,
            },
            name: Some("name".to_string()),
            tags: vec!["tag".to_string()],
        };
        let samples = transfer::<_, old::Vehicle>(&vehicle, &qos, &qos)?;
        assert_eq!(samples.len(), 1);
        assert_eq!(
            samples[0].sample(),
            Some(&old::Vehicle {
                id: 8,
                position: old::Position { x: 1.0, y: 2.0 },
                removed: String::new(),
            })
        );
    }
    Ok(())
}

/// Two versions of a type that contains an enum.
macro_rules! machine {
    ($module:ident, $extensibility:literal, $($literal:ident),*) => {
        mod $module {
            use super::{Deserialize, Serialize, Topicable, XType};

            #[derive(XType, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
            #[dds(type_name = "State", extensibility = $extensibility)]
            pub(super) enum State {
                #[default]
                Idle,
                $($literal),*
            }

            #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
            #[dds(type_name = "Machine", extensibility = "final")]
            pub(super) struct Machine {
                pub(super) state: State,
            }
        }
    };
}

machine!(old_final, "final", Running);
machine!(new_final, "final", Running, Stopped);
machine!(old_appendable, "appendable", Running);
machine!(new_appendable, "appendable", Running, Stopped);

#[test]
fn test_literals_can_only_be_added_to_appendable_enums() -> dds::Result<()> {
    macro_rules! received {
        ($writer:ident::$literal:ident, $reader:ident) => {
            transfer::<_, $reader::Machine>(
                &$writer::Machine {
                    state: $writer::State::$literal,
                },
                &qos(),
                &qos(),
            )?
            .iter()
            .map(|sample| sample.sample().unwrap().state.clone())
            .collect::<Vec<_>>()
        };
    }

    assert_eq!(
        received!(old_appendable::Running, new_appendable),
        [new_appendable::State::Running]
    );
    assert_eq!(
        received!(new_appendable::Running, old_appendable),
        [old_appendable::State::Running]
    );
    // The reader has no representation for the new literal.
    assert_eq!(received!(new_appendable::Stopped, old_appendable), []);

    assert_eq!(
        received!(old_final::Running, old_final),
        [old_final::State::Running]
    );
    assert_eq!(received!(old_final::Running, new_final), []);
    assert_eq!(received!(new_final::Running, old_final), []);
    // The extensibility has to be the same.
    assert_eq!(received!(old_final::Running, old_appendable), []);
    Ok(())
}

/// The labels of unit variants are not part of the published type, so unions
/// that only differ in them match.
#[test]
fn test_unit_variants_with_different_labels() -> dds::Result<()> {
    macro_rules! define {
        ($name:ident, $($attribute:tt)*) => {
            mod $name {
                use super::{Deserialize, Serialize, Topicable, XType};

                #[derive(XType, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
                #[dds(type_name = "Union")]
                pub(super) enum Union {
                    #[dds(case = 1)]
                    Value(u32),
                    #[default]
                    #[dds($($attribute)*)]
                    Empty,
                }

                #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
                #[dds(type_name = "Sample", extensibility = "final")]
                pub(super) struct Sample {
                    pub(super) value: Union,
                }
            }
        };
    }
    define!(writer, case = 2);
    define!(other_label, case = 3);
    define!(fallback, case = 3, default);

    let reader_qos =
        qos().with_type_consistency_enforcement(TypeConsistencyEnforcement::DisallowTypeCoercion {
            force_type_validation: true,
        });
    let value = writer::Sample {
        value: writer::Union::Value(5),
    };
    let samples = transfer::<_, other_label::Sample>(&value, &qos(), &reader_qos)?;
    assert_eq!(
        samples[0].sample().map(|sample| &sample.value),
        Some(&other_label::Union::Value(5))
    );

    let empty = writer::Sample::default();
    assert!(transfer::<_, other_label::Sample>(&empty, &qos(), &reader_qos)?.is_empty());
    let samples = transfer::<_, fallback::Sample>(&empty, &qos(), &reader_qos)?;
    assert_eq!(
        samples[0].sample().map(|sample| &sample.value),
        Some(&fallback::Union::Empty)
    );
    Ok(())
}

/// Cyclone DDS does not support XCDR1 for types that contain an appendable type.
#[test]
fn test_nested_appendable_types_require_xcdr2() -> dds::Result<()> {
    #[derive(XType, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    #[dds(extensibility = "appendable")]
    struct Inner {
        x: u8,
    }

    #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    #[dds(extensibility = "final")]
    struct Outer {
        inner: Inner,
        last: u64,
    }

    let outer = Outer {
        inner: Inner { x: 1 },
        last: 2,
    };
    let samples = transfer::<_, Outer>(&outer, &qos(), &qos())?;
    assert_eq!(samples[0].sample(), Some(&outer));
    let xcdr1 = representation(&[DataRepresentationKind::Xcdr1]);
    assert!(transfer::<_, Outer>(&outer, &xcdr1, &xcdr1).is_err());
    Ok(())
}

#[test]
fn test_incompatible_types_do_not_match() -> dds::Result<()> {
    let samples = transfer::<_, incompatible::Vehicle>(&old_vehicle(), &qos(), &qos())?;
    assert!(samples.is_empty());
    Ok(())
}

#[test]
fn test_type_coercion_can_be_disallowed() -> dds::Result<()> {
    let reader_qos =
        qos().with_type_consistency_enforcement(TypeConsistencyEnforcement::DisallowTypeCoercion {
            force_type_validation: false,
        });
    let samples = transfer::<_, new::Vehicle>(&old_vehicle(), &qos(), &reader_qos)?;
    assert!(samples.is_empty());
    let samples = transfer::<_, old::Vehicle>(&old_vehicle(), &qos(), &reader_qos)?;
    assert_eq!(samples.len(), 1);
    Ok(())
}

#[test]
fn test_data_representations_have_to_match() -> dds::Result<()> {
    use DataRepresentationKind::{Xcdr1, Xcdr2};
    for (writer, reader, matches) in [
        (&[Xcdr1][..], &[Xcdr1][..], true),
        (&[Xcdr2], &[Xcdr2], true),
        (&[Xcdr1], &[Xcdr2], false),
        (&[Xcdr2], &[Xcdr1], false),
        (&[Xcdr1], &[Xcdr2, Xcdr1], true),
        (&[Xcdr2], &[Xcdr1, Xcdr2], true),
    ] {
        let samples = transfer::<_, old::Vehicle>(
            &old_vehicle(),
            &representation(writer),
            &representation(reader),
        )?;
        assert_eq!(samples.len(), usize::from(matches), "{writer:?} {reader:?}");
    }
    // Readers accept both by default.
    for kind in [Xcdr1, Xcdr2] {
        let samples =
            transfer::<_, old::Vehicle>(&old_vehicle(), &representation(&[kind]), &qos())?;
        assert_eq!(samples[0].sample(), Some(&old_vehicle()));
    }
    Ok(())
}

#[test]
fn test_types_without_description_are_limited_to_xcdr1() -> dds::Result<()> {
    use common::topic::Data;
    let data = Data {
        x: 1,
        y: 2,
        message: "message".to_string(),
    };
    let xcdr1 = representation(&[DataRepresentationKind::Xcdr1]);
    assert_eq!(transfer::<_, Data>(&data, &xcdr1, &xcdr1)?.len(), 1);
    assert_eq!(transfer::<_, Data>(&data, &qos(), &qos())?.len(), 1);

    let xcdr2 = representation(&[DataRepresentationKind::Xcdr2]);
    assert!(transfer::<_, Data>(&data, &xcdr2, &xcdr2).is_err());
    Ok(())
}

#[test]
fn test_instances_can_be_disposed() -> dds::Result<()> {
    for kind in [DataRepresentationKind::Xcdr1, DataRepresentationKind::Xcdr2] {
        let qos = representation(&[kind]);
        let domain = dds::Domain::new(common::domain::unique_id())?;
        let participant = dds::Participant::new(&domain)?;
        let topic = dds::Topic::<old::Vehicle>::new(&participant, &common::topic::unique_name())?;
        let writer = dds::Writer::builder(&topic).with_qos(&qos).build()?;
        let reader = dds::Reader::builder(&topic).with_qos(&qos).build()?;

        let vehicle = old_vehicle();
        let key = vehicle.as_key();
        writer.write(&vehicle)?;
        assert!(writer.lookup_instance(&key).is_some());
        assert_eq!(reader.take()?.len(), 1);
        writer.dispose(&key)?;
        let samples = reader.take()?;
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].key(), Some(&key));
    }
    Ok(())
}

#[test]
fn test_topics_can_be_created_repeatedly() -> dds::Result<()> {
    let domain = dds::Domain::new(common::domain::unique_id())?;
    let participant = dds::Participant::new(&domain)?;
    let name = common::topic::unique_name();
    for _ in 0..3 {
        let first = dds::Topic::<old::Vehicle>::new(&participant, &name)?;
        let second = dds::Topic::<old::Vehicle>::new(&participant, &name)?;
        let writer = dds::Writer::new(&first)?;
        let _reader = dds::Reader::new(&second)?;
        writer.write(&old_vehicle())?;
    }
    Ok(())
}

/// An enum with a single variant is serialized although its size in Rust is
/// zero.
#[derive(XType, CdrBounds, Serialize, Deserialize, Clone, Debug, Default, PartialEq, Hash)]
enum SingleKind {
    #[default]
    Only,
}

#[test]
fn test_keys_of_described_types_can_be_zero_sized() -> dds::Result<()> {
    #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    #[dds(extensibility = "final")]
    struct Described {
        #[dds(key)]
        kind: SingleKind,
        value: u32,
    }

    const { assert!(size_of::<dds::Key<Described>>() == 0) };
    const { assert!(Described::IS_KEYED) };

    let domain = dds::Domain::new(common::domain::unique_id())?;
    let participant = dds::Participant::new(&domain)?;
    let topic = dds::Topic::<Described>::new(&participant, "zero_sized_key")?;
    let reader = dds::Reader::new(&topic)?;
    let writer = dds::Writer::new(&topic)?;
    let sample = Described {
        kind: SingleKind::Only,
        value: 1,
    };

    writer.write(&sample)?;
    let samples = reader.take()?;
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].sample(), Some(&sample));

    writer.dispose(&sample.as_key())?;
    let samples = reader.take()?;
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].key(), Some(&sample.as_key()));
    Ok(())
}

/// Readers and writers only match if both or none of them are keyed. Previous
/// versions determined this from the size of the key.
#[test]
fn test_zero_sized_keys_of_undescribed_types_match_previous_versions() {
    #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    #[dds(type_name = "ZeroSizedKey")]
    struct Current {
        #[dds(key)]
        kind: SingleKind,
        value: u32,
    }

    /// Corresponds to the implementation that version 11.1.1 derives.
    #[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
    struct Previous {
        kind: SingleKind,
        value: u32,
    }

    impl Topicable for Previous {
        type Key = dds::Key<Current>;

        const IS_KEYED: bool = false;

        fn from_key(key: &Self::Key) -> Self {
            Self {
                kind: key.kind.clone(),
                ..Default::default()
            }
        }

        fn as_key(&self) -> Self::Key {
            Self::Key {
                kind: self.kind.clone(),
            }
        }

        fn dds_type_name() -> impl AsRef<str> {
            "ZeroSizedKey"
        }
    }

    let current = Current {
        kind: SingleKind::Only,
        value: 1,
    };
    let previous = Previous {
        kind: SingleKind::Only,
        value: 1,
    };
    check_transfer(&current, &current);
    check_transfer(&current, &previous);
    check_transfer(&previous, &current);
}

/// A number that is only validated while it is serialized.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
struct Percentage(u32);

impl Serialize for Percentage {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        if self.0 > 100 {
            return Err(serde::ser::Error::custom("not a percentage"));
        }
        serializer.serialize_u32(self.0)
    }
}

impl XType for Percentage {
    fn describe(
        describer: &mut dds::xtypes::Describer,
    ) -> Result<dds::xtypes::Type, dds::xtypes::DescribeError> {
        describer.describe::<u32>()
    }
}

/// Cyclone DDS requests the serialized size of received samples as well.
#[test]
fn test_received_samples_that_can_not_be_serialized_are_discarded() -> dds::Result<()> {
    macro_rules! check {
        ($(#[$attribute:meta])*) => {{
            #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
            #[dds(type_name = "Progress")]
            $(#[$attribute])*
            struct Sent {
                #[dds(key)]
                id: u32,
                progress: u32,
            }

            #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
            #[dds(type_name = "Progress")]
            $(#[$attribute])*
            struct Received {
                #[dds(key)]
                id: u32,
                progress: Percentage,
            }

            let domain = dds::Domain::new(common::domain::unique_id())?;
            let name = common::topic::unique_name();
            let writer_participant = dds::Participant::new(&domain)?;
            let writer_topic = dds::Topic::<Sent>::new(&writer_participant, &name)?;
            let writer = dds::Writer::builder(&writer_topic).with_qos(&qos()).build()?;
            let reader_participant = dds::Participant::new(&domain)?;
            let reader_topic = dds::Topic::<Received>::new(&reader_participant, &name)?;
            let reader = dds::Reader::builder(&reader_topic).with_qos(&qos()).build()?;

            for progress in [50, 101, 100] {
                // The result for the invalid sample is not relevant here.
                let result = writer.write(&Sent { id: 1, progress });
                assert!(result.is_ok() || progress > 100, "{result:?}");
            }
            let samples = reader.take()?;
            let received: Vec<_> = samples
                .iter()
                .filter_map(|sample| Some(sample.sample()?.progress.0))
                .collect();
            assert_eq!(received, [50, 100]);
        }};
    }

    check!();
    check!(#[dds(extensibility = "final")]);
    Ok(())
}

#[test]
fn test_invalid_descriptions_are_errors() -> dds::Result<()> {
    /// The description does not contain a key.
    #[derive(Serialize, Deserialize, Clone, Debug, Default)]
    struct Mismatch {
        x: u32,
    }

    impl Topicable for Mismatch {
        type Key = u32;

        fn from_key(key: &u32) -> Self {
            Self { x: *key }
        }

        fn as_key(&self) -> u32 {
            self.x
        }

        fn type_description() -> Result<Option<dds::xtypes::Type>, dds::xtypes::DescribeError> {
            use dds::xtypes::{Extensibility, Member, Primitive, Type};
            Type::structure("Mismatch", Extensibility::Final)
                .member(Member::new("x", Type::primitive(Primitive::UInt32)))
                .build()
                .map(Some)
        }
    }

    let domain = dds::Domain::new(common::domain::unique_id())?;
    let participant = dds::Participant::new(&domain)?;
    assert_eq!(
        dds::Topic::<Mismatch>::new(&participant, "mismatch").unwrap_err(),
        dds::Error::BadParameter
    );
    Ok(())
}

/// The key has to be a struct or a tuple even if it has only one member.
#[test]
fn test_keys_that_do_not_match_the_description_are_errors() -> dds::Result<()> {
    macro_rules! sensor {
        ($name:ident, $key:ty, $from_key:expr, $as_key:expr) => {
            #[derive(Serialize, Deserialize, Clone, Debug, Default)]
            struct $name {
                id: u32,
            }

            impl Topicable for $name {
                type Key = $key;

                fn from_key(key: &Self::Key) -> Self {
                    Self { id: $from_key(key) }
                }

                fn as_key(&self) -> Self::Key {
                    $as_key(self.id)
                }

                fn type_description()
                -> Result<Option<dds::xtypes::Type>, dds::xtypes::DescribeError> {
                    use dds::xtypes::{Extensibility, Member, Primitive, Type};
                    Type::structure("Sensor", Extensibility::Final)
                        .member(Member::new("id", Type::primitive(Primitive::UInt32)).key())
                        .build()
                        .map(Some)
                }
            }
        };
    }
    sensor!(Scalar, u32, |key: &u32| *key, |id| id);
    sensor!(WrongType, (u64,), |_: &(u64,)| 0, |id: u32| (id.into(),));
    sensor!(Tuple, (u32,), |key: &(u32,)| key.0, |id| (id,));

    let domain = dds::Domain::new(common::domain::unique_id())?;
    let participant = dds::Participant::new(&domain)?;
    assert_eq!(
        dds::Topic::<Scalar>::new(&participant, "scalar").unwrap_err(),
        dds::Error::BadParameter
    );
    assert_eq!(
        dds::Topic::<WrongType>::new(&participant, "wrong_type").unwrap_err(),
        dds::Error::BadParameter
    );
    let topic = dds::Topic::<Tuple>::new(&participant, "tuple")?;
    dds::Writer::new(&topic)?.write(&Tuple { id: 1 })
}

/// The type of the elements is not known before there is one.
#[test]
fn test_mismatched_elements_in_keys_are_errors_when_writing() -> dds::Result<()> {
    #[derive(Serialize, Deserialize, Clone, Debug, Default)]
    struct Sample {
        ids: Vec<u32>,
    }

    impl Topicable for Sample {
        type Key = (Vec<u32>,);

        fn from_key(key: &Self::Key) -> Self {
            Self { ids: key.0.clone() }
        }

        fn as_key(&self) -> Self::Key {
            (self.ids.clone(),)
        }

        fn type_description() -> Result<Option<dds::xtypes::Type>, dds::xtypes::DescribeError> {
            use dds::xtypes::{Extensibility, Member, Primitive, Type};
            let ids = Type::sequence(Type::primitive(Primitive::UInt16))?;
            Type::structure("Sample", Extensibility::Final)
                .member(Member::new("ids", ids).key())
                .build()
                .map(Some)
        }
    }

    let domain = dds::Domain::new(common::domain::unique_id())?;
    let participant = dds::Participant::new(&domain)?;
    let topic = dds::Topic::<Sample>::new(&participant, "mismatched_elements")?;
    let writer = dds::Writer::new(&topic)?;
    writer.write(&Sample::default())?;
    assert_eq!(
        writer.write(&Sample { ids: vec![1] }),
        Err(dds::Error::BadParameter)
    );
    Ok(())
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(type_name = "Bounded", extensibility = "final")]
struct Bounded {
    #[dds(key, bound = 2)]
    id: String,
    #[dds(bound = 2)]
    values: Vec<u8>,
}

#[test]
fn test_values_that_exceed_a_bound_are_rejected() {
    let domain = dds::Domain::new(common::domain::unique_id()).unwrap();
    let participant = dds::Participant::new(&domain).unwrap();
    let topic = dds::Topic::<Bounded>::new(&participant, "bounded").unwrap();
    let writer = dds::Writer::new(&topic).unwrap();

    let valid = Bounded {
        id: "ab".into(),
        values: vec![1, 2],
    };
    let long_key = Bounded {
        id: "abc".into(),
        ..valid.clone()
    };
    let long_value = Bounded {
        values: vec![1, 2, 3],
        ..valid.clone()
    };

    assert_eq!(writer.write(&long_key), Err(dds::Error::BadParameter));
    assert_eq!(writer.write(&long_value), Err(dds::Error::BadParameter));
    assert!(writer.register_instance(&long_key.as_key()).is_err());
    assert_eq!(writer.lookup_instance(&long_key.as_key()), None);

    // The writer can still be used.
    let reader = dds::Reader::new(&topic).unwrap();
    writer.write(&valid).unwrap();
    let samples = reader.take().unwrap();
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].sample(), Some(&valid));
}

/// Only `id` belongs to the key.
#[derive(XType, CdrBounds, Serialize, Deserialize, Clone, Debug, Default, PartialEq, Hash)]
struct PartialKey {
    #[dds(key)]
    id: u32,
    comment: String,
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "final")]
struct Described {
    #[dds(key)]
    key: PartialKey,
    value: u32,
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct Undescribed {
    #[dds(key)]
    key: PartialKey,
    value: std::collections::BTreeMap<u32, u32>,
}

/// Checks that keys which only differ in data that does not belong to the key
/// refer to the same instance.
fn check_equivalent_keys<T>(sample: &T, key: &T::Key)
where
    T: Topicable,
{
    let domain = dds::Domain::new(common::domain::unique_id()).unwrap();
    let participant = dds::Participant::new(&domain).unwrap();
    let topic = dds::Topic::<T>::new(&participant, "equivalent_keys").unwrap();
    let writer = dds::Writer::new(&topic).unwrap();
    let reader = dds::Reader::new(&topic).unwrap();

    let handle = writer.register_instance(&sample.as_key()).unwrap();
    assert_eq!(writer.register_instance(key).unwrap(), handle, "{key:?}");
    assert_eq!(writer.lookup_instance(key), Some(handle), "{key:?}");

    writer.write(sample).unwrap();
    writer.dispose(key).unwrap();
    let samples = reader.take().unwrap();
    assert_eq!(samples.len(), 1, "{key:?}");
    assert!(
        samples[0]
            .info()
            .state
            .contains(dds::state::instance::Disposed),
        "{key:?}"
    );
}

#[test]
fn test_equivalent_keys_refer_to_the_same_instance() {
    let partial_key = |comment: &str| PartialKey {
        id: 1,
        comment: comment.into(),
    };

    let sample = Described {
        key: partial_key("a"),
        value: 1,
    };
    let mut key = sample.as_key();
    key.key = partial_key("b");
    check_equivalent_keys(&sample, &key);
}

#[test]
fn test_keys_of_undescribed_types_consist_of_all_fields() {
    let sample = |comment: &str| Undescribed {
        key: PartialKey {
            id: 1,
            comment: comment.into(),
        },
        value: [(1, 2)].into(),
    };
    check_equivalent_keys(&sample("a"), &sample("a").as_key());

    let domain = dds::Domain::new(common::domain::unique_id()).unwrap();
    let participant = dds::Participant::new(&domain).unwrap();
    let topic = dds::Topic::<Undescribed>::new(&participant, "undescribed").unwrap();
    let writer = dds::Writer::new(&topic).unwrap();
    writer.register_instance(&sample("a").as_key()).unwrap();
    assert_eq!(writer.lookup_instance(&sample("b").as_key()), None);
}

/// Does not implement [`Default`].
#[derive(Clone, Debug, PartialEq, Hash)]
struct Cache(u32);

const fn cache() -> Cache {
    Cache(7)
}

#[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq, Hash)]
struct CachedId {
    id: u32,
    #[serde(skip, default = "cache")]
    cache: Cache,
}

/// All keys have to implement [`Default`].
impl Default for CachedId {
    fn default() -> Self {
        Self {
            id: 0,
            cache: cache(),
        }
    }
}

/// The value of the skipped field is taken from the default of the struct.
#[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq, Hash)]
#[serde(default)]
struct CachedName {
    name: String,
    #[serde(skip)]
    cache: Cache,
}

impl Default for CachedName {
    fn default() -> Self {
        Self {
            name: String::new(),
            cache: Cache(8),
        }
    }
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, PartialEq)]
#[dds(extensibility = "final")]
struct Skipped {
    #[dds(key)]
    id: CachedId,
    #[dds(key)]
    name: CachedName,
    #[serde(skip, default = "cache")]
    cache: Cache,
}

impl Default for Skipped {
    fn default() -> Self {
        Self {
            id: CachedId::default(),
            name: CachedName::default(),
            cache: cache(),
        }
    }
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, PartialEq)]
#[dds(extensibility = "final")]
struct SkippedWithoutKey {
    value: u32,
    #[serde(skip, default = "cache")]
    cache: Cache,
}

impl Default for SkippedWithoutKey {
    fn default() -> Self {
        Self {
            value: 0,
            cache: cache(),
        }
    }
}

#[test]
fn test_skipped_fields_do_not_require_a_default() {
    assert!(SkippedWithoutKey::type_description().unwrap().is_some());

    let sample = Skipped::default();
    let mut key = sample.as_key();
    key.id.cache = Cache(1);
    key.name.cache = Cache(2);
    check_equivalent_keys(&sample, &key);
}

/// Provides a different value for each call.
fn local_id() -> u32 {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

#[derive(XType, CdrBounds, Serialize, Deserialize, Clone, Debug, PartialEq, Hash)]
struct LocalId {
    id: u32,
    #[serde(skip, default = "local_id")]
    local_id: u32,
}

impl Default for LocalId {
    fn default() -> Self {
        Self {
            id: 0,
            local_id: local_id(),
        }
    }
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "final")]
struct DescribedLocalId {
    #[dds(key)]
    id: LocalId,
    value: u32,
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct UndescribedLocalId {
    #[dds(key)]
    id: LocalId,
    value: std::collections::BTreeMap<u32, u32>,
}

#[test]
fn test_instances_do_not_depend_on_default_values() {
    let sample = DescribedLocalId::default();
    check_equivalent_keys(&sample, &sample.as_key());
    check_equivalent_keys(&sample, &DescribedLocalId::default().as_key());

    let sample = UndescribedLocalId::default();
    check_equivalent_keys(&sample, &sample.as_key());
}

#[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq, Hash)]
enum Ambiguous {
    #[dds(case = 1, case = 2)]
    Number(u32),
}

impl Default for Ambiguous {
    fn default() -> Self {
        Self::Number(0)
    }
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "final")]
struct AmbiguousKey {
    #[dds(key)]
    key: Ambiguous,
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "final")]
struct AmbiguousValue {
    #[dds(key)]
    id: u32,
    value: Ambiguous,
}

#[test]
fn test_ambiguous_unions_are_only_rejected_in_keys() {
    let domain = dds::Domain::new(common::domain::unique_id()).unwrap();
    let participant = dds::Participant::new(&domain).unwrap();
    assert_eq!(
        dds::Topic::<AmbiguousKey>::new(&participant, "key").err(),
        Some(dds::Error::BadParameter)
    );
    assert!(dds::Topic::<AmbiguousValue>::new(&participant, "value").is_ok());
}

/// A key with a definition of equality that differs from its serialized form.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct CaseInsensitive(String);

impl PartialEq for CaseInsensitive {
    fn eq(&self, other: &Self) -> bool {
        self.0.eq_ignore_ascii_case(&other.0)
    }
}

impl std::hash::Hash for CaseInsensitive {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.to_ascii_lowercase().hash(state);
    }
}

impl dds::cdr_bounds::CdrBounds for CaseInsensitive {
    fn max_serialized_cdr_size() -> dds::cdr_bounds::CdrSize {
        String::max_serialized_cdr_size()
    }

    fn alignment() -> usize {
        String::alignment()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct CustomKey {
    name: CaseInsensitive,
    value: u32,
}

impl Topicable for CustomKey {
    type Key = CaseInsensitive;

    fn from_key(key: &Self::Key) -> Self {
        Self {
            name: key.clone(),
            ..Default::default()
        }
    }

    fn as_key(&self) -> Self::Key {
        self.name.clone()
    }
}

#[test]
fn test_types_without_description_use_the_equality_of_the_key() {
    let sample = CustomKey {
        name: CaseInsensitive("sensor".into()),
        value: 1,
    };
    check_equivalent_keys(&sample, &CaseInsensitive("SENSOR".into()));
}

thread_local! {
    static IS_DESCRIBED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "final")]
struct Id {
    #[dds(key)]
    id: u32,
}

/// A type that is only described if this is enabled for the current thread.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct SometimesDescribed {
    id: u32,
}

impl Topicable for SometimesDescribed {
    type Key = dds::Key<Id>;

    fn from_key(key: &Self::Key) -> Self {
        Self { id: key.id }
    }

    fn as_key(&self) -> Self::Key {
        Self::Key { id: self.id }
    }

    fn type_description() -> Result<Option<dds::xtypes::Type>, dds::xtypes::DescribeError> {
        use dds::xtypes::{Extensibility, Member, Primitive, Type};

        IS_DESCRIBED
            .get()
            .then(|| {
                Type::structure("SometimesDescribed", Extensibility::Final)
                    .member(Member::new("id", Type::primitive(Primitive::UInt32)).key())
                    .build()
            })
            .transpose()
    }
}

#[test]
fn test_keys_with_and_without_description_are_different() {
    let domain = dds::Domain::new(common::domain::unique_id()).unwrap();
    let participant = dds::Participant::new(&domain).unwrap();
    let topic = |name, is_described| {
        IS_DESCRIBED.set(is_described);
        dds::Topic::<SometimesDescribed>::new(&participant, name).unwrap()
    };
    let described_topic = topic("described", true);
    let undescribed_topic = topic("undescribed", false);
    let described = dds::Writer::new(&described_topic).unwrap();
    let undescribed = dds::Writer::new(&undescribed_topic).unwrap();

    // Use many keys because equal keys are only found if their hashes happen to
    // be similar.
    for id in 0..1000 {
        let key = SometimesDescribed { id }.as_key();
        let handle = described.register_instance(&key).unwrap();
        assert_eq!(described.lookup_instance(&key), Some(handle));
        assert_eq!(undescribed.lookup_instance(&key), None, "{id}");
    }
    for id in 1000..2000 {
        let key = SometimesDescribed { id }.as_key();
        let handle = undescribed.register_instance(&key).unwrap();
        assert_eq!(undescribed.lookup_instance(&key), Some(handle));
        assert_eq!(described.lookup_instance(&key), None, "{id}");
    }
}

/// Has the same serialized form as the `serde_bytes` crate.
mod serde_bytes {
    use serde::{Deserializer, Serializer};

    pub(super) fn serialize<T, S>(value: &T, serializer: S) -> Result<S::Ok, S::Error>
    where
        T: AsRef<[u8]>,
        S: Serializer,
    {
        serializer.serialize_bytes(value.as_ref())
    }

    pub(super) fn deserialize<'de, T, D>(deserializer: D) -> Result<T, D::Error>
    where
        T: TryFrom<Vec<u8>>,
        D: Deserializer<'de>,
    {
        struct Visitor;

        impl serde::de::Visitor<'_> for Visitor {
            type Value = Vec<u8>;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("bytes")
            }

            fn visit_bytes<E>(self, value: &[u8]) -> Result<Vec<u8>, E> {
                Ok(value.to_vec())
            }
        }

        let bytes = deserializer.deserialize_byte_buf(Visitor)?;
        T::try_from(bytes).map_err(|_error| serde::de::Error::custom("invalid length"))
    }
}

/// Defines a topic type with and without a description.
macro_rules! compatible_types {
    ($($(#[$attribute:meta])* $field:ident: $ty:ty = $value:expr,)*) => {
        #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
        #[dds(type_name = "Compatible")]
        struct CompatiblePlain {
            $($(#[$attribute])* $field: $ty,)*
        }

        #[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
        #[dds(type_name = "Compatible", extensibility = "final")]
        struct CompatibleDescribed {
            $($(#[$attribute])* $field: $ty,)*
        }

        #[test]
        fn test_descriptions_do_not_affect_the_encoding_of_most_types() {
            let plain = CompatiblePlain { $($field: $value,)* };
            let described = CompatibleDescribed { $($field: $value,)* };
            check_transfer(&plain, &described);
            check_transfer(&described, &plain);
            check_transfer(&CompatiblePlain::default(), &CompatibleDescribed::default());
            check_transfer(&CompatibleDescribed::default(), &CompatiblePlain::default());
        }
    };
}

#[track_caller]
fn check_transfer<W, R>(sample: &W, expected: &R)
where
    W: Topicable,
    R: Topicable + PartialEq,
{
    let xcdr1 = representation(&[DataRepresentationKind::Xcdr1]);
    for qos in [&xcdr1, &qos()] {
        let domain = dds::Domain::new(common::domain::unique_id()).unwrap();
        let name = common::topic::unique_name();
        let writer_participant = dds::Participant::new(&domain).unwrap();
        let writer_topic = dds::Topic::<W>::new(&writer_participant, &name).unwrap();
        let writer = dds::Writer::builder(&writer_topic)
            .with_qos(qos)
            .build()
            .unwrap();
        let reader_participant = dds::Participant::new(&domain).unwrap();
        let reader_topic = dds::Topic::<R>::new(&reader_participant, &name).unwrap();
        let reader = dds::Reader::builder(&reader_topic)
            .with_qos(qos)
            .build()
            .unwrap();

        writer.write(sample).unwrap();
        let samples = reader.take().unwrap();
        assert_eq!(samples.len(), 1, "{sample:?}");
        assert_eq!(samples[0].sample(), Some(expected), "{sample:?}");

        writer.dispose(&sample.as_key()).unwrap();
        let samples = reader.take().unwrap();
        assert_eq!(samples.len(), 1, "{sample:?}");
        assert!(
            samples[0]
                .info()
                .state
                .contains(dds::state::instance::Disposed),
            "{sample:?}"
        );
    }
}

compatible_types! {
    boolean: bool = true,
    int64: i64 = -1,
    int8: i8 = -2,
    #[dds(key)]
    int16: i16 = -3,
    int32: i32 = -4,
    uint8: u8 = 5,
    #[dds(key)]
    uint64: u64 = 6,
    uint16: u16 = 7,
    float64: f64 = 8.5,
    uint32: u32 = 9,
    float32: f32 = 10.5,
    #[dds(key)]
    string: String = "string".into(),
    bytes: Vec<u8> = vec![1, 2, 3],
    longs: Vec<u64> = vec![1, 2],
    empty: Vec<u64> = vec![],
    #[dds(key)]
    strings: Vec<String> = vec!["a".into(), String::new(), "abc".into()],
    nested: Vec<Vec<u16>> = vec![vec![1], vec![], vec![2, 3]],
    array: [u8; 3] = [1, 2, 3],
    #[dds(key)]
    string_array: [String; 2] = ["a".into(), "bcd".into()],
    matrix: [[u64; 2]; 2] = [[1, 2], [3, 4]],
    boxed: Box<f64> = Box::new(1.5),
    #[serde(with = "serde_bytes")]
    byte_buffer: Vec<u8> = vec![1, 2, 3],
    #[serde(skip)]
    skipped: u32 = 0,
    last: u8 = 11,
}

/// A topic type with fields that are encoded differently if it is described.
#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct Plain {
    #[dds(key)]
    id: u32,
    value: Option<u32>,
    #[serde(with = "serde_bytes")]
    bytes: [u8; 3],
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "final")]
struct OptedIn {
    #[dds(key)]
    id: u32,
    value: Option<u32>,
    #[serde(with = "serde_bytes")]
    bytes: [u8; 3],
}

#[test]
fn test_descriptions_have_to_be_requested() {
    assert!(CompatiblePlain::type_description().unwrap().is_none());
    assert!(Plain::type_description().unwrap().is_none());
    assert!(OptedIn::type_description().unwrap().is_some());

    let sample = Plain {
        id: 1,
        value: Some(2),
        bytes: [1, 2, 3],
    };
    check_transfer(&sample, &sample);
    let sample = OptedIn {
        id: 1,
        value: Some(2),
        bytes: [1, 2, 3],
    };
    check_transfer(&sample, &sample);
}

#[derive(XType, Serialize, Deserialize, Clone, Debug, PartialEq)]
enum BytesUnion {
    Bytes(#[serde(with = "serde_bytes")] Vec<u8>),
    Number(u32),
}

impl Default for BytesUnion {
    fn default() -> Self {
        Self::Number(0)
    }
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(extensibility = "final")]
struct BytesInUnion {
    #[dds(key)]
    id: u32,
    value: BytesUnion,
}

#[test]
fn test_unions_support_serde_bytes() {
    let sample = BytesInUnion {
        id: 1,
        value: BytesUnion::Bytes(vec![1, 2, 3]),
    };
    check_transfer(&sample, &sample);
}

/// Is serialized as a number instead of a struct.
#[derive(Topicable, Clone, Debug, Default, PartialEq)]
struct CustomSerde {
    #[dds(key)]
    low: u16,
    high: u16,
}

impl Serialize for CustomSerde {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        ((u32::from(self.high) << 16) | u32::from(self.low)).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CustomSerde {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let [a, b, c, d] = u32::deserialize(deserializer)?.to_le_bytes();
        Ok(Self {
            low: u16::from_le_bytes([a, b]),
            high: u16::from_le_bytes([c, d]),
        })
    }
}

#[test]
fn test_plain_types_can_implement_serde_manually() {
    let sample = CustomSerde { low: 1, high: 2 };
    check_transfer(&sample, &sample);
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(type_name = "Renamed")]
struct Name {
    #[dds(key)]
    id: u32,
    name: String,
}

#[derive(Topicable, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[dds(type_name = "Renamed")]
struct Label {
    #[dds(key)]
    number: u32,
    label: String,
}

#[test]
fn test_plain_types_match_by_name() {
    let name = Name {
        id: 1,
        name: "name".into(),
    };
    let label = Label {
        number: 1,
        label: "name".into(),
    };
    check_transfer(&name, &label);
    check_transfer(&label, &name);
}
