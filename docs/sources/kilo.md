<!-- BEGIN GENERATED -->
# Kilo

| Field | Value |
|---|---|
| Id | `kilo` |
| Surface | cli |
| Status | supported |
| Last verified end to end | not yet verified end to end |

| OS | Session path template | Format | Confidence | Status |
|---|---|---|---|---|
| macOS | `$XDG_DATA_HOME/kilo/kilo.db` | sqlite | measured-locally | supported |
| Linux | `$XDG_DATA_HOME/kilo/kilo.db` | sqlite | unascertained | not supported |
| Windows | `$XDG_DATA_HOME/kilo/kilo.db` | sqlite | unascertained | not supported |
<!-- END GENERATED -->

## What it is

Kilo (`@kilocode/cli`) is a coding agent forked from opencode. It keeps its sessions in one SQLite database, `kilo.db`, under its own data directory, with the same `session`, `message` and `part` tables opencode uses. `KILO_DB` names another database file.

## What we collect

The `session`, `message` and `part` rows, read by the opencode reader under the source id `kilo`: a whole-session export the first time (the schema string is opencode's, because it names the shape), then one record per changed message or part. See [opencode.md](opencode.md) for how that export and its increments work.

**Not collected:** Kilo's own tables `kilo_board`, `kilo_board_message`, `kilo_continuation_intent` and `kilo_session_billing`. The `event` table is not read either; local jobs trim it.

## Coverage and completeness

The location was measured on macOS only. On Linux and Windows the path is not guessed: state it under `[harness_roots]` as `kilo`. Session counts and a sample of collected sessions were compared with the database on 2026-12-23; reading back from a destination has not been verified.

## Quirks

A database copied or migrated from opencode can hold the same native session ids. The two sources never share an archived session: the id begins with `kilo.` or `opencode.`.

## Known issues

The four Kilo-specific tables above are not archived, so board objectives and board messages are lost if the database is deleted.

## How to check it yourself

`chat-stasher status` shows the `kilo` session count; compare it with `select count(*) from session` on the database, opened read-only. After a `run-once`, `chat-stasher read` on a kilo session shows its messages.

## Changelog

2026-12-23 — added as a source, reusing the opencode reader under the id `kilo`.
