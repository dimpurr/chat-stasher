//! ChatGPT Dots, archived as `chat-stasher/dot-delta@1` bundles by
//! `apps/extension/lib/backfill/dot.ts`.
//!
//! One session holds one room. Each delivery carries only new or changed
//! messages, pages arrive newest first, and an edit or a deletion is another
//! copy of the same message id, so which text is current is a whole-body fact. Every revision stays in the archived shards; this is the current view.

use super::{blocks_from_content, message_time, payload, Conversation, Message, MessageTime, Role};
use serde_json::Value;
use std::collections::BTreeMap;

const SCHEMA_PREFIX: &str = "chat-stasher/dot-delta@";
const SCHEMA: &str = "chat-stasher/dot-delta@1";

/// Whether a parsed bundle body is a delivery this build reads.
pub(crate) fn is_delivery(payload: &Value) -> bool {
    payload.get("schema").and_then(Value::as_str) == Some(SCHEMA)
}

/// When a copy of a thing was captured, for choosing between copies that no
/// revision orders: those of different installs, and room blocks.
#[derive(Clone, Copy)]
struct Seen {
    /// The line's `captured_at`, in microseconds; `None` when it has none that
    /// reads.
    captured: Option<i64>,
    line: usize,
}

impl Seen {
    fn of(value: &Value, line: usize) -> Self {
        let captured = value
            .get("captured_at")
            .and_then(Value::as_str)
            .and_then(micros);
        Self { captured, line }
    }

    /// Whether a copy from a later line replaces `held`. Equal times, and a
    /// pair in which either time is unknown, keep archive order.
    fn replaces(self, held: Self) -> bool {
        match (self.captured, held.captured) {
            (Some(new), Some(old)) => new >= old,
            _ => true,
        }
    }
}

fn micros(text: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|time| time.timestamp_micros())
}

/// One unbroken run of a message's revisions from one install. `revision` counts
/// within an install only: each browser counts for itself, and a reinstall (or a
/// lost state under the same install id) starts again from 1.
struct Series {
    install: Option<String>,
    revision: u64,
    seen: Seen,
    record: Value,
}

/// Take a record into its message's series. A later line with a lower revision
/// than its install's series has reached starts a new one.
fn take(series: &mut Vec<Series>, copy: Series) {
    let open = series
        .iter_mut()
        .rev()
        .find(|held| held.install == copy.install);
    match open {
        Some(held) if copy.revision >= held.revision => *held = copy,
        // Within one delivery the higher revision is simply the newer one.
        Some(held) if held.seen.line == copy.seen.line => {}
        _ => series.push(copy),
    }
}

/// The current copy among the newest of every series: the latest capture, in
/// archive order where times do not decide. Comparing only these winners, and
/// only after revisions have been settled, keeps the order from going in a circle.
fn current(mut series: Vec<Series>) -> Option<Value> {
    series.sort_by_key(|held| held.seen.line);
    series
        .into_iter()
        .reduce(|held, copy| {
            if copy.seen.replaces(held.seen) {
                copy
            } else {
                held
            }
        })
        .map(|held| held.record)
}

/// One room's archived body, folded to the source's latest state.
pub(crate) struct DotSession {
    /// The current copy of every message that is not deleted, ordered by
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
    let mut latest: BTreeMap<String, Vec<Series>> = BTreeMap::new();
    let mut room: Option<(Seen, Value)> = None;
    let mut saw_dot = false;
    for (index, line) in lines.filter(|line| !line.trim().is_empty()).enumerate() {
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
        let seen = Seen::of(&value, index);
        if let Some(block) = body.pointer("/dot/room") {
            if !room.as_ref().is_some_and(|(held, _)| !seen.replaces(*held)) {
                room = Some((seen, block.clone()));
            }
        }
        for record in records {
            let id = record.get("id").and_then(Value::as_str);
            let revision = record.get("revision").and_then(Value::as_u64);
            let (Some(id), Some(revision)) = (id, revision) else {
                session.unrendered += 1;
                continue;
            };
            let copy = Series {
                install: value
                    .get("install_id")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                revision,
                seen,
                record: record.clone(),
            };
            take(latest.entry(id.to_string()).or_default(), copy);
        }
    }
    if !saw_dot {
        return None;
    }
    // `latest` iterates by id, and the sort below is stable.
    let mut messages: Vec<DotMessage> = latest
        .into_values()
        .filter_map(current)
        .filter(|record| matches!(record.get("deleted_at"), None | Some(Value::Null)))
        .map(|record| DotMessage {
            role: sender(&record, room.as_ref().map(|(_, block)| block)),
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
        .and_then(micros);
    (micros.is_none(), micros)
}

/// Who the bundle says sent a message. The current room block can name a sender
/// that was not identified when the message was stored; where it does not, the
/// message's own `role` stands. The site's role is never used: it says `user`
/// for the Dot too.
fn sender(record: &Value, room: Option<&Value>) -> Role {
    let members = room
        .and_then(|room| room.get("members"))
        .and_then(Value::as_array);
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
