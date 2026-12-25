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
//!
//! The session also holds the room's topics, scheduled tasks and files, one
//! `chat-stasher/dot-asset@1` record per fetched version. A topic or a task is
//! a System entry at its creation time and a file is read at its message; none
//! of them is a message. A file's bytes are checked here and dropped, so no
//! reader of this model ever holds them.

use super::{
    blocks_from_content, message_time, payload, AttachmentRef, Block, Conversation, Message,
    MessageTime, Role,
};
use crate::activity::TimeSource;
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

const SCHEMA_PREFIX: &str = "chat-stasher/dot-delta@";
const SCHEMA: &str = "chat-stasher/dot-delta@1";

const CALL_PREFIX: &str = "chat-stasher/dot-call@";
const CALL_SCHEMA: &str = "chat-stasher/dot-call@1";
const ASSET_PREFIX: &str = "chat-stasher/dot-asset@";
const ASSET_SCHEMA: &str = "chat-stasher/dot-asset@1";
/// The key under which a stored file record keeps the outcome of the check of
/// its bytes, in place of the bytes.
const INTACT: &str = "_intact";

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

/// Take one copy of a versioned record. `preferred` copies beat every other
/// whatever their time.
fn hold(versions: &mut Versions, preferred: bool, copy: Series) {
    if preferred {
        take(
            &mut versions.ready,
            Series {
                install: copy.install.clone(),
                record: copy.record.clone(),
                ..copy
            },
        );
    }
    take(&mut versions.any, copy);
}

/// Read an asset record: its kind, id and revision, and whether it is a file
/// whose bytes are all there. The bytes are removed from the record.
fn readable_asset(record: &mut Value) -> Option<(String, String, u64, bool)> {
    let data = record.as_object_mut()?.remove("data");
    if record.get("schema").and_then(Value::as_str) != Some(ASSET_SCHEMA) {
        return None;
    }
    let kind = record.get("kind")?.as_str()?.to_string();
    let id = record.get("asset_id")?.as_str()?.to_string();
    let revision = record.get("revision")?.as_u64()?;
    let mut intact = false;
    match kind.as_str() {
        "topic" => {
            record.get("topic")?.as_object()?;
            record.get("items")?.as_array()?;
        }
        "task" => {
            record.get("task")?.as_object()?;
        }
        "file" => match record.get("status")?.as_str()? {
            "stored" => {
                intact = data
                    .as_ref()
                    .and_then(Value::as_str)
                    .is_some_and(|data| matches_record(data, record));
                record[INTACT] = Value::Bool(intact);
            }
            "too_large" | "not_available" => {}
            _ => return None,
        },
        _ => return None,
    }
    Some((kind, id, revision, intact))
}

/// Whether base64 `data` decodes to the size and sha256 its record states.
fn matches_record(data: &str, record: &Value) -> bool {
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else {
        return false;
    };
    let digest: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    record.get("bytes").and_then(Value::as_u64) == Some(bytes.len() as u64)
        && record.get("sha256").and_then(Value::as_str) == Some(digest.as_str())
}

/// A topic or a scheduled task, as an entry of the conversation.
pub(crate) struct DotAsset {
    time: MessageTime,
    record: Value,
    order: (bool, Option<i64>),
}

fn asset_entry(kind: &str, record: Value) -> DotAsset {
    let created = record.get(kind).and_then(|body| body.get("created_at"));
    let time = match created {
        Some(created) if !created.is_null() => message_time(Some(created)),
        _ => MessageTime::Unknown {
            why: "the archived record carries no creation time".to_string(),
        },
    };
    let order = match &time {
        MessageTime::Known { .. } => order_key(&json!({ "timestamp": created })),
        MessageTime::Unknown { .. } => (true, None),
    };
    DotAsset {
        time,
        record,
        order,
    }
}

/// The file ids named by a message's file parts.
fn part_files(record: &Value) -> impl Iterator<Item = &str> {
    record
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|part| part.get("type").and_then(Value::as_str) == Some("file"))
        .filter_map(|part| part.get("file_id").and_then(Value::as_str))
}

fn message_id(record: &Value) -> Option<&str> {
    record.get("id").and_then(Value::as_str)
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
    /// Lines of a [`ASSET_PREFIX`] schema, readable or not.
    pub(crate) asset_records: usize,
    /// Topics and tasks, oldest first; those without a time last. Not messages.
    assets: Vec<DotAsset>,
    /// The standing record of each archived file, without its bytes.
    files: BTreeMap<String, Value>,
    /// Files no message of this body carries, listed at the end.
    loose_files: Vec<String>,
    /// Files that a message names without holding a part for them.
    added_files: BTreeMap<String, Vec<String>>,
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
    if !lines.clone().any(|line| {
        line.contains(SCHEMA_PREFIX) || line.contains(CALL_PREFIX) || line.contains(ASSET_PREFIX)
    }) {
        return None;
    }
    let mut session = DotSession {
        messages: Vec::new(),
        deliveries: 0,
        call_records: 0,
        calls: BTreeMap::new(),
        unreadable_calls: BTreeSet::new(),
        asset_records: 0,
        assets: Vec::new(),
        files: BTreeMap::new(),
        loose_files: Vec::new(),
        added_files: BTreeMap::new(),
        room: None,
        unrendered: 0,
        unrecognized: 0,
    };
    let mut latest: BTreeMap<String, Vec<Series>> = BTreeMap::new();
    let mut versions: BTreeMap<String, Versions> = BTreeMap::new();
    let mut assets: BTreeMap<(String, String), Versions> = BTreeMap::new();
    let mut room: Option<(Seen, Value)> = None;
    let mut saw_dot = false;
    for (index, line) in lines.filter(|line| !line.trim().is_empty()).enumerate() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            session.unrecognized += 1;
            continue;
        };
        let Some(mut body) = payload(&value) else {
            session.unrendered += 1;
            continue;
        };
        let schema = body.get("schema").and_then(Value::as_str);
        let of_call = schema.is_some_and(|schema| schema.starts_with(CALL_PREFIX));
        let of_asset = schema.is_some_and(|schema| schema.starts_with(ASSET_PREFIX));
        saw_dot |=
            of_call || of_asset || schema.is_some_and(|schema| schema.starts_with(SCHEMA_PREFIX));
        let install = value
            .get("install_id")
            .and_then(Value::as_str)
            .map(str::to_string);
        // The envelope says when it was captured; a bare record may itself.
        let own_seen = || match value.get("captured_at") {
            Some(_) => Seen::of(&value, index),
            None => Seen::of(&body, index),
        };
        if of_asset {
            let seen = own_seen();
            session.asset_records += 1;
            let Some((kind, id, revision, intact)) = readable_asset(&mut body) else {
                session.unrendered += 1;
                continue;
            };
            let copy = Series {
                install,
                revision,
                seen,
                record: body,
            };
            hold(assets.entry((kind, id)).or_default(), intact, copy);
            continue;
        }
        if of_call {
            let seen = own_seen();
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
            let id = id.to_string();
            let copy = Series {
                install,
                revision,
                seen,
                record: body,
            };
            hold(versions.entry(id).or_default(), ready, copy);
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
    for ((kind, id), held) in assets {
        let Some(record) = held.winner() else {
            continue;
        };
        if kind != "file" {
            session.assets.push(asset_entry(&kind, record));
            continue;
        }
        // A damaged file, or a damaged item of a topic, is one more thing unread.
        if record.get(INTACT) == Some(&Value::Bool(false)) {
            session.unrendered += 1;
        }
        session.place_file(&id, &record, &deleted);
        session.files.insert(id, record);
    }
    session.unrendered += session
        .assets
        .iter()
        .filter_map(|asset| asset.record.get("items").and_then(Value::as_array))
        .flatten()
        .filter(|item| !item.is_object())
        .count();
    session.assets.sort_by_key(|asset| asset.order);
    Some(session)
}

impl DotSession {
    /// Where a file whose record stands is read, when no shown message holds a
    /// part for it. A file of a deleted message leaves the view with it.
    fn place_file(&mut self, id: &str, record: &Value, deleted: &[Value]) {
        let held = |message: &Value| part_files(message).any(|file| file == id);
        if self.messages.iter().any(|message| held(&message.record)) {
            return;
        }
        let named: Vec<&str> = record
            .get("message_ids")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let carrier = self
            .messages
            .iter()
            .filter_map(|message| message_id(&message.record))
            .find(|message| named.contains(message));
        if let Some(message) = carrier {
            self.added_files
                .entry(message.to_string())
                .or_default()
                .push(id.to_string());
        } else if !deleted
            .iter()
            .any(|gone| held(gone) || message_id(gone).is_some_and(|gone| named.contains(&gone)))
        {
            self.loose_files.push(id.to_string());
        }
    }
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
    let mut assets = session.assets.into_iter().peekable();
    for message in session.messages {
        let order = order_key(&message.record);
        while let Some(asset) = assets.next_if(|asset| asset.order < order) {
            push_entry(conversation, asset.time, asset_text(&asset.record));
        }
        let mut blocks = match message.record.get("content") {
            Some(Value::Array(parts)) => {
                let mut blocks = Vec::new();
                for part in parts {
                    if let Some(file) = part
                        .get("file_id")
                        .and_then(Value::as_str)
                        .filter(|_| part.get("type").and_then(Value::as_str) == Some("file"))
                        .and_then(|id| session.files.get(id))
                    {
                        blocks.push(file_block(file, conversation));
                        continue;
                    }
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
        for id in message_id(&message.record)
            .and_then(|id| session.added_files.get(id))
            .into_iter()
            .flatten()
        {
            if let Some(file) = session.files.get(id) {
                blocks.push(file_block(file, conversation));
            }
        }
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
    for asset in assets {
        push_entry(conversation, asset.time, asset_text(&asset.record));
    }
    for file in session
        .loose_files
        .iter()
        .filter_map(|id| session.files.get(id))
    {
        let block = file_block(file, conversation);
        conversation.messages.push(Message {
            role: Role::System,
            time: MessageTime::Unknown {
                why: "no message of this archive carries the file".to_string(),
            },
            blocks: vec![block],
        });
    }
}

/// Add something that is shown and is not a message.
fn push_entry(conversation: &mut Conversation, time: MessageTime, text: String) {
    conversation.messages.push(Message {
        role: Role::System,
        time,
        blocks: vec![Block::Text(text)],
    });
}

/// A string field that was recorded and is not empty.
fn field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

fn asset_text(record: &Value) -> String {
    let or_missing = |value: Option<&str>| value.unwrap_or("not recorded").to_string();
    let mut lines = Vec::new();
    if let Some(task) = record.get("task").filter(|_| record["kind"] == "task") {
        let title = field(task, "title").or_else(|| field(task, "display_title"));
        lines.push(format!("Scheduled task: {}", or_missing(title)));
        for (label, key) in [
            ("Status", "status"),
            ("Schedule", "display_schedule"),
            ("Time zone", "default_timezone"),
        ] {
            lines.push(format!("{label}: {}", or_missing(field(task, key))));
        }
        match field(task, "prompt") {
            Some(prompt) => lines.push(format!("Prompt:\n{prompt}")),
            None => lines.push("Prompt: not recorded".to_string()),
        }
        if field(task, "created_at").is_none() {
            lines.push("No creation time is recorded; listed at the end".to_string());
        }
        return lines.join("\n");
    }
    let topic = &record["topic"];
    lines.push(format!("Topic: {}", or_missing(field(topic, "title"))));
    lines.push(format!("Status: {}", or_missing(field(topic, "status"))));
    lines.extend(field(topic, "description").map(str::to_string));
    let mut items: Vec<&Value> = record["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item.is_object())
        .collect();
    let unread = record["items"].as_array().map_or(0, Vec::len) - items.len();
    items.sort_by_key(|item| {
        let created = field(item, "created_at").and_then(micros);
        (created.is_none(), created)
    });
    for item in items {
        lines.push(format!(
            "\nItem ({}): {}",
            field(item, "status").unwrap_or("status not recorded"),
            or_missing(field(item, "title"))
        ));
        lines.extend(field(item, "description").map(str::to_string));
        lines.extend(field(item, "completed_at").map(|time| format!("Completed: {time}")));
    }
    if unread > 0 {
        lines.push(format!("Items that could not be read: {unread}"));
    }
    if record.get("items_complete") != Some(&Value::Bool(true)) {
        lines.push("This item list is not complete: the site had more to give".to_string());
    }
    lines.join("\n")
}

/// One archived file, in the place of the message part that names it.
fn file_block(record: &Value, conversation: &mut Conversation) -> Block {
    let name = field(record, "name");
    let media_type = field(record, "media_type");
    let bytes = record.get("bytes").and_then(Value::as_u64);
    conversation.attachments.push(AttachmentRef {
        name: name.map(str::to_string),
        media_type: media_type.map(str::to_string),
        bytes,
    });
    let state = match (field(record, "status"), record.get(INTACT)) {
        (Some("stored"), Some(Value::Bool(true))) => {
            let sha: String = field(record, "sha256")
                .into_iter()
                .flat_map(str::chars)
                .take(12)
                .collect();
            format!("Archived in this record (sha256 {sha})")
        }
        (Some("stored"), _) => {
            "Damaged: the archived data does not match its recorded size and sha256".to_string()
        }
        (Some("too_large"), _) => "Not archived: the file is too large for the archive".to_string(),
        _ => "Not archived: the site did not make the file available".to_string(),
    };
    Block::Text(format!(
        "File: {}\nType: {}\nSize: {}\n{state}",
        name.unwrap_or("unnamed"),
        media_type.unwrap_or("unknown"),
        bytes.map_or_else(|| "unknown".to_string(), |bytes| format!("{bytes} bytes")),
    ))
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
