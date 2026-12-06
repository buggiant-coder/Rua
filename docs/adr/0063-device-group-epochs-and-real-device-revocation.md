# ADR-0063: Device group credentials, network epochs, and real Device revocation

> **Status:** Proposed
> **Date:** 2026-12-06
> **Supersedes:** ADR-0036 D1 and D6 once accepted

## Context

`NetworkSecret` is today a single 32-byte secret that simultaneously names and
authorizes the iroh-docs namespace, seeds `SyncKey` through HKDF, and is handed
to every paired Device. Membership is therefore indistinguishable from
possession of the payload key, and the key cannot be rotated.

Three consequences follow, and all three are implemented today:

- **Removal is routing only.** `remove_device` edits the Device List, closes the
  shared Device Session, and drops presence eligibility. The removed Device
  keeps the namespace write capability and the envelope key, so it can keep
  reading and writing the replica. It can also reach the remaining Devices
  because n0 DNS publishes their addresses.
- **The data protocols have no admission control.** The endpoint router accepts
  `iroh-docs`, `iroh-blobs`, and `iroh-gossip` connections from any iroh peer.
  Membership is checked only inside the custom Device Session protocol, so the
  ADR-0037 invariant ("Device Session peers must prove identity and Bound Device
  Network membership") is bypassed by all three data protocols.
- **The migration path is unauthenticated.** The `network_migration` inbound
  adapter applies any received change without checking its author, writes a
  pending record, and the server then adopts the supplied namespace secret
  unconditionally. The marker written into the old namespace carries the new
  namespace secret in a form the old secret can decrypt, so it hands the new key
  to precisely the Devices it was meant to exclude.

ADR-0036 D6 recorded the limitation and named "move remaining Devices to a new
NetworkSecret and republish" as the remedy, but no mechanism implemented it.

## Decision

Replace the single root capability with three separately owned mechanisms.

### 1. Content Key epochs

`SyncKey = HKDF-SHA256(ContentKey(epoch), "rua-sync-v1")`. `NetworkSecret` keeps
only its original job: it names the namespace and authorizes writing to it.

Every membership change — add, remove, merge, reset — advances the epoch and
mints a new Content Key. One uniform rule, so there is no separate "add" and
"remove" key path. Retired epoch keys stay locally readable so history keeps
working, and they are never distributed to a Device that joins later.

Because a replica key is `HMAC(SyncKey(epoch), domain || NUL || record_id)`,
changing the epoch changes the entire key space: a removed Device cannot decrypt
new values and cannot even infer which records exist.

### 2. Signed Network Epoch Manifest chain

A manifest names the epoch, its parent hash, the current members (device id,
Ed25519 and X25519 public keys), one sealed grant per member, the Recovery public
key, and the KDF salt and parameters. It requires **two signatures**: one from a
Device that is a member at the previous epoch, and one from the Recovery key.
The Device being removed can never be a signer.

Manifests are stored under a namespace-id-derived key
(`HMAC(namespace_id, "epoch-manifest" || epoch)`), plaintext and signed, so a
Device still on an older epoch can enumerate and verify later manifests. Encrypting
or naming them with the new epoch key would deadlock every Device that has not
rotated yet. Devices verify the chain from its root and adopt only a strictly
greater epoch; concurrent manifests at the same epoch resolve deterministically by
manifest hash.

### 3. Device group credential

The user-facing credential is a **device group name** plus a **device group
password**. The name is a label only and is never KDF input, so renaming cannot
invalidate the credential; a short network id disambiguates duplicate names. The
password is never written to any Device. It is stretched with Argon2id
(m=256 MiB, t=3, p=1) over a per-network salt to produce the Recovery signing key
on demand, used for one signature and then discarded. Creation requires the
password twice and rejects entropy below roughly 50 bits.

### 4. Sealed grants

Each member's copy of the new Content Key is sealed to that Device's X25519
public key and carried inside the manifest. This replaces re-pairing as the
distribution mechanism: remaining Devices adopt a rotation without any user
action and without being online when it happens.

### 5. Membership is evaluated at apply time

An incoming entry is accepted or dropped according to **the membership table
held by the receiver**, not the epoch it was published under. A legitimate
member that is merely behind can still commit; a removed Device has everything
it publishes dropped. There is no timestamp-based grace window, because the
removed Device is a potential adversary and HLC values are not trusted.

### 6. Three-layer admission

Connection layer rejects `iroh-docs` and `iroh-blobs` connections whose node id
is not a current member. The swarm layer derives the gossip topic from the epoch
Content Key instead of publishing the namespace id. The application layer drops
entries whose Author is not a current member. All three use the same membership
source, because node id, device id, and iroh-docs Author id are already the same
Ed25519 key.

### 7. Removal rotates keys, not namespaces

Routine removal advances the epoch and keeps the namespace. Reading is closed by
the Content Key and writing by membership, so a full re-export is unnecessary.
Replacing the namespace is reserved for `Network Reset`.

### 8. Merge is direction-scoped, reset is the only escape

When two Devices that already belong to different groups pair, the user chooses
the direction. The target group's namespace, chain, and credential survive; the
absorbed Devices verify the target chain from its root, export their local state
into it, and abandon their own namespace. The absorbed group's password stops
being referenced by any code path, which is what makes it inert — no revocation
record is needed.

`Network Reset` rebuilds the network in place: new namespace, new chain, new
credential, fresh Full Export, local domain data preserved. It is the single exit
for a forgotten password and for a suspected compromised Device.

### 9. Removed subsystems

`network_migration_adapter`, `sync_migration`, `write_migration_marker`,
`PairingAction::MergeNeeded`, `run_network_merge`, the `network_created_at`
arbitration, `pending_migration.json`, `revocation.rs`, and
`revocation_state.json` are deleted rather than repaired. The
`RevocationState` machine never had a production writer, and it is a single
global value rather than per-Device state.

## Considered options

**A single authoritative "admin Device".** Rejected: it reintroduces a
designated machine the user must return to, and it makes that machine the whole
security boundary. The credential-based rule keeps every member Device equal.

**k-of-n signatures among member Devices.** Rejected: it deadlocks in the case
it exists for. With two Devices and one to remove, the required second signature
is the Device being removed. The second factor must be able to come from
something that is not a member Device.

**A 24-word recovery code.** Rejected in favour of the group name plus password:
password managers model a username/password pair natively, the group name
doubles as the mnemonic when two groups meet, and the name also answers "which
group am I in" in the device list.

**Rotate the namespace on every removal.** Rejected: it forces a full re-export
per removal for no gain over epoch rotation, which already closes both read and
write.

**Keep `NetworkSecret` as the payload key and rely on a transport blocklist.**
Rejected: a blocklist is best-effort per peer, has no epoch, and gives no
cryptographic boundary if any single peer lags.

**Repair `network_migration` with signature checks.** Rejected: once merge is
direction-scoped, nothing needs remote namespace migration. Keeping a signed
remote migration channel would preserve a takeover primitive to serve a feature
that should not exist.

## Consequences

- A removed Device cannot read future content or get its writes accepted. It
  keeps everything it already replicated; that is inherent to sharing a
  replicated log and is not treated as a defect or explained in product copy.
- Credential strength now bounds network integrity. This is why Argon2id
  parameters are aggressive, why creation double-checks the password, and why a
  weak password is refused.
- Forgetting the password blocks membership changes but never data access. The
  only exit is `Network Reset`, which preserves local domain data.
- Adding a Device now requires the password on an existing member Device. Without
  it, a compromised member could quietly add a permanent backdoor Device and
  defeat removal entirely.
- New Devices receive the current epoch plus a state snapshot, not historical
  epoch keys, so they cannot decrypt rotated-out history.
- Automatic merging of two pre-existing networks disappears. Pairing in that
  situation must ask for a direction.
- The epoch chain grows without pruning; manifests are small enough that this is
  not expected to matter.
