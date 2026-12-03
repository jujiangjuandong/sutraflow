# SutraFlow — Upstream Baseline

## Provenance

| Item | Value |
|---|---|
| Product / repo | SutraFlow — `github.com/jujiangjuandong/sutraflow` |
| Upstream | `github.com/startr-trade/sutra` |
| Upstream tag | `v0.9.0` |
| Locked upstream SHA | `1f6dbb9322691c8a1754f25befe2f37c9aaa0567` |
| Parity reference | Flowable `8.0.0`, baseline SHA `0779d68e5a3385b74d8acb8bc37901ff54513249` |
| Business-semantics reference | PigX Flowable P16-R accepted baseline `c9564f56a653e21ac2b490ecf83b1fc6e1fa6218` |

Git history, `LICENSE-MIT`, `LICENSE-APACHE`, `THIRD-PARTY-NOTICES.md` and all
upstream copyright notices are preserved. `origin` = sutraflow fork,
`upstream` = startr-trade/sutra. No history was rewritten; all SutraFlow work
lands on `agent/*` branches as normal commits.

## What upstream v0.9.0 is

Sutra is a Rust-native, message-native BPMN 2.0 + DMN workflow engine. One
Cargo workspace under `rust/` (~52 crates); the composition root is
`sutra-dist`, which produces the `sutra-engine` binary. Deployment units are
self-contained "deployment packages" sealed into `.sutra` archives and
hot-deployed into a shared engine instance.

Authoritative layout and layering rules: `CLAUDE.md`, `rust/TESTING.md`,
`docs/src/` (mdBook).

## Verified baseline facts (SF00)

- Rust toolchain pinned by `rust/rust-toolchain.toml`: **1.96.0**
  (rustfmt + clippy components).
- `cargo build --locked --release -p sutra-dist` — **PASS**, 14m18s on
  macOS arm64 (Apple Silicon), producing `rust/target/release/sutra-engine`
  (~57 MB, stripped).
- `cargo build --locked --release -p sutra-cli` — **PASS** (`sutra` CLI:
  `package`, `deploy`, `migrate`, `lint`, `describe`, …).
- `make lint` (clippy `--workspace --all-targets -D warnings` +
  `sutra-archtest` neutrality gate, 8 tests) — **PASS**, 7m44s.
- `sutra migrate` against PostgreSQL 16 — engine head **V1401** (39
  migrations), audit head **V206** (6 migrations).
- Real lifecycle on `examples/approval-hold`: park → SIGTERM → restart →
  message-correlated resume → terminal. Evidence:
  `evidence/sf00/postgres-lifecycle.md`.
- Engine image: `rust/Dockerfile` multi-stage → distroless
  `cc-debian12` runtime pinned by digest; `sutraflow-engine:dev` built via
  `deploy/sutraflow-dev/docker-compose.yml`.

## Deliberate divergences from upstream (so far)

Only additive SutraFlow scaffolding — no engine-code changes yet:

- `deploy/sutraflow-dev/` — isolated dev compose (PG16 engine DB + audit DB
  + engine + durable audit spool), dedicated `NOBYPASSRLS` runtime role.
- `.github/workflows/sutraflow-dev.yml` — PG-backed smoke CI.
- `docs/*` SutraFlow deliverables, `tests/flowable8-parity/`, `evidence/`.
- README carries a SutraFlow provenance note. Upstream `sutra-*` crate names,
  `q:` namespace, config prefixes and migration history are unchanged on
  purpose (upstream-sync compatibility, per task §2.5/§SF00-05).

## Known upstream quirks recorded during baseline

- The engine **refuses to start** if the datasource role can bypass RLS
  (`SUTRA.STARTUP.RLS_BYPASS_RISK`, ERROR). Dev stacks must provision a
  dedicated `NOBYPASSRLS` role — see `deploy/sutraflow-dev/init/01-audit-db.sql`.
- The distroless runtime has no shell: Docker `HEALTHCHECK` cannot exec;
  readiness is polled from the host (`/sutra/health/ready`).
- `SUTRA.CONFIG.AUDIT.SAME_SERVER` WARN when audit DB shares the engine PG
  instance — acceptable for dev, separate instance required for production.
- Deployment package lint emits `SUTRA.CHANNEL.NO_IDEMPOTENCY_KEY` and
  `SUTRA.CONFIG.VALIDATION.POSTURE_UNDECLARED` warnings on the bundled
  examples (upstream-known, non-blocking).
