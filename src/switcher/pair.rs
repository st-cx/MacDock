//! Release packaging and the companion agree on the exact component bytes.
//! This detects accidental mixing of builds. It is not a publisher signature.
pub fn contains_component(app: &[u8], component: &[u8]) -> bool {
    app.starts_with(b"MZ")
        && component.starts_with(b"MZ")
        && component.len() < app.len()
        && app
            .windows(component.len())
            .skip(1)
            .any(|part| part[0] == b'M' && part[1] == b'Z' && part == component)
}

#[test]
fn matching_component_is_required() {
    let app = b"MZhost-MZverified-end";
    assert!(contains_component(app, b"MZverified"));
    for invalid in [
        b"".as_slice(),
        b"MZother",
        b"bad",
        app,
        b"MZverified-with-extra",
    ] {
        assert!(!contains_component(app, invalid));
    }
    assert!(!contains_component(b"hello-MZcomponent", b"MZcomponent"));
}
