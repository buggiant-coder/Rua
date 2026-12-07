pub mod agent_id;
pub mod agent_template;
pub mod atomic_write;
pub mod channel_catalog;
pub mod channel_config;
pub mod desktop_automation;
pub mod dirs;
pub mod encrypted_io;
pub mod env_store;
pub mod envs_sync;
pub mod loader;
pub mod secret_projection;
pub mod secrets;
pub mod serde_helpers;
pub mod settings_store;
pub mod subagent_template;
pub mod types;
pub mod user_timezone;
pub mod utils;
pub use secrets::{
    is_masked_value, is_redacted, is_secret_field, mask_env_value, merge_with_redaction_safety,
    redact_api_key, redact_secrets,
};
pub use types::{
    AgentProfileConfig, AgentProfileRef, AgentTemplate, AgentTemplatesFile, AgentsConfig,
    AgentsRunningConfig, BaseChannelConfig, BuiltinToolConfig, ChannelCommonConfig, ChannelConfig,
    ChatRunningConfig, ContextCompactConfig, CronJobSpec, CronJobState, DingTalkConfig,
    DiscordConfig, EmbeddingConfig, FeishuConfig, FileGuardConfig, IMessageConfig, JobsFile,
    LlmTransportConfig, MatrixConfig, MattermostConfig, MemorySearchMode, MemorySummaryConfig,
    MetricsConfig, ModelSlotConfig, MqttConfig, ObservabilityConfig, OneBotConfig, QqConfig,
    RootConfig, ScheduleSpec, SecurityConfig, SessionPendingActionSnapshot,
    SessionPromptFileSnapshot, SettingsFile, SipConfig, SkillEntry, SkillManifestFile,
    SkillMetadata, SkillRequirements, SkillScannerConfig, SlackConfig, SubagentTemplatesFile,
    TelegramConfig, ToolCallRecord, ToolGuardConfig, ToolGuardRuleConfig, ToolResultCompactConfig,
    ToolsConfig, TunnelConfig, WechatConfig, WecomConfig, WorkspaceChannelsConfig, WorkspaceConfig,
    XiaoyiConfig, YuanbaoConfig,
};

pub use atomic_write::{
    atomic_write, atomic_write_if_absent, atomic_write_json, remove_file_committed,
    with_commit_barrier,
};

/// Compatibility path for existing `migration::atomic` callers. The migration
/// framework is gone; only the atomic write primitives remain and live in
/// [`atomic_write`].
#[doc(hidden)]
pub mod migration {
    pub use crate::atomic_write as atomic;
}

pub use agent_id::{generate_short_agent_id, sanitize_agent_id, validate_agent_id};

pub use loader::{load_agent_config, load_config, save_config, update_config_at_path};
pub use utils::{
    get_config_path, get_heartbeat_config, get_heartbeat_query_path, get_jobs_path,
    get_plugins_dir, is_rua_running, read_last_api, update_last_dispatch, write_last_api,
};

pub use agent_template::AgentTemplateStore;
pub use channel_config::ChannelConfigStore;
pub use env_store::EnvStore;
pub use settings_store::SettingsStore;
pub use subagent_template::SubagentTemplateStore;
