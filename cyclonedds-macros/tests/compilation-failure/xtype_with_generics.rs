use cyclonedds_macros::XType;

#[derive(XType)]
struct Generic<T> {
    value: T,
}

#[derive(XType)]
struct Lifetime<'a> {
    value: &'a str,
}

fn main() {}
