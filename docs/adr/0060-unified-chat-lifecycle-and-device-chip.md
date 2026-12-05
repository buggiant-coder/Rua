# ADR 0060: Unified Chat lifecycle and Device chip

**Status:** Accepted on 2026-11-30. Implementation conformance and live
multi-instance acceptance are tracked below.

**2026-12-04 scope clarification.** Authority adoption, offline takeover and
epoch fencing are governed by [ADR 0022](0022-conversation-authority-placement-and-epoch-fencing.md).
This ADR defines Chat lifecycle and Device-selection presentation, not a second
Authority-transfer protocol.

## Decision and scope

Within one user identity, `chat_id` identifies one Chat. A user Chat has a selected Agent, one current Conversation Authority after materialization, and zero or one Project fixed from draft creation. Membership selects Project navigation, resource context and lifecycle checks. Both presentations use one Chat route, controller, composer, admission contract and placement policy. Project screens may compose their own header, resource browser, history drawer and archive actions around the shared conversation. The execution Device can differ from every resource Device.

This record accepts the parts of [ADR 0059](0059-unified-chat-and-device-resources.md) concerning these boundaries, particularly D1–D3, D9–D10, D12–D14, D18–D20, D30–D32, D35, D37–D38, D48 and the executor/placement distinction in D41/D49. Its identity, creation and membership rules take precedence over earlier scoped-address, first-upload and Project-pinning rules in ADRs 0018, 0019, 0022, 0030, 0035 and 0044. Authority adoption and fencing remain defined by ADR 0022. Other product decisions keep their own status.

## Creation and recovery

| User action | Observable result |
|---|---|
| New Chat from a Project or outside Projects | Allocate or resume one browser draft for that group. Use the current Agent Selector, retain the draft ID and its input. Opening a saved Chat instead restores its saved Agent. |
| Type, navigate away, reload, stage an attachment or choose an initial execution Device | Keep a lazy Chat. The draft ID and group are browser-local. The existing tab-session cache holds text and restorable attachment references per Chat. Staging bytes creates neither a history row nor an Authority Epoch. |
| First input accepted on its chosen Device | Publish one coherent Chat under the draft ID with its membership, selected Agent, configuration, execution directory, placement, media references and accepted input. Both memberships use the same commit and recovery semantics. Project-specific preparation supplies validated context. |
| Submission rejected or its receipt lost | A definitive rejection leaves editable input. For an uncertain delivery, reconcile the same submission with the original target before retrying or changing target. Reopening must converge on one accepted input and one Chat. |

Navigation away and back must restore the previously viewed draft and its
cached input. Repeated New Chat actions in the same group reuse that draft until
the first submission is accepted; acceptance retains its Chat ID and releases
the group's draft slot, so a later New Chat allocates another ID. Local model
selection or a display-only empty history is not evidence of materialization and
must not consume that slot or clear the input. Recovery may recognize an already
materialized Chat from authoritative server state. A missing saved Chat does not
by itself authorize inventing a replacement draft.

A Project execution default seeds the draft. Outside a Project, the initial default is the Device serving the connected Rua instance. Selecting a Device on a draft edits initial placement. After acceptance the same chip operates on committed authority.

## Changing execution Device

Selecting a Device in the chip picker immediately selects it for a draft. For a
materialized Chat it requests target-owned Authority adoption under ADR 0022.
The chip uses the stable Rua-managed directory for this Chat on the selected
Device (ADR 0059 D38); returning to that Device reuses the directory. Directory
editing remains a separate action. The picker adds no intermediate directory
selection or confirmation step on desktop or mobile.

The chip and picker retain the green, yellow and red connectivity colors and
visible Device names. Connectivity has an accessible name without a visible
status word. An offline current Authority does not disable Device selection.
A candidate's color does not prevent an explicit connection attempt; actual
admission and failure behavior follow ADR 0022.

A reachable Authority's confirmed non-steady Turn rejects ordinary switching
immediately and shows the reason, without automatic Stop, queue clearing,
deferred switching or retry. Explicit offline adoption follows ADR-0022's
exception: preserve usable synchronized content and interrupt unrecoverable old
execution without replay, rather than permanently blocking on stale running
state. Display a changed Authority only after the selected target confirms
adoption; connectivity color is not confirmation.

If the adoption receipt is unknown, show that state and pause this page's
submission and setting changes while checking the selected target. If it is
unreachable, keep explicit selection of another reachable target available.
Do not automatically resend the old adoption request. Display confirmed
placement by Authority Epoch rather than assuming a timeout cancelled it.

Offline adoption uses the newest obtainable complete Chat state, with no
promise to recover unsynchronized old-Device changes. Missing historical media
does not block the switch; dependent reads/execution fetch and verify it on use
and report failure without silently discarding content (ADR-0030).

After adoption the same Chat URL retains its history, Agent, membership and
attachment references. Controls follow the confirmed Authority through ADR
0022's common router. Existing Tasks keep their execution Devices, and switching
does not initiate ordinary file copying. Collaboration executor identity and
explicit ACP-exit requirements remain independent of Authority ownership.

## Resource availability

Each Project directory has an owning Device and real path. Keep its association when the Device disconnects. A directory operation reports which location could not be observed. A multi-directory result identifies its actual coverage. A comparison-dependent edit waits for the missing inputs. Other directories and eligible Turns remain usable. A reconnect permits a fresh observation or explicit retry. An uncertain prior mutation requires reconciliation before another attempt. Resource availability is separate from Authority adoption, which follows ADR 0022.

## Conformance and cutover

Implementation conformance must be verified against the current contracts. As of the 2026-12-04 review, the direct Authority-adoption and supersession handlers reject these operations instead of applying ADR 0022; restoring that behavior is implementation work, not completed by this documentation cleanup.

Use the same placement decision in stored state, control views, admission and routing. The empty-root cutover in [ADR 0061](0061-rua-storage-layout-and-clean-start.md) replaces the conversion of historical membership-derived policy. For Chats created under the current contract, the selected target commits Authority adoption and its new epoch under ADR 0022.

Acceptance requires a saved Project member and a saved standalone Chat to switch Devices through the chip, execute their next Turn on the chosen Device, survive reload at the original URL and reject stale writes. Exercise an offline third resource Device, takeover from an offline current Authority, rejection of a reachable Authority's non-steady Turn without automatic actions, and explicit offline takeover of a stale non-terminal Turn without replay.

Draft acceptance must exercise the real route, conversation surface and composer
as a chain, including inherited or changed draft models: create, type, navigate
away, return, repeat New Chat and reload before any submission. Cover the
no-Project group and two Projects, preserving each draft ID and input without
cross-group leakage or backend Chat creation. Then verify rejection, uncertain
receipt recovery under the same submission ID, accepted materialization under
the draft ID, and allocation of a new draft only on the next New Chat action.
The 2026-12-04 review identified premature Project draft cleanup on local history
feedback; this is an implementation gap, not a change to the draft contract.

### 2026-12-05 conformance update

The 2026-12-04 statement that the direct Authority-adoption and supersession
handlers reject these operations is superseded: `feat-51` (`f558493`) restored
target-owned adoption and `feat-52` (`2b9cc13`) added offline convergence and
stale-Turn interruption. See ADR-0022's 2026-12-05 record for passing tests and
the remaining 503-versus-409 ordering question.

The draft chain is still not fully accepted: `console/e2e/agent-draft-lifecycle.spec.ts`
has four scenarios that fail from `feat-46` onward because the fixture still
expects the removed optimistic message. Draft creation/restore itself is covered
by the passing console navigation and runtime tests.
