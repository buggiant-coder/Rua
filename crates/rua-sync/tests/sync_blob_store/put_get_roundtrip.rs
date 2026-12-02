use bytes::Bytes;
use iroh_blobs::api::blobs::BlobStatus;
use iroh_blobs::api::Store as BlobsApiStore;
use iroh_blobs::store::fs::options::Options as BlobsFsOptions;
use iroh_blobs::store::fs::FsStore;
use iroh_blobs::store::GcConfig;
use iroh_blobs::HashAndFormat;
use rua_sync::crypto::SyncKey;
use rua_sync::endpoint::SyncNode;
use rua_sync::identity::{DeviceIdentity, NetworkSecret};
use rua_sync::opaque_replica_log::{put_encrypted_blob, read_encrypted_blob};
use rua_sync::sync_blob_store::{SyncBlobFetchConfig, SyncBlobStore};
use std::time::Duration;

#[tokio::test]
async fn network_rebind_preserves_same_network_queue_and_excludes_previous_network() {
    use rua_sync::inbound_inbox::{InboundInbox, InboxState};
    let dir = tempfile::tempdir().unwrap();
    let device = DeviceIdentity::generate();
    let first = NetworkSecret::generate();
    let second = NetworkSecret::generate();
    let inbox = InboundInbox::open(dir.path()).unwrap();
    let node = SyncNode::bind(dir.path(), first.namespace_secret(), &device, None)
        .await
        .unwrap();
    let versions = rua_sync::merge_store::MergeStore::open(dir.path()).unwrap();
    versions.mark_applied_op("old-op").unwrap();
    let cursor = rua_sync::merge_store::tombstone_cursor(network_hlc(42), None);
    versions
        .set_record_cursor("device_list:removed", &cursor)
        .unwrap();
    let author = device.to_iroh_author().id();
    inbox
        .record_remote_insert(
            author,
            b"old-network-entry",
            iroh_blobs::Hash::new(b"old ciphertext"),
        )
        .unwrap();
    inbox
        .mark_failed(author, b"old-network-entry", "old network decrypt failure")
        .unwrap();
    node.shutdown().await;
    drop(node);
    let node = SyncNode::bind(dir.path(), first.namespace_secret(), &device, None)
        .await
        .unwrap();
    assert_eq!(inbox.count_by_state(InboxState::Failed).unwrap(), 1);
    assert!(versions.has_applied_op("old-op").unwrap());
    assert_eq!(
        versions.get_record_cursor("device_list:removed").unwrap(),
        Some(cursor)
    );
    node.shutdown().await;
    drop(node);
    let node = SyncNode::bind(dir.path(), second.namespace_secret(), &device, None)
        .await
        .unwrap();
    assert_eq!(
        inbox.count_by_state(InboxState::Failed).unwrap(),
        0,
        "old-network ciphertext must never be read with the new network key"
    );
    assert!(!versions.has_applied_op("old-op").unwrap());
    assert!(versions
        .get_record_cursor("device_list:removed")
        .unwrap()
        .is_none());
    node.shutdown().await;
}

#[tokio::test]
async fn put_get_roundtrip_1mb() {
    let dir = tempfile::tempdir().unwrap();
    let blobs_dir = dir.path().join("sync-blobs");

    let sync_key = SyncKey::from_bytes([0u8; 32]);

    let store = SyncBlobStore::open(&blobs_dir, SyncBlobFetchConfig::default())
        .await
        .unwrap();
    let api_store = store.api_store();

    let plaintext: Vec<u8> = (0..1_048_576).map(|i| (i % 256) as u8).collect();

    let hash_ref = put_encrypted_blob(&api_store, &sync_key, &plaintext)
        .await
        .unwrap();

    assert!(!hash_ref.is_empty());

    let recovered = read_encrypted_blob(&api_store, &sync_key, &hash_ref)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recovered, plaintext);
}

#[tokio::test]
async fn put_stores_only_ciphertext() {
    let dir = tempfile::tempdir().unwrap();
    let blobs_dir = dir.path().join("sync-blobs");

    let sync_key = SyncKey::from_bytes([0u8; 32]);

    let store = SyncBlobStore::open(&blobs_dir, SyncBlobFetchConfig::default())
        .await
        .unwrap();
    let api_store = store.api_store();

    let plaintext = b"secret sync content";
    let hash_ref = put_encrypted_blob(&api_store, &sync_key, plaintext)
        .await
        .unwrap();

    let plaintext_hash = blake3::hash(plaintext).to_hex().to_string();
    assert_ne!(
        hash_ref, plaintext_hash,
        "hash should be of ciphertext, not plaintext"
    );
}

#[tokio::test]
async fn has_blob_returns_true_after_put() {
    let dir = tempfile::tempdir().unwrap();
    let blobs_dir = dir.path().join("sync-blobs");

    let sync_key = SyncKey::from_bytes([0u8; 32]);

    let store = SyncBlobStore::open(&blobs_dir, SyncBlobFetchConfig::default())
        .await
        .unwrap();
    let api_store = store.api_store();

    let hash_ref = put_encrypted_blob(&api_store, &sync_key, b"hello")
        .await
        .unwrap();

    assert!(store.has_blob(&hash_ref).await.unwrap());
}

#[tokio::test]
async fn put_encrypted_blob_uses_temporary_tag_reclaimed_by_gc() {
    let dir = tempfile::tempdir().unwrap();
    let blobs_dir = dir.path().join("sync-blobs");
    std::fs::create_dir_all(&blobs_dir).unwrap();

    let mut opts = BlobsFsOptions::new(&blobs_dir);
    opts.gc = Some(GcConfig {
        interval: Duration::from_secs(1),
        add_protected: None,
    });
    let store: BlobsApiStore = FsStore::load_with_opts(blobs_dir.join("blobs.db"), opts)
        .await
        .unwrap()
        .into();
    let sync_key = SyncKey::from_bytes([9u8; 32]);

    std::env::set_var("RUA_SYNC_TEMP_BLOB_RETENTION_SECS", "1");
    let hash_ref = put_encrypted_blob(&store, &sync_key, &vec![0x5Au8; 1024 * 1024])
        .await
        .unwrap();
    std::env::remove_var("RUA_SYNC_TEMP_BLOB_RETENTION_SECS");
    let hash_bytes: [u8; 32] = hex::decode(&hash_ref).unwrap().try_into().unwrap();
    let hash = iroh_blobs::Hash::from_bytes(hash_bytes);

    assert!(
        matches!(
            store.status(hash).await.unwrap(),
            BlobStatus::Complete { .. }
        ),
        "blob must be present while the retained TempTag is alive"
    );

    tokio::time::sleep(Duration::from_secs(5)).await;

    let status = store.status(hash).await.unwrap();
    assert!(
        matches!(status, BlobStatus::NotFound),
        "temporary encrypted blob should be reclaimed after TTL + GC, got {status:?}"
    );
}

#[tokio::test]
async fn gc_preserves_current_media_and_skill_payloads_after_restart_and_reclaims_old_payloads() {
    use rua_sync::media_adapter::MediaSyncAdapter;
    use rua_sync::opaque_replica_log::OpaqueReplicaLog;
    use rua_sync::skill_adapter::SkillBlobManifestSyncAdapter;

    let data = tempfile::tempdir().unwrap();
    let blobs_dir = data.path().join("blobs");
    let sync_dir = data.path().join("sync");
    let device = DeviceIdentity::generate();
    let network = NetworkSecret::generate();
    let device_id = hex::encode(device.device_id_short());
    let store = SyncBlobStore::open(&blobs_dir, SyncBlobFetchConfig::default())
        .await
        .unwrap();
    let node = SyncNode::bind_with_gc_interval(
        &sync_dir,
        network.namespace_secret(),
        &device,
        Some(store.api_store()),
        Duration::from_secs(60),
    )
    .await
    .unwrap();
    let log = OpaqueReplicaLog::new(
        node.doc().clone(),
        device.to_iroh_author(),
        network.derive_sync_key(),
        store.api_store(),
    );
    let media = MediaSyncAdapter::new(data.path().to_path_buf(), &device_id);
    let id = uuid::Uuid::new_v4();
    let image = vec![b'a'; 300 * 1024];
    let manifest = rua_session::chat_media::ChatMediaManifest::new(
        id,
        "photo-chat",
        &device_id,
        "image/png".into(),
        &image,
    )
    .unwrap();
    let media_dir = data.path().join("chats/media");
    manifest.store_copy(&media_dir, &image).unwrap();
    let announced = media
        .snapshot_change_for_file(&id.to_string(), "media", &device_id, network_hlc(10))
        .await
        .unwrap();
    assert!(announced.payload.get("hash_ref").is_none());
    log.append_change(&announced).await.unwrap();
    let skill_dir = data.path().join("skill_pool").join("writer");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(skill_dir.join("resource.bin"), vec![b'c'; 300 * 1024]).unwrap();
    let skills = SkillBlobManifestSyncAdapter::new(data.path().to_path_buf(), &device_id)
        .with_blob_store(store.api_store(), network.derive_sync_key());
    let superseded = skills
        .snapshot_change_for_skill("writer", "old-skill", &device_id, network_hlc(10))
        .await
        .unwrap();
    let old_hash = superseded.payload["files"][0]["hash_ref"]
        .as_str()
        .unwrap()
        .parse::<iroh_blobs::Hash>()
        .unwrap();
    log.append_change(&superseded).await.unwrap();
    std::fs::write(skill_dir.join("resource.bin"), vec![b'd'; 300 * 1024]).unwrap();
    let skill = skills
        .snapshot_change_for_skill("writer", "current-skill", &device_id, network_hlc(20))
        .await
        .unwrap();
    let skill_hash = skill.payload["files"][0]["hash_ref"]
        .as_str()
        .unwrap()
        .parse::<iroh_blobs::Hash>()
        .unwrap();
    log.append_change(&skill).await.unwrap();
    let orphan = store
        .api_store()
        .add_bytes(Bytes::from_static(b"unreferenced payload"))
        .temp_tag()
        .await
        .unwrap();
    let orphan_hash = orphan.hash();
    drop(orphan);
    node.shutdown().await;
    drop((log, media, skills, node, store));

    // Restart loses the process-local import TempTags, exactly as retention
    // expiry does. Persistent current entries must supply payload reachability.
    let store = SyncBlobStore::open(&blobs_dir, SyncBlobFetchConfig::default())
        .await
        .unwrap();
    let node = SyncNode::bind_with_gc_interval(
        &sync_dir,
        network.namespace_secret(),
        &device,
        Some(store.api_store()),
        Duration::from_millis(20),
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if matches!(
                store.api_store().status(orphan_hash).await.unwrap(),
                BlobStatus::NotFound
            ) && matches!(
                store.api_store().status(old_hash).await.unwrap(),
                BlobStatus::NotFound
            ) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("orphan and overwritten payloads must be reclaimed");
    assert!(
        matches!(
            store.api_store().status(skill_hash).await.unwrap(),
            BlobStatus::Complete { .. }
        ),
        "current skill payload must survive restart and GC"
    );
    manifest.verify_copy(&media_dir).unwrap();
    node.shutdown().await;
}

#[tokio::test]
async fn gc_aborts_sweep_until_current_envelope_reachability_can_be_read() {
    use rua_sync::opaque_replica_log::OpaqueReplicaLog;
    use rua_sync::prompt_adapter::PromptLibrarySyncAdapter;
    let data = tempfile::tempdir().unwrap();
    let blobs_dir = data.path().join("blobs");
    let sync_dir = data.path().join("sync");
    let device = DeviceIdentity::generate();
    let network = NetworkSecret::generate();
    let store = SyncBlobStore::open(&blobs_dir, SyncBlobFetchConfig::default())
        .await
        .unwrap();
    let node = SyncNode::bind_with_gc_interval(
        &sync_dir,
        network.namespace_secret(),
        &device,
        Some(store.api_store()),
        Duration::from_secs(60),
    )
    .await
    .unwrap();
    let log = OpaqueReplicaLog::new(
        node.doc().clone(),
        device.to_iroh_author(),
        network.derive_sync_key(),
        store.api_store(),
    );
    let bad = store
        .api_store()
        .add_bytes(Bytes::from_static(b"unreadable encrypted envelope"))
        .temp_tag()
        .await
        .unwrap();
    node.doc()
        .set_hash(
            device.to_iroh_author().id(),
            log.record_entry_key("prompts", "valid.md"),
            bad.hash(),
            29,
        )
        .await
        .unwrap();
    drop(bad);
    let orphan = store
        .api_store()
        .add_bytes(Bytes::from_static(b"possibly referenced payload"))
        .temp_tag()
        .await
        .unwrap();
    let orphan_hash = orphan.hash();
    drop(orphan);
    node.shutdown().await;
    drop((node, store, log));

    let store = SyncBlobStore::open(&blobs_dir, SyncBlobFetchConfig::default())
        .await
        .unwrap();
    let node = SyncNode::bind_with_gc_interval(
        &sync_dir,
        network.namespace_secret(),
        &device,
        Some(store.api_store()),
        Duration::from_millis(20),
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        matches!(
            store.api_store().status(orphan_hash).await.unwrap(),
            BlobStatus::Complete { .. }
        ),
        "unknown reachability must abort sweep instead of deleting payloads"
    );
    let log = OpaqueReplicaLog::new(
        node.doc().clone(),
        device.to_iroh_author(),
        network.derive_sync_key(),
        store.api_store(),
    );
    let repaired = PromptLibrarySyncAdapter::upsert_change(
        "repaired-envelope",
        "valid.md",
        "valid content",
        hex::encode(device.device_id_short()),
        network_hlc(30),
    );
    log.append_change(&repaired).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !matches!(
            store.api_store().status(orphan_hash).await.unwrap(),
            BlobStatus::NotFound
        ) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("successful reachability proof must allow orphan collection again");
    node.shutdown().await;
}

#[tokio::test]
async fn production_external_store_starts_background_gc() {
    let dir = tempfile::tempdir().unwrap();
    let blobs_dir = dir.path().join("sync-blobs");
    let node_dir = dir.path().join("node");
    let device = DeviceIdentity::generate();
    let network = NetworkSecret::generate();

    let store = SyncBlobStore::open(&blobs_dir, SyncBlobFetchConfig::default())
        .await
        .unwrap();
    let old_node = SyncNode::bind_with_gc_interval(
        &node_dir,
        network.namespace_secret(),
        &device,
        Some(store.api_store()),
        Duration::from_secs(60),
    )
    .await
    .unwrap();
    let log = rua_sync::opaque_replica_log::OpaqueReplicaLog::new(
        old_node.doc().clone(),
        device.to_iroh_author(),
        network.derive_sync_key(),
        store.api_store(),
    );
    let current = rua_sync::prompt_adapter::PromptLibrarySyncAdapter::upsert_change(
        "current-prompt",
        "current.md",
        "current conversation state",
        hex::encode(device.device_id_short()),
        network_hlc(10),
    );
    let key = log.append_change(&current).await.unwrap();
    let current_hash = old_node
        .doc()
        .get_exact(device.to_iroh_author().id(), &key, false)
        .await
        .unwrap()
        .unwrap()
        .content_hash();
    let orphan = store
        .api_store()
        .blobs()
        .add_slice("orphaned sync blob")
        .temp_tag()
        .await
        .unwrap();
    let orphan_hash = orphan.hash();
    drop(orphan);
    let current_auto_tag = store
        .api_store()
        .tags()
        .create(HashAndFormat::raw(current_hash))
        .await
        .unwrap();
    let orphan_auto_tag = store
        .api_store()
        .tags()
        .create(HashAndFormat::raw(orphan_hash))
        .await
        .unwrap();
    store
        .api_store()
        .tags()
        .set("explicit-sync-tag", HashAndFormat::raw(orphan_hash))
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(3), old_node.shutdown())
        .await
        .expect("old SyncNode should shut down before reopening its stores");
    drop(old_node);
    drop(log);
    drop(store);

    let store = SyncBlobStore::open(&blobs_dir, SyncBlobFetchConfig::default())
        .await
        .unwrap();
    let node = SyncNode::bind_with_gc_interval(
        &node_dir,
        network.namespace_secret(),
        &device,
        Some(store.api_store()),
        Duration::from_millis(20),
    )
    .await
    .unwrap();

    // Binding no longer rewrites legacy auto tags. Drop them explicitly so the
    // GC assertion below observes unreferenced content.
    store
        .api_store()
        .tags()
        .delete(current_auto_tag)
        .await
        .unwrap();
    store
        .api_store()
        .tags()
        .delete(orphan_auto_tag)
        .await
        .unwrap();
    assert!(store
        .api_store()
        .tags()
        .get("explicit-sync-tag")
        .await
        .unwrap()
        .is_some());
    store
        .api_store()
        .tags()
        .delete("explicit-sync-tag")
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if matches!(
                store.api_store().status(orphan_hash).await.unwrap(),
                BlobStatus::NotFound
            ) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("external SyncBlobStore should run background GC");

    assert!(matches!(
        store.api_store().status(current_hash).await.unwrap(),
        BlobStatus::Complete { .. }
    ));

    tokio::time::timeout(Duration::from_secs(3), node.shutdown())
        .await
        .expect("SyncNode shutdown should stop background GC");
}

#[tokio::test]
async fn read_encrypted_blob_returns_none_for_missing() {
    let dir = tempfile::tempdir().unwrap();
    let blobs_dir = dir.path().join("sync-blobs");

    let sync_key = SyncKey::from_bytes([0u8; 32]);

    let store = SyncBlobStore::open(&blobs_dir, SyncBlobFetchConfig::default())
        .await
        .unwrap();
    let api_store = store.api_store();

    let result = read_encrypted_blob(&api_store, &sync_key, &"00".repeat(32))
        .await
        .unwrap();
    assert!(result.is_none());
}

fn network_hlc(wall_ms: u64) -> rua_sync::hlc::HlcTimestamp {
    rua_sync::hlc::HlcTimestamp {
        wall_ms,
        counter: 0,
        device_id: [1; 8],
    }
}
