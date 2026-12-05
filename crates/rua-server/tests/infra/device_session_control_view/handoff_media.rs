use super::handoff::Peer;
use super::*;
use rua_device_network::{DeviceSessionBulkStream, DeviceSessionBulkTransferHandler};
use rua_sync::identity::NetworkSecret;
use serde_json::json;
use sha2::{Digest, Sha256};

struct CountingBulkTransfers {
    inner: Arc<dyn DeviceSessionBulkTransferHandler>,
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl DeviceSessionBulkTransferHandler for CountingBulkTransfers {
    async fn handle_bulk_transfer(&self, stream: DeviceSessionBulkStream) -> Result<(), String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        // Preserve the real handler and stream, including its unread request frame.
        self.inner.handle_bulk_transfer(stream).await
    }
}

async fn count_bulk_transfers(peer: &Peer) -> Arc<AtomicUsize> {
    let node = peer.state.sync_node.lock().await.clone().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let inner = Arc::new(
        peer.state
            .sync_transfer_bulk_handler
            .as_ref()
            .clone()
            .with_sync_blobs(node.blobs_store().clone()),
    );
    node.network_runtime()
        .session_manager()
        .set_bulk_transfer_handler(Arc::new(CountingBulkTransfers {
            inner,
            calls: calls.clone(),
        }));
    calls
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handoff_opens_no_bulk_stream_until_the_original_media_is_requested() {
    let secret = NetworkSecret::generate();
    let source = Peer::new(&secret).await;
    let target = Peer::new(&secret).await;
    source.pair(&[&target]);
    target.pair(&[&source]);
    let chat = uuid::Uuid::new_v4().to_string();
    let address = ChatAddress::new(&chat);
    source
        .submit(&chat, "keep my original media on its Device")
        .await;
    let bytes = vec![0x71; 128 * 1024];
    let media_id = uuid::Uuid::new_v4();
    let media = rua_session::chat_media::ChatMediaManifest::new(
        media_id,
        &chat,
        &source.device_id,
        "image/png".into(),
        &bytes,
    )
    .unwrap();
    let source_media = source.state.chat_workspace().as_path().join("media");
    let target_media = target.state.chat_workspace().as_path().join("media");
    media.store_copy(&source_media, &bytes).unwrap();
    media
        .record_reference(&source.store().chat_dir(&chat), &chat)
        .unwrap();
    source
        .state
        .security
        .approval_authority()
        .ensure_chat_rules_snapshot(&address)
        .await
        .unwrap();
    let publication = rua_server::sync_publication::publish_sync_fact(
        &source.state,
        rua_server::sync_publication::SyncPublicationFact::StableConversationState {
            scope_root: source.state.chat_workspace().as_path().to_path_buf(),
            address: address.clone(),
        },
    )
    .await;
    assert!(publication.errors.is_empty(), "{:?}", publication.errors);
    target.synchronize(&source).await;
    let original_header = source
        .store()
        .load_chat_header(&chat)
        .await
        .unwrap()
        .unwrap();
    let mirrored_header = target
        .store()
        .load_chat_header(&chat)
        .await
        .unwrap()
        .unwrap();
    assert!(
        original_header.extra["hook_configuration"] == mirrored_header.extra["hook_configuration"]
    );
    let mirrored = rua_session::chat_media::ChatMediaManifest::load_reference(
        &target.store().chat_dir(&chat),
        media_id,
    )
    .unwrap()
    .unwrap();
    assert_eq!(mirrored.sha256, media.sha256);
    assert_eq!(mirrored.device_ids, media.device_ids);
    assert!(!target_media.join(media_id.to_string()).exists());
    let expected_history =
        load_conversation_manifest(source.state.chat_workspace().as_path(), &address)
            .await
            .unwrap()
            .unwrap();
    let actual_history =
        load_conversation_manifest(target.state.chat_workspace().as_path(), &address)
            .await
            .unwrap()
            .unwrap();
    assert!(
        actual_history.compare(&expected_history).matches,
        "all required Chat state is applied before the counted handoff"
    );

    // Count both incoming directions after ordinary metadata synchronization.
    // Zero bulk streams is stronger than checking that no copy survived on disk.
    let source_bulk = count_bulk_transfers(&source).await;
    let target_bulk = count_bulk_transfers(&target).await;
    let (status, moved) = source
        .request(
            Method::PUT,
            &chat,
            "/authority-placement",
            json!({"device_id":target.device_id}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert_eq!(target.placement(&chat).await.device_id, target.device_id);
    assert_eq!(
        source_bulk.load(Ordering::SeqCst),
        0,
        "handoff must not fetch bytes from the original Device"
    );
    assert_eq!(
        target_bulk.load(Ordering::SeqCst),
        0,
        "handoff must not push bytes to the new Device"
    );
    assert!(!target_media.join(media_id.to_string()).exists());
    media.verify_copy(&source_media).unwrap();

    // Positive control: the same real bulk handler is reached by an explicit
    // media GET after handoff, and the returned content has the original hash.
    let response = tokio::time::timeout(
        Duration::from_secs(20),
        rua_server::router::build_app(target.state.clone(), None).oneshot(
            Request::builder()
                .uri(format!("/api/chats/{chat}/media/{media_id}"))
                .body(Body::empty())
                .unwrap(),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    let status = response.status();
    let received = axum::body::to_bytes(response.into_body(), bytes.len() + 4096)
        .await
        .unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&received)
    );
    assert_eq!(received.len(), bytes.len());
    assert_eq!(Sha256::digest(&received), Sha256::digest(&bytes));
    assert!(
        source_bulk.load(Ordering::SeqCst) > 0,
        "the positive control must reach the original Device's bulk handler"
    );
    source.close().await;
    target.close().await;
}

/// ADR 0030 D8: adoption retains media references and never waits for bytes.
/// The reference below points at a Device that is not part of this session and
/// no copy exists anywhere, so any transfer attempt would be stuck or fail.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handoff_completes_with_unreachable_media_and_fails_only_its_own_read() {
    let secret = NetworkSecret::generate();
    let source = Peer::new(&secret).await;
    let target = Peer::new(&secret).await;
    source.pair(&[&target]);
    target.pair(&[&source]);
    let chat = uuid::Uuid::new_v4().to_string();
    let address = ChatAddress::new(&chat);
    source
        .submit(
            &chat,
            "history references an attachment no Device can serve",
        )
        .await;

    let bytes = vec![0x5a; 96 * 1024];
    let media_id = uuid::Uuid::new_v4();
    let media = rua_session::chat_media::ChatMediaManifest::new(
        media_id,
        &chat,
        "device-that-is-offline",
        "image/png".into(),
        &bytes,
    )
    .unwrap();
    let source_media = source.state.chat_workspace().as_path().join("media");
    let target_media = target.state.chat_workspace().as_path().join("media");
    std::fs::create_dir_all(&source_media).unwrap();
    // Metadata only: adoption must not require the bytes to exist anywhere.
    media.register(&source_media).unwrap();
    media
        .record_reference(&source.store().chat_dir(&chat), &chat)
        .unwrap();
    let publication = rua_server::sync_publication::publish_sync_fact(
        &source.state,
        rua_server::sync_publication::SyncPublicationFact::StableConversationState {
            scope_root: source.state.chat_workspace().as_path().to_path_buf(),
            address: address.clone(),
        },
    )
    .await;
    assert!(publication.errors.is_empty(), "{:?}", publication.errors);
    target.synchronize(&source).await;

    let mirrored = rua_session::chat_media::ChatMediaManifest::load_reference(
        &target.store().chat_dir(&chat),
        media_id,
    )
    .unwrap()
    .expect("adoption keeps the historical media reference and its metadata");
    assert_eq!(mirrored.sha256, media.sha256);
    assert_eq!(mirrored.byte_size, media.byte_size);
    assert_eq!(mirrored.device_ids, media.device_ids);
    assert!(
        !source_media.join(media_id.to_string()).exists()
            && !target_media.join(media_id.to_string()).exists(),
        "the scenario only makes sense while no bytes exist"
    );

    let source_bulk = count_bulk_transfers(&source).await;
    let target_bulk = count_bulk_transfers(&target).await;
    let (status, moved) = tokio::time::timeout(
        Duration::from_secs(20),
        source.request(
            Method::PUT,
            &chat,
            "/authority-placement",
            json!({"device_id":target.device_id}),
        ),
    )
    .await
    .expect("adoption must not wait for unavailable media bytes");
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert_eq!(target.placement(&chat).await.device_id, target.device_id);
    assert_eq!(
        source_bulk.load(Ordering::SeqCst),
        0,
        "adoption must not fetch unavailable bytes from the old Device"
    );
    assert_eq!(
        target_bulk.load(Ordering::SeqCst),
        0,
        "adoption must not push media bytes to the new Device"
    );

    // Reading the attachment is the dependent operation that fails.
    let response = tokio::time::timeout(
        Duration::from_secs(20),
        rua_server::router::build_app(target.state.clone(), None).oneshot(
            Request::builder()
                .uri(format!("/api/chats/{chat}/media/{media_id}"))
                .body(Body::empty())
                .unwrap(),
        ),
    )
    .await
    .expect("a missing attachment must fail its own read without blocking")
    .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .unwrap();
    assert!(
        matches!(
            status,
            StatusCode::NOT_FOUND | StatusCode::SERVICE_UNAVAILABLE
        ),
        "unexpected media read status {status}: {}",
        String::from_utf8_lossy(&body)
    );
    assert_eq!(source_bulk.load(Ordering::SeqCst), 0);
    assert_eq!(target_bulk.load(Ordering::SeqCst), 0);

    // The rest of the Chat keeps working: the failure stayed local to the read.
    target
        .submit(
            &chat,
            "continue the conversation without the lost attachment",
        )
        .await;
    let header = target
        .store()
        .load_chat_header(&chat)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(header.chat_id, chat);
    source.close().await;
    target.close().await;
}

/// The on-demand read path is admitted by Chat scope: a Chat that does not own
/// the reference cannot probe another Chat's media, and bytes are never read to
/// decide. This pins the `chat_file_read_admission` reuse in `chat_media_loader`.
#[tokio::test]
async fn media_read_admission_is_scoped_to_the_chat_that_owns_the_reference() {
    let tmp = TempDir::new().unwrap();
    let rua_root = tmp.path();
    let owner = ChatAddress::new(uuid::Uuid::new_v4().to_string());
    let other = ChatAddress::new(uuid::Uuid::new_v4().to_string());
    let bytes = b"owner-only attachment";
    let media_id = uuid::Uuid::new_v4();
    let media = rua_session::chat_media::ChatMediaManifest::new(
        media_id,
        owner.chat_id().as_str(),
        "device-a",
        "text/plain".into(),
        bytes,
    )
    .unwrap();
    let owner_scope = rua_core::ChatStore::resolve(rua_root, owner.clone());
    media
        .store_copy(&owner_scope.root().join("media"), bytes)
        .unwrap();
    media
        .record_reference(&owner_scope.chat_dir(), owner.chat_id().as_str())
        .unwrap();

    assert_eq!(
        rua_server::services::chat_media::admit_chat_media_read(
            rua_root,
            &owner,
            &media_id.to_string()
        )
        .await
        .unwrap(),
        rua_security::security_module::FileReadAdmission::Allowed
    );
    assert!(
        matches!(
            rua_server::services::chat_media::admit_chat_media_read(
                rua_root,
                &other,
                &media_id.to_string()
            )
            .await,
            Err(rua_server::services::chat_media::ChatMediaError::NotFound)
        ),
        "a different Chat must not be admitted to this media reference"
    );
}
