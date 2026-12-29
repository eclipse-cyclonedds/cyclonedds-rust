use cyclonedds_macros::Topicable;

#[derive(Topicable)]
#[dds(autoid = "hash")]
struct AutoId {
    x: i32,
}

#[derive(Topicable)]
struct Fields {
    #[dds(name = "renamed")]
    x: i32,
    y: i32,
    #[dds(bound = 8)]
    z: String,
}

fn main() {}
