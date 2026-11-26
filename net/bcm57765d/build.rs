use artery_pack::manifest;

fn main() {
    manifest::track_build_inputs(env!("CARGO_MANIFEST_DIR"));
}
