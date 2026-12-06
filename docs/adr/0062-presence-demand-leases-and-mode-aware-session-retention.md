# ADR-0062: Presence Demand Leases and mode-aware Device Session retention

> **Status:** Accepted
> **Date:** 2026-12-06

## Context

Users experience paired Devices as “not connected” after opening Rua. The
Device chip can be red immediately after switching a Chat's execution Device,
then connect only when the first input is submitted. This contradicts the
expectation that opening the app, opening Device Sync, clicking the Device chip,
or choosing a remote execution Device already expresses demand for that Device
to be reachable.

The current implementation has two separate problems:

- Device Sessions are lazily established and close after a fixed 60-second idle
  period independent of power mode.
- The Device chip renders `not_connected` as red even when no connection attempt
  has happened, so “no active session” is presented as “Device unavailable”.

ADR-0037 correctly rejects eager full-mesh sessions at pairing time. ADR-0043
correctly separates Device Network Runtime residency from Sync scheduling and
mobile power policy. Neither decision defines host-active or explicit UI
presence demand, nor mode-aware retention after a session is established.

## Decision

### D1 — Presence Demand is explicit and host-scoped

Device Sessions are established for an eligible paired Device when at least one
Presence Demand exists. Presence Demand has two sources:

- **Global Presence**: the resident Device Network Runtime retains sessions for
  eligible paired Devices while the host profile permits presence.
- **UI Demand Lease**: an explicit, bounded lease issued by an interactive
  surface such as the Device picker, Device Sync page, or a Chat whose execution
  Device is remote.

Pairing alone still does not create an eager full mesh. Pairing establishes
trust; Presence Demand establishes reachability.

### D2 — Host profile determines Global Presence

- `desktop` and `headless`: Global Presence is active for the lifetime of the
  resident process.
- `mobile-apk`: Global Presence is active while the Android shell reports
  foreground; it continues in background only when the effective Power Policy
  allows background runtime.
- `test`: Global Presence is disabled unless a test explicitly enables it.

WebUI document visibility is not the authority for Global Presence. It is used
only to acquire and release UI Demand Leases.

### D3 — Device Session retention is mode-aware

The Device Session idle-retention policy is derived from the effective Sync
Power Policy:

- **Power Saver**: `ReclaimAfter(60s)` by default.
- **Balanced**: `KeepAlive` while the runtime is resident; background follows
  the existing grace and suspension policy.
- **Realtime**: `KeepAlive` for the lifetime of the resident runtime, including
  mobile background.
- **Custom**: `KeepAlive` by default; an explicit positive
  `device_session_idle_retention_secs` enables reclaim after that interval.

Idle reclaim applies only when no Presence Demand remains. A UI Demand Lease
therefore prevents idle reclaim while the user is actively inspecting or
targeting a Device.

### D4 — UI Demand Leases are bounded and revocable

A UI Demand Lease has an opaque client-generated identity, a reason, a bounded
set of paired Device IDs, and a TTL. It is idempotently created or renewed and
explicitly released. Expiry provides crash safety.

The recognized reasons are:

- `device_picker`
- `sync_page`
- `execution_target`

Lease TTL defaults to 120 seconds and is renewed every 30 seconds while the
surface is visible. The server clamps TTL to a bounded range and rejects or
filters Devices that are not paired, local, or eligible.

Multiple leases are combined by set union. Releasing one lease does not remove
demand still held by another lease or by Global Presence.

### D5 — Connection retry is bounded and role-aware

The Device Session Manager owns establishment, retry, backoff, cancellation,
and reconnect for Presence Demand. Presence retry uses capped exponential
backoff with jitter. Non-retryable trust or version failures stop retrying until
the relevant state changes.

Inside the UI:

- a first connection attempt or a user-initiated retry presents `connecting`;
- a failed attempt presents `not_connected`;
- background retries do not flip the chip back to `connecting`;
- successful reconnection presents `connected`.

Power Saver with only Global Presence stops automatic retry after the first
failed attempt. A later UI Demand Lease, network change, or foreground resume
restarts attempts.

### D6 — Connectivity projection has exactly three states

The user-visible Device connectivity state is exactly:

- `connected`
- `connecting`
- `not_connected`

The Device chip uses only three colors and displays only the Device name:

- green: `connected`, including the local Device;
- yellow: `connecting`;
- red: `not_connected`.

There is no gray chip state. A remote execution target always has a current
Device, so a “no execution Device” chip state is not a product state.

Optional diagnostic fields such as `last_error` and `next_retry_ms` do not add
user-visible states.

### D7 — Presence demand is bounded

Global Presence and UI leases cover at most 32 Devices by default. Initial
background connection attempts are limited to four concurrent dials and are
staggered with jitter. An explicit `execution_target` is always prioritized and
is not excluded by the 32-Device cap.

When more than 32 Devices are eligible, priority is:

1. `execution_target`
2. most recent successful sync
3. most recently added
4. stable Device ID order

### D8 — Presence does not change Sync or command semantics

Presence Demand retains Device Sessions. Sync remains on its own Docs/Blobs
protocols and is not carried as a Device Session stream. Presence Demand does
not create a durable command queue, does not replay abandoned input, and does
not bypass Device Session authentication, membership, or feature authorization.

## Hard invariants

- Pairing alone never establishes a session.
- Presence Demand is runtime-only and does not survive process restart.
- Power Saver reclaims only demand-free idle sessions.
- Balanced and Realtime do not reclaim sessions solely because 60 seconds have
  elapsed.
- A selected remote execution Device keeps a Demand Lease while its Chat surface
  is visible.
- Unpairing or revocation cancels demand and retry immediately.
- The Device chip has exactly three colors and no gray state.
- Sync protocol ownership and Device Command authority are unchanged.

## Consequences

- Opening Rua or explicitly opening a Device surface makes paired Devices
  reachable without waiting for the first command.
- The Device chip no longer equates “no live session” with “unavailable”.
- Power Saver retains a bounded battery cost; Realtime deliberately pays for
  continuous reachability.
- Presence introduces lease lifecycle, retry, cap, and reconciliation logic that
  must be observable and testable.
- The accepted ADR-0037 and ADR-0043 boundaries are amended rather than
  discarded: pairing still does not connect, and Sync still does not own
  presence.

## Rejected alternatives

- Removing the 60-second idle close globally: breaks Power Saver and battery
  expectations.
- Keeping Pairing as the trigger for eager sessions: conflicts with ADR-0037 and
  creates an unbounded full mesh.
- Treating `not_connected` as red without any demand: produces the current false
  “Device unavailable” signal.
- Adding gray or additional chip states: rejected by the product decision that
  the chip has exactly three colors.
- Making Sync carry Presence: violates ADR-0037 D2.
- Persisting sessions across process restart: sessions remain runtime-only.

## Related decisions

- ADR-0037: Device Network Runtime and shared Device Sessions.
- ADR-0043: Sync presence, mobile power, and background scheduling.
- ADR-0036: Master identity, Device List, and pairing trust.
