# oracledb 26.0.0-beta.6, patched for DBear

This is the published `oracledb` 26.0.0-beta.6 crate (crates.io checksum
`03813952b1aeba41b54330ea0fb993c0807c785720ff0b9c3e2c8385c1eda9fe`), wired in through
`[patch.crates-io]` in the root `Cargo.toml` (source files only: the published crate's
binaries, examples and integration tests are omitted together with their manifest targets).
Licence: UPL-1.0 OR Apache-2.0 (the files alongside).

## Changes

1. **Legacy Oracle 10G password verifier support** (`src/constants.rs`,
   `src/messages/auth.rs`, manifest dependency `des`). Accounts and databases that only carry
   the 10G (DES) verifier make the server return verifier type `0x939` in the O5LOGON
   challenge. Upstream thin mode accepts only the 11G/12C verifier types and fails with
   `password verifier type 0x939`. The patch adds:
   - `VERIFIER_TYPE_10G = 0x939` to the accepted verifier types.
   - `get_verifier_10g`: the legacy DES-CBC verifier (`0123456789ABCDEF` key, uppercase
     UTF-16BE of user + password, zero-padded to 8 bytes; last block keys a second pass).
   - The 10G O5LOGON key schedule: the 8-byte verifier is zero-padded to a 16-byte AES-128
     key used to decrypt/encrypt the session key and the password pair, and the combo key
     is derived with `key_len = 16` through the same PBKDF2 path as the 12C verifier.
   - AES-128-CBC support in the auth crypto helpers (16-byte keys previously fell through to
     the 32-byte AES-256 branch).
   - Unit tests: the well-known `SYSTEM`/`MANAGER` -> `D4DF7931AB130E37` vector, case
     insensitivity, and an AES-128-CBC round trip.
2. **Removed non-library targets from the manifest** (bins/examples/tests) so only the
   library is vendored; no library code was removed.

## Removing it

Once upstream `oracledb` ships 10G verifier support, delete this directory, the
`[patch.crates-io]` entry and the `exclude` entry in the root `Cargo.toml`, and run
`cargo update -p oracledb`.
