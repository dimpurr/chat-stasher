# What it supports

<!-- RELEASE GATE: the per-install status report, marked "(next release)" in The browser extension, is merged after 0.5.0-rc.2, along with the dashboard page that reads it. Remove the mark when the release that carries it ships, or drop that sentence and the mark with it. -->

Every AI tool, chat site, browser, operating system and storage destination chat-stasher works with, and how sure we are about each one.

The four large tables below are **generated** from the registry that ships inside the CLI and from the extension's own platform list, by `scripts/gen-support-matrix.py`. They cannot drift from what the tool actually scans and registers. Do not edit them by hand: change the registry and regenerate. One page per source — what the tool collects from it, how complete that is, its quirks and known issues, and when it was last verified end to end — lives under [docs/sources/](sources/README.md); a comparison row in these tables is one line, and the page is the whole story.

## How to read the status

Two facts are kept apart on purpose: "we know where this tool keeps its sessions" and "a real session was archived end to end". A tool can change its storage in any release, so the first is never shown as the second.

| Status | Meaning |
|---|---|
| **verified end-to-end** | A real session was archived on a real machine. The date of that check is recorded in the **Last verified** column, never in the status itself; a status that names dates and routes (the DeepSeek web row) is a hand-written explanation of what the recorded run covered. |
| **supported** | The path or route has a source, and the scanner or extension acts on it. End to end is not claimed. |
| **experimental** | A web platform enabled in the development build of the extension only. |
| **uncertain (unverified)** | A path exists only as an unconfirmed claim. It is not scanned unless you point `[harness_roots]` at it. |
| **not supported** | No path could be established for this system. It is not scanned, and the scanner reports *unknown*, never "0 sessions". |

The **Confidence** column says where a tool's path came from:

| Confidence | Source of the path |
|---|---|
| `source-confirmed` | Read from the tool's own source code |
| `official-docs` | The tool's official documentation |
| `measured-locally` | Observed on a real machine |
| `community-claim-unverified` | Reported by others, not confirmed |
| `unascertained` | Not established |

The generated tables also carry three columns that no capture run fills in for you:

- **Last verified** is the date a real conversation of that tool or platform was archived end to end on a real machine, recorded by hand and only from dated public record: a commit message, a release note, or a document in this repository. A verification is recorded per tool or platform, never per operating system — the recorded run happened on a real machine, whatever the per-OS rows beside it say. A dash means no such run is recorded, which says nothing about whether the tool works: that is the Status column's question. A complete account sweep is a stronger claim than one archived conversation, and it is not made anywhere in these tables. The date also has a shelf life: a recorded run older than 90 days is shown as `needs re-check (DATE)`, and the generator starts failing its own check on the day a date crosses that threshold, so the marker always reaches the published tables.
- **Dev priority** (`high` / `normal` / `low`) is an editorial statement of where maintainer attention is. It is written by hand in the same data the tables are generated from, and it is not derived from anything the tool measures.
- **Known issue** is one short caveat you should know before relying on the row, with a pointer to where it is tracked: a public issue number, a commit hash, or a document in this repository.

If a tool keeps its sessions somewhere else on your machine, set its path under `[harness_roots]` ([config.md](config.md#harness_roots)). A path you set is always scanned, whatever the table says.

## Hermes Agent

The CLI scanner reads `~/.hermes/state.db` through a SQLite read-only
connection. SQLite resolves committed WAL records as part of that read, so the
scanner does not rely on copying only the main database file. Sessions and
messages are exported as source-shaped records, including inactive and
compacted messages. The `session_model_usage` rows are preserved separately as
session-level provider, model, token, and cost metadata; they are not assigned
to individual messages.

For older installations, `~/.hermes/sessions/*.json` and `*.jsonl` are also
scanned. Files with a native session ID already present in `state.db` are
deduplicated against the database session. SQLite schema mismatches and read
errors remain visible as scan uncertainty rather than an empty session list.
When you set the Hermes Agent root under
[`harness_roots`](config.md#harness_roots), that root is the whole source:
the `state.db` and the legacy compatibility paths above are not consulted
around it.

## Desktop apps

Claude Desktop's Cowork sessions are a second store of Claude Code, not the
CLI's store: the app gives each session a sandboxed home of its own in its
application-support tree, and the transcript inside is the same
`.claude/projects` file shape the CLI writes. That tree is scanned as a second
root of the same harness, measured on macOS. On Windows the location is
recorded but unmeasured, so it is rendered `not supported` and the harness's
combined count reports the measured CLI sessions as a marked lower bound
(`≥N`, the desktop root named as unverified); no Linux location is declared,
because the desktop app has no Linux build. See
[Claude Code](sources/claude-code.md).

Codex Desktop and the Codex CLI share one store: the desktop app drives the
same codex through its app-server, so its threads are the `~/.codex/sessions/`
rollouts the CLI writes — there is no separate desktop copy to add. Archiving
a thread in the app moves its rollout into `~/.codex/archived_sessions/`,
which is scanned as a second root of the same store, so an archived thread
stays in the count. See [Codex](sources/codex.md).

## The support matrix

<!-- support-matrix:full:start -->
### Local harnesses and agent platforms

| Harness | OS | Session path template | Format | Confidence | Status | Source |
|---|---|---|---|---|---|---|
| Claude Code (primary) | macOS | `~/.claude/projects/<sanitized-cwd>/<uuid>.jsonl` | jsonl | source-confirmed | verified end-to-end | https://code.claude.com/docs/en/claude-directory |
| Claude Code (primary) | Linux | `~/.claude/projects/<sanitized-cwd>/<session-uuid>.jsonl` | jsonl | official-docs | verified end-to-end | https://code.claude.com/docs/en/claude-directory |
| Claude Code (primary) | Windows | `%USERPROFILE%\.claude\projects\<sanitized-cwd>\<session-uuid>.jsonl` | jsonl | official-docs | verified end-to-end | https://code.claude.com/docs/en/claude-directory |
| Claude Code (claude-desktop-cowork) | macOS | `~/Library/Application Support/Claude/local-agent-mode-sessions/` | jsonl | measured-locally | supported | https://code.claude.com/docs/en/claude-directory |
| Claude Code (claude-desktop-cowork) | Linux | - | - | - | not supported | - |
| Claude Code (claude-desktop-cowork) | Windows | `%APPDATA%\Claude\local-agent-mode-sessions\` | jsonl | unascertained | not supported | https://code.claude.com/docs/en/claude-directory |
| OpenAI Codex CLI (primary) | macOS | `~/.codex/sessions/` | jsonl / jsonl.zst | source-confirmed | verified end-to-end | https://raw.githubusercontent.com/openai/codex/main/codex-rs/utils/home-dir/src/lib.rs |
| OpenAI Codex CLI (primary) | Linux | `$HOME/.codex/sessions/` | jsonl / jsonl.zst | source-confirmed | verified end-to-end | https://raw.githubusercontent.com/openai/codex/main/codex-rs/utils/home-dir/src/lib.rs |
| OpenAI Codex CLI (primary) | Windows | `%USERPROFILE%\.codex\sessions\` | jsonl / jsonl.zst | source-confirmed | verified end-to-end | https://raw.githubusercontent.com/openai/codex/main/codex-rs/utils/home-dir/src/lib.rs |
| OpenAI Codex CLI (codex-archived) | macOS | `~/.codex/archived_sessions/` | jsonl / jsonl.zst | measured-locally | supported | https://raw.githubusercontent.com/openai/codex/main/codex-rs/utils/home-dir/src/lib.rs |
| OpenAI Codex CLI (codex-archived) | Linux | `$HOME/.codex/archived_sessions/` | jsonl / jsonl.zst | source-confirmed | supported | https://raw.githubusercontent.com/openai/codex/main/codex-rs/utils/home-dir/src/lib.rs |
| OpenAI Codex CLI (codex-archived) | Windows | `%USERPROFILE%\.codex\archived_sessions\` | jsonl / jsonl.zst | source-confirmed | supported | https://raw.githubusercontent.com/openai/codex/main/codex-rs/utils/home-dir/src/lib.rs |
| Gemini CLI | macOS | `~/.gemini/tmp/<projectId>/chats/` | json / jsonl | source-confirmed | verified end-to-end | https://raw.githubusercontent.com/google-gemini/gemini-cli/main/packages/core/src/utils/paths.ts |
| Gemini CLI | Linux | `$HOME/.gemini/tmp/<projectId>/chats/` | json / jsonl | source-confirmed | verified end-to-end | https://raw.githubusercontent.com/google-gemini/gemini-cli/main/packages/core/src/utils/paths.ts |
| Gemini CLI | Windows | `%USERPROFILE%\.gemini\tmp\<projectId>\chats\` | json / jsonl | source-confirmed | verified end-to-end | https://raw.githubusercontent.com/google-gemini/gemini-cli/main/packages/core/src/utils/paths.ts |
| Google Antigravity (antigravity-cli) | macOS | `~/.gemini/antigravity-cli/brain/` | jsonl | measured-locally | verified end-to-end | - |
| Google Antigravity (antigravity-cli) | Linux | `$HOME/.gemini/antigravity-cli/brain/` | jsonl | unascertained | not supported | - |
| Google Antigravity (antigravity-cli) | Windows | `%USERPROFILE%\.gemini\antigravity-cli\brain\` | jsonl | unascertained | not supported | - |
| Google Antigravity (antigravity-ide) | macOS | `~/.gemini/antigravity-ide/brain/` | jsonl | measured-locally | verified end-to-end | - |
| Google Antigravity (antigravity-ide) | Linux | `$HOME/.gemini/antigravity-ide/brain/` | jsonl | unascertained | not supported | - |
| Google Antigravity (antigravity-ide) | Windows | `%USERPROFILE%\.gemini\antigravity-ide\brain\` | jsonl | unascertained | not supported | - |
| Google Antigravity (antigravity) | macOS | `~/.gemini/antigravity/brain/` | jsonl | measured-locally | verified end-to-end | - |
| Google Antigravity (antigravity) | Linux | `$HOME/.gemini/antigravity/brain/` | jsonl | unascertained | not supported | - |
| Google Antigravity (antigravity) | Windows | `%USERPROFILE%\.gemini\antigravity\brain\` | jsonl | unascertained | not supported | - |
| opencode | macOS | `$XDG_DATA_HOME/opencode/opencode.db` | sqlite | source-confirmed | verified end-to-end | https://raw.githubusercontent.com/anomalyco/opencode/v1.18.4/packages/core/src/database/database.ts |
| opencode | Linux | `$XDG_DATA_HOME/opencode/opencode.db` | sqlite | source-confirmed | verified end-to-end | https://raw.githubusercontent.com/anomalyco/opencode/v1.18.4/packages/core/src/database/database.ts |
| opencode | Windows | `$XDG_DATA_HOME/opencode/opencode.db` | sqlite | source-confirmed | verified end-to-end | https://raw.githubusercontent.com/anomalyco/opencode/v1.18.4/packages/core/src/database/database.ts |
| Kilo | macOS | `$XDG_DATA_HOME/kilo/kilo.db` | sqlite | measured-locally | supported | - |
| Kilo | Linux | `$XDG_DATA_HOME/kilo/kilo.db` | sqlite | unascertained | not supported | - |
| Kilo | Windows | `$XDG_DATA_HOME/kilo/kilo.db` | sqlite | unascertained | not supported | - |
| OpenClaw | macOS | `$HOME/.openclaw/agents` | sqlite | official-docs | supported | https://docs.openclaw.ai/concepts/session |
| OpenClaw | Linux | `$HOME/.openclaw/agents` | sqlite | official-docs | supported | https://docs.openclaw.ai/concepts/session |
| OpenClaw | Windows | `$HOME/.openclaw/agents` | sqlite | official-docs | supported | https://docs.openclaw.ai/concepts/session |
| Hermes Agent | macOS | `~/.hermes/state.db` | sqlite | official-docs | verified end-to-end | https://github.com/NousResearch/hermes-agent/blob/main/website/docs/user-guide/session-storage-recovery.md |
| Hermes Agent | Linux | `~/.hermes/state.db` | sqlite | official-docs | supported | https://github.com/NousResearch/hermes-agent/blob/main/website/docs/user-guide/session-storage-recovery.md |
| Hermes Agent | Windows | `~/.hermes/state.db` | sqlite | official-docs | supported | https://github.com/NousResearch/hermes-agent/blob/main/website/docs/user-guide/session-storage-recovery.md |
| Cursor | macOS | `~/Library/Application Support/Cursor/User/globalStorage/state.vscdb` | sqlite | measured-locally | verified end-to-end | https://raw.githubusercontent.com/cursor/cursor/main/README.md |
| Cursor | Linux | `$XDG_CONFIG_HOME/Cursor/User/globalStorage/state.vscdb` | sqlite | community-claim-unverified | verified end-to-end | https://raw.githubusercontent.com/cursor/cursor/main/README.md |
| Cursor | Windows | `%APPDATA%\Cursor\User\globalStorage\state.vscdb` | sqlite | community-claim-unverified | verified end-to-end | https://raw.githubusercontent.com/cursor/cursor/main/README.md |
| Grok Bot (desktop) | macOS | `~/Library/Application Support/Grok Bot/` | json | measured-locally | verified end-to-end | - |
| Grok Bot (desktop) | Linux | - | - | - | not supported | - |
| Grok Bot (desktop) | Windows | - | - | - | not supported | - |
| Grok (xAI CLI) | macOS | `~/.grok/sessions/session_search.sqlite` | sqlite | measured-locally | verified end-to-end | https://github.com/xai-org/grok-cli |
| Grok (xAI CLI) | Linux | `$HOME/.grok/sessions/session_search.sqlite` | sqlite | unascertained | not supported | https://github.com/xai-org/grok-cli |
| Grok (xAI CLI) | Windows | `%USERPROFILE%\.grok\sessions\session_search.sqlite` | sqlite | unascertained | not supported | https://github.com/xai-org/grok-cli |
| GitHub Copilot CLI | macOS | `~/.copilot/` | sqlite + jsonl | source-confirmed | verified end-to-end | https://raw.githubusercontent.com/github/copilot-cli/main/README.md |
| GitHub Copilot CLI | Linux | `~/.copilot/` | sqlite + jsonl | source-confirmed | supported | https://raw.githubusercontent.com/github/copilot-cli/main/README.md |
| GitHub Copilot CLI | Windows | `%USERPROFILE%\.copilot\` | sqlite + jsonl | source-confirmed | supported | https://raw.githubusercontent.com/github/copilot-cli/main/README.md |
| aider | macOS | `$CWD/.aider.chat.history.md` | md / markdown | source-confirmed | supported | https://raw.githubusercontent.com/Aider-AI/aider/main/aider/args.py |
| aider | Linux | `$CWD/.aider.chat.history.md` | md / markdown | source-confirmed | supported | https://raw.githubusercontent.com/Aider-AI/aider/main/aider/args.py |
| aider | Windows | `$CWD/.aider.chat.history.md` | md / markdown | source-confirmed | supported | https://raw.githubusercontent.com/Aider-AI/aider/main/aider/args.py |
| crush | macOS | `$CWD/.crush/crush.db` | sqlite | unascertained | not supported | https://raw.githubusercontent.com/charmbracelet/crush/main/internal/db/connect.go |
| crush | Linux | `$CWD/.crush/crush.db` | sqlite | unascertained | not supported | https://raw.githubusercontent.com/charmbracelet/crush/main/internal/db/connect.go |
| crush | Windows | `$CWD/.crush/crush.db` | sqlite | unascertained | not supported | https://raw.githubusercontent.com/charmbracelet/crush/main/internal/db/connect.go |
| Zed | macOS | `~/Library/Application Support/Zed/threads/threads.db` | sqlite | measured-locally | verified end-to-end | https://raw.githubusercontent.com/zed-industries/zed/main/crates/agent/src/db.rs |
| Zed | Linux | `$XDG_DATA_HOME/zed/threads/threads.db` | sqlite | source-confirmed | supported | https://raw.githubusercontent.com/zed-industries/zed/main/crates/agent/src/db.rs |
| Zed | Windows | `%LOCALAPPDATA%\Zed\threads\threads.db` | sqlite | source-confirmed | supported | https://raw.githubusercontent.com/zed-industries/zed/main/crates/agent/src/db.rs |
| Continue | macOS | `~/.continue/sessions/<id>.json + sessions.json` | json | source-confirmed | supported | https://raw.githubusercontent.com/continuedev/continue/main/core/util/paths.ts |
| Continue | Linux | `~/.continue/sessions/<id>.json + sessions.json` | json | source-confirmed | supported | https://raw.githubusercontent.com/continuedev/continue/main/core/util/paths.ts |
| Continue | Windows | `%USERPROFILE%\.continue\sessions\<id>.json + sessions.json` | json | source-confirmed | supported | https://raw.githubusercontent.com/continuedev/continue/main/core/util/paths.ts |
| Kimi Code | macOS | `~/.kimi-code/sessions/<workspaceId>/<sessionId>/agents/main/wire.jsonl` | jsonl | source-confirmed | verified end-to-end | - |
| Kimi Code | Linux | `$HOME/.kimi-code/sessions/<workspaceId>/<sessionId>/agents/main/wire.jsonl` | jsonl | unascertained | not supported | - |
| Kimi Code | Windows | `%USERPROFILE%\.kimi-code\sessions\<workspaceId>\<sessionId>\agents\main\wire.jsonl` | jsonl | unascertained | not supported | - |
| DeepSeek Harness | macOS | `~/.dsh/sessions/` | jsonl.zstd | measured-locally | verified end-to-end | https://github.com/deepseek-ai/deepseek-harness |
| DeepSeek Harness | Linux | `$HOME/.dsh/sessions/` | jsonl.zstd | unascertained | not supported | https://github.com/deepseek-ai/deepseek-harness |
| DeepSeek Harness | Windows | `%USERPROFILE%\.dsh\sessions\` | jsonl.zstd | unascertained | not supported | https://github.com/deepseek-ai/deepseek-harness |
| Codebuff / Freebuff (codebuff) | macOS | `~/.config/manicode/` | json | source-confirmed | supported | - |
| Codebuff / Freebuff (codebuff) | Linux | `$HOME/.config/manicode/` | json | unascertained | not supported | - |
| Codebuff / Freebuff (codebuff) | Windows | `%USERPROFILE%\.config\manicode\` | json | unascertained | not supported | - |
| Codebuff / Freebuff (codebuff-dev) | macOS | `~/.config/manicode-dev/` | json | source-confirmed | supported | - |
| Codebuff / Freebuff (codebuff-dev) | Linux | `$HOME/.config/manicode-dev/` | json | unascertained | not supported | - |
| Codebuff / Freebuff (codebuff-dev) | Windows | `%USERPROFILE%\.config\manicode-dev\` | json | unascertained | not supported | - |
| Codebuff / Freebuff (codebuff-staging) | macOS | `~/.config/manicode-staging/` | json | source-confirmed | supported | - |
| Codebuff / Freebuff (codebuff-staging) | Linux | `$HOME/.config/manicode-staging/` | json | unascertained | not supported | - |
| Codebuff / Freebuff (codebuff-staging) | Windows | `%USERPROFILE%\.config\manicode-staging\` | json | unascertained | not supported | - |
| WorkBuddy | macOS | `~/.workbuddy/projects/` | jsonl | measured-locally | supported | - |
| WorkBuddy | Linux | `$HOME/.workbuddy/projects/` | jsonl | unascertained | not supported | - |
| WorkBuddy | Windows | `%USERPROFILE%\.workbuddy\projects\` | jsonl | unascertained | not supported | - |
| CodeBuddy | macOS | `~/.codebuddy/projects/` | jsonl | measured-locally | supported | - |
| CodeBuddy | Linux | `$HOME/.codebuddy/projects/` | jsonl | unascertained | not supported | - |
| CodeBuddy | Windows | `%USERPROFILE%\.codebuddy\projects\` | jsonl | unascertained | not supported | - |

### Web AI chats (browser extension)

| Platform | Origins | Channel | Capture credibility | Status |
|---|---|---|---|---|
| DeepSeek | https://chat.deepseek.com | stable | from-source | verified end-to-end |
| Perplexity | https://www.perplexity.ai | experimental | from-source | experimental |
| ChatGPT | https://chatgpt.com, https://chat.openai.com | stable | from-source | verified end-to-end |
| Gemini | https://gemini.google.com | stable | from-source | verified end-to-end |
| Claude | https://claude.ai | stable | from-source | verified end-to-end |
| Kimi | https://www.kimi.com | experimental | from-source | experimental |
| Grok | https://grok.com | stable | from-source | verified end-to-end |

### Last verified, dev priority and known issues

| Surface | Tool or platform | Last verified | Dev priority | Known issue |
|---|---|---|---|---|
| Local | Claude Code | needs re-check (2026-09-25) | high | on Windows the long-path directory hash is case-sensitive, so sessions can seem to disappear; the drive-letter and backslash sanitization of short paths is still unmeasured |
| Local | OpenAI Codex CLI | needs re-check (2026-09-25) | normal | - |
| Local | Gemini CLI | needs re-check (2026-09-25) | normal | the tool's own 30-day cleanup can delete chats in the source before a first archive runs; archive often |
| Local | Google Antigravity | needs re-check (2026-10-03) | normal | - |
| Local | opencode | needs re-check (2026-09-25) | normal | incremental per-record writes ship 2026-10-23; the one-day real-session write-amplification gate is still pending |
| Local | Kilo | - | normal | - |
| Agent platform | OpenClaw | - | normal | Cold transcript matching rules are documented in docs-dev/openclaw-scanner.md. |
| Agent platform | Hermes Agent | 2026-10-06 | normal | - |
| Local | Cursor | needs re-check (2026-09-25) | normal | - |
| Agent platform | Grok Bot (desktop) | 2026-10-13 | low | local transcript replicas are partial and can contain sequence gaps; the archive does not claim completeness |
| Local | Grok (xAI CLI) | needs re-check (2026-10-03) | low | the session_docs row preserves plain text and title but not speaker roles, turn boundaries, or per-message timestamps; the reader labels the speaker unknown and uses the session update time |
| Local | GitHub Copilot CLI | 2026-10-06 | low | reader exports session-store.db (sessions+turns) per session; the reader has not been exercised against a real store (its schema comes from the v1.0.80 build artifacts, and the 2026-10-06 end-to-end run predates it), so conversation time is not claimed, and the per-session events.jsonl below session-state/ (turn-level cwd, event timestamps) is not read because its on-disk layout is unmeasured |
| Local | aider | - | low | no reader extractor yet: archived sessions render as raw view only (git 41db2bf) |
| Local | crush | - | low | not collected: crush.db is a WAL-mode SQLite database and this build has no reader for its schema, so a raw file copy would not be a consistent snapshot (W1064) |
| Local | Zed | needs re-check (2026-10-03) | low | image payloads, tool result contents, compaction summaries, per-message timestamps, and unrecognized content remain available in the raw archive and are not rendered |
| Local | Continue | - | low | no reader extractor yet: archived sessions render as raw view only (git 41db2bf) |
| Local | Kimi Code | needs re-check (2026-10-03) | normal | Activity bounds are inferred and partial when unrecognised wire operation types occur. |
| Local | DeepSeek Harness | 2026-10-06 | normal | measured on one machine against a developer preview (app 0.2.0-rc.2, session format 4); attachments are not archived yet |
| Local | Codebuff / Freebuff | - | normal | attachment bytes are not archived and per-message times stay unknown; sessions render through the reader, attachments stay in the raw transcript only |
| Agent platform | WorkBuddy | - | normal | no official transcript schema exists, only third-party reverse-engineering; every read censuses the top-level event types and a new or vanished type is named as drift, never silently folded away |
| Agent platform | CodeBuddy | - | normal | the transcript event core is shared with the WorkBuddy desktop app and read by that same reader, so the no-official-schema caveat is shared too: every read censuses the top-level event types, and version drift between the two surfaces' builds is named as census drift, never silently folded away |
| Web | DeepSeek | 2026-12-24 | normal | an account switch is not yet guarded: the new account list ids can land in the old run scope (see issue #4) |
| Web | Perplexity | - | low | an account switch is not yet guarded: the new account list ids can land in the old run scope (see issue #4) |
| Web | ChatGPT | 2026-12-24 | high | a workspace switch is not yet pinned to the run scope: the new workspace list ids can land in the old scope (see issue #4) |
| Web | Gemini | 2026-12-24 | normal | a conversation needing more than 20 detail pages is refused and not archived in part (see docs-dev/privacy.md); an account switch is not yet guarded: the new account list ids can land in the old run scope (see issue #4) |
| Web | Claude | 2026-12-24 | normal | two accounts inside one organization are not yet distinguished by the organization check (see issue #4) |
| Web | Kimi | - | low | an account switch is not yet guarded: the new account list ids can land in the old run scope (see issue #4) |
| Web | Grok | 2026-12-24 | normal | the body endpoint is not paged; whether a long conversation comes back complete is unverified (see docs-dev/threat-model.md); an account switch is not yet guarded: the new account list ids can land in the old run scope (see issue #4) |

### Browsers (native messaging host registration)

| Browser | OS | Status | Source |
|---|---|---|---|
| Chrome | macOS | supported | https://developer.chrome.com/docs/extensions/develop/concepts/native-messaging |
| Chrome | Linux | supported | https://developer.chrome.com/docs/extensions/develop/concepts/native-messaging |
| Chrome | Windows | supported | https://developer.chrome.com/docs/extensions/develop/concepts/native-messaging |
| Chromium | macOS | supported | https://chromium.googlesource.com/chromium/src/+/HEAD/docs/user_data_dir.md |
| Chromium | Linux | supported | https://chromium.googlesource.com/chromium/src/+/HEAD/docs/user_data_dir.md |
| Chromium | Windows | supported | https://chromium.googlesource.com/chromium/src/+/ad587c3edba02a0c746651f6963e1b6e3763f1f7/chrome/browser/extensions/api/messaging/native_process_launcher_win.cc |
| Edge | macOS | supported | https://learn.microsoft.com/en-us/microsoft-edge/extensions/developer-guide/native-messaging |
| Edge | Linux | supported | https://learn.microsoft.com/en-us/microsoft-edge/extensions/developer-guide/native-messaging |
| Edge | Windows | supported | https://learn.microsoft.com/en-us/microsoft-edge/extensions/developer-guide/native-messaging |
| Brave | macOS | supported | https://github.com/gopasspw/gopass-jsonapi/blob/db70c6919e598d08190c9acfe1993a5c969156e8/internal/jsonapi/manifest/setup_windows.go |
| Brave | Linux | supported | https://github.com/gopasspw/gopass-jsonapi/blob/db70c6919e598d08190c9acfe1993a5c969156e8/internal/jsonapi/manifest/setup_windows.go |
| Brave | Windows | supported | https://github.com/gopasspw/gopass-jsonapi/blob/db70c6919e598d08190c9acfe1993a5c969156e8/internal/jsonapi/manifest/setup_windows.go |
| Arc | macOS | supported | https://github.com/keepassxreboot/keepassxc-browser/issues/1793 |
| Arc | Linux | no native build | https://arc.net/download |
| Arc | Windows | supported | - |
| Chrome Beta | macOS | unverified | https://chromium.googlesource.com/chromium/src/+/HEAD/docs/user_data_dir.md |
| Chrome Beta | Linux | unverified | https://chromium.googlesource.com/chromium/src/+/HEAD/docs/user_data_dir.md |
| Chrome Beta | Windows | unverified | https://chromium.googlesource.com/chromium/src/+/ad587c3edba02a0c746651f6963e1b6e3763f1f7/chrome/browser/extensions/api/messaging/native_process_launcher_win.cc |
| Chrome Canary | macOS | unverified | https://chromium.googlesource.com/chromium/src/+/HEAD/docs/user_data_dir.md |
| Chrome Canary | Linux | unverified | https://chromium.googlesource.com/chromium/src/+/HEAD/docs/user_data_dir.md |
| Chrome Canary | Windows | unverified | https://chromium.googlesource.com/chromium/src/+/ad587c3edba02a0c746651f6963e1b6e3763f1f7/chrome/browser/extensions/api/messaging/native_process_launcher_win.cc |
| Opera | macOS | unverified | https://forums.opera.com/topic/15735/porting-extension-from-chrome-macos-native-messaging |
| Opera | Linux | unverified | https://forums.opera.com/topic/15735/porting-extension-from-chrome-macos-native-messaging |
| Opera | Windows | unverified | https://forums.opera.com/topic/15735/porting-extension-from-chrome-macos-native-messaging |
| Vivaldi | macOS | unverified | https://github.com/vergenzt/TabFS/blob/master/install.sh |
| Vivaldi | Linux | unverified | https://github.com/vergenzt/TabFS/blob/master/install.sh |
| Vivaldi | Windows | unverified | https://github.com/vergenzt/TabFS/blob/master/install.sh |
| Firefox | macOS | supported | https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Native_messaging |
| Firefox | Linux | supported | https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Native_messaging |
| Firefox | Windows | supported | https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Native_messaging |

`supported` means the path or route has a source and the scanner/extension will act on it; `verified end-to-end` additionally means a real session was archived on a real machine and the date is recorded. `unascertained` cells are not scanned and are rendered as `not supported`.

`Last verified` is the date a recorded run archived a real conversation end to end on a real machine; - means no run is recorded, and a date older than 90 days is shown as `needs re-check (DATE)`. Both `Dev priority` (`high` / `normal` / `low`, an editorial statement of where maintainer attention is) and `Known issue` (one short caveat, with a pointer to where it is tracked) are written by hand in the registry and the extension's platform table, which is why a change to them re-derives these tables too.

`supported` is the promised tier: the discovery path, and on Windows the registry key, is documented and `install-native-host` registers it. `unverified` is the best-effort tier: registration is attempted and reported, never promised. `no native build` means the browser itself ships no build for that OS, so there is nothing to register. Firefox is carried as supported outside these Chromium-family tiers, on paths from Mozilla's own documentation. One registration serves every profile of a browser on a machine; the extension itself still needs loading once per profile.
<!-- support-matrix:full:end -->

## Operating systems (the CLI)

| System | Prebuilt binary | Install script | Hourly timer |
|---|---|---|---|
| macOS, Apple Silicon and Intel | Yes | Yes | launchd (`schedule install`) |
| Linux, x86-64 and arm64 | From 0.5.0: statically linked, any distribution | Yes, from 0.5.0 | systemd user timer (`schedule install --format systemd`) |
| Windows, x86-64 | From 0.5.0: `chat-stasher-windows-x86_64.exe` | No: download the file | None built in (`schedule` refuses with exit 2). Use Task Scheduler. |

From 0.5.0, `npm install -g chat-stasher` and `cargo install chat-stasher` also work. Before that, Linux and Windows build from source. See [install.md](install.md).

Most Linux and Windows tool paths come from each tool's source code or documentation, and have not yet been archived end to end on those systems.

## Destinations

| Destination | Status |
|---|---|
| Cloudflare R2 (`opendal:s3`) | Verified end to end (2026-09) |
| SFTP (`opendal:sftp`), for example a Hetzner Storage Box | In daily use on three machines |
| A local folder or disk | Supported |
| Other S3-compatible services (`opendal:s3`) | Same options as R2. Not tested. |
| A rustic REST server (`rest:…`) | Accepted by the config. Not verified. |

Setup for each is in [destinations.md](destinations.md).

## The browser extension

There is no such thing as "the extension". A real setup is several machines, each with several browsers, each with several profiles, and an extension lives in exactly one profile.

- **Where it runs:** the browsers in the table above. The **host** registration is per machine and covers every profile of each browser. The **extension** itself is loaded once per profile, so **install it in every profile you chat in**: a copy in one profile captures nothing in another, and each copy keeps its own queue and its own backfill progress. A profile you never open neither captures nor backfills.
- **What is shared, and what is not:** every install on this machine delivers into the **same stage**, under the same machine partition. What is not shared is a count: two profiles signed in to the same account may capture the same conversation, so the archive counts distinct conversations and raw copies separately, and never adds the per-install numbers together. One registration serves every profile; the extension itself does not.
- **How it is installed:** from each release's `chat-stasher-extension-X.Y.Z.zip`, with **Load unpacked**. It is not in any extension store yet. [install.md → The browser extension](install.md#the-browser-extension) has the steps.
- **Past conversations (backfill):** opt-in per platform, and not yet verified end to end on any platform. Each install reports for itself (next release), so what one is still working through is never reported as what another has finished.

## Not supported yet

- **Restoring into a tool.** Sessions come out with `read`, `export` and the dashboard. Nothing writes them back into a tool's own folder.
- **Deleting a conversation from an archive.** The archive is append-only by design.
- **Extension stores.** The extension is loaded from a zip.
- **A built-in timer on Windows.**
