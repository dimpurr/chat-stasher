# Hourly archiving

<!-- RELEASE GATE: "Credentials a timer can reach" (file:/env-file:/keychain:) is merged after 0.5.0-rc.2. `schedule install --format systemd` must be confirmed in the release that ships this page (rc.2's notes name launchd only). -->

`chat-stasher run-once` does one pass and exits. To keep your archive current without thinking about it, let your system's own scheduler run it every hour: **launchd** on macOS, a **systemd user timer** on Linux. chat-stasher never runs a background process of its own.

This page installs the timer, checks it, and covers more than one destination, credentials, logs and removal.

> [!NOTE]
> If you used [`chat-stasher setup`](setup.md) and answered yes to the scheduler question, the timer is already installed. Skip to [Check that it runs](#check-that-it-runs).

## Before you start

You need:

- a stage folder that `run-once` has already archived from once ([start.md](start.md));
- the CLI installed somewhere permanent, such as `~/.local/bin/chat-stasher`. A timer records the binary's path, so a copy inside a build folder (`target/`) is refused: it would stop working after the next `cargo clean`.

## Install the timer

**macOS:**

```sh
chat-stasher schedule install --stage ~/stash/chat-stasher/stage
```

**Linux:**

```sh
chat-stasher schedule install --format systemd --stage ~/stash/chat-stasher/stage
```

That is the whole step. `schedule install`:

1. renders the timer for this machine, with the path of the installed binary and your stage;
2. writes it where the scheduler looks: `~/Library/LaunchAgents/` on macOS, `~/.config/systemd/user/` on Linux;
3. loads it: `launchctl bootstrap` on macOS, `systemctl --user daemon-reload` and `systemctl --user enable --now` on Linux.

It ends with one line, for example `[schedule] installed agents: 1 unchanged: 0`. Anything it noticed about the declared set warns right after: a declared destination no installed timer pushes, or one whose `env:` credentials a timer cannot resolve — both say what happens next and what to run, because before the install warned there was no place those facts surfaced before the disk filled.

Running it again is safe. A timer that is already installed with the same content is left alone and counted as `unchanged`. One whose content changed, for example because you moved the binary, is rewritten and reloaded.

> [!NOTE]
> **A failed install puts the machine back the way it was.** The scheduler is talked to *after* the timer files are written — that is the only order a manager can accept them in — so a manager that refuses fails the install on a machine whose disk already holds part of a schedule nothing will run. Both formats then roll themselves back: the files this run created are removed, the ones it replaced get their previous content back, the timers it had got armed are stopped, and on macOS the agents that were loaded before it are loaded again. On a machine that had no timer, `status` reports `not_installed` — never an installed timer that is armed nowhere.

> [!NOTE]
> On Linux, pass `--format systemd` every time, including for `schedule uninstall`. Without it the command renders a launchd timer.

### Which binary the timer runs

Without `--binary`, the timer uses the `chat-stasher` you are running, as long as it is not inside a `target/` folder. If you are running a build from `target/`, it falls back to `~/.local/bin/chat-stasher`, then `/opt/homebrew/bin/chat-stasher`, then `/usr/local/bin/chat-stasher`. To be explicit:

```sh
chat-stasher schedule install --stage ~/stash/chat-stasher/stage --binary ~/.local/bin/chat-stasher
```

If you later move or reinstall the binary somewhere else, run `schedule install` again so the timer points at the new copy.

## With destinations declared

Once your config declares a destination ([destinations.md](destinations.md)), every archive pass has to name one. The timer follows the same rule, and handles it for you:

| You run | You get |
|---|---|
| `schedule install --stage …` | **One timer per declared destination.** Each runs `run-once --destination <name>`. |
| `schedule install --stage … --destination r2` | A timer for `r2` only. Repeat `--destination` to pick several. |
| `schedule install --stage …` with no destination declared | One timer, pushing to the local archive, as in [start.md](start.md). |

Each destination's timer has its own name, so they never replace each other:

| | Timer name |
|---|---|
| macOS | `com.chat-stasher.run-once.<destination>` |
| Linux | `chat-stasher-run-once-<destination>.service` and `.timer` |

A destination name with characters that are not letters, digits, `-`, `_` or `.` gets a short suffix, so two names cannot collide.

> [!IMPORTANT]
> **Coming from [start.md](start.md)?** The timer you installed there is named without a destination (`com.chat-stasher.run-once`) and passes no `--destination`. Once you declare a destination, that timer's runs fail, because a pass has to name one. Run `schedule install` again so each destination gets its own timer, then remove the old one as described in [Remove the timer](#remove-the-timer).

## Credentials a timer can reach

A timer is started by launchd or systemd, not by your shell. It does **not** see variables you exported in your shell profile. That matters for R2 and S3, whose credentials you may have written as `env:NAME` ([destinations.md](destinations.md#keeping-the-secret-out-of-the-config-file-env)): under a timer, the variable is not there, the option is dropped, and the run cannot reach the bucket.

A credential written in one of these forms is resolved without a shell, so it works from a terminal and from a timer, subject to the file, the line or the keychain item being readable by the scheduled user:

| Written as | The secret is read from |
|---|---|
| `file:/path/to/secret` | The whole file, with one trailing newline removed. |
| `env-file:/path/to/file.env:NAME` | The `NAME=` line of a dotenv-style file. `#` comments, an `export ` prefix and quotes around the value are accepted. |
| `keychain:ACCOUNT` or `keychain:SERVICE:ACCOUNT` | macOS only: a generic password in your login keychain. The service defaults to `chat-stasher`. |

For example:

```toml
[destinations.r2.options]
access_key_id = "file:~/.config/chat-stasher/r2-access-key-id"
secret_access_key = "keychain:r2"

[pull.letta]
api_key = "keychain:my-letta-key"
```

Unlike `env:`, these forms **fail closed**: if the file, the line or the keychain item cannot be read, the config is refused with an error naming the option and the reference, never the secret. So a broken reference shows up on the next command, not as a silent failure at 3 a.m.

The declared `[pull.letta]` producer rides the same timer, so its credential obeys the same rule: write `pull.letta.api_key` in one of these forms, and `schedule install` warns on the spot — with the same sentence `status`, `doctor` and the menu bar carry — when the declaration is missing and only a shell's `LETTA_API_KEY` would be visible.

A `keychain:` lookup uses your macOS login keychain; a LaunchAgent can read it only when that keychain is unlocked and permits the lookup. If you are still logged in but the keychain is locked, `file:` or `env-file:` avoids that keychain dependency.

A LaunchAgent runs in the user's login session and stops when that user logs out, so changing the credential reference cannot make this timer run while you are logged out ([Apple's LaunchAgents documentation](https://developer.apple.com/library/archive/documentation/MacOSX/Conceptual/BPSystemStartup/Chapters/CreatingLaunchdJobs.html)).

Make a secret file readable only by you (`chmod 600`). To add a keychain item:

```sh
security add-generic-password -s chat-stasher -a r2 -w
```

`-w` with no value prompts for the secret, so it never appears in your shell history.

## Check that it runs

```sh
chat-stasher status
```

The first line is the verdict. It is read from the record the last pass left behind, so it tells you whether the timer is actually firing, not only whether it is installed:

| First line starts with | Meaning |
|---|---|
| `[run-once] Healthy: last run … ago` | The timer fires and the last pass succeeded. |
| `[run-once] No run has ever been recorded` | Nothing has run yet. Right after installing, wait for the first interval. |
| `[run-once] No run for … (threshold …)` | Passes used to run and have stopped. The timer is not firing. |
| `[run-once] Last run failed: the <step> step errored …` | The timer fires, but the pass fails at that step. |

"Stopped" means no pass for more than four intervals (at least one hour). `status` exits `0` only when the verdict is healthy, and `1` otherwise, so it works as a check in a script. Its report is on stderr: run it bare, not through a pipe, if you want the exit code.

Beside the verdict, `status` prints one budget line (ISSUE-008 ②): the last round's duration and the time budget it ran against, plus whether it was over — `[run-once] Last round took N ms against a budget of M ms — within budget.` A round past its budget reads `— over budget (P% of the budget; the pass's error log carries a WARN from 150%).` The budget is `backup_interval_secs` — a round is expected to finish well inside the interval it is scheduled at — unless `run_budget_secs` states a different line, and `status --json`'s `run_state` object carries the same facts as `budget_ms`, `last_duration_ms` and `over_budget` for a heartbeat that reads `run-state.json` instead of prose (an absent budget there is `null`: unknown, never "not over"). The budget line never moves the exit code: a slow-but-successful round is a cost line, not a timer verdict.

Every `run-once` pass also prints one summary line on stdout, last in its output: `[run-once] phases ms: letta_pull=… scan=… collect=… collect_harness=[…] stage_audit=… metadata_hash=… activity_index=… push_preflight=… backup=… run_state_write=…; counts: records_scanned=… files_statted=… source_bytes_read=… shard_bytes_read_hashed=… sqlite_sessions_queried=… sqlite_sessions_exported=… state_saves=…`. It is the same record the timer-visibility feature writes to `run-state.json`, so a slow pass can be attributed to the phase that was slow from either place. The record holds durations and counts only — no session id, no path, no harness display name, no conversation content; the per-harness timings are keyed by the harness's registry id. A phase the pass never reached (push preflight and backup on a pass with nothing to push) reads `0`: zero is a measurement of "did not run", never a fallback. `letta_pull=0` also covers a pass with no `[pull.letta]` declared; a declared producer that is pulled before the collect step is timed there, and when it cannot finish reading the pass ends with exit 3 and the failed `pull-letta` step in the record ([pull.md](pull.md)). The record keeps that fact **beside** the local steps rather than inside `failed_step`, so a pass whose collect also failed keeps both, and `status` renders them as **two lines**: the archive cycle's own health first, the producer's own sentence second — a sentence that reports backfill progress (`pulled N of ~M conversations`) while a large account is still completing across rounds, always with the exit code still non-zero until the pass really finished reading.

`status --json` adds a `local` section: whether the timer units are installed, which ones, when the next run is due and why, and the sessions still staged and waiting to upload. `installed` needs two things on both platforms: every timer file present, *and* the scheduler confirming the job is loaded — systemd confirming each timer active on Linux, launchd finding each agent on macOS. Files the scheduler did not confirm are reported as `unconfirmed` — the reason sits beside them in `next_run_why` ("launchd has not loaded …", "systemd did not report a next run", or that the manager could not be asked at all). Those two are different answers and are worded as different answers: a plist written by hand with `--output` and never bootstrapped is the first, and a machine with no user session to reach is the second. The last pass is reported separately, in `run_state`: a file that is in place is not proof that the scheduler loaded it, so installed files and a healthy verdict are never one field. Its `phases` field carries the per-phase record above, for a script that wants the numbers without parsing the summary line. When `[mirror]` is configured the same section carries the local copy's field family — size, last sync, snapshots behind, orphans, each measured / unknown / not applicable — plus the already-worded `rows` the menu bar app displays.

### When it runs

| | Hourly archive (`run-once`) |
|---|---|
| Cadence | `backup_interval_secs` in your config, default `3600` |
| Start | macOS: on the hour at a fixed minute (`StartCalendarInterval`) when `backup_interval_secs` is 3600, avoiding run duration drift; other intervals fall back to `StartInterval` relative to load time. Linux: one interval after boot, then every interval after the last run (`OnUnitActiveSec`). |
| Minute selection | macOS hourly timers choose their firing minute deterministically from this machine's identity (`--machine`, the identity file, or the hostname), so several machines pushing to a shared destination do not all fire at the same minute. A machine that has none of the three has one shared value to hash and so shares its minute with any other machine in that state; pass `--machine <id>` to give it a minute of its own. |
| Jitter | Up to 5 minutes of random delay per run, so multiple machines do not hit one destination at the same second. |

Change the interval in the config, then run `schedule install` again so the timer picks it up. Existing macOS installs created prior to this fixed-minute calendar schedule use the older `StartInterval` template and drift by their own run duration; run `chat-stasher schedule install` to update the installed plist to the calendar schedule.

### Logs

| | Where |
|---|---|
| macOS | `~/Library/Logs/chat-stasher/run-once.log` and `run-once.err.log`. All destinations' timers write to these two files. Both append across runs. `run-once` prints per-session detail only when it reads bytes, writes a shard, or resets a session; unchanged sessions are summarized in one quiet-count line. Older schedule templates that emptied logs over 5 MB are replaced by reinstalling the schedule. |
| Linux | The journal: `journalctl --user -u chat-stasher-run-once-<destination>.service` |

A successful pass ends with `result: COMPLETED` (a new snapshot) or `result: NOOP` (nothing changed). Both are healthy.

A pass that runs more than 50% over its time budget (strictly past 150% of it — the interval, or `run_budget_secs` when set) writes a WARN line to the error half of this log, so a cost problem shows up where errors live without anyone grepping the phase summary: `[run-once] WARN: this pass overran its time budget: took N ms against a budget of M ms (P% of the budget, past the warn line at 150%); largest phase <name> at K ms`. The largest-phase attribution names the harness inside `collect` when collect was the slow one, because "collect" alone is a sum across sources. The line carries durations and phase names only — nothing it prints can identify a session.

## Cleaning up the stage

The stage keeps a local copy of what it has sealed. Backup runs clean it up themselves: there is no second timer to install.

One setting decides it, in the config:

```toml
[stage]
path = "~/stash/chat-stasher/stage"
reclaim = "auto"   # or "off"
```

- `chat-stasher setup` writes `auto` on a fresh install. `setup --no-stage-reclaim` writes `off`.
- With `auto`, the first clean-up comes **seven days** after you switch it on, then once a day. `reclaim_every_days` sets another interval, for the first wait as well. This also holds when you switch it back on after `off`, after an unanswered stage or after an error in `[stage]`, however long ago the last clean-up was. If you edit the file by hand, the seven days start at the next backup run.
- `off` means off: `reclaim-stage --apply` on this stage, including the one a weekly job runs, deletes nothing, exits `1` and says why. `--even-if-off` does it once by hand. An error in `[stage]` stops `reclaim-stage --apply` too.
- `chat-stasher stage reclaim auto|off` answers for the directory `[stage] path` names. With a `--stage` that names another directory it writes nothing; edit `[stage] path` first.
- A staged session is removed only when **every destination that has to prove it** holds exactly those bytes in the archive. A destination that is lagging or was never pushed is not asked, and at least one must answer. If one that has to answer cannot, nothing is removed. At least one of them must be off the disk that holds the stage.
- The proof reads back only the staged sessions it is about to remove, from each destination that has to prove them, with as many workers as that destination has connections, and prints how far it is once a minute. Its cost grows with what is being removed, not with the size of the archive. It is not a check of the whole archive; that is `verify`.
- A clean-up never changes the backup's result or exit code. If it is blocked or fails, it tries again a day later.

`chat-stasher status` and `doctor` show the setting, where it comes from, the last clean-up, the next due date and the stage size.

### If you upgraded

| Your machine | What happens |
|---|---|
| The weekly job from an earlier version is installed for this stage, loaded, and runs `--apply` | Treated as `auto`. A backup run does the clean-up a day after the last one (at the latest a day before the weekly job would), so that after the first one it completes itself it can write `[stage]` and remove the weekly job. A job with its own `--repo`, `--key-file`, `--connections` or `--option` is left in place. |
| No weekly job | **Undecided.** Nothing is deleted, however large the stage grows, and `status` says so. Answer once: `chat-stasher stage reclaim auto` or `chat-stasher stage reclaim off`. |

`[stage] reclaim` speaks only for the directory `[stage] path` names. A run with another `--stage` deletes nothing.

### By hand

```sh
chat-stasher reclaim-stage --stage ~/stash/chat-stasher/stage            # dry run: shows what it would remove
chat-stasher reclaim-stage --stage ~/stash/chat-stasher/stage --apply    # removes it, after the same proof
```

`schedule install --unit reclaim-stage` still installs the weekly job, and it is no longer needed. If you set `off` while the job is installed, `status`, `doctor` and the menu bar say so; remove it with `chat-stasher schedule uninstall --unit reclaim-stage` (add `--format systemd` on Linux).

If an automatic or manual clean-up skipped a destination that was lagging, `status` keeps naming it until `chat-stasher dest-init --destination <name> --stage <stage>` completes. A later ordinary push does not fill the gap.

## Remove the timer

```sh
chat-stasher schedule uninstall                 # macOS
chat-stasher schedule uninstall --format systemd  # Linux
```

This stops and removes the timer for every declared destination, or only for the ones you name with `--destination`. It prints `[schedule] uninstalled agents: <n>`. Add `--unit reclaim-stage` to remove the weekly clean-up. Your archive, stage and config are not touched.

A timer installed **before** you declared any destination is named without one, and `schedule uninstall` does not look for it once destinations exist. Remove it by hand:

```sh
launchctl bootout "gui/$(id -u)/com.chat-stasher.run-once"
rm ~/Library/LaunchAgents/com.chat-stasher.run-once.plist
```

On Linux: `systemctl --user disable --now chat-stasher-run-once.timer`, then delete `chat-stasher-run-once.service` and `.timer` from `~/.config/systemd/user/`.

## Doing it by hand

`schedule` without `install` renders the timer and changes nothing on your system. Use it to read the timer before you trust it, or to install it your own way:

```sh
chat-stasher schedule --stage ~/stash/chat-stasher/stage                  # print it
chat-stasher schedule --stage ~/stash/chat-stasher/stage \
  --output ~/Library/LaunchAgents/com.chat-stasher.run-once.plist         # write it
```

With `--output`, it writes the file and prints the exact command that loads it. Nothing is loaded until you run that command. With more than one destination, `--output` must be a folder.

### Windows: a task in Task Scheduler

Windows has no scheduler this build integrates with: every `chat-stasher schedule` action there refuses with exit 2 and writes nothing. Create the pass yourself instead, as a per-user task in Task Scheduler.

`schtasks.exe` does the whole job. In `cmd.exe`, run this with the paths replaced by yours — the binary's **full path** is required, because Task Scheduler does not search `PATH`:

```bat
schtasks /Create /TN "chat-stasher run-once" /SC HOURLY /TR "\"%USERPROFILE%\bin\chat-stasher.exe\" run-once --stage \"%USERPROFILE%\stash\chat-stasher\stage\" --destination r2"
```

The parts that are easy to get wrong:

- `/TN` is the task's name. `/Query`, `/Run` and `/Delete` address the task by it.
- `/TR` is the whole command, as one string. The inner quotes are backslash-escaped for the Windows command-line parser; `schtasks` reads them as real quotes, which keeps a program or stage path containing spaces from being split in two. This command uses `cmd.exe` syntax: `%USERPROFILE%` expansion and `\"` quoting are not PowerShell syntax.
- `run-once` needs its own `--stage`, and `--destination <name>` as soon as your config declares a destination ([destinations.md](destinations.md)). A pass that names none is refused, and the task then looks scheduled while failing every hour. Drop `--destination` only while no destination is declared.
- The binary has to be a permanent copy, the same rule as [above](#which-binary-the-timer-runs): one inside a build folder stops working after the next `cargo clean`.
- `/IT` is the `schtasks` switch that restricts a task to times when its run-as user is logged on; omitting `/IT` does not impose that restriction. `schtasks` prompts for a password by default, including when creating a task for the current local user. To configure this task to run while you are logged off, supply `/RU <account> /RP *`; `*` makes Windows prompt for the account password without putting it in the command. The task still needs access to the stage, config, credential files and destination while it runs ([Microsoft's `schtasks` reference](https://learn.microsoft.com/en-us/windows/win32/taskschd/schtasks) and [create command](https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/schtasks-create)).

Check what Windows did with it:

```bat
schtasks /Query /TN "chat-stasher run-once" /V /FO LIST
```

Read `Next Run Time`, `Last Run Time` and `Last Result`. `Last Result` is the pass's own exit code, so `0` is a successful pass and anything else is the exit code [cli.md](cli.md#exit-codes) explains. To run it once now, rather than waiting for the hour:

```bat
schtasks /Run /TN "chat-stasher run-once"
```

Neither of those says the archive is current — a task Windows ran and a pass that succeeded are two different facts. That one is `status`:

```bat
chat-stasher status
```

It reads the record the pass writes, so it says whether the last pass ran and what it did, whether or not a task was involved.

Remove it:

```bat
schtasks /Delete /TN "chat-stasher run-once" /F
```

> [!NOTE]
> A build before this refusal could write `chat-stasher-run-once.service`, `chat-stasher-run-once.timer` and any `chat-stasher-run-once-<destination>.service` / `.timer` into your home folder's `.config\systemd\user` directory. They schedule nothing on Windows: delete those files, and leave whatever else you find in that directory alone — another tool may keep its own units there.

## See also

- [cli.md](cli.md#schedule) lists every `schedule` flag.
- [troubleshooting.md](troubleshooting.md#the-timer) covers a timer that stopped.
