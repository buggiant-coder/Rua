use super::handoff::Peer;
use super::*;
use rua_sync::identity::NetworkSecret;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replayed_adoption_command_returns_one_confirmed_placement() {
    let secret = NetworkSecret::generate();
    let source = Peer::new(&secret).await;
    let target = Peer::new(&secret).await;
    source.pair(&[&target]);
    target.pair(&[&source]);
    let chat = uuid::Uuid::new_v4().to_string();
    source.submit(&chat, "adopt exactly once").await;
    let old = source.placement(&chat).await;
    let manifest = load_conversation_manifest(
        source.state.chat_workspace().as_path(),
        &ChatAddress::new(&chat),
    )
    .await
    .unwrap()
    .unwrap();
    let mut command = authority_adopt_command(
        &format!("replay-adopt-{chat}"),
        &source.device_id,
        &target.device_id,
        &chat,
        manifest,
    );
    command.expected_authority_epoch = old.authority_epoch;
    let manager = source
        .state
        .sync_transfer_session_manager
        .read()
        .unwrap()
        .clone()
        .expect("source Device Session manager");

    let first = deliver_conversation_authority_adopt_via_session(
        &manager,
        &command,
        Duration::from_secs(30),
    )
    .await
    .expect("first adoption commits");
    let second = deliver_conversation_authority_adopt_via_session(
        &manager,
        &command,
        Duration::from_secs(30),
    )
    .await
    .expect("a replayed command returns the same confirmed adoption");

    assert_eq!(
        first.placement, second.placement,
        "the target must not mint a second epoch for the same command identity"
    );
    assert!(first.placement.authority_epoch > old.authority_epoch);
    assert_eq!(target.placement(&chat).await, first.placement);
    source.close().await;
    target.close().await;
}
