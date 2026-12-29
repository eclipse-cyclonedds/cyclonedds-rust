use cyclonedds_macros::XType;

#[derive(XType)]
#[dds(extensibility = "mutable")]
enum Extensible {
    A,
}

#[derive(XType)]
enum Case {
    #[dds(case = 1)]
    A,
}

fn main() {}
