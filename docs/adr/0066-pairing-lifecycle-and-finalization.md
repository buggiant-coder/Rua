# ADR-0066: Pairing lifecycle, finalization marker, and admission fence

> **Status:** Accepted
> **Date:** 2026-12-08
> **Related:** [ADR-0036](0036-master-identity-device-list-and-pairing-trust.md), [ADR-0041](0041-bidirectional-first-sync.md), [ADR-0063](0063-device-group-epochs-and-real-device-revocation.md)

## Context

`POST /sync/pairing/join` currently awaits `PairingTransaction::commit`, which
runs `reinit_sync_after_pairing` synchronously. That function does the entire
post-pairing sync initialization: it clears and rebinds the `SyncNode`,
registers peers, publishes epoch manifests, captures a Bootstrap Full Export,
restarts the sync runtime, and schedules the first sync cycle.

As a result "pairing complete" means different things on the two sides of a
pairing:

- The joining Device only returns from `join` after membership is durable **and**
  the local full export is captured, the `SyncNode` is rebound, and the sync
  runtime is active.
- The adding Device's listener finishes at membership commit and can appear
  paired much earlier.

The joining Device therefore shows a long, unexplained pairing spinner that
covers work the user did not ask to wait for. Members durable membership and
sync readiness are two different facts, and only the first one is a pairing
outcome.

`CONTEXT.md` already names the three facts: **Pairing Membership Commit**
(displayed as Paired), **Pairing Sync Finalization**, and **Sync Ready**. This
record makes the phase boundary, the durable marker, the safety invariant, and
the failure/restart recovery normative.

## Decision

### 1. Three-phase lifecycle

Pairing has exactly three observable phases:

| Phase | Meaning |
|---|---|
| **Paired** | Durable membership facts are written: Device List, Device Group metadata, Network Epoch Manifest chain + Content Key ring, and NetworkSecret. The Device is a member. |
| **Finalizing** | The existing `reinit_sync_after_pairing` work runs in the background. |
| **Ready** | The sync runtime is active. From here on, existing sync progress and diagnostics are the source of truth (syncing, up-to-date, and so on). |

Paired is the pairing outcome and the point at which `POST /sync/pairing/join`
returns and the pairing UI on both Devices ends. Paired explicitly **does not**
include epoch manifest publication, `SyncNode` rebind, Bootstrap Full Export,
or sync runtime activation.

Finalizing is not a new sync step. It is exactly the work
`reinit_sync_after_pairing` performs today, moved behind the Paired boundary
into a background task. Finalizing is local work: local chat, configuration,
and tools remain usable while it runs, and a peer being offline does not block
Paired.

The phase model is the same for the joining and adding Device; both mean
membership durability by Paired and runtime activation by Ready.

#### 1.1 Scope: join / listener vs. network merge

This phase split governs the **pairing join / listener** path. The **network
merge** path (`AppState::apply_network_merge`, including its adopting role)
intentionally keeps finalization synchronous: a merge is a namespace switch, not
a membership commit, so it does not take the early-Paired boundary. Running
rebind → publish → capture → runtime-restart inline preserves the existing
capture-before-inbound-apply ordering without introducing a new window after an
early return; the trade-off is that the merge request and UI wait for
finalization to finish. If merge ever needs the same early-return treatment, it
must get its own ADR/PRD instead of reusing this decision.

### 2. Durable finalization marker

`sync/pairing_finalization.json` records that finalization is outstanding. It
is written atomically (temp -> fsync -> rename -> fsync parent) before the join
response returns Paired, and it carries at least:

- `state`: `pending`, `finalizing`, or `failed`;
- `last_phase`: the finalization step last entered, for diagnostics
  (`clear_sync_node`, `rebind_runtime`, `publish_export`,
  `capture_full_export`, ...);
- `last_error`: the user-visible failure reason, `null` while healthy;
- timestamps for diagnostics.

The marker is deleted only after finalization succeeds and the Device is Ready.
It is a diagnostic and recovery record, not a second membership state: it is
orthogonal to `membership.state` and `paired`. The public status projection
adds `pairing_finalization` with `state: none | finalizing | failed` next to
the unchanged `paired` and `membership` fields, and `ready`/`syncing` continue
to come from existing sync progress rather than from this object.

### 3. Admission fence and capture-before-inbound-apply

`inbound_apply_lock` remains the admission fence across the phase boundary.
The ordering is normative:

1. Before Paired returns, the Device enters the finalizing admission state and
   drains any in-flight inbound apply through the existing lock.
2. While finalization is pending, new inbound applies are blocked or rejected
   with `sync_finalizing`.
3. The background finalization task holds the admission gate until the
   Bootstrap Full Export has been **captured**.
4. The gate is released only after that capture completes, and **before** the
   new sync runtime starts.

This preserves the capture-before-inbound-apply invariant: no inbound change
can land between the captured baseline and the start of the new runtime, so the
first sync cycle applies against a snapshot it can trust. If finalization fails
before the capture completes, the marker remains and no new sync runtime starts
until a manual retry succeeds.

### 4. Failure and restart semantics

Finalization failure is an operational failure, not a membership failure:

- The Device stays Paired. Membership is never rolled back and `paired` stays
  `true`; the failure cannot revoke a security fact that was already committed.
- The marker stays on disk with `state: failed` and the `last_phase` /
  `last_error` of the failure.
- Only a manual retry re-runs finalization (for example through
  `POST /sync/pairing/finalization/retry`: no marker is a 200 no-op, an
  already-finalizing attempt is 409 Conflict, and a failed or pending marker
  starts finalization and returns 202 Accepted). There is **no automatic retry**
  and no background retry loop, so a persistent failure stays visible instead
  of being hidden by repeated attempts.

On process restart with the marker present, the server does not start the sync
runtime automatically. It reports `pairing_finalization.state = failed` with an
interrupted-finalization error and waits for a manual retry. Silently starting
sync after an interrupted finalization would skip the truncated steps — most
importantly the Bootstrap Full Export capture — and reintroduce the gap the
admission fence exists to close.

### 5. API and UI projection

- `POST /sync/pairing/join` returns 200 once membership is durable and the
  marker is written, with `pairing_finalization: {state: "finalizing"}`.
- `GET /sync/status` keeps `enabled`, `paired`, and `membership` unchanged and
  adds the orthogonal `pairing_finalization` object.
- Both pairing UIs end at Paired; the Device Sync surface presents Finalizing
  (paired, initializing sync) and, on failure, paired-with-failed-finalization
  plus a manual Retry action. Explicit sync actions may be disabled or return
  `sync_finalizing` while finalization is pending.

## Rejected alternatives

- **Keep Paired equal to fully sync-ready.** This is the current behavior: it
  makes a durable membership fact wait on local export and runtime work, blocks
  the join response and the pairing UI on unrelated steps, and gives the two
  sides of a pairing different completion meanings.
- **Roll back membership when finalization fails.** A committed membership is a
  security fact shared with the other Devices; revoking it because a local
  export failed would turn a recoverable local failure into a false unpaired
  state and could strand the network. Failure must be repairable in place.
- **Keep finalization state only in memory.** A process restart between Paired
  and Ready would lose the fact that finalization never finished, so sync would
  start with an incomplete baseline. The marker is what makes crash recovery
  correct.
- **Automatic retry loop.** Retrying in the background hides persistent
  failures, makes the Device Sync state flicker, and can thrash expensive full
  exports. Explicit manual retry keeps the failure observable and the recovery
  user-driven.

## Consequences

- The join request and both pairing UIs finish at Paired; the long spinner is
  replaced by an observable background Finalizing phase.
- `sync/pairing_finalization.json` is the durable record of unfinished
  finalization; support can read `last_phase` and `last_error` directly.
- `inbound_apply_lock` gains a documented role as the phase boundary fence, and
  the capture-before-inbound-apply ordering must be preserved by any future
  refactor of `reinit_sync_after_pairing`.
- Membership and sync readiness can be observed independently: `paired` is
  never derived from runtime state, and `ready` is never derived from the
  marker.
- The phase split, marker, and retry endpoint have landed. The join path now
  returns at Paired and no longer awaits post-membership finalization; this
  record stays the normative target for the pairing lifecycle.
