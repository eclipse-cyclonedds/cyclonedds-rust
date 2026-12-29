use cyclonedds_macros::Topicable;

#[derive(Topicable)]
struct Generic<T> {
    value: T,
}

#[derive(Topicable)]
struct PartialDefaults<T, const N: usize = 1> {
    value: [T; N],
}

#[derive(Topicable)]
struct Lifetime<'a> {
    value: &'a str,
}

#[derive(Topicable)]
#[dds(extensibility = "final")]
struct Described<T = i32> {
    value: T,
}

fn main() {}
