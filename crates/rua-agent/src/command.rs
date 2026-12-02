use agent_types::{ModelDialogueItem, Role};
use async_trait::async_trait;
use rua_command::conversation::ConversationContext;
use rua_command::{CommandOutcome, ConversationCommand};

fn t(key: &str, locale: &str) -> String {
    rua_i18n::t(key, locale)
}

fn is_compact_command_message(message: &ModelDialogueItem) -> bool {
    matches!(message.role, Role::User)
        && rua_command::parse_command(&message.text_content())
            .is_some_and(|(name, _)| name == "compact")
}

fn compactable_messages(messages: Vec<ModelDialogueItem>) -> Vec<ModelDialogueItem> {
    let mut compactable = Vec::with_capacity(messages.len());
    let mut skip_command_response = false;
    for message in messages {
        if skip_command_response {
            skip_command_response = false;
            if !matches!(message.role, Role::User) {
                continue;
            }
        }
        if is_compact_command_message(&message) {
            skip_command_response = true;
            continue;
        }
        compactable.push(message);
    }
    compactable
}

pub struct CompactCommand;

#[async_trait]
impl ConversationCommand for CompactCommand {
    fn name(&self) -> &str {
        "compact"
    }
    fn help(&self) -> &str {
        "Trigger context compaction for this session"
    }
    async fn execute(&self, ctx: &ConversationContext, args: &str) -> CommandOutcome {
        let extra_instruction = args.trim();

        let Some(session) = ctx.session.as_ref() else {
            return CommandOutcome::text(t("command.common.session_not_available", &ctx.locale));
        };

        let messages = match session.load_messages(&ctx.session_id).await {
            Ok(m) => m,
            Err(e) => {
                return CommandOutcome::text(
                    t("command.common.load_messages_error", &ctx.locale)
                        .replace("{error}", &e.to_string()),
                )
            }
        };

        let active_messages = compactable_messages(messages);

        if active_messages.is_empty() {
            return CommandOutcome::text(t("command.compact.no_messages", &ctx.locale));
        }

        let Some(compactor) = ctx.context_compactor.as_ref() else {
            return CommandOutcome::text(t("command.compact.disabled", &ctx.locale));
        };

        let pairs: Vec<(&str, String)> = active_messages
            .iter()
            .map(|m| {
                let role = match m.role {
                    agent_types::Role::User => "user",
                    agent_types::Role::Assistant => "assistant",
                    _ => "system",
                };
                (role, m.text_content())
            })
            .collect();
        let borrowed: Vec<(&str, &str)> = pairs.iter().map(|(r, t)| (*r, t.as_str())).collect();
        let indices = rua_command::agent_input_indices(&borrowed);
        let window_messages: Vec<ModelDialogueItem> = indices
            .iter()
            .map(|&i| active_messages[i].clone())
            .collect();

        if window_messages.is_empty() {
            return CommandOutcome::text(t("command.compact.no_window", &ctx.locale));
        }

        let compact_content = match compactor
            .compact_context(&window_messages, None, extra_instruction)
            .await
        {
            Ok(Some(content)) => content,
            Ok(None) => {
                return CommandOutcome::text(t("command.compact.failed", &ctx.locale));
            }
            Err(e) => {
                return CommandOutcome::text(
                    t("command.compact.error", &ctx.locale).replace("{error}", &e.to_string()),
                )
            }
        };

        let updated_count = window_messages.len();

        if let Err(e) = session
            .publish_context_checkpoint(&ctx.session_id, compact_content.clone())
            .await
        {
            return CommandOutcome::text(
                t("command.compact.set_summary_error", &ctx.locale)
                    .replace("{error}", &e.to_string()),
            );
        }

        CommandOutcome::text(
            t("command.compact.done", &ctx.locale)
                .replace("{count}", &updated_count.to_string())
                .replace("{summary}", &compact_content),
        )
    }
}

pub struct NewCommand;

#[async_trait]
impl ConversationCommand for NewCommand {
    fn name(&self) -> &str {
        "new"
    }
    fn help(&self) -> &str {
        "Start a new conversation (clears history)"
    }
    async fn execute(&self, ctx: &ConversationContext, _args: &str) -> CommandOutcome {
        let Some(session) = ctx.session.as_ref() else {
            return CommandOutcome::text(t("command.common.session_not_available", &ctx.locale));
        };

        let messages = match session.load_messages(&ctx.session_id).await {
            Ok(m) => m,
            Err(e) => {
                return CommandOutcome::text(
                    t("command.common.load_messages_error", &ctx.locale)
                        .replace("{error}", &e.to_string()),
                )
            }
        };

        if messages.is_empty() {
            return CommandOutcome::text(t("command.new.no_messages", &ctx.locale));
        }

        if ctx.context_compactor.is_none() {
            return CommandOutcome::text(t("command.new.disabled", &ctx.locale));
        }

        let _ = session.clear_messages(&ctx.session_id).await;

        CommandOutcome::text(t("command.new.done", &ctx.locale))
    }
}

pub struct ClearCommand;

#[async_trait]
impl ConversationCommand for ClearCommand {
    fn name(&self) -> &str {
        "clear"
    }
    fn help(&self) -> &str {
        "Clear current session history"
    }
    async fn execute(&self, ctx: &ConversationContext, _args: &str) -> CommandOutcome {
        if let Some(session) = ctx.session.as_ref() {
            let _ = session.clear_messages(&ctx.session_id).await;
        }

        CommandOutcome::clear_history(rua_i18n::t("command.clear.body", &ctx.locale))
    }
}
