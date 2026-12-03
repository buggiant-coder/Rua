use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use rua_channel::core::content::{ChannelTarget, OutgoingMessage};
use rua_channel::core::queue::{QueueConsumer, UnifiedQueueManager};
use rua_channel::core::ChannelManager;
use tokio::sync::mpsc;

struct SpyChannel {
    channel_id: String,
    sent_texts: Arc<Mutex<Vec<String>>>,
}

impl SpyChannel {
    fn new(id: &str) -> (Arc<Self>, Arc<Mutex<Vec<String>>>) {
        let texts = Arc::new(Mutex::new(Vec::new()));
        let ch = Arc::new(Self {
            channel_id: id.to_string(),
            sent_texts: Arc::clone(&texts),
        });
        (ch, texts)
    }
}

#[async_trait]
impl rua_channel::core::Channel for SpyChannel {
    fn id(&self) -> &String {
        &self.channel_id
    }

    async fn start(&self, _process: Arc<dyn rua_channel::core::Process>) -> rua_core::Result<()> {
        Ok(())
    }

    async fn stop(&self) -> rua_core::Result<()> {
        Ok(())
    }

    async fn send(&self, _target: ChannelTarget, message: OutgoingMessage) -> rua_core::Result<()> {
        for content in message.content {
            if let rua_channel::core::OutgoingContentPart::Text { text } = content {
                self.sent_texts.lock().unwrap().push(text);
            }
        }
        Ok(())
    }

    fn build_request_from_native(
        &self,
        _native: serde_json::Value,
    ) -> rua_core::Result<rua_channel::core::AgentRequest> {
        Err(rua_core::RuaError::Validation {
            message: "outbound test channel".into(),
        })
    }
}

#[derive(Default)]
struct RecordingCanceller {
    called: AtomicBool,
    channel: Mutex<String>,
    session: Mutex<String>,
    cancel_result: AtomicBool,
}

#[async_trait]
impl rua_command::SessionCanceller for RecordingCanceller {
    async fn cancel_session(&self, channel_id: &str, session_id: &str) -> bool {
        self.called.store(true, Ordering::SeqCst);
        *self.channel.lock().unwrap() = channel_id.to_string();
        *self.session.lock().unwrap() = session_id.to_string();
        self.cancel_result.load(Ordering::SeqCst)
    }

    async fn active_session_count(&self) -> usize {
        usize::from(self.cancel_result.load(Ordering::SeqCst))
    }
}

struct RecordingQueueClearer;

#[async_trait]
impl rua_command::QueueClearer for RecordingQueueClearer {
    async fn clear_queue(&self, _channel_id: &str, _session_id: &str) -> usize {
        0
    }
}

struct NoopApproval;

#[async_trait]
impl rua_command::ApprovalService for NoopApproval {
    async fn approve_pending(&self, _session_id: &str) -> bool {
        false
    }

    async fn reject_pending(&self, _session_id: &str) -> bool {
        false
    }
}

struct NoopSkillsLister;

#[async_trait]
impl rua_command::SkillsLister for NoopSkillsLister {
    async fn list_skills(&self, _channel_id: &str, _locale: &str) -> String {
        String::new()
    }
}

struct NoopWorkspaceReloader;

#[async_trait]
impl rua_command::WorkspaceReloader for NoopWorkspaceReloader {
    async fn reload_all(&self) -> rua_core::Result<()> {
        Ok(())
    }
}

struct RecordingConsumer {
    tx: mpsc::UnboundedSender<(String, String, u32, serde_json::Value)>,
}

#[async_trait]
impl QueueConsumer for RecordingConsumer {
    async fn consume(
        &self,
        mut rx: mpsc::Receiver<serde_json::Value>,
        channel_id: String,
        session_id: String,
        priority: u32,
    ) {
        while let Some(payload) = rx.recv().await {
            let _ = self
                .tx
                .send((channel_id.clone(), session_id.clone(), priority, payload));
        }
    }
}

fn make_manager_with_recorder() -> (
    ChannelManager,
    mpsc::UnboundedReceiver<(String, String, u32, serde_json::Value)>,
) {
    let (tx, rx) = mpsc::unbounded_channel();
    let consumer = Arc::new(RecordingConsumer { tx });
    let qm = UnifiedQueueManager::new(consumer);
    let mgr = ChannelManager::new().with_queue_manager(qm);
    (mgr, rx)
}

async fn install_dispatcher(
    mgr: &ChannelManager,
    canceller: Arc<RecordingCanceller>,
) -> Arc<RecordingCanceller> {
    let dispatcher = Arc::new(rua_command::CommandDispatcher::new(
        rua_command::build_daemon_registry(),
        rua_command::build_control_registry(),
        rua_command::ConversationCommandRegistry::new(),
    ));
    mgr.set_command_dispatcher(
        dispatcher,
        Arc::clone(&canceller) as Arc<dyn rua_command::SessionCanceller>,
        Arc::new(NoopApproval) as Arc<dyn rua_command::ApprovalService>,
        Arc::new(RecordingQueueClearer) as Arc<dyn rua_command::QueueClearer>,
        Arc::new(NoopSkillsLister) as Arc<dyn rua_command::SkillsLister>,
        std::env::temp_dir().join("rua-channel-dispatcher"),
        std::time::Instant::now(),
        Arc::new(NoopWorkspaceReloader) as Arc<dyn rua_command::WorkspaceReloader>,
        None,
    )
    .await;
    canceller
}

fn target(session_id: &str) -> ChannelTarget {
    ChannelTarget {
        agent_id: "default".into(),
        conversation_id: session_id.into(),
        sender_id: Some("user-1".into()),
        reply_to: None,
        metadata: serde_json::json!({}),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_routes_through_command_dispatcher() {
    let (mgr, _rx) = make_manager_with_recorder();
    let canceller = Arc::new(RecordingCanceller {
        cancel_result: AtomicBool::new(true),
        ..Default::default()
    });
    install_dispatcher(&mgr, Arc::clone(&canceller)).await;

    let (channel, texts) = SpyChannel::new("dingtalk");
    mgr.register(channel).await.unwrap();
    mgr.register_session_target("s1", target("s1")).await;

    mgr.handle_incoming(
        "dingtalk".into(),
        "s1".into(),
        serde_json::json!({"text": "/stop"}),
    )
    .await
    .unwrap();

    assert!(canceller.called.load(Ordering::SeqCst));
    assert_eq!(*canceller.channel.lock().unwrap(), "dingtalk");
    assert_eq!(*canceller.session.lock().unwrap(), "s1");
    assert_eq!(texts.lock().unwrap().as_slice(), ["任务已停止"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_without_active_turn_uses_formal_no_active_message() {
    let (mgr, _rx) = make_manager_with_recorder();
    let canceller = Arc::new(RecordingCanceller::default());
    install_dispatcher(&mgr, Arc::clone(&canceller)).await;

    let (channel, texts) = SpyChannel::new("dingtalk");
    mgr.register(channel).await.unwrap();
    mgr.register_session_target("s1", target("s1")).await;

    mgr.handle_incoming(
        "dingtalk".into(),
        "s1".into(),
        serde_json::json!({"text": "/stop"}),
    )
    .await
    .unwrap();

    assert!(canceller.called.load(Ordering::SeqCst));
    assert_eq!(
        texts.lock().unwrap().as_slice(),
        ["没有正在进行的生成可停止。"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn daemon_and_status_replies_use_command_dispatcher() {
    let (mgr, _rx) = make_manager_with_recorder();
    let canceller = Arc::new(RecordingCanceller::default());
    install_dispatcher(&mgr, canceller).await;

    let (channel, texts) = SpyChannel::new("dingtalk");
    mgr.register(channel).await.unwrap();
    mgr.register_session_target("s1", target("s1")).await;

    mgr.handle_incoming(
        "dingtalk".into(),
        "s1".into(),
        serde_json::json!({"text": "/daemon version"}),
    )
    .await
    .unwrap();
    mgr.handle_incoming(
        "dingtalk".into(),
        "s1".into(),
        serde_json::json!({"text": "/status"}),
    )
    .await
    .unwrap();

    let texts = texts.lock().unwrap();
    assert_eq!(texts[0], env!("CARGO_PKG_VERSION"));
    assert!(texts[1].contains("守护进程状态"), "got: {}", texts[1]);
    assert!(texts[1].contains(&std::process::id().to_string()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn normal_message_is_queued_not_handled_as_control() {
    let (mgr, mut rx) = make_manager_with_recorder();
    let canceller = Arc::new(RecordingCanceller::default());
    install_dispatcher(&mgr, Arc::clone(&canceller)).await;

    let (channel, texts) = SpyChannel::new("dingtalk");
    mgr.register(channel).await.unwrap();
    mgr.register_session_target("s1", target("s1")).await;

    mgr.handle_incoming(
        "dingtalk".into(),
        "s1".into(),
        serde_json::json!({"text": "hello"}),
    )
    .await
    .unwrap();

    let (channel_id, session_id, priority, payload) =
        tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
            .await
            .expect("normal message should be enqueued")
            .expect("queue receiver should stay open");
    assert_eq!(channel_id, "dingtalk");
    assert_eq!(session_id, "s1");
    assert_eq!(priority, 20);
    assert_eq!(payload["text"], "hello");
    assert!(!canceller.called.load(Ordering::SeqCst));
    assert!(texts.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn control_command_without_dispatcher_has_no_legacy_fallback() {
    let (mgr, mut rx) = make_manager_with_recorder();
    let (channel, texts) = SpyChannel::new("dingtalk");
    mgr.register(channel).await.unwrap();
    mgr.register_session_target("s1", target("s1")).await;

    mgr.handle_incoming(
        "dingtalk".into(),
        "s1".into(),
        serde_json::json!({"text": "/stop"}),
    )
    .await
    .unwrap();

    assert!(texts.lock().unwrap().is_empty());
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), rx.recv())
            .await
            .is_err(),
        "control commands must not be enqueued as normal input"
    );
}
