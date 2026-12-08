//! Pairing orchestration.
//!
//! Pairing keeps the short PIN, five-minute expiry, encrypted channel, Device
//! entry exchange and `PairingTransaction` commit. Joining an existing network
//! is a membership change: an existing member must enter the device group
//! password, signs the next epoch, and delivers a sealed Content Key grant to
//! the new Device. No historical epoch key ever crosses the wire.

use std::collections::BTreeMap;
use std::path::Path;

use iroh::Endpoint;
use serde::{Deserialize, Serialize};

use crate::control_store::SyncControlStore;
use crate::crypto::ContentKey;
use crate::device_group_credential::{
    derive_recovery_signing_key, short_network_id, DeviceGroupMetadata,
};
use crate::device_list::{DeviceEntry, DeviceList};
use crate::identity::{DeviceIdentity, NetworkSecret};
use crate::network_epoch::{
    seal_content_key_for_member, ContentKeyRing, EpochChain, EpochMember, EpochSigner,
    NetworkEpochManifest,
};
use crate::network_merge::{
    adopt_target_network, members_excluding, network_display, rotate_target_epoch_with_members,
    AdoptedNetwork, MergeDirection, NetworkDisplay,
};
use crate::pairing::NetworkState;
use crate::wormhole::WormholeChannel;
use crate::SyncError;

#[derive(Debug, Serialize, Deserialize)]
struct PairingPayload {
    network_state: NetworkState,
    device_entry: DeviceEntry,
    #[serde(default)]
    x25519_public_key: [u8; 32],
    /// Non-secret group display identity plus KDF/recovery inputs. Present when
    /// the Device already belongs to a network.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device_group: Option<DeviceGroupMetadata>,
}

#[derive(Debug, Serialize, Deserialize)]
struct DocTicketMsg {
    namespace_secret_bytes: [u8; 32],
}

#[derive(Debug, Serialize, Deserialize)]
struct EpochTicketMsg {
    namespace_secret_bytes: [u8; 32],
    /// Full chain from epoch 1 through the epoch being offered.
    epoch_chain: Vec<NetworkEpochManifest>,
}

#[derive(Debug, Serialize, Deserialize)]
enum JoinWireMsg {
    Namespace(DocTicketMsg),
    EpochTicket(EpochTicketMsg),
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingAction {
    /// Pairing no longer creates a password-less network. Network creation goes
    /// through the credential-bearing enable-sync path.
    CreateUnsupported,
    /// Listener already has a network and the peer has none.
    AuthorizeJoin,
    /// Connector has no network and the peer has one.
    AdoptJoin,
    /// Both sides already use the same namespace.
    AddPeers,
    /// Both sides have different networks; choosing a direction is feat 05.
    NeedsDirection,
}

pub enum PairingOutcome {
    Joined {
        network_secret: Box<NetworkSecret>,
        device_list: DeviceList,
        /// Device Group metadata adopted from the peer that owns the network.
        device_group: Option<DeviceGroupMetadata>,
    },

    Shared {
        device_list: DeviceList,
        epoch_rotated: bool,
    },

    PeerAdded {
        device_list: DeviceList,
        /// Device Group metadata this Device must hold after pairing. `None`
        /// when the peer advertised none and nothing has to be adopted.
        device_group: Option<DeviceGroupMetadata>,
    },

    /// Two existing networks met. Nothing has been written; the caller must
    /// report that the user has to choose which network to keep.
    NeedsDirection {
        device_list: DeviceList,
        local_display: Option<NetworkDisplay>,
        peer_display: Option<NetworkDisplay>,
        peer_device_entry: Box<DeviceEntry>,
        peer_x25519_public_key: [u8; 32],
    },
}

/// Epoch state produced by a membership change or adoption.
#[derive(Debug)]
pub struct PairingEpochState {
    pub chain: EpochChain,
    pub ring: ContentKeyRing,
    /// False when the peer was already a member of the active epoch.
    pub rotated: bool,
}

pub fn determine_action(
    my_state: &NetworkState,
    peer_state: &NetworkState,
    _is_listener: bool,
) -> PairingAction {
    match (my_state.has_network, peer_state.has_network) {
        (false, false) => PairingAction::CreateUnsupported,
        (true, false) => PairingAction::AuthorizeJoin,
        (false, true) => PairingAction::AdoptJoin,
        (true, true) => {
            if my_state.namespace_id == peer_state.namespace_id {
                PairingAction::AddPeers
            } else {
                PairingAction::NeedsDirection
            }
        }
    }
}

/// Build the wire-visible network state for a local secret.
pub fn network_state_for(network_secret: Option<&NetworkSecret>) -> NetworkState {
    build_network_state(network_secret, None)
}

/// The local Device's entry, falling back to a synthesized one when the Device
/// List has never been written.
pub fn current_device_entry(
    current_device_list: &DeviceList,
    current_device: &DeviceIdentity,
) -> DeviceEntry {
    current_device_list
        .devices
        .iter()
        .find(|entry| entry.device_id == current_device.device_id_short())
        .cloned()
        .unwrap_or_else(|| build_device_entry(current_device))
}

fn build_device_entry(device: &DeviceIdentity) -> DeviceEntry {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;

    DeviceEntry {
        device_id: device.device_id_short(),
        public_key: device.public_key().to_bytes(),
        label: String::new(),
        friendly_name: crate::device_list::default_friendly_name(
            std::env::consts::OS,
            &device.public_key().to_bytes(),
        ),
        added_at_ms: now_ms,
        last_seen_ms: now_ms,
        direct_addrs: Vec::new(),
    }
}

fn build_device_list(
    current_list: &DeviceList,
    my_entry: &DeviceEntry,
    peer_entry: &DeviceEntry,
) -> DeviceList {
    let mut list = current_list.clone();
    if !list.contains_device(&my_entry.device_id) {
        list.add_device(my_entry.clone());
    }
    list.add_device(peer_entry.clone());
    list
}

pub async fn run_pairing_listener(
    pin_code: &str,
    network_secret: Option<&NetworkSecret>,
    current_device: &DeviceIdentity,
    current_device_list: &DeviceList,
    sync_dir: &Path,
    created_at_ms: Option<u64>,
    password: Option<&str>,
) -> Result<PairingOutcome, SyncError> {
    const MAX_ATTEMPTS: u32 = 3;

    let endpoint = WormholeChannel::create_initiator_endpoint(pin_code).await?;

    tracing::debug!(
        node_id = %endpoint.id().fmt_short(),
        "pairing listener endpoint created, waiting for connector"
    );

    let my_entry = current_device_list
        .devices
        .iter()
        .find(|entry| entry.device_id == current_device.device_id_short())
        .cloned()
        .unwrap_or_else(|| build_device_entry(current_device));
    let my_state = build_network_state(network_secret, created_at_ms);

    let mut last_err = None;
    for attempt in 1..=MAX_ATTEMPTS {
        match try_pairing_listener_exchange(
            &endpoint,
            pin_code,
            &my_state,
            &my_entry,
            current_device,
            network_secret,
            current_device_list,
            sync_dir,
            password,
        )
        .await
        {
            Ok(outcome) => {
                endpoint.close().await;
                return Ok(outcome);
            }
            Err(e) => {
                if is_permanent_pairing_error(&e) {
                    tracing::warn!("[pairing] listener failed with a permanent error: {e}");
                    endpoint.close().await;
                    return Err(e);
                }
                if attempt < MAX_ATTEMPTS {
                    tracing::warn!(
                        attempt,
                        max = MAX_ATTEMPTS,
                        "[pairing] listener attempt {attempt}/{MAX_ATTEMPTS} failed: {e}, retrying"
                    );
                } else {
                    tracing::error!(
                        "[pairing] listener attempt {attempt}/{MAX_ATTEMPTS} failed: {e}, giving up"
                    );
                }
                last_err = Some(e);
            }
        }
    }

    endpoint.close().await;
    Err(last_err.unwrap())
}

#[allow(clippy::too_many_arguments)]
async fn try_pairing_listener_exchange(
    endpoint: &Endpoint,
    pin_code: &str,
    my_state: &NetworkState,
    my_entry: &DeviceEntry,
    current_device: &DeviceIdentity,
    network_secret: Option<&NetworkSecret>,
    current_device_list: &DeviceList,
    sync_dir: &Path,
    password: Option<&str>,
) -> Result<PairingOutcome, SyncError> {
    let mut channel = WormholeChannel::accept_and_handshake(endpoint, pin_code).await?;

    let outcome = symmetric_exchange(
        &mut channel,
        true,
        my_state,
        my_entry,
        current_device,
        network_secret,
        current_device_list,
        sync_dir,
        password,
    )
    .await;

    let _ = channel.close().await;
    outcome
}

pub async fn run_pairing_connector(
    pin_code: &str,
    network_secret: Option<&NetworkSecret>,
    current_device: &DeviceIdentity,
    current_device_list: &DeviceList,
    sync_dir: &Path,
    created_at_ms: Option<u64>,
) -> Result<PairingOutcome, SyncError> {
    const MAX_ATTEMPTS: u32 = 3;

    let my_entry = current_device_list
        .devices
        .iter()
        .find(|entry| entry.device_id == current_device.device_id_short())
        .cloned()
        .unwrap_or_else(|| build_device_entry(current_device));
    let my_state = build_network_state(network_secret, created_at_ms);

    let mut last_err = None;
    for attempt in 1..=MAX_ATTEMPTS {
        match try_pairing_connector_exchange(
            pin_code,
            &my_state,
            &my_entry,
            current_device,
            network_secret,
            current_device_list,
            sync_dir,
        )
        .await
        {
            Ok(outcome) => return Ok(outcome),
            Err(e) => {
                if is_permanent_pairing_error(&e) {
                    tracing::warn!("[pairing] connector failed with a permanent error: {e}");
                    return Err(e);
                }
                if attempt < MAX_ATTEMPTS {
                    tracing::warn!(
                        attempt,
                        max = MAX_ATTEMPTS,
                        "[pairing] connector attempt {attempt}/{MAX_ATTEMPTS} failed: {e}, retrying in 2s"
                    );
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                } else {
                    tracing::error!(
                        "[pairing] connector attempt {attempt}/{MAX_ATTEMPTS} failed: {e}, giving up"
                    );
                }
                last_err = Some(e);
            }
        }
    }

    Err(last_err.unwrap())
}

async fn try_pairing_connector_exchange(
    pin_code: &str,
    my_state: &NetworkState,
    my_entry: &DeviceEntry,
    current_device: &DeviceIdentity,
    network_secret: Option<&NetworkSecret>,
    current_device_list: &DeviceList,
    sync_dir: &Path,
) -> Result<PairingOutcome, SyncError> {
    let mut channel = WormholeChannel::connect_to_listener(pin_code).await?;

    let outcome = symmetric_exchange(
        &mut channel,
        false,
        my_state,
        my_entry,
        current_device,
        network_secret,
        current_device_list,
        sync_dir,
        None,
    )
    .await;

    let _ = channel.close().await;
    outcome
}

fn build_network_state(
    network_secret: Option<&NetworkSecret>,
    created_at_ms: Option<u64>,
) -> NetworkState {
    match network_secret {
        Some(ns) => NetworkState {
            has_network: true,
            namespace_id: Some(*ns.namespace_id().as_bytes()),
            created_at_ms,
        },
        None => NetworkState {
            has_network: false,
            namespace_id: None,
            created_at_ms: None,
        },
    }
}

#[allow(clippy::too_many_arguments)]
async fn symmetric_exchange(
    channel: &mut WormholeChannel,
    is_listener: bool,
    my_state: &NetworkState,
    my_entry: &DeviceEntry,
    current_device: &DeviceIdentity,
    network_secret: Option<&NetworkSecret>,
    current_device_list: &DeviceList,
    sync_dir: &Path,
    password: Option<&str>,
) -> Result<PairingOutcome, SyncError> {
    let my_device_group = SyncControlStore::from_sync_dir(sync_dir)
        .read_device_group()
        .ok()
        .flatten();
    let my_payload = PairingPayload {
        network_state: my_state.clone(),
        device_entry: my_entry.clone(),
        x25519_public_key: *current_device.x25519_public_key().as_bytes(),
        device_group: my_device_group.clone(),
    };
    let my_bytes = serde_json::to_vec(&my_payload)
        .map_err(|e| SyncError::Pairing(format!("serialize payload: {e}")))?;

    let peer_payload: PairingPayload = if is_listener {
        channel.send_encrypted(&my_bytes).await?;
        let peer_bytes = channel.recv_encrypted().await?;
        serde_json::from_slice(&peer_bytes)
            .map_err(|e| SyncError::Pairing(format!("deserialize peer payload: {e}")))?
    } else {
        let peer_bytes = channel.recv_encrypted().await?;
        channel.send_encrypted(&my_bytes).await?;
        serde_json::from_slice(&peer_bytes)
            .map_err(|e| SyncError::Pairing(format!("deserialize peer payload: {e}")))?
    };

    let action = determine_action(my_state, &peer_payload.network_state, is_listener);
    tracing::info!("[pairing] determined action: {action:?}");

    let device_list = build_device_list(current_device_list, my_entry, &peer_payload.device_entry);

    match action {
        PairingAction::CreateUnsupported => {
            let message = "this device has not created a sync network yet; \
                           enable sync with a device group password before pairing"
                .to_string();
            if is_listener {
                send_wire(channel, &JoinWireMsg::Error(message.clone())).await?;
            } else if let JoinWireMsg::Error(error) = recv_wire(channel).await? {
                return Err(SyncError::Pairing(error));
            }
            Err(SyncError::Pairing(message))
        }
        PairingAction::NeedsDirection => Ok(PairingOutcome::NeedsDirection {
            device_list,
            local_display: my_device_group.as_ref().map(network_display),
            peer_display: peer_payload.device_group.as_ref().map(network_display),
            peer_device_entry: Box::new(peer_payload.device_entry.clone()),
            peer_x25519_public_key: peer_payload.x25519_public_key,
        }),
        PairingAction::AuthorizeJoin => {
            let password = password.ok_or_else(|| {
                SyncError::Pairing("device group password is required to add a Device".into())
            })?;
            let epoch_state = authorize_member_join(
                sync_dir,
                current_device,
                password,
                &peer_payload.device_entry,
                peer_payload.x25519_public_key,
            )?;
            let ns = network_secret.expect("AuthorizeJoin requires network_secret");
            send_wire(
                channel,
                &JoinWireMsg::EpochTicket(EpochTicketMsg {
                    namespace_secret_bytes: ns.to_bytes(),
                    epoch_chain: epoch_state.chain.manifests.clone(),
                }),
            )
            .await?;
            persist_epoch_state(sync_dir, &epoch_state)?;
            Ok(PairingOutcome::Shared {
                device_list,
                epoch_rotated: epoch_state.rotated,
            })
        }
        PairingAction::AdoptJoin => {
            let wire = recv_wire(channel).await?;
            let ticket = match wire {
                JoinWireMsg::EpochTicket(ticket) => ticket,
                JoinWireMsg::Error(error) => return Err(SyncError::Pairing(error)),
                JoinWireMsg::Namespace(_) => {
                    return Err(SyncError::Pairing(
                        "peer sent a namespace without an epoch grant".into(),
                    ));
                }
            };
            let EpochTicketMsg {
                namespace_secret_bytes,
                epoch_chain,
            } = ticket;
            // A Device joining a network it does not belong to must not carry
            // any historical epoch key: adopt a single active-epoch ring.
            let device_group = adopt_offered_epoch(
                sync_dir,
                current_device,
                &namespace_secret_bytes,
                epoch_chain,
                None,
                peer_payload.device_group.as_ref(),
            )?;
            Ok(PairingOutcome::Joined {
                network_secret: Box::new(NetworkSecret::from_bytes(&namespace_secret_bytes)),
                device_list,
                device_group: Some(device_group),
            })
        }
        PairingAction::AddPeers => {
            let ns = network_secret.expect("AddPeers requires network_secret");
            if is_listener {
                let already_member = peer_is_active_member(
                    sync_dir,
                    &peer_payload.device_entry,
                    peer_payload.x25519_public_key,
                )?;
                if already_member {
                    send_wire(
                        channel,
                        &JoinWireMsg::Namespace(DocTicketMsg {
                            namespace_secret_bytes: ns.to_bytes(),
                        }),
                    )
                    .await?;
                    return Ok(PairingOutcome::PeerAdded {
                        device_list,
                        // This Device owns the authoritative group metadata.
                        device_group: my_device_group.clone(),
                    });
                }

                let password = password.ok_or_else(|| {
                    SyncError::Pairing(
                        "device group password is required to re-add a Device".into(),
                    )
                })?;
                let epoch_state = authorize_member_join(
                    sync_dir,
                    current_device,
                    password,
                    &peer_payload.device_entry,
                    peer_payload.x25519_public_key,
                )?;
                send_wire(
                    channel,
                    &JoinWireMsg::EpochTicket(EpochTicketMsg {
                        namespace_secret_bytes: ns.to_bytes(),
                        epoch_chain: epoch_state.chain.manifests.clone(),
                    }),
                )
                .await?;
                persist_epoch_state(sync_dir, &epoch_state)?;
                Ok(PairingOutcome::Shared {
                    device_list,
                    epoch_rotated: epoch_state.rotated,
                })
            } else {
                match recv_wire(channel).await? {
                    JoinWireMsg::Namespace(ticket) => {
                        let device_group = validate_device_group_against_local_chain(
                            sync_dir,
                            peer_payload.device_group.as_ref(),
                        )?;
                        let received = NetworkSecret::from_bytes(&ticket.namespace_secret_bytes);
                        received.save(sync_dir)?;
                        Ok(PairingOutcome::PeerAdded {
                            device_list,
                            device_group: Some(device_group),
                        })
                    }
                    JoinWireMsg::EpochTicket(ticket) => {
                        let EpochTicketMsg {
                            namespace_secret_bytes,
                            epoch_chain,
                        } = ticket;
                        let device_group = adopt_offered_epoch(
                            sync_dir,
                            current_device,
                            &namespace_secret_bytes,
                            epoch_chain,
                            read_existing_ring(sync_dir).ok().flatten(),
                            peer_payload.device_group.as_ref(),
                        )?;
                        Ok(PairingOutcome::PeerAdded {
                            device_list,
                            device_group: Some(device_group),
                        })
                    }
                    JoinWireMsg::Error(error) => Err(SyncError::Pairing(error)),
                }
            }
        }
    }
}

fn is_permanent_pairing_error(error: &SyncError) -> bool {
    matches!(
        error,
        SyncError::Pairing(message)
            if message.contains("password")
                || message.contains("credential")
                || message.contains("offered epoch")
                || message.contains("not a member")
                || message.contains("inconsistent")
                || message.contains("did not provide")
    )
}

fn read_existing_ring(sync_dir: &Path) -> Result<Option<ContentKeyRing>, SyncError> {
    SyncControlStore::from_sync_dir(sync_dir).read_content_key_ring()
}

fn peer_is_active_member(
    sync_dir: &Path,
    peer_entry: &DeviceEntry,
    peer_x25519_public_key: [u8; 32],
) -> Result<bool, SyncError> {
    let store = SyncControlStore::from_sync_dir(sync_dir);
    let Some(chain) = store.read_epoch_chain()? else {
        return Ok(false);
    };
    chain
        .verify()
        .map_err(|error| SyncError::Pairing(format!("local epoch chain is invalid: {error}")))?;
    let active = chain
        .active()
        .map_err(|error| SyncError::Pairing(format!("local epoch chain is empty: {error}")))?;
    Ok(active.members.iter().any(|member| {
        member.device_id == peer_entry.device_id
            && member.ed25519_public_key == peer_entry.public_key
            && member.x25519_public_key == peer_x25519_public_key
    }))
}

/// Verify the device group password, append a new epoch containing `peer`, and
/// return the resulting chain and key ring.
///
/// Nothing is written when the password is wrong or the local credential is
/// missing. If the peer is already a member with the same keys the active epoch
/// is returned unchanged.
pub fn authorize_member_join(
    sync_dir: &Path,
    local_device: &DeviceIdentity,
    password: &str,
    peer_entry: &DeviceEntry,
    peer_x25519_public_key: [u8; 32],
) -> Result<PairingEpochState, SyncError> {
    if peer_entry.device_id != peer_entry.public_key[..8] {
        return Err(SyncError::Pairing(
            "peer Device identity is internally inconsistent".into(),
        ));
    }
    if peer_x25519_public_key == [0u8; 32] {
        return Err(SyncError::Pairing(
            "peer did not provide an X25519 public key".into(),
        ));
    }

    let store = SyncControlStore::from_sync_dir(sync_dir);
    let metadata = store.read_device_group()?.ok_or_else(|| {
        SyncError::Pairing(
            "device group credential is missing; enable sync with a password first".into(),
        )
    })?;
    let salt = metadata
        .salt_bytes()
        .map_err(|error| SyncError::Pairing(format!("device group salt is invalid: {error}")))?;
    let recovery = derive_recovery_signing_key(password, &salt, &metadata.kdf)
        .map_err(|error| SyncError::Pairing(format!("device group credential: {error}")))?;
    if recovery.verifying_key().as_bytes() != &metadata.recovery_public_key {
        return Err(SyncError::Pairing(
            "device group password is incorrect".to_string(),
        ));
    }

    let chain = store
        .read_epoch_chain()?
        .ok_or_else(|| SyncError::Pairing("local epoch chain is missing".into()))?;
    chain
        .verify()
        .map_err(|error| SyncError::Pairing(format!("local epoch chain is invalid: {error}")))?;
    let ring = store
        .read_content_key_ring()?
        .ok_or_else(|| SyncError::Pairing("local Content Key ring is missing".into()))?;
    let active = chain
        .active()
        .map_err(|error| SyncError::Pairing(format!("local epoch chain is empty: {error}")))?;
    if ring.active_epoch() != active.epoch {
        return Err(SyncError::Pairing(format!(
            "Content Key ring is at epoch {}, manifest chain is at epoch {}",
            ring.active_epoch(),
            active.epoch
        )));
    }
    if !active.members.iter().any(|member| {
        member.device_id == local_device.device_id_short()
            && member.ed25519_public_key == *local_device.public_key().as_bytes()
            && member.x25519_public_key == *local_device.x25519_public_key().as_bytes()
    }) {
        return Err(SyncError::Pairing(
            "local Device is not a member of the active epoch".into(),
        ));
    }

    if let Some(existing) = active
        .members
        .iter()
        .find(|member| member.device_id == peer_entry.device_id)
    {
        if existing.ed25519_public_key == peer_entry.public_key
            && existing.x25519_public_key == peer_x25519_public_key
        {
            return Ok(PairingEpochState {
                chain,
                ring,
                rotated: false,
            });
        }
        return Err(SyncError::Pairing(
            "peer identity conflicts with the active epoch member record".into(),
        ));
    }

    let mut members = active.members.clone();
    members.push(EpochMember::new(
        peer_entry.device_id,
        peer_entry.public_key,
        peer_x25519_public_key,
    ));
    let mut next = active
        .next(members)
        .map_err(|error| SyncError::Pairing(format!("build next epoch: {error}")))?;
    let new_key = ContentKey::generate();
    let sender_secret = local_device.x25519_secret();
    let grants = next
        .members
        .iter()
        .map(|member| seal_content_key_for_member(&new_key, next.epoch, member, &sender_secret))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| SyncError::Pairing(format!("seal Content Key grant: {error}")))?;
    next = next.with_grants(grants);
    next.sign(
        EpochSigner::Device(local_device.device_id_short()),
        &local_device.signing_key(),
    )
    .map_err(|error| SyncError::Pairing(format!("sign epoch manifest: {error}")))?;
    next.sign(EpochSigner::Recovery, &recovery)
        .map_err(|error| SyncError::Pairing(format!("sign epoch manifest: {error}")))?;

    let next_epoch = next.epoch;
    let mut chain = chain;
    chain
        .push(next)
        .map_err(|error| SyncError::Pairing(format!("append epoch: {error}")))?;
    let mut ring = ring;
    ring.advance(next_epoch, new_key)
        .map_err(|error| SyncError::Pairing(format!("advance Content Key ring: {error}")))?;
    Ok(PairingEpochState {
        chain,
        ring,
        rotated: true,
    })
}

/// Verify an offered chain from epoch 1, prove the local Device is a member of
/// the active epoch, and open its sealed Content Key grant.
pub fn accept_epoch_grant(
    local_device: &DeviceIdentity,
    manifests: Vec<NetworkEpochManifest>,
    existing_ring: Option<ContentKeyRing>,
) -> Result<PairingEpochState, SyncError> {
    let chain = EpochChain::adopt_verified(manifests)
        .map_err(|error| SyncError::Pairing(format!("offered epoch chain rejected: {error}")))?;
    let active = chain
        .active()
        .map_err(|error| SyncError::Pairing(format!("offered epoch chain is empty: {error}")))?;
    let device_id = local_device.device_id_short();
    let member = active
        .members
        .iter()
        .find(|member| {
            member.device_id == device_id
                && member.ed25519_public_key == *local_device.public_key().as_bytes()
                && member.x25519_public_key == *local_device.x25519_public_key().as_bytes()
        })
        .ok_or_else(|| {
            SyncError::Pairing("local Device is not a member of the offered epoch".into())
        })?;
    let grant = active.grant_for(&member.device_id).ok_or_else(|| {
        SyncError::Pairing("offered epoch has no sealed grant for this Device".into())
    })?;
    let key = grant
        .open(member.device_id, &local_device.x25519_secret())
        .map_err(|error| SyncError::Pairing(format!("open Content Key grant: {error}")))?;

    let ring = match existing_ring {
        Some(ring) if ring.active_epoch() == active.epoch => {
            if ring.active_content_key() != Some(&key) {
                return Err(SyncError::Pairing(
                    "offered Content Key does not match the local active epoch".into(),
                ));
            }
            ring
        }
        Some(ring) => {
            if ring.active_epoch() > active.epoch {
                return Err(SyncError::Pairing(format!(
                    "offered epoch {} is older than the local active epoch {}",
                    active.epoch,
                    ring.active_epoch()
                )));
            }
            let mut keys = BTreeMap::new();
            for epoch in 1..=ring.active_epoch() {
                if let Some(existing) = ring.key_for_epoch(epoch) {
                    keys.insert(epoch, existing.clone());
                }
            }
            keys.insert(active.epoch, key);
            ContentKeyRing::from_parts(active.epoch, keys)
        }
        None => ContentKeyRing::single(active.epoch, key),
    };
    Ok(PairingEpochState {
        chain,
        ring,
        rotated: true,
    })
}

/// Validate the peer's Device Group metadata against the epoch manifest this
/// Device is about to adopt (or already belongs to).
///
/// The group name is not covered by the epoch manifest, so it is accepted as
/// display data. The recovery key, KDF inputs and short network id are covered
/// by the manifest and must agree with it, otherwise the peer is describing a
/// different group than the one being joined.
pub fn validate_device_group_metadata(
    metadata: &DeviceGroupMetadata,
    manifest: &NetworkEpochManifest,
) -> Result<(), SyncError> {
    if metadata.recovery_public_key != manifest.recovery_public_key {
        return Err(SyncError::Pairing(
            "peer device group recovery key is inconsistent with the offered epoch".into(),
        ));
    }
    if metadata.kdf_salt_hex != manifest.kdf_salt_hex || metadata.kdf != manifest.kdf {
        return Err(SyncError::Pairing(
            "peer device group KDF parameters are inconsistent with the offered epoch".into(),
        ));
    }
    if metadata.short_network_id != short_network_id(&metadata.recovery_public_key) {
        return Err(SyncError::Pairing(
            "peer device group short network id is inconsistent with its recovery key".into(),
        ));
    }
    if metadata.group_name.trim().is_empty() {
        return Err(SyncError::Pairing("peer device group name is empty".into()));
    }
    Ok(())
}

fn required_peer_device_group(
    peer_device_group: Option<&DeviceGroupMetadata>,
) -> Result<&DeviceGroupMetadata, SyncError> {
    peer_device_group.ok_or_else(|| {
        SyncError::Pairing(
            "peer did not provide device group metadata; refusing to join without it".into(),
        )
    })
}

/// Complete the adopting side of a join: verify the offered epoch chain, check
/// the peer's Device Group metadata against it, then persist the epoch state and
/// network secret.
///
/// Nothing is written until both the chain and the metadata are accepted, so a
/// rejected metadata payload cannot leave the Device as a member that lacks a
/// Device Group.
pub fn adopt_offered_epoch(
    sync_dir: &Path,
    current_device: &DeviceIdentity,
    namespace_secret_bytes: &[u8; 32],
    manifests: Vec<NetworkEpochManifest>,
    existing_ring: Option<ContentKeyRing>,
    peer_device_group: Option<&DeviceGroupMetadata>,
) -> Result<DeviceGroupMetadata, SyncError> {
    let epoch_state = accept_epoch_grant(current_device, manifests, existing_ring)?;
    let manifest = epoch_state
        .chain
        .active()
        .map_err(|error| SyncError::Pairing(format!("offered epoch chain is empty: {error}")))?;
    let metadata = required_peer_device_group(peer_device_group)?;
    validate_device_group_metadata(metadata, manifest)?;

    persist_epoch_state(sync_dir, &epoch_state)?;
    NetworkSecret::from_bytes(namespace_secret_bytes).save(sync_dir)?;
    Ok(metadata.clone())
}

/// Validate the peer's Device Group metadata against the local active epoch.
///
/// Used when re-pairing a Device that already belongs to the network: the peer
/// sends a namespace ticket instead of an epoch grant, so there is no new chain
/// to adopt, but the local metadata may still be missing.
pub fn validate_device_group_against_local_chain(
    sync_dir: &Path,
    peer_device_group: Option<&DeviceGroupMetadata>,
) -> Result<DeviceGroupMetadata, SyncError> {
    let store = SyncControlStore::from_sync_dir(sync_dir);
    let chain = store.read_epoch_chain()?.ok_or_else(|| {
        SyncError::Pairing("local epoch chain is missing; cannot adopt a device group".into())
    })?;
    chain
        .verify()
        .map_err(|error| SyncError::Pairing(format!("local epoch chain is invalid: {error}")))?;
    let active = chain
        .active()
        .map_err(|error| SyncError::Pairing(format!("local epoch chain is empty: {error}")))?;
    let metadata = required_peer_device_group(peer_device_group)?;
    validate_device_group_metadata(metadata, active)?;
    Ok(metadata.clone())
}

/// Decide whether adopted Device Group metadata has to be written to disk.
///
/// Returns `Ok(true)` when no local copy exists, `Ok(false)` when the local copy
/// already describes the same group (recovery key and KDF agree, so local
/// display data wins), and `Err` when the two contradict each other.
pub fn should_persist_adopted_device_group(
    local: Option<&DeviceGroupMetadata>,
    adopted: &DeviceGroupMetadata,
) -> Result<bool, SyncError> {
    let Some(local) = local else {
        return Ok(true);
    };
    if local.recovery_public_key != adopted.recovery_public_key || local.kdf != adopted.kdf {
        return Err(SyncError::Pairing(
            "local device group metadata contradicts the device group that was joined".into(),
        ));
    }
    Ok(false)
}

pub fn persist_epoch_state(sync_dir: &Path, state: &PairingEpochState) -> Result<(), SyncError> {
    let store = SyncControlStore::from_sync_dir(sync_dir);
    store.write_epoch_chain(&state.chain)?;
    store.write_content_key_ring(&state.ring)?;
    Ok(())
}

async fn send_wire(channel: &mut WormholeChannel, message: &JoinWireMsg) -> Result<(), SyncError> {
    let bytes = serde_json::to_vec(message)
        .map_err(|e| SyncError::Pairing(format!("serialize join wire message: {e}")))?;
    channel.send_encrypted(&bytes).await
}

async fn recv_wire(channel: &mut WormholeChannel) -> Result<JoinWireMsg, SyncError> {
    let bytes = channel.recv_encrypted().await?;
    serde_json::from_slice(&bytes)
        .map_err(|e| SyncError::Pairing(format!("deserialize join wire message: {e}")))
}

/// Which side of a merge this Device is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeRole {
    /// Keep this Device's namespace and epoch chain.
    Target,
    /// Switch to the peer's namespace and epoch chain.
    Adopting,
}

/// Verified, not-yet-persisted result of a merge handshake.
pub struct MergeHandshake {
    pub role: MergeRole,
    pub namespace_secret_bytes: [u8; 32],
    pub device_group: DeviceGroupMetadata,
    pub chain: EpochChain,
    pub ring: ContentKeyRing,
    pub device_list: DeviceList,
    /// Namespace the adopting Device is leaving behind.
    pub retired_namespace_id: Option<[u8; 32]>,
}

#[derive(Debug, Serialize, Deserialize)]
enum MergeWireMsg {
    /// Sent by the side that adopts the peer. `target_password` is present when
    /// the sender knows the target group password (connector chose JoinPeer).
    Offer {
        old_members: Vec<EpochMember>,
        old_device_list: DeviceList,
        target_password: Option<String>,
    },
    /// Sent by the target side when it asks the peer to adopt it.
    Claim,
    Ticket {
        namespace_secret_bytes: [u8; 32],
        chain: Vec<NetworkEpochManifest>,
        device_group: DeviceGroupMetadata,
        device_list: DeviceList,
    },
    Error(String),
}

struct LocalMergeContext {
    network_secret: NetworkSecret,
    device_group: DeviceGroupMetadata,
    chain: EpochChain,
    ring: ContentKeyRing,
}

fn load_local_merge_context(sync_dir: &Path) -> Result<LocalMergeContext, SyncError> {
    let store = SyncControlStore::from_sync_dir(sync_dir);
    let network_secret = NetworkSecret::load(sync_dir)?
        .ok_or_else(|| SyncError::Pairing("local network secret is missing".into()))?;
    let chain = store
        .read_epoch_chain()?
        .ok_or_else(|| SyncError::Pairing("local epoch chain is missing".into()))?;
    chain
        .verify()
        .map_err(|error| SyncError::Pairing(format!("local epoch chain is invalid: {error}")))?;
    let ring = store
        .read_content_key_ring()?
        .ok_or_else(|| SyncError::Pairing("local Content Key ring is missing".into()))?;
    let active_epoch = chain
        .active_epoch()
        .map_err(|error| SyncError::Pairing(format!("local epoch chain is empty: {error}")))?;
    if ring.active_epoch() != active_epoch {
        return Err(SyncError::Pairing(format!(
            "Content Key ring is at epoch {}, manifest chain is at epoch {active_epoch}",
            ring.active_epoch()
        )));
    }
    let device_group = store.read_device_group()?.ok_or_else(|| {
        SyncError::Pairing(
            "device group credential is missing; enable sync with a password first".into(),
        )
    })?;
    Ok(LocalMergeContext {
        network_secret,
        device_group,
        chain,
        ring,
    })
}

fn build_pairing_payload(
    my_state: &NetworkState,
    my_entry: &DeviceEntry,
    current_device: &DeviceIdentity,
    my_device_group: Option<&DeviceGroupMetadata>,
) -> PairingPayload {
    PairingPayload {
        network_state: my_state.clone(),
        device_entry: my_entry.clone(),
        x25519_public_key: *current_device.x25519_public_key().as_bytes(),
        device_group: my_device_group.cloned(),
    }
}

async fn exchange_pairing_payloads(
    channel: &mut WormholeChannel,
    is_listener: bool,
    my_payload: &PairingPayload,
) -> Result<PairingPayload, SyncError> {
    let my_bytes = serde_json::to_vec(my_payload)
        .map_err(|error| SyncError::Pairing(format!("serialize payload: {error}")))?;
    let peer_bytes = if is_listener {
        channel.send_encrypted(&my_bytes).await?;
        channel.recv_encrypted().await?
    } else {
        let bytes = channel.recv_encrypted().await?;
        channel.send_encrypted(&my_bytes).await?;
        bytes
    };
    serde_json::from_slice(&peer_bytes)
        .map_err(|error| SyncError::Pairing(format!("deserialize peer payload: {error}")))
}

fn ensure_mergeable(my_state: &NetworkState, peer: &PairingPayload) -> Result<(), SyncError> {
    if !my_state.has_network || !peer.network_state.has_network {
        return Err(SyncError::Pairing(
            "both Devices must already belong to a network to merge".into(),
        ));
    }
    if my_state.namespace_id == peer.network_state.namespace_id {
        return Err(SyncError::Pairing(
            "both Devices already belong to the same network; no merge is needed".into(),
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build_target_ticket(
    local_device: &DeviceIdentity,
    password: &str,
    local: &LocalMergeContext,
    local_device_list: &DeviceList,
    peer_entry: &DeviceEntry,
    peer_x25519_public_key: [u8; 32],
    peer_old_members: &[EpochMember],
    peer_old_device_list: &DeviceList,
) -> Result<(MergeHandshake, MergeWireMsg), SyncError> {
    if peer_entry.device_id != peer_entry.public_key[..8] {
        return Err(SyncError::Pairing(
            "peer Device identity is internally inconsistent".into(),
        ));
    }
    if peer_x25519_public_key == [0u8; 32] {
        return Err(SyncError::Pairing(
            "peer did not provide an X25519 public key".into(),
        ));
    }
    let mut extra_members = Vec::with_capacity(peer_old_members.len() + 1);
    extra_members.push(EpochMember::new(
        peer_entry.device_id,
        peer_entry.public_key,
        peer_x25519_public_key,
    ));
    extra_members.extend(peer_old_members.iter().cloned());

    let adopted = rotate_target_epoch_with_members(
        local_device,
        password,
        &local.chain,
        &local.ring,
        &local.device_group,
        &extra_members,
        local_device_list,
        peer_old_device_list,
    )?;
    let mut device_list = adopted.device_list;
    device_list.add_device(peer_entry.clone());
    let ticket = MergeWireMsg::Ticket {
        namespace_secret_bytes: local.network_secret.to_bytes(),
        chain: adopted.chain.manifests.clone(),
        device_group: local.device_group.clone(),
        device_list: device_list.clone(),
    };
    Ok((
        MergeHandshake {
            role: MergeRole::Target,
            namespace_secret_bytes: local.network_secret.to_bytes(),
            device_group: local.device_group.clone(),
            chain: adopted.chain,
            ring: adopted.ring,
            device_list,
            retired_namespace_id: None,
        },
        ticket,
    ))
}

fn adopt_ticket(
    local_device: &DeviceIdentity,
    retired_namespace_id: [u8; 32],
    namespace_secret_bytes: [u8; 32],
    chain: Vec<NetworkEpochManifest>,
    device_group: DeviceGroupMetadata,
    device_list: DeviceList,
) -> Result<MergeHandshake, SyncError> {
    let adopted: AdoptedNetwork =
        adopt_target_network(local_device, chain, &device_group, &device_list)?;
    Ok(MergeHandshake {
        role: MergeRole::Adopting,
        namespace_secret_bytes,
        device_group,
        chain: adopted.chain,
        ring: adopted.ring,
        device_list: adopted.device_list,
        retired_namespace_id: Some(retired_namespace_id),
    })
}

async fn send_merge_wire(
    channel: &mut WormholeChannel,
    message: &MergeWireMsg,
) -> Result<(), SyncError> {
    let bytes = serde_json::to_vec(message)
        .map_err(|error| SyncError::Pairing(format!("serialize merge message: {error}")))?;
    channel.send_encrypted(&bytes).await
}

async fn recv_merge_wire(channel: &mut WormholeChannel) -> Result<MergeWireMsg, SyncError> {
    let bytes = channel.recv_encrypted().await?;
    serde_json::from_slice(&bytes)
        .map_err(|error| SyncError::Pairing(format!("deserialize merge message: {error}")))
}

/// Connector side of a direction-scoped merge.
///
/// `password` is the target group password. For `JoinPeer` the connector adopts
/// the listener's group and hands that password to the target so the target can
/// sign the merged epoch. For `KeepMine` the connector already owns the target
/// group and verifies the password locally.
#[allow(clippy::too_many_arguments)]
pub async fn run_merge_connector(
    pin_code: &str,
    direction: MergeDirection,
    password: &str,
    my_state: &NetworkState,
    my_entry: &DeviceEntry,
    current_device: &DeviceIdentity,
    current_device_list: &DeviceList,
    sync_dir: &Path,
) -> Result<MergeHandshake, SyncError> {
    let mut channel = WormholeChannel::connect_to_listener(pin_code).await?;
    let result = merge_connector_exchange(
        &mut channel,
        direction,
        password,
        my_state,
        my_entry,
        current_device,
        current_device_list,
        sync_dir,
    )
    .await;
    let _ = channel.close().await;
    result
}

#[allow(clippy::too_many_arguments)]
async fn merge_connector_exchange(
    channel: &mut WormholeChannel,
    direction: MergeDirection,
    password: &str,
    my_state: &NetworkState,
    my_entry: &DeviceEntry,
    current_device: &DeviceIdentity,
    current_device_list: &DeviceList,
    sync_dir: &Path,
) -> Result<MergeHandshake, SyncError> {
    let local = load_local_merge_context(sync_dir)?;
    let my_payload = build_pairing_payload(
        my_state,
        my_entry,
        current_device,
        Some(&local.device_group),
    );
    let peer = exchange_pairing_payloads(channel, false, &my_payload).await?;
    ensure_mergeable(my_state, &peer)?;

    let retired_namespace_id = *local.network_secret.namespace_id().as_bytes();
    match direction {
        MergeDirection::JoinPeer => {
            let old_members = members_excluding(&local.chain, current_device.device_id_short());
            send_merge_wire(
                channel,
                &MergeWireMsg::Offer {
                    old_members,
                    old_device_list: current_device_list.clone(),
                    target_password: Some(password.to_string()),
                },
            )
            .await?;
            match recv_merge_wire(channel).await? {
                MergeWireMsg::Ticket {
                    namespace_secret_bytes,
                    chain,
                    device_group,
                    device_list,
                } => adopt_ticket(
                    current_device,
                    retired_namespace_id,
                    namespace_secret_bytes,
                    chain,
                    device_group,
                    device_list,
                ),
                MergeWireMsg::Error(error) => Err(SyncError::Pairing(error)),
                _ => Err(SyncError::Pairing(
                    "peer sent an unexpected merge message".into(),
                )),
            }
        }
        MergeDirection::KeepMine => {
            send_merge_wire(channel, &MergeWireMsg::Claim).await?;
            let (old_members, old_device_list) = match recv_merge_wire(channel).await? {
                MergeWireMsg::Offer {
                    old_members,
                    old_device_list,
                    ..
                } => (old_members, old_device_list),
                MergeWireMsg::Error(error) => return Err(SyncError::Pairing(error)),
                _ => {
                    return Err(SyncError::Pairing(
                        "peer did not offer its network for merge".into(),
                    ));
                }
            };
            let (handshake, ticket) = match build_target_ticket(
                current_device,
                password,
                &local,
                current_device_list,
                &peer.device_entry,
                peer.x25519_public_key,
                &old_members,
                &old_device_list,
            ) {
                Ok(result) => result,
                Err(error) => {
                    let message = error.to_string();
                    let _ = send_merge_wire(channel, &MergeWireMsg::Error(message)).await;
                    return Err(error);
                }
            };
            send_merge_wire(channel, &ticket).await?;
            Ok(handshake)
        }
    }
}

/// Listener side of a direction-scoped merge.
///
/// The listener only learns the direction when the connector's merge message
/// arrives, so the PIN must still be valid after the initial NeedsDirection
/// exchange.
#[allow(clippy::too_many_arguments)]
pub async fn run_merge_listener(
    pin_code: &str,
    my_state: &NetworkState,
    my_entry: &DeviceEntry,
    current_device: &DeviceIdentity,
    current_device_list: &DeviceList,
    sync_dir: &Path,
) -> Result<MergeHandshake, SyncError> {
    let endpoint = WormholeChannel::create_initiator_endpoint(pin_code).await?;
    let result = async {
        let mut channel = WormholeChannel::accept_and_handshake(&endpoint, pin_code).await?;
        let exchanged = merge_listener_exchange(
            &mut channel,
            my_state,
            my_entry,
            current_device,
            current_device_list,
            sync_dir,
        )
        .await;
        let _ = channel.close().await;
        exchanged
    }
    .await;
    endpoint.close().await;
    result
}

#[allow(clippy::too_many_arguments)]
async fn merge_listener_exchange(
    channel: &mut WormholeChannel,
    my_state: &NetworkState,
    my_entry: &DeviceEntry,
    current_device: &DeviceIdentity,
    current_device_list: &DeviceList,
    sync_dir: &Path,
) -> Result<MergeHandshake, SyncError> {
    let local = load_local_merge_context(sync_dir)?;
    let my_payload = build_pairing_payload(
        my_state,
        my_entry,
        current_device,
        Some(&local.device_group),
    );
    let peer = exchange_pairing_payloads(channel, true, &my_payload).await?;
    ensure_mergeable(my_state, &peer)?;
    let retired_namespace_id = *local.network_secret.namespace_id().as_bytes();

    match recv_merge_wire(channel).await? {
        MergeWireMsg::Offer {
            old_members,
            old_device_list,
            target_password,
        } => {
            let password = target_password.ok_or_else(|| {
                SyncError::Pairing("device group password is required to keep this network".into())
            })?;
            let (handshake, ticket) = match build_target_ticket(
                current_device,
                &password,
                &local,
                current_device_list,
                &peer.device_entry,
                peer.x25519_public_key,
                &old_members,
                &old_device_list,
            ) {
                Ok(result) => result,
                Err(error) => {
                    let message = error.to_string();
                    let _ = send_merge_wire(channel, &MergeWireMsg::Error(message)).await;
                    return Err(error);
                }
            };
            send_merge_wire(channel, &ticket).await?;
            Ok(handshake)
        }
        MergeWireMsg::Claim => {
            let old_members = members_excluding(&local.chain, current_device.device_id_short());
            send_merge_wire(
                channel,
                &MergeWireMsg::Offer {
                    old_members,
                    old_device_list: current_device_list.clone(),
                    target_password: None,
                },
            )
            .await?;
            match recv_merge_wire(channel).await? {
                MergeWireMsg::Ticket {
                    namespace_secret_bytes,
                    chain,
                    device_group,
                    device_list,
                } => adopt_ticket(
                    current_device,
                    retired_namespace_id,
                    namespace_secret_bytes,
                    chain,
                    device_group,
                    device_list,
                ),
                MergeWireMsg::Error(error) => Err(SyncError::Pairing(error)),
                _ => Err(SyncError::Pairing(
                    "peer sent an unexpected merge message".into(),
                )),
            }
        }
        MergeWireMsg::Error(error) => Err(SyncError::Pairing(error)),
        _ => Err(SyncError::Pairing(
            "peer sent an unexpected merge message".into(),
        )),
    }
}
