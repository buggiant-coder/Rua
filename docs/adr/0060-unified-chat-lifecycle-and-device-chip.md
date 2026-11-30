# ADR 0060: Unified Chat lifecycle and Device chip

**Status:** Accepted on 2026-11-30. Implementation landed; live multi-instance
acceptance remains environment-gated.

## Decision and scope

Within one user identity, `chat_id` identifies one Chat. A user Chat has a selected Agent, one current Conversation Authority after materialization, and zero or one Project fixed from draft creation. Membership selects Project navigation, resource context and lifecycle checks. Both presentations use one Chat route, controller, composer, admission contract and placement policy. Project screens may compose their own header, resource browser, history drawer and archive actions around the shared conversation. The execution Device can differ from every resource Device.

This record accepts the parts of [ADR 0059](0059-unified-chat-and-device-resources.md) concerning these boundaries, particularly D1–D3, D9–D14, D18–D20, D30–D32, D35, D37–D38, D48 and the executor/placement distinction in D41/D49. It takes precedence over earlier scoped-address, first-upload and Project-pinning rules in ADRs 0018, 0019, 0022, 0030, 0035 and 0044. Other product decisions keep their own status.

## Creation and recovery

| User action | Observable result |
|---|---|
| New Chat from a Project or outside Projects | Allocate or resume one browser draft for that group. Use the current Agent Selector, retain the draft ID and its input. Opening a saved Chat instead restores its saved Agent. |
| Type, navigate away, reload, stage an attachment or choose an initial execution Device | Keep a lazy Chat. The draft ID and group are browser-local. The existing tab-session cache holds text and restorable attachment references per Chat. Staging bytes creates neither a history row nor an Authority Epoch. |
| First input accepted on its chosen Device | Publish one coherent Chat under the draft ID with its membership, selected Agent, configuration, execution directory, placement, media references and accepted input. Both memberships use the same commit and recovery semantics. Project-specific preparation supplies validated context. |
| Submission rejected or its receipt lost | A definitive rejection leaves editable input. For an uncertain delivery, reconcile the same submission with the original target before retrying or changing target. Reopening must converge on one accepted input and one Chat. |

A Project execution default seeds the draft. Outside a Project, the initial default is the Device serving the connected Rua instance. Selecting a Device on a draft edits initial placement. After acceptance the same chip operates on committed authority.

## Changing execution Device

Selecting a Device in the chip picker immediately selects it for a draft or requests cooperative handoff for a materialized Chat. The chip uses the stable Rua-managed directory for this Chat on the selected Device (ADR 0059 D38). Returning to that Device reuses that directory. Directory editing is available as a separate action. The picker has no intermediate directory selection or confirmation step. Both Chat presentations follow this interaction on desktop and mobile.

The chip and picker use the existing green, yellow and red connectivity colors for connected, connecting and disconnected Devices. Device names remain visible. Connectivity has an accessible name for screen readers and no visible status word. The current Device's connectivity color never disables the picker. When a viewer on A sees its Chat on a disconnected B, opening the red B chip offers Device selection and permits a connection attempt. Selecting A requests cooperative release from B even when the last connectivity observation was red. If the connection fails before release, show the error and keep B as the current Authority. A candidate's color also permits selection. From a connected A, selecting a red C immediately attempts a connection to C. If C is ready, continue the same cooperative handoff. A definite connection failure before release leaves A authoritative and reports the error. Reconnection does not replay a failed selection. Advance the displayed confirmed Device only on a confirmed handoff. Loss of the final receipt follows the recovery rule below.

The current Authority serializes handoff against input, queue, approvals, archive and ACP transitions. An active foreground Turn, queued input, an unresolved approval, archive, or an active ACP binding blocks the change. A background Task alone does not. Changed conditions must be checked again at commit. The target must be ready for this Chat and its required state before the old Authority releases it. A confirmed transfer advances the Authority Epoch and fences old writers. A pending request or a lost reply is displayed as pending/unknown until reconciled. A disconnected current Authority cannot be replaced by unilateral takeover.

After handoff the same Chat URL opens the same history, Agent, membership and attachments. New Turns and controls follow the confirmed authority. A stale viewer may follow the existing single verified higher-epoch redirect. File operations retain their Device and path, existing Tasks retain their execution placement, and handoff itself initiates no file copy. Collaboration fixes executor/driver identity independently of placement. Its existing origin, security and ACP rules continue to apply.

## Resource availability

Each Project directory has an owning Device and real path. Keep its association when the Device disconnects. A directory operation reports which location could not be observed. A multi-directory result identifies its actual coverage. A comparison-dependent edit waits for the missing inputs. Other directories and eligible Turns remain usable. A reconnect permits a fresh observation or explicit retry. An uncertain prior mutation requires reconciliation before another attempt. If the disconnected Device is also the current Authority, the execution constraint above applies separately.

## Conformance and cutover

As of 2026-11-30 independent addressing, shared conversation rendering, grouped drafts, staging, location-aware browsing and the cooperative handoff already exist. The route still mounts two controllers. First submissions take separate preparation/commit paths. Project membership still supplies a fixed-placement default, a stored policy can reproduce that default, and the redirect paths can reject a Project member. Current tests even require the Project placement menu to be absent.

Use the same policy decision in stored state, control views, admission and routing. Upgrade existing membership-derived fixed values and rebuild their derived projections. Preserve the authoritative Device and epoch during upgrade. Only a successful user-requested handoff changes either placement or its epoch. Scope any conversion to the retired rule, retaining independent lifecycle, origin and authorization restrictions.

Acceptance requires a saved Project member and a saved standalone Chat to switch Devices through the chip, execute their next Turn on the chosen Device, survive reload at the original URL and reject stale writes. Exercise an offline third resource Device and, separately, an offline current Authority.
