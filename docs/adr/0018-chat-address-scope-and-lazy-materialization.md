# ADR 0018: Chat Address, scope, and lazy materialization

**Status:** Accepted

The identity and draft rules follow [ADR 0060](0060-unified-chat-lifecycle-and-device-chip.md). The physical layout and clean cutover follow [ADR 0061](0061-rua-storage-layout-and-clean-start.md).

## D1 · Address and navigation

Within one identity, `ChatAddress` identifies a Chat by `chat_id`. Console opens `/chats/<chat-id>`. The selected Agent and optional Project are independently validated attributes. Routing, cache keys, notifications, synchronization targets and owned Task references use the same Chat identity. The server generates UUID v4 and the UUID validation boundary accepts caller-supplied UUIDs of other versions.

## D2 · Membership and assignment

A draft has zero or one fixed Project. First accepted input publishes that membership. A later change of selected Agent preserves the same address, history and Project. A claimed Turn retains its recorded Agent assignment. Authorization and placement are resolved from their owning services.

## D3 · Physical storage

The current Rua root and validated Chat ID select `chats/<chat-id>/`. Both presentations share the same storage, index and media service. A production reader or writer cannot choose an arbitrary Agent or Project directory for Chat data. Isolated staging belongs to first materialization.

## D4 · Lazy Chat

Opening a route, editing a draft, discovering available ACP runners or staging an attachment preserves the draft. The draft has no committed Session File, Authority or list row. A read of missing history can return not found. An already accepted remote list fact may be visible before the transcript arrives locally.

## D5 · Materialization and failure

First input acceptance on the selected Device publishes one Chat with the chosen ID, membership, Agent, execution position, configuration, first input and managed workdir. The distinction between canonical commit and repairable index update permits recovery after interruption. A definitive rejection preserves the editable draft. A lost reply or simultaneous retry reconciles against the original submission. Concurrent delivery cannot create a second first Turn.

ACP execution uses its own entry/admission contract. Attachment staging is finalized through accepted input. A UI visit, media preview or runner discovery confers no authority.

## D6 · Replication and verification

An inbound fact whose embedded Chat Address conflicts with its replication target is rejected. The selected Agent and the receiving Device cannot reinterpret an address. Exercise direct links, both memberships, lazy reads and uploads, concurrent first submissions, lost receipts, reopens, current-format projection repair and ordinary authorization at the public boundary.

Implementation anchors include `libs/rua-core/src/{chat,chat_store}.rs`, `crates/rua-server/src/services/first_chat_submission.rs`, `crates/rua-sync/src/{chat_adapter,evergreen_chat_adapter}.rs`, and the first-turn Console end-to-end tests.

## Related decisions

- ADR 0019: Project and Project-Scoped Chat resource binding.
- ADR 0020: Session File and append-only Message Log.
- ADR 0021: Chat Index as a complete non-authoritative projection.
- ADR 0022: Conversation Authority placement and epoch fencing.
- ADR 0030: Chat Media ownership and authority-routed transfer.
- ADR 0035: Chat CLI single-request adapter and resident server boundary.
