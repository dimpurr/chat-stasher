# Configuration reference

<!-- RELEASE GATE: the file:/env-file:/keychain: credential forms and the full-text index row are merged after 0.5.0-rc.2. -->

chat-stasher reads one file: `~/.config/chat-stasher/config.toml` (or `$XDG_CONFIG_HOME/chat-stasher/config.toml` when that variable is set). **Every setting is optional.** With no file at all, chat-stasher uses the defaults below, and that is the normal state on a first run.

`chat-stasher init` writes the file with every setting present as a comment, and never overwrites a file that exists.

## How the file is read

| Rule | Detail |
|---|---|
| Errors stop the command | A file that exists must be valid. A typo stops every command that reads it, naming the file, the line and the reason. To fall back to the defaults, move the file aside instead of leaving it broken. |
| `~` in paths | A leading `~/` is your home folder, and `~` alone is too. On Windows, `~\` works as well. `~username` is refused. |
| No silent substitution | A path that cannot be resolved stops the command and names the setting. It is never replaced with a default, and a folder named `~` is never created. |
| Windows paths | Write them in single quotes (`'C:\Users\me\…'`), because `\` is an escape character inside double quotes. A path pasted into double quotes still loads, with a warning. |
| Command line wins | A flag such as `--repo`, `--key-file` or `--connections` overrides the matching setting for that one command. |
| Environment override for the metadata cache | `CHAT_STASHER_RUSTIC_CACHE_DIR` names the metadata cache root for this run and wins over the file's `rustic_cache_dir` (a destination's own `cache_dir` still wins over it). It exists for a run whose cache must not land in the user's cache directory — a CI job, or a sandbox with a read-only home — and it is the only spelling that works on Windows, where rustic's default root comes from the Known Folder API and no environment variable moves it. An empty value counts as unset. This override affects only rustic's metadata cache; the body cache uses `[cache].dir` or its platform cache default. |

## Top-level settings

| Key | Default | Meaning |
|---|---|---|
| `archive_root` | unset | A path for archived snapshots. `doctor` is the only command that reads it today: when no `rustic_repo` is set, it is the label that command uses for the single-destination case. The archive itself is `rustic_repo`. |
| `rustic_repo` | `~/.local/share/chat-stasher/repo` | The local archive used when no destination is declared. |
| `rustic_key_file` | `~/.local/share/chat-stasher/masterkey.json` | Its key file, created with the archive. This key opens the **local** archive only: each destination has a key file of its own, defaulting to `~/.local/share/chat-stasher/masterkey-<destination>.json` and set with that destination's `key_file`. |
| `rustic_connections` | `4` | Concurrency for archive reads and writes. Maximum `10`. Raising it has not been measured to help. |
| `rustic_cache_dir` | the platform cache folder, under `rustic` | Where archive **metadata** is cached. Never holds conversation data. |
| `rustic_no_cache` | `false` | Turn that metadata cache off. Nothing is lost; each command re-reads metadata instead. |
| `backup_interval_secs` | `3600` | How often the timer runs. Read when the timer is rendered, so run `schedule install` again after changing it. |
| `run_budget_secs` | same as `backup_interval_secs` | The wall-time budget one `run-once` pass should fit inside. The pass records it beside its own duration in `run-state.json` (`status` shows both, plus whether the round ran over), and a pass more than 50% over budget writes a WARN to the scheduled log's error half naming the duration, the budget and the slowest phase. `0` is refused. See [schedule.md](schedule.md). |
| `push_only_if_changed` | `true` | Skip the push when nothing changed, and tell `dest-init` not to publish a snapshot the destination already holds. With `false`, an hourly `run-once` and every `dest-init` write a snapshot even when nothing changed (each snapshot costs a little metadata). An explicit `push` always records the stage as it stands. |
| `opencode_full_sweep_start_hour` | `0` | First local hour of the nightly opencode full re-read window. Once a day, the first pass inside `[start, end)` re-reads every opencode session instead of skipping by cursor, catching rewrites that moved no timestamp; a missed window still triggers a sweep when the last one falls too far behind. The window may wrap midnight; setting both hours the same turns the nightly off. |
| `opencode_full_sweep_end_hour` | `5` | One past the last local hour of that window. |
| `machine` | unset | Pin this machine's partition name in the archive. New installs leave it unset: a random identity is generated on the first run. Set it only to keep writing to a partition an older install created. |
| `claude_projects_dir` | `~/.claude/projects` | Where Claude Code keeps sessions. |
| `codex_sessions_dir` | `~/.codex/sessions` | Where Codex CLI keeps sessions. |

Local paths follow `XDG_DATA_HOME` when it is set.

## `[sources]`

Which tools' sessions are collected. Keys are the same tool ids as `[harness_roots]`; each value is `"on"` or `"off"`:

```toml
[sources]
claude-code = "on"
codex = "off"
```

- A tool with no line is **pending**: nobody has decided, and nothing is collected from it. A file with no `[sources]` table at all means no tool has been chosen yet.
- A path you state in `[harness_roots]` counts as `"on"` for that tool when it has no line here. An explicit `"off"` wins over a stated path.
- A value other than `"on"` or `"off"` makes the whole file unusable, so a typo is never read as a choice.
- `chat-stasher setup` and `chat-stasher sources` write this table and keep everything else in the file as you wrote it. `"off"` stops new collection and deletes nothing already archived or staged.

## `[harness_roots]`

Tells the scanner where a tool keeps its sessions, when that is not where the built-in registry looks, or when the registry has no verified path for your system. Keys are tool ids:

| Id | Tool | | Id | Tool |
|---|---|---|---|---|
| `claude-code` | Claude Code | | `github-copilot-cli` | GitHub Copilot CLI |
| `codex` | OpenAI Codex CLI | | `aider` | aider |
| `gemini-cli` | Gemini CLI | | `crush` | crush |
| `opencode` | opencode | | `zed` | Zed |
| `cursor` | Cursor | | `continue` | Continue |
| `grok` | Grok (xAI CLI) | | `kimi-code` | Kimi Code |
| `grok-bot` | Grok Bot desktop app | | `hermes-agent` | Hermes Agent |
| `kilo` | Kilo | | | |

```toml
[harness_roots]
cursor = "~/.config/Cursor/User/globalStorage/state.vscdb"
opencode = "~/.local/share/opencode/opencode.db"
```

- For a tool that stores one database file, give the file. For a tool that stores a folder of sessions, give the folder.
- `grok-bot` accepts the app-support directory; its reader locates `sand-client-persistence` below it, decodes the app's base32-named state blobs, and archives observed replica rows as partial data with sequence gaps recorded (positions before the first observed row included). It is available on macOS only. A row the app rewrites in place is archived as an additional variant of that sequence, never as a replacement.
- `hermes-agent` accepts the `state.db` file. Its legacy `~/.hermes/sessions` compatibility sources are scanned when no root is set here; a root you set is the whole source, and the default home paths are not consulted around it.
- `aider` keeps its history in each project, not in your home directory, so the registry cannot name one place: give a folder that holds your projects (or one project) and every `.aider.chat.history.md` below it is archived as its own session. Only that file name is read — other markdown, `.aider.input.history` and `.aider.llm.history` are not. Because the file name is the same in every project, a session's id is a digest of the folder it sits in; the folder path itself is not written into the id.
- `crush` is listed above so a root you write is accepted, but nothing is collected from it: `crush.db` is a live SQLite database and this build has no reader for it (see the support table).
- A tool whose source is several roots (Claude Code's desktop Cowork store and Codex's archived threads each have their own row in the support table) names one root with the tool id plus the root id: `claude-code:claude-desktop-cowork = "…"`. The plain tool id keeps naming the tool's own primary store — `claude-code` is the CLI store, `codex` the active sessions — and the other roots keep looking at their registered locations.
- A path you write here is always looked at, even where the registry has no verified path for your system.
- A path that does not exist is reported as *unknown*, never as "0 sessions".

[support.md](support.md) lists the path the registry uses for each tool and system.

## `[harness_extra_roots]`

Homes of a tool that are scanned **in addition to** its normal store. Use it when another program runs the tool with a home of its own, for example a second `CODEX_HOME`:

```toml
[harness_extra_roots]
codex = ["~/path/to/another-codex-home"]
```

- Each entry is the home directory itself, what the tool's home variable would name. A Codex entry brings its `sessions/` and `archived_sessions/`, and moving a thread between the two behaves as in the default home.
- The default store, `[harness_roots]` and `CODEX_HOME` keep working as before. An exported `CODEX_HOME` moves the default home only, never a home listed here.
- A listed home that is missing, unreadable or holds neither directory makes that tool's count **unknown** (shown as a lower bound beside the other roots), never `0`.
- The same rollout in two places is one session when the copies are identical or one is a shorter beginning of the other. Copies that have diverged are separate sessions: a copy is appended to an archived session only when it provably continues the bytes already archived there, and any other branch gets its own id, `<id>-fork-<8 hex>`. A copy whose place cannot be proven is reported as unread and nothing is archived from it; that pass ends as incomplete.
- Entries must be absolute or start with `~/`.
- The list does not turn a tool on: it still needs `"on"` under `[sources]` (or a `[harness_roots]` path).
- Supported for tools whose registry entry names a home variable and keeps one file per session (Codex is the tested case). For any other tool the entry is reported as unknown, not ignored.

## `[stage]`

Where the stage is, and whether backup runs may clean it up. See [schedule.md](schedule.md#cleaning-up-the-stage).

```toml
[stage]
path = "~/stash/chat-stasher/stage"
reclaim = "auto"
# reclaim_every_days = 1
# warn_over = "10GiB"
```

| Key | Meaning |
|---|---|
| `path` | The stage. `--stage` on a command wins over it, and it wins over `[native_host] stage`. `status` reports it when the two keys name different directories. |
| `reclaim` | `auto`: after a backup run, remove staged session bodies the archive is proven to hold. `off`: keep them; `reclaim-stage --apply`, and so an installed weekly job, then deletes nothing (exit `1`) unless given `--even-if-off`. Switching back to `auto` waits as long as the first clean-up did before anything is removed. Absent: an installed weekly reclaim job for this stage keeps working; otherwise nothing is deleted and `status` asks you to answer. `chat-stasher stage reclaim auto\|off` writes it, for the directory `path` names only. |
| `reclaim_every_days` | Days between automatic clean-ups, 1 to 90, the wait before the first one included. Without it: every day, the first one seven days after `auto` is switched on. |
| `warn_over` | Stage size alarm. It never stops or forces anything. Wins over `[reclaim] stage_cap_bytes`. Default 10 GiB. |

An unknown key or value here stops the clean-up (`reclaim-stage --apply` included) and is shown as an error on every surface. The backup still runs.

## `[destinations.<name>]`

One table per place a copy of your archive lives. Each is a **full copy with its own key**, never a share of one. Setup for each kind is in [destinations.md](destinations.md).

> [!IMPORTANT]
> Once any destination is declared, every command that reads or writes an archive needs `--destination <name>` (or `--repo`). There is no default. The dashboard is the one exception: see [`[native_host]`](#native_host).

| Key | Default | Meaning |
|---|---|---|
| `repo` | the top-level default | Where the archive is. A local path, `opendal:s3`, `opendal:sftp`, or `rest:…` (accepted, not verified). |
| `key_file` | the top-level default | This destination's key file. Created on its first `dest-init`. Use a different file for each destination, and back each one up. |
| `connections` | `4` | Concurrency for this destination. |
| `cache_dir` | the platform default | This destination's metadata cache folder. |
| `no_cache` | `false` | Turn this destination's metadata cache off. |

### `[destinations.<name>.options]`

Passed to the storage backend as written. The keys depend on the kind:

| Kind | Keys |
|---|---|
| `opendal:s3` (R2 and other S3-compatible services) | `endpoint`, `bucket`, `region` (**required**; `"auto"` for R2), `access_key_id`, `secret_access_key`, `disable_config_load = "true"` (recommended: ignore AWS credentials elsewhere on the machine), `root` (optional folder prefix) |
| `opendal:sftp` | `endpoint` (`ssh://<host>:<port>`), `user`, `key` (a private key path; optional with an ssh agent), `root`, `known_hosts_strategy` (optional: `strict` by default, `add`, or `accept`) |

Leave S3 features R2 does not implement, such as `checksum_algorithm`, `default_acl` and `enable_request_payer`, unset.

### Credentials in options

Any option value can be a **reference** instead of the secret itself:

| Form | Read from | When it cannot be read |
|---|---|---|
| a literal value | the config file itself. `chmod 600` the file. | n/a |
| `env:NAME` | the environment variable `NAME` of the running process | The option is **dropped** with a warning naming the option and variable. The command then fails to authenticate. |
| `file:PATH` | the whole file, with one trailing newline removed | The config is **refused**, naming the option and the path. |
| `env-file:PATH:NAME` | the `NAME=` line of a dotenv-style file. `#` comments, an `export ` prefix and matching quotes are accepted. | Refused, as above. |
| `keychain:ACCOUNT` / `keychain:SERVICE:ACCOUNT` | macOS only: a generic password in the login keychain. `SERVICE` defaults to `chat-stasher`. | Refused, as above. |

Errors name the reference, never the secret. A timer does not see your shell's environment, so use `file:`, `env-file:` or `keychain:` for any destination a timer pushes to. See [schedule.md → Credentials a timer can reach](schedule.md#credentials-a-timer-can-reach).

### Example

```toml
[destinations.laptop]
repo = "~/.local/share/chat-stasher/repo"
key_file = "~/.local/share/chat-stasher/masterkey.json"

[destinations.r2]
repo = "opendal:s3"
key_file = "~/.local/share/chat-stasher/masterkey-r2.json"

[destinations.r2.options]
endpoint = "https://<account-id>.r2.cloudflarestorage.com"
bucket = "<bucket>"
region = "auto"
access_key_id = "file:~/.config/chat-stasher/r2-access-key-id"
secret_access_key = "keychain:r2"
disable_config_load = "true"
```

## `[native_host]`

Settings for the browser host. Both keys are optional.

| Key | Written by | Meaning |
|---|---|---|
| `stage` | `install-native-host --stage <dir>` | The **absolute** path of the stage the host delivers into. The host never creates it. If it is missing, deliveries are refused and captures wait in the extension. |
| `destination` | you, by hand | The destination the popup's **Open dashboard** opens, and the one `chat-stasher ui` opens when several are declared and none is named. Must be a declared destination. Without it, **Open dashboard** does not work, even with only one destination declared. |

```toml
[native_host]
stage = "/Users/me/stash/chat-stasher/stage"
destination = "r2"
```

`install-native-host` edits only its own key, and keeps the file's comments and everything else in it.

## `[cache]`

This machine's **body cache** may retain bodies fetched by eligible single-session reads as the destination's own encrypted bytes, so a repeat read can use the local copy. Nothing is decrypted to store it, and every entry is re-checked before use. One quota covers every destination.

| Key | Default | Meaning |
|---|---|---|
| `max_bytes` | `"2GiB"` | The quota. Plain bytes or a unit: `"50GB"` is 50 × 10⁹, `"50GiB"` is 50 × 2³⁰. `0` turns the cache off. |
| `dir` | the platform cache folder (`~/Library/Caches/chat-stasher/body` on macOS; `$XDG_CACHE_HOME/chat-stasher/body` or `~/.cache/chat-stasher/body` on Linux; `%LOCALAPPDATA%\chat-stasher\body` on Windows) | Where entries live. The platform default follows the operating system's cache directory; set this key to choose another location. |

- The quota counts entry files and temporary files being written, not filesystem overhead. After a store, least recently used entries are evicted as needed to bring those counted bytes within quota — once they can be evicted safely: a temporary file still being written counts, but is left alone until it is stale, and a cache nothing can be evicted from (a read-only mount, a permission the cache cannot override) stays over quota, which `doctor` reports against the quota.
- A session larger than a tenth of the quota is read without being stored.
- Single-session reads (`read --session` and the dashboard's session load) may use the cache. `verify`, `export`, `dest-init`, `push`, `read --all-machines` and index rebuilds never use it, in either direction.
- A `[cache]` section with an unreadable value turns the cache **off** instead of guessing, and `doctor` says why.
- `chat-stasher cache` shows what it holds, and `chat-stasher cache clear` empties it.

## `[pull.letta]`

Declares the Letta API-pull producer for the scheduled pass: with this
section present, every `run-once` pass pulls the producer **before** its
collect step, so the hourly job archives Letta without a separate command.
`chat-stasher pull letta` (see [pull.md](pull.md)) is unchanged and reads
the same pipeline. The section rejects unknown keys: a provider this build
does not know must not look declared while silently never being pulled.

| Key | Default | Meaning |
|---|---|---|
| `account_id` | (required) | The stable provider account ID you chose, independent of the API key. Never logged. |
| `inbox` | (required) | The local inbox directory the producer's `inbox@3` bundles are published into. Keep it stable across runs. |
| `api_key` | (unset → the environment) | The credential the pull authenticates with: a literal, or a `file:PATH`, `env-file:PATH:NAME` or `keychain:ACCOUNT` reference — the same forms destination options accept, fail-closed the same way. A timer sees no login shell, so this is the form the hourly pass can actually reach; without it the pull reads `LETTA_API_KEY` from the environment, which `schedule install`, `status`, `doctor` and the menu bar flag as unreachable by the timer. Never logged. |
| `state` | `~/.local/share/chat-stasher/state/api-pull/letta` | Durable private producer state. Preserve it across restores: its identity salt keeps the account's derived tenant stable across key rotation. |
| `pace_ms` | `1000` | Serial request pacing. The unattended pass accepts **1000–60000** (at least one request per second — an unattended job never hammers the provider); the interactive `pull letta` command accepts 0–60000. |
| `budget_seconds` | `600` | Whole-pass wall-clock budget, shared by the walk and the archive-proof phase. The unattended pass accepts **1–2700** (45 minutes, below the hourly period, so one pass can never contend with its own successor); the interactive command accepts 1–3600. |
| `page_size` | `100` | Rows requested per page. Accepts **100–200** only — the provider rejects larger agent-history pages. |

A declaration that cannot be honoured (a missing key, a value outside the
band) stops the pass's pull with the config key named, and the whole pass
ends with exit 3 ("did not finish reading") while the local archive cycle
still runs: a partly-read producer is never reported as an empty one.

## `[mirror]`

Declares this machine's **local mirror**: a byte-exact, file-by-file copy
of one declared destination's whole repository (everything except
`locks/`, which this build never holds), kept on local disk under
`~/.local/share/chat-stasher/mirror/<name>`. Nothing is decrypted to copy
it — the copy is the destination's own ciphertext, and `keys/` is copied
verbatim, which is the same encrypted master key the destination already
uses, not a new one. For the command itself see [cli.md](cli.md#mirror).

Enabling this section is what moves **reads**, not just copying: `read`,
`search`, `export`, `index build` and the `ui` dashboard answer the
mirrored destination's bytes from this local copy first, falling back to
the remote for each file the copy does not hold yet (a mid-fill mirror is
an ordinary partial copy, and the fallback is quiet per-file progress —
the report's `mirror served` line counts which files each side served).
A machine with the mirror enabled can read sessions **offline**: with the
remote gone, listings fall back to the copy too. Two things stay the
remote's own while it can be asked: file *presence* (which files exist is
the remote's word, so a behind copy never silently shrinks what a search
sees), and `verify`, which never certifies anything from the copy — a
copy may not grade itself. Where reads happened, the answer is dated by
the copy: the ui and report lines show "the local copy as of HH:MM" (the
last completed sync), and a copy that outlived its section or its switch
still says so when read directly. One corruption rule keeps the copy
honest: a file that is present but unreadable on the copy (disk damage)
is a hard failure that stops the read with the file's name and the repair
(`mirror sync` re-downloads a file that no longer hashes to its name) —
it is never quietly replaced from the remote mid-read.

The `--offline` switch (`read`, `export`, `verify`) takes the fallback
away for one run: the destination is not contacted at all — its backend
is never even built — and every byte comes from the copy and the local
caches, with `served from mirror` on the output and a "did not finish"
exit (`3`, never an empty result or a claimed absence) for anything the
copy cannot serve. `verify --offline` is the switch's one exception to
"never certifies anything from the copy": it certifies the copy, by name,
and words the verdict that way — an online `verify` still never consults
it.

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `false` | The switch. A machine that declares no section, or sets this false, mirrors nothing and reads only the remote — the read behaviour above is the switch's, not a separate one. Turning it off only stops copying: the existing local copy is left in place untouched, and deleting it is a separate, manual step (re-enabling later downloads the whole copy again). |
| `mirror_of` | (required) | The declared destination to mirror, by name. One mirror per machine: repointing this key is safe — the old record is expired rather than inherited (the state file names the destination it was built for, and coverage answers only for that name). |
| `min_free_gib` | `max(10, min(5% of the volume's capacity, 20))` | The free-space floor for the mirror's volume, in GiB (0 or more; a negative value is a usage error, exit 2). Before each round copies files, the remaining download plus this floor must fit in the free space, or the round refuses; while copying, the floor is checked before each file, counting that file's size. If the volume's capacity cannot be measured, the default floor is 10 GiB. The 20 GiB cap keeps the percentage term of the default from demanding ever more headroom on a large disk; setting this key always wins over the default. If free space cannot be read while copying, the round refuses instead of writing toward a disk that might be full; rerun after the volume answers again. |

- The scheduled pass runs the copy after its push, inside the round's
  leftover budget; `mirror sync` runs the same round on demand. A first
  fill of a large repository spans several rounds and `status` shows its
  progress — a round that stops early (budget, disk floor, remote
  readability) is a pause, not a failure, and the next round resumes.
- What the copy keeps is visible without running anything: `status`
  prints one `[mirror]` line and `doctor` a whole `D13` section — the
  copy's size on disk, when the last sync completed (with its age), how
  many snapshots the last completed round's record does not hold
  closure-complete, and how many orphan files the mirror still carries.
  These are the settled four: the same sentence family, with one
  wording, appears in `status`, in `doctor` and in the menu bar app. A
  first sync reads as exactly that (`first sync … in progress:
  downloaded A of X (a%), of which B (b%) hash-verified` — the two
  numbers a fill has: everything of the listing already on disk, and
  the subset a hash has vouched for, downloaded ≥ verified always),
  never as a red, while `reclaim` holds the
  sessions it would cover — and that hold-back is a code gate, not a
  promise: `reclaim-stage` reports `not-mirrored` for a proven session when the
  enabled mirror copies a destination consulted by that run and the copy's
  completed-round record does not hold its proof snapshot closure-complete.
  The mirror rows name how many sessions it is currently holding back, so the count comes from the reclaim's own
  record and never a guess.
  With the mirror enabled the leg fails closed: a `mirror_of` that is not a
  declared destination, or is declared but degraded (so not consulted), holds
  every session as `mirror-unresolved` and deletes nothing.
- Orphan files — what a deliberate remote cleanup left behind in the
  mirror — are never deleted automatically. `doctor` reports their count
  and the reclaimable bytes; remove the files by hand, or delete the
  whole mirror directory and re-run `mirror sync` to rebuild a copy
  without them.
- A round that *checked and failed* is the exception: a file that hashes
  against its own name twice and fails both times is source corruption
  and exits `1`, recorded `failed`. The exception is that verdict, not
  any hold: the mirror re-checks the source every round until it is
  fixed, and a retry alone does not heal it.
- Turning the mirror off stops the copying and deletes nothing, and puts
  reads back on the remote — the copy stays on disk, and reading it
  directly (or verifying it, `--repo` over its directory) still says it
  is the copy being read. The leftover copy keeps every byte until you
  delete it, and its size is still shown (`status`'s `[mirror]` line and
  `doctor`'s D13 word it with its measured bytes while the switch is
  off), so a leftover is an inventory fact, never an invisible one.

## Files chat-stasher keeps outside the config

| What | Where | Safe to delete? |
|---|---|---|
| Local archive and key | `~/.local/share/chat-stasher/repo`, `masterkey.json` | **No.** This is your archive. |
| Machine identity | `~/.local/share/chat-stasher/machine-identity` | No. A new one starts a new partition. |
| Collection state | `~/.local/share/chat-stasher/state/` | Not recommended. |
| Stage | the folder you chose | Only through a reclaim: automatic under `[stage]`, or `reclaim-stage`. |
| Mirror copy | `~/.local/share/chat-stasher/mirror/<name>/`, one per mirrored destination | Yes — it is a re-downloadable copy; deleting it stops nothing else, the next sync round refills it. Holds ciphertext only, but it does include the mirrored destination's `keys/` directory on the same volume. |
| Mirror records | `~/.local/share/chat-stasher/state/mirror-state.json`, `…/mirror-progress.json` | Not recommended. Coverage answers come from these. |
| Metadata cache | the platform cache folder, under `rustic` | Yes. |
| Body cache | see `[cache]` | Yes: `cache clear`. |
| Full-text index | the platform cache folder, under `chat-stasher/fts`, one per destination. **Plaintext.** | Yes: `index clear --destination <name>`. |
| Timer logs (macOS) | `~/Library/Logs/chat-stasher/` | Yes. |
