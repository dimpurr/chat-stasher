# Threat model

This document is organised around one question: **who can see your conversation
content, and who cannot?** It is not a list of things we are good at.

Every mechanical claim below cites a file and line in this repository. Where we
could not establish something, the row says so in one of three distinct ways,
and the difference matters:

- **Not found** — we looked in this repository and the thing is not there.
- **Not investigated** — we did not do the work; the answer is unknown to us.
- **Does not exist** — we are asserting it is absent, with a citation.

We have not run an adversarial security assessment against this project. "We
have not attacked this" is never written below as "this attack does not work".

Line numbers were checked against the code in this checkout. They drift as the
code changes; if a citation no longer lands where this document says it does,
trust the code and treat the sentence as unverified.

## How the data moves

Understanding the roles below requires knowing the path the content takes.

1. A browser extension hooks `fetch` on a fixed list of chat origins and keeps
   the raw response text (`apps/extension/lib/contract.ts:305-373`, `:944-979`;
   the `fetch` wrap at `apps/extension/lib/page-hook.ts:892-941`, the
   `response.clone().text()` read at `:892`, and the capture decision at
   `:452-532`).
2. The extension writes that text, as a JSON bundle, into its **own IndexedDB
   outbox** inside your browser profile — before attempting any delivery, so a
   service worker killed mid-flight cannot lose it without a trace
   (`apps/extension/lib/outbox.ts:404-482`;
   `apps/extension/entrypoints/background.ts:434-451`).
3. The extension delivers the bundle to a **Native Messaging host** — the
   `chat-stasher` binary you registered with
   `chat-stasher install-native-host --stage <path>` — over
   `runtime.sendNativeMessage`. The host seals it into that stage as a *sealed
   shard*, through the same code path `ingest` uses
   (`apps/extension/lib/native-host.ts:770-820`;
   `crates/chat-stasher/src/nativehost.rs:3034-3045`). The bundle leaves the
   outbox **only** on a matching `ack`
   (`apps/extension/lib/native-host.ts:1148-1157`). Separately, the CLI reads
   local coding-harness session stores (`collect`, `status`) and can take bundles
   from a directory by hand (`ingest --inbox`)
   (`crates/chat-stasher/src/main.rs:1103-1211`).
4. `push` writes the stage into a rustic repository — encrypted — at a
   destination you configure, local or remote
   (`crates/chat-stasher/src/main.rs:533-570`).

Steps 1–3 are plaintext on your own machine. Step 4 is the only encrypted
boundary. Two steps can involve a network: step 4, and an **API pull** —
`chat-stasher pull letta`, or the `[pull.letta]` producer a scheduled
`run-once` pass reads before its collect step — which talks, over HTTPS, to
the API you name the account on (`crates/chat-stasher/src/letta.rs:236-246`,
and see [API pull](../docs/pull.md)). Both reach only destinations and
providers you configure yourself.

## Who can see what

### Us — the project authors

| | |
|---|---|
| **Can see** | Nothing. |
| **Cannot see** | Your conversation content, your session ids, your account identity, your destination address, whether you run this at all. |
| **Evidence** | The repository contains no project-operated endpoint. The CLI's network capabilities are exactly two, both user-configured: the rustic/opendal backend you point `push` at (`crates/chat-stasher/Cargo.toml:31-32`; `crates/chat-stasher/src/config.rs:122-127,223-232`), and the declared Letta API a `pull letta` command or a `[pull.letta]` scheduled pass reads (`crates/chat-stasher/src/letta.rs:236-246`). The extension's only outbound HTTP port defaults to a function that refuses to send (`apps/extension/lib/backfill/engine.ts:179-182`), and when it is wired every request goes through `checkBackfillRequest`, which refuses anything that is not same-origin, not in the platform table, not on a platform with a backfill plan, not one of that plan's exact paths (a plan may name three: the list, the body, and a body's optional second step), or not carrying a permitted method (`apps/extension/lib/backfill/tab-port.ts:447-473,486-497`). Its one other process boundary is `runtime.sendNativeMessage` to the pinned host name (`apps/extension/lib/native-host.ts:33`, `:747-754`), which is a local pipe to a binary on your machine, not a network call. The extension declares no host permissions and no telemetry endpoint (`apps/extension/wxt.config.ts:125`). |

**Why this is worth stating precisely:** this is not a promise we are keeping.
It is a property of there being no such link in the code. We could not read your
conversations if we wanted to, because there is no component of this project
that we operate. If you compile from source, you can check this yourself with
the citations above — you do not have to trust the sentence.

The corresponding honest limit: this says nothing about a *future* version, a
build you did not compile yourself, or a dependency (see
[Supply chain](#supply-chain-not-defended)).

### The provider of your destination (Storage Box, S3, SFTP host, …)

| | |
|---|---|
| **Can see** | That encrypted objects exist; their **sizes**; their **timestamps**; how many there are and how that changes over time. From the SFTP/SSH case specifically, also your source IP and connection times, as with any SSH server. Your account with them, obviously. |
| **Cannot see** | Conversation text, session ids, platform names, which harness a session came from — all of it is inside the encrypted rustic repository. |
| **Evidence** | Content is written through `rustic_core` into a repository whose master key never leaves your machine (`crates/chat-stasher/src/store.rs:379-622,3355-3357,3397-3407`). The backend is `rustic_backend` with the opendal feature and the options you supply (`crates/chat-stasher/Cargo.toml:31-32`; `crates/chat-stasher/src/config.rs:223-232`). SSH connection handling: `crates/chat-stasher/src/reap.rs:1-26`. |

**This is a real metadata leak and we are stating it plainly.** A destination
provider learns your **backup rhythm and volume**: how often you archive, how
much you produced each time, and therefore roughly when you were and were not
having conversations. If you archive on a schedule, the schedule itself is
visible to them as a pattern of writes. If you archive manually, the write
times are a usage log.

We do not pad object sizes, batch on a fixed cadence, or add cover traffic. If
your threat model includes "the storage provider must not learn when I use an
LLM", **this tool does not solve that**, and a local-only destination is the
answer.

### Other programs running on your machine, as you

**This is the row most easily overlooked, and it is the widest one.**

| | |
|---|---|
| **Can see** | The captured conversations **in plaintext**, in the extension's outbox inside your browser profile; the master key that opens your entire archive; the staged shards before they are pushed; any directory you exported to; your config, including your destination address. |
| **Cannot see** | Nothing meaningful is withheld from a process running as your user. |

Concretely, five separate plaintext exposures:

1. **The outbox window, before delivery.** The extension writes each captured
   session as an ordinary, unencrypted record into its outbox IndexedDB
   database, inside your browser profile
   (`apps/extension/lib/outbox.ts:110-127`, `:404-482`). The record's `raw.text`
   field is the raw response body — the conversation itself
   (`apps/extension/entrypoints/background.ts:287-290`). It sits there,
   readable by anything running as you, until the host answers a matching `ack`
   and the record is deleted (`apps/extension/lib/outbox.ts:485-500`). **We do
   not encrypt it, we do not restrict its permissions, and we do not shorten
   that window.** How long it is depends on how often the host is reachable; if
   it never is, the plaintext stays indefinitely. A second plaintext copy of a
   capture exists if you press the popup's export button, which writes the same
   bodies into an ordinary download file
   (`apps/extension/lib/outbox.ts:633-666`). (An **archived** session can also be
   written out decrypted, by `export --out` — that is exposure 5, below.)

2. **The master key file.** It is written as plaintext JSON. On Unix it is
   created `0600` — the mode is set when the file is created, not afterwards —
   inside a parent directory tightened to `0700`
   (`crates/chat-stasher/src/store.rs:3396-3406`, `:3440-3466`); on platforms without Unix
   modes it inherits whatever the filesystem gives it. That keeps it away from
   *other* users, not from you: any process running as you can read it and,
   combined with access to your destination, decrypt the entire archive.

3. **The stage directory.** Sealed shards are ordinary files on disk before
   `push` encrypts them into the repository
   (`crates/chat-stasher/src/main.rs:533-537`).

4. **The download-history entry for an export file.** If you press the popup's
   export button, the browser records an ordinary download whose file name is
   `chat-stasher-export-<UTC>-<install-short-id>-<nonce>.jsonl`
   (`apps/extension/lib/outbox.ts:585-623`). The name's install segment is a
   short id for this browser profile — metadata of the same kind as the one
   the bundle carries — and the nonce says nothing but "this export".
   That is metadata, not content — it says an export happened and when, not
   which conversations were in it — and it may be synced by your browser to your
   browser vendor. **We have not investigated** whether any particular browser
   syncs download history by default.

5. **A directory you exported to.** `chat-stasher export --out <dir>` writes the
   archived sessions it selected back out **decrypted**, one file per session,
   into a directory you name (`crates/chat-stasher/src/main.rs:945-1049`). Unlike
   the stage, nothing here is sealed and nothing moves it on: the files stay
   exactly as written until you delete them, and the command keeps no record of
   where they went. Name a directory you would be willing to lose, and delete it
   yourself when you are done. `--turns user` and `--trim-to-window` write less,
   but what they write is still plaintext.

**We do not defend against a hostile process running as your user.** On a
single-user desktop this is the normal situation and the exposure is
proportionate; on a shared machine, or a machine running untrusted software as
your user, it is the dominant risk in this document.

### The local dashboard (`chat-stasher ui`)

| | |
|---|---|
| **Can see** | Any program running as you can connect to the dashboard's port, because it listens on `127.0.0.1` (`crates/chat-stasher/src/view.rs:239-241`). Loopback is not a security boundary. |
| **Cannot see** | Anything, without the random token printed in the URL at launch. Every accepted GET route checks it with a constant-time comparison, and any method other than GET is refused (`crates/chat-stasher/src/view.rs:343-376`, `:246`). |

**Who can start it.** There are two ways, and both end in the same
loopback-only, token-gated server:

- You run `chat-stasher ui` yourself, by hand.
- **The pinned extension can ask the native host to start it**
  (`open_dashboard`, `contracts/nativehost-protocol.md` §6.5). The host is a
  Native Messaging host, so the browser starts it only for an extension whose id
  is in the host manifest that `chat-stasher install-native-host` wrote;
  `crates/chat-stasher/src/nativehost.rs` refuses every other origin
  (`crates/chat-stasher/src/nativehost.rs:3990-4024`). The extension therefore cannot be *any* extension you happen to
  have installed — it has to be this one, with the pinned id, on a manifest you
  registered yourself.

What that new path does and does not change:

- **It does not widen who can reach the dashboard.** The socket is still bound to
  `127.0.0.1` with an OS-assigned port, and the token is still generated from the
  OS CSPRNG at launch (`crates/chat-stasher/src/view.rs:204-216`, `:224-238`).
  The host starts the same binary with the same config
  (`dashboard_argv`), so a dashboard opened from the popup is the same object as
  one you typed.
- **It hands the token to one more local party: this extension.** The URL is
  returned in the `open_dashboard` response and is not logged, not written to
  disk and not printed by the host
  (`crates/chat-stasher/src/nativehost.rs`). The extension opens it in a tab
  (`apps/extension/entrypoints/popup/main.ts`) only after checking it is
  `http://127.0.0.1:<port>/?token=<64 hex>`
  (`apps/extension/lib/native-host.ts`). Anything else — a `nack`, a timeout, a
  missing host, a URL that is not loopback — opens nothing.
- **The destination is never chosen by the extension.** There is no default
  destination (ADR-013), and the message is parameterless, so the dashboard opens
  the destination named by `[native_host] destination` in your config or not at
  all. An extension cannot point the dashboard at a repository, a key file or a
  flag of its choosing.
- 🔴 **The token's lifetime is now less predictable to you.** A dashboard you
  started by hand is one you can see in a terminal. One started from the popup
  exists because you clicked a button, runs until its idle timeout
  (`chat-stasher ui --help`), and each click starts a **new** dashboard — the
  host cannot tell whether one is already running, because it is a
  one-process-per-request host with no state and the token is per-launch and
  never persisted. Closing the tab does not stop the process; its idle timeout
  does.

Two things worth stating plainly:

- **Opening a conversation is a GET request that fetches and decrypts it** (`crates/chat-stasher/src/ui/sessions.rs:55`). That is acceptable only because the per-launch token is the one gate: there is no separate CSRF token and no Origin check. Treat the printed URL as a secret for as long as the process runs. A dashboard started from the popup prints nothing: its URL exists in the extension, in the tab, and nowhere else.
- **Whether the macOS application firewall prompts for a server bound only to `127.0.0.1` is documented, not verified.** Apple's firewall documentation describes protection against connections from other computers and does not mention loopback either way; third-party documentation states that the application firewall does not filter loopback. We have not observed the behaviour on a machine with the firewall turned on.

### Someone with physical access to your machine, or your stolen disk

| | |
|---|---|
| **Can see** | Everything the previous row lists, if the disk is not encrypted or is unlocked: the plaintext outbox records in your browser profile, the key file, the stage, the config. With the key file *and* the repository, they can read the entire archive. |
| **Cannot see** | The repository contents alone, *without* the key file — a stolen remote-destination copy is encrypted (`crates/chat-stasher/src/store.rs:379-622`). |
| **Evidence** | No at-rest protection is implemented by this project beyond the rustic repository itself; see the key-file citations above. |

The practical consequence: **full-disk encryption is doing the work here, not
this tool.** If your laptop disk is unencrypted, the archive's encryption buys
you protection against the *storage provider*, not against the person holding
your laptop, because the key sits next to the config.

We have not implemented, and do not currently plan for phase one: OS keychain
storage for the key, or passphrase-wrapping of the key file.

### The chat platforms (ChatGPT, DeepSeek, Perplexity, Gemini, Claude, Kimi, Grok)

| | |
|---|---|
| **Can see** | Your conversations — they always could; they host them. Additionally, the extension's capture is indistinguishable from your own browsing, because it reads responses to requests **made in your already-logged-in session**. |
| **Cannot see** | That the capture happened, as far as we know — but see the caveat below. |
| **Evidence** | The hook wraps `fetch` in the page's own world — `window.fetch` is replaced by the wrapper defined at `apps/extension/lib/page-hook.ts:892-941` — and reads a clone of responses the page already requested (`apps/extension/lib/page-hook.ts:892`; `apps/extension/entrypoints/dw-fetch-main.content.ts:13-15`). On claude.ai's newer interface the extension requests the open conversation itself (`apps/extension/lib/claude-live.ts:9-19`). Backfill, when enabled, issues additional requests to the same origin (`apps/extension/lib/backfill/engine.ts:2272-2281`, `:3139-3143`). |

**Caveat, stated honestly, and one measurement this document owes the reader:**
the "cannot see that the capture happened" line above is about what the platform
observes, and it presumes a capture happened. On 2026-09-19, in a real browser
with the extension loaded, live capture on **Gemini** and **Kimi** did **not**
happen: the `gemini.google.com/app/<id>` tab still had the browser's own
`window.fetch` and `XMLHttpRequest.prototype.open`, and the `www.kimi.com/chat/<id>`
page's own messages request was answered 200 with a `{messages}` body and
produced no capture. One cause is fixed on this branch (a same-origin **subframe**
of a supported origin was never injected into — `allFrames` was off — so a
request made from one never reached the hook); the other is that a document
existing **before** the extension was loaded or updated is not re-injected into
by Chrome without host permissions this extension does not request, and is fixed
only by reloading the tab. Which one a given tab is cannot be told from outside
it, and the cause is still under investigation. This is stated here because the
opposite reading — "capture works on all seven, so the platforms see nothing
distinctive" — would be a claim about a channel that, on those two, was not
running. `e2e/frame-capture.spec.ts` is the reproduction of the first cause.

**Caveat, stated honestly:** on every platform except ChatGPT, Gemini and
claude.ai's newer interface the passive hook adds no traffic, so there is nothing distinctive for the platform to
observe from it. **On Gemini it does add traffic:** when a conversation is
opened, the extension fetches it from its first page and follows the paging token
to the end, through the same allowlisted channel the backfill leg uses
(`apps/extension/lib/gemini-capture.ts:150-238`). That is one request for the
first page — a repeat of the one the page just made — plus one per remaining
page, spaced 1-3 seconds apart. The repeat is deliberate: the response the page
produced may be any page of the conversation, because the page asks for older
turns as you scroll, and a copy anchored anywhere but page 1 could look complete
while holding only the oldest turns. **On ChatGPT it does add traffic:** when you move between conversations
in the page, ChatGPT loads only a recent slice, and the extension requests the
full conversation itself, with the access token it reads from the same origin's
`/api/auth/session` (`apps/extension/lib/page-hook.ts:869-878` — the paged
window the hook notices and refuses to archive;
`apps/extension/entrypoints/dw-bridge.content.ts:357-361,742-771` — the seen
conversation triggers the extra request;
`apps/extension/lib/platform-auth.ts:48,108-124` — the session-token read;
`:136-148` — the in-memory cache and bearer header). The full-conversation
request is made at most once per 15 seconds per conversation
(`apps/extension/lib/platform-auth.ts:875-884`); the first request also reads
the session token once, which the content script then keeps in memory
(`apps/extension/lib/platform-auth.ts:108-124,136-148`; `apps/extension/entrypoints/dw-bridge.content.ts:614-619`). A script on the page itself could
already read the same token, so this adds no new party who can see it. **Two
other
platforms are places where the extension sends a credential rather than only
cookies** (backfill requests, and on Gemini the live leg too): Kimi reads the page
origin's own `localStorage.access_token` at request time, sends it to Kimi's two
backfill paths and nothing else, and holds no copy
(`apps/extension/lib/platform-auth.ts:234`, `:344-378`;
`apps/extension/entrypoints/dw-bridge.content.ts:531-549`);
Gemini reads three values out of the page's own `WIZ_global_data` — the XSRF token
that goes in the request body, and two identifiers that go in the query — through
a page-world pull, per request, holding no copy, and attaches them to its two RPCs
and nothing else (`apps/extension/lib/platform-auth.ts:729-836`;
`apps/extension/lib/contract.ts:34-95`). By the same argument that applies on
ChatGPT, neither adds a party who could not already see it — any script on those
origins, and the pages' own requests, carry those same values. Gemini's borrow
one more property worth naming: the extension *asks the page* for them, and the
page's answer travels over `window.postMessage`, which any script on the page can
also read. That is the same set of values such a script can read directly out of
`window.WIZ_global_data`, which is why the channel is acceptable here — it
discloses nothing new — rather than an accident nobody looked at. **On claude.ai's newer interface it does add
traffic:** the page reads a conversation over binary RPC and makes no REST GET,
so the extension requests the REST detail of the conversation on screen itself,
once per opened conversation and at most six times after an action, stopping on
401, 403 or 429 and obeying the platform's stop (below) (`apps/extension/lib/claude-live.ts:9-19`, `:120-172`). The
extension does not decode the RPC. **ChatGPT Dots** (experimental, while backfill is
switched on; a job of its own under the platform's one daily cap) add GETs of the Dot list, a room's members, its messages and the transcripts of
its voice calls: new messages at most hourly, the whole room again weekly, at most
three transcripts per run
(`apps/extension/lib/backfill/dot.ts:31-47`). They also GET activity topics and
their items, scheduled tasks and room files, two requests per run when nothing
else is due. A room file's answer holds a signed link to a second host: the page
script downloads it only over https from a subdomain of `oaiusercontent.com`,
without cookies, referrer or redirects, with an 8 MiB limit, and the link never
reaches the worker, storage or a log
(`apps/extension/lib/backfill/tab-port.ts:950-1080`). File bytes, topic text and task
prompts enter your archive. The transcripts put spoken text
into your archive, readable by whoever can read the archive; audio is not fetched
(`apps/extension/lib/backfill/dot-calls.ts:171-202`). Every request the extension
makes on its own obeys one stop per platform and install on HTTP 429 or 401, a
human-check page or three failures in a row
(`apps/extension/lib/backfill/site-stop.ts:18-28`, `:124-166`). Pacing, the cap
and the stop lower the risk of being limited or flagged; they cannot exclude it.
On 2026-12-24 one live read on
claude.ai and one Dot were archived from the live sites and read back from the
archive with equal hashes (the re-reads after an action and a Dot walk interrupted
by a reload not tried). **Backfill is
different** — it walks conversation lists and detail endpoints
(`apps/extension/lib/backfill/engine.ts:2272-2281`, `:3139-3143`), which produces a
request pattern the platform can see and which does not look like a human
reading their history. **We have not investigated** whether any platform's terms
of service prohibit this, nor whether any platform rate-limits or flags such a
pattern. Using this tool is your decision against your provider's terms; we make
no claim that it is permitted.

🔴 **Backfill is damped per machine, and two machines cannot be coordinated at
all.** The dampening that keeps this leg short of a scraper is machine-local by
construction: the host arbitrates a per-platform budget keyed by `(machine,
platform, account key)` and grants one lease at a time, and it reports a run as
gentle when more than one install *on that machine* is active
(`crates/chat-stasher/src/nativehost.rs:1591`, `:1609`). There is no server, so
nothing carries that state between machines: enable backfill for the same account
on two machines and each machine's dampening applies only to its own requests,
while the platform sees the sum of two independent patterns that neither machine
would have produced alone. **We do not warn about that today**, and the one
coordination sentence the extension shows is about *this* machine: when the local
coordination channel is unavailable — an older host, or a host that cannot be
reached — the leg does not run at all, live capture continues, and the popup says
exactly that, "Update chat-stasher to enable backfill. Live capture remains
active in this browser." (`apps/extension/entrypoints/background.ts:2115`;
`apps/extension/locales/en.yml:488-489`). Refusing to backfill is the safe
direction, but that sentence is not a statement about your other machines.

**Which platforms backfill actually touches, and what you get back.** This
matters to the threat model twice over — it bounds the observable traffic, and
it bounds what you may safely assume is archived:

| Platform | Requests the platform sees | What lands in your archive |
|---|---|---|
| **ChatGPT** | Main conversations, archived conversations, project discovery, and per-project conversations; these lists advance on separate cursors under the workspace observed from the page's own outgoing request header (`apps/extension/lib/backfill/types.ts:1794-1811`; `apps/extension/lib/backfill/enumerate.ts:333-403`; `apps/extension/lib/backfill/engine.ts:2759-2787`). If that workspace is unknown or ambiguous, the extension records a named refusal and issues no list request (`apps/extension/entrypoints/background.ts:2206-2218`; `apps/extension/lib/backfill/engine.ts:2031-2046`). | The conversation text, fetched one conversation at a time. Implemented, **not yet observed completing a backfill in a real browser**. Dots add the three room routes above; what is stored is message text, ids, attachment names (never URLs or file contents) and a member list with account ids hashed (`apps/extension/lib/backfill/dot.ts:594-649`). Experimental, not run against the live site. |
| **DeepSeek**, **Gemini**, **Grok**, **Kimi**, **Claude** | Conversation-list requests **and** requests per conversation — **one per page** on Gemini (a long conversation is several requests), **two** on Grok (a skeleton call, then a content call), plus **one** resolution request on Claude when neither the page's own requests nor its cookie names the organization | The conversation text (`apps/extension/lib/backfill/enumerate.ts:5051-5075`). On all five this is **implemented but not yet observed completing in a real browser**; on Grok and Kimi, whether a long conversation comes back complete is **unverified**, because the extension does not page those endpoints. On DeepSeek the list is paged by `lte_cursor`, taken from the previous page's last row (`apps/extension/lib/backfill/enumerate.ts:2984-2997`); the body is unverified too and that endpoint is not paged — but the body is **checked before it is stored**: the response is a tree, the extension walks it from its newest message back to a root, and a walk that leaves the messages the response carries means that conversation is not archived (`apps/extension/lib/backfill/enumerate.ts:3057-3084`). Gemini **is** paged, to the end of the continuation token, and a conversation needing more than 20 pages is refused and listed as a failure rather than archived in part (`apps/extension/lib/backfill/engine.ts:3266-3347`). Grok's routes were read out of public open-source implementations rather than measured in a logged-in session, and where its sources disagree about the list cursor the leg stops instead of choosing (`apps/extension/lib/backfill/enumerate.ts:3424-3491`; `apps/extension/lib/backfill/engine.ts:2383-2501`). Kimi's routes **were** measured in a logged-in session, and both of its requests carry the token that session uses — read from the page origin's own local storage at request time, held in memory only, and sent to those two paths and no others (`apps/extension/lib/platform-auth.ts:330-367`); a Kimi body response that says it holds only part of a conversation is refused and listed as a failure rather than archived as a whole one (`apps/extension/lib/backfill/engine.ts:3482-3516`) |
| **Perplexity** | Conversation-list requests **and** one `GET /rest/thread/<slug>` per conversation — the same route the live-capture row registers (`apps/extension/lib/contract.ts:486-501`; `apps/extension/lib/backfill/enumerate.ts:3193-3194`) | The conversation text, on the condition the body's own top-level signal says there is no more. A 2026-09-23 logged-in probe observed `has_next_page` (boolean) and `next_cursor` (string or null), so a body that declares more is refused and listed as a failure rather than archived in part, and a body with no `entries` is never a confirmed receipt (`apps/extension/lib/backfill/enumerate.ts:2465-2509`). Implemented, **not yet observed completing a backfill in a real browser**; the observed thread had one entry, so whether a genuinely long thread answers the "more" signal when it truncates was not directly observed. |
| **Claude** | Conversation-list requests **and** requests per conversation, each addressed by an account-scoped organization; plus **one** organization-list request when the page's own requests and the cookie both answered nothing | The conversation text — the active branch is walked from its newest message back to the branch root; a branch ending at a parent the response does not carry is the branch root only when the body's own shape corroborates it (one shared absent parent, and a root at the foot of the `index` counter — the shared tree-root id every real body omits, measured 2026-09-24), and a missing middle, a dropped prefix, a missing newest message or a cycle in the parent links is refused and listed as a failure (`apps/extension/lib/backfill/enumerate.ts:4370-4448`). Every request path carries the organization, which the page URL does not; it is resolved from evidence in a fixed order and the leg **stops** rather than choosing when an account has several (`apps/extension/lib/backfill/claude-org.ts:219-273`), so the request that is sent is always one the extension itself built for one resolved organization (`apps/extension/lib/backfill/tab-port.ts:495-516`) |

🔴 The completeness rule is a refusal, not a guess. On Perplexity the extension
now lists your past conversations *and* fetches their content, one
`GET /rest/thread/<slug>` per conversation — but it does not decide "whole" by
"the response came back with some body". It archives a conversation only when
the body itself declares there is no more: a 2026-09-23 logged-in probe measured
`has_next_page` (boolean) and `next_cursor` (string or null) at the top level,
so a body that declares more is refused and recorded as a failure, never stored
in part, and a body with no signal at all halts the leg `shape-changed` rather
than being read as complete (`apps/extension/lib/backfill/enumerate.ts:2465-2509`).
The unverified part is narrower, and it is written down rather than hidden: the
observed thread had one entry, so whether a genuinely long thread answers
`has_next_page:true` (or a non-null `next_cursor`) when it truncates was not
directly observed — the rule refuses when the signal says more and treats the
response as whole when it says no more, and no complete Perplexity backfill has
been observed in a real browser. That other failure mode — a truncated body
stored whole while looking like success — is why DeepSeek's row is marked
unverified rather than verified: the endpoint it uses is not paged by the
extension, so a long conversation could be stored as a truncated version while
looking like success.

Note also that the extension attempts to extract an account identity (user id,
email, or handle) from response bodies in order to deduplicate across machines
(`apps/extension/lib/contract.ts:1706-1709`, `:1759-1775`). That value is written
into the bundle and therefore into your archive
(`apps/extension/entrypoints/background.ts:268-270`). It never leaves your
machine, but it means your archive contains your account identifier.

🔴 **Four different account- or install-scoped values end up on this path, and
they are not interchangeable.** Whether one of them can be compared across two
of your own installs — or two of your own machines — is a property of how it is
derived, not of what it is called, so "can this archive tell that these two
captures are the same account?" has a different answer per row. Both directions
of a wrong answer are mis-attributions this document would then inherit: a
comparison across values that are not comparable reads an install boundary as an
account switch, and one that refuses a comparison that *is* available throws
away the only way to notice the same account twice.

| Value | Where it is written | Comparable across two installs, or two machines? |
|---|---|---|
| **The account id** — the platform's own identifier, extracted from a response body (`identity.level` / `identity.value`) | The sealed shard record in your archive, **verbatim** (`apps/extension/entrypoints/background.ts:268-270`; `apps/extension/lib/contract.ts:1361-1366`; `crates/chat-stasher/src/inbox.rs:503-508`, `:592-597`) | **Yes, and in the clear.** It is the platform's own string — a user id, an email address or a handle — not a digest, so anyone who can read the shard can read it. It is stored but deliberately excluded from the shard's id and dedup key, which stay `platform.sessionId` / `file_sha256` (`crates/chat-stasher/src/inbox.rs:503-508`) |
| **The install-local account fingerprint** (`account`) | The same sealed shard record, verbatim (`crates/chat-stasher/src/inbox.rs:509-527`) | **No.** Its salt is generated once per install and never leaves that profile, so two installs mint two incomparable digests for one account (`apps/extension/lib/account-fingerprint.ts:156-191`; `apps/extension/lib/contract.ts:1495-1499`) |
| **The masterkey-derived account key** (`account_key`) | Sealed-shard **metadata** — never the payload bytes — and the host's local coordination database (`crates/chat-stasher/src/inbox.rs:531`, `:977`; `crates/chat-stasher/src/nativehost.rs:1608-1611`) | **Yes — the one value deliberately comparable across every install and every machine of one person**, and the only one that is. Derived from the archive masterkey, so it is comparable exactly where that key is, and nowhere else (below) |
| **The session id** (`platform.sessionId` / `session_id`) | The shard's identity axis: the id and the dedup key | Not account-scoped at all. No account and no instance take part in it, and the same session seen by two installs is the same key by construction (`crates/chat-stasher/src/inbox.rs:1507-1515`) |

🔴 **The masterkey-derived account key is the mechanism that makes "the same
account on two machines" answerable, and it is derived rather than observed.**
The host reads the same configured archive masterkey your `push` uses, derives a
domain-separated subkey from it (`chat-stasher/cross-install-account/salt/v1`)
and HMACs `platform` plus the account id under that subkey, so the result is
equal for every install and every machine that shares the masterkey and
different for a different key or a different platform
(`crates/chat-stasher/src/nativehost.rs:1290-1306`). This is the deliberate
opposite trade to the fingerprint above, and it is the approved one: it buys
cross-machine comparison at the cost that anyone holding the masterkey *and*
the archive can confirm that two conversations belong to one account — which is
already the party who can read both conversations. The host never returns the
masterkey or the derived value to the extension, the value is not in the bundle,
the payload or the export file, and a test asserts the sealed payload never
contains it (`crates/chat-stasher/src/inbox.rs:2152-2174`). No account id
visible, no key file resolvable without ambiguity, or a key file that cannot be
read each mean **no comparable key is derived** — coordination then falls back
to a platform-wide bucket (`crates/chat-stasher/src/nativehost.rs:1310-1345`,
`:1417-1422`). "We could not derive a comparable key" is not recorded as "same
account", and it is not recorded as "different account" either.

Since W128 step 1 the bundle also carries an **account fingerprint**: a keyed
digest (HMAC-SHA256, over a domain- and platform-separated message) of the
platform's stable account id, computed in the extension with a random
32-byte salt that is generated once per install, kept in `storage.local`, and
never synced (`apps/extension/lib/account-fingerprint.ts:156-191`,
`:198-222`). It exists so a capture made after an account switch is
distinguishable from one made before it, which the identity above cannot always
do. Two limits are worth stating rather than leaving to be discovered: the
fingerprint value is not the input id, and no email is ever used as input, so
the fingerprint cannot be turned back into an account id from the archive alone.
W218 keeps the raw id as a separate local outbox field until native delivery;
the host discards it after deriving the cross-install key, and the sidecar is
not part of the payload or export. Because the fingerprint salt is per install,
fingerprints from two installs or two profiles are
**incomparable** — a mismatch there is not evidence of a switch
(`apps/extension/lib/contract.ts:1495-1499`). When no account id is visible the
bundle carries an explicit `unknown` with a named reason instead of a value, so
"we could not tell" is never recorded as a fingerprint
(`apps/extension/lib/contract.ts:1466-1475`). It is therefore the archive's
answer to "same account?" **inside one install**, and only there: across installs
and across machines that answer comes from the masterkey-derived key above, and
substituting one for the other would turn an install boundary into an account
switch.

🔴 W239 · **An organization is not an account.** claude.ai addresses every
conversation by organization, and two accounts can be members of a single organization (a Team
or Enterprise workspace). A digest of the organization is therefore *equal* for those two
accounts: recording it would not be an unknown but a positive, false assertion that a
conversation captured under one came from the other — the mis-attribution this mechanism
exists to make visible. Those bundles carry `organization-is-not-an-account`
(`apps/extension/lib/contract.ts:1437-1445`) and no salt is created to key a value that is
not produced. The organization remains a fact on the record in the bundle's own `url` and
as the scope the backfill progress is filed under; what changes is only that it is not
presented as an account identity. And no lease is taken over an organization for the same
reason: a lease derived from it would agree with every account inside it and suspend
nothing (`apps/extension/lib/backfill/enumerate.ts:4678-4731`).
🔴 W337 · Before a Claude capture reaches the worker, the content bridge asks the
logged-in page for its current user with a cache-disabled `/api/account` request. When
that readable response has no user id, it tries the captured organization's
`/api/claude_code/organizations/<org>/user_settings` `userId`. The raw id crosses only
into the capture worker; `accountFingerprintFor` applies the install-local HMAC and the
worker deletes the transient id before a bundle, outbox entry, export, log or native-host
message can be made. The fingerprint source records which endpoint supplied it. A
completed lookup with no id stays `no-account-id-in-capture`; a failed or unreadable
lookup stays `account-id-unreadable`. When no user id is available, the bundle carries
an unknown account result (`apps/extension/lib/contract.ts:1434-1445`) rather than
hashing the shared organization.

🔴 W299 · **On ChatGPT the id that is hashed is the `ChatGPT-Account-Id` value on the
captured request, and it is untrusted input.** ChatGPT's conversation body carries no
account id, so those bundles used to be `unknown`. The page's own request does carry one;
the MAIN-world hook reads it inside the same `fetch` call that produced the response —
never from a page-global "last account seen", which would pair request A's account with
request B's body the moment two requests overlap or the account switches between them —
and the worker hashes it with the per-install HMAC key and deletes the raw field before
any durable write or host message. A present malformed or oversized header is carried as
a presence bit and yields `unknown`, even if the response body has an `account_id`; only
an absent header may use the existing body identity reader, and only on a legacy capture
that predates the explicit presence bit. New captures with no header remain `unknown`.
Because the page can forge the header, the fingerprint
is provenance rather than proof: it records that the page's request named this value and
distinguishes the values the header distinguishes, and it is not evidence of who the
person is. The bundle's `account.source` names the mechanism
(`request-header-chatgpt-account-id`). The raw value is never the outbox's `accountId`
(the coordination id refuses this source by name), so it reaches neither the native host
nor an export. A separate workspace-observation route fingerprints the header before
storing it in a target or ledger key, or passing it as the native host's transient
`account_id`. Fingerprinted scopes use the explicit `chatgpt:fp1:<hmac>` marker; unmarked
scopes are migrated regardless of their shape, including hex-shaped raw ids, and the host
refuses an unmarked scope on coordination and delivery. The migration preserves pending debt, erases old
storage keys, and is idempotent. Malformed or oversized header metadata is unknown and
does not discard an otherwise valid capture. Ordinary ChatGPT responses with no observed
header also remain unknown. 🔴 W303 · Each page-observed account header is forwarded
immediately from the content bridge to the worker. At the first worker boundary it is
HMAC-fingerprinted with this install's key, and only the branded identity returns to
the content bridge, which retains fingerprints for ambiguity detection. For each
ChatGPT backfill request, the content bridge keeps only the current raw header in one
in-memory slot, replaces it on a new observation, and clears it on `pagehide` or
`unload`. Each observation goes to the worker for fingerprinting; only the fingerprint
returns to the content bridge for workspace ambiguity detection. At send time, every
request explicitly sets `ChatGPT-Account-Id` from the slot. The content-to-worker
reply carries the exact header sent, which the worker fingerprints before the engine
compares it with the lease. A session-token read can await before a request, so the
slot is sampled after that read; each retry samples it again. If the header changes
while a 401/403 retry is waiting for fresh authorization, the retry is not sent and
the first refusal, with its own header identity, is returned so the scope suspends.
While history backfill is switched on, a tab that has not yet sent an account header fills the slot with `account.id`
from the signed-in session (`apps/extension/lib/chatgpt-account.ts:29-98`). If
the slot is still empty, the request is not sent and the leg waits and asks
again, without suspending the scope
(`apps/extension/lib/backfill/engine.ts:1755-1762`). The raw value is transmitted only in the explicit ChatGPT request
header and to the worker boundary; it never enters storage, logs, exports or host
messages. Before the first list request,
the run reads the page's current observation and establishes or refreshes the request-header lease from its fingerprint.
The run compares with a stored request-header lease when its installation salt
allows that comparison; otherwise the preflight observation establishes or refreshes
the lease before enumeration. No list response starts the lease. That identity remains separate from the workspace/project/archive
cursor scope, and every list and detail response is checked against it.
A proven mismatch follows W199: the old scope is suspended with fingerprints, every
pending id stays in place, list IDs from the new response are not enqueued, and detail
bodies do not settle or reach the sink. The new account's target uses the canonical
fingerprinted ChatGPT scope helper. An absent or ambiguous header is an explicit
`refused-unknown`; a request that receives HTTP 401 or 403 is also suspended. Both
leave pending work in place. A different salt is incomparable, never an accusation.
The header is still page-visible, untrusted
provenance, and distinguishes header values rather than verified people
(`apps/extension/entrypoints/dw-bridge.content.ts:296-299`, `:649-695`;
`apps/extension/entrypoints/background.ts:3452-3466`;
`apps/extension/lib/backfill/tab-port.ts:231-250`;
`apps/extension/lib/backfill/tab-port.ts:842-845`;
`apps/extension/lib/backfill/tab-port.ts:902-930`;
`apps/extension/lib/backfill/tab-port.ts:1253-1325`, `:1373-1431`;
`apps/extension/lib/backfill/engine.ts:1675-1690`;
`apps/extension/lib/backfill/engine.ts:1777-1806`;
`apps/extension/lib/backfill/engine.ts:2314-2326`;
`apps/extension/lib/backfill/engine.ts:2796-2807`;
`apps/extension/lib/backfill/engine.ts:1808-1829`;
`apps/extension/lib/backfill/engine.ts:3159-3167`;
`apps/extension/lib/backfill/engine.ts:3220-3229`;
`apps/extension/lib/backfill/engine.ts:3304-3312`;
`apps/extension/lib/backfill/engine.ts:3436-3443`;
`apps/extension/lib/backfill/chatgpt-workspace.ts:1-35`;
`apps/extension/lib/backfill/chatgpt-workspace.ts:94-96`).

Residual risk: page scripts control the observed header, and a matching request
fingerprint proves only that the same header value was sent; it does not prove
which account the platform authenticated. A page can also change its session
without another observable request, leaving the last in-memory value stale until
the next observed request. A missing header then causes a refusal before the
backfill fetch; a 401/403 response suspends the scope until an agreeing account
observation clears the suspension.

W199 compares persisted scope-derived leases for DeepSeek, Perplexity, Gemini,
and Grok: each run takes the fingerprint of the account named by its scope before
fetching anything and checks every list or body response against it. A proven
difference on the same install stops with `account-changed` and suspends that
scope (`apps/extension/lib/backfill/account-lease.ts:161-226`;
`apps/extension/lib/backfill/engine.ts:1646-1690`;
`apps/extension/lib/backfill/engine.ts:1708-1753`). ChatGPT's W303
lease has a separate request-header source, described above; it does not derive
account identity from the workspace scope. A capture that names another account
also suspends every scope of that platform whose recorded fingerprint differs,
and starts the new account's own scope while the old scope keeps its debts
(`apps/extension/entrypoints/background.ts:1488-1544`, `:1616-1632`). Missing
identity on those four platforms remains incomparable and does not accuse; missing
or ambiguous ChatGPT request identity instead yields `refused-unknown` and the
response is not accepted. Fingerprints with different `saltId` values are
incomparable, not evidence of an account switch. A suspension does not expire
like a backoff; an agreeing observation lifts it
(`apps/extension/lib/backfill/types.ts:1927-1947`). This extension-side check
compares only installation-local fingerprints, never the masterkey-derived key
above, which the host never hands
back to it.

### The browser extension ecosystem — other extensions installed alongside ours

| | |
|---|---|
| **Can see** | **Not investigated.** |
| **Cannot see** | **Not investigated.** |

We did not test what a second, hostile extension can observe. The specific
questions we did **not** answer, and which a reader should not assume are safe:

- Whether an extension with broad host permissions on a chat origin can observe
  our MAIN-world hook, the `window.postMessage` traffic between the page hook
  and the bridge (`apps/extension/lib/contract.ts:6-11`), or the page-world
  markers we set (`apps/extension/lib/contract.ts:97-99`).
- Whether a second extension can reach another extension's IndexedDB — which is
  where the outbox, and therefore the undelivered conversations, live
  (`apps/extension/lib/outbox.ts:35-38`).
- Whether the download-history entry for an export file is readable by other
  extensions.

The message contract does carry a token check on the hook's ready message
(`apps/extension/lib/contract.ts:1337-1347`), and payloads are shape-validated
before reaching extension APIs (`apps/extension/lib/contract.ts:1241-1325`). Those
are input-validation measures against a malicious *page*; **we have not
established** that they constitute a defence against a malicious *extension*,
and we do not claim they do.

Since the page-world hook communicates over `window.postMessage`, the
conservative assumption is that content in transit is observable to anything
else with script access to that page. Treat this row as **unresolved and
potentially exposed**, not as safe.

### The Native Messaging host — the boundary the browser enforces for us

This is the newest boundary in the design, and one of the few that is enforced
by something other than our own code.

| | |
|---|---|
| **Can see** | Every bundle the extension delivers: the conversation text, the platform name, the session id, the account identity in it. It is the local process that writes your archive's input. It also answers the extension's three read-only questions — a count-only summary of the stage, a request to start the dashboard, and a per-conversation is-this-exact-content-already-stored lookup (see the last three bullets of this section). |
| **Cannot see** | Nothing is withheld from it: it sees every bundle it is asked to archive. But it is *not* a network service — it opens no socket, the browser starts one process per request, and it writes only into the stage you configured. |

The properties that bound this boundary:

- **The host manifest names exactly one allowed extension id.** Chrome's
  `allowed_origins` and Firefox's `allowed_extensions` are rendered from two
  pinned constants — `gihmdkkmmmkeiagjjiimacmgkdilofhi` and
  `chat-stasher@team.iopho.com` — and the extension's own Chrome id is pinned by
  a public key in its manifest, so it cannot vary per machine
  (`crates/chat-stasher/src/nativehost.rs:155-168`, `:647-691`;
  `apps/extension/wxt.config.ts:126-132`).
- **The host refuses a launch from anyone else.** A `chrome-extension://` origin
  carrying any other id, or a Firefox-shaped launch for any other add-on, gets
  nothing on stdout, a line on stderr, and a non-zero exit
  (`crates/chat-stasher/src/nativehost.rs:3990-4024`).
- **The host never creates the stage, and never mints a machine identity.** A
  missing `[native_host] stage`, a relative one, a path that is not a directory,
  or no persisted identity are each a named refusal that says how to fix it —
  never a silently created one
  (`crates/chat-stasher/src/nativehost.rs:2094-2161`, `:2166-2195`).
- **Concurrent writers are serialised.** The host and `ingest` both hold an
  exclusive lock on `<stage>/.ingest.lock` while they allocate a shard sequence
  number and seal the shard, with a bounded 10-second wait
  (`crates/chat-stasher/src/inbox.rs:66-68`, `:1239-1267`). Two browsers, two
  profiles, or a host racing a manual `ingest` therefore cannot pick the same
  sequence number.
- **A delivery is confirmed twice over.** The host recomputes SHA-256 over the
  payload bytes and refuses on a mismatch, and the extension counts a
  conversation as delivered only when the `ack` carries back both the
  `request_id` and the `sha256` it sent
  (`crates/chat-stasher/src/nativehost.rs:2907-2916`;
  `apps/extension/lib/native-host.ts:1148-1157`).
- **The payload is checked before it is sealed**, and a bundle this channel
  cannot archive is refused with a named `nack` rather than stored as raw bytes
  (`crates/chat-stasher/src/nativehost.rs:2923-2929`).
- **The host also answers three read-only questions, and writes nothing for
  any of them.** `summary` counts the sessions in the stage from its directory
  entries and each shard's own mtime plus the local `run-state.json` — it does
  not open a shard, does not decrypt the repository and does not touch the
  network — and answers with counts, harness names, a window length and a push
  timestamp, never a session id or a title
  (`crates/chat-stasher/src/nativehost.rs`;
  `contracts/nativehost-protocol.md` §6.4). `open_dashboard` starts this same
  binary as `ui --no-open` for the destination named in your config and returns
  the per-launch URL to the extension only; "The local dashboard" section above
  covers what that hands over and to whom. `has` answers whether the stage
  already holds one conversation's exact content: from the `platform`,
  `session_id` and SHA-256 `fingerprint` the extension sends with the question,
  it looks only in the directory a `deliver` of that same conversation would
  write to, matches the fingerprint against what each sealed shard's record
  carries, and answers `held` — true or false — with the matching shard's file
  name, or `null` (`crates/chat-stasher/src/nativehost.rs`;
  `contracts/nativehost-protocol.md` §6.6).
- 🔴 **`summary` and `open_dashboard` are parameterless, and anything else is
  refused.** An
  `open_dashboard` carrying a `destination`, a `repo`, a `key_file` or any other
  field the document does not define is answered `nack` `bad-request`, so a
  compromised or hostile extension — or a call from one of your *other*
  extensions, if it could reach this host at all, which it cannot — cannot
  direct the dashboard at a repository or a flag of its choosing
  (`contracts/nativehost-protocol.md` §6, §6.5).
- 🔴 **`has` is the one parametered read-only question, and it is an oracle
  over nothing the asker has not already seen.** It names one conversation
  (`platform`, `session_id`) and a SHA-256 `fingerprint` the asking extension
  computed from a body it holds; the answer is one bit plus a shard file name,
  so the most a compromised or hostile extension can learn is whether a
  conversation it already holds the body of is present in the stage, and under
  which file. A request carrying a malformed `request_id`, a `fingerprint` that
  is not 64 lowercase hex characters, or a `platform`/`session_id` outside the
  1–512 character bound is answered `nack` `bad-request`, never a guess; the
  lookup itself writes nothing and takes no stage lock
  (`contracts/nativehost-protocol.md` §6, §6.6;
  `crates/chat-stasher/src/nativehost.rs`). It cannot be used to direct
  anything anywhere: like the other two, it is one fixed question about the one
  stage your config names.

What this boundary does **not** buy you: the host is an ordinary binary running
as you, so anything that can replace it can do anything it can — see "A replaced
binary" below. And the registration is per-user, not per-machine: another user
account on the same computer registers its own host, with its own stage.

Within one user account, the boundary is **one host for every browser and every
profile on the machine**: one manifest per browser (`NativeMessagingHosts` sits
beside the profile directories, not inside one, so all of a browser's profiles
read the same file), every manifest naming the same binary, and the stage
resolved from the one config. So the isolation this section describes is between
users, and between the extension and everything else; it is **not** isolation
between one profile's install and another's. Any install in any profile of any
registered browser can reach the host, deliver into the stage, and ask the three
read-only questions above, and the manifest's allowlist, which is what stops a
different extension, is pinned to our extension id and is identical in all of
them (`crates/chat-stasher/src/nativehost.rs:499-612`, `:488-491`;
`crates/chat-stasher/src/main.rs:3010-3025`). The host's `summary` answer is
therefore a count over the stage the whole machine shares, not over the asking
install's own captures.

### The browser profiles your archive came from (extension instances)

One person is not one extension. The shape is several machines, each with several
browsers, each with several profiles, and **one install per profile** — so "the
extension" is never a single thing, and an archive written on one machine holds
captures from all of them. Everything below exists so that a conversation can be
attributed to the profile that produced it, and so that two profiles are never
mistaken for one or one for two.

**Three install-scoped values, and only two of them are the extension's.** The
`install_id` is a random UUID minted the first time a profile captures, confirmed
by a write-and-read-back, and refused rather than invented when storage or the
random source is unusable; the `browser` name is read from this browser's own
navigator, and the profile label is the name you typed, with the literal
`Unnamed profile` standing in until you do
(`apps/extension/lib/install-identity.ts:1-5`, `:13-23`, `:39-69`, `:114-127`;
`apps/extension/lib/contract.ts:1526-1529`). The third is not the extension's:
`machine` is assigned by the host as it seals a shard, so a bundle cannot claim
to come from a machine it is not on (`crates/chat-stasher/src/inbox.rs:540`).

They reach three different places, and the differences matter:

- **The sealed shard record**, beside the conversation, in your archive: the
  install id, browser and profile label verbatim, plus the host's machine
  (`crates/chat-stasher/src/inbox.rs:535-540`). This is what lets the archive say
  which profile a conversation came from.
- **The export file name**, as a short install id plus a per-export nonce, so two
  profiles exporting in the same second cannot overwrite each other's download
  (exposure 4 above).
- **A per-install status record**, written by the host into the stage as
  `ext-status/<machine>/<install_id>.json` and then **pushed into your archive
  with everything else** (`crates/chat-stasher/src/metahash.rs:1-12`;
  `crates/chat-stasher/src/nativehost.rs:2592`, `:2617-2633`). It carries the
  install id, browser, profile label, extension version, a report time, the
  outcome of the tick that is ending — whether it ran, the closed-set codes for
  why it did not, how it stopped and whether anything halted it — the build
  stamp naming which build sent it, and one
  row per platform naming the platform, how many captures this browser
  confirmed, how many are still pending, why a leg is paused, and — for a row
  that has one — that account's install-local fingerprint, which stays
  incomparable across installs by construction. It is metadata only — counts,
  codes, a version string, a build stamp and timestamps — and it carries no
  conversation text, no session id and no scope label
  (`apps/extension/entrypoints/background.ts:3258-3312`). This is what makes an
  install visible *as an install*: a capture puts the same names on a shard, but
  only this record says how much that profile holds and when it last reported,
  which is what another machine reads when it lists your installs.

**A copied, restored or synced browser profile carries that identity with it.**
Copying a profile copies `storage.local`, so the copy reports under the same
`install_id`, with the same fingerprint salt and the same label, and nothing in
that storage can tell the two apart — the browser gives the host no profile
coordinate to ask for. Two refusals exist, and they are deliberately different
words with different consequences:

- 🔴 **`install-conflict`** — the local stage already holds a shard with this
  `install_id` under a *different browser*, or under two labels the user actually
  named and which differ. The delivery is refused **non-retryably**, because the
  fix lives in the browser profile and not in the host: retrying the same bytes
  could never succeed. The capture stays in the outbox, listed rejected with that
  instruction, and is never merged with the first install's record
  (`crates/chat-stasher/src/inbox.rs:796-804`, `:875-890`;
  `crates/chat-stasher/src/install_identity.rs:38-134`;
  `crates/chat-stasher/src/nativehost.rs:1129-1134`, `:1181`). An unnamed label is
  deliberately *not* evidence of a conflict, and neither is the same browser under
  the same label — that case is invisible here, by construction.
- 🔴 **`identity-conflict`** (EXT-13) — one `report_seq` reached the host twice
  under two different nonces. Unlike the refusal above, this one is **retryable**
  and the bytes are not wrong, only unattributable, so the captures stay queued
  rather than being recorded as rejected
  (`crates/chat-stasher/src/nativehost.rs:1135-1144`, `:1160`, `:1170-1180`).

**What makes the second refusal possible is an allocation, not a timestamp.**
Each instance keeps a monotonic `report_seq` in `storage.local`, incremented for
every status report and every capture delivery, and mints a fresh random
`report_nonce` with each sequence, persisting the pair *before* the message that
carries it is sent, through one serialised chain
(`apps/extension/lib/report-seq.ts:1-36`, `:45`, `:170-213`;
`apps/extension/lib/native-host.ts:1105-1144`). Two copies start from the same
stored counter and advance independently, so they eventually **allocate the same
number** — each doing so with its own random nonce. The host therefore compares
the pair and not the number: a repeated pair is one allocation arriving twice, a
sequence under a *different* nonce is two independent allocations of one number,
and a report that merely arrived late, out of order or after a worker restart is
neither (`crates/chat-stasher/src/nativehost.rs:1712-1729`, `:1833`). It keeps a
bounded window of the newest 64 pairs per `(machine, install_id)` and accepts a
sequence older than that window **without judging it**, rather than reporting a
comparison it did not make (`crates/chat-stasher/src/nativehost.rs:1647`). The
conflict flag is sticky: the only way out is a new install id, which is a new key
and starts clean (`crates/chat-stasher/src/nativehost.rs:1843-1848`).

**The repair is a user action in the popup, on each conflicting copy, and it
rewrites nothing.** The popup asks the host whether this id is known to be shared
— a read-only question that writes nothing, asked precisely because an install
whose backfill is switched off never sends a status report at all
(`crates/chat-stasher/src/nativehost.rs:1956-1962`, `:1984-1985`) — and the card
appears only when the host *says* the id is shared, never on a guess
(`apps/extension/lib/popup-view.ts:535-551`, `:766-773`). Neither copy rotates
automatically: that press is the only caller of the rekey, because an automatic
repair would let a restored backup or a renamed profile sever the wrong lineage
with nobody reviewing it. It mints a new install id and then resets the sequence,
in that order, and touches no already-sealed record — captures already archived
keep the identity they were sealed with
(`apps/extension/lib/install-identity.ts:71-110`;
`apps/extension/entrypoints/background.ts:3527-3540`). The card states all four
things a person needs before an irreversible choice: what happened, that nothing
was lost, that history is not rewritten, and what the button does
(`apps/extension/locales/en.yml:69-85`).

🔴 **The limit, stated rather than implied: until two copies have each reserved
the same sequence, they are indistinguishable.** A copied profile whose two
copies have never both reported looks exactly like one install, and the code says
so instead of reporting a comparison it did not make
(`crates/chat-stasher/src/nativehost.rs:1938-1940`). No further field can close
that gap: a heartbeat, a timestamp or a token held in extension storage is copied
along with everything else. What is **not** copied is the other copy's next
random value — which is the allocation mechanism above, and is the whole of what
this detection is.

🔴 **One machine's host cannot see another machine, and the archive is the only
place that can.** A host compares writers inside its own state database, so a
shared `install_id` on two machines is invisible to both of them; it becomes
visible only when the per-install records are aggregated over the archive, and
that is where it is flagged — on **every** record carrying the id, with the rows
kept separate and never merged or averaged, because neither copy may be assumed
to be the original. A pre-migration flat status file is superseded by the keyed
one for the same `(machine, install_id)`, so one profile is not listed twice, and
a record that has not reported for more than 48 hours is marked stale — never as
zero (`crates/chat-stasher/src/overview.rs:750-846`, `:726-731`).

### Anyone else on the network between you and your destination

| | |
|---|---|
| **Can see** | Encrypted object traffic: sizes and timing, as with the destination provider. |
| **Cannot see** | Content. |
| **Evidence** | Same encryption boundary as the destination row (`crates/chat-stasher/src/store.rs:379-622`). Transport confidentiality is whatever your configured backend provides — SSH for the SFTP case (`crates/chat-stasher/src/reap.rs:1-26`). |

**We have not verified** the TLS or host-key verification behaviour of every
opendal backend the config permits. If you configure a backend over a plaintext
protocol, the repository's own encryption still protects content, but you are
relying on that alone.

## What the CLI deliberately does *not* touch

Two properties worth stating because they bound the blast radius on your own
machine:

- **Harness session stores are opened read-only.** Every SQLite connection uses
  `SQLITE_OPEN_READ_ONLY` with a `mode=ro` URI, falling back to
  `mode=ro&immutable=1` when a WAL store has no `-shm`
  (`crates/chat-stasher/src/sqlite_probe.rs:2630-2649`). The WorkBuddy reader
  is the one deliberate exception to the fallback (W1046): its live sessions
  can sit in the uncheckpointed WAL, so `immutable=1` is never used for its
  store — a WAL store without a `-shm` is read through a copied db, `-wal` and
  `-shm` trio in a temporary directory (`crates/chat-stasher/src/sqlite_probe.rs:663-742`)
  — which keeps the no-sidecars guarantee below while still reading the WAL's
  content. The module states the
  intent that a read-only probe never creates or touches `-wal`/`-shm` sidecars
  (`crates/chat-stasher/src/sqlite_probe.rs:23-29`), and there is a test
  asserting no sidecars are created (`crates/chat-stasher/src/sqlite_probe.rs:3471-3519`).
  The WorkBuddy half is pinned by its own test, which copies a live WAL
  store without the `-shm` and proves the uncheckpointed rows still read and
  no sidecar appears beside the original (`crates/chat-stasher/tests/workbuddy_scanner_test.rs:689-726`).
  `status` and `doctor` are likewise declared read-only
  (`crates/chat-stasher/src/main.rs:605,716-717`).
- **`seal` refuses to rename files it cannot justify renaming.** It is gated by
  the registry's `seal_policy`, an evidence line, and a platform-confidence
  cell; a harness that holds an open file descriptor (Codex) is refused with
  the active file untouched, because renaming it would strand later writes in
  the old inode (`crates/chat-stasher/src/main.rs:1212-1244`).

## Integrity: unknown is never treated as empty

This project's archive may become the only surviving copy of a conversation,
because platforms delete history and suspend accounts. That makes one class of
bug more dangerous than an information leak: **silently recording "nothing was
there" when the truth is "we could not tell".**

Two enforcement points exist in the code:

- **`push` refuses an unprovable empty snapshot.** If the stage holds neither
  sealed shards nor machine metadata (a stage whose shards were all reclaimed
  still carries its declaration and retained summaries, and pushing those is
  not an empty snapshot), `push` audits consumed inbox files against the stage and the
  repository; it succeeds only when stage, scanner, collector and audit all
  agree, and otherwise exits non-zero with an explicit refusal rather than
  writing an empty snapshot
  (`crates/chat-stasher/src/main.rs:12138-12143`). It also fails closed when it
  cannot even establish stage safety
  (`crates/chat-stasher/src/main.rs:11958-11974`).
- **A destination that cannot be consulted is not an empty destination.**
  `dest-init` classifies each source destination into three states, not two:
  `Consulted`, `KnownEmpty` (nothing there *and* no local record of ever having
  collected for it — a fact), `SuspectedLoss` (we have a record and it cannot be
  read — possible data loss, reported loudly), and `Unknown` (no record and we
  cannot determine what is there)
  (`crates/chat-stasher/src/destinit.rs:122-141`, `:391-399`). The rationale is
  that "no repository at that location" has two opposite causes and the
  filesystem cannot distinguish them
  (`crates/chat-stasher/src/destinit.rs:57-72`). The user-facing text says so in
  as many words (`crates/chat-stasher/src/main.rs:8359-8367`).

- **A reclaim deletes only what was proven.** Staged session bodies are removed,
  by a backup run (under `[stage] reclaim = "auto"`, or standing in for an
  installed weekly job) or by `reclaim-stage --apply`, only after every destination that has
  to prove them holds exactly those bytes; a session that cannot be proven blocks
  the whole run (`crates/chat-stasher/src/stagereclaim.rs:896-904`). The proof
  reads from each destination only the sessions about to be removed, from the
  newest snapshot of their machine, so damage elsewhere in the archive neither
  blocks it nor is checked by it; anything wanted that cannot be read proves
  nothing (`crates/chat-stasher/src/proofread.rs:1-12`). An
  automatic run also requires at least one proving destination off the stage's
  disk (`crates/chat-stasher/src/stagepolicy.rs:118-146`), and a reclaim takes
  the stage lock exclusively for its delete phase, which the writing and
  publishing commands hold shared. The browser's native host does not take it
  (`crates/chat-stasher/src/stagelock.rs:9-14`).

This is an integrity property, not a confidentiality one. It does not protect
your data from anyone; it protects you from believing you have a backup you do
not have.

## Known weaknesses and things we have not done

This section is the reason to trust the rest of the document. Everything here is
a real limitation of the current code.

### Confirmed weaknesses

1. **Plaintext window before delivery.** Described in full above. Captured
   conversations sit unencrypted in the extension's outbox, inside your browser
   profile, until the host answers a matching `ack`
   (`apps/extension/lib/outbox.ts:404-482`, `:485-500`). **We do not currently
   defend this.** Mitigation available to you today: keep the popup's channel
   line healthy so deliveries go through, uninstall the extension when you are
   done with it, and put your browser profile on an encrypted volume.

2. **The master key file is plaintext on disk.** It is not passphrase-wrapped
   and not kept in an OS keychain. On Unix it is created `0600` in a `0700`
   parent (`crates/chat-stasher/src/store.rs:3431-3466`), which keeps it from
   other users but not from anything running as you; on platforms without Unix
   modes it inherits the filesystem's defaults.

3. **Lose the key file and the data is gone. We have no recovery mechanism of
   any kind.** The master key is the repository's only key
   (`crates/chat-stasher/src/store.rs:3355-3357`); losing it makes the repository
   unreadable, and `load_key_file` can only report the loss
   (`crates/chat-stasher/src/store.rs:3484-3494`). There is no escrow, no
   recovery code, no maintainer-held copy, and no password-reset path — by
   design, because any of those would mean someone other than you could open
   your archive. **Back up the key file separately from the repository, or your
   archive is a very reliable way to lose your conversations.**

4. **There is no restore command.** The subcommands in this version are `init`, `inbox-init`, `send-key`, `send`, `inbox-pull`,
   `setup`, `run-once`, `schedule`, `push`, `status`, `read`, `doctor`, `verify`,
   `dest-init`, `search`, `export`, `ui` (`view` is a deprecated alias), `ingest`,
   `collect`, `seal`, `reclaim-stage`, `install-native-host`, `native-host`,
   `activity-index`, `machine-declare`, `machine-label`, `prune-orphans`,
   `overview`, `index`, `repair-duplicates`, `audit-backfill`, `cache`,
   `import` (official-export importer; Claude's `conversations.json` and
   Grok's `prod-grok-backend.json` have parsers in this build, and its second
   mode reads copied Grok Bot cache backups in — read-only — as sealed rows,
   never writing anything back into the harness)
   (`crates/chat-stasher/src/main.rs:283-2038`); **a command that puts sessions
   back into a harness's own directories does not exist**. `read` reports
   **one session at a time** with its length and SHA-256, without printing
   conversation content
   (`crates/chat-stasher/src/main.rs:635-638,13155-13187`). `export --out <dir>`
   writes **many** sessions to files in one command, laid out as
   `<out>/<machine>/<harness>/<session-id>.jsonl`, and its directory is
   **plaintext** (`crates/chat-stasher/src/main.rs:945-1049`) — see exposure 5
   above. Bulk retrieval of the sessions a time window selects is therefore
   possible; what remains missing is restoring them into a harness's own
   directories.

5. **Search remains metadata-only; full-text indexing is an explicit local
   plaintext operation.** `search` walks snapshot/index/tree objects and never
   fetches or decrypts a **session shard** — the conversation payload
   (`crates/chat-stasher/src/search.rs:16-38`). `index build` separately reads
   changed session payloads and stores user/assistant text and titles in a local
   SQLite index in the operating-system cache directory. The index is mode 0600
   on Unix and can be removed with `index clear`
   (`crates/chat-stasher/src/fts.rs:1-6,1484-1704,1706-1721,2155-2164`). One qualification, because the
   looser version of that sentence is no longer true: `search` also reads each
   machine's activity sidecar `meta/<machine>/activity-v1.jsonl`, and in a
   rustic repository every file's bytes are a data blob, so that read does go
   through the blob layer. The sidecar is metadata by declaration — it lives
   under `meta/`, is written by `activity-index`, and holds timestamps plus one
   capped one-line label per session (at most 100 characters: a harness title,
   or the head of the session's first user line, recorded so the dashboard can
   name sessions). That label is the one piece of conversation-derived text the
   declaration admits; a session's conversation itself is still only ever read
   from its data blobs. `search` counts the two apart (`data_blobs_read` stays 0;
   the sidecar reads are reported separately), and
   `crates/chat-stasher/src/search.rs:16-38` states exactly which claim holds.
   It also distinguishes "nothing matched" from "could not finish reading"
   **and** from "read it all but could not place every session in time", which
   is the same unknown-is-not-empty discipline as above
   (`crates/chat-stasher/src/main.rs:903-907`).

6. **Session enumeration is incomplete for some harnesses**, which means the
   archive can be incomplete in ways this document does not enumerate. See the
   limits section of `README.md`.

7. **Browser-side history backfill runs on all seven platforms the extension
   serves, recovers past conversation text on each of them, and one tier of it
   looks like coverage without being coverage.** Backfill recovers past
   conversation *text* on **ChatGPT**, **DeepSeek**, **Gemini**, **Grok**,
   **Kimi**, **Perplexity** and **Claude**
   (`apps/extension/lib/backfill/enumerate.ts:5051-5075`), but on none of them
   has a complete backfill been observed in a real browser, and on Gemini, Grok
   and Kimi we have **not verified** whether a long conversation comes back whole
   rather than truncated (each plan's own provenance records what is unverified:
   `apps/extension/lib/backfill/enumerate.ts:3463-3490`, `:3648-3651`, `:4112-4117`).
   DeepSeek and Claude belong to a different sentence, not this one: on both, the
   body is **checked before it is stored** — the response is a tree; for DeepSeek a
   walk from its newest message that leaves the messages the response carries means
   the conversation is not archived
   (`apps/extension/lib/backfill/enumerate.ts:3057-3084`), while for Claude a branch
   ending at a parent the response does not carry is the branch root only when the
   body's own shape corroborates it — one shared absent parent, and a root at the
   foot of the `index` counter (the shared tree-root id every real body omits,
   measured 2026-09-24) — so a missing middle or a dropped prefix is not archived
   either, alongside a missing newest message and a cycle in the parent links
   (`apps/extension/lib/backfill/enumerate.ts:4594-4625`). Grok and Claude are the least
   verified: their routes come from reading public open-source implementations,
   not from a logged-in session, and one Grok conversation costs two
   requests. Claude adds a second kind of unverified: every one of its requests
   is addressed by an organization the page URL does not carry, so a resolution
   that cannot name exactly one stops the leg instead of reading some other
   organization's history (`apps/extension/lib/backfill/claude-org.ts:219-273`).
   That resolution is asked for **in the claude.ai page** over the channel
   backfill already fetches through, and only when it is needed — at the popup's
   start button, on an unresolved-scope wake-up, or when a fresh page receives a
   stored-scope fetch before establishing its own scope; it costs at most one
   `GET /api/organizations` request,
   sent only when the page's own requests and the cookie both named none, and a
   "several organizations, no signal" that **this build** recorded is not asked
   again — one an earlier build recorded is re-asked exactly once, since a
   judgement written by another build is not this one's, and the attempt is
   recorded in the scope's own progress header before the request goes out so a
   write that does not land cannot make it once per wake-up
   (`apps/extension/lib/backfill/claude-page.ts:76-167`;
   `apps/extension/entrypoints/background.ts:1793-1853`). Kimi's routes, by contrast, were measured in a logged-in session,
   and its requests carry the page's own login token, read at request time and
   held in memory only (`apps/extension/lib/platform-auth.ts:320-374`); a body
   response that admits it is incomplete is refused and listed as a failure
   rather than archived (`apps/extension/lib/backfill/engine.ts:3483-3517`).
   Gemini's routes were measured in a logged-in session as well, its requests
   carry three values read out of the page's own bootstrap blob at request time
   and held in memory only, and its body is paged: more than 20 pages and the
   conversation is refused and listed as a failure rather than archived in part
   (`apps/extension/lib/platform-auth.ts:729-836`;
   `apps/extension/lib/backfill/engine.ts:3266-3337`). On
   **Perplexity** it enumerates your conversations and fetches their content,
   one `GET /rest/thread/<slug>` per conversation, archiving a body only when
   the response declares there is no more
   (`apps/extension/lib/backfill/enumerate.ts:2465-2509`). The user-visible
   symptom to watch for on every platform is *activity* — a growing pending
   count — with an empty or truncated result, so "the extension is clearly doing
   something" is not evidence your history is complete. See the platform table
   above.

### Threats we do not model and do not defend against

Stating these as "we do not defend this" rather than implying coverage:

- <a id="supply-chain-not-defended"></a>**Supply chain.** We do not defend
  against a compromised dependency. The CLI pulls `rustic_core`,
  `rustic_backend`, `rusqlite` and others
  (`crates/chat-stasher/Cargo.toml:25-38`); the extension has its own npm
  dependency tree (`apps/extension/package.json`). Some crate versions are
  pinned (`crates/chat-stasher/Cargo.toml:31-32,38`), which aids
  reproducibility but is not a defence against a malicious pinned version.
  There is no signed release, no reproducible build claim, and no published
  artifact checksum to verify.
- **A modified or hostile browser.** Everything the extension sees, the browser
  sees first. A patched browser, or a browser with a hostile policy/profile,
  can read or alter captures. We do not attempt to detect this.
- **A replaced binary.** If someone can replace your `chat-stasher` binary, they
  can exfiltrate everything, and nothing in this design would notice. We publish
  no signature to check against.
- **A hostile process running as your user.** See the third role above. This is
  not defended.
- **The platform itself.** The platform hosts your conversations and can read,
  alter, or delete them regardless of what this tool does.
- **Traffic analysis of your archiving pattern.** Object size and timing are
  visible to your destination provider and we do not obscure them.
- **Physical/coercive access.** Out of scope.

### Explicitly not investigated

Listed separately from "not defended", because for these we simply do not know
the answer:

- Cross-extension exposure, in all three forms listed in the extension-ecosystem
  row above.
- Whether browsers sync download history to a vendor account by default.
- TLS and host-key verification behaviour across every opendal backend the
  config accepts.
- Whether any chat platform's terms of service prohibit the capture or the
  backfill request pattern, and whether backfill triggers rate limiting or
  account flagging.
- The behaviour of the extension when the `storage` permission is absent at
  runtime; the code is written to fail closed, but this was not verified against
  a real browser (`apps/extension/wxt.config.ts:95-101`).
- Windows-specific path handling for at least one harness; see `README.md`.

We have not commissioned or performed a formal security audit of this project.

## If you want the strongest configuration available today

Not a promise, just the honest best case with the current code:

1. Use a **local destination on an encrypted volume**, which removes the
   destination-provider row entirely.
2. Keep your **browser profile on the same encrypted volume** (that is where the
   outbox lives), and keep the host registered so deliveries actually leave it —
   an undelivered capture sits in the plaintext window indefinitely.
3. Store the **key file somewhere other than the repository**, and back it up —
   losing it is unrecoverable (weakness 3).
4. On a platform without Unix file modes, check the key file's permissions
   yourself after first run — the tool can only set them where the platform can
   express them (weakness 2).
5. Run `verify` (`crates/chat-stasher/src/main.rs:728-781`) rather than assuming
   the archive is intact.
