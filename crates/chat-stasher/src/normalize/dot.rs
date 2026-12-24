//! ChatGPT Dots, archived as `chat-stasher/dot-delta@1` bundles by
//! `apps/extension/lib/backfill/dot.ts`.
//!
//! One session holds one room. Each delivery carries only new or changed
//! messages, pages arrive newest first, and an edit or a deletion is another
//! copy of the same message id, so which text is current is a whole-body fact. Every revision stays in the archived shards; this is the current view.
//!
//! The same session holds the transcripts of the room's voice calls, one
//! `chat-stasher/dot-call@1` record per fetched version
//! (`apps/extension/lib/backfill/dot-calls.ts`). A call is read at the place of
//! its card. Transcript entries have no times of their own, only an order.

use super::{
    blocks_from_content, message_time, payload, Block, Conversation, Message, MessageTime, Role,
};
use crate::activity::TimeSource;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

const SCHEMA_PREFIX: &str = "chat-stasher/dot-delta@";
const SCHEMA: &str = "chat-stasher/dot-delta@1";

const CALL_PREFIX: &str = "chat-stasher/dot-call@";
const CALL_SCHEMA: &str = "chat-stasher/dot-call@1";
/// What a call card said before transcripts were archived.
const OLD_CARD: &str = "[call: its audio and transcript are not archived]";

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

/// When a call started and ended, in microseconds. The source gives no start:
/// it is computed from the end and the duration.
pub(crate) fn call_times(record: &Value) -> (Option<i64>, Option<i64>) {
    let read = |key: &str| record.get(key).and_then(Value::as_str).and_then(micros);
    let ended = read("ended_at");
    let computed = record
        .get("duration_ms")
        .and_then(Value::as_i64)
        .and_then(|ms| ms.checked_mul(1000))
        .and_then(|length| ended?.checked_sub(length));
    (computed.or_else(|| read("started_at")), ended)
}

/// Whether a parsed bundle body is a transcript record this build reads.
pub(crate) fn is_call_record(payload: &Value) -> bool {
    payload.get("schema").and_then(Value::as_str) == Some(CALL_SCHEMA)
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

/// Every archived version of one call's transcript.
#[derive(Default)]
struct Versions {
    any: Vec<Series>,
    ready: Vec<Series>,
}

impl Versions {
    /// The record that stands: a `ready` one beats every other status whatever
    /// its time; among equals the rule for messages applies.
    fn winner(self) -> Option<Value> {
        current(if self.ready.is_empty() {
            self.any
        } else {
            self.ready
        })
    }
}

/// Whether a record has what this build needs to read it.
fn readable_call(record: &Value) -> Option<(&str, u64)> {
    record.get("transcript_status")?.as_str()?;
    record.get("entries")?.as_array()?;
    Some((
        record.get("call_id")?.as_str()?,
        record.get("revision")?.as_u64()?,
    ))
}

/// An entry that can be shown: an object with text or an attachment, or one the
/// site marks deleted.
fn readable_entry(entry: &Value) -> bool {
    entry.is_object()
        && (is_deleted(entry)
            || entry_text(entry).is_some()
            || entry
                .get("attachments")
                .and_then(Value::as_array)
                .is_some_and(|items| !items.is_empty()))
}

fn entry_text(entry: &Value) -> Option<&str> {
    entry
        .get("text")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

fn is_deleted(record: &Value) -> bool {
    !matches!(record.get("deleted_at"), None | Some(Value::Null))
}

/// The call ids named by a message's call cards.
fn card_calls(record: &Value) -> impl Iterator<Item = &str> {
    record
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|part| part.pointer("/call/call_id").and_then(Value::as_str))
}

/// One room's archived body, folded to the source's latest state.
pub(crate) struct DotSession {
    /// The current copy of every message that is not deleted, ordered by
    /// timestamp and then id. A message without a readable time comes last.
    pub(crate) messages: Vec<DotMessage>,
    /// Deliveries of [`SCHEMA`] that were read.
    pub(crate) deliveries: usize,
    /// Records of [`CALL_SCHEMA`] that were read.
    pub(crate) call_records: usize,
    /// The standing transcript record of each call whose card is current.
    calls: BTreeMap<String, Value>,
    /// Calls with a record this build cannot read and none it can.
    unreadable_calls: BTreeSet<String>,
    /// The current room block, which names the speakers.
    room: Option<Value>,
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
    /// A call whose card is not in this body, standing where the call started.
    /// It is not counted as a message by the activity index: a tail read after
    /// a reclaim holds late transcripts of cards that were counted earlier.
    pub(crate) orphan_call: bool,
}

/// `None` when no line of the body is a Dot delivery of any version, so an
/// ordinary conversation is read exactly as before.
pub(crate) fn fold<'a>(lines: impl Iterator<Item = &'a str> + Clone) -> Option<DotSession> {
    if !lines
        .clone()
        .any(|line| line.contains(SCHEMA_PREFIX) || line.contains(CALL_PREFIX))
    {
        return None;
    }
    let mut session = DotSession {
        messages: Vec::new(),
        deliveries: 0,
        call_records: 0,
        calls: BTreeMap::new(),
        unreadable_calls: BTreeSet::new(),
        room: None,
        unrendered: 0,
        unrecognized: 0,
    };
    let mut latest: BTreeMap<String, Vec<Series>> = BTreeMap::new();
    let mut versions: BTreeMap<String, Versions> = BTreeMap::new();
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
        let of_call = schema.is_some_and(|schema| schema.starts_with(CALL_PREFIX));
        saw_dot |= of_call || schema.is_some_and(|schema| schema.starts_with(SCHEMA_PREFIX));
        let install = value
            .get("install_id")
            .and_then(Value::as_str)
            .map(str::to_string);
        if of_call {
            // The envelope says when it was captured; a bare record may itself.
            let seen = match value.get("captured_at") {
                Some(_) => Seen::of(&value, index),
                None => Seen::of(&body, index),
            };
            let Some((id, revision)) = readable_call(&body).filter(|_| is_call_record(&body))
            else {
                session.unrendered += 1;
                if let Some(id) = body.get("call_id").and_then(Value::as_str) {
                    session.unreadable_calls.insert(id.to_string());
                }
                continue;
            };
            session.call_records += 1;
            let ready = body.get("transcript_status").and_then(Value::as_str) == Some("ready");
            let held = versions.entry(id.to_string()).or_default();
            let copy = || Series {
                install: install.clone(),
                revision,
                seen,
                record: body.clone(),
            };
            take(&mut held.any, copy());
            if ready {
                take(&mut held.ready, copy());
            }
            continue;
        }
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
                install: install.clone(),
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
    let (deleted, kept): (Vec<Value>, Vec<Value>) = latest
        .into_values()
        .filter_map(current)
        .partition(is_deleted);
    session.room = room.map(|(_, block)| block);
    let room = session.room.as_ref();
    let mut messages: Vec<DotMessage> = kept
        .into_iter()
        .map(|record| DotMessage {
            role: sender(&record, room),
            time: message_time(record.get("timestamp")),
            record,
            orphan_call: false,
        })
        .collect();
    // Calls placed by a card, and calls that leave the view with theirs.
    let carded: BTreeSet<String> = messages
        .iter()
        .map(|message| &message.record)
        .chain(&deleted)
        .flat_map(card_calls)
        .map(str::to_string)
        .collect();
    let deleted_cards: BTreeSet<&str> = deleted
        .iter()
        .filter_map(|record| record.get("id").and_then(Value::as_str))
        .collect();
    let shown: BTreeSet<String> = messages
        .iter()
        .flat_map(|message| card_calls(&message.record))
        .map(str::to_string)
        .collect();
    for (id, held) in versions {
        let Some(record) = held.winner() else {
            continue;
        };
        session.unreadable_calls.remove(&id);
        // A damaged entry of the standing record is one more thing unread.
        if record
            .get("entries")
            .and_then(Value::as_array)
            .is_some_and(|entries| !entries.iter().all(readable_entry))
        {
            session.unrendered += 1;
        }
        let card = record.get("card_message_id").and_then(Value::as_str);
        if !shown.contains(&id) {
            if carded.contains(&id) || card.is_some_and(|card| deleted_cards.contains(card)) {
                continue;
            }
            messages.push(orphan(&id, &record));
        }
        session.calls.insert(id, record);
    }
    messages.sort_by_key(|message| order_key(&message.record));
    session.messages = messages;
    Some(session)
}

/// A card made for a call that has a record and no archived card.
fn orphan(id: &str, record: &Value) -> DotMessage {
    let (started, _) = call_times(record);
    let timestamp = started.and_then(rfc3339);
    DotMessage {
        role: Role::System,
        time: match started {
            Some(micros) => MessageTime::Known {
                unix: micros.div_euclid(1_000_000),
                source: TimeSource::Inferred {
                    how: "computed from the call's end and duration".to_string(),
                },
            },
            None => MessageTime::Unknown {
                why: "the call's record carries no readable time".to_string(),
            },
        },
        record: json!({
            "timestamp": timestamp,
            "ended_at": record.get("ended_at"),
            "content": [{"call": {"call_id": id}}],
        }),
        orphan_call: true,
    }
}

fn rfc3339(micros: i64) -> Option<String> {
    chrono::DateTime::from_timestamp_micros(micros)
        .map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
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
    // Attachment bytes, linked threads and call audio are not in the archive.
    conversation.partial = true;
    conversation.unrendered_lines += session.unrendered;
    conversation.unrecognized_lines += session.unrecognized;
    let room = session.room.as_ref();
    for message in session.messages {
        let blocks = match message.record.get("content") {
            Some(Value::Array(parts)) => {
                let mut blocks = Vec::new();
                for part in parts {
                    let Some(card) = part.get("call").filter(|card| card.is_object()) else {
                        blocks.extend(blocks_from_content(part, conversation));
                        continue;
                    };
                    conversation.calls += 1;
                    let id = card.get("call_id").and_then(Value::as_str);
                    let record = id.and_then(|id| session.calls.get(id));
                    let unreadable = id.is_some_and(|id| session.unreadable_calls.contains(id));
                    // An archive from before transcripts reads as it did.
                    if session.call_records == 0
                        && !unreadable
                        && part.get("text").and_then(Value::as_str) == Some(OLD_CARD)
                    {
                        blocks.extend(blocks_from_content(part, conversation));
                        continue;
                    }
                    let (text, entries) = call_block(card, record, unreadable, room);
                    conversation.transcript_entries += entries;
                    blocks.push(Block::Text(text));
                }
                blocks
            }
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

/// One call as text, and how many transcript entries it shows. `card` is the
/// call card's own object; `record` is the standing transcript record.
fn call_block(
    card: &Value,
    record: Option<&Value>,
    unreadable: bool,
    room: Option<&Value>,
) -> (String, usize) {
    let fact = |key: &str| {
        record
            .and_then(|record| record.get(key))
            .filter(|value| !value.is_null())
            .or_else(|| card.get(key))
    };
    let mut lines = vec!["Voice call".to_string()];
    let times = json!({"ended_at": fact("ended_at"), "duration_ms": fact("duration_ms")});
    if let Some(start) = call_times(record.unwrap_or(&times)).0.and_then(rfc3339) {
        lines.push(format!(
            "Start: {start} (computed from the end and the duration)"
        ));
    }
    lines.push(match fact("duration_ms").and_then(Value::as_u64) {
        Some(ms) => format!("Duration: {}", spoken(ms)),
        None => "Duration: not recorded".to_string(),
    });
    lines.push(match fact("outcome").and_then(Value::as_str) {
        Some(outcome) => format!("Outcome: {outcome}"),
        None => "Outcome: not recorded".to_string(),
    });
    lines.push("Audio: not archived".to_string());
    let Some(record) = record else {
        lines.push(if unreadable {
            "Transcript: a record of it is archived that this build cannot read; see the raw shards"
                .to_string()
        } else {
            "Transcript: no record of it in this archive".to_string()
        });
        return (lines.join("\n"), 0);
    };
    // Only a record that `readable_call` accepted gets here.
    let status = record
        .get("transcript_status")
        .and_then(Value::as_str)
        .unwrap_or("status unreadable");
    let mut entries: Vec<&Value> = record
        .get("entries")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .collect();
    // Stable, so entries without an index keep the order they were stored in.
    entries.sort_by_key(|entry| {
        entry
            .get("index")
            .and_then(Value::as_u64)
            .unwrap_or(u64::MAX)
    });
    let damaged = entries.iter().filter(|e| !readable_entry(e)).count();
    entries.retain(|entry| readable_entry(entry));
    let deleted = entries.iter().filter(|e| is_deleted(e)).count();
    entries.retain(|entry| !is_deleted(entry));
    let count = entries.len();
    let held = count + deleted + damaged;
    lines.push(match (status, held) {
        ("unavailable" | "not_found", 0) => "Transcript: unavailable on the site".to_string(),
        ("ready", 0) => "Transcript (ready): the site returned no entries".to_string(),
        (status, 0) => {
            format!("Transcript: not complete yet ({status}); no text is archived")
        }
        (status, _) => {
            let finality = if status == "ready" { "" } else { ", not final" };
            let noun = if count == 1 { "entry" } else { "entries" };
            format!(
                "Transcript ({status}{finality}): {count} {noun}, in the source's order; \
                 no time is recorded per entry"
            )
        }
    });
    let noun = |n: usize| if n == 1 { "entry" } else { "entries" };
    if deleted > 0 {
        lines.push(format!(
            "{deleted} {} deleted on the site is not shown",
            noun(deleted)
        ));
    }
    if damaged > 0 {
        lines.push(format!("{damaged} {} could not be read", noun(damaged)));
    }
    for entry in entries {
        let speaker = sender(entry, room);
        let attached: Vec<String> = entry
            .get("attachments")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|item| {
                let kind = item.get("kind").and_then(Value::as_str);
                format!(
                    "[attachment not archived: {}]",
                    kind.unwrap_or("kind unknown")
                )
            })
            .collect();
        let parts: Vec<String> = entry_text(entry)
            .map(str::to_string)
            .into_iter()
            .chain(attached)
            .collect();
        lines.push(format!("{}: {}", speaker.label(), parts.join(" ")));
    }
    (lines.join("\n"), count)
}

fn spoken(ms: u64) -> String {
    let total = ms / 1000 + u64::from(ms % 1000 >= 500);
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    match (hours, minutes) {
        (0, 0) => format!("{seconds}s"),
        (0, _) => format!("{minutes}m {seconds}s"),
        _ => format!("{hours}h {minutes}m {seconds}s"),
    }
}
