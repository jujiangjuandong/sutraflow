# Engine Gap Analysis — SF01 → SF02..SF12

Source-level audit of Sutra v0.9.0 vs Flowable 8.0.0 semantics. Statuses per
FLOWABLE8-PARITY-MATRIX.md. Priorities: P0 = blocks enterprise BPMN parity;
P1 = required for production adoption; P2 = completeness; P3 = long-term.

## SF03 — Human Task Engine (core implementation complete; bounded gaps remain)

The original SF01 finding was that `userTask` only behaved as a channel
wait state and had no managed task entity. SF03 closes that core gap.

Implemented on `agent/sf03-a-human-task-entity`:

- Engine-database `human_task` entity with tenant, process/activity identity,
  assignee/owner, candidates, status, priority, due/follow-up, and revision.
- `<q:task>` BPMN binding, mutually exclusive with channel `<q:source>`.
- Transactional create/complete/cancel integrated with the instance step commit.
- Claim, unclaim, assign, delegate, resolve, complete, query, history,
  comments, identity links, and task-variable API surfaces.
- `TaskIdentityProvider` SPI, claims-only default, fail-closed authorization,
  OIDC RS256 authentication, and TASK_* audit events.
- Existing channel-driven UserTask wait behavior remains supported.

Evidence: `docs/SF03-HT-PROBE-MATRIX.md`; HT01–HT24 were exercised
against PostgreSQL 16.

Remaining gaps (do not claim complete Flowable parity):

- Human-task storage currently has PostgreSQL-only migrations; MySQL/MariaDB
  and SQL Server task-store parity is not implemented.
- Attachments, due-date scheduler actions, and a standalone task-cancel
  operation are not implemented.
- The full external identity directory remains pluggable/partial behind
  `TaskIdentityProvider` (K5/M23).
- Multi-instance Human Task support is delivered by SF04 and tracked in the
  following section, not an SF03 gap.

## SF04 — Multi-instance execution (core semantics implemented; bounded gaps remain)

SF04 implements Option B from `docs/SF04-MULTI-INSTANCE-ADR.md`:
waits are keyed by `(node_id, activity_instance_id)`, and the MI runtime
record is persisted inside the existing instance snapshot. It does not add
a second execution state machine.

Verified core behavior:

- Parallel and sequential MI with independent per-iteration activity identity.
- AII-keyed multiple waits at the same BPMN node.
- MI UserTask with one durable Human Task per iteration.
- Collection-driven input via `loopDataInputRef` and typed
  `inputDataItem` capture.
- Live `nrOfInstances`, `nrOfActiveInstances`, and
  `nrOfCompletedInstances` updates.
- `completionCondition` early exit, including transactional cancellation
  of outstanding MI UserTasks and wait resolution.
- Mid-MI process restart and continuation.

Evidence is recorded in `docs/SF04-PROBE-MATRIX.md`:
PAR-011..PAR-015 and RESTART-MI. PAR-014 verifies collection input
(19/19); PAR-015 verifies live counters and early exit (16/16).

Remaining bounded gaps — do not claim parity until separately probed:

- Voting semantics (会签/或签/顺序签) beyond BPMN completionCondition
  (SF04-late).
- Dynamic add/remove MI instances (SF05).
- MI over CallActivity/SubProcess inner execution depth.
- MI over message/timer catch inner activities.
- Per-iteration timer-boundary scheduling and HT16 interaction.
- `loopDataOutputRef` / output collection.

The executor's `Parallel` MI represents concurrent BPMN execution instances
and independent wait lifecycles. It is not a claim that each iteration is
scheduled on a separate operating-system thread.

## P0 — Dynamic migration depth (SF05)

`/admin/instances/{id}/migrate` + `sutra-engine/src/migrate.rs` exist
(deployment node-index based). Unverified vs Flowable: arbitrary historic-
node rollback, 1:N/N:1 execution moves, parallel-branch cancellation, MI-state
preservation, timer/event-subscription/human-task consistency during moves,
failure rollback atomicity. Needs a dedicated migration test matrix before
any "supported" claim.

## P1 — Events & subprocess gaps (SF06)

Missing node kinds: **signal events, conditional events**. Present but
shallow: compensation (boundary kind exists; handler semantics partial),
non-interrupting boundary variants need matrix tests. Call activity /
transaction / ad-hoc / event subprocess exist in the model.

## P1 — Jobs & async parity (SF06)

Durable `timer_schedule`, leader-gated poller, `lease`+heartbeat,
`dead_letter`+replay exist. Missing/unverified: async-before/after activity
flags, job retry/backoff policy surface, dead-letter for failed jobs vs
messages, tenant-fair scheduling, job query API.

## P1 — Expression & decision parity (SF07)

`sutra-feel`/`sutra-dmn` are real but unverified against DMN TCK and FEEL
edge cases (temporal, numeric precision, list/context/range, hit-policy
matrix). FEEL≠JUEL is an accepted divergence — do NOT add JVM expression
compat.

## P2 — API/SDK/ops (SF09, SF12)

No Task/Job/History REST surface yet (admin instance history exists).
No standalone Rust SDK crate (engine lib is embeddable — formalize).
Prometheus metrics endpoint not found; OTLP tracing exists (opt-in).
No load/soak numbers — performance claims forbidden until SF12 measures.

## P2 — Security hardening (SF08)

Verify: XXE in BPMN/DMN XML, expression sandbox limits, outbound HTTP SSRF/
DNS-pinning (PigX P16-R lesson — port the *requirement*, not the Java code),
request-size limits, path escape in package/archive handling, tenant model
beyond deployment labels.

## Explicit non-goals this round

- No ACT_* schema cloning (task §2.4).
- No JUEL/Java expression compatibility.
- No PigX/Didaima coupling.
- No engine-core refactor before SF01 sign-off.
