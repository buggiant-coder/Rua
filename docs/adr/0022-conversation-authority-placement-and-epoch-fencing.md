# ADR 0022: Conversation Authority, placement, and epoch fencing

**Status:** Accepted

**2026-12-04 clarification — implementation pending.** This ADR is the
canonical Authority-adoption and epoch-fencing contract. ADR-0060 governs Chat
identity, creation, membership and Device-selection UI; it does not override
this ADR's target-owned adoption or require the previous Authority's release.
Current direct-adoption handlers still reject this operation; restoring
conformance is separate implementation work.

## Context

A Chat can be viewed and controlled from several Devices while execution and
durable foreground mutation occur on one Device. Local history copies, live
streams, controllers, and synchronization replicas are insufficient to decide
which Device may accept input or finalize a Turn.

Rua therefore needs one business authority per Chat Address, an explicit
placement record, and a generation token that invalidates work accepted by an
older authority. Without all three, a network partition or delayed command can
produce concurrent writers, stale Stop operations, or divergent terminal facts.

The current server implements these concepts in the conversation authority,
placement, router, target, input-intake, and Device Command Bus services.

## Decision

### D1 - One Conversation Authority owns one Chat

For each materialized Chat Address, exactly one Conversation Authority is active
on the authority Device. It owns:

- current placement and Authority Epoch;
- at most one Active Turn;
- the runtime Conversation Input Queue;
- accepted-submission identity and command deduplication;
- the Conversation Driver and ACP binding;
- Stop, interjection, queue, model, and Chat-option controls;
- the Turn Writer and serialized transition to the next Turn or idle;
- the authoritative Conversation Control View.

Deep implementation modules may perform parts of this work, but they are not
independent business authorities.

Every frontend is a viewer and controller, including one on the Authority
Device. Local and remote Chat operations must share authority resolution,
validation, and handling; only the lowest delivery adapter differs. The local
path must not bypass Authority admission. The Authority owns the Active Turn's
model calls and Tool invocations. A future Tool may delegate resource access or
work to another Device without transferring the Chat's Authority.

Authority Epoch identifies execution placement, while Chat Configuration
Revision identifies saved settings. Updating settings does not itself transfer
Authority; observing a newer configuration does not authorize an obsolete
Device to execute.

### D2 - Placement is durable Chat state

Conversation Authority Placement identifies the Device currently permitted to
host authority for the Chat. The Session File is the sole durable authority for
the current placement and epoch.

Chat Index may contain a denormalized placement copy for list display, and Turns
may retain producing-Device provenance. Neither may be used to route a mutation
when the Session File placement is missing or disagrees.

Both standalone Chats and Project members may change placement through the
same Authority-adoption protocol. Project membership does not pin execution to
a resource Device; identity and membership follow ADR 0060.

### D3 - Authority Epoch fences every mutation

Initial Chat materialization occurs only when the target accepts the first
input, for both Agent and Project scopes. Draft model/ACP choices remain at the
source; ACP binding and Session startup follow acceptance. Media upload stages
files at the source without installing placement; required files are transferred
and verified before target acceptance. Queries and ordinary controls never
create a missing Chat. Explicit ACP operations on existing Chats retain their
authority-owned behavior.

A rejection before acceptance leaves no materialized Chat. An execution failure
after acceptance retains the Chat, input, and committed failure fact. A lost
acceptance reply is an unknown result, not proof of rejection: the browser keeps
the original submission data in its existing draft/storage lifetime for refresh
reconciliation. This does not add server restart recovery or an exactly-once
guarantee for external side effects.

Remote input confirmation has a finite 30-second window starting after required
media preparation, independent of the shorter control-command window. The
prepared delivery payload stays stable across observation of the same attempt;
a confirmation timeout neither cancels accepted work nor proves rejection. An
unconfirmed HTTP result carries `mode: unconfirmed`, `delivery_unknown`, and the
original Chat, submission, Device delivery, target, and sequence identifiers;
Authority-owned input IDs and acceptance timestamps remain absent until known.
The source preserves its existing submitted draft for canonical-history
reconciliation and does not automatically resend the mutation.

An acceptance reply follows complete canonical admission, including the first
Chat configuration, placement, and user boundary. Post-commit Sync publication
runs under the existing Workspace Runtime task tracker with cancellation and a
finite lifetime; a blocked Sync lock cannot hold the acceptance reply. Optional
Control View enrichment has a bounded best-effort wait and may be omitted.

Each successful initial materialization or authority adoption installs a new
Authority Epoch represented by Rua's sortable HLC tuple
`(wall_ms, logical_counter, device_id)`. It is an opaque generation token to
callers, not a sequential counter or user-visible Turn number. Every
state-changing command and accepted foreground operation is evaluated against
the current Chat Address, authority Device, and epoch.

A receiver that has observed a newer Epoch rejects stale submit, stop,
interjection, queued-input mutation, Chat control, Media commit, and terminal
transition attempts. It returns a typed redirect or conflict containing current
placement information when available.

Accepted submissions, Active Turns, controls, Conversation Live Activity,
terminal facts, and stable Turns carry the Epoch that accepted or produced
them. After replicas converge, higher-Epoch history wins at conflicting
positions; lower-Epoch output may remain available for diagnostics but is
excluded from normal history, Context Projection, Memory, summaries, and UI.

### D4 - Authority switch is target-owned adoption

When the current Authority is reachable and confirms a non-steady Turn,
ordinary switching rejects immediately. The rejected request does not
automatically Stop execution, clear queued work, queue a future switch, or
trigger follow-up actions. The user may retry after the Turn becomes steady.

If the previous Authority is unreachable, a stale replicated non-terminal Turn
does not permanently block explicit adoption. The selected target preserves
usable synchronized content and handles the unrecoverable old Turn as
interrupted under the existing recovery contract. It does not replay the Turn,
repeat Tool side effects, invent missing content or automatically resend input.
This offline exception does not prove the old process stopped; D5 defines the
accepted fencing and convergence guarantee.

A user-directed switch sends one adoption command directly to the selected
target Device. It adopts the newest available complete configuration and usable
validated history, persists its new placement and epoch, constructs local
authority state, and only then acknowledges success. Offline adoption cannot
guarantee recovery of changes the old Authority never synchronized; it does not
wait indefinitely to prove that it has the old Device's final state. Missing
configuration or inconsistent history is not filled from defaults or invented.

Media references and metadata are retained, but missing historical attachment
bytes do not block adoption. Fetch and verify them when a read or execution
actually needs them under ADR-0030. Failure affects that dependent operation;
it does not authorize silently removing media from model context.

An adoption timeout is unconfirmed, not rejection or cancellation. The current
page pauses submission and setting changes while reading the selected target's
actual state. If that target is unreachable, the user may explicitly choose a
different reachable target; the controller does not automatically resend the
old request. Late outcomes converge by Authority Epoch. Reopening uses ordinary
Authority resolution rather than a persisted handoff workflow.

The source Device does not appoint the target by editing a local projection.
There is no all-peer election or automatic best-Device selection. The target's
successful durable adoption is the linearization point.

### D5 - The old authority is superseded

After adoption, the new authority makes one bounded best-effort supersession
attempt to the previous authority after acknowledging the successful adoption.
Failure does not roll back adoption or create a durable retry queue. A previous
authority that has observed the higher Epoch rejects stale work; any lower-Epoch
facts produced before it learns the supersession lose during convergence.

Offline adoption does not prove that the previous Device's process has stopped.
Until it observes the higher Epoch, that Device may continue model or Tool work;
external side effects already performed cannot be undone by epoch fencing. The
accepted guarantee is one surviving logical Authority and convergence of
conflicting facts, not instantaneous physical exclusion across a network
partition. This design does not add a coordination service, lease or quorum to
provide that stronger guarantee.

Unclaimed queue entries do not migrate. They are runtime authority state and
are superseded by a successful adoption. Existing Device-bound Tasks retain
their execution placement and lifecycle. A switch request does not stop an
Active Turn to make it admissible. A previous Authority that later observes the
newer Epoch rejects obsolete work under the same supersession rules.

### D6 - Controllers route; they do not decide

For existing Chats, the Conversation Authority Router reads current placement, chooses local or
remote transport, includes the epoch, and may follow exactly one higher-Epoch
Authority Redirect with the same command or submission identity. It verifies
the redirect against the target's initial Conversation Control View, stores the
Verified Authority Observation without minting a new Epoch or publishing a new
switch fact, and rejects a second redirect instead of looping. It does not infer
authority from connection presence.

Frontends, CLI adapters, Device Sessions, Active Stream registries, and sync
consumers are controllers, transports, or projections. None can decide whether
a Chat is busy, terminal, or ready for the next input.

### D7 - Control View is the read-only authority projection

The authority publishes an ordered Conversation Control View containing
placement, epoch, revision, Active Turn, queue, ACP state, current Chat options,
and allowed controls. Viewers use it to render and target commands.

The view is not a second writable state machine. A local view of a remote Chat
must not be synthesized from stale history or frontend assumptions.

## Hard invariants

- A Device accepts mutations only for the current Authority Epoch it has
  observed for the Chat Address.
- Authority Epoch is a totally ordered HLC value, never `N + 1` or bare wall
  time.
- Session File placement is the durable routing authority.
- Every mutating remote command is epoch-fenced.
- A Device that has observed a higher Epoch cannot finalize or publish old-Epoch
  authoritative state; unobserved old-Epoch facts cannot win conflicting
  canonical positions after convergence.
- Authority adoption is committed by the selected target Device.
- Project membership does not appoint the execution Authority.
- Runtime queue entries do not migrate during authority switch.
- A controller follows at most one verified higher-Epoch redirect per
  foreground operation and preserves command identity.
- Lower-Epoch conflicting history never enters normal model or UI projection.
- Control View is a projection, not an independent authority.

## Authority, persistence, concurrency, and failure boundaries

**Authority.** Conversation Authority owns all foreground Chat decisions. The
Router locates it; Device Session transports commands; Sync carries durable
facts after commit.

**Persistence.** Placement and epoch live in the Session File. Active execution
handles and queue entries are memory-only. Adoption requires a complete usable
configuration and validated history; referenced media bytes are obtained and
verified when a dependent operation needs them.

**Concurrency.** A per-Chat transition gate serializes local adoption, input
acceptance, stop/interjection, terminal commit, and queue handoff. HLC ordering,
manifest validation, redirect verification, and higher-Epoch conflict handling
determine the surviving authority generation; the design does not introduce a
distributed election, lease, or quorum.

**Failure.** Unreachable targets, stale epochs, incomplete preparation, and
missing authoritative Session state fail explicitly. A controller does not
queue indefinite intent or fall back to local execution. Recovery reconciles
stale local execution as interrupted rather than replaying it.

## Consequences

- Cross-device control has one routing and fencing model.
- Stable replication cannot grant foreground write authority by itself.
- Authority adoption supersedes old unclaimed queue entries without migrating
  the queue or existing Device-bound Tasks.
- Readers must distinguish durable placement, runtime Control View, and
  transient connection state.
- Every new Chat-scoped mutation must carry or resolve an Authority Epoch.

## Rejected alternatives

- Elect authority from whichever Device receives the request.
- Infer authority from an active stream or local history copy.
- Store placement only in Chat Index or frontend state.
- Treat conflicting old- and new-Epoch writes as simultaneously canonical.
- Transfer runtime queue entries during authority adoption.
- Route stale commands without epoch validation.
- Automatically choose or change execution Authority without user selection.

## Implementation and verification

Current implementation anchors include:

- `crates/rua-server/src/services/conversation_authority.rs`;
- `crates/rua-server/src/services/conversation_authority_placement.rs`;
- `crates/rua-server/src/services/conversation_authority_router.rs`;
- `crates/rua-server/src/services/conversation_authority_target.rs`;
- `crates/rua-server/src/services/device_command_bus.rs`;
- `crates/rua-server/src/services/conversation_input_intake.rs`.

Verification must cover HLC ordering, local and remote routing, stale-epoch
rejection, target-owned adoption, one-redirect verification and observation,
second-redirect rejection, missing Session placement, adoption for both Project
members and standalone Chats, takeover from an offline previous Authority,
ordinary non-steady refusal without automatic actions, offline interruption
without replay, adoption from available complete state, missing-media adoption
and later demand failure, uncertain-receipt control gating, superseded queue entries,
lower-Epoch projection exclusion, and stale terminal attempts. Relevant suites include
`crates/rua-server/tests/infra/conversation_authority.rs`,
`crates/rua-server/tests/infra/conversation_authority_target.rs`,
`crates/rua-server/tests/infra/device_session_control_view.rs`, and
`crates/rua-server/tests/infra/conversation_input_intake.rs`.

## Related decisions

- ADR 0018: Complete Chat Address.
- ADR 0019: Fixed Project resource binding.
- ADR 0023: Active Turn, Turn Writer, and input queue.
- ADR 0024: Stop, interjection, and Viewer Disconnect.
- ADR 0030: Authority-routed Media transfer.
- ADR 0032: Task authority routing.
- ADR 0037: Device Network Runtime and shared Device Sessions.
- ADR 0044: Live-assisted hydration and cross-device conversation continuation.

### 2026-12-05 batch conformance record

The 2026-12-04 core-state batch implemented the target-owned online adoption path
(`feat-51`, `f558493`), offline convergence and detached-Turn interruption
(`feat-52`, `2b9cc13`), adoption-receipt Epoch checks (`feat-54`, `ed974c3`), and
media-missing adoption (`feat-53`, `be8b799`). Passing evidence includes
`device_session_control_view/handoff.rs` (`target_device_commits_authority_adoption_and_supersedes_the_old_authority`,
`reachable_authority_with_an_active_turn_rejects_adoption_immediately`,
`local_target_adopts_through_the_same_target_owned_path`), `handoff.rs` offline
tests, and `unit_server/adopt_receipt_epoch.rs`.

Known open items from combined acceptance: four `contract_chats_http/chats_lifecycle`
tests still assert the superseded cooperation/rejection flow; three of them receive
`503` from the remote-Authority lookup before the local active-Turn check. Whether
that ordering should be a definite `409` remains to be decided. The full
authority matrix (two redirects, missing Session placement, Project member and
standalone takeover) was not re-run in this batch.
