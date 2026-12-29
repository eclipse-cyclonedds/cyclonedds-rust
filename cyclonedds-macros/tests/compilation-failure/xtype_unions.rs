use cyclonedds_macros::XType;
use serde::Serialize;

#[derive(XType)]
enum StructVariant {
    Variant { x: i32 },
}

#[derive(XType)]
#[dds(extensibility = "mutable")]
enum Mutable {
    Variant(i32),
}

#[derive(XType)]
#[dds(bit_bound = 8)]
enum BitBound {
    Variant(i32),
}

#[derive(XType)]
enum IdWithoutData {
    Variant(i32),
    #[dds(id = 1)]
    Unit,
}

#[derive(XType, Serialize)]
#[serde(untagged)]
enum Untagged {
    Variant(i32),
}

#[derive(XType, Serialize)]
enum SerializeWith {
    Variant(#[serde(serialize_with = "Serialize::serialize")] i32),
}

#[derive(XType, Serialize)]
enum SkippedData {
    Variant(#[serde(skip)] i32),
}

#[derive(XType)]
enum AttributeOfData {
    Variant(#[dds(octet)] u8),
}

fn main() {}
