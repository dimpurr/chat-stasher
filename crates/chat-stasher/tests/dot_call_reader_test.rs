//! A Dot's voice calls: `chat-stasher/dot-call@1` records read into the call
//! card's place. Every id, name and text here is synthetic, in the shape of the
//! bundle contract the extension delivers.

use chat_stasher::activity::{analyze_session, line_unix, TimeSource};
use chat_stasher::fts::extract_index_document_for;
use chat_stasher::normalize::{normalize, Block, Conversation};
use serde_json::{json, Value};

/// 2026-12-10T00:00:00Z.
const T0: i64 = 1_796_860_800;
const PLACEHOLDER: &str = "[call: its audio and transcript are not archived]";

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
        "create_time": T0, "update_time": T0 + 6000,
        "dot": {"id": "dot~a", "room_id": "room-a", "room": {"members": [
            {"ref": "me"}, {"ref": "bot", "is_dot": true},
        ]}},
        "messages": messages,
    });
    sealed("a", 100, &body)
}

fn said(id: &str, minute: i64, text: &str) -> Value {
    json!({"id": id, "sender_ref": "me", "role": "user", "revision": 1,
           "timestamp": at(minute), "content": [{"type": "text", "text": text}]})
}

fn card_with(text: &str, minute: i64, call: &str) -> Value {
    json!({"id": format!("card-{call}"), "sender_ref": "me", "role": "user", "revision": 1,
           "timestamp": at(minute), "content": [{"type": "text", "text": text,
           "call": {"call_id": call, "duration_ms": 120_000, "outcome": "ended"}}]})
}

fn card(minute: i64, call: &str) -> Value {
    card_with("[voice call] 2m 0s", minute, call)
}

fn entry(index: u64, who: &str, text: &str) -> Value {
    json!({"id": format!("voice-{index}"), "index": index, "role": "user",
           "sender_ref": who, "text": text, "attachments": [], "deleted_at": null})
}

fn record(call: &str, status: &str, revision: u64, entries: &[Value]) -> Value {
    json!({
        "schema": "chat-stasher/dot-call@1", "call_id": call,
        "card_message_id": format!("card-{call}"), "started_at": at(3),
        "ended_at": at(5), "duration_ms": 120_000, "outcome": "ended",
        "transcript_status": status, "revision": revision, "entries": entries,
    })
}

fn call(call_id: &str, status: &str, revision: u64, entries: &[Value]) -> String {
    sealed("a", 200, &record(call_id, status, revision, entries))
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

fn read(lines: &[String]) -> Conversation {
    normalize("chatgpt", &lines.join("\n"))
}

/// The one call block of a body with one card.
fn block(lines: &[String]) -> String {
    let found: Vec<String> = texts(&read(lines))
        .into_iter()
        .filter(|text| text.starts_with("Voice call"))
        .collect();
    assert_eq!(found.len(), 1, "one call block: {found:?}");
    found[0].clone()
}

fn walked() -> Vec<String> {
    vec![
        delta(&[
            said("m1", 1, "before"),
            card(5, "c1"),
            said("m9", 9, "after"),
        ]),
        call(
            "c1",
            "ready",
            1,
            &[
                entry(1, "bot", "hedgehog reply"),
                entry(0, "me", "hello dot"),
            ],
        ),
    ]
}

#[test]
fn a_call_reads_at_its_cards_place_with_speakers_in_entry_order() {
    let conversation = read(&walked());
    let texts = texts(&conversation);
    assert_eq!(texts.len(), 3);
    assert_eq!((texts[0].as_str(), texts[2].as_str()), ("before", "after"));
    assert_eq!(
        texts[1],
        "Voice call\n\
         Start: 2026-12-10T00:03:00Z (computed from the end and the duration)\n\
         Duration: 2m 0s\n\
         Outcome: ended\n\
         Audio: not archived\n\
         Transcript (ready): 2 entries, in the source's order; no time is recorded per entry\n\
         User: hello dot\n\
         Assistant: hedgehog reply"
    );
    assert_eq!(conversation.unrendered_lines, 0);
}

#[test]
fn messages_calls_and_entries_are_separate_numbers() {
    let entries: Vec<Value> = (0..402).map(|i| entry(i, "me", "word")).collect();
    let lines = [delta(&[card(5, "c1")]), call("c1", "ready", 1, &entries)];
    let conversation = read(&lines);
    assert_eq!(conversation.message_total, 1);
    assert_eq!(
        (conversation.calls, conversation.transcript_entries),
        (1, 402)
    );

    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let row = analyze_session("chatgpt", &lines);
    assert_eq!(row.line_count, 1);
    assert_eq!(
        (row.first_unix, row.last_unix),
        (Some(T0 + 300), Some(T0 + 300))
    );
    assert_eq!(row.time_source, TimeSource::Messages { exact: true });
}

#[test]
fn every_state_of_a_transcript_is_named() {
    let cards = delta(&[card(5, "c1")]);
    let none = block(std::slice::from_ref(&cards));
    assert!(
        none.contains("Transcript: no record of it in this archive"),
        "{none}"
    );
    for (status, expected) in [
        ("unavailable", "Transcript: unavailable on the site"),
        (
            "collecting",
            "Transcript: not complete yet (collecting); no text is archived",
        ),
        (
            "partial",
            "Transcript: not complete yet (partial); no text is archived",
        ),
        ("ready", "Transcript (ready): the site returned no entries"),
    ] {
        let shown = block(&[cards.clone(), call("c1", status, 1, &[])]);
        assert!(shown.contains(expected), "{status}: {shown}");
    }
    let some = block(&[cards, call("c1", "partial", 1, &[entry(0, "me", "half")])]);
    assert!(
        some.contains("Transcript (partial, not final): 1 entry"),
        "{some}"
    );
    assert!(some.ends_with("User: half"));
}

#[test]
fn ready_beats_any_other_status_whatever_its_time() {
    let ready = sealed(
        "a",
        10,
        &record("c1", "ready", 1, &[entry(0, "me", "kept")]),
    );
    let later = sealed("b", 900, &record("c1", "unavailable", 7, &[]));
    let same = sealed(
        "a",
        950,
        &record("c1", "partial", 9, &[entry(0, "me", "less")]),
    );
    for lines in [
        [
            delta(&[card(5, "c1")]),
            ready.clone(),
            later.clone(),
            same.clone(),
        ],
        [delta(&[card(5, "c1")]), later, same, ready],
    ] {
        assert!(block(&lines).ends_with("User: kept"));
    }
}

#[test]
fn versions_follow_the_message_rule_highest_revision_per_install_then_capture() {
    let ready = |install: &str, minute, revision, text| {
        sealed(
            install,
            minute,
            &record("c1", "ready", revision, &[entry(0, "me", text)]),
        )
    };
    let lines = [
        delta(&[card(5, "c1")]),
        ready("a", 60, 1, "a r1"),
        ready("a", 30, 2, "a r2"),
        ready("b", 20, 5, "b r5"),
    ];
    assert!(block(&lines).ends_with("User: a r2"));
}

#[test]
fn entries_that_are_deleted_or_hold_only_an_attachment_are_stated() {
    let mut gone = entry(0, "me", "regret");
    gone["deleted_at"] = json!(at(50));
    let mut file = entry(1, "stranger", "");
    file["role"] = json!("unknown");
    file["attachments"] = json!([{"kind": "file"}]);
    let lines = [
        delta(&[card(5, "c1")]),
        call("c1", "ready", 1, &[gone, file]),
    ];
    let shown = block(&lines);
    assert!(!shown.contains("regret"));
    assert!(
        shown.contains("1 entry deleted on the site is not shown"),
        "{shown}"
    );
    assert!(
        shown.ends_with("Speaker unknown: [attachment not archived: file]"),
        "{shown}"
    );
}

#[test]
fn search_finds_transcript_text_in_the_call() {
    let body = walked().join("\n");
    let doc = extract_index_document_for("chatgpt", body.as_bytes()).unwrap();
    assert!(doc.body.contains("Voice call\n"), "{}", doc.body);
    assert_eq!(doc.body.matches("hedgehog reply").count(), 1);
}

#[test]
fn the_old_placeholder_goes_when_there_is_a_transcript_and_stays_without_any_record() {
    let old = delta(&[card_with(PLACEHOLDER, 5, "c1")]);
    assert_eq!(texts(&read(std::slice::from_ref(&old))), [PLACEHOLDER]);
    assert_eq!(read(std::slice::from_ref(&old)).calls, 1);
    let shown = block(&[old, call("c1", "ready", 1, &[entry(0, "me", "found")])]);
    assert!(!shown.contains("not archived]"));
    // Another call of the same archive with no record says so.
    let two = [
        delta(&[
            card_with(PLACEHOLDER, 5, "c1"),
            card_with(PLACEHOLDER, 8, "c2"),
        ]),
        call("c1", "ready", 1, &[entry(0, "me", "found")]),
    ];
    let texts = texts(&read(&two));
    assert!(
        texts[1].contains("Transcript: no record of it in this archive"),
        "{texts:?}"
    );
}

#[test]
fn a_damaged_or_newer_record_is_counted_and_its_call_says_so() {
    let mut newer = record("c1", "ready", 1, &[entry(0, "me", "future")]);
    newer["schema"] = json!("chat-stasher/dot-call@2");
    let mut damaged = record("c1", "ready", 1, &[]);
    damaged.as_object_mut().unwrap().remove("entries");
    for bad in [newer, damaged] {
        let lines = [delta(&[card(5, "c1")]), sealed("a", 200, &bad)];
        let conversation = read(&lines);
        assert_eq!(conversation.unrendered_lines, 1);
        assert_eq!(conversation.message_total, 1);
        let shown = block(&lines);
        assert!(shown.contains("this build cannot read"), "{shown}");
        assert!(!shown.contains("future"));
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        assert_eq!(analyze_session("chatgpt", &lines).line_count, 2);
    }
}

#[test]
fn a_record_with_a_damaged_entry_shows_the_rest_and_is_counted() {
    let lines = [
        delta(&[card(5, "c1")]),
        call("c1", "ready", 1, &[entry(0, "me", "good"), json!("junk")]),
    ];
    assert_eq!(read(&lines).unrendered_lines, 1);
    let shown = block(&lines);
    assert!(shown.contains("1 entry could not be read"), "{shown}");
    assert!(shown.ends_with("User: good"));
}

#[test]
fn a_record_whose_card_is_not_in_the_body_is_shown_and_not_counted_as_activity() {
    let line = call("c1", "ready", 1, &[entry(0, "me", "alone")]);
    let conversation = read(std::slice::from_ref(&line));
    assert_eq!((conversation.message_total, conversation.calls), (1, 1));
    assert!(texts(&conversation)[0].ends_with("User: alone"));
    assert_eq!(line_unix("chatgpt", &line), Some(T0 + 180));
    let row = analyze_session("chatgpt", &[line.as_str()]);
    // A tail read after a reclaim holds late transcripts of cards counted earlier.
    assert_eq!(row.line_count, 0);
    assert_eq!(
        (row.first_unix, row.last_unix),
        (Some(T0 + 180), Some(T0 + 300))
    );
}

#[test]
fn the_call_of_a_deleted_card_is_left_out() {
    let mut gone = card(5, "c1");
    gone["deleted_at"] = json!(at(50));
    let lines = [
        delta(&[said("m1", 1, "stays"), gone]),
        call("c1", "ready", 1, &[entry(0, "me", "gone")]),
    ];
    assert_eq!(texts(&read(&lines)), ["stays"]);
    assert_eq!(read(&lines).calls, 0);
}
