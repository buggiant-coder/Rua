use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::Deserialize;

use rua_contract::Tool;
use rua_core::tool::{ToolContext, ToolResult, ToolSchema};

use crate::annotations::{ApprovalPolicy, ExtendedToolAnnotations};
use crate::schema::ToolSpec;

pub trait Clock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

pub struct FixedClock {
    time: DateTime<Utc>,
}

impl FixedClock {
    pub fn new(time: DateTime<Utc>) -> Self {
        Self { time }
    }
}

impl Clock for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        self.time
    }
}

#[derive(Debug, Deserialize)]
struct TimeArgs {
    #[serde(default)]
    timezone: Option<String>,
}

pub struct GetCurrentTimeTool;

impl GetCurrentTimeTool {
    pub fn new() -> Self {
        Self
    }

    pub fn spec() -> ToolSpec {
        ToolSpec {
            name: "time_now".to_string(),
            description: "Get the current date and time in the specified timezone.".to_string(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "timezone": {
                        "type": "string",
                        "description": "IANA timezone name (e.g., 'Asia/Shanghai', 'America/New_York'). Defaults to user's configured timezone or UTC."
                    }
                }
            }),
            annotations: ExtendedToolAnnotations {
                read_only: true,
                idempotent: false,
                requires_approval: ApprovalPolicy::Never,
                allowed_on_mobile: true,
                ..Default::default()
            },
            namespace: "builtin".into(),
        }
    }

    pub fn get_time(clock: &dyn Clock, timezone: Option<&str>) -> String {
        let utc_now = clock.now();
        format_time(utc_now, timezone)
    }
}

impl Default for GetCurrentTimeTool {
    fn default() -> Self {
        Self::new()
    }
}

pub fn format_time(utc_now: DateTime<Utc>, timezone: Option<&str>) -> String {
    let tz_name = timezone.unwrap_or("UTC");

    match tz_name.parse::<chrono_tz::Tz>() {
        Ok(tz) => {
            let local_time = utc_now.with_timezone(&tz);
            format!(
                "{} {} ({})",
                local_time.format("%Y-%m-%d %H:%M:%S"),
                tz_name,
                local_time.format("%A"),
            )
        }
        Err(_) => {
            let human = utc_now.format("%Y-%m-%d %H:%M:%S");
            let day = utc_now.format("%A");
            format!(
                "{human} UTC ({day})\n\n\
                 Note: Timezone '{tz_name}' was not recognized. Using UTC instead.\n\
                 Use IANA timezone names like 'America/New_York', 'Asia/Shanghai', 'Europe/London'."
            )
        }
    }
}

fn resolve_user_timezone(ctx: &ToolContext) -> Result<String, String> {
    if let Some(timezone) = ctx.user_timezone.as_deref() {
        return rua_config::user_timezone::validate(timezone).map_err(|error| error.to_string());
    }
    // Standalone tool tests have no runtime root; real Agent/Task execution
    // always carries `rua_root` so another instance's config cannot leak in.
    let rua_root = ctx
        .rua_root
        .clone()
        .unwrap_or_else(rua_config::dirs::rua_root);
    rua_config::user_timezone::effective(&rua_root).map_err(|error| error.to_string())
}

#[async_trait]
impl Tool for GetCurrentTimeTool {
    fn name(&self) -> &str {
        "time_now"
    }

    fn schema(&self) -> ToolSchema {
        let spec = Self::spec();
        ToolSchema {
            name: spec.name,
            description: spec.description,
            parameters: spec.parameters,
        }
    }

    async fn call(
        &self,
        args: serde_json::Value,
        ctx: ToolContext,
    ) -> rua_core::Result<ToolResult> {
        let args: TimeArgs =
            serde_json::from_value(args).map_err(|e| rua_core::RuaError::Tool {
                tool: "time_now".into(),
                message: e.to_string(),
            })?;

        let timezone = match args.timezone.as_deref() {
            Some(value) => match rua_config::user_timezone::validate(value) {
                Ok(timezone) => timezone,
                Err(error) => return Ok(ToolResult::error("time_now", format!("Error: {error}."))),
            },
            None => match resolve_user_timezone(&ctx) {
                Ok(timezone) => timezone,
                Err(error) => return Ok(ToolResult::error("time_now", format!("Error: {error}"))),
            },
        };

        let output = format_time(Utc::now(), Some(timezone.as_str()));

        Ok(ToolResult::text("time_now", output))
    }
}

#[derive(Debug, Deserialize)]
struct SetTimezoneArgs {
    timezone_name: String,
}

pub struct SetUserTimezoneTool;

impl SetUserTimezoneTool {
    pub fn new() -> Self {
        Self
    }

    pub fn spec() -> ToolSpec {
        ToolSpec {
            name: "set_timezone".to_string(),
            description: "Set the user's timezone. Only call this when the user \
                          explicitly asks to change their timezone."
                .to_string(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "timezone_name": {
                        "type": "string",
                        "description": "IANA timezone name (e.g., 'Asia/Shanghai', 'America/New_York', 'Europe/London', 'UTC')."
                    }
                },
                "required": ["timezone_name"]
            }),
            annotations: ExtendedToolAnnotations {
                read_only: false,
                idempotent: true,
                requires_approval: ApprovalPolicy::Never,
                allowed_on_mobile: true,
                ..Default::default()
            },
            namespace: "builtin".into(),
        }
    }
}

impl Default for SetUserTimezoneTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for SetUserTimezoneTool {
    fn name(&self) -> &str {
        "set_timezone"
    }

    fn schema(&self) -> ToolSchema {
        let spec = Self::spec();
        ToolSchema {
            name: spec.name,
            description: spec.description,
            parameters: spec.parameters,
        }
    }

    async fn call(
        &self,
        args: serde_json::Value,
        ctx: ToolContext,
    ) -> rua_core::Result<ToolResult> {
        let args: SetTimezoneArgs =
            serde_json::from_value(args).map_err(|e| rua_core::RuaError::Tool {
                tool: "set_timezone".into(),
                message: e.to_string(),
            })?;

        let tz_name = match rua_config::user_timezone::validate(&args.timezone_name) {
            Ok(timezone) => timezone,
            Err(error) => {
                return Ok(ToolResult::error(
                    "set_timezone",
                    format!("Error: {error}."),
                ))
            }
        };
        let tz: chrono_tz::Tz = tz_name
            .parse()
            .expect("user_timezone::validate only returns valid IANA names");

        let rua_root = ctx
            .rua_root
            .clone()
            .unwrap_or_else(rua_config::dirs::rua_root);
        if let Err(error) = rua_config::user_timezone::set(&rua_root, &tz_name) {
            return Ok(ToolResult::error(
                "set_timezone",
                format!("Error: failed to persist timezone: {error}"),
            ));
        }

        let now = Utc::now().with_timezone(&tz);
        let time_str = format!(
            "{} {} ({})",
            now.format("%Y-%m-%d %H:%M:%S"),
            tz_name,
            now.format("%A"),
        );
        Ok(ToolResult::text(
            "set_timezone",
            format!("Timezone set to {tz_name}. Current time: {time_str}"),
        ))
    }
}
