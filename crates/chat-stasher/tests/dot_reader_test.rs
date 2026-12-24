//! Reading an archived ChatGPT Dot (`chat-stasher/dot-delta@1`) as one
//! conversation. Every id, name and text here is synthetic, in the shape
//! `apps/extension/lib/backfill/dot.ts` delivers.

use chat_stasher::activity::{analyze_session, line_unix, SessionTitle, TimeSource};
use chat_stasher::fts::extract_index_document_for;
use chat_stasher::normalize::{normalize, Block, Conversation, MessageTime, Role};
use serde_json::{json, Value};

/// 2026-12-10T00:00:00Z.
const T0: i64 = 1_796_860_800;

fn at(minute: i64) -> String {
    chrono::DateTime::from_timestamp(T0 + minute * 60, 0)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn msg(id: &str, minute: i64, sender: &str, revision: u64, text: &str) -> Value {
    let role = match sender {
        "me" => "user",
        "bot" => "assistant",
        _ => "unknown",
    };
    json!({
        "id": id, "sender_ref": sender, "site_role": "user", "timestamp": at(minute),
        "content": [{"type": "text", "text": text}], "role": role, "revision": revision,
    })
}

fn deleted(mut message: Value) -> Value {
    message["deleted_at"] = json!(at(500));
    message
}

fn room(rule: &str, dot: Option<&str>) -> Value {
    let members: Vec<Value> = ["me", "bot"]
        .iter()
        .map(|who| {
            let mut member = json!({"ref": who, "role": "member", "name": who});
            if dot == Some(*who) {
                member["is_dot"] = json!(true);
            }
            member
        })
        .collect();
    json!({"aeon_id": "dot~a", "sender_rule": rule, "members": members})
}

/// One sealed shard line: the delivery's body as a string under `raw.text`.
fn sealed(body: &str) -> String {
    json!({
        "schema": "chat-stasher/inbox@1", "kind": "bundle", "platform": "chatgpt",
        "session_id": "dot-room-a", "raw": {"text": body},
    })
    .to_string()
}

fn delta_in(title: &str, room: Value, messages: &[Value]) -> String {
    sealed(
        &json!({
            "schema": "chat-stasher/dot-delta@1", "title": title,
            "create_time": T0, "update_time": T0 + 6000,
            "dot": {"id": "dot~a", "title": title, "room_id": "room-a", "room": room},
            "messages": messages,
        })
        .to_string(),
    )
}

fn delta(messages: &[Value]) -> String {
    delta_in("Dot a", room("not-the-owner", Some("bot")), messages)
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

/// Newest page first, then an older page, then an edit of one message.
fn walked() -> String {
    [
        delta(&[
            msg("m3", 3, "me", 1, "three"),
            msg("m4", 4, "bot", 1, "four old"),
        ]),
        delta(&[msg("m2", 2, "bot", 1, "two"), msg("m1", 2, "me", 1, "one")]),
        delta(&[msg("m4", 4, "bot", 2, "four new")]),
    ]
    .join("\n")
}

#[test]
fn a_dot_reads_as_one_conversation_in_time_then_id_order_with_each_message_once() {
    let conversation = normalize("chatgpt", &walked());
    assert_eq!(texts(&conversation), ["one", "two", "three", "four new"]);
    assert_eq!(conversation.message_total, 4);
    assert_eq!(conversation.unrendered_lines, 0);
    assert_eq!(conversation.unrecognized_lines, 0);
    assert!(conversation.partial);
    assert_eq!(conversation.messages[0].role, Role::User);
    assert_eq!(conversation.messages[1].role, Role::Assistant);
    assert!(matches!(
        conversation.messages[0].time,
        MessageTime::Known { unix, .. } if unix == T0 + 120
    ));
}

/// A sealed delivery with the envelope fields a second copy is judged by:
/// when it was captured (`minute` after [`T0`]) and by which install.
fn captured(install: &str, minute: Option<i64>, messages: &[Value]) -> String {
    let mut line: Value = serde_json::from_str(&delta(messages)).unwrap();
    line["install_id"] = json!(install);
    if let Some(minute) = minute {
        line["captured_at"] = json!(at(minute));
    }
    line.to_string()
}

fn current(lines: &[String]) -> Vec<String> {
    texts(&normalize("chatgpt", &lines.join("\n")))
}

fn one(revision: u64, text: &str) -> [Value; 1] {
    [msg("m1", 1, "me", revision, text)]
}

#[test]
fn after_a_reinstall_the_newer_text_wins_although_revisions_restart() {
    let lines = [
        captured("a", Some(10), &one(1, "first")),
        captured("a", Some(20), &one(3, "third")),
        captured("b", Some(30), &one(1, "after reinstall")),
    ];
    assert_eq!(current(&lines), ["after reinstall"]);
}

#[test]
fn two_installs_interleaved_are_ordered_by_capture_time_not_by_revision() {
    // The second browser's older look reaches the archive last.
    let lines = [
        captured("a", Some(10), &one(1, "old")),
        captured("a", Some(40), &one(2, "newest")),
        captured("b", Some(20), &one(5, "stale")),
    ];
    assert_eq!(current(&lines), ["newest"]);
}

#[test]
fn a_clock_moved_back_does_not_hide_a_newer_revision_of_the_same_install() {
    let lines = [
        captured("a", Some(60), &one(1, "stamped later")),
        captured("a", Some(30), &one(2, "stamped earlier")),
    ];
    assert_eq!(current(&lines), ["stamped earlier"]);
}

/// Each install's own newest revision first (A: r2 at t5, B: r1 at t7), then
/// the later capture of those two: B's. A's r1 at t10 is not a candidate.
#[test]
fn installs_are_compared_only_by_their_own_newest_revisions() {
    let lines = [
        captured("a", Some(10), &one(1, "a r1")),
        captured("a", Some(5), &one(2, "a r2")),
        captured("b", Some(7), &one(1, "b r1")),
    ];
    assert_eq!(current(&lines), ["b r1"]);
}

#[test]
fn a_revision_that_restarts_under_the_same_install_id_is_a_new_series() {
    let mut lines = vec![
        captured("a", Some(10), &one(1, "first")),
        captured("a", Some(20), &one(3, "third")),
        captured("a", Some(30), &one(1, "after reset")),
    ];
    assert_eq!(current(&lines), ["after reset"]);
    // Within the new series the revision counts again.
    lines.push(captured("a", Some(1), &one(2, "after reset, edited")));
    lines.push(captured("a", Some(40), &one(3, "edited twice")));
    assert_eq!(current(&lines), ["edited twice"]);
}

#[test]
fn equal_missing_or_unreadable_capture_times_fall_back_to_archive_order() {
    let mut unreadable: Value =
        serde_json::from_str(&captured("a", None, &one(1, "last"))).unwrap();
    unreadable["captured_at"] = json!("yesterday");
    for later in [
        captured("b", Some(10), &one(1, "last")),
        captured("b", None, &one(1, "last")),
        unreadable.to_string(),
    ] {
        let lines = [captured("a", Some(10), &one(9, "first")), later];
        assert_eq!(current(&lines), ["last"]);
    }
    let same_line = [msg("m1", 1, "me", 2, "two"), msg("m1", 1, "me", 1, "one")];
    assert_eq!(current(&[captured("a", Some(10), &same_line)]), ["two"]);
}

#[test]
fn the_room_block_of_the_latest_capture_names_the_sender() {
    let with_room = |minute, room| {
        let mut line: Value = serde_json::from_str(&delta_in("Dot a", room, &[])).unwrap();
        line["captured_at"] = json!(at(minute));
        line.to_string()
    };
    let lines = [
        captured("a", Some(1), &one(1, "hello")),
        with_room(30, room("member-aeon_id", Some("me"))),
        with_room(20, room("member-aeon_id", Some("bot"))),
    ];
    let conversation = normalize("chatgpt", &lines.join("\n"));
    assert_eq!(conversation.messages[0].role, Role::Assistant);
}

#[test]
fn an_unknown_sender_is_shown_as_unknown_and_never_dropped() {
    let body = delta_in(
        "Dot a",
        room("unidentified", None),
        &[msg("m1", 1, "stranger", 1, "who said this")],
    );
    let conversation = normalize("chatgpt", &body);
    assert_eq!(texts(&conversation), ["who said this"]);
    assert_eq!(conversation.messages[0].role, Role::Unknown);
    assert_eq!(conversation.messages[0].role.label(), "Speaker unknown");
    assert_eq!(conversation.unrendered_lines, 0);
}

#[test]
fn a_later_room_block_names_the_sender_of_messages_already_stored() {
    let mut stored = msg("m1", 1, "bot", 1, "hello");
    stored["role"] = json!("unknown");
    let body = [
        delta_in("Dot a", room("unidentified", None), &[stored]),
        delta_in("Dot a", room("member-aeon_id", Some("bot")), &[]),
    ]
    .join("\n");
    assert_eq!(
        normalize("chatgpt", &body).messages[0].role,
        Role::Assistant
    );
}

#[test]
fn a_room_block_that_no_longer_identifies_keeps_what_was_stated() {
    let body = [
        delta(&[msg("m1", 1, "bot", 1, "hello")]),
        delta_in("Dot a", room("unidentified", None), &[]),
    ]
    .join("\n");
    assert_eq!(
        normalize("chatgpt", &body).messages[0].role,
        Role::Assistant
    );
}

#[test]
fn a_deleted_message_leaves_the_current_view_and_search() {
    let body = [
        delta(&[
            msg("m1", 1, "me", 1, "keeper"),
            msg("m2", 2, "me", 1, "regret"),
        ]),
        delta(&[deleted(msg("m2", 2, "me", 2, "regret"))]),
    ]
    .join("\n");
    assert_eq!(texts(&normalize("chatgpt", &body)), ["keeper"]);
    let doc = extract_index_document_for("chatgpt", body.as_bytes()).unwrap();
    assert_eq!(doc.body, "keeper");
}

#[test]
fn search_holds_the_current_copy_once() {
    let doc = extract_index_document_for("chatgpt", walked().as_bytes()).unwrap();
    assert!(doc.is_indexable());
    assert_eq!(doc.body, "one\ntwo\nthree\nfour new");
}

#[test]
fn attachments_are_named_and_calls_are_stated_as_gaps() {
    let mut message = msg("m1", 1, "me", 1, "see file");
    message["content"] = json!([
        {"type": "file", "file_id": "f1", "name": "plot.png", "media_type": "image/png"},
        {"type": "text", "text": "[call: its audio and transcript are not archived]", "call": {}},
    ]);
    let conversation = normalize("chatgpt", &delta(&[message]));
    assert_eq!(conversation.attachments.len(), 1);
    assert_eq!(
        conversation.attachments[0].name.as_deref(),
        Some("plot.png")
    );
    assert_eq!(
        texts(&conversation),
        ["[call: its audio and transcript are not archived]"]
    );
}

fn newer() -> String {
    sealed(
        &json!({
            "schema": "chat-stasher/dot-delta@2", "title": "Dot a",
            "create_time": T0, "update_time": T0 + 60,
            "messages": [{"id": "m9", "role": "user", "content": [{"type": "text", "text": "future"}]}],
        })
        .to_string(),
    )
}

#[test]
fn an_unknown_newer_schema_is_unrendered_never_empty_and_not_guessed_at() {
    let conversation = normalize("chatgpt", &newer());
    assert!(conversation.messages.is_empty());
    assert_eq!(conversation.unrendered_lines, 1);
    let doc = extract_index_document_for("chatgpt", newer().as_bytes()).unwrap();
    assert!(!doc.is_indexable());
    let row = analyze_session("chatgpt", &[newer().as_str()]);
    assert_eq!(row.line_count, 1);
}

#[test]
fn damaged_deliveries_are_counted_beside_the_readable_ones() {
    let no_messages = sealed(r#"{"schema":"chat-stasher/dot-delta@1","title":"Dot a"}"#);
    let cut = sealed(r#"{"schema":"chat-stasher/dot-delta@1","messa"#);
    let mut no_revision = msg("m2", 2, "me", 1, "no revision");
    no_revision.as_object_mut().unwrap().remove("revision");
    let body = [
        delta(&[msg("m1", 1, "me", 1, "good"), no_revision]),
        no_messages,
        cut,
        newer(),
        "not json".to_string(),
    ]
    .join("\n");
    let conversation = normalize("chatgpt", &body);
    assert_eq!(texts(&conversation), ["good"]);
    assert_eq!(conversation.unrendered_lines, 4);
    assert_eq!(conversation.unrecognized_lines, 1);

    let lines: Vec<&str> = body.lines().collect();
    let row = analyze_session("chatgpt", &lines);
    assert_eq!(row.line_count, 6, "one message and five things unread");
    assert!(matches!(row.time_source, TimeSource::PartialRange { .. }));
}

#[test]
fn activity_times_and_counts_come_from_the_current_messages() {
    let body = [
        walked(),
        delta_in(
            "Renamed",
            room("not-the-owner", Some("bot")),
            &[deleted(msg("m1", 2, "me", 2, "one"))],
        ),
    ]
    .join("\n");
    let lines: Vec<&str> = body.lines().collect();
    let row = analyze_session("chatgpt", &lines);
    assert_eq!(row.line_count, 3);
    assert_eq!(row.first_unix, Some(T0 + 120));
    assert_eq!(row.last_unix, Some(T0 + 240));
    assert_eq!(row.time_source, TimeSource::Messages { exact: true });
    assert!(matches!(row.title, SessionTitle::Known { ref text, .. } if text == "Renamed"));
}

#[test]
fn one_delivery_is_timed_by_its_own_messages() {
    let line = delta(&[msg("m7", 7, "me", 1, "late")]);
    assert_eq!(line_unix("chatgpt", &line), Some(T0 + 420));
    let row = analyze_session("chatgpt", &[line.as_str()]);
    assert!(matches!(row.title, SessionTitle::Known { ref text, .. } if text == "Dot a"));
}

#[test]
fn an_ordinary_conversation_that_mentions_the_schema_is_read_as_before() {
    let raw = json!({
        "title": "t", "current_node": "n1",
        "mapping": {"n1": {"parent": null, "message": {
            "author": {"role": "user"}, "create_time": T0,
            "content": {"parts": ["what is chat-stasher/dot-delta@1"]},
        }}},
    })
    .to_string();
    let line = sealed(&raw);
    let conversation = normalize("chatgpt", &line);
    assert_eq!(texts(&conversation), ["what is chat-stasher/dot-delta@1"]);
    assert!(!conversation.partial);
    let row = analyze_session("chatgpt", &[line.as_str()]);
    assert_eq!((row.line_count, row.first_unix), (1, Some(T0)));
}

/// What `dot.ts` itself delivered (commit 8ee8a3b7) for a synthetic room walked
/// in pages of two, then walked again after an edit, a deletion and a message
/// from someone the room does not list. Each line's `raw.text` and `captured_at` are its
/// output; the rest of the envelope is written by the generator.
#[test]
fn the_extensions_own_deliveries_read_as_one_conversation() {
    let body = include_str!("fixtures/dot_delta_extension.jsonl");
    let conversation = normalize("chatgpt", body);
    assert_eq!(texts(&conversation), ["first", "second edited", "fourth"]);
    let roles: Vec<Role> = conversation
        .messages
        .iter()
        .map(|m| m.role.clone())
        .collect();
    assert_eq!(roles, [Role::User, Role::Assistant, Role::Unknown]);
    assert_eq!(conversation.unrendered_lines, 0);
    let lines: Vec<&str> = body.lines().collect();
    assert_eq!(analyze_session("chatgpt", &lines).line_count, 3);
}
