| Source | Surface | Verified end to end | Verified on | Known issue | Page |
|---|---|---|---|---|---|
| Claude Code | Local | 2026-09-25 | OS not recorded; primary store only | on Windows the long-path directory hash is case-sensitive, so sessions can seem to disappear; the drive-letter and backslash sanitization of short paths is still unmeasured | [Claude Code](../../docs/sources/claude-code.md) |
| OpenAI Codex CLI | Local | 2026-09-25 | OS not recorded; primary store only | - | [OpenAI Codex CLI](../../docs/sources/codex.md) |
| Gemini CLI | Local | 2026-09-25 | OS not recorded | the tool's own 30-day cleanup can delete chats in the source before a first archive runs; archive often | [Gemini CLI](../../docs/sources/gemini-cli.md) |
| Google Antigravity | Local | 2026-10-03 | macOS | - | [Google Antigravity](../../docs/sources/google-antigravity.md) |
| opencode | Local | 2026-09-25 | OS not recorded | incremental per-record writes ship 2026-10-23; the one-day real-session write-amplification gate is still pending | [opencode](../../docs/sources/opencode.md) |
| Hermes Agent | Agent platform | 2026-10-06 | macOS | - | [Hermes Agent](../../docs/sources/hermes-agent.md) |
| Cursor | Local | 2026-09-25 | OS not recorded | - | [Cursor](../../docs/sources/cursor.md) |
| Grok Bot (desktop) | Agent platform | 2026-10-13 | macOS | local transcript replicas are partial and can contain sequence gaps; the archive does not claim completeness | [Grok Bot (desktop)](../../docs/sources/grok-bot.md) |
| Grok (xAI CLI) | Local | 2026-10-03 | macOS | the session_docs row preserves plain text and title but not speaker roles, turn boundaries, or per-message timestamps; the reader labels the speaker unknown and uses the session update time | [Grok (xAI CLI)](../../docs/sources/grok.md) |
| GitHub Copilot CLI | Local | 2026-10-06 | macOS | reader exports session-store.db (sessions+turns) per session; the reader has not been exercised against a real store (its schema comes from the v1.0.80 build artifacts, and the 2026-10-06 end-to-end run predates it), so conversation time is not claimed, and the per-session events.jsonl below session-state/ (turn-level cwd, event timestamps) is not read because its on-disk layout is unmeasured | [GitHub Copilot CLI](../../docs/sources/github-copilot-cli.md) |
| Zed | Local | 2026-10-03 | macOS | image payloads, tool result contents, compaction summaries, per-message timestamps, and unrecognized content remain available in the raw archive and are not rendered | [Zed](../../docs/sources/zed.md) |
| Kimi Code | Local | 2026-10-03 | macOS | Activity bounds are inferred and partial when unrecognised wire operation types occur. | [Kimi Code](../../docs/sources/kimi-code.md) |
| DeepSeek Harness | Local | 2026-10-06 | macOS | measured on one machine against a developer preview (app 0.2.0-rc.2, session format 4); attachments are not archived yet | [DeepSeek Harness](../../docs/sources/deepseek-harness.md) |
| DeepSeek | Web | 2026-11-06 | extension 0.2.0; OS not recorded | an account switch is not yet guarded: the new account list ids can land in the old run scope (see issue #4) | [DeepSeek](../../docs/sources/web-deepseek.md) |

Only sources with a recorded end-to-end verification (a real session archived on a real machine, dated) no more than 90 days old are listed. A source that is supported but has no such record, is experimental, or whose recorded run has expired is not hidden: it is in the full list, with its own status.
