//! Google Antigravity's measured transcript JSONL reader.
//!
//! The source emits typed events. Only the user/model message event types are
//! rendered as conversation; the other known event families stay counted as
//! unrendered until their semantics are verified.

use super::{blocks_from_content, compact_json, message_time, Block, Conversation, Message, Role};
use serde_json::Value;
use std::collections::HashMap;

/// One line per step. A body can hold a step twice: the truncated line from
/// `transcript.jsonl` archived earlier and the full one from
/// `transcript_full.jsonl`. The step keeps its first position; a later line
/// replaces it unless that would put a truncated line over a full one. A step
/// is identified by `(step_index, type, created_at)`, so a step written again
/// at a reused index stays visible. Lines without that identity are all kept.
/// Only the view folds: the archived bytes are not touched.
pub(crate) fn fold_steps<'a>(lines: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let mut kept: Vec<(&str, bool)> = Vec::new();
    let mut seen: HashMap<(u64, String, String), usize> = HashMap::new();
    for line in lines {
        let value = serde_json::from_str::<Value>(line).ok();
        let identity = value.as_ref().and_then(|value| {
            Some((
                value.get("step_index")?.as_u64()?,
                value.get("type")?.as_str()?.to_string(),
                value.get("created_at")?.as_str()?.to_string(),
            ))
        });
        let truncated = value
            .as_ref()
            .is_some_and(|value| value.get("truncated_fields").is_some());
        let Some(identity) = identity else {
            kept.push((line, truncated));
            continue;
        };
        match seen.get(&identity) {
            Some(&at) => {
                if !truncated || kept[at].1 {
                    kept[at] = (line, truncated);
                }
            }
            None => {
                seen.insert(identity, kept.len());
                kept.push((line, truncated));
            }
        }
    }
    kept.into_iter().map(|(line, _)| line).collect()
}

pub(super) fn normalize_body(body: &str, conversation: &mut Conversation) {
    for line in fold_steps(body.lines()) {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(line) {
            Ok(value) => normalize_line(&value, conversation),
            Err(_) => conversation.unrecognized_lines += 1,
        }
    }
}

fn normalize_line(value: &Value, conversation: &mut Conversation) {
    let kind = value.get("type").and_then(Value::as_str);
    let role = match kind {
        Some("USER_INPUT") => Role::User,
        Some("PLANNER_RESPONSE") => Role::Assistant,
        _ => {
            conversation.unrendered_lines += 1;
            return;
        }
    };
    let time = message_time(value.get("created_at"));
    let mut blocks = Vec::new();
    if let Some(content) = value.get("content") {
        blocks.extend(blocks_from_content(content, conversation));
    }
    if role == Role::Assistant {
        if let Some(thinking) = value
            .get("thinking")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            blocks.push(Block::Thinking(thinking.to_string()));
        }
    }
    if let Some(calls) = value.get("tool_calls").and_then(Value::as_array) {
        for call in calls {
            blocks.push(Block::ToolCall {
                name: call.get("name").and_then(Value::as_str).map(str::to_string),
                input_summary: compact_json(
                    call.get("args")
                        .or_else(|| call.get("arguments"))
                        .or_else(|| call.get("input")),
                ),
                output_bytes: None,
            });
        }
    }
    if blocks.is_empty() {
        conversation.unrendered_lines += 1;
    } else {
        conversation.push_message(Message { role, time, blocks });
    }
}

#[cfg(test)]
mod tests {
    use super::super::{normalize, Block, Role};

    #[test]
    fn measured_user_and_planner_records_render_and_other_events_remain_counted() {
        let body = concat!(
            r#"{"created_at":"2026-10-01T10:00:00Z","type":"USER_INPUT","content":"question"}"#,
            "\n",
            r#"{"created_at":"2026-10-01T10:00:01Z","type":"PLANNER_RESPONSE","content":"answer","thinking":"reason","tool_calls":[{"name":"run"}]}"#,
            "\n",
            r#"{"created_at":"2026-10-01T10:00:02Z","type":"CHECKPOINT"}"#,
        );
        let result = normalize("google-antigravity", body);
        assert_eq!(result.messages.len(), 2);
        assert!(matches!(result.messages[0].role, Role::User));
        assert!(matches!(result.messages[1].role, Role::Assistant));
        assert!(result.messages[1]
            .blocks
            .iter()
            .any(|block| matches!(block, Block::Thinking(_))));
        assert!(result.messages[1]
            .blocks
            .iter()
            .any(|block| matches!(block, Block::ToolCall { .. })));
        assert_eq!(result.unrendered_lines, 1);
        assert_eq!(result.unrecognized_lines, 0);
    }

    /// The measured transcripts name a call's input `args`: a JSON-encoded
    /// string in `transcript.jsonl`, a decoded value in `transcript_full.jsonl`.
    #[test]
    fn tool_input_is_read_from_args_and_the_older_names() {
        for call in [
            r#"{"name":"run","args":{"CommandLine":"synthetic"}}"#,
            r#"{"name":"run","args":"{\"CommandLine\":\"synthetic\"}"}"#,
            r#"{"name":"run","arguments":{"CommandLine":"synthetic"}}"#,
            r#"{"name":"run","input":{"CommandLine":"synthetic"}}"#,
        ] {
            let body = format!(r#"{{"type":"PLANNER_RESPONSE","tool_calls":[{call}]}}"#);
            let result = normalize("google-antigravity", &body);
            let Block::ToolCall { input_summary, .. } = &result.messages[0].blocks[0] else {
                panic!("no tool call rendered for {call}");
            };
            assert!(
                input_summary.contains("synthetic"),
                "{call}: {input_summary}"
            );
        }
    }

    #[test]
    fn a_step_archived_truncated_and_full_is_shown_once_and_full() {
        let step = |index: u32, at: u32, text: &str, extra: &str| {
            format!(
                r#"{{"step_index":{index},"type":"PLANNER_RESPONSE","created_at":"2026-10-01T10:00:0{at}Z","content":"{text}"{extra}}}"#
            )
        };
        let cut = r#","truncated_fields":["content"]"#;
        let body = [
            step(0, 0, "head", cut),
            step(1, 1, "second", ""),
            // the full file, appended to the same session
            step(0, 0, "head and tail", ""),
            step(1, 1, "second", ""),
            // a later truncated copy never replaces the full one
            step(0, 0, "head", cut),
            // the same index written again later is another step
            step(1, 5, "redone", ""),
        ]
        .join("\n");
        let result = normalize("google-antigravity", &body);
        let texts: Vec<String> = result
            .messages
            .iter()
            .map(|message| match &message.blocks[0] {
                Block::Text(text) => text.clone(),
                other => panic!("unexpected block {other:?}"),
            })
            .collect();
        assert_eq!(texts, ["head and tail", "second", "redone"]);
        assert_eq!(result.unrecognized_lines, 0);
        let lines: Vec<&str> = body.lines().collect();
        let times = crate::activity::analyze_session("google-antigravity", &lines);
        assert_eq!(times.line_count, 3);
    }
}
