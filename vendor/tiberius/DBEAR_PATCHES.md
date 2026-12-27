# tiberius 0.13.0, patched for DBear

This is the published `tiberius` 0.13.0 crate (crates.io checksum
`e07324791de2bdaed058af4aa433a0b5ec5c0beac407a9797419c19805df2415`), wired in through
`[patch.crates-io]` in the root `Cargo.toml` (source files only: the published crate's binaries,
examples and integration tests are omitted together with their manifest targets). Licence:
MIT OR Apache-2.0 (the files alongside).

## Changes

1. **Server informational messages are handed to the caller**
   (`src/tds/codec/token/token_info.rs`, `src/tds/stream/query.rs`, `src/result.rs`, `src/lib.rs`).
   SQL Server reports `PRINT` text, `RAISERROR` below severity 10 and its own notices (a changed
   database context, for one) as `INFO` tokens. Upstream decodes them into `TokenInfo` and drops
   them ("logged at DEBUG on receipt, but are not otherwise read"), so a query tool cannot show
   them. The patch makes the `TokenInfo` fields public and clones it, exports the type as
   `tiberius::TokenInfo`, and collects every `INFO` token instead of discarding it:
   - `QueryStream`, in its three consumption points (`forward_to_metadata`, `columns` and
     `poll_next`); `QueryStream::messages()` and `QueryStream::take_messages()` return them in
     arrival order.
   - `ExecuteResult` (the RPC path `Client::execute` takes for DML), whose token loop skipped
     them; `ExecuteResult::messages()` and `ExecuteResult::take_messages()` return them.
   Errors (severity 10 and above) still fail the stream as before.
2. **Removed non-library targets from the manifest** (examples/tests) so only the library is
   vendored; no library code was removed.

## Removing it

Once upstream `tiberius` exposes `INFO` tokens, delete this directory, the `[patch.crates-io]`
entry and the `exclude` entry in the root `Cargo.toml`, and run `cargo update -p tiberius`.
