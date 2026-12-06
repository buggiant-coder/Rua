//! Single source of truth for the persisted user timezone.
//!
//! `config.json.user_timezone` is the only persisted location. System timezone
//! detection supplies an initial value exactly once; every consumer reads and
//! writes through this module so settings, Agent tool calls and cron agree.

use std::path::Path;

/// Failure to read, validate or persist the user timezone.
#[derive(Debug, thiserror::Error)]
pub enum UserTimezoneError {
    /// The value is not a recognized IANA timezone name.
    #[error("invalid IANA timezone '{timezone}'")]
    Invalid { timezone: String },

    /// The root configuration could not be read or written.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl UserTimezoneError {
    pub fn is_invalid_value(&self) -> bool {
        matches!(self, Self::Invalid { .. })
    }
}

/// Detects the host timezone for first-time initialization.
///
/// `TZ` wins when it is a valid IANA name. Otherwise the platform timezone is
/// used, and any unusable result is replaced by `UTC` so a valid value is always
/// written back.
pub fn detected_user_timezone() -> String {
    if let Ok(value) = std::env::var("TZ") {
        return validate(&value).unwrap_or_else(|_| "UTC".to_string());
    }
    iana_time_zone::get_timezone()
        .ok()
        .and_then(|value| validate(&value).ok())
        .unwrap_or_else(|| "UTC".to_string())
}

/// Trims and validates an IANA timezone name, returning its canonical spelling.
pub fn validate(value: &str) -> Result<String, UserTimezoneError> {
    let trimmed = value.trim();
    let timezone = trimmed
        .parse::<chrono_tz::Tz>()
        .map_err(|_| UserTimezoneError::Invalid {
            timezone: trimmed.to_string(),
        })?;
    Ok(timezone.name().to_string())
}

fn stored_timezone(
    root: &serde_json::Map<String, serde_json::Value>,
) -> Result<Option<String>, UserTimezoneError> {
    match root.get("user_timezone") {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(value)) => {
            let value = value.trim();
            Ok((!value.is_empty()).then(|| value.to_string()))
        }
        Some(value) => Err(UserTimezoneError::Invalid {
            timezone: value.to_string(),
        }),
    }
}

/// Returns the effective user timezone, initializing `config.json` when it is
/// missing or blank. An existing non-empty invalid value is reported and left
/// untouched until the user saves a valid replacement.
pub fn effective(rua_root: &Path) -> Result<String, UserTimezoneError> {
    let config_path = crate::utils::get_config_path(rua_root);
    let root = crate::loader::load_config_object(&config_path)?;
    if let Some(value) = stored_timezone(&root)? {
        return validate(&value);
    }

    let detected = detected_user_timezone();
    let selected = crate::loader::update_config_at_path(&config_path, |root| {
        if let Some(current) = stored_timezone(root).map_err(std::io::Error::other)? {
            // Another writer initialized the value while we were detecting.
            return Ok(current);
        }
        root.insert(
            "user_timezone".to_string(),
            serde_json::Value::String(detected.clone()),
        );
        Ok(detected.clone())
    })?;
    validate(&selected)
}

/// Validates and persists the user timezone atomically, preserving unrelated
/// root configuration fields written by concurrent callers.
pub fn set(rua_root: &Path, value: &str) -> Result<String, UserTimezoneError> {
    let timezone = validate(value)?;
    let config_path = crate::utils::get_config_path(rua_root);
    let persisted = timezone.clone();
    crate::loader::update_config_at_path(&config_path, move |root| {
        root.insert(
            "user_timezone".to_string(),
            serde_json::Value::String(persisted.clone()),
        );
        Ok(())
    })?;
    Ok(timezone)
}
