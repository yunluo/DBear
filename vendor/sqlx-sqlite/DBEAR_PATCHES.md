# sqlx-sqlite 0.9.0, patched for DBear

This is the published `sqlx-sqlite` 0.9.0 crate (crates.io checksum
`488e99c397a62007e4229aec669a179816339afc6d2620ca6fa420dbee2e982c`), wired in through
`[patch.crates-io]` in the root `Cargo.toml`. The first commit that added this directory imports
it verbatim; every change since is listed here. Licence: MIT OR Apache-2.0 (the files alongside).

## Changes

1. **Allow patched `libsqlite3-sys` releases** (`Cargo.toml`). 0.9.0 caps `libsqlite3-sys` at
   `<0.38.0`, which pins the bundled SQLite to a build with RUSTSEC-2026-0459
   (CVE-2026-119375, fixed in `libsqlite3-sys` 0.39.0). Upstream sqlx-sqlite 0.9.1 widened the
   range to `>=0.30.1, <0.41.0`; this patch adopts that same range so the lockfile can move to
   the patched `libsqlite3-sys` without pulling sqlx 0.9.1's API changes. No source changes.

## Removing it

Once the workspace's sqlx dependency can move to a release whose `sqlx-sqlite` carries the wider
range (sqlx 0.9.1+ after the API migration), delete this directory, the `[patch.crates-io]`
entry and the `exclude` line in the root `Cargo.toml`, and run
`cargo update -p sqlx-sqlite`.
