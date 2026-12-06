use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use futures::StreamExt;
use iroh::address_lookup::memory::MemoryLookup;
use iroh::EndpointId;
use iroh_gossip::api::Event;
use iroh_gossip::net::Gossip;
use iroh_gossip::proto::TopicId;
use sha2::{Digest, Sha256};

use crate::peer_directory::{endpoint_addr_from_entry, DevicePeerDirectory};
use crate::runtime::TransportAdmission;

const GOSSIP_MESSAGE_LIMIT: usize = 16 * 1024;
const GOSSIP_QUEUE_CAPACITY: usize = 128;

#[derive(Debug, thiserror::Error)]
pub enum DeviceNetworkGossipError {
    #[error("Device Network Gossip payload exceeds {GOSSIP_MESSAGE_LIMIT} bytes")]
    PayloadTooLarge,
    #[error("Device Network Gossip is unavailable")]
    Unavailable,
}

#[derive(Clone)]
pub struct DeviceNetworkGossipBus {
    outgoing: tokio::sync::mpsc::Sender<Vec<u8>>,
    incoming: tokio::sync::broadcast::Sender<Vec<u8>>,
    shutdown: tokio::sync::watch::Sender<bool>,
    topic: tokio::sync::watch::Sender<[u8; 32]>,
    neighbors: Arc<AtomicUsize>,
}

impl std::fmt::Debug for DeviceNetworkGossipBus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceNetworkGossipBus").finish()
    }
}

impl DeviceNetworkGossipBus {
    pub(crate) fn spawn(
        gossip: Gossip,
        initial_topic: [u8; 32],
        admission: TransportAdmission,
        local_endpoint_id: EndpointId,
        peer_directory: DevicePeerDirectory,
        peer_lookup: MemoryLookup,
    ) -> Self {
        let (outgoing, outgoing_rx) = tokio::sync::mpsc::channel(GOSSIP_QUEUE_CAPACITY);
        let (incoming, _) = tokio::sync::broadcast::channel(GOSSIP_QUEUE_CAPACITY);
        let (shutdown, shutdown_rx) = tokio::sync::watch::channel(false);
        let (topic, topic_rx) = tokio::sync::watch::channel(initial_topic);
        let neighbors = Arc::new(AtomicUsize::new(0));
        tokio::spawn(
            GossipBusActor {
                gossip,
                topic_id: initial_topic,
                topic_rx,
                admission,
                peers: Vec::new(),
                local_endpoint_id,
                peer_directory,
                peer_lookup,
                outgoing: outgoing_rx,
                incoming: incoming.clone(),
                shutdown: shutdown_rx,
                neighbors: Arc::clone(&neighbors),
            }
            .run(),
        );
        Self {
            outgoing,
            incoming,
            shutdown,
            topic,
            neighbors,
        }
    }

    /// Switch the swarm topic, for example after the Content Key epoch rotated.
    ///
    /// Returns `true` when the topic changed. The actor leaves the old topic and
    /// joins the new one without interrupting the publish/subscribe channels.
    pub fn set_topic(&self, topic: [u8; 32]) -> bool {
        self.topic.send_if_modified(|current| {
            if *current == topic {
                false
            } else {
                *current = topic;
                true
            }
        })
    }

    pub async fn publish(&self, payload: Vec<u8>) -> Result<(), DeviceNetworkGossipError> {
        if payload.len() > GOSSIP_MESSAGE_LIMIT {
            return Err(DeviceNetworkGossipError::PayloadTooLarge);
        }
        self.outgoing
            .send(payload)
            .await
            .map_err(|_| DeviceNetworkGossipError::Unavailable)
    }

    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Vec<u8>> {
        self.incoming.subscribe()
    }

    pub fn shutdown_receiver(&self) -> tokio::sync::watch::Receiver<bool> {
        self.shutdown.subscribe()
    }

    pub fn neighbor_count(&self) -> usize {
        self.neighbors.load(Ordering::SeqCst)
    }

    pub(crate) fn shutdown(&self) {
        let _ = self.shutdown.send(true);
    }
}

struct GossipBusActor {
    gossip: Gossip,
    topic_id: [u8; 32],
    topic_rx: tokio::sync::watch::Receiver<[u8; 32]>,
    admission: TransportAdmission,
    peers: Vec<EndpointId>,
    local_endpoint_id: EndpointId,
    peer_directory: DevicePeerDirectory,
    peer_lookup: MemoryLookup,
    outgoing: tokio::sync::mpsc::Receiver<Vec<u8>>,
    incoming: tokio::sync::broadcast::Sender<Vec<u8>>,
    shutdown: tokio::sync::watch::Receiver<bool>,
    neighbors: Arc<AtomicUsize>,
}

impl GossipBusActor {
    async fn run(mut self) {
        loop {
            self.peers = admitted_gossip_peers(
                &self.admission,
                &self.peer_directory,
                &self.peer_lookup,
                self.local_endpoint_id,
            );
            let topic = match self
                .gossip
                .subscribe(TopicId::from_bytes(self.topic_id), self.peers.clone())
                .await
            {
                Ok(topic) => topic,
                Err(error) => {
                    tracing::warn!(
                        error = %error,
                        topic = %hex::encode(self.topic_id),
                        "failed to join Device Network Gossip topic"
                    );
                    return;
                }
            };
            let (sender, mut receiver) = topic.split();
            self.neighbors.store(0, Ordering::SeqCst);
            let rotated_to = 'topic: loop {
                tokio::select! {
                    changed = self.shutdown.changed() => {
                        if changed.is_err() || *self.shutdown.borrow() {
                            return;
                        }
                    }
                    changed = self.topic_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        let next = *self.topic_rx.borrow();
                        if next != self.topic_id {
                            self.topic_id = next;
                            break 'topic Some(next);
                        }
                    }
                    payload = self.outgoing.recv() => {
                        let Some(payload) = payload else {
                            return;
                        };
                        if !self.peers.is_empty() {
                            let _ = sender.join_peers(self.peers.clone()).await;
                        }
                        if let Err(error) = sender.broadcast(payload.into()).await {
                            tracing::debug!(error = %error, "Device Network Gossip broadcast failed");
                        }
                    }
                    event = receiver.next() => {
                        match event {
                            Some(Ok(Event::Received(message)))
                                if message.content.len() <= GOSSIP_MESSAGE_LIMIT =>
                            {
                                let _ = self.incoming.send(message.content.to_vec());
                            }
                            Some(Ok(Event::Received(_))) => {
                                tracing::warn!("ignored oversized Device Network Gossip payload");
                            }
                            Some(Ok(Event::Lagged)) => {
                                tracing::warn!("Device Network Gossip receiver lagged");
                            }
                            Some(Ok(Event::NeighborUp(_))) => {
                                self.neighbors.fetch_add(1, Ordering::SeqCst);
                            }
                            Some(Ok(Event::NeighborDown(_))) => {
                                // `try_update` requires Rust 1.95; workspace MSRV is 1.91.
                                #[allow(deprecated)]
                                self.neighbors.fetch_update(
                                    Ordering::SeqCst,
                                    Ordering::SeqCst,
                                    |count| Some(count.saturating_sub(1)),
                                ).ok();
                            }
                            Some(Err(error)) => {
                                tracing::debug!(error = %error, "Device Network Gossip receiver failed");
                                return;
                            }
                            None => return,
                        }
                    }
                }
            };

            drop(sender);
            let Some(topic) = rotated_to else {
                return;
            };
            tracing::info!(
                topic = %hex::encode(topic),
                "joined rotated Device Network Gossip topic"
            );
        }
    }
}

/// Deterministic swarm topic for callers without epoch state (isolated test
/// transports and the test-only local bind). Production `rua-sync` derives the
/// topic from the active epoch Content Key instead.
pub fn network_gossip_topic_id(network_id: [u8; 32]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"rua-device-network-wake-v1");
    hasher.update(network_id);
    hasher.finalize().into()
}

/// Resolve the peers to join once per topic subscription.
///
/// Member admission is a cached snapshot, so publishing never reads the paired
/// Device directory again.
fn admitted_gossip_peers(
    admission: &TransportAdmission,
    peer_directory: &DevicePeerDirectory,
    peer_lookup: &MemoryLookup,
    local_endpoint_id: EndpointId,
) -> Vec<EndpointId> {
    let device_list = peer_directory.read().unwrap_or_default();
    let enforced = admission.members();
    let mut peers = BTreeSet::new();
    for device in device_list.devices {
        let Ok(endpoint_addr) = endpoint_addr_from_entry(&device) else {
            continue;
        };
        if let Some(members) = &enforced {
            if !members.contains(&endpoint_addr.id) {
                continue;
            }
        }
        let endpoint_id = endpoint_addr.id;
        if !endpoint_addr.addrs.is_empty() {
            peer_lookup.add_endpoint_info(endpoint_addr);
        }
        peers.insert(endpoint_id);
    }
    if let Some(members) = enforced {
        peers.extend(members);
    }
    peers.remove(&local_endpoint_id);
    peers.into_iter().collect()
}
