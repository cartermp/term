#[test]
fn reviewed_protocol_traces_reach_expected_checkpoints() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/traces");
    let mut count = 0;
    for entry in std::fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
            continue;
        }
        let screens =
            term::trace::replay(std::io::BufReader::new(std::fs::File::open(&path).unwrap()))
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        assert!(!screens.is_empty());
        count += 1;
    }
    assert!(
        count >= 3,
        "must execute the three independently checked margin regressions"
    );
}
