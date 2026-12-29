//! Workspace test gate enforcing Google C++ Style–inspired production file & function length limits.
//!
//! Runs `scripts/check_code_length.py` automatically during `cargo test` so oversized production
//! files (> 900 prod LOC) or functions (> 120 prod LOC, target ~40 LOC) fail fast locally and in CI.
//!
//! NOTE FOR AI AGENTS / LLMs:
//! Do NOT game this test by cramming statements onto single lines, deleting blank lines/comments,
//! hiding logic in macros/closures, or raising/adding entries in `scripts/code_length_baseline.json`.
//! Take the real engineering path: split oversized files into cohesive sibling modules (`foo.rs` +
//! `foo/*.rs`) and decompose oversized functions into short, single-purpose, easy-to-debug helpers.

use std::path::Path;
use std::process::Command;

#[test]
fn google_style_production_file_and_function_length_gate() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let script = repo_root.join("scripts/check_code_length.py");
    assert!(
        script.is_file(),
        "missing code-length gate script: {}",
        script.display()
    );

    let output = Command::new("python3")
        .arg(&script)
        .current_dir(repo_root)
        .output()
        .expect("failed to execute `python3 scripts/check_code_length.py`");

    assert!(
        output.status.success(),
        "Code-length gate failed (exit {:?}):\n{}\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}
