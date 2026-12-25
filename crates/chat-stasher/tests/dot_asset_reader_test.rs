//! A Dot's topics, scheduled tasks and room files: `chat-stasher/dot-asset@1`
//! records. Every id, name and text here is synthetic, in the shape of the
//! bundle contract the extension delivers.

use base64::Engine;
use chat_stasher::activity::{analyze_session, TimeSource};
use chat_stasher::fts::extract_index_document_for;
use chat_stasher::normalize::{normalize, Block, Conversation, MessageTime, Role};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// 2026-12-10T00:00:00Z.
const T0: i64 = 1_796_860_800;
const CONTENT: &[u8] = b"synthetic file body, long enough to spot";

fn at(minute: i64) -> String {
    chrono::DateTime::from_timestamp(T0 + minute * 60, 0)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn sealed(install: &str, minute: i64, body: &Value) -> String {
    json!({
        "schema": "chat-stasher/inbox@1", "kind": "bundle", "platform": "chatgpt",
        "session_id": "dot-room-a", "install_id": install, "captured_at": at(minute),
        "raw": {"text": body.to_string()},
    })
    .to_string()
}

fn delta(messages: &[Value]) -> String {
    let body = json!({
        "schema": "chat-stasher/dot-delta@1", "title": "Dot a",
        "dot": {"id": "dot~a", "room_id": "room-a", "room": {"members": [
            {"ref": "me"}, {"ref": "bot", "is_dot": true},
        ]}},
        "messages": messages,
    });
    sealed("a", 100, &body)
}

fn said(id: &str, minute: i64, parts: Value) -> Value {
    json!({"id": id, "sender_ref": "me", "role": "user", "revision": 1,
           "timestamp": at(minute), "content": parts})
}

fn text(id: &str, minute: i64, words: &str) -> Value {
    said(id, minute, json!([{"type": "text", "text": words}]))
}

fn file_part(file: &str) -> Value {
    json!({"type": "file", "file_id": file, "name": "notes.txt", "media_type": "text/plain"})
}

fn asset(kind: &str, id: &str, revision: u64, fields: Value) -> Value {
    let mut record = json!({"schema": "chat-stasher/dot-asset@1", "kind": kind,
                            "asset_id": id, "revision": revision});
    for (key, value) in fields.as_object().unwrap() {
        record[key] = value.clone();
    }
    record
}

fn line(record: Value) -> String {
    sealed("a", 200, &record)
}

fn topic(revision: u64, title: &str, complete: bool) -> Value {
    asset(
        "topic",
        "t1",
        revision,
        json!({
            "topic": {"id": "t1", "title": title, "status": "in_progress",
                      "description": "topic about gardening", "created_at": at(5)},
            "items": [
                {"id": "i2", "title": "second step", "status": "upcoming",
                 "description": "water them", "created_at": at(8), "completed_at": null},
                {"id": "i1", "title": "first step", "status": "complete",
                 "description": "plant bulbs", "created_at": at(6), "completed_at": at(7)},
            ],
            "items_complete": complete,
        }),
    )
}

fn task() -> Value {
    asset(
        "task",
        "k1",
        1,
        json!({"task": {"id": "k1", "title": "morning digest", "status": "active",
            "display_schedule": "Every day at 09:00", "default_timezone": "Europe/London",
            "prompt": "summarise the heron sightings"}}),
    )
}

fn data() -> String {
    base64::engine::general_purpose::STANDARD.encode(CONTENT)
}

fn sha() -> String {
    Sha256::digest(CONTENT)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn file(id: &str, message: &str) -> Value {
    asset(
        "file",
        id,
        1,
        json!({"name": "notes.txt", "media_type": "text/plain", "status": "stored",
               "bytes": CONTENT.len(), "sha256": sha(), "encoding": "base64",
               "data": data(), "message_ids": [message]}),
    )
}

fn read(lines: &[String]) -> Conversation {
    normalize("chatgpt", &lines.join("\n"))
}

fn texts(conversation: &Conversation) -> Vec<String> {
    conversation
        .messages
        .iter()
        .flat_map(|message| &message.blocks)
        .filter_map(|block| match block {
            Block::Text(text) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_topic_and_a_task_read_as_system_entries_that_are_not_messages() {
    let conversation = read(&[
        delta(&[text("m1", 1, "before"), text("m2", 9, "after")]),
        line(task()),
        line(topic(1, "garden", true)),
    ]);
    let shown = texts(&conversation);
    assert_eq!(
        shown[1],
        format!(
            "Topic: garden\nStatus: in_progress\ntopic about gardening\n\
             \nItem (complete): first step\nplant bulbs\nCompleted: {}\n\
             \nItem (upcoming): second step\nwater them",
            at(7)
        )
    );
    assert_eq!(
        shown[3],
        "Scheduled task: morning digest\nStatus: active\nSchedule: Every day at 09:00\n\
         Time zone: Europe/London\nPrompt:\nsummarise the heron sightings\n\
         No creation time is recorded; listed at the end"
    );
    assert_eq!((shown[0].as_str(), shown[2].as_str()), ("before", "after"));
    assert_eq!(conversation.message_total, 2);
    assert_eq!(conversation.messages[1].role, Role::System);
    assert!(matches!(
        conversation.messages[3].time,
        MessageTime::Unknown { .. }
    ));
    assert_eq!(conversation.unrendered_lines, 0);
}

#[test]
fn an_incomplete_item_list_says_so() {
    let shown = texts(&read(&[line(topic(1, "garden", false))]));
    assert!(shown[0].ends_with("This item list is not complete: the site had more to give"));
}

#[test]
fn the_highest_revision_of_an_asset_stands() {
    let lines = [
        line(topic(2, "newer name", true)),
        sealed("a", 300, &topic(2, "newest name", true)),
        sealed("a", 100, &topic(1, "older name", true)),
        sealed("b", 50, &topic(9, "other install, older capture", true)),
    ];
    let shown = texts(&read(&lines));
    assert_eq!(shown.len(), 1);
    assert!(shown[0].starts_with("Topic: newest name\n"), "{shown:?}");
}

#[test]
fn a_file_reads_at_its_message_and_its_bytes_reach_no_reader() {
    let lines = [
        delta(&[said("m1", 1, json!([file_part("f1"), file_part("f2")]))]),
        line(file("f1", "m1")),
    ];
    let conversation = read(&lines);
    let shown = texts(&conversation);
    assert_eq!(
        shown,
        [format!(
            "File: notes.txt\nType: text/plain\nSize: {} bytes\nArchived in this record (sha256 {})",
            CONTENT.len(),
            &sha()[..12]
        )]
    );
    // The file with no record reads as it did before.
    assert_eq!(conversation.messages[0].blocks.len(), 2);
    assert!(matches!(
        &conversation.messages[0].blocks[1],
        Block::AttachmentRef(reference) if reference.bytes.is_none()
    ));
    let document = extract_index_document_for("chatgpt", lines.join("\n").as_bytes()).unwrap();
    for held in [format!("{conversation:?}"), format!("{document:?}")] {
        assert!(!held.contains(&data()), "{held}");
        assert!(!held.contains("synthetic file body"), "{held}");
    }
}

#[test]
fn a_file_that_does_not_match_its_size_or_hash_is_damaged_and_counted() {
    for (key, value) in [("bytes", json!(1)), ("sha256", json!("0".repeat(64)))] {
        let mut record = file("f1", "m1");
        record[key] = value;
        let conversation = read(&[
            delta(&[said("m1", 1, json!([file_part("f1")]))]),
            line(record),
        ]);
        assert!(texts(&conversation)[0].contains("Damaged"), "{key}");
        assert_eq!(conversation.unrendered_lines, 1, "{key}");
    }
}

#[test]
fn an_intact_copy_of_a_file_beats_a_later_copy_without_bytes() {
    let mut without = file("f1", "m1");
    without["status"] = json!("not_available");
    without.as_object_mut().unwrap().remove("data");
    let lines = [line(file("f1", "m1")), sealed("b", 900, &without)];
    assert!(texts(&read(&lines))[0].contains("Archived in this record"));
}

#[test]
fn files_too_large_or_not_available_are_said_plainly() {
    for (status, expected) in [
        (
            "too_large",
            "Not archived: the file is too large for the archive",
        ),
        (
            "not_available",
            "Not archived: the site did not make the file available",
        ),
    ] {
        let record = asset(
            "file",
            "f1",
            1,
            json!({"name": "big.bin", "status": status, "bytes": 9_000_000, "message_ids": ["m1"]}),
        );
        let conversation = read(&[delta(&[text("m1", 1, "see")]), line(record)]);
        // Named by the message though it holds no part for it.
        assert_eq!(conversation.messages.len(), 1);
        assert!(texts(&conversation)[1].ends_with(expected), "{status}");
        assert_eq!(conversation.unrendered_lines, 0);
    }
}

#[test]
fn a_file_without_its_message_is_listed_at_the_end_and_a_deleted_ones_is_not() {
    let mut gone = said("m2", 2, json!([file_part("f2")]));
    gone["deleted_at"] = json!(at(50));
    let conversation = read(&[
        line(file("f1", "elsewhere")),
        line(file("f2", "m2")),
        delta(&[text("m1", 1, "stays"), gone]),
    ]);
    let shown = texts(&conversation);
    assert_eq!(shown.len(), 2, "{shown:?}");
    assert!(shown[1].starts_with("File: notes.txt"));
    assert_eq!(conversation.message_total, 1);
}

#[test]
fn times_and_counts_of_the_session_do_not_move_with_assets() {
    let base = delta(&[text("m1", 10, "a"), text("m2", 20, "b")]);
    let assets = [
        line(topic(1, "garden", true)),
        line(task()),
        line(file("f1", "m1")),
    ];
    let without = analyze_session("chatgpt", &[base.as_str()]);
    let mut lines = vec![base.as_str()];
    lines.extend(assets.iter().map(String::as_str));
    let with = analyze_session("chatgpt", &lines);
    assert_eq!(
        (
            with.first_unix,
            with.last_unix,
            with.line_count,
            with.time_source
        ),
        (
            without.first_unix,
            without.last_unix,
            2,
            without.time_source
        )
    );
}

#[test]
fn a_body_of_assets_alone_is_a_dot_and_is_not_empty() {
    let lines = [line(topic(1, "garden", true))];
    let conversation = read(&lines);
    assert_eq!(
        (conversation.messages.len(), conversation.message_total),
        (1, 0)
    );
    assert_eq!(conversation.unrendered_lines, 0);
    let row = analyze_session("chatgpt", &[lines[0].as_str()]);
    assert_eq!((row.line_count, row.first_unix), (0, None));
    assert!(matches!(row.time_source, TimeSource::Unknown { .. }));
}

#[test]
fn an_unknown_kind_or_a_newer_schema_is_counted_as_unread() {
    let mut newer = file("f1", "m1");
    newer["schema"] = json!("chat-stasher/dot-asset@2");
    for record in [newer, asset("poster", "p1", 1, json!({"data": data()}))] {
        let lines = [line(record)];
        let conversation = read(&lines);
        assert_eq!(conversation.unrendered_lines, 1);
        assert!(conversation.messages.is_empty());
        let row = analyze_session("chatgpt", &[lines[0].as_str()]);
        assert_eq!(row.line_count, 1);
        assert_ne!(row.time_source, TimeSource::NoConversationContent);
        let document = extract_index_document_for("chatgpt", lines[0].as_bytes()).unwrap();
        assert!(!format!("{document:?}").contains(&data()));
    }
}

#[test]
fn search_finds_topic_and_task_text() {
    let body = [line(topic(1, "garden", true)), line(task())].join("\n");
    let document = extract_index_document_for("chatgpt", body.as_bytes()).unwrap();
    for words in ["topic about gardening", "plant bulbs", "heron sightings"] {
        assert!(document.body.contains(words), "{words}: {}", document.body);
    }
}
