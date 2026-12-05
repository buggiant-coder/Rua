# ADR 0030: Chat Media ownership and authority-routed transfer

**Status:** Accepted

**Current boundary.** [ADR 0060](0060-unified-chat-lifecycle-and-device-chip.md) governs Chat identity and first-input materialization. Draft upload stages bytes without creating a Chat. The 2026-12-04 amendment permits Authority adoption before historical media bytes are available; fetch and validate them when used. Implementation conformance remains pending.

## Context

Agent-Scoped and Project-Scoped Chats can attach images, audio, and other media.
The HTTP-connected Device may be a controller while another Device owns the
Conversation Authority. If upload commits only on the controller and relies on
ordinary Sync, input can reach the authority before the referenced bytes.

Media also needs a stable ownership rule. Project Resource Root is user-owned
execution data and must not receive Rua-managed attachments. A per-Chat media
tree would duplicate files referenced by several Chats in one Workspace and
would couple storage layout to the conversation route.

The current server has Chat-scoped media endpoints, authority placement checks,
transfer authorization, Device Command Bus integration, and scoped storage.

## Decision

### D1 - Chat Media uses the shared Chat media store

[ADR 0061](0061-rua-storage-layout-and-clean-start.md) defines `<rua-root>/chats/media/` as the Device-local store for managed media objects and metadata. Retained Chats across Agent selections and Project memberships can reference the same media ID. Ownership and access checks remain Chat-addressed. External Project directories are independent.

### D2 - Media references are location-independent

Durable Conversation State stores the canonical reference `media/<uuid>`. The
reference does not encode a Device, absolute path, original filename, Project
resource path, transport URL, or local replica location.

Metadata such as content type, size, checksum, and display name may accompany
the managed object, but location is resolved through Chat scope and current
authority.

### D3 - Foreground operations are Chat-addressed

Assistant display images sourced from local files are imported before the
assistant Message is committed. This applies to Markdown images and closed
Markdown Plus `@figure` blocks, not ordinary links, code examples, Thinking,
Tool output, or user text. The Agent can name the original source; the runtime
owns copying bytes, creating the managed reference, and rewriting the persisted
display content. Import failure fails the output persistence operation rather
than falling back to a viewing Device's filesystem.

The media sidecar and Message metadata retain the source Device ID, original
`src`, and the execution working directory for relative sources, together with
MIME, byte size, and SHA-256. These are provenance, never a read fallback. The
destination absolute path is derived from the shared local Chat media store; it is not
a portable identifier. Media replication preserves the complete sidecar,
including unknown metadata fields. Existing HTTP, data, and blob sources are
not downloaded by the local-file importer.

Console Markdown resolves managed references using the complete Chat Address.
Unimported local sources are not previewed on the controller Device. Ordinary
Sync remains a replica mechanism, not a prerequisite for foreground reads.

Upload, read, and preview use the addressed Chat and the same media service for both memberships. Membership and shared physical storage do not replace Chat authorization.

An endpoint must not infer the active Agent from browser state or expose an
unscoped upload that stores data before Chat identity is known.

### D4 - Foreground transfer terminates at Conversation Authority

The current authority Device accepts and atomically persists uploads needed by
the Chat. If a controller receives the HTTP request, it routes control through
the shared Device Session and transfers bytes through the bounded bulk-transfer
path to the authority.

Read and preview resolve the same authority. A verified local replica may serve
a read as an optimization, but absence of a replica cannot make media
unavailable while the online authority can serve it.

### D5 - Upload and input are fenced by Authority Epoch

Each upload carries the Chat Address and observed Authority Epoch. The target
commits only if it is still authority for that epoch. The response includes the
canonical media reference and accepting epoch.

Conversation input referencing the upload must be accepted by the same
authority generation. If placement changes between upload and Submit, the stale
submission is rejected and the client routes the bytes and input to the new
authority. An unreferenced old-authority upload is eligible for garbage
collection.

### D6 - Draft uploads are staged

Before the first accepted input, a draft may stage bytes against its selected target. It acquires neither a durable Chat nor an Authority Epoch. Confirm referenced staged media through the first-submission boundary in ADR 0060. Expired or unreferenced staging is eligible for cleanup.

### D7 - Conversation input carries references, not bytes

Input delivery contains validated `media/<uuid>` references and required media
metadata. It never embeds attachment bytes in the conversation command.

The authority verifies that required media is present and valid before
accepting input that depends on it. This makes the accepted Turn self-contained
on its execution Device.

### D8 - Authority adoption retains media references and fetches bytes on use

Both Project members and standalone Chats use target-owned Authority adoption
under ADR-0022. Adoption validates the available Conversation State and retains
its canonical media references and metadata; it does not wait to copy every
referenced historical attachment to the target.

A read or execution that needs missing bytes fetches them through the existing
authorized media transfer path and verifies them before use. An unavailable
attachment fails that dependent operation explicitly. It is not silently omitted
from history or model context, and unrelated operations remain usable. A new
Authority lacking bytes must use authorized holders/replicas rather than
recursively requesting its own absent copy. Device-local source paths are not
read fallbacks.

Remove transfer/preparation gates dedicated only to Authority adoption. D7's
validation of media required by an actual input remains in force, as do atomic
media commits, authorization, content integrity and reference-aware cleanup.

### D9 - Sync is background replication

Workspace Sync may replicate media for offline access, recovery, and future
reads. It is not the foreground correctness path for upload, input acceptance,
preview, read, or Authority adoption.

Deletion is reference-aware. Removing one Chat removes its media reference but
does not reclaim shared content still referenced by another retained Chat.
Physical blob reclamation belongs to Media garbage collection.

## Hard invariants

- The instance Chat media store owns managed Media.
- Durable media references contain no Device or absolute path.
- Foreground upload commits on the current authority Device.
- Upload and dependent input use the same Authority Epoch.
- Input commands carry references, never attachment bytes.
- Authority adoption preserves media references without requiring all bytes;
  actual media use verifies availability and integrity independently from history hashes.
- Sync is not required for foreground success.
- Shared referenced content is not deleted prematurely.

## Authority, persistence, concurrency, and failure boundaries

**Authority.** Conversation Authority decides foreground media placement and
acceptance. Media storage owns bytes and metadata; Device Session owns transfer;
Sync owns later replication.

**Persistence.** Upload uses atomic file commit under the scope Workspace.
Conversation State persists only canonical references. Transfer authorization
is short-lived runtime state and is not a durable media identity.

**Concurrency.** Epoch validation linearizes upload with authority movement.
Remote transfer retries use their operation identity and atomic commit rules;
separate uploads of identical bytes may still receive different Media UUIDs.
Input acceptance verifies availability after upload completion.

**Failure.** Stale placement returns a typed redirect or conflict. Interrupted
transfer leaves no committed partial object. Missing authority, invalid media,
or unavailable required bytes fails explicitly without local fallback or
waiting for a global Sync cycle.

## Consequences

- Controllers can upload to and read from a remote authority immediately.
- Agent and Project Chats share one media service.
- Authority switching is independent of historical media availability; dependent
  reads and execution use bounded verified transfer when needed.
- Orphan and shared-content collection need explicit reference accounting.
- Conversation records remain portable because media references are path-free.
- Content identity is the Media UUID/reference; byte equality alone does not
  imply deduplication.

## Rejected alternatives

- Upload to the HTTP-connected Device and wait for Sync.
- Store Project Chat attachments in Project Resource Root.
- Give each Chat a separate Workspace-level media tree.
- Encode Device identity or absolute paths in `media_ref`.
- Embed bytes in Conversation Input Delivery.
- Treat manifest equality as proof that all media bytes exist.
- Fall back to controller-local media on authority failure.

## Implementation and verification

Current implementation anchors include:

- `crates/rua-server/src/endpoints/chat_media.rs`;
- `crates/rua-server/src/services/chat_media_transfer.rs`;
- `crates/rua-server/src/services/device_command_bus.rs`;
- `crates/rua-server/src/services/sync_transfer.rs`;
- `libs/rua-core/src/chat_store.rs`;
- `crates/rua-server/src/services/chat_storage.rs`.

### Current implementation gaps

The prepare step is epoch-fenced, but final transfer commit is not.
`crates/rua-server/src/services/device_command_bus.rs` loads placement and
compares `ChatMediaPrepareCommand.authority_epoch` before calling
`ChatMediaTransferRegistry::authorize_upload`. However,
`AuthorizedMediaUpload` in
`crates/rua-server/src/services/chat_media_transfer.rs` stores no Chat Address
or Authority Epoch, and
`complete_upload` commits metadata using only the operation ID and transfer
attributes. It cannot revalidate placement if authority changes after prepare
and before commit.

Current tests cover stale epoch rejection during prepare and rejection of
dependent input carrying an old upload epoch, including
`crates/rua-server/tests/infra/sync_transfer.rs` and
`crates/rua-server/tests/infra/conversation_authority_target.rs`. They do not
cover the prepare-success, authority-switch, commit race. D5 remains the
accepted requirement: final commit must execute under an authority gate or
otherwise compare the stored Chat Address and accepted epoch before making the
object visible.

Verification must cover both scopes, local and remote upload/read, stale epoch,
first-upload materialization, authority change between prepare and commit,
interrupted transfer cleanup, adoption with absent historical media, verified
fetch on dependent use, explicit unavailable-media errors, shared references,
and no resource-root writes. Relevant suites
include `crates/rua-server/tests/contract_console_http/chat_media.rs`,
`crates/rua-server/tests/infra/conversation_authority_target.rs`,
`crates/rua-server/tests/infra/sync_transfer.rs`, and
`crates/rua-server/tests/endpoints/media_sync_regression.rs`.

## Related decisions

- ADR 0018: Chat Address and Lazy Chat.
- ADR 0019: Workspace and Project Resource Binding.
- ADR 0022: Authority placement and epoch fencing.
- ADR 0023: Input acceptance and Turn ownership.
- ADR 0027: History references and durable replacement.
- ADR 0037: Device Network Runtime and shared Device Sessions.
- ADR 0039: Domain sync adapters and publication seam.
- ADR 0046: Chat deletion tombstones and storage accounting.

### 2026-12-05 batch conformance record

`feat-53` (`be8b799`) removed the requirement that all historical media bytes be
available before Authority adoption. `handoff_completes_with_unreachable_media_and_fails_only_its_own_read`
and `media_read_admission_is_scoped_to_the_chat_that_owns_the_reference` pass.
The earlier prepare-versus-commit Epoch race described above is not closed by
this batch and remains an accepted follow-up requirement.
