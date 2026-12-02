//! Resolved Agent: the profile plus its running config (ADR-0005).
//!
//! Agent identity persistence lives in `AgentCells` + `AgentProfileStore`;
//! this module only carries the runtime resolution pair.

use std::sync::Arc;

use rua_config::types::agents::AgentsRunningConfig;

use crate::profile::AgentProfile;

#[derive(Debug, Clone)]
pub struct ResolvedAgent {
    pub profile: AgentProfile,
    pub running: Arc<AgentsRunningConfig>,
}

impl ResolvedAgent {
    pub fn from_config(config: &rua_config::AgentProfileConfig) -> Self {
        Self {
            profile: AgentProfile::from_config(config),
            running: Arc::new(config.running.clone()),
        }
    }

    pub fn from_profile(profile: AgentProfile) -> Self {
        Self {
            running: Arc::new(AgentsRunningConfig::default()),
            profile,
        }
    }
}
