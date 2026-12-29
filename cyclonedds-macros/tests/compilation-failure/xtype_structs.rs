use cyclonedds_macros::XType;
use serde::Serialize;

#[derive(XType)]
struct Tuple(i32, i32);

#[derive(XType)]
#[dds(extensibility = "final")]
struct Newtype(i32);

#[derive(XType)]
struct KeyedNewtype(#[dds(key)] i32);

#[derive(XType)]
#[dds(bit_bound = 8)]
struct BitBound {
    x: i32,
}

#[derive(XType)]
#[dds(extensibility = "unknown")]
struct UnknownExtensibility {
    x: i32,
}

#[derive(XType, Serialize)]
struct Flattened {
    #[serde(flatten)]
    x: i32,
}

#[derive(XType, Serialize)]
struct With {
    #[serde(with = "Serialize")]
    x: i32,
}

#[derive(XType, Serialize)]
struct SkippedKey {
    #[serde(skip)]
    #[dds(key)]
    x: i32,
    y: i32,
}

fn main() {}
