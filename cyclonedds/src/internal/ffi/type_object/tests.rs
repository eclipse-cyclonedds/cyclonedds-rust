//! Compares the type objects with the ones that `idlc` generates.
//!
//! The other tests use Cyclone DDS to check the serialized data, but it is given
//! the type objects that are tested here. A mistake in these would remain
//! unnoticed until a remote application uses the same type defined in IDL.

#![allow(
    clippy::duplicated_attributes,
    reason = "a union member can have several `case` attributes"
)]

use std::ffi::CStr;

use serde::{Deserialize, Serialize};

use super::TypeObject;
use crate::tests::domain;
use crate::xtypes::describe;
use crate::{Domain, Participant, XType};

#[derive(XType, Serialize, Deserialize, Clone, Debug, Default)]
#[dds(type_name = "fixture::Point")]
struct Point {
    x: f64,
    y: f64,
}

#[derive(XType, Serialize, Deserialize, Clone, Debug, Default)]
#[dds(
    type_name = "fixture::Color",
    extensibility = "appendable",
    bit_bound = 16
)]
enum Color {
    #[default]
    #[dds(default)]
    Red,
    Green = 5,
    Blue = -3,
}

#[derive(XType, Serialize, Deserialize, Clone, Debug, Default)]
#[dds(type_name = "fixture::Mode")]
enum Mode {
    #[default]
    Off,
    On,
}

/// The default is the first literal although it does not have the lowest value.
#[derive(XType, Serialize, Deserialize, Clone, Debug, Default)]
#[dds(type_name = "fixture::Level")]
enum Level {
    #[default]
    High = 5,
    Low = 1,
}

#[derive(XType, Serialize, Deserialize, Clone, Debug)]
#[dds(type_name = "fixture::Shape", extensibility = "appendable")]
enum Shape {
    #[dds(case = 1, name = "circle")]
    Circle(f64),
    #[dds(case = 2, case = 3, name = "polygon")]
    Polygon(Vec<Point>),
    #[dds(default, name = "name")]
    Name(String),
}

#[derive(XType, Serialize, Deserialize, Clone, Debug)]
#[dds(type_name = "fixture::Selected", discriminator = "Mode")]
enum Selected {
    #[dds(case = 0, name = "off")]
    Off(u8),
    #[dds(case = 1, name = "on_point", id = 7)]
    On(Point),
}

#[derive(XType, Serialize, Deserialize, Clone, Debug, Default)]
#[dds(
    type_name = "fixture::Hashed",
    extensibility = "mutable",
    autoid = "hash"
)]
struct Hashed {
    first: i32,
    second: Option<String>,
}

/// Contains everything that affects the type object.
#[derive(XType, Serialize, Deserialize, Clone, Debug)]
#[dds(type_name = "fixture::Everything", extensibility = "mutable")]
struct Everything {
    #[dds(key, id = 3)]
    id: u32,
    #[dds(key, bound = 8)]
    name: String,
    flag: bool,
    #[dds(octet)]
    raw: u8,
    #[dds(char8)]
    letter: u8,
    i8: i8,
    u8: u8,
    i16: i16,
    u16: u16,
    i64: i64,
    u64: u64,
    f32: f32,
    matrix: [[f64; 3]; 2],
    #[dds(bound = 4)]
    bounded: Vec<i32>,
    strings: Vec<String>,
    #[dds(id = 100, must_understand)]
    color: Color,
    point: Option<Point>,
    shape: Shape,
    selected: Selected,
    hashed: Hashed,
    level: Level,
}

/// The type identifiers of `fixture::Everything` in the output of
/// `idlc fixture.idl` from Cyclone DDS 11.1.1.
///
/// They contain a hash of the type object, which in turn contains the
/// identifiers of the types that it depends on.
const MINIMAL: &str = "[MINIMAL 5a915cbeb0a91908cb14084bddc6]";
const COMPLETE: &str = "[COMPLETE ea56bc7f2007310127ac558c3877]";

fn type_id(object: &TypeObject, kind: cyclonedds_sys::ddsi_typeid_kind_t) -> String {
    let mut buffer = cyclonedds_sys::ddsi_typeid_str::default();
    unsafe {
        let type_id = object.type_id(kind);
        assert!(!type_id.is_null());
        let result = CStr::from_ptr(cyclonedds_sys::ddsi_make_typeid_str(
            &raw mut buffer,
            type_id,
        ))
        .to_str()
        .unwrap()
        .to_owned();
        cyclonedds_sys::ddsi_typeid_fini(type_id);
        cyclonedds_sys::dds_free(type_id.cast());
        result
    }
}

/// The type objects are the same as for the equivalent types in IDL.
#[test]
fn test_type_identifiers_match_idlc() {
    let domain = Domain::new(domain::unique_id()).unwrap();
    let participant = Participant::new(&domain).unwrap();
    let ty = describe::<Everything>().unwrap();
    let object = TypeObject::new(participant.inner, &ty).unwrap();
    assert_eq!(
        type_id(
            &object,
            cyclonedds_sys::ddsi_typeid_kind_DDSI_TYPEID_KIND_MINIMAL
        ),
        MINIMAL
    );
    assert_eq!(
        type_id(
            &object,
            cyclonedds_sys::ddsi_typeid_kind_DDSI_TYPEID_KIND_COMPLETE
        ),
        COMPLETE
    );
}
