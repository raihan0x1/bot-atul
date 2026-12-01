use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use jiff::civil::Weekday;
use thiserror::Error;
use tokio::sync::watch;
use tracing::{error, info, warn};

use crate::config::{Config, DigestConfig};
use crate::domain::{RepoRef, TopicTarget, WorkItemKind, WorkItemState};
use crate::forge::{Forge, ForgeError};
use crate::render::{
    render_cockpit_home, render_created_reply, render_lead_digest, render_living_card,
    render_new_usage,
};
use crate::routing::{extract_linked_issue_numbers, resolve_topic_route};
use crate::state::{LivingCardRecord, StateError, StateStore};
use crate::telegram::{TelegramClient, TelegramError, Update};

const META_UPDATE_OFFSET: &str = "telegram_update_offset";
const META_LAST_DIGEST_DATE: &str = "last_digest_date";

#[derive(Debug, Error)]
pub enum EngineError {
    #[error(transparent)]
    State(#[from] StateError),
    #[error(transparent)]
    Forge(#[from] ForgeError),
    #[error(transparent)]
    Telegram(#[from] TelegramError),
}

#[derive(Clone)]
pub struct Engine {
    pub config: Arc<Config>,
    pub state: StateStore,
    pub forge: Arc<dyn Forge>,
    pub telegram: Arc<TelegramClient>,
    pub shutdown: watch::Receiver<bool>,
}

struct NewCommandArgs {
    repo_alias: String,
    label: String,
    title: String,
    description: String,
}

impl Engine {
    pub async fn reconcile_all_repos(&self) {
        for repo in &self.config.repos {
            if *self.shutdown.borrow() {
                break;
            }
            if let Err(err) = self.reconcile_repo(repo).await {
                error!(repo = %repo.alias, error = %err, "failed to reconcile repo");
            }
        }
    }

    pub async fn reconcile_repo(&self, repo: &RepoRef) -> Result<(), EngineError> {
        let since = self.state.get_poll_cursor(&repo.alias).await?;
        let items = self.forge.poll_work_items(repo, since.as_deref()).await?;
        if items.is_empty() {
            return Ok(());
        }

        let mut max_updated: Option<(i64, String)> = None;
        let mut dirty_numbers = BTreeSet::new();

        for item in items {
            if max_updated
                .as_ref()
                .is_none_or(|(ts, _)| item.updated_at_unix >= *ts)
            {
                max_updated = Some((item.updated_at_unix, item.updated_at_raw.clone()));
            }

            let number = item.number;
            let kind = item.kind;
            let body = item.body.clone();
            self.state.upsert_work_item(&item).await?;

            if kind == WorkItemKind::PullRequest {
                let linked_issues = extract_linked_issue_numbers(&body);
                let affected = self
                    .state
                    .replace_pr_links(&repo.alias, number, &linked_issues)
                    .await?;
                dirty_numbers.extend(affected);

                // Standalone PRs create/update their own card; linked PRs still update
                // an existing card if one was already created before the link existed.
                if linked_issues.is_empty()
                    || self
                        .state
                        .get_living_card(&repo.alias, number)
                        .await?
                        .is_some()
                {
                    dirty_numbers.insert(number);
                }
            } else {
                dirty_numbers.insert(number);
            }
        }

        for number in dirty_numbers {
            self.sync_card_for_number(&repo.alias, number).await?;
        }

        if let Some((_, max_raw)) = max_updated {
            self.state.set_poll_cursor(&repo.alias, &max_raw).await?;
        }

        Ok(())
    }

    pub async fn sync_card_for_number(
        &self,
        repo_alias: &str,
        number: u64,
    ) -> Result<(), EngineError> {
        let Some(item) = self.state.get_work_item(repo_alias, number).await? else {
            return Ok(());
        };

        let linked_prs = if item.kind == WorkItemKind::Issue {
            self.state.linked_prs_for_issue(repo_alias, number).await?
        } else {
            Vec::new()
        };
        let rendered = render_living_card(&item, &linked_prs, &self.config.members);

        if let Some(mut existing) = self.state.get_living_card(repo_alias, number).await? {
            if existing.content_hash == rendered.content_hash {
                return Ok(());
            }
            self.telegram
                .edit_message_text(
                    existing.chat_id,
                    existing.message_id,
                    &rendered.html,
                    Some(&rendered.keyboard),
                    &self.shutdown,
                )
                .await?;
            existing.content_hash = rendered.content_hash;
            self.state.upsert_living_card(&existing).await?;
            return Ok(());
        }

        // Prevent historical closed issues or linked PRs from spamming new cards on backfill.
        if item.state != WorkItemState::Open {
            return Ok(());
        }
        if item.kind == WorkItemKind::PullRequest
            && !extract_linked_issue_numbers(&item.body).is_empty()
        {
            return Ok(());
        }
        let Some(target) =
            resolve_topic_route(&item, &self.config.routes, self.config.default_topic)
        else {
            return Ok(());
        };

        let message_id = self
            .telegram
            .send_message(
                self.config.telegram.group_id,
                Some(target),
                &rendered.html,
                Some(&rendered.keyboard),
                &self.shutdown,
            )
            .await?;

        self.state
            .upsert_living_card(&LivingCardRecord {
                repo_alias: repo_alias.to_owned(),
                number,
                chat_id: self.config.telegram.group_id,
                topic: target,
                message_id,
                content_hash: rendered.content_hash,
            })
            .await?;

        Ok(())
    }

    pub async fn handle_telegram_update(&self, update: Update) -> Result<(), EngineError> {
        if let Some(msg) = update.message {
            self.handle_message(msg).await?;
        }
        if let Some(cb) = update.callback_query {
            self.handle_callback(cb).await?;
        }
        Ok(())
    }

    async fn handle_message(&self, msg: crate::telegram::Message) -> Result<(), EngineError> {
        let is_dm = msg.chat.kind == "private";
        let is_configured_group = msg.chat.id == self.config.telegram.group_id;
        if !is_dm && !is_configured_group {
            return Ok(());
        }

        let Some(text) = msg.text.as_deref() else {
            return Ok(());
        };
        let reply_topic = if is_dm {
            None
        } else {
            TopicTarget::from_optional_id(msg.message_thread_id).ok()
        };

        if is_start_or_help_command(text) {
            self.handle_start_or_help(&msg, reply_topic).await?;
            return Ok(());
        }

        let Some(parsed) = parse_new_command(text) else {
            return Ok(());
        };

        let args = match parsed {
            Ok(args) => args,
            Err(_) => {
                let usage_html = render_new_usage(&self.config.repos, &self.config.routes);
                self.telegram
                    .send_message(msg.chat.id, reply_topic, &usage_html, None, &self.shutdown)
                    .await?;
                return Ok(());
            }
        };

        let Some(sender) = msg.from.as_ref() else {
            return Ok(());
        };
        let Some(member) = self.config.members.by_telegram_id(sender.id) else {
            self.telegram
                .send_message(
                    msg.chat.id,
                    reply_topic,
                    "Your Telegram account is not registered in Member Map.",
                    None,
                    &self.shutdown,
                )
                .await?;
            return Ok(());
        };
        if !member.role.is_lead() {
            self.telegram
                .send_message(
                    msg.chat.id,
                    reply_topic,
                    "Only leads can create issues via /new.",
                    None,
                    &self.shutdown,
                )
                .await?;
            return Ok(());
        }

        let Some(repo) = self.config.find_repo(&args.repo_alias) else {
            let valid = self
                .config
                .repos
                .iter()
                .map(|r| format!("<code>{}</code>", r.alias))
                .collect::<Vec<_>>()
                .join(", ");
            self.telegram
                .send_message(
                    msg.chat.id,
                    reply_topic,
                    &format!("Unknown repo alias. Available: {valid}"),
                    None,
                    &self.shutdown,
                )
                .await?;
            return Ok(());
        };

        let mention = member
            .telegram_username
            .as_deref()
            .map(|u| format!("@{u}"))
            .or_else(|| {
                sender
                    .username
                    .as_deref()
                    .map(|u| format!("@{}", u.trim_start_matches('@')))
            })
            .unwrap_or_else(|| format!("tg:{}", member.telegram_id));
        let footer = format!(
            "---\n_Opened via Telegram by {mention} (@{})_",
            member.forge_login
        );
        let full_body = if args.description.is_empty() {
            footer
        } else {
            format!("{}\n\n{footer}", args.description)
        };

        let labels = vec![args.label.clone()];
        match self
            .forge
            .create_issue(repo, &args.title, &full_body, &labels)
            .await
        {
            Ok(created) => {
                self.state.upsert_work_item(&created).await?;
                if let Err(err) = self.sync_card_for_number(&repo.alias, created.number).await {
                    warn!(error = %err, "issue created on Forge, failed to sync Living Card immediately");
                }
                let (reply_html, reply_kb) =
                    render_created_reply(&repo.alias, &created, &args.label);
                self.telegram
                    .send_message(
                        msg.chat.id,
                        reply_topic,
                        &reply_html,
                        Some(&reply_kb),
                        &self.shutdown,
                    )
                    .await?;
            }
            Err(ForgeError::LabelNotFound { label, repo: name }) => {
                let err_msg = format!(
                    "Label <code>{}</code> does not exist on <code>{}</code>.",
                    crate::render::escape_html(&label),
                    crate::render::escape_html(&name),
                );
                self.telegram
                    .send_message(msg.chat.id, reply_topic, &err_msg, None, &self.shutdown)
                    .await?;
            }
            Err(err) => {
                error!(error = %err, "failed to create issue from /new");
                self.telegram
                    .send_message(
                        msg.chat.id,
                        reply_topic,
                        "Failed to create issue on Forge. Check logs.",
                        None,
                        &self.shutdown,
                    )
                    .await?;
            }
        }

        Ok(())
    }

    async fn build_cockpit_home(
        &self,
        telegram_id: i64,
    ) -> Result<(String, crate::telegram::InlineKeyboardMarkup), EngineError> {
        let member = self.config.members.by_telegram_id(telegram_id);
        let forge_login = member.map_or("", |m| m.forge_login.as_str());
        let stats = self
            .state
            .query_cockpit_stats(
                forge_login,
                Timestamp::now().as_second(),
                self.config.digest.stale_days,
            )
            .await?;
        Ok(render_cockpit_home(
            member,
            telegram_id,
            &self.config.repos,
            &self.config.routes,
            &stats,
            self.config.digest.stale_days,
        ))
    }

    async fn handle_start_or_help(
        &self,
        msg: &crate::telegram::Message,
        reply_topic: Option<TopicTarget>,
    ) -> Result<(), EngineError> {
        let Some(sender) = msg.from.as_ref() else {
            return Ok(());
        };
        let (html, kb) = self.build_cockpit_home(sender.id).await?;
        self.telegram
            .send_message(msg.chat.id, reply_topic, &html, Some(&kb), &self.shutdown)
            .await?;
        Ok(())
    }

    async fn handle_dm_callback(
        &self,
        cb: &crate::telegram::CallbackQuery,
        msg: &crate::telegram::CallbackMessage,
    ) -> Result<(), EngineError> {
        match cb.data.as_deref() {
            Some("s:refresh") => {
                let (html, kb) = self.build_cockpit_home(cb.from.id).await?;
                self.telegram
                    .edit_message_text(
                        msg.chat.id,
                        msg.message_id,
                        &html,
                        Some(&kb),
                        &self.shutdown,
                    )
                    .await?;
                self.telegram
                    .answer_callback_query(&cb.id, Some("Refreshed"), false, &self.shutdown)
                    .await?;
            }
            Some("d:preview") => {
                let is_lead = self
                    .config
                    .members
                    .by_telegram_id(cb.from.id)
                    .is_some_and(|m| m.role.is_lead());
                if !is_lead {
                    self.telegram
                        .answer_callback_query(
                            &cb.id,
                            Some("Only leads can preview digest."),
                            true,
                            &self.shutdown,
                        )
                        .await?;
                    return Ok(());
                }
                let summary = self
                    .state
                    .query_digest_summary(
                        Timestamp::now().as_second(),
                        self.config.digest.stale_days,
                    )
                    .await?;
                let html =
                    render_lead_digest(&summary, &self.config.members, false).unwrap_or_default();
                self.telegram
                    .send_message(msg.chat.id, None, &html, None, &self.shutdown)
                    .await?;
                self.telegram
                    .answer_callback_query(&cb.id, Some("Digest sent"), false, &self.shutdown)
                    .await?;
            }
            _ => {
                self.telegram
                    .answer_callback_query(&cb.id, None, false, &self.shutdown)
                    .await?;
            }
        }
        Ok(())
    }

    async fn handle_callback(&self, cb: crate::telegram::CallbackQuery) -> Result<(), EngineError> {
        if let Some(msg) = &cb.message {
            if msg.chat.kind == "private" {
                return self.handle_dm_callback(&cb, msg).await;
            }
            if msg.chat.id != self.config.telegram.group_id {
                self.telegram
                    .answer_callback_query(&cb.id, None, false, &self.shutdown)
                    .await?;
                return Ok(());
            }
        }

        let Some(data) = cb.data.as_deref() else {
            self.telegram
                .answer_callback_query(&cb.id, None, false, &self.shutdown)
                .await?;
            return Ok(());
        };
        let Some((repo_alias, number)) = parse_claim_callback(data) else {
            self.telegram
                .answer_callback_query(&cb.id, None, false, &self.shutdown)
                .await?;
            return Ok(());
        };

        let Some(member) = self.config.members.by_telegram_id(cb.from.id) else {
            self.telegram
                .answer_callback_query(
                    &cb.id,
                    Some("Your Telegram ID is not in Member Map."),
                    true,
                    &self.shutdown,
                )
                .await?;
            return Ok(());
        };

        let Some(repo) = self.config.find_repo(repo_alias) else {
            self.telegram
                .answer_callback_query(&cb.id, Some("Unknown repository."), true, &self.shutdown)
                .await?;
            return Ok(());
        };

        match self
            .forge
            .claim_issue(repo, number, &member.forge_login)
            .await
        {
            Ok(()) => {
                if let Err(err) = self.reconcile_repo(repo).await {
                    warn!(error = %err, "claimed on Forge, failed immediate card refresh");
                }
                self.telegram
                    .answer_callback_query(
                        &cb.id,
                        Some(&format!("✅ Claimed #{number}")),
                        false,
                        &self.shutdown,
                    )
                    .await?;
            }
            Err(err) => {
                error!(repo = %repo.alias, number, error = %err, "claim_issue failed");
                self.telegram
                    .answer_callback_query(
                        &cb.id,
                        Some("Failed to claim on Forge."),
                        true,
                        &self.shutdown,
                    )
                    .await?;
            }
        }

        Ok(())
    }

    pub async fn run_digest_once(
        &self,
        now_unix: i64,
        today_key: &str,
    ) -> Result<bool, EngineError> {
        if self.state.get_meta(META_LAST_DIGEST_DATE).await?.as_deref() == Some(today_key) {
            return Ok(false);
        }

        let summary = self
            .state
            .query_digest_summary(now_unix, self.config.digest.stale_days)
            .await?;

        if let Some(html) = render_lead_digest(
            &summary,
            &self.config.members,
            self.config.digest.quiet_when_empty,
        ) {
            self.telegram
                .send_message(
                    self.config.telegram.group_id,
                    Some(self.config.telegram.digest_topic),
                    &html,
                    None,
                    &self.shutdown,
                )
                .await?;
        }

        self.state
            .set_meta(META_LAST_DIGEST_DATE, today_key)
            .await?;
        Ok(true)
    }

    pub async fn run_poll_loop(&self) {
        let interval = Duration::from_secs(self.config.forge.poll_interval_secs);
        let mut shutdown = self.shutdown.clone();
        loop {
            self.reconcile_all_repos().await;
            tokio::select! {
                () = tokio::time::sleep(interval) => {}
                _ = shutdown.changed() => {
                    info!("poll loop shutting down");
                    break;
                }
            }
        }
    }

    pub async fn run_updates_loop(&self) {
        let mut offset = match self.state.get_meta(META_UPDATE_OFFSET).await {
            Ok(Some(raw)) => raw.parse::<i64>().ok(),
            _ => None,
        };
        let mut shutdown = self.shutdown.clone();

        loop {
            if *shutdown.borrow() {
                break;
            }
            let updates = tokio::select! {
                res = self.telegram.get_updates(offset, 30, &self.shutdown) => res,
                _ = shutdown.changed() => break,
            };

            match updates {
                Ok(list) => {
                    for update in list {
                        let next_offset = update.update_id + 1;
                        if let Err(err) = self.handle_telegram_update(update).await {
                            error!(error = %err, "error handling Telegram update");
                        }
                        offset = Some(next_offset);
                        if let Err(err) = self
                            .state
                            .set_meta(META_UPDATE_OFFSET, &next_offset.to_string())
                            .await
                        {
                            warn!(error = %err, "failed to persist telegram update offset");
                        }
                    }
                }
                Err(TelegramError::Shutdown) => break,
                Err(err) => {
                    warn!(error = %err, "Telegram getUpdates error; backing off 3s");
                    tokio::select! {
                        () = tokio::time::sleep(Duration::from_secs(3)) => {}
                        _ = shutdown.changed() => break,
                    }
                }
            }
        }
    }

    pub async fn run_digest_loop(&self) {
        let mut shutdown = self.shutdown.clone();
        loop {
            let now = Timestamp::now();
            let Some((next_ts, date_key)) = next_digest_run_after(now, &self.config.digest) else {
                error!("failed to compute next digest schedule");
                return;
            };
            let wait_secs = (next_ts.as_second() - now.as_second()).max(0) as u64;
            let wait_dur = Duration::from_secs(wait_secs);

            tokio::select! {
                () = tokio::time::sleep(wait_dur) => {}
                _ = shutdown.changed() => {
                    info!("digest loop shutting down");
                    return;
                }
            }

            let fire_now = Timestamp::now().as_second();
            if let Err(err) = self.run_digest_once(fire_now, &date_key).await {
                error!(error = %err, "failed to publish Lead Digest");
            }
        }
    }
}

#[must_use]
pub fn next_digest_run_after(now: Timestamp, digest: &DigestConfig) -> Option<(Timestamp, String)> {
    let zoned_now = now.to_zoned_datetime(digest.timezone.clone());
    let target_time = jiff::civil::time(digest.time.hour, digest.time.minute, 0, 0);
    let mut date = zoned_now.date();
    if zoned_now.time() >= target_time {
        date = date.tomorrow().ok()?;
    }
    while digest.weekdays_only && matches!(date.weekday(), Weekday::Saturday | Weekday::Sunday) {
        date = date.tomorrow().ok()?;
    }

    let dt = date.at(digest.time.hour, digest.time.minute, 0, 0);
    let target_zoned = dt.to_zoned_datetime(digest.timezone.clone()).ok()?;
    Some((target_zoned.timestamp(), date.to_string()))
}

fn is_start_or_help_command(text: &str) -> bool {
    let Some(cmd) = text.split_whitespace().next() else {
        return false;
    };
    cmd == "/start" || cmd.starts_with("/start@") || cmd == "/help" || cmd.starts_with("/help@")
}

fn parse_new_command(text: &str) -> Option<Result<NewCommandArgs, &'static str>> {
    let trimmed = text.trim();
    let (first_line, rest) = match trimmed.split_once('\n') {
        Some((first, desc)) => (first.trim(), desc.trim()),
        None => (trimmed, ""),
    };

    let mut parts = first_line.split_whitespace();
    let cmd = parts.next()?;
    if cmd != "/new" && !cmd.starts_with("/new@") {
        return None;
    }

    let Some(repo_alias) = parts.next() else {
        return Some(Err(
            "Usage: <code>/new &lt;repo_alias&gt; &lt;label&gt; &lt;title&gt;</code>",
        ));
    };
    let Some(label) = parts.next() else {
        return Some(Err(
            "Usage: <code>/new &lt;repo_alias&gt; &lt;label&gt; &lt;title&gt;</code>",
        ));
    };
    let title: String = parts.collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        return Some(Err(
            "Usage: <code>/new &lt;repo_alias&gt; &lt;label&gt; &lt;title&gt;</code>",
        ));
    }

    Some(Ok(NewCommandArgs {
        repo_alias: repo_alias.to_owned(),
        label: label.to_owned(),
        title,
        description: rest.to_owned(),
    }))
}

fn parse_claim_callback(data: &str) -> Option<(&str, u64)> {
    let rest = data.strip_prefix("c:")?;
    let (repo_alias, num_str) = rest.split_once(':')?;
    let num = num_str.parse::<u64>().ok()?;
    Some((repo_alias, num))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DigestTime;
    use jiff::tz::TimeZone;

    #[test]
    fn digest_schedule_skips_weekends_and_advances_after_hour() {
        let cfg = DigestConfig {
            timezone: TimeZone::get("Asia/Jakarta").unwrap(),
            time: DigestTime { hour: 9, minute: 0 },
            weekdays_only: true,
            stale_days: 3,
            quiet_when_empty: false,
        };

        // Friday 2026-12-04 08:30+07:00 -> same day 09:00+07:00
        let fri_morning: Timestamp = "2026-12-04T08:30:00+07:00".parse().unwrap();
        let (_, date_key) = next_digest_run_after(fri_morning, &cfg).unwrap();
        assert_eq!(date_key, "2026-12-04");

        // Friday 2026-12-04 09:05+07:00 -> Monday 2026-12-07 09:00+07:00
        let fri_after: Timestamp = "2026-12-04T09:05:00+07:00".parse().unwrap();
        let (_, date_key) = next_digest_run_after(fri_after, &cfg).unwrap();
        assert_eq!(date_key, "2026-12-07");
    }

    #[test]
    fn parses_new_command_with_bot_suffix_and_description() {
        let parsed =
            parse_new_command("/new@atul_bot intel spec Add rate limiter\nNeeds 20/min cap")
                .unwrap()
                .unwrap();
        assert_eq!(parsed.repo_alias, "intel");
        assert_eq!(parsed.label, "spec");
        assert_eq!(parsed.title, "Add rate limiter");
        assert_eq!(parsed.description, "Needs 20/min cap");
    }
}
