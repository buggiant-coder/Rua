//! Device group credential: the user-facing group name and password.
//!
//! The password is never persisted. It is stretched on demand with Argon2id to
//! recover the Ed25519 Recovery signing key used to sign epoch manifests. Only
//! the non-secret outputs (salt, KDF parameters, Recovery public key, short
//! network id) are written to disk.

use std::collections::BTreeSet;

use ed25519_dalek::SigningKey;
use rand::RngCore;
use serde::{Deserialize, Serialize};

/// Reject passwords below roughly 50 bits of estimated entropy.
pub const MIN_PASSWORD_ENTROPY_BITS: f64 = 50.0;

/// Argon2id salt length in bytes.
pub const KDF_SALT_LEN: usize = 16;

/// Argon2id parameters persisted with the device group metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Argon2KdfParams {
    /// Memory cost in KiB.
    pub m_cost_kib: u32,
    /// Number of iterations.
    pub t_cost: u32,
    /// Degree of parallelism.
    pub p_cost: u32,
}

impl Argon2KdfParams {
    /// Product default: Argon2id(m=256 MiB, t=3, p=1).
    pub const fn recommended() -> Self {
        Self {
            m_cost_kib: 256 * 1024,
            t_cost: 3,
            p_cost: 1,
        }
    }

    pub fn validate(&self) -> Result<(), CredentialError> {
        if self.m_cost_kib < 8 {
            return Err(CredentialError::InvalidKdf(
                "memory cost must be at least 8 KiB".into(),
            ));
        }
        if self.t_cost == 0 {
            return Err(CredentialError::InvalidKdf(
                "iteration count must be positive".into(),
            ));
        }
        if self.p_cost == 0 {
            return Err(CredentialError::InvalidKdf(
                "parallelism must be positive".into(),
            ));
        }
        Ok(())
    }
}

impl Default for Argon2KdfParams {
    fn default() -> Self {
        Self::recommended()
    }
}

/// Persisted, non-secret device group metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceGroupMetadata {
    pub group_name: String,
    /// Hex-encoded Argon2id salt.
    pub kdf_salt_hex: String,
    pub kdf: Argon2KdfParams,
    pub recovery_public_key: [u8; 32],
    pub short_network_id: String,
    pub created_at_ms: u64,
}

impl DeviceGroupMetadata {
    pub fn salt_bytes(&self) -> Result<Vec<u8>, CredentialError> {
        hex::decode(&self.kdf_salt_hex)
            .map_err(|error| CredentialError::InvalidKdf(format!("invalid salt hex: {error}")))
    }
}

/// A validated credential with the Recovery signing key held only in memory.
pub struct ValidatedDeviceGroup {
    pub group_name: String,
    pub salt: [u8; KDF_SALT_LEN],
    pub kdf: Argon2KdfParams,
    pub recovery_signing_key: SigningKey,
}

impl std::fmt::Debug for ValidatedDeviceGroup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ValidatedDeviceGroup")
            .field("group_name", &self.group_name)
            .field("salt", &self.salt)
            .field("kdf", &self.kdf)
            .finish_non_exhaustive()
    }
}

impl ValidatedDeviceGroup {
    pub fn recovery_public_key(&self) -> [u8; 32] {
        *self.recovery_signing_key.verifying_key().as_bytes()
    }

    pub fn short_network_id(&self) -> String {
        short_network_id(&self.recovery_public_key())
    }

    pub fn metadata(&self, created_at_ms: u64) -> DeviceGroupMetadata {
        DeviceGroupMetadata {
            group_name: self.group_name.clone(),
            kdf_salt_hex: hex::encode(self.salt),
            kdf: self.kdf,
            recovery_public_key: self.recovery_public_key(),
            short_network_id: self.short_network_id(),
            created_at_ms,
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum CredentialError {
    #[error("device group name is required")]
    EmptyGroupName,
    #[error("device group name must be at most {max} characters")]
    GroupNameTooLong { max: usize },
    #[error("device group name contains control characters")]
    GroupNameControlCharacters,
    #[error("device group password is required")]
    EmptyPassword,
    #[error("device group passwords do not match")]
    PasswordMismatch,
    #[error(
        "device group password is too weak: estimated {estimated_bits:.1} bits, need at least {required_bits:.0} bits"
    )]
    PasswordTooWeak {
        estimated_bits: f64,
        required_bits: f64,
    },
    #[error("invalid Argon2 parameters: {0}")]
    InvalidKdf(String),
    #[error("failed to derive Recovery key: {0}")]
    Derive(String),
}

/// Validate and normalize the device group name.
///
/// The name is a label only and never KDF input, so trimming is the only
/// transformation applied.
pub fn validate_group_name(name: &str) -> Result<String, CredentialError> {
    const MAX_NAME_CHARS: usize = 64;
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(CredentialError::EmptyGroupName);
    }
    if trimmed.chars().count() > MAX_NAME_CHARS {
        return Err(CredentialError::GroupNameTooLong {
            max: MAX_NAME_CHARS,
        });
    }
    if trimmed.chars().any(char::is_control) {
        return Err(CredentialError::GroupNameControlCharacters);
    }
    Ok(trimmed.to_string())
}

/// Conservative password entropy estimate in bits.
///
/// This intentionally under-estimates: the charset ceiling is discounted by
/// character diversity, long runs and a small list of common weak substrings.
/// The goal is to refuse obviously weak passwords, not to grade every password
/// perfectly.
pub fn estimate_password_entropy_bits(password: &str) -> f64 {
    let chars: Vec<char> = password.chars().collect();
    let len = chars.len();
    if len == 0 {
        return 0.0;
    }

    let mut has_lower = false;
    let mut has_upper = false;
    let mut has_digit = false;
    let mut has_symbol = false;
    let mut unique = BTreeSet::new();
    for ch in &chars {
        unique.insert(*ch);
        if ch.is_ascii_lowercase() {
            has_lower = true;
        } else if ch.is_ascii_uppercase() {
            has_upper = true;
        } else if ch.is_ascii_digit() {
            has_digit = true;
        } else {
            has_symbol = true;
        }
    }

    let mut charset = 0_u32;
    if has_lower {
        charset += 26;
    }
    if has_upper {
        charset += 26;
    }
    if has_digit {
        charset += 10;
    }
    if has_symbol {
        charset += 33;
    }
    let charset = charset.max(2) as f64;

    let unique_ratio = unique.len() as f64 / len as f64;
    let mut bits = len as f64 * charset.log2() * (0.5 + 0.5 * unique_ratio);

    let mut longest_run = 1_usize;
    let mut run = 1_usize;
    for window in chars.windows(2) {
        let delta = window[1] as i64 - window[0] as i64;
        if window[0] == window[1] || delta == 1 || delta == -1 {
            run += 1;
            longest_run = longest_run.max(run);
        } else {
            run = 1;
        }
    }
    if longest_run > 2 {
        bits -= (longest_run - 2) as f64 * 4.0;
    }

    let lower = password.to_lowercase();
    const WEAK_SUBSTRINGS: [&str; 7] = [
        "password", "123456", "qwerty", "letmein", "admin", "welcome", "abc123",
    ];
    for weak in WEAK_SUBSTRINGS {
        if lower.contains(weak) {
            bits -= 20.0;
        }
    }

    bits.max(0.0)
}

/// Validate the group name and double-entered password, generate a fresh salt,
/// and derive the Recovery signing key.
pub fn validate_new_credential(
    group_name: &str,
    password: &str,
    password_confirm: &str,
    kdf: Argon2KdfParams,
) -> Result<ValidatedDeviceGroup, CredentialError> {
    let mut salt = [0u8; KDF_SALT_LEN];
    rand::rngs::OsRng.fill_bytes(&mut salt);
    validate_new_credential_with_salt(group_name, password, password_confirm, kdf, salt)
}

/// Deterministic variant used by tests and by callers that already hold a salt.
pub fn validate_new_credential_with_salt(
    group_name: &str,
    password: &str,
    password_confirm: &str,
    kdf: Argon2KdfParams,
    salt: [u8; KDF_SALT_LEN],
) -> Result<ValidatedDeviceGroup, CredentialError> {
    let group_name = validate_group_name(group_name)?;
    if password.is_empty() {
        return Err(CredentialError::EmptyPassword);
    }
    if password != password_confirm {
        return Err(CredentialError::PasswordMismatch);
    }
    let estimated_bits = estimate_password_entropy_bits(password);
    if estimated_bits < MIN_PASSWORD_ENTROPY_BITS {
        return Err(CredentialError::PasswordTooWeak {
            estimated_bits,
            required_bits: MIN_PASSWORD_ENTROPY_BITS,
        });
    }
    kdf.validate()?;
    let recovery_signing_key = derive_recovery_signing_key(password, &salt, &kdf)?;
    Ok(ValidatedDeviceGroup {
        group_name,
        salt,
        kdf,
        recovery_signing_key,
    })
}

/// Argon2id(password, salt, params) -> 32-byte seed -> Ed25519 SigningKey.
///
/// The seed is derived on demand and the caller is expected to drop the
/// returned key immediately after signing.
pub fn derive_recovery_signing_key(
    password: &str,
    salt: &[u8],
    kdf: &Argon2KdfParams,
) -> Result<SigningKey, CredentialError> {
    use argon2::{Algorithm, Argon2, Params, Version};

    kdf.validate()?;
    let params = Params::new(kdf.m_cost_kib, kdf.t_cost, kdf.p_cost, Some(32))
        .map_err(|error| CredentialError::InvalidKdf(error.to_string()))?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut seed = [0u8; 32];
    argon
        .hash_password_into(password.as_bytes(), salt, &mut seed)
        .map_err(|error| CredentialError::Derive(error.to_string()))?;
    let signing_key = SigningKey::from_bytes(&seed);
    seed.fill(0);
    Ok(signing_key)
}

/// Short network id: first three bytes of the Recovery public key, hex encoded.
pub fn short_network_id(recovery_public_key: &[u8; 32]) -> String {
    hex::encode(&recovery_public_key[..3])
}
