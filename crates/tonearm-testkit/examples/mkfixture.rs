//! Writes a tagged FLAC to the given path (manual cross-checks with external decoders).
fn main() {
    let p = std::path::PathBuf::from(std::env::args().nth(1).expect("path"));
    let dir = p.parent().unwrap();
    let name = p.file_name().unwrap().to_str().unwrap();
    tonearm_testkit::track(
        dir,
        name,
        12.0,
        &tonearm_testkit::Tags::basic("T", "A", "B"),
    );
}
