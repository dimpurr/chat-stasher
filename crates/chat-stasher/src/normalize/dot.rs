//! ChatGPT Dots, archived as `chat-stasher/dot-delta@1` bundles by
//! `apps/extension/lib/backfill/dot.ts`.
//!
//! One session holds one room. Each delivery carries only new or changed
//! messages, pages arrive newest first, and an edit or a deletion is a higher
//! revision of the same message id, so which text is current is a whole-body
//! fact. Every revision stays in the archived shards; this is the current view.

use super::{blocks_from_content, message_time, payload, Conversation, Message, MessageTime, Role};
use serde_json::Value;
use std::collections::BTreeMap;

const SCHEMA_PREFIX: &str = "chat-stasher/dot-delta@";
const SCHEMA: &str = "chat-stasher/dot-delta@1";

/// Whether a parsed bundle body is a delivery this build reads.
pub(crate) fn is_delivery(payload: &Value) -> bool {
    payload.get("schema").and_then(Value::as_str) == Some(SCHEMA)
}

/// One room's archived body, folded to the source's latest state.
pub(crate) struct DotSession {
    /// The latest revision of every message that is not deleted, ordered by
    /// timestamp and then id. A message without a readable time comes last.
    pub(crate) messages: Vec<DotMessage>,
    /// Deliveries of [`SCHEMA`] that were read.
    pub(crate) deliveries: usize,
    /// Lines and message records this build cannot read: damaged, or written
    /// under a schema it does not know.
    pub(crate) unrendered: usize,
    /// Lines that are not JSON.
    pub(crate) unrecognized: usize,
}

pub(crate) struct DotMessage {
    pub(crate) role: Role,
    pub(crate) time: MessageTime,
    pub(crate) record: Value,
}

/// `None` when no line of the body is a Dot delivery of any version, so an
/// ordinary conversation is read exactly as before.
pub(crate) fn fold<'a>(lines: impl Iterator<Item = &'a str> + Clone) -> Option<DotSession> {
    if !lines.clone().any(|line| line.contains(SCHEMA_PREFIX)) {
        return None;
    }
    let mut session = DotSession {
        messages: Vec::new(),
        deliveries: 0,
        unrendered: 0,
        unrecognized: 0,
    };
    let mut latest: BTreeMap<String, (u64, Value)> = BTreeMap::new();
    let mut room = Value::Null;
    let mut saw_dot = false;
    for line in lines.filter(|line| !line.trim().is_empty()) {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            session.unrecognized += 1;
            continue;
        };
        let Some(body) = payload(&value) else {
            session.unrendered += 1;
            continue;
        };
        let schema = body.get("schema").and_then(Value::as_str);
        saw_dot |= schema.is_some_and(|schema| schema.starts_with(SCHEMA_PREFIX));
        let records = body.get("messages").and_then(Value::as_array);
        let (true, Some(records)) = (is_delivery(&body), records) else {
            session.unrendered += 1;
            continue;
        };
        session.deliveries += 1;
        // Deliveries are appended, so the last room block is the current one.
        if let Some(block) = body.pointer("/dot/room") {
            room = block.clone();
        }
        for record in records {
            let id = record.get("id").and_then(Value::as_str);
            let revision = record.get("revision").and_then(Value::as_u64);
            let (Some(id), Some(revision)) = (id, revision) else {
                session.unrendered += 1;
                continue;
            };
            if !latest.get(id).is_some_and(|(held, _)| *held > revision) {
                latest.insert(id.to_string(), (revision, record.clone()));
            }
        }
    }
    if !saw_dot {
        return None;
    }
    // `latest` iterates by id, and the sort below is stable.
    let mut messages: Vec<DotMessage> = latest
        .into_values()
        .map(|(_, record)| record)
        .filter(|record| matches!(record.get("deleted_at"), None | Some(Value::Null)))
        .map(|record| DotMessage {
            role: sender(&record, &room),
            time: message_time(record.get("timestamp")),
            record,
        })
        .collect();
    messages.sort_by_key(|message| order_key(&message.record));
    session.messages = messages;
    Some(session)
}

/// Readable times first, oldest first; `None` sorts after every one of them.
fn order_key(record: &Value) -> (bool, Option<i64>) {
    let micros = record
        .get("timestamp")
        .and_then(Value::as_str)
        .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
        .map(|time| time.timestamp_micros());
    (micros.is_none(), micros)
}

/// Who the bundle says sent a message. The current room block can name a sender
/// that was not identified when the message was stored; where it does not, the
/// message's own `role` stands. The site's role is never used: it says `user`
/// for the Dot too.
fn sender(record: &Value, room: &Value) -> Role {
    let members = room.get("members").and_then(Value::as_array);
    let by_ref = |wanted: &str| {
        members?
            .iter()
            .find(|member| member.get("ref").and_then(Value::as_str) == Some(wanted))
    };
    let identified = members.is_some_and(|members| {
        members
            .iter()
            .any(|member| member.get("is_dot").and_then(Value::as_bool) == Some(true))
    });
    let own = record.get("sender_ref").and_then(Value::as_str);
    if let Some(member) = own.and_then(by_ref).filter(|_| identified) {
        return if member.get("is_dot").and_then(Value::as_bool) == Some(true) {
            Role::Assistant
        } else {
            Role::User
        };
    }
    match record.get("role").and_then(Value::as_str) {
        Some("user") => Role::User,
        Some("assistant") => Role::Assistant,
        _ => Role::Unknown,
    }
}

pub(super) fn render(session: DotSession, conversation: &mut Conversation) {
    // Attachment bytes, linked threads and calls are not in the archive.
    conversation.partial = true;
    conversation.unrendered_lines += session.unrendered;
    conversation.unrecognized_lines += session.unrecognized;
    for message in session.messages {
        let blocks = match message.record.get("content") {
            Some(content) => blocks_from_content(content, conversation),
            None => Vec::new(),
        };
        // A record with nothing readable is counted, never shown as blank.
        if blocks.is_empty() {
            conversation.unrendered_lines += 1;
            continue;
        }
        conversation.push_message(Message {
            role: message.role,
            time: message.time,
            blocks,
        });
    }
}
