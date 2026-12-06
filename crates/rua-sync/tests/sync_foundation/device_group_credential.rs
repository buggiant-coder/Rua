use rua_sync::device_group_credential::{
    derive_recovery_signing_key, estimate_password_entropy_bits, short_network_id,
    validate_group_name, validate_new_credential_with_salt, Argon2KdfParams, CredentialError,
    DeviceGroupMetadata, MIN_PASSWORD_ENTROPY_BITS,
};

fn fast_kdf() -> Argon2KdfParams {
    Argon2KdfParams {
        m_cost_kib: 8 * 1024,
        t_cost: 1,
        p_cost: 1,
    }
}

#[test]
fn group_name_validation_accepts_a_clean_name_and_rejects_bad_ones() {
    assert_eq!(
        validate_group_name("  Home devices  ").unwrap(),
        "Home devices"
    );
    assert!(matches!(
        validate_group_name("   "),
        Err(CredentialError::EmptyGroupName)
    ));
    assert!(matches!(
        validate_group_name(&"x".repeat(65)),
        Err(CredentialError::GroupNameTooLong { max: 64 })
    ));
    assert!(matches!(
        validate_group_name("bad\nname"),
        Err(CredentialError::GroupNameControlCharacters)
    ));
}

#[test]
fn entropy_gate_accepts_strong_and_rejects_weak_passwords() {
    let strong = "correct horse battery staple";
    let weak = "password";
    let repeated = "aaaaaaaaaaaaaaaa";

    assert!(
        estimate_password_entropy_bits(strong) >= MIN_PASSWORD_ENTROPY_BITS,
        "strong password should clear the gate"
    );
    assert!(estimate_password_entropy_bits(weak) < MIN_PASSWORD_ENTROPY_BITS);
    assert!(estimate_password_entropy_bits(repeated) < MIN_PASSWORD_ENTROPY_BITS);
    assert_eq!(estimate_password_entropy_bits(""), 0.0);
}

#[test]
fn weak_password_and_mismatch_are_rejected_with_specific_errors() {
    let weak =
        validate_new_credential_with_salt("Home", "password", "password", fast_kdf(), [1u8; 16])
            .unwrap_err();
    assert!(matches!(weak, CredentialError::PasswordTooWeak { .. }));

    let mismatch = validate_new_credential_with_salt(
        "Home",
        "correct horse battery staple",
        "correct horse battery stapl",
        fast_kdf(),
        [1u8; 16],
    )
    .unwrap_err();
    assert_eq!(mismatch, CredentialError::PasswordMismatch);
}

#[test]
fn recovery_key_derivation_is_deterministic_and_password_bound() {
    let salt = [7u8; 16];
    let first =
        derive_recovery_signing_key("correct horse battery staple", &salt, &fast_kdf()).unwrap();
    let again =
        derive_recovery_signing_key("correct horse battery staple", &salt, &fast_kdf()).unwrap();
    let wrong =
        derive_recovery_signing_key("correct horse battery stapl3", &salt, &fast_kdf()).unwrap();

    assert_eq!(first.verifying_key(), again.verifying_key());
    assert_ne!(first.verifying_key(), wrong.verifying_key());
    assert_ne!(
        first.verifying_key().as_bytes(),
        &[0u8; 32],
        "derived Recovery key must not be empty"
    );
}

#[test]
fn validated_credential_exposes_short_id_and_non_secret_metadata() {
    let salt = [3u8; 16];
    let validated = validate_new_credential_with_salt(
        "Home",
        "correct horse battery staple",
        "correct horse battery staple",
        fast_kdf(),
        salt,
    )
    .unwrap();
    let public_key = validated.recovery_public_key();
    assert_eq!(validated.short_network_id(), hex::encode(&public_key[..3]));
    assert_eq!(short_network_id(&public_key), hex::encode(&public_key[..3]));

    let metadata: DeviceGroupMetadata = validated.metadata(1234);
    let json = serde_json::to_string(&metadata).unwrap();
    assert!(!json.contains("correct horse battery staple"));
    assert!(!json.to_lowercase().contains("password"));
    assert_eq!(metadata.group_name, "Home");
    assert_eq!(metadata.kdf_salt_hex, hex::encode(salt));
    assert_eq!(metadata.created_at_ms, 1234);
    assert_eq!(
        metadata.salt_bytes().unwrap(),
        salt.to_vec(),
        "salt must round-trip as bytes"
    );
}

#[test]
fn default_kdf_matches_the_adr_parameters() {
    let params = Argon2KdfParams::default();
    assert_eq!(params.m_cost_kib, 256 * 1024);
    assert_eq!(params.t_cost, 3);
    assert_eq!(params.p_cost, 1);
    params.validate().unwrap();
}
