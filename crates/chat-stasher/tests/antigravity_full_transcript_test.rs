//! Antigravity archives `transcript_full.jsonl` where it exists, under the same
//! session id as `transcript.jsonl`, and falls back only when it is absent.
//! Synthetic files only.

use chat_stasher::config::Config;
use chat_stasher::scanner::{self, HarnessRegistry, ScanReport};
use std::fs;
use std::path::Path;

fn scan(root: &Path) -> ScanReport {
    let mut registry: serde_json::Value =
        serde_json::from_str(include_str!("../data/harness-registry-v1.json")).unwrap();
    let harnesses = registry["harnesses"].as_array_mut().unwrap();
    harnesses.retain(|harness| harness["id"] == "google-antigravity");
    let roots = harnesses[0]["source_roots"].as_array_mut().unwrap();
    roots.truncate(1);
    for (_, cell) in roots[0]["paths"].as_object_mut().unwrap() {
        cell["template"] = root.to_string_lossy().into_owned().into();
        // Only macOS is measured; an unascertained cell is never scanned, and
        // this test is about the rule for the two files on every platform.
        cell["confidence"] = "measured-locally".into();
    }
    let registry: HarnessRegistry = serde_json::from_value(registry).unwrap();
    scanner::scan_with_registry_and_machine(&Config::default(), &registry, "fixture-machine")
        .unwrap()
}

fn names(report: &ScanReport) -> Vec<String> {
    let mut names: Vec<String> = report
        .records
        .iter()
        .map(|record| {
            record
                .absolute_path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

#[test]
fn the_full_transcript_replaces_the_truncated_one_and_keeps_the_id() {
    let root = tempfile::tempdir().unwrap();
    let logs = root.path().join("conversation/.system_generated/logs");
    fs::create_dir_all(&logs).unwrap();
    fs::write(logs.join("transcript.jsonl"), b"{}\n").unwrap();

    let before = scan(root.path());
    assert_eq!(names(&before), ["transcript.jsonl"]);

    fs::write(logs.join("transcript_full.jsonl"), b"{}\n").unwrap();
    let after = scan(root.path());
    assert_eq!(names(&after), ["transcript_full.jsonl"]);
    assert_eq!(after.records[0].id, before.records[0].id);
}

#[test]
fn something_else_in_the_full_transcripts_place_is_not_a_fallback() {
    let root = tempfile::tempdir().unwrap();
    let logs = root.path().join("conversation/.system_generated/logs");
    fs::create_dir_all(logs.join("transcript_full.jsonl")).unwrap();
    fs::write(logs.join("transcript.jsonl"), b"{}\n").unwrap();
    assert!(names(&scan(root.path())).is_empty());
}
