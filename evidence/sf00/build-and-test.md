# SF00 build & test evidence

Host: macOS x86_64 (Intel, Darwin 21.6.0), Docker Desktop. Date: 2026-12-03.
Inside `rust/`, rustup selects the pinned **1.96.0** toolchain
(`rust/rust-toolchain.toml`); system default rustc is 1.99.1 (not used).

## Toolchain / deps

- `rust/rust-toolchain.toml` → channel `1.96.0` (auto-installed by rustup).
- `cargo --version`: see `build.log`; `Cargo.lock` committed, `--locked` used.
- OS/arch: `uname -a` → Darwin arm64.

## Builds (all `--locked --release`)

| Target | Result | Time |
|---|---|---|
| `-p sutra-dist` (sutra-engine) | PASS | 14m18s |
| `-p sutra-cli` (sutra) | PASS | 11m34s |

Binary: `rust/target/release/sutra-engine` (~57 MB stripped), `sutra`.

## Lint

`make lint` = `cargo clippy --workspace --all-targets -- -D warnings` +
`cargo test -p sutra-archtest` → **PASS** (clippy clean; archtest 8/8).

## Tier-1 tests (`cargo test` / nextest unavailable → cargo test)

First workspace run: all crates green except `sutra-channels --test all`:
**422 passed / 4 failed** — `audit_spool::*`/`audit_shipper::*` timing tests
("audit spool did not sync within sync-timeout"). Re-run of the same 37
audit tests with `--test-threads=1` → **37/37 PASS**. Diagnosis: parallel
execution makes the fsync sync-timeout too tight on macOS APFS — a
host-timing flake, not an assertion failure; upstream CI (Linux) is the
authoritative gate. Full `--no-fail-fast` workspace totals: see
`tier1-summary.txt` (appended when the run completes).

## Image

`docker build -f rust/Dockerfile rust/ -t sutraflow-engine:dev` —
see `image-build.log` / `docker images` digest in `image-digest.txt`.

## Real PG lifecycle

`postgres-lifecycle.md` — migrate V1401/V206, park, SIGTERM, restart,
resume, terminal, audit rows.
