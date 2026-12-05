//! An Authority-adoption receipt is evidence only for the command it answers.
//!
//! The receipt must carry the Epoch the target minted above the Epoch the
//! controller observed. A replayed or late receipt for an older Epoch is not a
//! confirmation and must leave the caller in the "outcome unknown" state.

use std::collections::BTreeMap;

use rua_core::ChatAddress;
use rua_server::services::conversation_authority_placement::{
    ConversationAuthorityEpoch, ConversationAuthorityPlacement,
};
use rua_server::services::conversation_manifest::ConversationManifest;
use rua_server::services::device_command_bus::{
    validate_conversation_authority_adopt_receipt, ConversationAuthorityAdoptDeviceCommand,
    ConversationAuthorityAdoptDeviceResponse, DeviceCommandDeliveryError,
};

const CHAT_ID: &str = "chat-adopt-receipt";

fn epoch(sequence: u64) -> ConversationAuthorityEpoch {
    ConversationAuthorityEpoch::from_parts(sequence, 0, [0; 8])
}

fn placement(device_id: &str, sequence: u64) -> ConversationAuthorityPlacement {
    ConversationAuthorityPlacement {
        device_id: device_id.to_string(),
        authority_epoch: epoch(sequence),
        base_manifest_hash: "manifest-hash".to_string(),
    }
}

fn command(expected_sequence: u64) -> ConversationAuthorityAdoptDeviceCommand {
    ConversationAuthorityAdoptDeviceCommand {
        command_id: "adopt-command-1".to_string(),
        agent_id: "default".to_string(),
        address: ChatAddress::new(CHAT_ID),
        source_device_id: "device-source".to_string(),
        authority_source_device_id: "device-source".to_string(),
        target_device_id: "device-target".to_string(),
        expected_authority_epoch: epoch(expected_sequence),
        required_manifest: ConversationManifest {
            address: ChatAddress::new(CHAT_ID),
            latest_turn: 0,
            latest_sequence: 0,
            turn_count: 0,
            message_count: 0,
            latest_turn_id: None,
            latest_message_id: None,
            latest_turn_status: None,
            extra: BTreeMap::new(),
        },
        selection: rua_core::ExecutionDirectorySelection {
            device_id: "device-target".to_string(),
            path: None,
            extra: Default::default(),
        },
        settings: serde_json::Value::Null,
        settings_published: false,
        offline: false,
    }
}

fn receipt(
    command: &ConversationAuthorityAdoptDeviceCommand,
    device_id: &str,
    sequence: u64,
) -> ConversationAuthorityAdoptDeviceResponse {
    ConversationAuthorityAdoptDeviceResponse {
        command_id: command.command_id.clone(),
        target_device_id: command.target_device_id.clone(),
        address: command.address.clone(),
        placement: placement(device_id, sequence),
        chat: None,
    }
}

fn unconfirmed_reason(error: DeviceCommandDeliveryError) -> String {
    match error {
        DeviceCommandDeliveryError::OutcomeUnconfirmed(detail) => detail,
        other => panic!("expected an unconfirmed outcome, got {other:?}"),
    }
}

#[test]
fn accepts_a_receipt_that_advances_the_epoch_on_the_selected_target() {
    let command = command(1);
    validate_conversation_authority_adopt_receipt(&command, &receipt(&command, "device-target", 2))
        .expect("a newer Epoch on the selected target confirms the adoption");
}

#[test]
fn rejects_a_replayed_receipt_for_an_older_epoch() {
    let command = command(5);
    let error = validate_conversation_authority_adopt_receipt(
        &command,
        &receipt(&command, "device-target", 4),
    )
    .expect_err("an older Epoch cannot confirm this adoption");
    assert!(unconfirmed_reason(error).contains("did not confirm"));
}

#[test]
fn rejects_a_receipt_that_landed_on_another_device() {
    let command = command(1);
    let error = validate_conversation_authority_adopt_receipt(
        &command,
        &receipt(&command, "device-other", 2),
    )
    .expect_err("a receipt from another Device is not evidence for this adoption");
    assert!(unconfirmed_reason(error).contains("device-other"));
}
