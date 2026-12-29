use cyclonedds_macros::CdrBounds;

#[derive(CdrBounds)]
struct Generic<T> {
    value: T,
}

#[derive(CdrBounds, serde::Serialize)]
struct Flattened {
    #[serde(flatten)]
    value: std::collections::BTreeMap<String, u8>,
}

#[derive(CdrBounds, serde::Serialize)]
#[serde(untagged)]
enum Untagged {
    Value(u8),
}

#[derive(CdrBounds)]
union Union {
    value: u8,
}

fn main() {}
