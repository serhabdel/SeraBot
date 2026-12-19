//! Scheduled routines: briefs, watch runs, and custom prompt routines.

use super::*;

impl Runtime {
    fn routine_config(&self, user_id: &str, routine_name: &str) -> Option<serde_json::Value> {
        self.store
            .list_routines(user_id)
            .ok()?
            .into_iter()
            .find(|r| r.name == routine_name)
            .map(|r| r.config)
    }

    fn routine_timezone(&self, config: Option<&serde_json::Value>) -> Result<chrono_tz::Tz> {
        if let Some(tz_str) = config
            .and_then(|c| c.get("timezone").or_else(|| c.get("tz")))
            .and_then(|v| v.as_str())
            && let Ok(tz) = tz_str.parse::<chrono_tz::Tz>()
        {
            return Ok(tz);
        }
        self.config
            .schedule
            .timezone
            .parse()
            .map_err(|_| SeraError::Config("invalid schedule timezone".into()))
    }

    /// Execute a routine's saved `prompt` by enqueuing a bot turn under the
    /// routine's owning user. `fallback_route` (0.75.4 budget breaker) pins a
    /// cheaper route for this turn when the member is over budget under
    /// `downgrade_routines`; a rejected fallback never blocks the routine.
    pub async fn run_routine_prompt(
        &self,
        user_id: &str,
        conversation_id: &str,
        routine_name: &str,
        bot_name: &str,
        prompt: &str,
        fallback_route: Option<&crate::config::BotRoute>,
    ) -> Result<Task> {
        let fleet = self.fleet.load(user_id)?;
        let bot = if fleet.contains_key(bot_name) {
            bot_name
        } else {
            ORCHESTRATOR_BOT
        };
        let bot_cfg = fleet
            .get(bot)
            .ok_or_else(|| SeraError::NotFound(format!("bot {bot}")))?;
        let selection = self.effective_model_selection(user_id, conversation_id, bot)?;
        let route = match fallback_route {
            Some(fallback) => {
                let fallback_selection = ModelSelection {
                    provider: fallback.provider.clone(),
                    model: fallback.model.clone(),
                    account: fallback.account.clone(),
                };
                match self.router().pin(&fallback_selection) {
                    Ok(pinned) => pinned,
                    Err(error) => {
                        warn!(
                            %error,
                            provider = %fallback.provider,
                            model = %fallback.model,
                            "budget fallback route rejected; using the bot's normal route"
                        );
                        self.router()
                            .pin_for_bot(user_id, &selection, &bot_cfg.config)?
                    }
                }
            }
            None => self
                .router()
                .pin_for_bot(user_id, &selection, &bot_cfg.config)?,
        };
        let payload = TurnPayload {
            conversation_id: conversation_id.to_owned(),
            text: prompt.to_owned(),
            bot: bot.to_owned(),
            source: "routine".into(),
            ask_mode: false,
            route: Some(route),
            routine_name: Some(routine_name.to_owned()),
            handoff: None,
            team: None,
            mentions: Vec::new(),
            attachments: Vec::new(),
            help_depth: 0,
            help_from: None,
        };
        let task = self.store.enqueue_task(
            user_id,
            "turn",
            bot,
            &serde_json::to_value(payload)?,
            5,
            Utc::now(),
        )?;
        self.store.append_event(
            user_id,
            "routine.prompt_enqueued",
            &json!({
                "routine": routine_name,
                "bot": bot,
                "task_id": task.id,
                "conversation_id": conversation_id,
            }),
        )?;
        Ok(task)
    }

    pub(super) async fn run_brief(&self, task: &Task) -> Result<TurnOutcome> {
        let payload: ScheduledPayload = serde_json::from_value(task.payload.clone())
            .map_err(|error| SeraError::Validation(format!("invalid brief payload: {error}")))?;
        // The task row's owner is authoritative; the payload's copy is
        // metadata recorded for observability.
        let user = task.user_id.clone();
        let routine_name = "morning_brief";
        let run_id = self
            .store
            .record_routine_run_start(&user, routine_name)
            .ok();
        let cfg = self.routine_config(&user, routine_name);

        if let Some(prompt) = cfg
            .as_ref()
            .and_then(|c| c.get("prompt"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let bot = cfg
                .as_ref()
                .and_then(|c| c.get("bot"))
                .and_then(|v| v.as_str())
                .unwrap_or(ORCHESTRATOR_BOT);
            match self
                .run_routine_prompt(
                    &user,
                    &payload.conversation_id,
                    routine_name,
                    bot,
                    prompt,
                    payload.fallback_route.as_ref(),
                )
                .await
            {
                Ok(t) => {
                    if let Some(ref rid) = run_id {
                        let _ = self.store.record_routine_run_finish(
                            &user,
                            rid,
                            "completed",
                            Some(&format!(
                                "Enqueued routine prompt task {} for {}",
                                t.id, bot
                            )),
                            None,
                        );
                    }
                    return Ok(TurnOutcome::Completed);
                }
                Err(error) => {
                    if let Some(ref rid) = run_id {
                        let _ = self.store.record_routine_run_finish(
                            &user,
                            rid,
                            "failed",
                            None,
                            Some(&error.to_string()),
                        );
                    }
                    return Err(error);
                }
            }
        }

        let tz = match self.routine_timezone(cfg.as_ref()) {
            Ok(tz) => tz,
            Err(error) => {
                if let Some(ref rid) = run_id {
                    let _ = self.store.record_routine_run_finish(
                        &user,
                        rid,
                        "failed",
                        None,
                        Some(&error.to_string()),
                    );
                }
                return Err(error);
            }
        };
        let report = match crate::brief::build_brief_report(&self.store, &user, Utc::now(), tz, 24)
        {
            Ok(r) => r,
            Err(error) => {
                if let Some(ref rid) = run_id {
                    let _ = self.store.record_routine_run_finish(
                        &user,
                        rid,
                        "failed",
                        None,
                        Some(&error.to_string()),
                    );
                }
                return Err(error);
            }
        };
        let text = if self.gateway.scan_egress(&user, &report.text).is_err() {
            self.store.record_audit(
                &user,
                "brief.blocked_by_policy",
                None,
                Some(&task.id),
                None,
                None,
                Some(self.gateway.policy().version()),
                None,
            )?;
            "The morning brief was withheld because it violated the content policy.".to_string()
        } else {
            report.text
        };
        // Opt-in silence: an empty brief (no deadlines, no new/changed items,
        // no source warnings) sends no notification but is still audited.
        if self.config.watcher.silent_when_empty && report.empty {
            let details = json!({
                "task_id": task.id,
                "conversation_id": payload.conversation_id,
            });
            self.store.record_audit(
                &user,
                "brief.silent_run",
                None,
                Some(&task.id),
                None,
                None,
                Some(self.gateway.policy().version()),
                Some(&details),
            )?;
            self.store
                .append_event(&user, "brief.silent_run", &details)?;
            if let Some(ref rid) = run_id {
                let _ = self.store.record_routine_run_finish(
                    &user,
                    rid,
                    "completed",
                    Some("Silent brief (no items)"),
                    None,
                );
            }
            return Ok(TurnOutcome::Completed);
        }
        if let Err(error) = self
            .notifier
            .send_text(&user, &payload.conversation_id, &text)
            .await
        {
            if let Some(ref rid) = run_id {
                let _ = self.store.record_routine_run_finish(
                    &user,
                    rid,
                    "failed",
                    None,
                    Some(&error.to_string()),
                );
            }
            return Err(error);
        }
        self.store.append_event(
            &user,
            "brief.delivered",
            &json!({"task_id": task.id, "conversation_id": payload.conversation_id}),
        )?;
        if let Some(ref rid) = run_id {
            let _ = self.store.record_routine_run_finish(
                &user,
                rid,
                "completed",
                Some(&truncate_chars(&text, 200)),
                None,
            );
        }
        Ok(TurnOutcome::Completed)
    }

    pub(super) async fn run_watch(&self, task: &Task) -> Result<TurnOutcome> {
        let payload: ScheduledPayload = serde_json::from_value(task.payload.clone())
            .map_err(|error| SeraError::Validation(format!("invalid watch payload: {error}")))?;
        let user = task.user_id.clone();
        let routine_name = "source_watch";
        let run_id = self
            .store
            .record_routine_run_start(&user, routine_name)
            .ok();
        let cfg = self.routine_config(&user, routine_name);

        if let Some(prompt) = cfg
            .as_ref()
            .and_then(|c| c.get("prompt"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let bot = cfg
                .as_ref()
                .and_then(|c| c.get("bot"))
                .and_then(|v| v.as_str())
                .unwrap_or(ORCHESTRATOR_BOT);
            match self
                .run_routine_prompt(
                    &user,
                    &payload.conversation_id,
                    routine_name,
                    bot,
                    prompt,
                    payload.fallback_route.as_ref(),
                )
                .await
            {
                Ok(t) => {
                    if let Some(ref rid) = run_id {
                        let _ = self.store.record_routine_run_finish(
                            &user,
                            rid,
                            "completed",
                            Some(&format!(
                                "Enqueued routine prompt task {} for {}",
                                t.id, bot
                            )),
                            None,
                        );
                    }
                    return Ok(TurnOutcome::Completed);
                }
                Err(error) => {
                    if let Some(ref rid) = run_id {
                        let _ = self.store.record_routine_run_finish(
                            &user,
                            rid,
                            "failed",
                            None,
                            Some(&error.to_string()),
                        );
                    }
                    return Err(error);
                }
            }
        }

        let sources = crate::sources::effective_sources_for_user(&self.config, &self.store, &user)?;
        if sources.iter().all(|source| !source.enabled) {
            self.notifier
                .send_text(
                    &user,
                    &payload.conversation_id,
                    "No monitoring sources are enabled.",
                )
                .await?;
            if let Some(ref rid) = run_id {
                let _ = self.store.record_routine_run_finish(
                    &user,
                    rid,
                    "completed",
                    Some("No monitoring sources enabled"),
                    None,
                );
            }
            return Ok(TurnOutcome::Completed);
        }
        let fetcher = crate::fetch::SafeFetcher::new(
            self.config.watcher.user_agent.clone(),
            self.config.watcher.timeout_secs,
            self.config.watcher.max_response_bytes,
        )?
        .allow_hosts(crate::sources::watcher_allow_hosts(&self.config)?);
        let reports =
            match crate::watcher::watch_all(&self.store, &user, &fetcher, &sources, &self.config)
                .await
            {
                Ok(r) => r,
                Err(error) => {
                    if let Some(ref rid) = run_id {
                        let _ = self.store.record_routine_run_finish(
                            &user,
                            rid,
                            "failed",
                            None,
                            Some(&error.to_string()),
                        );
                    }
                    return Err(error);
                }
            };
        let mut failures = 0;
        for report in &reports {
            if !report.ok {
                failures += 1;
            }
        }
        // Opt-in silence: zero new/changed items and zero failures across all
        // sources skips the notification; source_runs and the audit ledger are
        // still recorded (watch_all already wrote source_runs).
        if watch_run_is_silent(self.config.watcher.silent_when_empty, &reports) {
            let details = json!({
                "task_id": task.id,
                "conversation_id": payload.conversation_id,
                "sources": reports.len(),
                "failed": failures,
            });
            self.store.record_audit(
                &user,
                "watch.silent_run",
                None,
                Some(&task.id),
                None,
                None,
                Some(self.gateway.policy().version()),
                Some(&details),
            )?;
            self.store
                .append_event(&user, "watch.silent_run", &details)?;
            if let Some(ref rid) = run_id {
                let _ = self.store.record_routine_run_finish(
                    &user,
                    rid,
                    "completed",
                    Some("Silent watch run (no changes)"),
                    None,
                );
            }
            return Ok(TurnOutcome::Completed);
        }
        let mut text = String::from("Source watch\n");
        for report in &reports {
            text.push_str(&format!(
                "- {}: new {}, changed {}, failed {}, seen {}\n",
                report.source, report.new, report.changed, report.failed, report.items_seen
            ));
            for warning in report.warnings.iter().take(3) {
                text.push_str(&format!("  warning: {}\n", truncate_chars(warning, 300)));
            }
        }
        if self.gateway.scan_egress(&user, &text).is_err() {
            text = "Source watch completed, but the report was withheld by the content policy."
                .to_string();
        }
        self.notifier
            .send_text(&user, &payload.conversation_id, &text)
            .await?;
        self.store.append_event(
            &user,
            "watch.completed",
            &json!({
                "task_id": task.id,
                "sources": reports.len(),
                "failed": failures,
            }),
        )?;
        if let Some(ref rid) = run_id {
            let _ = self.store.record_routine_run_finish(
                &user,
                rid,
                "completed",
                Some(&truncate_chars(&text, 200)),
                None,
            );
        }
        Ok(TurnOutcome::Completed)
    }

    pub(super) async fn run_custom_routine(&self, task: &Task) -> Result<TurnOutcome> {
        let payload: ScheduledPayload = serde_json::from_value(task.payload.clone())
            .map_err(|error| SeraError::Validation(format!("invalid routine payload: {error}")))?;
        let user = task.user_id.clone();
        let routine_name = payload
            .routine_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                SeraError::Validation("custom routine payload missing routine_name".into())
            })?;
        crate::config::classify_member_routine(routine_name)?;
        let run_id = self
            .store
            .record_routine_run_start(&user, routine_name)
            .ok();
        let cfg = self.routine_config(&user, routine_name);
        let Some(prompt) = cfg
            .as_ref()
            .and_then(|c| c.get("prompt"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            let msg = format!("routine {routine_name} has no prompt configured");
            if let Some(ref rid) = run_id {
                let _ =
                    self.store
                        .record_routine_run_finish(&user, rid, "failed", None, Some(&msg));
            }
            return Err(SeraError::Validation(msg));
        };
        let bot = cfg
            .as_ref()
            .and_then(|c| c.get("bot"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty() && self.bot(&user, s).is_some())
            .unwrap_or(ORCHESTRATOR_BOT);
        match self
            .run_routine_prompt(
                    &user,
                    &payload.conversation_id,
                    routine_name,
                    bot,
                    prompt,
                    payload.fallback_route.as_ref(),
                )
            .await
        {
            Ok(t) => {
                if let Some(ref rid) = run_id {
                    let _ = self.store.record_routine_run_finish(
                        &user,
                        rid,
                        "completed",
                        Some(&format!(
                            "Enqueued routine prompt task {} for {}",
                            t.id, bot
                        )),
                        None,
                    );
                }
                Ok(TurnOutcome::Completed)
            }
            Err(error) => {
                if let Some(ref rid) = run_id {
                    let _ = self.store.record_routine_run_finish(
                        &user,
                        rid,
                        "failed",
                        None,
                        Some(&error.to_string()),
                    );
                }
                Err(error)
            }
        }
    }
}
