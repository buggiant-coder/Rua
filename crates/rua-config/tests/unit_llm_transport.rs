use std::time::Duration;

use rua_config::types::{LlmTransportConfig, RootConfig};

#[test]
fn llm_transport_defaults_are_finite_and_round_trip_unknown_fields() {
    let config: RootConfig = serde_json::from_value(serde_json::json!({
        "llm_transport": {
            "first_response_timeout_secs": 5,
            "future_limit": 17
        }
    }))
    .unwrap();

    assert_eq!(config.llm_transport.connect_timeout_secs, 10);
    assert_eq!(config.llm_transport.first_response_timeout_secs, 5);
    assert_eq!(config.llm_transport.non_stream_timeout_secs, 120);
    assert_eq!(config.llm_transport.extra["future_limit"], 17);
    assert_eq!(
        config.llm_transport.connect_timeout(),
        Some(Duration::from_secs(10))
    );

    let round_trip = serde_json::to_value(config).unwrap();
    assert_eq!(round_trip["llm_transport"]["future_limit"], 17);
}

#[test]
fn missing_llm_transport_uses_documented_defaults() {
    let config: RootConfig = serde_json::from_value(serde_json::json!({})).unwrap();

    assert_eq!(config.llm_transport.connect_timeout_secs, 10);
    assert_eq!(config.llm_transport.first_response_timeout_secs, 120);
    assert_eq!(config.llm_transport.non_stream_timeout_secs, 120);
}

#[test]
fn null_llm_transport_uses_defaults() {
    let config: RootConfig =
        serde_json::from_value(serde_json::json!({"llm_transport": null})).unwrap();

    assert_eq!(
        config.llm_transport.connect_timeout(),
        Some(Duration::from_secs(10))
    );
}

#[test]
fn zero_explicitly_disables_optional_deadlines() {
    let config: LlmTransportConfig = serde_json::from_value(serde_json::json!({
        "connect_timeout_secs": 0,
        "first_response_timeout_secs": 0,
        "non_stream_timeout_secs": 0
    }))
    .unwrap();

    assert_eq!(config.connect_timeout(), None);
    assert_eq!(config.first_response_timeout(), None);
    assert_eq!(config.non_stream_timeout(), None);
}
