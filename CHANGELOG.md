# Changelog

Version numbers here are the CLI's, and they match the `vX.Y.Z` git tags. The
browser extension has its own version and ships on its own schedule; see
[`RELEASING.md`](RELEASING.md) for what a release contains.

## 0.5.0 — YYYY-MM-DD

Everything below has merged since `v0.5.0-rc.2`. The CLI moves to `0.5.0`. The
browser extension and the macOS menu bar app are separate artifacts with their
own version numbers, so what each of them gained or changed in this cycle is
under its own heading below.

### CLI

#### Upgrade notes

- **Stage clean-up policy (`[stage]`, ADR-067).** What an upgraded machine does depends on the weekly reclaim job. Installed, loaded and running `--apply` for the stage: treated as `auto`; a backup run cleans up a day after the last clean-up, before the job would, and after the first clean-up it completes itself it writes `[stage]` and removes the job. A job with its own `--repo`, `--key-file`, `--connections` or `--option` is left in place. No weekly job: the setting is undecided, nothing is deleted, and `status` asks for `chat-stasher stage reclaim auto` or `off`.
- `reclaim-stage --apply` now deletes nothing and exits `1` when `[stage]` says `off` for that stage or has an error, a weekly job included; `--even-if-off` overrides it once. Sessions sealed since the last push began are left for next time. A push record written by an older version has no start time and counts as started 24 hours before it finished, so the first clean-up after an upgrade can leave recent sessions until a new push.
- Older binaries ignore `[stage]`; after a downgrade the worst case is a stage that only grows.

#### Added

- **A Dot's topics, scheduled tasks and room files are shown** when the archive holds them, and search finds topic and task text.
- **Kilo is a source.** Its database is read by the opencode reader under the id `kilo`; Kilo's own extra tables are not collected.
- **A second Codex home can be declared** in `[harness_extra_roots]`, and its sessions are collected beside the default home's.
- **ChatGPT Dots read as one conversation.** An archived Dot room is shown, searched and counted as one conversation: the current copy of each message in timestamp order, deleted messages left out (every copy stays in the archive), and "Speaker unknown" where the sender could not be told. Experimental.
- **`chat-stasher stage reclaim auto|off`**, and `--stage` may be left out of `run-once`, `reclaim-stage` and `schedule` when the config names the stage.

- **Backup runs clean up the stage (ADR-067).** One `[stage]` table says where the stage is and whether it may be reclaimed, and `run-once` does it; there is no second timer to install. A fresh `setup` writes `reclaim = "auto"`; the first deletion comes seven days later, then daily (`reclaim_every_days` sets another interval), and three days without one is an alarm. Nothing is deleted without the proof that the archive holds the same bytes, and never when no healthy destination is off the stage's disk. **If you upgraded:** a loaded weekly reclaim job for the stage keeps it `auto` and is replaced by the setting after the first clean-up a backup run completes; without that job the setting is undecided, nothing is deleted, and `status` asks for `chat-stasher stage reclaim auto` or `off`. `status`, `doctor`, the menu bar app and `status --json` show the setting, last and next clean-up, stage size, and a destination a clean-up skipped that is owed a `dest-init`.
- **Every pass runs against a time budget (ISSUE-008 ②, W1084).** `run-once` measures
  each round against an explicit budget — the scheduling interval it is scheduled at,
  or `run_budget_secs` when the machine wants a different line — and records it in
  `run-state.json` as `budget_ms` beside `last_duration_ms` and an explicit
  `over_budget` judgment, the three fields a heartbeat can read without parsing prose
  (an absent budget, on a record from before this change, is `null`: unknown, never
  "not over"). `status` shows the two numbers beside its verdict — "Last round took N ms
  against a budget of M ms — within budget." / "— over budget (P% of the budget; the
  pass's error log carries a WARN from 150%)." — without opening the log, and the
  budget line never moves the exit code: a slow-but-successful round is a cost line,
  not a timer verdict. A pass that runs more than 50% over its budget (strictly past
  150%) writes a WARN line to stderr, which the scheduled unit redirects to
  `run-once.err.log`, naming the round's duration, the budget, the over-run as a
  percentage and the phase that spent the most time (with the harness inside collect
  when collect was the slow one). This is the cost line the 2026-11-05 incident was
  missing: 46 consecutive rounds of 44–98 minutes against an hourly cadence, none of
  them flagged, because no check anywhere said how long a round should take.
- **Destination availability, progress and one-line credential failures (ISSUE-007 P0).** `--help` and `status` list every declared destination with its two-state availability — `available` or `missing credentials` naming the unset `env:` variables — computed from the config file and the process environment only (nothing is dialed), and `status --json` carries the same rows under `destinations`. `search`, `export` and `push` against a destination whose credentials cannot resolve in the current process refuse with **one line** before contacting anything: the missing variables, the persistent forms to rewrite them in (`file:PATH`, `env-file:PATH:NAME`, `keychain:ACCOUNT`), and every other destination usable right now. The config load no longer re-announces an unresolved `env:` reference on every run, so a declared-but-unconfigured destination no longer alarms the hourly log twice a pass; the finding lives in `status`, `--help`, and the destination's own failure. Long archive scans changed too: `export` prints its header (destination, `--out`, window) and an "enumerating" line **before** the scan starts, `search` and `export` line out "scanned N of M snapshots (K from cache)" roughly every 5 seconds on stderr while the walk runs (interval override: `CHAT_STASHER_SCAN_PROGRESS_SECS=SECONDS`, `0` = a line per snapshot), and both the scan and the body fetch run behind their own deadline, so a wedged backend ends with a named "did not finish" that says how far the scan had reached — ten silent minutes was the shape this replaces (ISSUE-007 §2 F3). `export` also reads through the snapshot session cache like `search` does, and one `export --dry-run` now pays exactly one destination scan.
- **You choose which tools are collected (ADR-065).** Every tool on a machine
  is `on`, `off` or `pending`, and only `on` is collected. `setup` now scans
  read-only, lists what it found (sessions, size when known, path, whether the
  registry records a dated verification) and asks which to collect before the
  first archive runs; without a terminal, `setup --sources <id,id>` or
  `setup --all-detected` gives the answer, and `run-once`, `collect` and
  `setup` on a machine with no choice recorded refuse with exit code `4` and
  name the next command. The answer lives in a `[sources]` table in
  `config.toml`; a path stated in `[harness_roots]` counts as on unless the
  table says off. A tool installed later stays pending and is named by
  `status` and every pass until you decide. The new `chat-stasher sources`
  command lists and edits the states (`sources enable|disable <id>`); turning
  a tool off stops new collection and deletes nothing. A machine upgraded with
  no `[sources]` table and a stage that already holds sessions keeps
  collecting the tools that stage holds and treats every other tool as
  pending. `init && run-once` on a fresh machine now refuses until a choice is
  made. See [`docs/setup.md`](docs/setup.md) and [`docs/config.md`](docs/config.md).
- **S3/R2 remote inboxes (RI-5).** `inbox-init`, `inbox-pull` and `send`
  accept an `s3://<bucket>/<prefix>` locator beside `fs://`. The endpoint and
  keys come from `CHAT_STASHER_INBOX_S3_*` in the environment, never from the
  declaration, a send key or any output; a missing credential stops before any
  network call and is reported as unknown, not as an empty inbox. Listing reads
  every page of a large prefix, and `status` and `doctor` show an s3 inbox's
  waiting count and oldest age live (`backend=s3`). Filesystem inboxes are
  unchanged. See [`docs/inboxes.md`](docs/inboxes.md).
- **A reclaim that finishes under a running collect no longer resets the
  sessions the pass reaches afterwards (W1057).** `reclaim-stage` and a
  collect pass take no lock against each other; the pass read the retained
  manifest once, at its start, so a session reclaimed by a reclaim that
  finished mid-pass looked unverifiable and was reread whole (the 11-01
  opencode burst). A pass now re-reads the manifest when its file changed
  before it gives up on a cursor. Every round that reset a session also appends one row to
  `reset-causes-v1.jsonl` in the state directory: counts of resets by source
  and cause, no session text, kept across rounds; the same counts print as a
  `[collect] reset causes` line.

- **Atomic pack publication on the SFTP and local-directory backends (W1055,
  ADR-063 / ISSUE-006 step C).** A push now writes each pack under a temporary
  name next to its final one (`<id>.tmp-<unix seconds>-<16 random hex>`), reads
  it back from the destination, checks that it hashes to its id, and only then
  renames it into place — so an interrupted push can no longer leave a
  half-written file wearing a real pack name. If the final name already holds
  byte-identical content (two machines pushing the same id), the push deletes
  only its own temporary file and counts the pack as published; if the final
  name holds different bytes, nothing is touched and the push stops with an
  error. Temporary files an interruption leaves are deleted by name once both
  the timestamp in the name and the destination's modification time are older
  than seven days, on a push connection only (read-only commands never delete);
  the older `<id>-tmp-` and `.chat-stasher-tmp` spellings are aged the same way.
  `doctor` and `prune-orphans` report them on a `tmp debris` line beside the
  historical torn-pack line, and print nothing on a healthy repository.
  `opendal:fs` destinations keep their default `atomic_write_dir`, because
  index and snapshot files still rely on that staged write. The pack writer
  retries a transient failure on a fresh connection (the `retry` option applies
  to it too), removes the failed attempt's temporary file at once rather than
  waiting for the seven-day sweep, and reports a failed upload in plain words
  instead of a bare backend error kind.
- **Index and snapshot files are published atomically on SFTP too (W1068,
  ADR-063).** On an SFTP destination a push that was cut off while writing its
  index or snapshot file left a zero-byte file under the real name, and from
  then on every open of that repository failed with `Data is too short`. Those
  two file types now take the same path as packs: written under a temporary name
  next to the final one, read back and checked against their id, then renamed
  into place; the same seven-day sweep removes what an interruption leaves. The
  local-directory and `opendal:fs` destinations already wrote them atomically and
  are unchanged. A repository that already holds such a short file is no longer
  opaque: the open names the file (`index/<id>` or `snapshots/<id>`, with its
  size) and says to move exactly that file out of the repository directory and
  run the command again. Nothing is deleted or moved for you.
- **`--offline` on `read`, `export` and `verify` (W1053).** A read-only
  switch that takes the mirror fallback away: the destination's backend is
  never constructed — no connection is opened at all, so nothing in the
  process can dial it — and every byte answers from the local mirror copy,
  the body cache or rustic's local metadata cache. Every offline output
  states `served from mirror`, on both its state line and its served
  line, so a report always names which disk answered. Anything the copy
  cannot serve is the end of that read in the "did not finish" family
  (exit `3`): a file the copy lacks refuses by name (with the
  `mirror sync` repair), a session whose snapshots the copy never synced
  is worded as unknown rather than as the proof of absence the online
  walk could claim — never an empty result, never "the archive does not
  have it". `verify --offline` certifies the **copy**, never the
  destination's repository, and words the verdict that way
  (`RESULT: OK` over a verified copy, `FAILED` when the copy fails its
  own check, `INCOMPLETE` for a session the stage expects that the copy
  never synced — a `NOT IN THE LOCAL COPY` unknown, not `MISSING IN
  ARCHIVE`); an online `verify` still never consults the copy. The run
  keeps W1052's step traces and deadlines — a wedged local disk still
  gets a named step and an exit code — while skipping the ssh-master
  teardown entirely (the run opened none). A machine whose mirror cannot
  serve an offline run — no `[mirror]` section, the switch off, no
  filled copy, another archive — refuses before anything is read, exit
  `3`, with the fix named.
- **Letta pull inside the scheduled pass.** Declaring `[pull.letta]` in the
  config (account id, inbox; credential, pacing, budget and 100–200-row
  page size optional) makes every `run-once` pass pull the producer before
  its collect step, through the same paced, `Retry-After`-honouring pipeline
  as `chat-stasher pull letta`, with the pass's own machine and stage and
  its archive proof checked against the repository this pass pushes to.
  The credential is timer-reachable by construction: `pull.letta.api_key`
  accepts the shared `file:` / `env-file:` / `keychain:` reference forms
  (fail-closed, like destination options), and when the declaration is
  missing — leaving only a shell's `LETTA_API_KEY`, which a timer never
  sees — `schedule install` warns on the spot and `status`, `doctor` and
  the menu bar carry the same sentence. A producer that cannot finish
  reading keeps the pass at exit 3 ("did not finish reading") while the
  local collect-and-push cycle still runs; the run-state record keeps that
  fact beside `failed_step` (a pass whose collect also failed keeps both),
  and `status` renders the two as **two lines** — the archive cycle's
  health first, the producer's own sentence second, with a fix, or with
  `pulled N of ~M` progress while a large account backfills. Publication
  follows the content: a re-read conversation whose content cursors match
  republishes zero bytes and the unchanged hour is a genuine NOOP. The
  re-verification is a paced, resumable sweep rather than a metadata
  shortcut — no conversation is skipped on its listing row's word — so a
  steady round re-reads a bounded slice (a quarter of the round's
  requests, derived from the declared budget and pacing and shared across
  the account's agents — never from the clock that remains mid-round, so
  a load-slowed round keeps the same slice: about 150 conversations per
  hour for a single agent at the ~1/s pacing — resuming where the previous
  round stopped) and every conversation is content-verified within a
  bounded number of rounds; an account too big for one round persists its
  position and completes across rounds, each reporting progress — and a
  round whose conversations are all published but whose agent-level
  material (window, listing, metadata, capture order) is unwritten still
  reports progress rather than a premature "caught up", because caught up
  is a round's claim, not an emptied conversation position's — with the
  declared path's pacing floored at one request per second and its budget
  capped at 45 minutes — below the hourly period — a deadline the archive
  proof shares, opening each destination once per round to ask about every
  receipt in one batch and retiring a receipt only when every declared
  destination holds it. See [API pull](docs/pull.md).
- **User-initiated hide, unhide, and a purge preview (ADR-046 draft, Phase 1).**
  `hide` and `unhide` append durable one-record control events to this
  machine's `meta/<machine>/deletion-control-v1.jsonl` stage file; the next
  push archives them, and every reader (`read --all-machines`, `read --session`
  as an exit-1 policy refusal, `search`, `export`, the UI, `index build`)
  folds the destination's control union and omits the identity while it is
  hidden — reversibly, with no archive byte touched, and with the identity
  exact to one machine partition (`--target-machine` crosses partitions).
  A destination whose control stream is unreadable fails reads closed
  (exit 3), never as "nothing recorded". `purge SESSION --destination|-all-destinations`
  is the read-only preview of deleting that named session: per destination it
  reports found (occurrence and byte counts across every snapshot), absent
  (proved by a complete read) or unknown, in human or `--json` form, writing
  nothing anywhere; `--confirm` is refused because the destructive purge
  transaction is a later phase. `redact` exists as a refused surface for the
  same reason. See [Purge](docs/cli.md#purge) in the command reference.
- **Letta API pull.** `pull letta` captures conversation exports and agent-window
  extras through the local inbox @3 sink, including hidden agents discovered
  from local IDs. Edits and source absence append observations; per-agent
  cursors wait for destination archive proof. Pages are sized by the new
  `--page-size` (default 100, accepted band 100–200). See
  [API pull](docs/pull.md). Local transcript capture remains separate work.
- **Portable remote inbox posting keys.** `send-key <inbox> --for <platform>
  --credential-file <file>` prints a versioned secret after saving its public
  puller policy. Expiry defaults to 24 hours; `--expires 90d` requests a longer
  lifetime. `--list` reports active, expired and revoked keys, and `--revoke`
  persists an irreversible refusal. Posting keys contain a public encryption
  recipient and signing secret, never the inbox decryption identity or an
  archive key. The supplied JSON credential map is embedded in the posting
  secret; its permissions are not probed. Pull CLI and remote provider opening
  remain pending.
- **Keyless explicit-file posting to a filesystem inbox.** `send --path <file>
  --session <native-id>` reads a posting key from `CHAT_STASHER_SEND_KEY` (or
  the variable named by `--key-env`), checks expiry, encrypts and signs a
  bounded file with fidelity `unknown`, and posts an opaque object to an
  absolute `fs://` inbox. It creates no archive key or machine identity.
  A best-effort local upload receipt skips unchanged retries; missing or
  unusable receipts cause safe resends. Provider-backed inboxes, registry
  discovery, pull CLI and scheduling remain pending.
- **Per-phase timers and counters for one `run-once` pass.** Every
  `run-once` pass now measures the wall time of each phase — registry
  scan, collect (per harness, keyed by harness id), stage audit,
  metadata hash, activity index, push preflight, backup, and the
  run-state write itself — and counts what the pass touched: records
  scanned, files stat'ed, source bytes read, shard bytes read and
  hashed, SQLite sessions queried and exported, and state saves. The
  numbers print as one `[run-once] phases ms: …` summary line, last in
  the pass's output, and are the new additive `phases` field of the
  `run-state.json` record the timer-visibility feature writes, so a
  slow scheduled pass can be attributed to the phase that was slow
  after the fact; `status --json` exposes the same field in
  `run_state`. The record holds durations and counts only — no session
  id, no path, no harness display name, no conversation content — and
  a phase the pass never reached reads `0`, which is a measurement of
  "did not run", never a fallback. No pass behaviour changes: the
  timings and counts are recorded, nothing about what the pass does.
- **A destination that disagrees with its timers and the weekly clean-up is
  named in `status`.** A `[dest]` or `[reclaim]` line appears when a declared
  destination disagrees with what the machine's timers and the weekly stage
  clean-up actually do: no installed timer pushes it, its `env:` credentials a
  timer cannot resolve, a timer covers it but no push has been recorded
  against it, its `push-state` record exists but cannot be read, or a reclaim
  blocked for several weeks running. Each line is the one sentence `doctor`
  reports and the menu bar app shows, with the fix command beneath it, and the
  same findings are the `dest_alerts` array of `status --json`, each with its
  severity and fix; the weekly clean-up's own record — its state, consecutive
  blocked runs, and what is held back and which destination blocks it — is the
  `reclaim` field beside it. The lines never change the exit code, which stays
  the timer verdict; a machine whose destinations are all covered,
  timer-resolvable, record-successful and currently reclaiming prints none of
  them.
- **Repair the duplicated-session read path.** Users who ran `setup` step 4,
  `dest-init`, or added a new destination on `v0.2.0` through `v0.5.0-rc.2`
  may see duplicated turns in those older builds. In `read`, `export`, FTS
  builds, activity indexes, and the repair inventory, a later run is folded
  out only when it is a byte-identical, shard-by-shard replay of the tail of
  that session's preceding shard sequence **and** shares its archived
  sequence number with the shard it replays (W1065): one stage holds one
  file per sequence number, so two entries at one number are one machine
  instance re-sealing, under a second stage root, the sequence file its
  predecessor already held — a whole re-seal replays the complete sequence
  number for number and folds the same way. Other individual-shard repeats
  and matches against concatenated shard bytes are kept, and so is a repeat
  that was sealed as the *next* sequence number: a validated consecutive
  repeat — a real turn whose bytes equal the turn before it — is genuine
  content that no reader may drop on content alone.
  The inventory reports
  those other individual repeats as suspicious and kept, and it **lists every
  folded run** — the session, where in its shard sequence the run starts, how
  many shards it spans and their bytes — so a fold can be audited rather
  than trusted. New exact shard replays are no-ops at the writer. The fold
  is a read decision and nothing is ever deleted: `read --no-collapse` and
  `export --no-collapse` return every stored shard, and setting
  `CHAT_STASHER_NO_COLLAPSE` (any value but `0`/`false`/`no`/`off`) makes the
  next full-text or activity index build index every stored shard too. Run
  `chat-stasher repair-duplicates --destination <name> --json` to inventory a
  destination. It is a dry run and never removes shards or snapshots.
- **Search inside conversation text.** `chat-stasher index build` builds a
  local full-text index for one named destination in the operating system's
  cache directory, `index check` re-reads and validates that index without
  contacting the archive, and `index clear` deletes it. The index matches
  literal substrings from three characters up, including in scripts whose words
  carry no spaces, so a four-character Han query works like an English
  one; one- and two-character queries are refused as too short for the index
  rather than answered with nothing to find. `search --text <query>` uses the
  index: the search reports whether the index covered every session the
  filters selected, and while any session was not covered, the run lists those
  rather than counting them as "no match", and the exit code says the answer
  is unproven rather than nothing matched. `search --text <query> --scan` reads the
  selected conversations instead and matches case-insensitively, which answers
  the one- and two-character queries the index cannot, at the cost of reading
  archived content.
- **A search page in the dashboard.** `/search` runs a query over the same
  index, as a plain GET form with no script, paged under the same contract as
  the session list. Each hit carries an excerpt that links into the reader at
  the message the index places the match in. A search that finds nothing says
  which of the states that is before it shows the zero: no index yet, with the
  command that builds one; an index that could not be read, with the repair;
  coverage short of the sessions in view; a read that did not finish; a query
  too short to evaluate; or filters no indexed document satisfied. What the
  JSON search reports for the same state is chosen by the same function, so
  the page and the machine reading the API cannot disagree.
- **One dashboard across several destinations.** `ui --destination a,b`, or
  `--destination all`, serves one merged dashboard: every destination named is
  read once, a session several of them hold is listed once with a badge saying
  how many copies exist, and both numbers stay visible, distinct sessions
  beside raw copies. Where two copies of a session disagree, the destination
  named first supplies the row, so the order you name them in is a choice and
  the page prints it back. The export command the sessions page prints for the
  sessions in view is refused under a merged view, because export always names
  one destination; every page a merged view can reach prints both session
  counts.
- **Getting a conversation out from the browser.** Each session page offers a
  download whose bytes are exactly what `read` returns for that session, and
  the export command the sessions page prints, ready to copy, quotes every
  value for the shell, so a path or filter value containing a space pastes as
  itself.
- **The session list grew handles for large archives.** The list is sorted and
  paged by the server, newest, by first or last message time, or by size, and
  every slice of it is a URL you can keep. Each row shows its label with the
  message count and the time state beside it, and sources group by what they
  are, web chats, coding agents, or an honest bucket for ids this build does
  not classify, with a facet bar over the groups.
- **Keyboard use of the dashboard, on every page.** Every page now opens with
  the same affordances: a skip link as the first tab stop that shows only when
  focused, a pages bar with one key each for overview, sessions and search,
  keys on the pager and on the reader's message windows for walking without a
  mouse, the footer naming every key where it works, and a focus ring that
  appears only for keyboard focus.
- **The reader renders the shapes the archive actually holds.** opencode,
  cursor and kimi-code sessions render as conversations. Each was routed
  before to a generic shape no capture path writes or to another harness's
  line format, so every such session rendered zero messages. Web bodies render
  on their active branch: a Claude conversation renders the chain of message
  parents up from the recorded leaf, a body whose leaf cannot be walked is
  shown in its own order and labelled as a branch nobody could pick rather
  than guessed, and a body with no parent links renders flat. A web platform
  whose conversation is a plain array renders that array's own messages
  instead of one unreadable bundle. A web session adopts the label its own
  body carries, ChatGPT's title or Claude's name, instead of none. A harness
  this build has no reader for gets the honest "raw view only" page, and
  nothing anywhere counts a record that was not rendered as if it had been.
- **Two steps of `setup` that were descriptive stubs are real.** The remote
  destination step asks which kind you want (SFTP, or an S3-compatible service
  such as R2), takes credentials by naming the environment variables that hold
  them, because no flag of this command ever takes a secret as its value,
  writes the one `[destinations.<name>]` block, and initializes that
  destination the way `dest-init` does. For a remote host nobody on this
  machine has met before it stops there: the first connection waits until you
  have compared the server's key out of band, exactly like the manual flow.
  The scheduler step installs the per-destination scheduler unit when you pass
  `--install-schedule`, and the completion summary reports the scheduler's own
  next run, or says plainly which jobs have no such answer to give: an
  interval unit and a not-yet-armed timer both do not, and a cadence is never
  printed as a timestamp. Non-TTY runs do the same work from named flags and
  print one JSON object, including anything that was missing.
- **Extension installs answer for themselves.** Each install of the browser
  extension reports through the host, at the end of each backfill tick, its
  browser, the profile label you gave it, the extension version, and per
  platform how much it captured and how much it still owes, with the pause
  reasons in words. The report carries counts and labels, never conversation
  titles or text. The host keeps those reports in the stage, so they ride
  ordinary archive pushes, and any machine's dashboard can therefore show
  every install's last report, not only this machine's.
- **An Extensions page in the dashboard.** `ui --view extensions` lists the
  archived reports above, one row per install, grouped by machine and sorted
  so the install that stopped reporting sits at the top rather than behind an
  alphabetical machine list. Each platform column carries the pair the counts
  are, labelled on the column header: captured by that install's own report,
  and still owed by it, never summed across installs or machines. A platform
  the report has no row for stays digitless and its label says so in words
  rather than reading as zero, a count the report omitted reads as unknown,
  and a paused platform names its reason. Only an
  install on this machine gets an open button, and it opens only through a
  browser profile this machine verified exists there and carries the
  extension; every other install says which machine to open it on. The open
  command is built by reading the browser's own local profile files to turn
  the label into a directory, and the privacy document names those files and
  states that nothing they contain is written back, sent to the host, or
  archived. A machine whose reports could not be read in full says so beside
  the list.
- **The native host registers every supported browser.** `install-native-host`
  now registers, per browser and per OS, the full set the support table
  names: Chrome, Chromium, Edge, Brave and Arc are supported and tested,
  Firefox carries its own manifest layout, and Chrome Beta, Chrome Canary,
  Opera and Vivaldi are registered best effort and marked unverified. On
  Windows a registry key is written only where one was actually located,
  never invented: a browser whose key is unknown is reported as written but
  not discoverable, rather than registered in a place nothing reads. A pair
  with no discovery path on the platform, Arc on Linux, which has no native
  build, is its own state in `doctor`, distinct from "you have not registered
  it", and the setup wizard's note about the extension
  now says to load it in every browser profile you chat in. The browser
  support table, one cell per browser and OS, is re-derived from the same
  registry the installer uses, so the README cannot promise a registration
  the tool refused to attempt.
- **Two JSON surfaces a menu bar or a script can poll.** `overview --json
  --summary` returns one aggregate, per-machine and per-source records and the
  last 30 local days, with no per-session array. `status --json` gains a
  `local` layer: whether the scheduler unit files are on disk, the most recent
  run, and how many staged sessions are still waiting to upload, and every
  count in it is an explicit known or unknown, never a silent zero.
  Destination credentials accept three more spellings, `file:PATH`,
  `env-file:PATH:NAME` and `keychain:ACCOUNT`, which resolve without a login
  shell, the situation a scheduled run and the menu bar app are in, and fail
  closed naming the missing credential rather than silently omitting the
  option; `env:NAME` keeps its documented lenient behaviour.
- **A read-only command that reports the packs no index file names.**
  `prune-orphans --destination <name>` surveys one destination without building
  an index and says how many packs it holds, which of them no index file names,
  how many bytes those are, and what the next push would do about them. Each
  unindexed pack is checked the way an adopting open checks one — its header
  decrypts, every blob it declares decrypts and hashes to the id the header
  gives, and the pack's bytes hash to the name it is stored under. The report
  carries the repository's own config id, the backend family and those counts,
  and no path, host, machine, account or conversation text, so it is safe to
  paste into a ticket; `--json` adds each candidate's full id. `--apply` is
  refused with exit 3, naming the three capabilities a safe delete would need,
  because "unindexed" means no index file names the pack, not that nothing uses
  it. A pack that could not be read is reported unknown and makes the whole
  survey incomplete, so "no candidates" is never claimed on a partial read.
  Nothing calls this command for you: it adds no schedule, no call from `push`
  or `run-once`, and no write path, and `append_only` is untouched.
- **The extension status record carries its tick's outcome and the build
  stamp.** The host accepts five optional fields on a `status` report —
  `tick_ran`, `tick_reason`, `tick_stopped`, `tick_halted` and `build_stamp` —
  and records them verbatim, `tick_halted: null` included, which is "nothing
  halted" and not an unknown. A badly-typed, empty or over-long value makes the
  whole report a bad-request refusal rather than a record: a blank code or
  stamp names nothing, and the two designed nulls are not blanks. The
  extensions page's details line now says per install what its own last tick
  did — ran and how the run stopped, or did not run and which gate stopped it —
  and which build sent the report, so two installs reporting the same version
  but built from different source stay distinguishable; a record from a report
  older than the fields says "not recorded" instead of inventing an outcome,
  and a build that cannot name itself says "not named", which is a distinct
  state.
- **A raw platform export archives as itself, not as conversations.** A whole
  takeout file as a platform produces it is sealed byte-exact into its own
  stage namespace, at the key ADR-055 D4 states exactly:
  `<stage>/export-files/<platform>/<sha256>/<as-delivered filename>`. The
  directory is the file's own content digest, so it *is* the object's identity,
  and the object keeps the name the file was downloaded under, which is what
  makes a package findable for the user; a name that cannot be kept as one
  ordinary path component is a usage error rather than a silent rewrite. It
  travels through `push` and readback like any other staged object. Having its
  own namespace is what keeps it out of the numbers: every session counter,
  manifest and reader in the tool is scoped to `sessions/`, so an export file
  enters neither "N sessions archived" nor coverage, `machine_recall`, `status`
  nor the support matrix's session columns — `push` reports the same
  session-shard count with the object staged as without it. Byte-identical
  repeats of one package are stored once, because the content address is
  recognised before any byte is copied, while every distinct export is kept; a
  repeat that arrives under a different filename reports the name the object
  already has. Its fidelity stamp is `raw`. A metadata-only row in
  `meta/<machine>/export-files-v1.jsonl` binds the object into the run's
  metadata hash, which is what lets a stage whose only new content is an export
  still push instead of being refused as empty. An export that cannot be read
  fails the run or reports did-not-finish — never "archived 0" — and an object
  whose bytes are not the ones its address claims is an error rather than a
  repeat. No command stages one yet: this is the archiving half of the takeout
  work, and the command that reads a takeout into the archive is the ticket
  built on top of it.
- **An official export is read into bundles, and the file itself is kept.**
  `import <platform> <export> --stage <dir> --inbox <dir>` writes one ordinary
  `chat-stasher/inbox@3` `web-capture` bundle per conversation into the named
  inbox, for a later `ingest --inbox` to seal, and stores the whole takeout file
  byte-exact under `<stage>/import-raw/<platform>/<sha256>` — its own namespace,
  a sibling of `sessions/`, so it enters no session count. It never seals, never
  pushes and never reads the config, a destination or a machine identity, and it
  never moves or rewrites the export, so importing from the same file again is
  safe. Both `--stage` and `--inbox` are required and neither has a default: the
  destination is always named on the command line, which is what keeps an import
  out of a stage nobody pointed it at, and a stage that is not there is refused
  rather than created. Every platform this build knows is offered by
  `--platform`, so a platform whose importer is a later slice is a refusal that
  names it, and nothing is written; Claude's `conversations.json` and Grok's
  `prod-grok-backend.json` have parsers in this build. The exit code keeps the
  kinds of "no" apart: `3` the file was never read to the end, `2` it was read
  and is not importable (a manifest, invalid JSON, a platform with no parser),
  `1` it was read and then a conversation or a write failed — a read that was
  refused is not a zero-conversation success. Two limits are stated rather
  than hidden: unlike the `export-files/` object above, this namespace is
  local for now, not yet wired into `push` or readback, and the archive probe
  that would suppress a body the archive already holds is not wired either,
  so every conversation currently gets a body and the run prints the probe's
  own answer.

- **Opt-in backfill recovers a Grok Bot conversation's pre-window history
  through the app itself.** The local cache is a bounded window, and every
  position that fell out of it is gone from disk for good — but whenever the
  app opens a conversation it fetches the conversation's whole user-visible
  span into view, so `backfill grok-bot` relaunches the app with a debugging
  connection that listens only on this machine, opens one conversation at a
  time with at least ten seconds between them, waits while the app loads it,
  and delivers the rows the archive does not already hold: the same
  session-keyed identity a collect uses, so nothing is added twice and an
  ordinary collect afterwards stays incremental. Each delivered shard's
  measurement line records that it came from a backfill, with the run id and
  the app version; the withheld interior rows the service never sends stay
  missing, and the session's gap record and `partial` fidelity stand. The
  default is a dry run — the identical traversal, reports only — and
  delivery needs the explicit `--i-accept-the-risk`; the risk statement is
  printed before every run, a dry one included. The run waits for the
  relaunched app to present its conversation list before its first read, so
  a booting app is never misread as a zero-conversation traversal; it waits
  the quitting debug relaunch out — every recorded process fully exited,
  its debugging port released — before relaunching the app the ordinary
  way and verifying that the restored app stays running, so the relaunch
  cannot lose to the dying instance's one-instance lock; a traversal that
  stopped keeps its stop reason and its exit code even when the close-out
  fails on top of it. The app is restored to a
  normal launch at the end of every run, interrupted runs included. macOS
  only; nothing in it ever calls the vendor's service or touches a
  credential, and no schedule or daemon path can reach it.

- **Per-machine harness logs: Claude Code's prompt history is captured, and it
  is not counted as sessions.** `collect` reads the harness's own
  `~/.claude/history.jsonl` (relocated by `CLAUDE_CONFIG_DIR`, which the
  official `.claude`-directory documentation says moves every `~/.claude`
  path) — what you typed on this machine, with its timestamp, project path and
  pasted text — and seals it with the same incremental JSONL prefix-hash arm a
  session transcript uses, into a namespace of its own,
  `machine-logs/<machine>/<harness>/<log-id>/`. It is declared in the path
  registry as a `machine_logs` role on the `claude-code` entry, so the registry
  stays the single source of truth, and the entry's session path cells are
  untouched. The capture is **body tier**: nothing is filtered (slash-command
  lines such as `/usage` are sealed too) and prompt text never reaches a
  metadata-only artifact — a capture record beside the sealed generations
  carries counts, digests and a `raw` capture-time fidelity stamp. A machine log
  is not a session: it appears in no session list, session count, coverage
  number or `machine_recall` bucket, and `run-once`/`doctor` report it on a line
  of its own. If the harness rewrites or truncates the file, the next pass
  re-reads the current snapshot as a new generation and records why, while every
  generation already sealed stays in the archive, byte-identical and still
  extractable; a   stage whose only new content is a machine-log generation
  pushes instead of being refused as empty. The read-side "user prompts only"
  view is the next phase, not this one.

- **A two-source session that doubled after total local loss reads repaired
  (W1065).** When a machine's stage and collector state are gone and
  unchanged sources are collected again, the fresh instance re-seals the
  sequence files its stage used to hold — a Grok session with both a
  `session_docs` row and a `chat_history.jsonl` among them — and the reader
  used to keep those re-seals as new content, so the body doubled on every
  re-collect cycle. In `read`, `export`, FTS builds, activity indexes, and
  the repair inventory, a later run is folded out only when it
  byte-identically replays, shard by shard, the tail of the session's
  preceding shard sequence **and** carries the same archived sequence number
  as the shard it replays — the number a re-sealed sequence file keeps under
  its second stage root. A complete re-seal replays the numbers number for
  number and folds entirely. Duplicates a pre-W1065 build already archived
  stay stored exactly as they are and already read
  repaired, because the fold is a read decision; `read --no-collapse`,
  `export --no-collapse` and `CHAT_STASHER_NO_COLLAPSE` still return every
  stored shard and nothing is ever deleted. Genuine new content is not
  swallowed: a re-seal whose bytes differ from the tail survives (a history
  that grew while the machine was lost keeps its new turns); a repeat
  against an earlier non-tail position — `A,B,A` — is still kept; and a
  byte-identical turn that the collector sealed as the *next* sequence
  number — the validated consecutive repeat, a real user turn that happens
  to equal the turn before it — now survives in every reader, where the
  content-only rule dropped it (W1065 rework). A shard whose bytes merely
  concatenate or extend earlier shards was
  never a replay and remains content. Full-text and activity indexes detect
  the rule change and rebuild their rows once.

#### Changed

- **The clean-up proof reads only what it is about to delete.** It used to dump every session of every machine one request after another. It now reads the wanted sessions with as many workers as the destination has connections, prints how far it is once a minute, and records how long the attempt took. A damaged or unreadable session elsewhere in the archive no longer blocks a clean-up, and is not checked by it; `verify` is the check of the whole archive.

- **A pass that needs a few sessions from the archive reads those, not every
  tree.** The destination probe that closes a round's debts — and `verify`'s
  manifest reconcile, which asks the same question — used to list every file
  of every snapshot of a cumulative walk before filtering to the sessions it
  actually owed, so a round with a handful of remotely-provable sessions
  still paid a cost that grew with the archive (on a long-built archive this
  one read was measured at 89–91 % of a round's collect, ~20 minutes of a
  25-minute pass). A walk that is handed a wanted set now resolves, per
  snapshot, exactly the directories the set names plus the machine-log
  subtree, reusing the subtree resolution `read --session` already has; a
  snapshot whose stage is not the writer's own layout, or a subtree that cannot
  be read, keeps the full recursive listing and the walk's existing warnings,
  so no odd tree is guessed at, and reads that ask for everything (`read
  --all-machines`, duplicate inventories) still walk every tree exactly as
  before. The `wanted=N` line each cumulative read logs now stands for the
  cost shape too: a small `N` is a small read.
- **An hourly pass costs what the hour changed, not what the archive totals
  (ISSUE-008).** The collector re-proved many things that nearly always still
  held, at a cost that grew with the archive instead of with the day's change:
  every JSONL session's committed prefix was re-read and re-hashed to validate
  its stored cursor (gigabytes on a long-built archive, every single round),
  every stored debt re-read its stage shards to prove itself, the debt ledger
  was re-serialized and fsynced once per record because the unchanged path
  stamped a whole-store fingerprint that opencode's constant writers moved on
  every pass, and every opencode session paid for a fresh SQLite connection to
  answer a five-question probe. A collected-from store now: skips a session
  whose logical cursor is unchanged, through one reused read-only connection
  per pass, except inside a 60-second freshness window after the session's
  newest signal — opencode writes parts seconds after the rows they belong
  to and rewrites some rows without moving any timestamp, so an equal cursor
  is not trusted for a session written moments ago; re-reads **every** opencode
  session once a day in a configurable night window
  (`opencode_full_sweep_start_hour` / `opencode_full_sweep_end_hour`, default
  0 to 5 local time; a machine that misses its window still catches up), so
  per-record digests catch the one change shape no timestamp signals — a
  rewrite that bumps nothing — bounding a missed write to about a day; writes
  the debt ledger once per pass instead of once per record; and validates
  JSONL prefixes and stage coverage through hash results remembered by file
  identity (size, mtime, inode), so bytes that did not move are not re-read.
  Sealing, pushing and `verify` still hash the real bytes on their own paths
  and never consult that cache; deleting it costs one pass of re-reading and
  nothing else. Each round's lines now say what the gate did — sessions
  checked, skipped, re-sealed, swept by the grace window or the night round
  (`[collect] sqlite gate`), and the stage bytes re-read for coverage
  (`[collect] stage covers`) — in the `run-once` log, the phases summary and
  `run-state.json`.
- **Interrupted-push debris is classified, skipped and worded as debris, never
  as corruption (ISSUE-006 step A).** A push can be interrupted at any moment,
  and can leave a half-written pack under its final name — a file no index
  names, whose own length field describes a header it cannot hold. Before this
  change the first `mirror sync` over such bytes stopped dead with
  `exit_code=1 — the source proved corrupt`, reading exactly like a damaged
  backup; a `prune-orphans` survey counted the debris as an unknown and exited
  `3` on every run, forever. One classification function
  (`crates/chat-stasher/src/debris.rs`), shared by `mirror`, `prune-orphans`,
  `doctor` and `verify`, now decides what a flagged pack is: **torn** — no
  index names it and it cannot be read as a pack — is debris from the
  interrupted push itself. `mirror sync` skips it (a reminder with the
  counts beside the round's own result, exit `0`, and no copy of it ever
  enters the mirror), `status` and `doctor`'s mirror rows carry the count,
  `doctor` reports the destination's torn and stranded counts and byte totals
  separately, and `verify` prints a reminder that never touches its verdict.
  The same sentence appears on every surface:
  *An interrupted push left a partial file. It belongs to no backup and can be
  ignored.* — and no output about the archive calls the debris corrupt.
  Complete unindexed packs keep today's behaviour exactly: they stay
  **stranded** and adoptable, `prune-orphans` reports torn and stranded as
  separate counts, each with its own byte total, and the earliest-seen time is
  stated as unknown (the backend interface carries no modification time — no
  field invents a clock). The fail-closed rule holds: an index that names the
  bad bytes still exits `1` with the same sentence as before, index files that
  cannot be read classify nothing, and a pack that is neither torn nor
  verifiable stays `unknown` and still makes the `prune-orphans` survey
  incomplete. The adopt-on-open's all-or-nothing refusal is deliberately
  unchanged — the mirror is the reader that skips debris. New user-facing
  page: [docs/use-cases/interrupted-push.md](docs/use-cases/interrupted-push.md).
- **Snapshot sources write per record, and their readback assembles the source's
  final state (ADR-061, SG-3; opencode first).** A changed opencode session no
  longer re-stores the whole session as a new full-snapshot line on every pass:
  the first observation still writes one whole-session line
  (`chat-stasher.opencode.session.v1`), and every later pass writes record lines
  under `chat-stasher.opencode.session.v2` — the message row without its parts
  inlined, each part under its own id, a session-row record when the session row
  itself changed, and an explicit tombstone when the source deleted something
  (revert or compaction). Unchanged records are never re-serialized, so an hour
  that grows a session a few percent stages a few percent of it. The collector
  keeps the per-session record map beside its state file while the state entry
  carries a bounded digest cache (one digest per record, one overall digest
  past 5000 records); a map that cannot be proven degrades to exactly one full
  export — the pre-change behaviour — never to a silent skip. Reading an
  opencode session now assembles the newest version of every record across all
  stored lines (whole-file and increments mixed, no conversion of existing
  shards), so the default view equals a fresh export of the source's final
  state byte for byte; a legacy multi-copy session reads as its newest copy
  instead of a concatenation of every copy, and a body that cannot be assembled
  is a loud exit-3 read failure, never a short session. Deletions are never
  erased: `read --include-deleted` and `export --include-deleted` emit the
  deleted messages and parts at their original positions, each carrying
  `"deleted": true`. The raw shard identity `verify` L3, reclaim and dest-init
  copy stays exactly what it was — the assembled body is the reader-facing
  projection, not the proof. The extension/grok per-record follow-ons, the
  stage-side compression add-on and the one-day live-session
  write-amplification gate are separate tickets.

- **Fixed clock-time hourly schedule on macOS.** When `backup_interval_secs` is
  the default 3600 (hourly), `schedule` on macOS renders launchd's
  `StartCalendarInterval` (one run per hour at a fixed minute) instead of
  `StartInterval`, so passes no longer drift by their own execution duration
  over time. The firing minute is chosen deterministically per machine, from the
  `--machine` id, this machine's identity file, or its hostname, so several
  machines pushing to a common destination do not all fire on the same minute.
  A `StartCalendarInterval` this tool cannot read — a `Day`, `Month` or `Week`
  beside those fields, or an array of dicts — is reported as no fire time rather
  than half-read. `RunAtLoad=false`, the 5-minute jitter preamble, and
  single-instance execution are preserved; non-hourly intervals retain
  `StartInterval`. The inbox-pull agent is rendered by the same template, so an
  hourly one fires at that machine's minute too. Existing macOS installs need
  `chat-stasher schedule install` (and `schedule install --pull <name>` for pull
  agents) to update their installed plist.
- **One registry scan and one shard count per `run-once` pass, not two
  and three.** A pass that pushed used to scan the harness registry
  twice — once for `collect`, once for the push empty-stage guard — and
  count the sealed stage shards three times: the stage audit, the push
  guard and the backup's own setup. The pass now carries collection's
  validated scan evidence and its sealed-shard count into the push
  path, so the guard answers from what the pass already read and the
  backup reuses the audit's count. The count is bound to the stage tree
  by a freshness token — the mtimes of the sessions root and of every
  machine and session directory — and a push that finds the tree changed
  recounts instead of trusting a count taken before files were written,
  so a shard sealed between collect and push is never omitted, and
  unreadable or unknown probe states still refuse an empty-stage push
  exactly as before, because the reused evidence is the scan the pass
  itself validated. A standalone `push` is unchanged: it performs the
  full guard itself.
- **Conversation counts count conversations.** A conversation archived on a
  laptop and a desktop under one id was counted twice, by `overview`'s
  headline, by the dashboard's stat tile and by the host's summary count, and
  those are one conversation observed twice. All three now say one, and where
  both numbers matter both stay visible: distinct conversations beside raw
  copies. `overview` also reports outright when one archive id carries records
  written by two different accounts, but only where the fingerprints one
  install itself recorded can be compared, because per-install salting makes
  another install's fingerprints incomparable, and it publishes the size of
  that blind spot rather than folding it into the collision count. The
  dashboard's collision banner counts conversations rather than rows for the
  same reason: every row of a colliding conversation carries the flag, so the
  canonical shape — one archive id on two machines — printed "2 conversation(s)"
  and listed the same short id twice, which is the per-machine double count the
  change exists to remove, restated in the sentence that names it.
- **A push that adopts stranded packs now names them in a new index file, and
  torn debris no longer refuses the packs that verify around it (W1066).**
  Two consequences of adopt-on-open met in production: adoption was per-open
  (a killed push left a complete pack that every later open re-read and
  re-verified, forever), and one torn file — the pre-atomic-publication shape
  an interrupted push leaves under a final name — refused the whole adoption,
  so a complete 15 MiB pack beside a five-week-old torn fragment was
  re-uploaded wholesale. The push connection now persists what it verified
  after its own snapshot: one new index file, a pure append (no existing
  index file is touched, per the append-only invariant), gated by a
  re-survey that skips anything already named — so a second machine to
  persist the same adoption writes an identical-entry file and every reader
  merges them — and a write failure is reported as `NOT persisted (...)`
  without failing the push. A pack that cannot be read as a pack at all is
  excluded from adoption as the debris it is (still never adopted, never
  named, never touched, reported with the interrupted-push sentence), while
  complete packs whose bytes do not verify still refuse the whole adoption
  exactly as before. `prune-orphans`' "next push" prediction words the same
  split.

#### Fixed

- **Collect no longer re-reads the session-provenance file for every session.** The file grows with the number of sessions and was read and parsed once per scanned session, which dominated the collect pass on a large machine. A pass now reads it once and writes it once.
- **A browser save no longer re-reads the whole stage.** The check that refuses two browsers, or two named profiles, under one extension install id read and parsed every sealed shard on each save, so its time and memory grew with the stage. It now keeps a small record per install id in the stage and scans once when there is none.
- **Antigravity transcripts are archived in full** where `transcript_full.jsonl` exists; the short file is used only when the full one is absent.
- **Antigravity tool calls show their arguments** instead of "no input recorded".
- **The end of a run closes only its own ssh connections**, and those of runs that have ended; a run working beside it keeps its own.
- **A Dot's voice call reads with its transcript** at the place of the call card, and search finds the spoken text. A call without a readable transcript says which case it is.
- **A session resumed after a reclaim keeps its whole range in the activity index.** The stage then held only the new tail, whose row replaced the whole session's with a later start and too few lines. The two are now added where the earlier row covers exactly the reclaimed shards; otherwise the earlier start is kept and the row is marked partial.

- **OpenDAL filesystem destinations publish objects atomically.** Concurrent
  readers no longer see a snapshot before its write finishes. `opendal:fs`
  defaults `atomic_write_dir` to `.chat-stasher-tmp` under the repository root.
  OpenDAL creates that directory when opening the backend, including read-only
  opens: the root needs write permission unless the directory already exists.
  An explicit `[destinations.<name>.options]` `atomic_write_dir` overrides the
  default and must stay on the same filesystem. A crashed write can leave
  staging files; they are not automatically cleaned up.
- **`collect` accepts long OpenClaw cold transcript filenames.** Hex encoding
  could expand a valid source filename beyond the 255-byte stage directory
  limit, causing `File name too long`. Oversized native and composed IDs now
  use a readable prefix and a deterministic 128-bit SHA-256 tag of the full
  value. IDs that already fit retain their exact bytes. Extension and raw inbox
  session directories apply the same bound; export reserves six bytes for its
  `.jsonl` suffix and keeps the canonical ID in the manifest.
- **`export --turns user` now reads the messages Claude Code records mid-turn,
  and stops reading notices as if a person had written them.** The filter kept a
  line only when it said `type: "user"` and was not a tool result. Two things
  were wrong with that. A message typed while the agent was working is stored as
  `type: "attachment"` with `attachment.type == "queued_command"`, not as
  `type: "user"`, so messages typed mid-turn were silently absent from the
  export. And `type: "user"` is also how Claude Code injects system reminders,
  task notifications and command echoes, and how it records compaction summaries and
  sub-agent prompts, so those were silently kept as if the person had written
  them. The rule now takes the `queued_command` records too, and where a record
  carries `origin.kind` that field is the whitelist — only `human` is the
  person — with the injected-prefix rule kept as the fallback for the older
  records that predate the field. A message recorded once mid-turn and once as
  a turn within fifteen minutes is written once; the text is never edited. The
  other tools still cannot answer the question from the archived line alone, so
  they are still refused with `turns_filter: "not-supported"` rather than
  silently filtered. For example, `chat-stasher export --destination <name>
  --out ./exported --harness claude-code --turns user` writes only the messages
  the format identifies as the person's own; other tools' lines are preserved.
- **Codex sessions are found on Linux and Windows.** The registry's cell for
  those two platforms spelled the store's location as the override variable
  itself — `$CODEX_HOME/sessions/`, `%CODEX_HOME%\sessions\` — which is not a
  form the scanner can expand, so on a default install `doctor` reported
  `codex not installed (…)` with `sessions=unknown`, `status` counted it among
  the harnesses "not probed at all", and `run-once` archived nothing from it.
  Exporting `CODEX_HOME` did not help, because the override is resolved by
  looking for the store's own directory layer in the template and that layer
  was not there any more. Both cells now name the documented default
  (`$HOME/.codex/sessions/`, `%USERPROFILE%\.codex\sessions\`) and keep
  `env_override = CODEX_HOME`, which is the shape every other harness in the
  registry already uses: an exported `CODEX_HOME` still wins, and the default is
  what the template alone anchors. macOS was never affected. `doctor`, `status`,
  `setup` and `run-once` all read the same cell, so all four are fixed together.
- **`doctor` says which clock its session dates are on.** The D3 line printed
  `earliest 2026-09-30T13:07:42Z` with nothing to say whether that was the
  session file's modification time or the conversation's own time — and the
  risk line below called it "your earliest session", so a session restored from
  a backup or copied to a new machine (fresh mtime, old conversation) was
  described as "about 0 days ago". Directory harnesses are probed from file
  metadata, so their rows now read `earliest(mtime)`; a single-file SQLite store
  carries the conversation's time in its own column, and its rows read
  `earliest(session time)`. The Gemini and Claude Code risk lines name the
  file-mtime clock too, and no longer state the session's *age* as the days
  remaining: a file written today said "about 0 days ago … only about 0 days
  left" under a 30-day window, and a session younger than that window could be
  reported as "already about -30 days past the 30-day threshold". Each now says
  how far the oldest batch is from the threshold, in whichever direction keeps
  the sentence true.
- **`doctor`'s coverage header no longer counts harnesses it never probed.**
  `N/12 known harnesses hit on this machine` used the whole registry as its
  denominator, so a machine where five cells were never opened reported a
  fraction that read as a measurement over all twelve. The header now reads
  `N/M probed harnesses hit on this machine · K not probed`, and the
  registry-driven table below it carries the same split. "Did not scan" is not
  "there is none", and the two numbers are now separate — the same distinction
  `status` already made in its own warning, from the same definition.
- **A destination's key file is now named wherever a destination is created, and
  the setup wizard asks for a backup of every key.** Each archive copy has its
  own key, and a second machine reads a destination with `masterkey-<destination>.json`
  and never with the local `masterkey.json` — so a user who followed the wizard
  literally, backing up the one file it named, could not read their off-site
  copy after losing a machine: measured on a real second machine as exit `3` and
  `cannot read masterkey file … (lost key?)`. The wizard now reports every key
  it asks about in `masterkey.keys[]`, each with its `scope`, `name`, `path` and
  `declared` state; `dest-init` names the destination key it created on stdout;
  and `doctor` (and `status --json`) report which key files this machine holds,
  whether each is present here, and whether the user has declared a backup of
  it. `status` adds a line per destination whose key is missing here or has no
  declared backup, and stays silent otherwise, so its default body is unchanged
  on a machine with nothing to report. One `--masterkey-saved-elsewhere`
  declaration covers every key *already on this machine* when the run starts,
  and is recorded per copy; a key the run itself creates — a destination's,
  which `dest-init` makes — is not covered, because nobody can have copied a
  file that did not exist when they answered. That run stops with `2`, names the
  new file in `masterkey.keys[]` with `declared: false`, and the same command run
  again records the declaration.
- **A key file that cannot be read no longer reads as backed up.** A declared
  backup is a statement about a file — that path, holding those bytes — and the
  comparison that decides whether a declaration covers a key folded every read
  error into the one error that means the file was deleted, which keeps the
  statement standing. So a key replaced by something unreadable — a directory
  at the key's path, a file with its read permission gone — was reported as
  declared saved, on the strength of a record about bytes nobody could read
  back. That is the one direction this file exists to prevent: an unchanged
  path proves nothing when the file cannot be opened. `doctor` and `status`
  now report the key as its own third state — unreadable, unknown whether it
  is still the declared file — and never as a plain "not declared" either,
  because a user whose declaration is on file must not be sent looking for a
  step they already did. `status --json`/`doctor --json` carry it as
  `declared_state: "unreadable"` next to the existing `declared_saved` field,
  which reads `false`; the setup wizard counts an unreadable key as not
  declared, so the step stays owed until the file can be read and compared.
  A missing key file is unchanged: the statement was made about the copy the
  user keeps, not about this machine's disk, so it still stands.

  The interactive declined prompt is pinned by a test that drives the real
  path — the binary on a terminal, an answer typed at the printed prompt,
  judged on the exit code and the record — which fails on the code the fix
  replaced, where a declined prompt was reported as a made declaration.
- **The `keychain:ACCOUNT` credential reference is macOS-only now.** On every
  other OS it is refused up front, with the reason that the macOS keychain
  does not exist there, instead of trying to run a tool that cannot be
  present and reporting a local setup that looks broken. Fail-closed is
  unchanged on any platform: the reference is refused, never silently
  emptied, and `file:`, `env-file:` and `env:` keep working.
- **A push that was killed no longer uploads the whole payload again.** A push
  writes its packs before its index, so one interrupted in between leaves
  complete packs that no index file names. Because each stored object's id
  covers a fresh random nonce, the same conversation never re-derives the same
  name, so a retry re-sent everything and the stranded bytes stayed behind for
  good — measured on a 560 MB payload at three kill points, and at test scale a
  retry added 1,047,572 B over a 1,045,700 B repository. Opening a repository
  now reads the header of every pack no index file names, so the dedup test
  finds those blobs already there and uploads none of them, and `push` reports
  what it found and what it did. A pack is adopted only after its own bytes
  check out: the header decrypts and parses, the lengths it declares match the
  file, every blob it declares decrypts and hashes to the id the header gives,
  and the pack hashes to the name it is stored under. A pack failing any of
  those is refused whole and named by id — the alternative was losing content,
  because a damaged pack either re-sent silently or entered the index so a
  later backup skipped bytes no reader can decrypt. Nothing is deleted, moved
  or rewritten.
- **A push of an unchanged stage adds no bytes.** A second push of a stage
  nothing had changed in could still upload tree bytes, so on Windows every
  scheduled no-op push grew the archive a little while reporting every staged
  file unmodified and no content blob written. The bytes came from stored
  fields no change in the files had touched: a file's `ctime` — on Windows,
  the creation time the platform reports — and a directory's own times, which
  the platform can report differently to two consecutive walks of one
  unchanged directory. A push stores neither any more; a value that never
  measured anything does not belong in the stored tree. A file's mtime is
  kept, because that is what change detection reads, so a changed stage still
  re-uploads and an unchanged one still reports every file unmodified.
- **A session file whose last line has no trailing newline no longer creates
  a new snapshot on every pass.** Only newline-terminated lines were ever
  sealed — an unterminated final record may be half of a write — but the
  collector re-read that tail on every pass and still counted the session as
  changed, so every `run-once` pushed a fresh snapshot of an unchanged stage,
  re-adding the same bytes each run and never converging: measured on the
  Windows machine as one more snapshot on each of four passes over one
  stable stage, and `setup` reported its idempotence link as not observed
  while still calling the run healthy. The rule is now decided and stated: an
  unterminated final line is *in progress* — it is re-read from the committed
  offset on every later pass and is committed in full by the pass that first
  sees its newline, so a tail is never lost and the sealed prefix is never
  re-staged. A pass that read the tail but sealed nothing counts the session
  as unchanged, so a source that stops changing converges to a no-op pass
  and zero new snapshots, and the read that observed the tail is still
  reported as bytes read. A `.jsonl.zst` rollout (a real class: codex
  compresses idle rollouts) held the same tail in progress through the same
  rule but churned through a separate hole: a pass that decoded it and found
  no complete line recorded a zero cursor — an offset of 0 and the digest of
  nothing, which can never match a nonempty source — and set its reset flag
  unconditionally, so every later pass re-decoded the same bytes and still
  counted the session as changed, and for compressed sources the convergence
  sentence above was false. Such a pass now records the source it observed,
  compressed length and digest — the same all-or-nothing cursor a sealing
  pass writes, since decoding has no partial positions to offer — so an
  unchanged source with nothing sealable answers from the remembered digest
  as a no-op pass with no reset and no snapshot, and the first pass after
  the newline arrives no longer matches, re-decodes, and seals the record in
  full. A file that never gains the newline keeps its tail
  out of the archive rather than sealing a possibly torn record; of 2,180
  real session files measured across macOS and Windows, none ended without
  the trailing newline.
- **A truncated pack is refused instead of crashing or hanging.** A metadata
  pack shorter than the index records made `read` panic (exit 101) and
  `verify` never return, on a repository with the default metadata cache; both
  are neither a diagnosis nor a measurement, so neither can stand in for "did
  not finish reading". A read now checks, before fetching a pack byte, whether
  any pack the index names is shorter than it records, and refuses with exit 3
  and the pack's id. A *missing* pack is deliberately not that finding: its read
  returns an error rather than a short buffer, which is what `verify` exists to
  report. Neither part is a timeout, because a wall-clock limit cannot tell a
  wedged reader from a slow remote and this project verifies archives over SFTP,
  where slow is normal. `verify --level all` also stops at the first level that
  could not finish reading and prints the remaining levels as NOT ATTEMPTED,
  counted in the summary, so "we did not check this" cannot read as "this
  checked out".
- **A stored organization is no longer read as an account.** An older build
  wrote an organization where an account belongs; two accounts can be members
  of one organization, so every value derived from that scope was equal for
  both, and a conversation captured under one was recorded as having come from
  the other. That is a positive false statement in an archive that cannot take
  it back. The activity index now requires the contract's person-bearing source
  and records no account key for anything else, and an install's coverage
  report answers from the plan rather than from the record, so a lease an older
  build wrote cannot be handed on as this scope's account. An envelope with no
  source, or one the contract's list does not name, is a bundle this reader
  cannot read rather than one it may assume holds an account.
- **A `setup` run that exits 2 writes what it says it writes.** A non-TTY run
  checked required parameters after the local first save, so a run that then
  refused had already created a repository and a masterkey — a side effect the
  missing-parameters contract forbids. The check now runs first, and an absent
  or incomplete named destination refuses before the archive pass. The
  exception that made the old behaviour look deliberate is kept and is the only
  one: when the masterkey declaration is the *only* parameter owed, the run
  creates the repository and its key and reports the key's path, because the
  declaration is an attestation about a file that has to exist before it can be
  made — and still exits 2, without running the archive pass, the remote step
  or the scheduler.
- **The installer's PATH advice names the directory the binary went to.**
  `install.sh` printed the same advice for every reader — add `~/.local/bin`
  to your `PATH` — even when `CHAT_STASHER_INSTALL_DIR` had put the binary
  somewhere else, and its closing line then said to run a bare
  `chat-stasher doctor`, the one command a reader who followed that advice
  could not run. The advice now names the directory the binary is in — the
  default is still spelled `$HOME/.local/bin`, so the line a reader pastes
  into their shell profile also survives a moved home directory — the closing
  line gives the binary's full path whenever that directory is not on `PATH`,
  and an install directory given with a trailing slash no longer reads as
  off-`PATH` or prints a doubled slash. The README's Quick start carries the
  same export line, so its instructions no longer stop at a command that
  would not be found.
- **A failed `schedule install` no longer leaves its unit files behind —
  or an "installed" claim.** With no user systemd session (WSL with
  `systemd=false`, measured there), `schedule install --format systemd`
  wrote both unit files and then failed at `daemon-reload`; the files
  stayed, no timer was armed, and `status` reported `installed: true` —
  the one failure mode where the command whose whole job is "is the
  scheduled archive working?" gave a false affirmative. A failed install
  now rolls itself back: it stops the timers it had got enabled, removes
  the unit files it created and restores the ones it replaced, so the
  machine ends a failed install the way it began it. And the systemd half
  of `status` asks the manager instead of trusting the disk: `installed`
  requires every unit file present *and* systemd confirming each timer
  active, and files without that confirmation are a new `unconfirmed`
  kind — with the reason beside them in `next_run_why` ("the manager did
  not report one", or it could not be asked at all), never a zero or an
  install claim. **macOS gets the same treatment.** The same false positive
  was measured on launchd: a failed `bootstrap` left the plist on disk, no
  agent was loaded, and `status` called it installed. So a failed launchd
  install rolls itself back too — the plists it created are removed, the
  ones it replaced get their previous content back, and the agents it had
  unloaded are loaded again — and the launchd half of `status` asks
  `launchctl` whether each agent is loaded before it claims an install.
  "launchd answered that it is not loaded" (a plist written by
  `schedule --output` and never bootstrapped is the ordinary case) and
  "`launchctl` could not be asked" stay two different sentences in the
  same `next_run_why`, and a plist launchd will not reach is no longer
  reported as a next run.
- **`schedule` on Windows refuses instead of writing foreign unit
  files.** There, `schedule install` wrote **systemd** unit files into the
  user profile — for a service manager Windows does not have — failed to
  load them, left them behind, and let `status` call them installed, while
  `schedule uninstall` failed the same way and left no supported way to
  remove the debris. Every `schedule` action on Windows now refuses with a
  message naming the manual Task Scheduler steps, exit 2, and nothing
  written; the message also names the leftover
  `chat-stasher-run-once-*.service`/`.timer` unit files an earlier build
  may have written and says they can be deleted. The manual steps are
  spelled out rather than gestured at: `docs/schedule.md` carries a
  copy-pasteable `schtasks /Create` command for an hourly per-user task,
  the `/Query` and `/Delete` that address it by name, what to read in the
  query output, and the caveat that a task created without `/RU`/`/RP`
  runs only while its user is logged on — which is also why this project
  does not ship such a wrapper itself. Task Scheduler
  integration through `schtasks.exe` was considered and rejected for this
  change, and the reasons are properties of that tool: a per-user task it
  can create without a password runs only while its user is logged on, so
  an archive that looks scheduled silently never runs on machines that
  reboot or log off; and the query output that would feed status and
  next-run is localized per Windows display language, so a parser this
  project cannot validate on real Windows hardware would report unknown on
  machines it was never checked on. The manual Task Scheduler setup was
  always the documented Windows configuration, so no capability is
  withdrawn — the pretence that an installed timer could be checked is.
- **`run-state.json` dates a pass at the moment it ended, not the moment it
  started.** The field promises "the moment the pass ended", but `run-once`
  stamped it when the pass began and never restamped it, so a pass that took
  three seconds claimed to have finished three seconds before it started, and
  every reader of that timestamp was off by the whole pass: `status` called
  the last run staler than it was, the host's `last_push` reported the push
  as having happened before it did, and `waiting_to_upload` counted the
  shards that pass itself had just archived as still waiting. The record is
  stamped again at the only point where the duration and the end are both
  known — after the pass returns, immediately before the file is written.

- **`collect` no longer re-delivers a Grok Bot session read from a new
  path.** The delivered-set cursor for Grok Bot answered under its source
  path, so the same agent session re-entered collection as a first read
  whenever its persistence directory moved, a `[harness_roots]` rescue feed
  was scanned, or a second persistence directory existed: every union row
  was sealed again as a new shard beside the old ones — the cross-shard
  duplicate turns the audit measured. Delivery state is now keyed by the
  session identity (`grok-bot.<machine>.<agent-uuid>`) the union and the
  stage already use, so a new path delivers only rows that session has not
  delivered. State files from before the change are re-keyed at load: each
  path entry seeds its session's delivered set, several paths that read one
  session union theirs, and an entry that never recorded its digests keeps
  the session unread — one conservative re-delivery, then a measured set —
  and every merged entry still has to prove itself against the stage or the
  destination archive before its cursor is reused. No archived id, byte or
  shard changes, and duplicate shards already in the archive are untouched:
  raw reads keep every stored byte, while the rendered and full-text views
  show each turn once.

#### Security

- **The activity index redacts the Windows profile directory too.** The
  redaction replaced `$HOME` with `~` only, and Windows normally leaves
  `$HOME` unset, so an error it emitted could print a path under your user
  folder. Both spellings the environment declares are now redacted, on every
  platform.

### Browser extension

#### Added

- **Keep one ChatGPT tab open (opt-in).** When history backfill is on and no ChatGPT tab answers for ten minutes, the alarm can open a pinned tab in the background. It is off by default and does not take focus.
- **ChatGPT history is spread over the day.** An hour uses at most a twelfth of the daily cap, which itself is unchanged; before, the whole cap could be used in the first hours after midnight UTC. A Dot's new messages and transcripts do not wait for an hour's share.
- **A second "too many requests" in one day ends that platform's history for the day**, also when requests succeeded in between. A Dot's new messages go on once the stop itself has run out.
- **The status report says when a Dot's room has not been read for three hours**, and when the site limited this browser today.
- **A Dot's room files, activity topics and scheduled tasks are archived (experimental).** Room files up to 8 MiB are now stored with their bytes, and topics and tasks with their text and prompts. Call audio is not stored, and attachments of ordinary conversations still are not. The download link of a file stays in the page and is never stored. They are fetched only when messages and transcripts have nothing due. Not yet run against the live site.
- **Transcripts of a Dot's voice calls are archived (experimental).** What was said enters the archive as text; audio does not. A transcript the site never gives is counted as not available. Not yet fetched from the live site in a recorded check.
- **ChatGPT Dots are archived (experimental).** While history backfill is switched on, a job of its own reads the account's Dot rooms with GET requests, whatever state the history ledgers are in: new messages at most hourly, the whole room again weekly, only new or changed messages delivered. The popup and the status report say how far it got. One Dot was archived from the live site on 2026-12-24 and matched in the archive.

- **The extension without any CLI is a supported state, not a breakage.** The
  popup now shows a first-run card: what this is, why the half that writes
  files has to be a separate program on this machine, a one-line installer
  with a copy button, and an export button for captures not delivered. A
  persistent notice states the plain fact of that state: what it has exists
  only in this browser and is not a backup yet. "Never connected" and "was
  connected and stopped answering" are two different sentences, the first
  teaching the installer, the second pointing at the last stage the host was
  known to write and the repair command spelled with it. The popup probes on
  every open, and no failure to answer is read as proof the CLI is missing.
  Only a reply that succeeded at some point makes the popup offer a
  `chat-stasher` command. The gauge of the waiting area explains itself:
  at 80 percent the non-urgent backfill leg pauses, at 100 percent new
  captures are refused as before, and in both cases not one queued capture is
  dropped; an area that cannot be read is stated as unreadable rather than
  drawn as empty. When a CLI turns up later the backlog drains by itself and
  the popup says how many were delivered, on the evidence of a drain that
  actually emptied something rather than the mere fact that a host answered.
- **Every install has an identity and a name.** The extension generates an id
  on its first run in a profile and shows itself as "This browser: <browser> ·
  <profile>". Browser APIs expose no profile name, so the popup asks you to
  name the profile, and a profile that has not been named yet sends a name
  that says so, as a placeholder rather than an identity claim. Every capture
  bundle, coverage report, status report and export below carries the
  identity, so two installs of the same account can finally be told apart
  after the fact. When the identity store cannot be read, a capture is
  refused rather than sent with an invented identity, and the popup and
  console name the failure.
- **Export files name their install.** The undelivered-captures export file
  is named with the export time, the first characters of the install id and
  a per-export nonce, so two profiles exporting into the same downloads
  folder in the same second no longer write the same file. The bundles in it
  now carry the content fingerprint inside them: after `ingest` the host can
  still answer `has` for those conversations, and the same bytes delivered
  later are recognized rather than archived a second time. Exports written
  before this change import unchanged.
- **ChatGPT backfill walks the workspace the browser is signed into.**
  Backfill reads the workspace id out of the page's own outgoing requests,
  because that is the only place this build can observe which workspace the
  browser is actually using, and enumerates that workspace rather than
  whatever the account's conversation list happens to return. When the
  observation names two different workspaces it halts as ambiguous, and when
  it names none it halts as unresolved; neither is walked, and the coverage
  row names which of the two it was instead of showing progress against a
  workspace nobody identified. Reading back a workspace the account is not
  signed into is how a backfill files one person's conversations under
  another's, so failing closed here is the point.
- **Every status report carries its tick's own outcome.** The report the
  install files at the end of each backfill tick now says what that tick did:
  whether it ran, the closed-set code for why it did not, how it stopped (the
  run's stop, or the tick's own reason when nothing ran), whether anything
  halted it, and the build stamp — the same identity a stop record carries —
  so an archived record tells a quiet install with nothing owed apart from
  one that stopped mid-work, and two builds that report the same version stay
  distinguishable. The four outcome values are the same four the local tick
  trace keeps, written once and read by both, and absent fields remain the
  honest "not recorded" rather than a default. A host older than the fields
  refuses the report that carries them, which reads as a failed report, never
  as a successful empty status.

#### Changed

- **A platform that answered "too many requests" slows this profile down for
  the rest of the day.** A 429 used to cost a wait of minutes, after which the
  leg resumed the very rhythm that had just been refused. Now the refusal is
  remembered in this browser profile: for the rest of the **local** day every
  request to that platform is made at half the pace of whichever speed preset
  is in force, and one tick fetches at most one conversation. The record holds a
  platform id and two timestamps and is forgotten by itself at the next local
  midnight, so nothing has to be cleared by hand and restarting the extension
  changes nothing about it. This brake is per install on this machine — it is
  not the machine-wide cooldown below, which the native host shares between
  installs.
- **Backfill is coordinated per machine.** Platform leases, request pacing
  and rate-limit cooldowns are now shared across every extension install on
  the machine, through the native host: when more than one install backfills
  the same platform the host runs one at a time and the rest stay paused for
  it, and a 429 that one install received stops that platform for all of
  them, honouring `Retry-After`; the shared lookups Claude backfill makes
  before it can ask for a list ride the same coordination. None of this
  crosses machines, and there is no server between any of them. A CLI old
  enough not to arbitrate cannot run one of these shared windows, so
  backfill does not run and the coverage page says to update chat-stasher to
  enable it, while live capture never pauses.
- **The leases are per account, and the account itself never travels.** A
  fingerprint one install records is deliberately incomparable to another
  install's, so coordination compares a key derived locally from the
  machine's masterkey instead. The same account signed into several installs
  coordinates as one account, two different accounts each hold their own
  window for a platform, and only the derived key ever reaches the host.
- **A backfill no longer files another account's conversations.** A run
  records the account it starts under and checks every list page and body
  against it, halting before anything is enqueued or settled if the answer
  names a different account. A live capture that shows a different account
  suspends every other scope of that platform whose recorded account
  disagrees, and a suspended scope keeps everything it owes until its account
  is seen again. An account the traffic does not name is never treated as a
  switch: a scope with nothing comparable recorded stays untouched instead
  of accused. The coverage page names which account a scope ran for, or that
  none was ever recorded, and the suspended state promises neither a countdown
  nor permanence.
- **ChatGPT conversations keep their project, with room to say it is
  unknown.** A capture that cannot tell which project a conversation belongs
  to records that explicitly as unknown instead of recording it as nothing,
  and a later observation can supply the effective project as a separate
  attribution, with its source and when it was seen, without rewriting the
  capture. `search --json`, `overview --json` and the dashboard's session API
  carry those states, and "nothing was recorded" is never printed as
  "recorded as unknown". A page cannot author these claims: project names and
  workspace ids are metadata the backfill leg records, in plaintext inside
  this machine's archive, as the privacy document states.
- **The popup's words match what it can know.** The extension's own tallies
  are worded as captured by this browser, because that is all this install can
  see; what a push has saved is the archive's fact and no longer borrows the
  extension's words for it. The note about a platform's own list disagreeing
  with what this install still owed says whose records were compared: this
  browser's. The two counts are never mixed and never added together.

#### Fixed

- **A limit, a human check or repeated failures stop a platform as a whole.** Every history ledger, list, Dot job and extra page read shares one stop with a growing wait, shown with its reason and next try. It lowers the risk of limits and cannot exclude them.
- **claude.ai's newer interface is captured.** That interface loads a conversation over binary RPC with no REST request to observe; the extension now requests the REST detail of the conversation on screen itself. One live read was archived on 2026-12-24; re-reads after a send are not yet tried live.
- **The DeepSeek history list no longer stops after its first page.** It is paged by `lte_cursor`, as the site's own page does; a listing an older build stopped starts again from the top.
- **One failing conversation no longer holds a platform's queue.** After three failures in a row it is set aside until the others are done, and a conversation answering HTTP 404 or 410 stays owed, is asked again later and does not stop the platform unless twenty in a row say the same.
- **A ChatGPT tab that had sent nothing no longer stops the history leg for good.** With history backfill switched on, the account id is read from the signed-in session, and when it is still unknown the leg waits and tries again instead of suspending.
- **A slow native host is waited for.** Backfill coordination waits 30 seconds instead of 10, asks once more after a timeout, and no longer counts that failure against the conversation that was next.
- **A DeepSeek list position saved by an older build restarts the listing.**
- **A Dot's new messages are read until the end of the day.** The share of the daily cap held for them now follows the hours left (at most half the cap) instead of a fixed 48 requests, which could run out in the morning. The Dot list is read every six hours instead of hourly, and the later check of a stored transcript no longer uses that share. The cap itself is unchanged.
- **One daily cap per platform and install.** Every history ledger and the Dot job share one count, one drawn cap and one gap between requests, so two accounts or Dots do not add a second cap.
- **The signed-in ChatGPT account gets its own history ledger.** A ledger left by an older build that belonged to no account is no longer retried, another account's ledger waits for that account, and nothing already held is fetched twice.
- **A platform that was seen but is not collected has a status row, and two writes at once no longer drop a platform from the backfill list.**
- **Expected events stay out of the browser's error list.**
- **A platform that never ran is reported.** The status report says "history backfill has not run yet" instead of leaving the platform out.
- **Long Grok conversations are no longer refused before they are asked for.** The content request's body ceiling is 256 KiB instead of 4 KiB.

- **A hook failure a page stopped reporting is retracted.** A top document that
  half-installed, wrote that its hook had been replaced and then closed left the
  popup asserting a page-state that had stopped being asserted, and nothing
  could withdraw it: the remedy the popup offered reloads the embedder, not a
  top document on that origin. A page still in the state it reported re-reports
  it on a fixed interval, so a record whose observation has not been re-reported
  for five minutes is pruned before the popup builds its model. The window is
  absolute rather than a multiple of the reporting cadence, because the browser
  throttles background-tab timers to about once a minute and a genuinely broken
  but merely backgrounded page must never age out. The prune is scoped to the
  release channel: a dev and a stable build share one extension id and one
  storage area, so a stable popup can no longer delete the record a dev build
  is the only witness of.
- **A conversation list that never changes no longer ends an enumeration
  silently.** The guard that asks whether the parameter the engine advances
  actually moved ran for token paging and for one offset plan, but ChatGPT is
  offset-paged and the engine advances that offset itself. A server that ignores
  the parameter therefore returned the same page for ever — one page per tick,
  the same page back, nothing added, and every stored field still reading as
  healthy. Every offset-paged plan now asks, and an enumeration that stops
  making progress halts rather than reporting health.
- **An organization is no longer recorded as an account**, the extension half of
  the CLI fix above. claude.ai addresses every conversation by organization and
  two accounts can share one, so the value a capture recorded as its account was
  equal for both — a positive, false statement about who a conversation came
  from. Such a capture now records `organization-is-not-an-account` and creates
  no salt, the run lease answers `scope-names-an-organization` rather than the
  false "this plan declares no account axis", and the coverage page tells the
  three facts apart from the plan rather than from the record, so a lease an
  older build wrote cannot be read back as "the account this scope belongs to".
  The organization is not lost: it is in the bundle's own URL and it is still
  what the host coordinates by. It is the recording of it as an account that
  stops.
- **The account-switch sentence no longer prints a dangling quote.** The one
  sentence this feature ships — the popup's headline for a leg that stopped
  because a different account had been signed in — ended in a stray `"` inside
  a folded scalar in both language catalogues, so what the reader saw was the
  headline about a stopped capture with a quote mark hanging off the end. No
  gate reads locale prose, which is why this had to be caught by reading it.

#### Security

- **A copied profile is detected from its own future.** A profile copied, or
  restored from a backup, carries the install identity along with the rest of
  the browser's storage, so the copy and the original report under one id, and
  nothing in that storage can tell them apart. Each install keeps a counter that
  rises with every report and every delivery, and two live writers on one id
  eventually send a value the host has already recorded. That observation is
  sound only if one writer's values arrive in order, so a number alone is not
  the evidence: each allocation mints a random nonce beside its number and the
  two are sent together. One number under two different nonces is two writers
  reserving it independently, and marks the id until a new one is minted; the
  same pair twice is one allocation arriving twice and is answered as the
  duplicate it is. Order is evidence of nothing — a late value, a higher one and
  a retry are all accepted — because native messaging hands each message its own
  host process and a send that times out is retried. On detection, deliveries
  are answered with a retryable item-scope refusal so captures stay queued rather
  than being filed under an identity that cannot be attributed to one profile,
  and backfill claims stop. A number older than the host's recorded window is
  accepted without judgement, and the contract says so rather than reporting a
  comparison it did not make. Nothing rotates an identity on its own, because a
  restored backup or a renamed profile would then have the tool sever the wrong
  lineage. The staged status record's conflict flag is read and published inside
  one transaction, so a report delayed between its own observation and its file
  cannot erase a conflict a faster copy already published — a dashboard showing
  a clean install whose captures the host is refusing is the one direction this
  must not fail in.
- **Copied profiles are refused, and told how to fix themselves.** Every
  sealed record on the machine now carries the producing install's browser
  and profile label. A profile copy that delivers the same install id under a
  different browser, or under a profile name that differs from the one its
  user actually gave it, is refused with a non-retryable instruction to
  regenerate its identity, and while it keeps that id its captures stay
  queued rather than merging into the original's records. Naming a profile
  after captures made under no name remains the normal first-run flow and is
  never read as a conflict. What this catches is deliberately bounded, and the
  bound is honest: two copies that keep the identical browser and identical
  profile name are not distinguishable without a server, and the comparison
  only works inside this machine's stage.

### Menu bar (macOS)

A menu bar app joins the CLI and the extension. It ships as its own notarized
disk image with its own release steps, outside the CLI's asset set, carries no
version of its own (following the CLI's), and reads only the two JSON
surfaces described under CLI above, never the archive itself. It needs the CLI
on `PATH`, and macOS 13 or newer.

#### Added

- **The stage clean-up setting.** The app shows the policy, the last and next clean-up and its alarms, in the same words as `status`.

- **Archive status in the menu bar.** The app shows overall archive health,
  one conversation count, and it counts conversations, never a sum of
  destination copies or machine profiles, per-machine freshness, the
  per-source list
  behind a Show sources row, and a 30-day activity strip. A source counts as
  in use after activity on three distinct days, and the threshold that calls
  it stopped comes from its own observed cadence. Open dashboard starts
  `chat-stasher ui`. A failed refresh keeps the last good result visible with
  an Offline label, and an unknown count stays unknown on screen, never a
  zero. A machine with no activity index is its own condition on both
  surfaces: the popover says how many machines are missing one and that the
  coverage is incomplete, and the bar's health line counts those machines as
  needing attention rather than as silent.
- **Destination choice in Settings.** With several destinations configured,
  the app checks each one and shows the worst state by default; Settings can
  pin it to one named destination instead, a launch-time environment
  override still wins, and the destinations' conversation counts are never
  added together.
- **It names the CLI it found.** The app resolves the binary the way a
  `PATH` search does and runs that same file every time, and the About sheet
  names the absolute path and the version. Its states are distinct: no CLI
  found; a CLI too old to answer, which is an upgrade instruction; a current
  CLI whose config cannot be used, which is the credential or setup card,
  not an upgrade that would change nothing; and a failing read, which keeps
  the last good result. A headless one-line handshake exists for scripting
  the same check, and Settings also holds launch-at-login and silence
  thresholds.
- **Signing and notarization from one script.** The script builds in release,
  signs every executable it finds with the Hardened Runtime and a secure
  timestamp, verifies the result, submits the disk image to Apple's notary
  service, and staples and validates the ticket. It refuses rather than
  improvising when the Developer ID certificate or the notary credentials are
  absent, and a self-check command answers ready, missing, or could not
  tell, which is its own answer and not a pass.
- **The extension-report warning fires for every stale report.** Any install
  the dashboard's stale flag names is called out in the popover, not only one
  with three consecutive reporting days on record — an install that ticks
  every few minutes never establishes that cadence, so gating on it kept the
  common silent install out of this one surface while the dashboard flagged
  it. The line says the install is not reporting, and the sub-line names both
  causes of the stale flag, a report over 48 hours old and one whose time
  cannot be read, rather than quoting the 48 hours as if they were the only
  state the flag knows.

### Repository and release tooling

Nothing here is in the shipped binary.

- The README was rewritten for the person installing the tool, and the first
  reader-facing pages were added under docs/ covering the first archive, each
  platform, destinations, and privacy and security. Seven more followed —
  setup, schedule, cli, config, troubleshooting, how-it-works and support — so a
  reader can look up a first run, a flag, an exit code, a config key or a
  failure without reading the source, and the dashboard, the extension and the
  timer are described in one place rather than only in the README. Every
  command, flag, JSON field, exit code, path and status word in them was
  checked against a build of this tree. The engineering documents moved under
  docs-dev/, and a check now resolves every link between the project's own
  Markdown files, including the fragment on each link, so a moved file or a
  renamed heading fails a gate instead of rendering silently.
- A check that resolves the project's own Markdown was joined by one that reads
  tracked files for paths into a private working directory, because the policy
  forbidding them was adopted after some of them were written and nothing
  enforced it — nineteen files named one, and the worst published an absolute
  path into a scratch tree. The references are kept and so is their meaning;
  only the directory is dropped, so a report is named by its own filename and a
  competitor's source by the file being quoted rather than the directory this
  project cloned it into.
- The browser support matrix is generated from the same registry the native
  host installer reads, and one cell had published a link to a mirror of
  proprietary source. No vendor document for that row existed to link to
  instead, so the cell records its provenance in words: no vendor doc, the key
  carried from a third-party implementation, the source in the installer, the
  date it was read, and that it is not linked. The tier it sits in is unchanged
  on purpose. A cell with nothing recorded holds one plain hyphen rather than
  the typographic dash the tables carried, so the value survives any font or
  pipeline a copied table lands in and can be searched as text.
- Two registry steps the `0.5.0-rc.2` run tripped over are fixed. The crates
  registry's documented data-access refusal (HTTP 403) is no longer read as
  "that version is not published", which was the misread that could publish
  over an existing version, and npm's `latest` dist-tag is now compared
  numerically, so `0.9.0` cannot be restored over `0.10.0`. `latest` may be
  moved onto a release candidate only before the package's first stable
  release.
- The extension's end-to-end suite grows with what it protects. A Perplexity
  capture spec drives a real browser against a fake Perplexity that answers
  where the site's origin usually does, requires one bundle to reach the
  waiting area, and counts every request that tried to leave the machine,
  asserting none did. The privacy document's backfill summary now counts
  Perplexity among the platforms whose conversation text it can recover, with
  the long-conversation caveat the others carry. A second suite runs two
  extension installs, in two persistent browser profiles, against one real
  native host binary, so the multi-install story is tested by the same
  program the delivery path uses.
- A guide for coding agents working in this repository was added at its root,
  and its install path is the setup wizard, so an agent's first archive and
  its checks are the ones a person would run.
- The extension-reload test's fake DevTools server was given five seconds to
  report its port, which was enough on an idle machine and not on a shared CI
  runner starting a cold Node, so the gate failed there for a reason that had
  nothing to do with the code under test. The wait is now bounded at thirty
  seconds, a mock that has died ends the wait immediately instead of after the
  full budget, and a failure prints the mock's own output and says which of the
  two it was — a slow start and a broken mock were previously indistinguishable
  from the single line they shared.

## 0.5.0-rc.2 — 2026-09-25

A release candidate for `0.5.0`, cut so that these exact artifacts can be
installed and run before the version becomes stable. It is not what an
unqualified install gets: `scripts/install.sh` pins the newest stable release,
so reaching this one means naming it (`CHAT_STASHER_VERSION=0.5.0-rc.2`).

`0.5.0-rc.1` was tagged but never released: the Linux x86_64 static check
rejected the binary the build had just produced — a static one, which `file`
calls `static-pie linked` rather than `statically linked` — and the run ended
before anything was published.

Compared against `v0.4.0`, tagged 2026-09-24.

### CLI

#### Added

- **Linux and Windows binaries, not only macOS ones.** A Release now carries
  `chat-stasher-linux-x86_64` and `chat-stasher-linux-arm64` — static musl, so
  one binary covers every distribution — and `chat-stasher-windows-x86_64.exe`
  beside the two macOS binaries. `install.sh` installs the Linux artifacts: it
  reads the Release's `SHA256SUMS` **before** downloading anything, and starts
  the downloaded binary once before moving it into place, so a binary that
  matches its checksum but cannot start is refused and whatever was installed
  there before is left alone. Windows is not installed by that script — it is a
  POSIX `sh` script — so that branch prints the `.exe` asset to download instead.
  The version that command installs without being asked stays the newest stable
  release, so a Linux install of *this* release is the one that names it.
- **`npm install chat-stasher`.** An npm launcher package resolves a
  per-platform package carrying the released binary; the platform packages are
  assembled from a Release's own assets after their checksums are verified.
- **`cargo install chat-stasher`** installs the CLI from crates.io, and
  `cargo binstall chat-stasher` finds a prebuilt binary for every released
  target.
- **`chat-stasher setup`** walks through the first run. It scans local sources,
  then performs the local first save: two `run-once` passes (the first creates
  the encrypted local repository and its masterkey, the second proves that a pass
  with nothing new to archive adds nothing), a read of one session back out of
  the repository through the same store and query `search` uses, and the
  masterkey path with the instruction to copy it elsewhere. Copying it is
  confirmed by typing a sentence, which the walkthrough records as a declaration
  it cannot verify: nothing checks that a copy exists. A non-TTY run does the
  same work from named flags and prints one JSON object, including any missing
  named parameters. The destination and scheduler steps are still descriptive
  stubs.
- **`chat-stasher cache`** reports this machine's conversation-body cache: where
  it lives, the quota it must stay under (`[cache] max_bytes`, 2 GiB by default)
  and how much of it is in use; `cache clear` deletes every cached block. The
  cache holds the destination's own **ciphertext**, is disposable — losing it
  costs only speed — and is never consulted by `verify`, `export`, `dest-init`,
  `push` or `read --all-machines`, which read the destination itself because
  proving the destination intact is the point.
- **A read-only `has` request in the Native Messaging protocol.** The extension
  names a bundle's platform, session id and content fingerprint, and the host
  answers whether the stage already holds that exact content, looking only in the
  directory a `deliver` of that bundle would write to and taking no lock.
  `held: true`, `held: false` and a `nack` stay three separate outcomes: the
  middle one is an answer, the last one is a question that could not be asked,
  and "already archived" is never concluded from the extension's own memory.
- **A label per session in the activity index.** Each session's row now records
  what a list should call it: the harness's own title when it wrote one, else the
  head of the session's first user line, capped at 100 characters and flagged
  when the cap cut anything. `search --json` and the dashboard resolve the label
  from that row, and the honesty rules are the ones the tool already applies to
  time: content read with nothing label-able in it records an explicit "no label
  recorded", and an index written before labels existed reads as "label unknown"
  at machine level. Neither is an empty string, and neither is a guess.
- **`ui` picks the destination itself when the choice is unambiguous.** With
  exactly one `[destinations.<name>]` declared it opens that one; with several it
  opens the one the native host names, or lists the declared names and exits `2`
  when no default is recorded. `search`, `export` and `overview` still require
  the copy to be named, always.
- **`schedule install` and `schedule uninstall`** write and remove macOS launchd
  agents idempotently, one unit per configured destination (`--destination`).
  `schedule` without a subcommand still only renders.
- **An S3-compatible destination is documented end to end**, and a backend
  option value may be spelled `env:NAME`: it is read from the process
  environment at run time, so an access key and a secret need not be written into
  the config file.
- **A "no conversation content" state**, kept apart from "time unknown"
  everywhere. A session archived with no conversation content — an empty shard,
  or metadata lines such as a summary with no user or assistant message — is
  counted and listed separately, is never placed in a time bucket, and does not
  make an answer incomplete, because there is no conversation whose time could be
  missing. `overview` gains `summary.no_conversation_content_sessions` and its
  own section; `search` and `export` gain a distinct unplaced reason for it; the
  dashboard and the view JSON separate it too.
- **A partly-read range is no longer reported as a complete span.** A session
  whose records were read but not all of them placed in time keeps the bounds it
  did measure and records them as inner bounds: a window those bounds do not
  reach is answered "could not be placed" rather than "not selected", because the
  unplaced record may be stamped in that very window. A window the bounds do
  overlap is still a real match.
- **kimi-code conversation time**, read from the records the archive holds; and
  the harnesses whose conversation time was wrong — grok, gemini-cli, perplexity
  — now report the bounds they actually measured.

#### Changed

- `ui` now starts its server even when the archive read matched nothing: the
  destination is served as an honest empty page (`(this destination holds no
  sessions)` on a complete read; a floor sentence when parts were unreadable)
  instead of exiting `1` before any socket was bound. `ui` no longer exits
  `1`; a served read that could not complete still exits `3`.
- `chat-stasher ui` names machines that hold sessions but have no activity
  index on the HTML overview: a banner carrying exactly the machine list of
  the `machines_without_activity_index` API field, and their heatmap rows read
  as unknown — `?` cells with the reason and the `chat-stasher activity-index`
  repair command on the page — instead of a row of empty cells.
- **A config file that exists but cannot be used is no longer replaced by the
  built-in defaults.** A config that does not parse, a value of the wrong type,
  or a path that cannot be resolved stops every command that reads it with exit
  `3`, printing the file, the position and the reason. Continuing on the defaults
  would run a scheduled `push` exactly as if no destination had ever been
  declared. `doctor` is the one command that keeps going, and it lists the checks
  it therefore could not perform; an **absent** config file stays what it always
  was — the normal first run, which does use the defaults.
- **An unreadable `[cache]` section no longer takes the whole config with it**,
  and a section whose values cannot be read leaves the body cache **off**: a
  mistyped quota must not activate a cache nobody asked for.

#### Fixed

- `ui`'s `[ui] sessions : N in view / M in the archive` narration quoted the
  launch-filtered count as if it were the archive count; it now quotes the
  archive.
- **`verify` distinguishes failing to read from finishing a read.** An observed
  integrity mismatch still exits `1`; a verification that could not finish
  reading exits `3`, so its silence about everything else proves nothing.
- **The reader no longer renders a message without a bound or invents what it
  was not given.** A message renders at most 64 KiB, with the dropped byte count
  printed where the text stops and the raw shards one link away; a timestamp the
  reader had to interpret is labelled as interpreted rather than shown beside a
  recorded one as though the two were the same claim; a mixed turn keeps its
  recorded role; and the empty and window states say what they are.
- **codex and gemini-cli bodies render in the shape the archive actually holds**,
  and a message node that carried no content is no longer counted as one the
  reader failed to render.
- **`install.sh` is a POSIX script now.** It is documented as `curl -fsSL … | sh`,
  and on Debian and Ubuntu `sh` is dash, which rejects the bash-only constructs
  the script used — so the installer was broken for exactly the users its Linux
  artifacts exist for.
- **The activity index is repaired by a pass that pushes nothing**, instead of
  staying stale until something else changed.
- **A Windows config path is repaired as a path**, control escapes and all,
  rather than as a string.
- **The string scanner knows a character literal is not a string**, so an
  apostrophe in a comment no longer derails what it reads.
- **Claude Code's own metadata timestamps are ignored** when conversation time
  is derived.

#### Security

- **The reader refuses a link target it cannot call local.** The predicate tested
  the first byte, so a target beginning `//` — a protocol-relative URL, which a
  browser resolves against the page's own scheme — and the `/\` and `\\` forms
  it maps to were emitted as links. A fragment is local, and a path is local only
  when the byte after its leading `/` is neither `/` nor `\`; anything else is
  printed as text, which is what the page's own footer claims happens.
- **The body cache refuses to write or delete outside a directory it created.**
  Clearing the cache, or evicting to stay under its quota, cannot be aimed
  elsewhere by a path in the config; a component that cannot be inspected refuses
  the operation rather than being read as absent.
- **Backend credentials can come from the environment** (`env:NAME`), so they
  need not be stored in the config file, and the documented S3 configuration sets
  both switches that stop the backend from looking for credentials anywhere the
  user did not name — the ambient AWS environment and profiles, and the instance
  metadata service. A missing or mistyped credential cannot then quietly
  authenticate as the machine's instance role.

### Browser extension

The extension has its own version, and this candidate does not move it: the zip
attached to this Release is built on the stable channel and named
`chat-stasher-extension-0.2.0.zip`, the same version the previous Release
carried. Everything below is in that zip.

#### Added

- **A coverage page** — a standalone extension page, plus a summary card in the
  popup — that shows what the extension knows about its own backfill, per
  platform and account scope: how much is owed, what has been settled, what was
  skipped and why. Its wording is held to the state the model actually reported,
  a total says where it came from, a truncated list's count is marked as a lower
  bound, and a scope that is unregistered is named as such even while it still
  owes work.
- **Speed presets** — gentle (the default), standard and faster — wired to the
  backfill leg's caps, and a doubled rate for platforms on the stable channel.
- **Target-registry cap evictions are recorded durably**, shown in the popup and
  disclosed in the privacy document, instead of being a silent eviction.
- **`Retry-After` is honoured on 429/503 responses**, including a response whose
  body cannot be read, and list-only pages are paced accordingly. A value that is
  not an HTTP date is rejected before it can be parsed into something else.

#### Changed

- **Backfill no longer trusts its own record of what it delivered.** A capture is
  treated as already archived only when the host answers `has` with `held: true`
  for that capture's own fingerprint; a remembered "we stored this" survives the
  archive being replaced or restored at the same path, and the conversation would
  then be settled as archived without a byte reaching the new archive. A
  delivery is also keyed by the destination that acknowledged it, so two
  destinations do not settle each other's work.
- **A repeated later page halts the leg**, not only a repeated first page, and a
  re-enumeration that legitimately repeats is no longer read as a changed
  response shape.
- **Each conversation's own list time is recorded**, and it is kept when its debt
  is settled, so a long backfill does not restamp conversations with the time it
  finished.

#### Fixed

- The retry bucket is worded from the reasons it actually holds, and the popup
  card and chart geometry are grounded on real surfaces — month labels stay
  inside the chart, and the duplicate-skip sentence the view could never reach is
  gone.

### Repository and release tooling

Nothing here is in the shipped binary.

- The release workflow reconciles a re-run's assets instead of growing the set:
  every asset the run does not stage is deleted first, the staged files are
  uploaded over them, and the run fails unless the Release's asset set then
  equals the staged set exactly.
- It assembles the npm packages from the Release's own assets and publishes them
  (`next` for an rc, `latest` for a stable tag), then publishes the crate to
  crates.io, skipping an exact version that is already published — and it refuses
  a run whose ref is a branch rather than a tag, or whose tag disagrees with
  `Cargo.toml`.
- The Homebrew tap update is automated behind a token: it opens a draft pull
  request against the tap and never merges, so the tap cannot make a release
  fail and a release cannot reach the tap unreviewed.
- The committed support tables (`scripts/support-matrix/short-table.md` and
  `full-table.md`) are generated from the harness registry and the extension's
  platform table, and CI fails when they go stale against either input.
- A Linux end-to-end smoke test drives `doctor` → `init` → `run-once` → `read` →
  `overview` → `schedule` against synthetic histories, and the installer's own
  self-test now runs in CI, including its `dash` cases.
- Several documents stopped promising Linux binaries that no Release carried, and
  the Homebrew surface's claims about Linux were corrected.

## 0.4.0 — 2026-09-24

### CLI

#### Added

- `activity-index --rebuild --destination … --machine …` rebuilds that machine's
  activity index from every archived snapshot. It is safe to rerun but starts
  over rather than resuming, and restarts if the same machine pushes during the
  rebuild. From issue #2.
- `search --json` and export manifests report per-machine recall with
  `located`, `time_unknown` and `index_trusted`; daily manifest entries also
  report `unknown_anywhere`. A `WARN` goes to stderr when at least half of a
  machine's candidate sessions have unknown time. From issue #2.
- `overview` and `status --destination …` show each machine's last writer
  version and flag versions behind the newest writer.

#### Changed

- Conversation time is now derived from message timestamps for ChatGPT, Claude,
  Gemini, DeepSeek, Grok, Perplexity and Kimi web captures. Export manifests
  mark `time_source` as `messages` or `list-updated`, and numeric epochs are
  interpreted as absolute timestamps. From issue #3.

#### Fixed

- `install-native-host --stage …` appends with the file's dominant line ending
  and refuses a dotted or implicit `stage` table.

### Browser extension (first stable release, 0.2.0)

#### Added

- Stable releases now ship the extension for ChatGPT, Claude, DeepSeek, Gemini
  and Grok; Perplexity and Kimi are available in development builds.
- Perplexity conversation bodies can be archived in development builds when the
  response proves the body is complete; incomplete or unproven bodies are
  refused.

#### Changed

- Claude history backfill now archives verified active branches, re-lists once
  to recover conversations an earlier walk dropped, and works from a newly
  opened `claude.ai/new` page by resolving its organization from that page.
- Gemini history listing now continues beyond the former request-body size cap.
- Backfill rotates fairly across platforms and accounts by least-recent service.
  Turning it off is honored during an active run, and the popup switch sends
  alarm changes through the worker's single synchronization queue.

#### Fixed

- An empty conversation no longer stops platform backfill: its id stays owed
  until a real body is archived, while three consecutive empty bodies halt the
  run as a signal that the endpoint may have changed.

## 0.3.0 — 2026-09-24

Compared against `v0.2.0`, tagged 2026-09-12.

### Added

- **`export --out <dir>`** writes the sessions a query selects to files:
  `<out>/<machine>/<harness>/<session-id>.jsonl` holds each session's archived
  lines in their native format, byte-identical to what `read` returns for it,
  and `<out>/manifest.json` records per session its machine, harness, id, first
  and last message time, shard count, bytes written, sha256 of the file on disk
  and the filters that were applied — plus the sessions no filter could place,
  the machines whose activity index could not be read, the sessions that could
  not be written, and the run's exit status. Selection is `search`'s own code
  path, so the written set equals what `search` reports for the same flags.
  `--dry-run` prints the cost and writes nothing. `--turns user` keeps only the
  user's own lines and only for harnesses whose format makes that certain;
  elsewhere every line is written and the session records
  `turns_filter: "not-supported"`. `--trim-to-window` also drops individual
  lines whose own timestamp falls outside the window; a line whose time cannot
  be read is kept and counted in the manifest's `untimed_lines`, and the flag is
  refused outright if no window was given. Exit codes match `search`'s. From
  issue #1.
- **The native messaging host now works.** At `v0.2.0`, `native-host` without
  `--self-test` printed "the stdio message loop is not implemented in this
  build" and exited 2. It now reads one length-prefixed request frame and writes
  one response frame, answering `hello`, `deliver`, and two read-only requests:
  `summary` (session counts in the stage, in the last 24 hours, and by harness,
  plus the last successful push — counts and timestamps, never text, titles or
  session ids) and `open_dashboard` (starts `chat-stasher ui` and returns its
  per-launch URL, including the access token, to the calling extension only;
  never logged, never written to disk). A `summary` or `open_dashboard` request
  carrying any field beyond `protocol` and `type` is refused with `bad-request`;
  `hello` and `deliver` ignore fields the protocol does not define, because
  refusing one would reject a real conversation for a reason no document states.
- **`install-native-host --stage <dir>`** records the stage a browser-spawned
  host is allowed to write to, as `[native_host] stage` in the config. The
  directory must already exist and be a directory — the host never creates a
  stage — the edit preserves the config file's comments and everything else in
  it, and the flag cannot be combined with `--uninstall`.
- **`doctor` reports whether the Native Messaging host is usable**, as a new
  `D8` section: the browser-side registration on this machine and the stage
  `[native_host]` points at. Read-only, like the rest of `doctor`.
- **`search` filters on conversation time.** `--day <local date>`, or
  `--since`/`--until` for a range, matches a session when its own activity
  interval intersects the window. A session whose time is unknown is listed
  separately with the reason rather than dropped, and while a window is active
  the exit code is `3` rather than `1`, because "0 matched" is then unproven.
  `--harness <id>[,<id>…]` matches the leading `.`/`~` segment of an archived
  session id — the same shared filter `export` takes — and a session whose id
  carries no harness prefix cannot answer that question, so it is listed as
  unplaced rather than counted as a non-match. `--json` prints one object on
  stdout in place of the human report, keeping matched, not-matched and
  could-not-be-placed as separate fields so a consumer cannot read an unknown as
  an absence. `search` is also the dry run of `export`, and both build their
  filter from one shared set of flags.
- **Kimi Code** is a known harness. Kimi Code names a session by its directory
  and always calls the transcript `wire.jsonl`, so the registry cell declares
  that shape: the native id comes from the session directory, and only
  `agents/main/wire.jsonl` under it is read. Everything beside the transcript —
  `state.json`, `logs/`, the home-level index — stays out.

### Changed

- **BREAKING — `search --since-unix` / `--until-unix` no longer bound the same
  thing.** The two flags still exist and still take unix seconds, but at `v0.2.0`
  they bounded a session's *rustic snapshot time*; they now bound that session's
  own conversation interval, and they are deprecated in favour of `--day`,
  `--since` and `--until` (local calendar days), which mean the same thing. A
  saved command that passed a snapshot time therefore selects a different set of
  sessions, and it can both gain and lose sessions: the old test asked whether
  the snapshot time fell inside the window, the new one whether the
  conversation's own interval overlaps it, so a conversation written before a
  later snapshot can now match a window the snapshot missed, and the reverse. A
  session whose time cannot be read is no longer compared at all but listed as
  unplaced, which makes the exit code `3` rather than `0`/`1`.
  **What to do:** re-run the command, read the hits, and move the bounds to
  `--day`/`--since`/`--until`. The flags print a deprecation notice on stderr and
  are removed in the next release.
- **`ui` replaces `view`.** `ui` opens the archive dashboard (totals, a
  per-machine health row, a machine × source matrix, a weekly activity
  heatmap) on `127.0.0.1`; a click through to a session fetches and decrypts its
  text, and prints the byte cost first. `view` remains as a deprecated alias for
  one release: it prints a one-line notice on stderr and behaves identically.
- The Windows discovery root is derived from the home directory instead of being
  read from the process environment. `nativehost::default_root` is now pure —
  the same `(platform, home)` gives the same answer on every machine, so a test
  with a temporary home, or a `--target-root` probe, gets an answer about *that*
  home — and the environment is consulted in exactly one place, `machine_root`,
  which `install-native-host` uses for its default root, so no manifest lands
  anywhere new. That is the native-host path only: the scanner's Windows *cache*
  directory still reads `%LOCALAPPDATA%`, because that cache is a known folder
  rather than a child of `$HOME`.

### Fixed

- `export` refuses to write through a symlink below `--out`. With `--force` on
  an `--out` holding a pre-existing component that pointed outside `--out`,
  archived content landed outside the directory the user named. A component that
  cannot be inspected also refuses the write: "unreadable" is not "absent".
- The dashboard's accepted connection no longer inherits the listener's
  non-blocking mode, and a narration failure is no longer fatal to a dashboard
  whose output is a socket.
- The `reload` dev cycle: repeatable unpacked reloads with normalized build
  numbers, a recoverable swap window, and cleanup failures reported instead of
  swallowed.

### Repository and release tooling

Nothing here is in the shipped binary.

- Commit messages, pull requests, issues, comments and docs must be English, and
  a `scripts/hooks/commit-msg` hook plus a CI job enforce it. The one exception
  is `apps/extension/locales/zh_CN.yml`.
- `scripts/relocate-citations.py` moves `file:line` citations across a merge
  mechanically, and refuses any citation whose new position is not forced, so a
  citation is never quietly pointed at the wrong line.
- `scripts/check-citation-drift.py` now also scans `contracts/`, and the drift
  self-test was repaired.
- `scripts/dev/reload-extension.sh` and its test were added to the gates.
