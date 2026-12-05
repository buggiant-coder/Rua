use super::handoff::Peer;
use super::*;
use rua_sync::identity::NetworkSecret;
use serde_json::{json, Value};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn return_adoption_preserves_the_new_writer_configuration_and_history() {
    let secret = NetworkSecret::generate();
    let source = Peer::new(&secret).await;
    let target = Peer::new(&secret).await;
    source.pair(&[&target]);
    target.pair(&[&source]);
    let chat = uuid::Uuid::new_v4().to_string();
    source.submit(&chat, "original writer").await;
    let original_placement = source.placement(&chat).await;

    let (status, adopted) = source
        .request(
            Method::PUT,
            &chat,
            "/authority-placement",
            json!({"device_id":target.device_id}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{adopted}");
    let new_placement = target.placement(&chat).await;
    assert_eq!(new_placement.device_id, target.device_id);
    assert!(new_placement.authority_epoch > original_placement.authority_epoch);

    // A legitimate explicit Chat update on the new writer must survive the
    // return adoption instead of being replaced by the old writer's snapshot.
    let mut security = target
        .state
        .security
        .config_store()
        .load("default")
        .unwrap();
    security.tool_guard.approval_mode = "ask_first".into();
    target
        .state
        .security
        .save_and_invalidate("default", &security)
        .unwrap();
    let (status, latest) = target
        .request(Method::PUT, &chat, "/configuration", Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK, "{latest}");
    assert_eq!(
        latest["security_config"]["tool_guard"]["approval_mode"],
        "ask_first"
    );
    target.submit(&chat, "new writer turn").await;

    let (status, returned) = target
        .request(
            Method::PUT,
            &chat,
            "/authority-placement",
            json!({"device_id":source.device_id}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{returned}");
    assert_eq!(
        returned["meta"]["authority_placement"]["device_id"],
        source.device_id
    );
    assert_eq!(source.placement(&chat).await.device_id, source.device_id);

    let replicated = source
        .store()
        .load_chat_header(&chat)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        replicated.extra["hook_configuration"]["security_config"]["tool_guard"]["approval_mode"],
        "ask_first",
        "the returning writer adopts the new writer's configuration"
    );
    let turns = source
        .store()
        .read_turn_range(&chat, 1, usize::MAX)
        .await
        .unwrap();
    assert_eq!(turns.len(), 2, "both writers' Turns survive the round trip");
    source.submit(&chat, "after the return adoption").await;
    assert_eq!(
        source
            .store()
            .read_turn_range(&chat, 1, usize::MAX)
            .await
            .unwrap()
            .len(),
        3
    );
    source.close().await;
    target.close().await;
}
