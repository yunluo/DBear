# sqlx-postgres 0.9.0, patched for DBear

This is the published `sqlx-postgres` 0.9.0 crate (crates.io checksum
`87a2bdd6e83f6b3ea525ca9fee568030508b58355a43d0b2c1674d5f79dcd65e`), wired in through
`[patch.crates-io]` in the root `Cargo.toml`. The first commit that added this directory imports
it verbatim (source files only: the published crate has no other targets); every change since is
listed here. Licence: MIT OR Apache-2.0 (the files alongside).

## Changes

1. **Server notices are handed to the caller** (`src/connection/stream.rs`,
   `src/connection/mod.rs`, `src/lib.rs`). PostgreSQL reports `RAISE NOTICE`, `EXPLAIN`'s timing
   lines, `WARNING`s and `DEBUG`/`LOG`/`INFO` messages as `NOTICE` protocol messages. Upstream
   decodes them in `PgStream::recv` and only logs them ("if you are reading this comment and think
   so, open an issue"), so a query tool cannot show them. The patch adds:
   - `PgNotice { severity, code, message }`, an owned copy of a notice (the decoded `Notice`
     borrows the socket buffer, so keeping one would pin it), exported as
     `sqlx::postgres::PgNotice`.
   - A per-connection buffer in `PgStream`, filled in the existing `NoticeResponse` branch of
     `recv` (the logging is unchanged) and capped at 100 000 notices; the oldest are dropped, so a
     statement raising millions of notices cannot grow memory without bound.
   - `PgConnection::take_notices()`, which returns the buffered notices in arrival order and
     empties the buffer. Notices belong to the connection, so a pooled connection must be asked
     while it is checked out (DBear does so on its pinned script session, and drains a freshly
     acquired one so a previous user's leftovers are not shown).

## Removing it

Once an sqlx release exposes server notices, delete this directory, the `[patch.crates-io]`
entry and the `exclude` entry in the root `Cargo.toml`, and run `cargo update -p sqlx-postgres`.
