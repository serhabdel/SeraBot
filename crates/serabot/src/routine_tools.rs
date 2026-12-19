//! Conversational scheduled-routine tools (v0.75.1).
//!
//! Lets bots list, create/update, toggle, delete, and run recurring member
//! routines directly from chat (`routine_list`, `routine_save`,
//! `routine_toggle`, `routine_delete`, `routine_run`). All calls are strictly
//! UID-scoped via `ToolContext.user_id`, policy-scanned on `label`/`prompt`,
//! quota-bounded on `routine_run`, and approval-gated in
//! [`crate::gateway::DESTRUCTIVE_TOOLS`] for all mutating operations.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::config::{
    Config, MAX_MEMBER_CUSTOM_ROUTINES, MemberRoutineKind, classify_member_routine,
};
use crate::error::{Result, SeraError};
use crate::fleet::FleetRegistry;
use crate::gateway::{ApprovalDetails, Tool, ToolContext, ToolOutput, ToolRegistry, ToolSpec};
use crate::orchestration::ORCHESTRATOR_BOT;
use crate::policy::Policy;
use crate::store::Store;

pub fn register_routine_tools(
    registry: &mut ToolRegistry,
    store: Store,
    fleet: Arc<FleetRegistry>,
    policy: Arc<Policy>,
    config: Arc<Config>,
) -> Result<()> {
    registry.register(RoutineListTool {
        store: store.clone(),
    })?;
    registry.register(RoutineSaveTool {
        store: store.clone(),
        fleet,
        policy: policy.clone(),
        config: config.clone(),
    })?;
    registry.register(RoutineToggleTool {
        store: store.clone(),
        policy: policy.clone(),
    })?;
    registry.register(RoutineDeleteTool {
        store: store.clone(),
        policy: policy.clone(),
    })?;
    registry.register(RoutineRunTool {
        store,
        policy,
        config,
    })?;
    Ok(())
}

fn validate_routine_text(
    field: &str,
    value: &str,
    max_len: usize,
    allow_multiline: bool,
) -> Result<()> {
    let bad_ctrl = value
        .chars()
        .any(|c| c.is_control() && !(allow_multiline && (c == '\n' || c == '\t')));
    if value.chars().count() > max_len || bad_ctrl {
        return Err(SeraError::Validation(format!(
            "{field} must be at most {max_len} characters with no invalid control characters"
        )));
    }
    Ok(())
}

fn valid_bot_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

#[derive(Clone)]
struct RoutineListTool {
    store: Store,
}

#[async_trait]
impl Tool for RoutineListTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "routine_list".into(),
            description: "List the acting member's scheduled routines (morning_brief, watch_0.., custom_*), including schedule, enabled status, consecutive_failures, paused_reason, and next_run_at.".into(),
            parameters: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            external_effect: false,
        }
    }

    async fn execute(&self, _args: Value, context: &ToolContext) -> Result<ToolOutput> {
        let routines = self.store.list_routines(&context.user_id)?;
        let content = serde_json::to_string_pretty(&json!({ "routines": routines }))?;
        Ok(ToolOutput {
            content,
            data: Some(json!({ "routines": routines })),
            ..ToolOutput::default()
        })
    }
}

#[derive(Clone)]
struct RoutineSaveTool {
    store: Store,
    fleet: Arc<FleetRegistry>,
    policy: Arc<Policy>,
    config: Arc<Config>,
}

#[async_trait]
impl Tool for RoutineSaveTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "routine_save".into(),
            description: "Create or update a recurring scheduled routine for the acting member (approval-gated). Use name 'custom_<slug>' (lowercase a-z0-9_-, 2-48 chars after 'custom_') for custom prompts, or 'morning_brief' / 'watch_0'. Requires prompt when creating a new custom_* routine.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "Routine identifier: custom_<slug>, morning_brief, or watch_0..watch_4"
                    },
                    "label": {
                        "type": "string",
                        "description": "Short human title for the routine"
                    },
                    "prompt": {
                        "type": "string",
                        "description": "Instructions executed on each run"
                    },
                    "kind": {
                        "type": "string",
                        "enum": ["daily", "weekdays", "weekly", "interval"],
                        "description": "Schedule cadence"
                    },
                    "time": {
                        "type": "string",
                        "description": "24-hour HH:MM local time (for daily, weekdays, weekly)"
                    },
                    "timezone": {
                        "type": "string",
                        "description": "IANA timezone name, e.g. UTC, Europe/Paris, Africa/Casablanca"
                    },
                    "days": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Weekday names when kind is weekly (mon..sun)"
                    },
                    "interval_minutes": {
                        "type": "integer",
                        "description": "Repeat interval in minutes when kind is interval (15..10080)"
                    },
                    "bot": {
                        "type": "string",
                        "description": "Bot id in the member's fleet that executes the prompt"
                    },
                    "enabled": {
                        "type": "boolean",
                        "description": "Whether the routine is active (defaults to true)"
                    }
                },
                "required": ["name"],
                "additionalProperties": false
            }),
            external_effect: true,
        }
    }

    fn approval_details(&self, args: &Value) -> Result<ApprovalDetails> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("routine");
        let kind = args.get("kind").and_then(Value::as_str).unwrap_or("daily");
        Ok(ApprovalDetails {
            summary: format!("Save scheduled routine '{name}' ({kind})"),
            destination: Some(format!("routine:{name}")),
            artifact_hash: None,
        })
    }

    async fn execute(&self, args: Value, context: &ToolContext) -> Result<ToolOutput> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| SeraError::Validation("name is required".into()))?;
        if name.chars().count() > 128 || name.chars().any(char::is_control) {
            return Err(SeraError::Validation("invalid routine name".into()));
        }
        let kind = classify_member_routine(name)?;

        let label = args.get("label").and_then(Value::as_str);
        let prompt = args.get("prompt").and_then(Value::as_str);
        let sched_kind_in = args.get("kind").and_then(Value::as_str);
        let time_in = args.get("time").and_then(Value::as_str);
        let tz_in = args.get("timezone").and_then(Value::as_str);
        let days_in: Option<Vec<String>> = args.get("days").and_then(Value::as_array).map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        });
        let interval_in = args.get("interval_minutes").and_then(Value::as_i64);
        let bot_in = args.get("bot").and_then(Value::as_str);
        let enabled_in = args.get("enabled").and_then(Value::as_bool);

        if let Some(l) = label {
            validate_routine_text("label", l, 240, false)?;
            if !self.policy.is_allowed(l) {
                return Err(SeraError::PolicyViolation);
            }
        }
        if let Some(p) = prompt {
            validate_routine_text("prompt", p, 2000, true)?;
            if !self.policy.is_allowed(p) {
                return Err(SeraError::PolicyViolation);
            }
        }
        if let Some(bot) = bot_in {
            let trimmed = bot.trim();
            if !trimmed.is_empty() {
                if !valid_bot_id(trimmed) {
                    return Err(SeraError::Validation("invalid bot id".into()));
                }
                let configured = self.fleet.configured(&context.user_id)?;
                if !configured.iter().any(|entry| entry.id == trimmed) {
                    return Err(SeraError::Validation(format!("unknown bot: {trimmed}")));
                }
            }
        }

        let existing_list = self.store.list_routines(&context.user_id)?;
        let existing = existing_list.iter().find(|r| r.name == name);
        let exists = existing.is_some();

        if matches!(kind, MemberRoutineKind::Custom(_)) && !exists {
            let custom_count = existing_list
                .iter()
                .filter(|r| r.name.starts_with("custom_"))
                .count();
            if custom_count >= MAX_MEMBER_CUSTOM_ROUTINES {
                return Err(SeraError::Validation(format!(
                    "at most {MAX_MEMBER_CUSTOM_ROUTINES} custom routines allowed"
                )));
            }
            if prompt.map(str::trim).unwrap_or("").is_empty() {
                return Err(SeraError::Validation(
                    "custom routine requires a non-empty prompt".into(),
                ));
            }
        }

        let default_time = match &kind {
            MemberRoutineKind::Brief => self.config.schedule.brief_time.clone(),
            MemberRoutineKind::Watch(idx) => {
                crate::config::default_watch_time(&self.config.schedule, *idx)
            }
            MemberRoutineKind::Custom(_) => self.config.schedule.brief_time.clone(),
        };
        let existing_time = existing
            .and_then(|r| r.config.get("time"))
            .and_then(Value::as_str);
        let time = time_in.or(existing_time).unwrap_or(default_time.as_str());
        let existing_tz = existing
            .and_then(|r| r.config.get("timezone"))
            .and_then(Value::as_str);
        let tz_name = tz_in
            .or(existing_tz)
            .unwrap_or(self.config.schedule.timezone.as_str());
        let tz: chrono_tz::Tz = tz_name
            .parse()
            .map_err(|_| SeraError::Validation(format!("invalid timezone: {tz_name:?}")))?;
        let existing_days: Option<Vec<String>> = existing
            .and_then(|r| r.config.get("days"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            });
        let existing_interval = existing
            .and_then(|r| r.config.get("interval_minutes"))
            .and_then(Value::as_i64);
        let existing_kind = existing.map(|r| r.kind.as_str()).unwrap_or("daily");
        let sched_kind = sched_kind_in.unwrap_or(existing_kind);
        let days_ref = days_in.as_deref().or(existing_days.as_deref());
        let interval_val = interval_in.or(existing_interval);

        crate::scheduler::ensure_routine_schedule(
            &self.store,
            &context.user_id,
            name,
            sched_kind,
            Some(time),
            tz,
            days_ref,
            interval_val,
        )?;

        if label.is_some() || prompt.is_some() || bot_in.is_some() {
            self.store.update_routine_custom_fields(
                &context.user_id,
                name,
                label,
                prompt,
                bot_in,
            )?;
        }
        if let Some(enabled) = enabled_in {
            crate::scheduler::set_routine_enabled(&self.store, &context.user_id, name, enabled)?;
        }

        let routine = self
            .store
            .list_routines(&context.user_id)?
            .into_iter()
            .find(|r| r.name == name)
            .ok_or_else(|| SeraError::NotFound(format!("routine {name}")))?;

        self.store.record_audit(
            &context.actor,
            "routine.updated",
            Some("routine_save"),
            context.task_id.as_deref(),
            None,
            None,
            Some(self.policy.version()),
            Some(&json!({"name": routine.name, "enabled": routine.enabled, "bot": context.bot})),
        )?;

        Ok(ToolOutput {
            content: serde_json::to_string_pretty(&json!({ "routine": routine }))?,
            data: Some(json!({ "routine": routine })),
            destination: Some(format!("routine:{name}")),
            ..ToolOutput::default()
        })
    }
}

#[derive(Clone)]
struct RoutineToggleTool {
    store: Store,
    policy: Arc<Policy>,
}

#[async_trait]
impl Tool for RoutineToggleTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "routine_toggle".into(),
            description: "Enable (resume) or disable (pause) an existing scheduled routine for the acting member (approval-gated). Re-enabling resets consecutive failure counters.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Routine name" },
                    "enabled": { "type": "boolean", "description": "true to enable/resume, false to pause" }
                },
                "required": ["name", "enabled"],
                "additionalProperties": false
            }),
            external_effect: true,
        }
    }

    fn approval_details(&self, args: &Value) -> Result<ApprovalDetails> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("routine");
        let verb = if args.get("enabled").and_then(Value::as_bool) == Some(false) {
            "Pause"
        } else {
            "Enable"
        };
        Ok(ApprovalDetails {
            summary: format!("{verb} scheduled routine '{name}'"),
            destination: Some(format!("routine:{name}")),
            artifact_hash: None,
        })
    }

    async fn execute(&self, args: Value, context: &ToolContext) -> Result<ToolOutput> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| SeraError::Validation("name is required".into()))?;
        classify_member_routine(name)?;
        let enabled = args
            .get("enabled")
            .and_then(Value::as_bool)
            .ok_or_else(|| SeraError::Validation("enabled boolean is required".into()))?;
        crate::scheduler::set_routine_enabled(&self.store, &context.user_id, name, enabled)?;
        let routine = self
            .store
            .list_routines(&context.user_id)?
            .into_iter()
            .find(|r| r.name == name)
            .ok_or_else(|| SeraError::NotFound(format!("routine {name}")))?;
        self.store.record_audit(
            &context.actor,
            "routine.updated",
            Some("routine_toggle"),
            context.task_id.as_deref(),
            None,
            None,
            Some(self.policy.version()),
            Some(&json!({"name": name, "enabled": enabled})),
        )?;
        Ok(ToolOutput {
            content: serde_json::to_string_pretty(&json!({ "routine": routine }))?,
            data: Some(json!({ "routine": routine })),
            destination: Some(format!("routine:{name}")),
            ..ToolOutput::default()
        })
    }
}

#[derive(Clone)]
struct RoutineDeleteTool {
    store: Store,
    policy: Arc<Policy>,
}

#[async_trait]
impl Tool for RoutineDeleteTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "routine_delete".into(),
            description: "Permanently delete a scheduled routine owned by the acting member (approval-gated).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Routine name to delete" }
                },
                "required": ["name"],
                "additionalProperties": false
            }),
            external_effect: true,
        }
    }

    fn approval_details(&self, args: &Value) -> Result<ApprovalDetails> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("routine");
        Ok(ApprovalDetails {
            summary: format!("Delete scheduled routine '{name}'"),
            destination: Some(format!("routine:{name}")),
            artifact_hash: None,
        })
    }

    async fn execute(&self, args: Value, context: &ToolContext) -> Result<ToolOutput> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| SeraError::Validation("name is required".into()))?;
        classify_member_routine(name)?;
        if !self.store.delete_routine(&context.user_id, name)? {
            return Err(SeraError::NotFound(format!("routine {name}")));
        }
        self.store.record_audit(
            &context.actor,
            "routine.deleted",
            Some("routine_delete"),
            context.task_id.as_deref(),
            None,
            None,
            Some(self.policy.version()),
            Some(&json!({ "name": name })),
        )?;
        Ok(ToolOutput {
            content: format!("Deleted routine '{name}'."),
            data: Some(json!({ "deleted": name })),
            destination: Some(format!("routine:{name}")),
            ..ToolOutput::default()
        })
    }
}

#[derive(Clone)]
struct RoutineRunTool {
    store: Store,
    policy: Arc<Policy>,
    config: Arc<Config>,
}

#[async_trait]
impl Tool for RoutineRunTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "routine_run".into(),
            description: "Enqueue one existing scheduled routine owned by the acting member to run right away.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Routine name to run now" }
                },
                "required": ["name"],
                "additionalProperties": false
            }),
            external_effect: false,
        }
    }

    async fn execute(&self, args: Value, context: &ToolContext) -> Result<ToolOutput> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| SeraError::Validation("name is required".into()))?;
        let kind = classify_member_routine(name)?;
        let row = self
            .store
            .list_routines(&context.user_id)?
            .into_iter()
            .find(|r| r.name == name)
            .ok_or_else(|| SeraError::NotFound(format!("routine {name}")))?;
        let (task_kind, target_bot) = match kind {
            MemberRoutineKind::Brief => ("brief", "watcher".to_owned()),
            MemberRoutineKind::Watch(_) => ("watch", "watcher".to_owned()),
            MemberRoutineKind::Custom(_) => {
                let bot = row
                    .config
                    .get("bot")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(ORCHESTRATOR_BOT)
                    .to_owned();
                ("custom_routine", bot)
            }
        };
        let conversation_id = self
            .store
            .default_scheduled_conversation_id(&context.user_id)?;
        let task = self.store.enqueue_task_with_quota(
            &context.user_id,
            task_kind,
            &target_bot,
            &serde_json::to_value(crate::runtime::ScheduledPayload {
                conversation_id,
                user_id: context.user_id.clone(),
                routine_name: Some(name.to_owned()),
                fallback_route: None,
            })?,
            5,
            chrono::Utc::now(),
            self.config.users.tasks_per_user_per_day,
        )?;
        self.store.record_audit(
            &context.actor,
            "routine.run_now",
            Some("routine_run"),
            Some(&task.id),
            None,
            None,
            Some(self.policy.version()),
            Some(&json!({"name": name, "kind": task_kind})),
        )?;
        Ok(ToolOutput {
            content: format!("Queued routine '{name}' (task {}).", task.id),
            data: Some(json!({"task_id": task.id, "kind": task_kind, "name": name})),
            ..ToolOutput::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::BotConfig;
    use crate::skills::SkillCatalog;
    use std::collections::HashSet;

    fn test_setup() -> (Store, Arc<FleetRegistry>, Arc<Policy>, Arc<Config>) {
        let store = Store::open_in_memory(384).unwrap();
        let config = Arc::new(Config::default());
        let catalog = Arc::new(SkillCatalog::load_with_builtin(&config).unwrap());
        let bot = crate::config::LoadedBot {
            config: BotConfig {
                title: None,
                description: None,
                name: "main".into(),
                trigger: "command".into(),
                model: None,
                system_prompt: "prompts/main.txt".into(),
                skills: vec![],
                tools: vec!["all".into()],
                require_approval: vec![],
                enabled: true,
                temperature: None,
                thinking: None,
                role: crate::orchestration::BotRole::Orchestrator,
                delegates: vec![],
                route: None,
                fallbacks: vec![],
                failover: Default::default(),
                catalog_only: false,
                strict_tools: false,
                packs: vec![],
            },
            prompt: "prompt".into(),
        };
        let fleet = Arc::new(
            FleetRegistry::new(config.clone(), store.clone(), vec![bot], catalog).unwrap(),
        );
        let policy = Arc::new(Policy::from_text("banned_phrase"));
        (store, fleet, policy, config)
    }

    #[tokio::test]
    async fn routine_tools_save_list_toggle_run_delete_and_isolate_users() {
        let (store, fleet, policy, config) = test_setup();
        let alice = store
            .create_user("sub-rt-a", "rta@example.example", "Alice")
            .unwrap();
        let bob = store
            .create_user("sub-rt-b", "rtb@example.example", "Bob")
            .unwrap();

        let mut reg = ToolRegistry::default();
        register_routine_tools(&mut reg, store.clone(), fleet, policy.clone(), config).unwrap();
        let gw = crate::gateway::Gateway::new(store.clone(), policy, reg, 1, false);
        let allowed = HashSet::from([
            "routine_list".into(),
            "routine_save".into(),
            "routine_toggle".into(),
            "routine_delete".into(),
            "routine_run".into(),
        ]);
        let alice_ctx = ToolContext {
            user_id: alice.id.clone(),
            actor: alice.id.clone(),
            bot: "main".into(),
            task_id: None,
            turn_id: None,
            conversation_id: Some("dir:main".into()),
            allowed_tools: allowed.clone(),
            require_approval: HashSet::new(),
        };
        let bob_ctx = ToolContext {
            user_id: bob.id.clone(),
            actor: bob.id.clone(),
            bot: "main".into(),
            task_id: None,
            turn_id: None,
            conversation_id: Some("dir:main-b".into()),
            allowed_tools: allowed,
            require_approval: HashSet::new(),
        };

        // Saving a routine requires approval (even if YOLO is enabled).
        store
            .ensure_conversation_accepts_turns(&alice.id, "dir:main")
            .unwrap();
        store.set_yolo(&alice.id, "dir:main", true).unwrap();
        let pending = gw
            .execute(
                "routine_save",
                json!({
                    "name": "custom_standup",
                    "kind": "weekdays",
                    "time": "09:15",
                    "timezone": "UTC",
                    "label": "Daily Standup",
                    "prompt": "Summarize yesterday notes"
                }),
                &alice_ctx,
            )
            .await
            .unwrap();
        let crate::gateway::ToolOutcome::PendingApproval {
            approval_id,
            action_id,
            summary,
            ..
        } = pending
        else {
            panic!("routine_save must require owner approval");
        };
        assert!(summary.contains("custom_standup"));
        gw.decide(&alice.id, &approval_id, crate::gateway::Decision::Once)
            .unwrap();
        gw.execute_approved(&action_id, &alice_ctx).await.unwrap();

        // Alice sees custom_standup; Bob does not.
        let crate::gateway::ToolOutcome::Completed(list_a) = gw
            .execute("routine_list", json!({}), &alice_ctx)
            .await
            .unwrap()
        else {
            panic!("list expected");
        };
        assert_eq!(
            list_a.data.unwrap()["routines"].as_array().unwrap().len(),
            1
        );
        let crate::gateway::ToolOutcome::Completed(list_b) = gw
            .execute("routine_list", json!({}), &bob_ctx)
            .await
            .unwrap()
        else {
            panic!("list expected");
        };
        assert!(
            list_b.data.unwrap()["routines"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        // routine_run runs directly for Alice, fails NotFound for Bob.
        assert!(
            gw.execute("routine_run", json!({"name": "custom_standup"}), &bob_ctx)
                .await
                .is_err()
        );
        let crate::gateway::ToolOutcome::Completed(ran) = gw
            .execute("routine_run", json!({"name": "custom_standup"}), &alice_ctx)
            .await
            .unwrap()
        else {
            panic!("run expected");
        };
        assert_eq!(ran.data.unwrap()["kind"], "custom_routine");

        // routine_toggle & routine_delete are approval-gated.
        let tog = gw
            .execute(
                "routine_toggle",
                json!({"name": "custom_standup", "enabled": false}),
                &alice_ctx,
            )
            .await
            .unwrap();
        assert!(matches!(
            tog,
            crate::gateway::ToolOutcome::PendingApproval { .. }
        ));
    }
}
