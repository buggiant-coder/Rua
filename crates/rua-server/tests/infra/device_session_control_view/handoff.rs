use super::*;
use rua_sync::endpoint::SyncNode;
use rua_sync::identity::NetworkSecret;
use serde_json::{json, Value};

pub(super) struct PersistingCaptureRuntime(pub(super) CapturingAgentRuntime);

#[async_trait]
impl AgentRuntime for PersistingCaptureRuntime {
    async fn stream(
        &self,
        req: AgentRequest,
    ) -> rua_core::Result<Pin<Box<dyn futures::Stream<Item = Result<RuntimeEvent, RuaError>> + Send>>>
    {
        // The capture-only runtime emits no durable output. Give this fixture a
        // real completed Turn so handoff checks the production history boundary.
        let store = WorkspaceSessionStore::new(req.conversation_store_dir().unwrap());
        let turn_id = req.metadata["turn_id"].as_str().unwrap();
        rua_session::TurnWriter::new(&store, req.session_id.as_str(), turn_id)
            .append_output(
                vec![rua_session::NewConversationMessage {
                    message_id: uuid::Uuid::new_v4().to_string(),
                    role: "assistant".into(),
                    created_at: chrono::Utc::now().to_rfc3339(),
                    status: "completed".into(),
                    content: json!([{ "type": "text", "text": "fixture response" }]),
                    provider: None,
                    tool: None,
                    metadata: Default::default(),
                }],
                false,
                None,
            )
            .await?;
        self.0.stream(req).await
    }

    async fn cancel(&self, session_id: &rua_core::id::SessionId) -> rua_core::Result<()> {
        self.0.cancel(session_id).await
    }

    async fn warmup(&self, context: RuntimeWarmupContext) -> rua_core::Result<()> {
        self.0.warmup(context).await
    }

    async fn shutdown(&self) -> rua_core::Result<()> {
        self.0.shutdown().await
    }
}

pub(super) struct Peer {
    _dir: TempDir,
    pub(super) state: AppState,
    pub(super) captured: CapturingAgentRuntime,
    pub(super) device_id: String,
    pub(super) addr: iroh::EndpointAddr,
}

impl Peer {
    pub(super) async fn new(secret: &NetworkSecret) -> Self {
        Self::new_with_handler(secret, |handler| handler).await
    }

    pub(super) async fn new_with_handler(
        secret: &NetworkSecret,
        wrap: impl FnOnce(Arc<DeviceCommandHandler>) -> Arc<dyn DeviceSessionCommandHandler>,
    ) -> Self {
        let dir = TempDir::new().unwrap();
        let state = test_state(dir.path().to_path_buf());
        // Install one paired runtime explicitly. A secret present during
        // AppState construction would eagerly bind a second docs store.
        secret.save(&dir.path().join("sync")).unwrap();
        *state.sync_network_secret.write().unwrap() =
            Some(Arc::new(NetworkSecret::from_bytes(&secret.to_bytes())));
        let device = state.sync_device.read().unwrap().clone().unwrap();
        let device_id = hex::encode(device.device_id_short());
        let captured = CapturingAgentRuntime::default();
        state
            .registry
            .get_or_create("default")
            .await
            .unwrap()
            .set_react_runtime(Arc::new(PersistingCaptureRuntime(captured.clone())))
            .await;
        seed_fixture_provider(&state, vec![fixture_provider_model("available")]).await;
        let node = SyncNode::bind_with_command_handler(
            &dir.path().join("sync"),
            secret.namespace_secret(),
            &device,
            None,
            wrap(state.device_command_handler().unwrap()),
        )
        .await
        .unwrap();
        let mut addr = iroh::EndpointAddr::new(node.endpoint().id());
        for socket in node.endpoint().bound_sockets() {
            let socket = match socket {
                std::net::SocketAddr::V4(socket) if socket.ip().is_unspecified() => {
                    (std::net::Ipv4Addr::LOCALHOST, socket.port()).into()
                }
                std::net::SocketAddr::V6(socket) if socket.ip().is_unspecified() => {
                    (std::net::Ipv6Addr::LOCALHOST, socket.port()).into()
                }
                socket => socket,
            };
            addr.addrs.insert(iroh::TransportAddr::Ip(socket));
        }
        state.sync_enabled.store(true, Ordering::SeqCst);
        state.install_sync_node(node.clone()).await;
        Self {
            _dir: dir,
            state,
            captured,
            device_id,
            addr,
        }
    }

    pub(super) fn pair(&self, peers: &[&Peer]) {
        let devices = peers
            .iter()
            .map(|peer| {
                let public_key = *peer.addr.id.as_bytes();
                let mut device_id = [0; 8];
                device_id.copy_from_slice(&public_key[..8]);
                DeviceEntry {
                    device_id,
                    public_key,
                    label: peer.device_id.clone(),
                    friendly_name: peer.device_id.clone(),
                    added_at_ms: 1,
                    last_seen_ms: 1,
                    direct_addrs: direct_addrs(&peer.addr),
                }
            })
            .collect();
        rua_sync::control_store::SyncControlStore::from_data_dir(&self.state.rua_root)
            .write_device_list(&DeviceList {
                devices,
                ..Default::default()
            })
            .unwrap();
    }

    pub(super) fn store(&self) -> WorkspaceSessionStore {
        WorkspaceSessionStore::new(self.state.chat_workspace().as_path())
    }

    pub(super) async fn request(
        &self,
        method: Method,
        chat: &str,
        suffix: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let response = tokio::time::timeout(
            Duration::from_secs(110),
            rua_server::router::build_app(self.state.clone(), None).oneshot(
                Request::builder()
                    .method(method)
                    .uri(format!("/api/chats/{chat}{suffix}"))
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&body).unwrap()))
                    .unwrap(),
            ),
        )
        .await
        .expect("bounded handoff HTTP response")
        .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).expect("JSON response"),
        )
    }

    pub(super) async fn submit(&self, chat: &str, text: &str) {
        let (status,body) = self.request(Method::POST,chat,"/console/submit",json!({
            "message":text,"agent_id":"default","submission_id":uuid::Uuid::new_v4().to_string(),
            "execution_directory":{"device_id":self.device_id},
            "model":{"provider_id":"fixture","model":"available"},
        })).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["accepted"], true, "{body}");
        self.idle(chat).await;
    }

    pub(super) async fn idle(&self, chat: &str) {
        let result = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let turns = self
                    .store()
                    .read_turn_range(chat, 1, usize::MAX)
                    .await
                    .unwrap();
                if !turns.is_empty()
                    && turns.iter().all(|t| t.lifecycle.status == "completed")
                    && self
                        .state
                        .conversation_authority
                        .active_turn(&ChatAddress::new(chat))
                        .await
                        .is_none()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(
            result.is_ok(),
            "Chat {chat} did not become idle; turns={:?}, active={:?}, captured={}",
            self.store()
                .read_turn_range(chat, 1, usize::MAX)
                .await
                .unwrap(),
            self.state
                .conversation_authority
                .active_turn(&ChatAddress::new(chat))
                .await,
            self.captured.requests.lock().await.len()
        );
    }

    pub(super) async fn synchronize(&self, source: &Peer) {
        let (result_tx, result_rx) = tokio::sync::oneshot::channel();
        self.state
            .remote_history_sync_tx
            .send(ConversationHistorySyncRequest {
                source_device_id: source.device_id.clone(),
                result_tx,
            })
            .unwrap();
        let result = tokio::time::timeout(Duration::from_secs(35), result_rx)
            .await
            .unwrap()
            .unwrap();
        assert!(
            result.is_ok(),
            "synchronize {} from {}: {result:?}; target inbox={:?}; source inbox={:?}",
            self.device_id,
            source.device_id,
            self.state.inbound_inbox.diagnostics(8),
            source.state.inbound_inbox.diagnostics(8),
        );
    }

    pub(super) async fn placement(&self, chat: &str) -> ConversationAuthorityPlacement {
        rua_server::services::conversation_authority_target::load_optional_chat_authority_placement(
            self.state.chat_workspace().as_path(),
            chat,
        )
        .await
        .unwrap()
        .unwrap()
    }

    pub(super) async fn close(&self) {
        self.state.clear_sync_node().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cooperative_handoff_uses_target_directory_and_keeps_work_files_at_the_source() {
    let secret = NetworkSecret::generate();
    let source = Peer::new(&secret).await;
    let target = Peer::new(&secret).await;
    source.pair(&[&target]);
    target.pair(&[&source]);
    let chat = uuid::Uuid::new_v4().to_string();
    source.submit(&chat, "before handoff").await;
    let wake = source
        .store()
        .set_collaboration_wake_suppressed(&chat, true)
        .await
        .unwrap();
    assert!(wake.suppressed);
    assert!(wake.stopped_at.is_some());
    let old = source.placement(&chat).await;
    let header = source
        .store()
        .load_chat_header(&chat)
        .await
        .unwrap()
        .unwrap();
    let source_directory = PathBuf::from(
        header.extra["execution_directory"]["path"]
            .as_str()
            .unwrap(),
    );
    std::fs::write(
        source_directory.join("keep-source.txt"),
        b"work bytes stay here",
    )
    .unwrap();
    let media_id = uuid::Uuid::new_v4();
    let media = rua_session::chat_media::ChatMediaManifest::new(
        media_id,
        &chat,
        &source.device_id,
        "image/png".into(),
        b"original photo bytes",
    )
    .unwrap();
    let source_media = source.state.chat_workspace().as_path().join("media");
    std::fs::create_dir_all(&source_media).unwrap();
    media
        .store_copy(&source_media, b"original photo bytes")
        .unwrap();
    media
        .record_reference(&source.store().chat_dir(&chat), &chat)
        .unwrap();
    let target_directory = target.state.rua_root.join("photos");
    std::fs::create_dir(&target_directory).unwrap();
    std::fs::write(target_directory.join("keep-target.txt"), b"existing target").unwrap();
    let before = load_conversation_manifest(
        source.state.chat_workspace().as_path(),
        &ChatAddress::new(&chat),
    )
    .await
    .unwrap()
    .unwrap();
    let (status, body) = source
        .request(
            Method::PUT,
            &chat,
            "/authority-placement",
            json!({
                "device_id":target.device_id,"path":target_directory,
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let new = target.placement(&chat).await;
    assert_eq!(new.device_id, target.device_id);
    assert!(new.authority_epoch > old.authority_epoch);
    assert_eq!(source.placement(&chat).await, new);
    assert_eq!(
        PathBuf::from(
            body["meta"]["execution_directory"]["path"]
                .as_str()
                .unwrap()
        )
        .canonicalize()
        .unwrap(),
        target_directory.canonicalize().unwrap()
    );
    assert_eq!(body["meta"]["execution_directory"]["managed"], false);
    let after = load_conversation_manifest(
        target.state.chat_workspace().as_path(),
        &ChatAddress::new(&chat),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(after.compare(&before).matches, "history is preserved");
    assert!(!target_directory.join("keep-source.txt").exists());
    assert!(
        !target
            .state
            .chat_workspace()
            .as_path()
            .join("media")
            .join(media_id.to_string())
            .exists(),
        "handoff does not copy attachment bytes"
    );
    media.verify_copy(&source_media).unwrap();
    let target_media = rua_session::chat_media::ChatMediaManifest::load_reference(
        &target.store().chat_dir(&chat),
        media_id,
    )
    .unwrap()
    .expect("the original media source reference is preserved");
    assert_eq!(target_media.device_ids, media.device_ids);
    assert_eq!(
        std::fs::read(source_directory.join("keep-source.txt")).unwrap(),
        b"work bytes stay here"
    );
    assert_eq!(
        std::fs::read(target_directory.join("keep-target.txt")).unwrap(),
        b"existing target"
    );
    assert_eq!(
        target
            .store()
            .load_collaboration_wake_state(&chat)
            .await
            .unwrap(),
        wake,
        "handoff preserves the original background suppression and stop time"
    );
    target.submit(&chat, "after handoff").await;
    assert!(
        !target
            .store()
            .load_collaboration_wake_state(&chat)
            .await
            .unwrap()
            .suppressed
    );
    assert_eq!(source.captured.requests.lock().await.len(), 1);
    assert_eq!(target.captured.requests.lock().await.len(), 1);
    let (status, body) = target
        .request(
            Method::PUT,
            &chat,
            "/authority-placement",
            json!({
                "device_id":source.device_id,
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["meta"]["execution_directory"]["managed"], true);
    assert_eq!(
        body["meta"]["execution_directory"]["path"],
        source_directory.to_str().unwrap()
    );
    assert_eq!(
        std::fs::read(source_directory.join("keep-source.txt")).unwrap(),
        b"work bytes stay here"
    );
    source.close().await;
    target.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_handoff_directory_restores_the_original_authority_admission() {
    let secret = NetworkSecret::generate();
    let source = Peer::new(&secret).await;
    let target = Peer::new(&secret).await;
    source.pair(&[&target]);
    target.pair(&[&source]);
    let chat = uuid::Uuid::new_v4().to_string();
    source.submit(&chat, "before invalid directory").await;
    let old = source.placement(&chat).await;
    let file = target.state.rua_root.join("not-a-directory");
    std::fs::write(&file, b"unchanged target file").unwrap();
    let (status, body) = source
        .request(
            Method::PUT,
            &chat,
            "/authority-placement",
            json!({
                "device_id":target.device_id,"path":file,
            }),
        )
        .await;
    assert_ne!(status, StatusCode::OK, "{body}");
    assert!(
        body["detail"].as_str().unwrap().contains("directory"),
        "{body}"
    );
    assert_eq!(source.placement(&chat).await, old);
    assert_eq!(target.placement(&chat).await, old);
    assert_eq!(std::fs::read(&file).unwrap(), b"unchanged target file");
    source.submit(&chat, "source is still writable").await;
    assert_eq!(source.captured.requests.lock().await.len(), 2);
    assert!(target.captured.requests.lock().await.is_empty());
    source.close().await;
    target.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn offline_old_authority_is_converged_from_the_target_replica() {
    let secret = NetworkSecret::generate();
    let source = Peer::new(&secret).await;
    let target = Peer::new(&secret).await;
    source.pair(&[&target]);
    target.pair(&[&source]);
    let chat = uuid::Uuid::new_v4().to_string();
    source.submit(&chat, "source will go offline").await;
    target.synchronize(&source).await;
    let old = target.placement(&chat).await;
    let before = load_conversation_manifest(
        target.state.chat_workspace().as_path(),
        &ChatAddress::new(&chat),
    )
    .await
    .unwrap()
    .unwrap();
    source.close().await;

    // The old Authority can never answer again. The selected target must adopt
    // from the validated replica it already holds instead of waiting for it.
    let (status, body) = target
        .request(
            Method::PUT,
            &chat,
            "/authority-placement",
            json!({
                "device_id":target.device_id,
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let adopted = target.placement(&chat).await;
    assert_eq!(adopted.device_id, target.device_id);
    assert!(
        adopted.authority_epoch > old.authority_epoch,
        "offline adoption mints a newer epoch locally"
    );
    let after = load_conversation_manifest(
        target.state.chat_workspace().as_path(),
        &ChatAddress::new(&chat),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        after.compare(&before).matches,
        "offline adoption preserves the committed replica history"
    );

    target
        .submit(&chat, "the new target owns the next Turn")
        .await;
    assert_eq!(target.captured.requests.lock().await.len(), 1);
    assert_eq!(
        source.captured.requests.lock().await.len(),
        1,
        "the unreachable old Authority never executes another Turn"
    );

    // The old epoch is fenced: a controller still holding it cannot write.
    let (status, body) = target
        .request(
            Method::POST,
            &chat,
            "/console/submit",
            json!({
                "message":"stale writer",
                "agent_id":"default",
                "submission_id":uuid::Uuid::new_v4().to_string(),
                "execution_directory":{"device_id":target.device_id},
                "expected_authority_epoch":old.authority_epoch.to_string(),
                "model":{"provider_id":"fixture","model":"available"},
            }),
        )
        .await;
    assert_ne!(status, StatusCode::OK, "{body}");
    assert_eq!(target.placement(&chat).await, adopted);
    target.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn offline_adoption_converges_a_stalled_intent_and_interrupts_a_stale_turn() {
    let secret = NetworkSecret::generate();
    let source = Peer::new(&secret).await;
    let target = Peer::new(&secret).await;
    source.pair(&[&target]);
    target.pair(&[&source]);
    let chat = uuid::Uuid::new_v4().to_string();
    source
        .submit(&chat, "source will leave a running Turn")
        .await;
    target.synchronize(&source).await;
    let old = target.placement(&chat).await;
    let store = target.store();
    let stale_started_at = (chrono::Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
    store
        .append_conversation_turn(
            &chat,
            rua_session::NewConversationTurn {
                turn_id: "detached-turn".into(),
                lifecycle: rua_session::TurnLifecycle {
                    user_submitted_at: stale_started_at.clone(),
                    assistant_started_at: Some(stale_started_at.clone()),
                    assistant_completed_at: None,
                    status: "in_progress".into(),
                },
                selected_variant_id: None,
                messages: vec![rua_session::NewConversationMessage {
                    message_id: "detached-user".into(),
                    role: "user".into(),
                    created_at: stale_started_at,
                    status: "completed".into(),
                    content: json!([{ "type": "text", "text": "partial work" }]),
                    provider: None,
                    tool: None,
                    metadata: Default::default(),
                }],
            },
        )
        .await
        .unwrap();
    // A handoff intent that stopped advancing on the target. The old peer owns
    // the only other copy of the journal and will never advance it.
    std::fs::write(
        store.chat_dir(&chat).join("local_handoff.json"),
        serde_json::to_vec(&json!({
            "handoff_id":"stalled-offline",
            "chat_id":chat,
            "old_placement":serde_json::to_value(&old).unwrap(),
            "new_placement":serde_json::to_value(
                rua_server::services::conversation_authority_placement::ConversationAuthorityPlacement {
                    device_id: target.device_id.clone(),
                    authority_epoch: rua_server::services::conversation_authority_placement::ConversationAuthorityEpoch::next_for_device(&target.device_id, Some(old.authority_epoch)),
                    base_manifest_hash: old.base_manifest_hash.clone(),
                }).unwrap(),
            "requirements":{},
            "phase":"prepared",
            "last_transition_at":"2020-01-01T00:00:00Z",
        }))
        .unwrap(),
    )
    .unwrap();
    source.close().await;

    let (status, body) = target
        .request(
            Method::PUT,
            &chat,
            "/authority-placement",
            json!({"device_id":target.device_id}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(target.placement(&chat).await.device_id, target.device_id);

    let turn = store
        .read_turn_range(&chat, 1, usize::MAX)
        .await
        .unwrap()
        .into_iter()
        .find(|turn| turn.turn_id == "detached-turn")
        .expect("detached Turn survives adoption");
    assert_eq!(
        turn.lifecycle.status, "interrupted",
        "a Turn whose writer is gone converges to interrupted"
    );
    let messages = store
        .read_turn_messages(&chat, "detached-turn")
        .await
        .unwrap();
    assert!(
        messages.iter().any(|message| message
            .metadata
            .get("runtime_note")
            .is_some_and(|note| note.to_string().contains("authority_adoption"))),
        "the interrupted Turn carries a visible reason"
    );
    let handoff = store.load_chat_handoff(&chat).await.unwrap().unwrap();
    assert_eq!(
        handoff.phase,
        rua_session::chat_handoff::ChatHandoffPhase::Aborted
    );
    assert_eq!(
        handoff.extra["converged_reason"],
        json!("superseded_by_authority_move"),
        "the stalled intent no longer fences the adopted target"
    );
    let (status, body) = target
        .request(
            Method::POST,
            &chat,
            "/console/submit",
            json!({
                "message":"after offline convergence",
                "agent_id":"default",
                "submission_id":uuid::Uuid::new_v4().to_string(),
                "execution_directory":{"device_id":target.device_id},
                "model":{"provider_id":"fixture","model":"available"},
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["accepted"], true, "{body}");
    target.close().await;
}

pub(super) struct HeldTaskRunner;

#[async_trait]
impl rua_task::TaskRunner for HeldTaskRunner {
    fn kind(&self) -> rua_task::TaskRunnerKind {
        rua_task::TaskRunnerKind::Tool
    }

    async fn run(
        &self,
        request: rua_task::TaskRunRequest,
    ) -> Result<rua_task::TaskRunOutput, rua_task::TaskRunnerError> {
        request.cancel.cancelled().await;
        Ok(rua_task::TaskRunOutput::cancelled())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn offline_task_device_does_not_block_cooperative_handoff_between_the_other_two_devices() {
    let secret = NetworkSecret::generate();
    let source = Peer::new(&secret).await;
    let executor = Peer::new(&secret).await;
    let target = Peer::new(&secret).await;
    source.pair(&[&executor, &target]);
    executor.pair(&[&source, &target]);
    target.pair(&[&source, &executor]);
    let chat = uuid::Uuid::new_v4().to_string();
    source.submit(&chat, "own a remote background Task").await;
    executor.synchronize(&source).await;
    let cwd = executor.state.rua_root.canonicalize().unwrap();
    let owner = rua_task::TaskOwner::new(chat.clone());
    executor
        .state
        .task_runtime
        .register_runner(Arc::new(HeldTaskRunner));
    let task_id = executor
        .state
        .task_runtime
        .create(
            rua_task::TaskSpec {
                owner: owner.clone(),
                instruction: "remain alive while the network is offline".into(),
                runner: rua_task::TaskRunnerSpec::Tool {
                    tool_name: "bash".into(),
                    arguments: json!({
                        "command":"fixture held runner", "device_id":executor.device_id, "cwd":cwd,
                    }),
                },
                context_refs: vec![],
                depends_on: vec![],
                origin: Default::default(),
            },
            rua_task::TaskAttemptAuthorization::new("default").unwrap(),
        )
        .await
        .unwrap();
    let record = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let record = executor
                .state
                .task_runtime
                .get(&owner, &task_id)
                .await
                .unwrap();
            if record.state == rua_task::TaskState::Running {
                break record;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    rua_server::services::chat_task::capture_task_reference(
        &executor.state.rua_root,
        &executor.device_id,
        &record,
    )
    .unwrap();
    let publication = rua_server::sync_publication::publish_sync_fact(
        &executor.state,
        rua_server::sync_publication::SyncPublicationFact::StableConversationState {
            scope_root: executor.state.chat_workspace().as_path().to_path_buf(),
            address: ChatAddress::new(&chat),
        },
    )
    .await;
    assert!(publication.errors.is_empty(), "{:?}", publication.errors);
    source.synchronize(&executor).await;
    let reference =
        rua_session::task_refs::ChatTaskRef::load(&source.store().chat_dir(&chat), &chat, &task_id)
            .unwrap()
            .expect("source received the actual execution Device evidence through normal sync");
    assert_eq!(
        reference
            .last_target_evidence
            .as_ref()
            .unwrap()
            .record
            .state,
        rua_task::TaskState::Running
    );
    executor.close().await;
    let (status, body) = source
        .request(
            Method::PUT,
            &chat,
            "/authority-placement",
            json!({"device_id":target.device_id}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let moved =
        rua_session::task_refs::ChatTaskRef::load(&target.store().chat_dir(&chat), &chat, &task_id)
            .unwrap()
            .unwrap();
    assert_eq!(moved.execution, reference.execution);
    assert_eq!(
        moved
            .last_target_evidence
            .as_ref()
            .unwrap()
            .record
            .attempt_no,
        1
    );
    assert_eq!(
        moved.last_target_evidence.as_ref().unwrap().record.state,
        rua_task::TaskState::Running
    );
    let (status, list) = target
        .request(Method::GET, &chat, "/tasks", Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let listed = list
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["task_id"] == task_id)
        .unwrap();
    assert_eq!(listed["availability"], "unknown");
    assert_eq!(listed["state"], "running");
    assert_eq!(
        executor
            .state
            .task_runtime
            .get(&owner, &task_id)
            .await
            .unwrap()
            .state,
        rua_task::TaskState::Running
    );
    executor
        .state
        .task_runtime
        .cancel(&owner, &task_id)
        .await
        .unwrap();
    source.close().await;
    target.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn target_model_unavailability_rejects_adoption_without_moving_placement() {
    let secret = NetworkSecret::generate();
    let source = Peer::new(&secret).await;
    let target = Peer::new(&secret).await;
    source.pair(&[&target]);
    target.pair(&[&source]);
    let chat = uuid::Uuid::new_v4().to_string();
    source
        .submit(&chat, "the selected model is available here")
        .await;
    let old = source.placement(&chat).await;
    // Withdraw the configuration that every execution resolves from, so the
    // selected target cannot run this Chat's model.
    let withdrawn = target
        .state
        .provider_cells
        .cell("fixture")
        .read()
        .await
        .unwrap()
        .expect("fixture provider is seeded");
    target
        .state
        .provider_cells
        .cell("fixture")
        .delete()
        .await
        .unwrap();
    let (status, body) = source
        .request(
            Method::PUT,
            &chat,
            "/authority-placement",
            json!({"device_id":target.device_id}),
        )
        .await;
    assert_ne!(status, StatusCode::OK, "{body}");
    assert!(
        body["detail"].as_str().unwrap().contains("provider"),
        "{body}"
    );
    assert_eq!(
        source.placement(&chat).await,
        old,
        "a rejected adoption never releases the current Authority"
    );
    let target_placement =
        rua_server::services::conversation_authority_target::load_optional_chat_authority_placement(
            target.state.chat_workspace().as_path(),
            &chat,
        )
        .await
        .unwrap();
    assert!(
        target_placement
            .as_ref()
            .is_none_or(|placement| placement.device_id != target.device_id),
        "a rejected adoption never names the selected target as Authority: {target_placement:?}"
    );
    target
        .state
        .provider_cells
        .cell("fixture")
        .write(withdrawn)
        .await
        .unwrap();
    source
        .submit(&chat, "source can continue after target failure")
        .await;
    assert_eq!(source.captured.requests.lock().await.len(), 2);
    assert!(target.captured.requests.lock().await.is_empty());
    source.close().await;
    target.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_target_adopts_through_the_same_target_owned_path() {
    let secret = NetworkSecret::generate();
    let source = Peer::new(&secret).await;
    let target = Peer::new(&secret).await;
    source.pair(&[&target]);
    target.pair(&[&source]);
    let chat = uuid::Uuid::new_v4().to_string();
    source.submit(&chat, "adopt onto this controller").await;
    target.synchronize(&source).await;
    let old = target.placement(&chat).await;
    assert_eq!(old.device_id, source.device_id);
    let before = load_conversation_manifest(
        source.state.chat_workspace().as_path(),
        &ChatAddress::new(&chat),
    )
    .await
    .unwrap()
    .unwrap();

    // The controller is also the selected target; it must run the same
    // target-owned adoption function the Device Command handler runs remotely.
    let (status, body) = target
        .request(
            Method::PUT,
            &chat,
            "/authority-placement",
            json!({"device_id":target.device_id}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let adopted = target.placement(&chat).await;
    assert_eq!(adopted.device_id, target.device_id);
    assert!(adopted.authority_epoch > old.authority_epoch);
    let after = load_conversation_manifest(
        target.state.chat_workspace().as_path(),
        &ChatAddress::new(&chat),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(after.compare(&before).matches, "history is preserved");

    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if source.placement(&chat).await == adopted {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the previous Authority observes the supersession");
    target.submit(&chat, "next Turn on the local target").await;
    assert_eq!(target.captured.requests.lock().await.len(), 1);
    assert_eq!(source.captured.requests.lock().await.len(), 1);
    source.close().await;
    target.close().await;
}
