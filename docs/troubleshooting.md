# Troubleshooting

<!-- RELEASE GATE: the index/search sections and the file:/env-file:/keychain: advice are merged after 0.5.0-rc.2. -->

Start here when something looks wrong. Each section begins with what you see, then says what it means and what to do.

## First, two read-only checks

Both commands change nothing. Run them before anything else:

```sh
chat-stasher doctor
chat-stasher status
```

- **`doctor`** looks at this machine: which AI tools are installed and whether any of them is deleting old sessions, each declared destination (reached, not reached with the reason, or not configured), the browser host registration and its stage, and how much the local caches hold.
- **`status`** answers "is the hourly archive working?" on its first line, then counts what the scanner finds.

Most answers below start from one of these two outputs.

> [!TIP]
> **Unknown is not zero.** When chat-stasher cannot see something, it says *unknown* and gives the reason. It never reports an unreadable folder as "0 sessions", or an unreachable destination as "empty". When you see *unknown*, fix the reason it names. Don't read it as "nothing there".

## The timer

### `status` says `No run has ever been recorded`

No archive pass has run on this machine since the timer was set up, or the timer was never installed.

1. If you just installed it, wait one interval (an hour by default) and check again.
2. Otherwise install it: [schedule.md](schedule.md#install-the-timer).
3. To rule out the pass itself, run one by hand: `chat-stasher run-once --stage <stage>` (add `--destination <name>` if your config declares destinations). If that works, the problem is the timer, not the archive.

### `status` says `No run for … (threshold …)`

Passes used to run and have stopped. Common causes:

| Cause | Fix |
|---|---|
| You moved, reinstalled or deleted the binary the timer points at. | Run `chat-stasher schedule install --stage <stage>` again. It rewrites the timer with the current path. |
| You declared your first destination, and the old timer passes no `--destination`. | Run `schedule install` again (one timer per destination), then remove the old one: [schedule.md → Remove the timer](schedule.md#remove-the-timer). |
| The machine was asleep or off for a long stretch. | Nothing to fix. The next pass catches up with everything that changed. |

### `status` says `Last run failed: the <step> step errored …`

The timer fires, but the pass fails. The step name says where. Read the log for the full error:

- macOS: `~/Library/Logs/chat-stasher/run-once.err.log`
- Linux: `journalctl --user -u 'chat-stasher-run-once*'`

Then run the same pass by hand, so you see the error directly: `chat-stasher run-once --stage <stage> --destination <name>`.

### It works from the terminal but fails under the timer

The difference is almost always **environment variables**. A timer does not see what you exported in your shell profile. If your R2 or S3 credentials are written as `env:NAME`, the timer's pass has no credentials and cannot reach the bucket.

Write them as `file:`, `env-file:` or (on macOS) `keychain:` references instead. Those are read without a shell: [schedule.md → Credentials a timer can reach](schedule.md#credentials-a-timer-can-reach).

### `schedule` asks you to pass `--destination`

You ran `schedule` (the render form) with destinations declared and named none. Either name one with `--destination`, or use `schedule install`, which sets up one timer per declared destination.

### `schedule` refuses a binary under `target/`

A timer records the binary's path, and a build folder is emptied by `cargo clean`. Copy the binary somewhere permanent (`install -m 755 target/release/chat-stasher ~/.local/bin/`) and run `schedule install` from there, or pass `--binary <installed path>`.

### The timer stopped working right after you replaced the binary (macOS)

Seen once, on one Mac, with an ad-hoc signed build: after the binary was replaced, running it by hand worked, but launchd ended every start at once with `OS_REASON_CODESIGNING | Launch Constraint Violation` (`job state = spawn failed` in `launchctl print`). Registering the same job again fixed it:

```sh
launchctl bootout "gui/$(id -u)" ~/Library/LaunchAgents/com.chat-stasher.run-once.plist
launchctl bootstrap "gui/$(id -u)" ~/Library/LaunchAgents/com.chat-stasher.run-once.plist
```

A job installed for a named destination has its own file name; use the one in `~/Library/LaunchAgents`. After replacing the binary, check that a scheduled pass actually runs, not only that `--version` does.

## Destinations


### A command exits `3`

Exit `3` is command-specific. For archive commands, treat it as an incomplete or unanswerable result unless that command's own docs explain a different refusal; it does not prove that nothing was found. Other commands document their own uses of `3` in [cli.md → Exit codes](cli.md#exit-codes), such as a search query too short for the index to evaluate.

Read the command's own report to see what is known. A search may still show sessions it found while marking the scan incomplete; a zero or a missing session in an incomplete result is not proof of absence. A `read` must not return an older copy when a newer snapshot is unreadable. Capture the full output, including stderr or JSON details, and follow the command-specific reason; it is not always printed under `Caused by:`. Once that reason is addressed (or a too-short query is made answerable), rerun `search` for an absence check and rely on `not in this destination` only when it exits `1` after all snapshots were scanned and readable. Use `read` to verify a session that search found; `read --session` exiting `3` because the session was not found in the snapshots it could read does not establish absence. Do not replace or delete archive data based only on exit `3`.

### `pass --destination <name>` / `there is no default`

Once your config declares any `[destinations.<name>]`, commands that read or write an archive must say which one. This is deliberate: you always know which copy you are touching. Add `--destination <name>`, or `--repo <path>` for an undeclared archive.

The dashboard (`ui`) is the one exception. It opens your only declared destination without being told. With several, it opens the one named by `destination = "<name>"` under `[native_host]` in your config, or lists them and exits `2`.

### R2 or S3: `failed to load signing credential`, `region is missing`, and similar

See [destinations.md → Pitfalls](destinations.md#pitfalls). The two most common:

- `region = "auto"` is missing from the options;
- the credentials did not reach the command: with `env:NAME`, the variable is not set in this process.

### SFTP: the first connection stops and prints fingerprints

This is on purpose. chat-stasher never trusts a server it has not met before. Compare the fingerprints with the ones your provider publishes, then re-run with `--trust-host` if they match: [destinations.md → Trust the server](destinations.md#2-trust-the-server-once-yourself).

### SFTP: the server's key has changed

chat-stasher refuses, and no flag gets past it. A changed key can mean someone is impersonating your server. Find out why it changed (for example, from your provider) before you edit `~/.ssh/known_hosts`.

### `verify --level l3` reports a possible duplicate seal

L3 checks each staged session against the archive and reports possible duplicate
seals without failing verification. To inspect the destination's newest archived
body for each session and machine, run the read-only inventory:

```sh
chat-stasher repair-duplicates --destination <name>
```

The duplicate session, shard and byte counts describe byte-identical shard-by-
shard replays of the tail of a session's preceding sequence that also share the
replayed shard's archived sequence number—the re-seal evidence, since one stage
holds one file per number—the pattern readers
collapse. `collapsed-run` entries show where each such replay occurs. Separate
`suspicious_kept_*` counts are individual repeated shards that do not carry
that evidence — a validated consecutive repeat sealed as the next sequence
number among them; readers keep them because repetition alone does not prove a
duplicate.
Zero duplicate and suspicious shard counts do not clear an L3 warning caused by
a final shard that repeats the concatenation of earlier shards.

This is an inventory only: it does not change stored shards or snapshots. Exit
`3` or `complete: false` means the archive could not be fully read. Treat the
reported findings as partial and any unreported sessions as unknown, not clear;
resolve the read error and run the inventory again.

### A push was interrupted, and something mentions torn debris

You will know this when a line uses the word **torn**. The full sentence,
the same on every surface, is:

> An interrupted push left a partial file. It belongs to no backup and can be ignored.

A push can be interrupted at any moment — a lid closed, a network changed,
Ctrl-C, a shutdown — and it can leave a half-written pack file behind under
its final name. No index file names it, so a later push can never resume
into it, and **nothing it holds belongs to any backup**. The commands that
scan a repository classify it as what it is: `mirror sync` skips it and
reports it beside its result, `status` counts it in the `[mirror]` rows,
`doctor` shows the counts under the destination, `verify` prints it as a
reminder next to its findings (the verdict itself stays `OK`), and
`prune-orphans --destination <name>` reports torn and complete-but-unindexed
packs as separate counts with their byte totals. None of these exits non-zero
over torn debris.

Nothing needs doing. The debris is never downloaded into the mirror, never
adopted, never deleted, and every scan re-classifies it from its bytes, so
closing your laptop mid-push costs you nothing but the interrupted push's
time. What each surface shows, and what would actually be bad, is
[use-cases/interrupted-push.md](use-cases/interrupted-push.md).

The one thing torn debris is *not*: a checked-and-failed answer about a
backup. If a pack an index **does** name fails verification, that is
corruption of real content, and those commands still exit `1` for it — the
debris classification only ever applies to what no index names.

### A command fails and names an `index/…` or `snapshots/…` file as too short

The error says the repository holds a file "too short to be complete" and
names it, for example `index/<64 hex characters>` with `0 bytes`. On an SFTP
destination, versions before the atomic index and snapshot publication wrote
those two kinds of file straight to their final name, so a push cut off in that
write could leave an empty file there. Nothing readable was ever in it, and the
push's data packs are still in the repository, so nothing is lost.

Move exactly the file(s) the error names out of the repository's `index/` or
`snapshots/` directory on the destination — move, do not delete — and run the
command again. The next push, or a read that needs them, picks the stranded packs
up again. A push that adopts them also names them in a new index file, so the
re-read the adoption cost happens once, not every time they are needed. chat-stasher does not move or delete
anything itself. A new push no longer produces such a file on SFTP.

## Web chats and the browser extension

### A chat is not being captured

1. **Reload the tab.** A tab that was already open when the extension was installed or updated is not captured until you reload it. The popup lists such tabs.
2. **Check the profile.** The extension belongs to one browser profile. A copy in your Personal profile captures nothing in your Work profile. Load it in every profile you chat in.
3. **Check the platform.** The popup and [support.md](support.md) list which chat sites each release covers.

### The page is quiet, or the popup reports a hook problem

Open the extension popup on the affected tab and read its notes. A quiet page
does not produce a failure record: if there is no note about that page, the
extension has no recorded observation to distinguish an idle page from a hook
that did not report. No capture on record is also a gap in the record, not proof
that none arrived.

A hook note names the page's recorded observation and includes the record of
captures from that platform. If it says the hook is not in effect, reload that
tab to get a fresh observation, then open a conversation there. Reopen the popup
to read any current note: a successful hook verification clears the old hook
note, so no note is not proof that capture succeeded. A capture confirmation from
that platform supports the current observation only if its time is at or after
when that observation began; if the popup does not show enough timing to establish
this, treat the result as unknown.

A declined-report note is separate: it says a page sent a report that the
extension did not record, and does not show a recorded observation or capture
confirmation. If it says the report was not recorded because the site is not
supported, check [support.md](support.md) for coverage.

### The popup says it cannot reach the host

The host is the `chat-stasher` binary, which your browser starts when the extension delivers. Register it (once per machine, for every browser and profile):

```sh
chat-stasher install-native-host --stage ~/stash/chat-stasher/stage
```

Use **the same stage** your CLI archives from. Then reload the extension on `chrome://extensions`.

If the binary moved since you registered it, run the same command again: the registration records the binary's path.

### The popup reports a stage or config problem

The host never creates a stage and never guesses one. `chat-stasher doctor` has a section for the browser host that says which of these applies:

| `doctor` says | Fix |
|---|---|
| no `[native_host] stage` in the config | Run `install-native-host --stage <stage>`. It records the stage in your config. |
| the stage is configured but not on disk | Recreate the folder, or run `install-native-host --stage <the right folder>`. |
| the stage is configured but is not a directory | Point it at a folder: `install-native-host --stage <folder>`. |

Captures that could not be delivered stay in the extension's queue in that profile. They are not lost while the extension stays installed, but uninstalling the extension deletes them: see [install.md → Before you remove the host](install.md#before-you-remove-the-host).

### **Open dashboard** in the popup does not open anything

The host opens the dashboard for **one** destination, and it only uses the one your config names:

```toml
[native_host]
destination = "<name>"
```

The name must be one of your declared `[destinations.<name>]`. There is no fallback, even when only one is declared. Until you add this line, open the dashboard from a terminal with `chat-stasher ui` instead.

## The dashboard and search

### `ui` lists destinations and exits `2`

Your config declares several destinations and does not say which one to open. Name one (`--destination r2`), several (`--destination r2,laptop`), or `all`. To make one the default, set `destination = "<name>"` under `[native_host]`.

### The dashboard closed by itself

It stops after 5 minutes with no requests. Run `chat-stasher ui` again (each launch has a new URL). `--idle-timeout 0` keeps it open until you press Ctrl+C.

### The search page says there is no index, or that it covers only part of the archive

Search inside conversations uses a **local full-text index**, which you build yourself:

```sh
chat-stasher index build --destination <name>
```

It only covers what the archive held when you last built it. Run it again to include newer sessions. `chat-stasher index check --destination <name>` reports what the index holds without contacting the archive.

Using a text search to decide which conversations to export is [a task of its own](use-cases/skill-from-history.md), with the reading of the coverage counts written out.

A session the index has not read cannot be searched, and the page says so instead of reporting "no match".

### A one- or two-character search finds nothing

The index matches runs of three or more characters, so a shorter query cannot be evaluated at all — that is a different answer from "searched, and the text is not there". The dashboard says so on the page; `chat-stasher search --text` exits `3` and prints `matched=unknown` instead of a count, and its JSON reports `query_state: "too_short"`.

For a shorter query, use `chat-stasher search --destination <name> --scan --text <query>` from the terminal. That matches the conversations themselves, so one or two characters are a real search there. It is slower and downloads what it reads.

### `search` or `export` exits `3` with "0 matched"

Some sessions could not be read, or could not be placed in time (their conversation dates are unknown). While any remain, "0 matched" is not proof there is nothing, so the exit code is `3` instead of `1`. The output lists those sessions separately, with the reason.

## Keys

### I lost the master key

The archive it opens cannot be read again. There is no recovery, reset or backdoor, and nobody can help. If you have another destination with its own key, that copy is still readable. Keep a copy of every key file somewhere other than the disk it protects.

**Find out which one you lost, because they are different files.** Each archive copy has its own key: `masterkey.json` opens the local archive and nothing else, and each destination has `masterkey-<destination>.json`. Losing one does not lose the others, and a copy of one does not restore another. On any machine that still has them, `chat-stasher doctor` lists every key file by path and says which of them you have declared a copy of, so the ones without a declared backup are the ones to copy now.

### I want to read my archive on another machine

Copy the destination's key file to the same path on the other machine (or set `key_file` in that machine's config), declare the same destination, and use `ui`, `search` or `export` as usual.

If the machine the conversations came from is gone for good, that is a whole task rather than a one-liner, and it has its own page: [Recover a lost machine's conversations](use-cases/lost-machine.md). It covers finding the machine's partition, what an exit `3` from a search means, and how to read one conversation back with a checksum.

## Still stuck?

Open an issue on GitHub. Include the output of `chat-stasher --version`, and a redacted `doctor` or `status`. Remove conversation text, account names, hostnames and paths before you paste anything. To report a security problem, follow [SECURITY.md](../SECURITY.md) instead of opening a public issue.
