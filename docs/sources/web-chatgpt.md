<!-- BEGIN GENERATED -->
# chatgpt.com (web)

| Field | Value |
|---|---|
| Id | `chatgpt` |
| Surface | web |
| Origins | https://chatgpt.com, https://chat.openai.com |
| Channel | stable |
| Capture credibility | from-source |
| Status | verified end-to-end |
| Last verified end to end | 2026-12-24 (extension 0.2.0): live capture only, build 0.2.0+bmy1o72lg: a conversation opened in a logged-in tab was sealed and read back from the archive with an equal sha256; not a finished history backfill |

OS availability comes from the browser registration table, not from this row: see the browser grid in [the support tables](../support.md).
<!-- END GENERATED -->

## What it is

ChatGPT is OpenAI's web conversational interface, accessible at `https://chatgpt.com` and `https://chat.openai.com`. This page documents what the browser extension archives from it. The extension runs inside your logged-in browser session and observes the data traffic exchanged when you interact with the site; it never asks for or stores account credentials, and it does not automate actions on the page. Capture runs in the stable release channel, enabled by default in production builds.

## What we collect

The extension captures the conversation content route: HTTP GET requests to `/backend-api/conversation/<uuid>` that return a 2xx response. The response must satisfy the JSON shape gate by containing both the `mapping` dictionary (the conversation message tree) and the `current_node` pointer (the leaf of the active thread). The conversation UUID is parsed directly from the request path. WebSocket frames are explicitly ignored (`webSocketCapture: false`) because complete message state is delivered over HTTP GET. When you open a conversation, the page hook requests the complete message graph. The delivered capture bundle preserves that response whole: the detail body itself carries the conversation's title and its create and update timestamps alongside the node tree, so those travel with the capture rather than with a separate list request.

All ledgers of a platform in one install, and Dots, share one daily cap and one request pace. Each account has a history ledger of its own, created once the signed-in account is known and ChatGPT history is already being collected. A ledger of another account is left as it is and not run; the status report and coverage page show it as waiting for that account. The unscoped ledger of older builds keeps what it holds: the account's ledger does not take those conversations again, and starts listing only after that ledger has finished listing.

### Stopping on a limit or a changed interface

Everything the extension asks of the site on its own (history ledgers, lists, Dots, transcripts, its own extra page reads) obeys one stop per platform and install, kept across restarts. HTTP 429 stops it for the longer of `Retry-After` and 15 minutes, doubling with each one in a row up to 12 hours; HTTP 401 the same way. A human-check page, or HTML where data was due, stops it as "needs a person" and it is not tried again for at least 6 hours. Three failures in a row (5xx, transport error, 422, an unreadable shape, other refusals) stop it for 30 minutes, doubling up to 12 hours; then one request probes. 404, 409 and 410 about one thing do not count. One success clears the counters. The popup and the status report show the reason and the next try. What the page loads for you is still captured; a conversation ChatGPT loads only in part needs a request of the extension's own, which is not made while stopped. Pacing and this stop lower the risk that the site limits or flags your account; they cannot exclude it.

### Dots

**Experimental:** Dot support ships in the stable build. On 2026-12-24 one Dot was archived from the live site and read back from the archive with equal hashes; more than one Dot, the second list page, a reload during a walk and a later new message have not been tried live.

The extension also archives the account's Dots, whose main conversations are messaging rooms outside the conversation list. This is a job of its own on the backfill alarm: it needs the backfill switch, a reachable archive, an open ChatGPT tab and a known account, and does not depend on the history ledgers. Its message and transcript part reads four routes, all with GET: `/backend-api/tbo?limit=10&include_room_preview=true` (the Dots), `/backend-api/messaging/rooms/<room>` (who is in the room), `/backend-api/messaging/rooms/<room>/messages?limit=32[&before=<message>]` and `/backend-api/tbo/<dot>/voice/calls/<call>/transcript` (voice calls, below). It never posts, marks nothing read and opens no page. It counts against the platform's one daily cap and keeps the same gap between requests as the history ledgers; part of the cap is kept back for a Dot's new messages. HTTP 401 and 429 stop every request to ChatGPT (see *Stopping on a limit* above); a response it cannot prove is for this account pauses the Dot requests; other failures (403 included) pause only the Dot concerned. It shares a wake with the ChatGPT history fetch, and takes one of its own when history has nothing to run for ChatGPT.

Each room is one session, `chatgpt.dot-<room id>`. A delivery holds only the messages that are new or whose content changed, each with a revision number, so earlier versions stay. New messages are looked for hourly; the whole room is walked again weekly to find edits. A message absent from a later walk is not removed. The sender comes from the room members, because the site labels both sides `user`: a member carrying `aeon_id`, or else, in a room of two, the member that is not the Dot's owner. Names are never compared. When neither rule gives one answer the messages are still stored, with the sender marked `unknown` and the members listed beside them (URLs removed, account ids replaced by hashes). Identifying the sender later stores no message twice. The extension's status report carries a `chatgpt-dot` row (rooms walked to the start, rooms not yet, reason for a pause), and the popup shows the same line. Attachments keep file id, name and type, never a URL; Dot room files are archived as records of their own (below), while linked threads are not archived and are marked as gaps in the message. Attachments of ordinary conversations are still not archived. `chat-stasher` reads a room as one conversation, ordered by message timestamp (those without a readable one last). For each message it shows the current copy (the highest revision from each browser install, then the latest capture time among installs) and leaves a deleted message out; every copy stays in the archived shards.

#### Voice calls

A call shows in the room as a message with a call card; the card is stored as `[voice call]` with its duration. Once the card carries an end time, the extension asks for that call's transcript: newest unfetched calls first, at most three requests per run, under the same account check, request gap and daily cap. Each fetched version is one `chat-stasher/dot-call@1` delivery into the room's session: the call id, the card's message id, start (computed as end minus duration, and marked as computed), end, duration, outcome, the status the transcript route answered, a revision number and the entries in the source's order. An entry has an id, its position, the speaker (decided from the account id, as for messages), the text, the kinds of its attachments and a deletion time. No time is recorded per entry, because the site gives none. The status printed on the call card is stored but decides nothing.

Only `ready` is final. `partial`, `collecting`, HTTP 409 and 503 are asked again after 10 minutes, 1 hour, 6 hours, then daily for 14 days. `unavailable` and HTTP 404 are asked again daily for 3 days, then weekly for 4 weeks, after which the call is counted as "transcript not available on the site"; it is never counted as stored. A `ready` transcript is read once more after 24 hours, and a change is stored as a new revision beside the old one. HTTP 403 pauses transcripts only (a 403 that is a challenge page stops the platform, below). State written by an earlier build is walked once more to find the call cards, without storing old messages again. Call audio is not archived, so a transcript is all there is of what was said; a transcript the site does not give is named as not available. `chat-stasher` shows a call at the place of its card, with the transcript's entries in the source's order and no time per entry, and search finds their text. The popup and the status report (row `chatgpt-dot-calls`) count transcripts stored, waiting and not available.

#### Topics, scheduled tasks and room files

The extension stores a Dot's activity topics, its scheduled tasks and the files attached to room messages; call audio is not stored. Routes, all GET: `/backend-api/tbo/<dot>/activity/topics?limit=100[&cursor=]` (every 12 hours), `…/activity/topics/<topic>/items` (a topic never stored, or whose activity time, meaningful-update time or status moved, at most once a day; never-stored first), `/backend-api/tbo/<dot>/automations` (every 24 hours) and `/backend-api/messaging/rooms/<room>/files/<file>`. They are read only in a wake where messages and transcripts had nothing due, at most two requests per wake, outside the cap share held for new messages, and not while the platform has an unresolved fault. The items list and the task list have an unmeasured paging parameter: when the site says there is more, the first page is stored and the status says so. A file's answer holds a signed link; the page script downloads it from `https://*.oaiusercontent.com` only, without cookies, referrer or redirects, and the link is neither handed to the extension's worker nor stored. Files up to 8 MiB are stored; a larger one is recorded as too large, and one the site answers 404 for on three days as not available. A 403 pauses that kind only; a topic whose items answer 404 is left for 7 days. State written by an earlier build is walked once more to find the files. The status report carries a `chatgpt-dot-assets` row and the popup the same counts. Tested with synthetic bodies in the measured shapes; not yet run against the live site.

`chat-stasher` also reads `chat-stasher/dot-asset@1` records in a room's session: one topic, scheduled task or file per record. A topic shows its title, status, description and items in time order, and says when the item list is not complete. A scheduled task shows its title, status, schedule in words, time zone and prompt. Both are System entries at their creation time, at the end when none is recorded; search finds their text. A file shows at its message with name, type, size and the first 12 characters of its sha256. A file with no record reads as before; one that was too large or that the site did not give says so; one whose bytes do not match its recorded size and sha256 is shown as damaged and counted as unread. A file whose message is not in the archive is listed at the end. None of these counts as a message or moves the session's first and last time. The file's encoded bytes are not shown or indexed; the raw shards hold them.

## Coverage and completeness

The live capture leg observes conversations whenever they are loaded in an active browser tab while the extension is enabled. What it observes, it captures completely: the full branching message tree is archived. Conversations that were never visited while the extension was running are not captured by the live leg.

A historical backfill leg is implemented to systematically retrieve conversation history across your account: it enumerates main conversations, archived conversations, and per-project conversations using separate resumable cursors, requesting the conversation text for each. However, a completed historical backfill has not yet been observed in a live browser. Historical conversations can also be imported using official data exports once supported (see [the ChatGPT export page](import-chatgpt.md)). The live capture leg was last verified end to end on 2026-12-24 with extension 0.2.0 (build `bmy1o72lg`): one conversation, read back from the archive with an equal hash. That is live capture only, not a finished backfill.

## Quirks

ChatGPT stores conversations as an acyclic node graph (`mapping`) rather than a simple sequential list of turns. The normalizer derives the active conversation thread by walking from the root node to `current_node`.

Workspaces and accounts are isolated through request headers: outgoing API calls carry an account identifier in `request-header-chatgpt-account-id`, which the extension hashes using an irreversible HMAC fingerprint (`chatgpt:fp1:<hmac>`) to partition backfill ledgers without ever recording raw account strings. While the history backfill is switched on and a tab has not yet sent an account header, the account id is read from the signed-in session, and the request carries that same value. If the account cannot be established, backfill waits and tries again, and requests nothing meanwhile; if it is ambiguous, it does the same rather than risking cross-workspace data leakage.

If a response fails the shape check (for example, if `mapping` or `current_node` is missing), the capture is rejected and logged as a shape mismatch rather than recorded as an empty conversation.

## Known issues

A workspace switch in the browser is not yet dynamically pinned to the active run scope: switching workspaces during an active browser session can cause new workspace list IDs to be scheduled under the previous workspace's run scope (tracked in issue #4).

## How to check it yourself

Load the extension in a Chromium browser, log into `https://chatgpt.com`, and open a conversation. The extension popup indicator confirms that the content route fired. Run `chat-stasher read` on the staged session to inspect the rendered conversation turns, speakers (User and Assistant), and timestamps. Use `chat-stasher verify` to confirm checksum integrity between staged files and destination storage, and run `chat-stasher search --text "<query>"` after `chat-stasher index build` to verify full-text searchability.

## Changelog

2026-08-17 — conversation detail route (`/backend-api/conversation/`) and tree response shape (`mapping`, `current_node`) specified from source.
2026-09-24 — live acceptance: real conversations captured and archived end to end on a real machine by extension build 0.1.0.18 (commit e71eb33).
2026-10-02 — workspace-scoped backfill ledgers introduced with fingerprinted HMAC account leases and migration support.
2026-12-24 — Dots archived from their messaging rooms (tested with synthetic bodies in the measured shapes; not yet run against the live site). The list's cursor parameter and the sender rules are not yet confirmed against the live site.
2026-12-24 — live capture verified end to end (extension 0.2.0, build bmy1o72lg): one conversation and, with build bmy1s07d7, one Dot read back from the archive with equal hashes. Not a finished history backfill.
2026-12-24 — transcripts of a Dot's voice calls are archived (tested with synthetic bodies in the measured shapes; the extension has not yet fetched one from the live site).
2026-12-25 — a Dot's activity topics, scheduled tasks and room files are archived (tested with synthetic bodies in the measured shapes; the extension has not yet stored one from the live site).
2026-12-24 — one stop per platform for limits, refused logins, human checks and repeated failures (tested with a simulated clock and synthetic answers; not yet seen on the live site).
