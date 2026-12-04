use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, OptionalExtension, params};
use thiserror::Error;

use crate::domain::{
    CockpitStats, DigestItem, DigestSummary, LinkedPr, TopicTarget, WorkItem, WorkItemKind,
    WorkItemState,
};

#[derive(Debug, Error)]
pub enum StateError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("sqlite join error: {0}")]
    Join(#[from] tokio::task::JoinError),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid stored data: {0}")]
    CorruptData(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LivingCardRecord {
    pub repo_alias: String,
    pub number: u64,
    pub chat_id: i64,
    pub topic: TopicTarget,
    pub message_id: i64,
    pub content_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DmDraft {
    pub telegram_id: i64,
    pub chat_id: i64,
    pub prompt_message_id: i64,
    pub label: String,
    pub repo_alias: String,
    pub updated_at_unix: i64,
}

#[derive(Clone)]
pub struct StateStore {
    conn: Arc<Mutex<Connection>>,
}

impl StateStore {
    pub async fn open(path: &Path) -> Result<Self, StateError> {
        let path_buf = path.to_path_buf();
        let conn = tokio::task::spawn_blocking(move || -> Result<Connection, StateError> {
            if let Some(parent) = path_buf.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent).map_err(|e| {
                    StateError::CorruptData(format!(
                        "failed to create parent directory {}: {e}",
                        parent.display()
                    ))
                })?;
            }
            let conn = Connection::open(&path_buf)?;
            init_schema(&conn)?;
            Ok(conn)
        })
        .await??;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub async fn open_in_memory() -> Result<Self, StateError> {
        let conn = tokio::task::spawn_blocking(|| -> Result<Connection, StateError> {
            let conn = Connection::open_in_memory()?;
            init_schema(&conn)?;
            Ok(conn)
        })
        .await??;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    async fn with_conn<F, T>(&self, f: F) -> Result<T, StateError>
    where
        F: FnOnce(&mut Connection) -> Result<T, StateError> + Send + 'static,
        T: Send + 'static,
    {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let mut guard = conn
                .lock()
                .map_err(|_| StateError::CorruptData("sqlite mutex poisoned".to_owned()))?;
            f(&mut guard)
        })
        .await?
    }

    pub async fn get_poll_cursor(&self, repo_alias: &str) -> Result<Option<String>, StateError> {
        let repo = repo_alias.to_owned();
        self.with_conn(move |conn| {
            let val = conn
                .query_row(
                    "SELECT last_updated_at FROM poll_cursors WHERE repo_alias = ?1",
                    params![repo],
                    |row| row.get::<_, String>(0),
                )
                .optional()?;
            Ok(val)
        })
        .await
    }

    pub async fn set_poll_cursor(
        &self,
        repo_alias: &str,
        updated_at: &str,
    ) -> Result<(), StateError> {
        let repo = repo_alias.to_owned();
        let ts = updated_at.to_owned();
        self.with_conn(move |conn| {
            conn.execute(
                "INSERT INTO poll_cursors (repo_alias, last_updated_at) VALUES (?1, ?2)
                 ON CONFLICT(repo_alias) DO UPDATE SET last_updated_at = excluded.last_updated_at",
                params![repo, ts],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn upsert_work_item(&self, item: &WorkItem) -> Result<(), StateError> {
        let item = item.clone();
        self.with_conn(move |conn| {
            let assignees_json = serde_json::to_string(&item.assignees)?;
            let labels_json = serde_json::to_string(&item.labels)?;
            conn.execute(
                "INSERT INTO work_items (
                    repo_alias, repo_full_name, number, kind, state, title, body, html_url,
                    author, assignees_json, labels_json, draft, created_at_unix,
                    updated_at_unix, updated_at_raw
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
                 ON CONFLICT(repo_alias, number) DO UPDATE SET
                    repo_full_name = excluded.repo_full_name,
                    kind = excluded.kind,
                    state = excluded.state,
                    title = excluded.title,
                    body = excluded.body,
                    html_url = excluded.html_url,
                    author = excluded.author,
                    assignees_json = excluded.assignees_json,
                    labels_json = excluded.labels_json,
                    draft = excluded.draft,
                    created_at_unix = excluded.created_at_unix,
                    updated_at_unix = excluded.updated_at_unix,
                    updated_at_raw = excluded.updated_at_raw",
                params![
                    item.repo_alias,
                    item.repo_full_name,
                    item.number as i64,
                    item.kind.as_str(),
                    item.state.as_str(),
                    item.title,
                    item.body,
                    item.html_url,
                    item.author,
                    assignees_json,
                    labels_json,
                    i64::from(item.draft),
                    item.created_at_unix,
                    item.updated_at_unix,
                    item.updated_at_raw,
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn get_work_item(
        &self,
        repo_alias: &str,
        number: u64,
    ) -> Result<Option<WorkItem>, StateError> {
        let repo = repo_alias.to_owned();
        self.with_conn(move |conn| {
            let row = conn
                .query_row(
                    "SELECT repo_alias, repo_full_name, number, kind, state, title, body, html_url,
                            author, assignees_json, labels_json, draft, created_at_unix,
                            updated_at_unix, updated_at_raw
                     FROM work_items
                     WHERE repo_alias = ?1 AND number = ?2",
                    params![repo, number as i64],
                    row_to_work_item,
                )
                .optional()?;
            match row {
                Some(res) => Ok(Some(res?)),
                None => Ok(None),
            }
        })
        .await
    }

    /// Replaces the issue links for a PR and returns all affected issue numbers
    /// (both previously linked and newly linked) so their cards refresh.
    pub async fn replace_pr_links(
        &self,
        repo_alias: &str,
        pr_number: u64,
        issue_numbers: &[u64],
    ) -> Result<Vec<u64>, StateError> {
        let repo = repo_alias.to_owned();
        let new_issues: Vec<u64> = issue_numbers.to_vec();
        self.with_conn(move |conn| {
            let tx = conn.transaction()?;
            let mut affected = BTreeSet::new();

            {
                let mut stmt = tx.prepare(
                    "SELECT issue_number FROM pr_issue_links
                     WHERE repo_alias = ?1 AND pr_number = ?2",
                )?;
                let rows =
                    stmt.query_map(params![repo, pr_number as i64], |r| r.get::<_, i64>(0))?;
                for row in rows {
                    affected.insert(row? as u64);
                }
            }

            tx.execute(
                "DELETE FROM pr_issue_links WHERE repo_alias = ?1 AND pr_number = ?2",
                params![repo, pr_number as i64],
            )?;

            for issue_num in &new_issues {
                tx.execute(
                    "INSERT OR IGNORE INTO pr_issue_links (repo_alias, pr_number, issue_number)
                     VALUES (?1, ?2, ?3)",
                    params![repo, pr_number as i64, *issue_num as i64],
                )?;
                affected.insert(*issue_num);
            }

            tx.commit()?;
            Ok(affected.into_iter().collect())
        })
        .await
    }

    pub async fn linked_prs_for_issue(
        &self,
        repo_alias: &str,
        issue_number: u64,
    ) -> Result<Vec<LinkedPr>, StateError> {
        let repo = repo_alias.to_owned();
        self.with_conn(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT w.number, w.title, w.html_url, w.state, w.draft, w.author
                 FROM pr_issue_links l
                 JOIN work_items w
                   ON w.repo_alias = l.repo_alias AND w.number = l.pr_number
                 WHERE l.repo_alias = ?1 AND l.issue_number = ?2
                 ORDER BY w.number ASC",
            )?;
            let rows = stmt.query_map(params![repo, issue_number as i64], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })?;

            let mut out = Vec::new();
            for row in rows {
                let (number, title, html_url, state_str, draft, author) = row?;
                let state = WorkItemState::parse(&state_str).map_err(StateError::CorruptData)?;
                out.push(LinkedPr {
                    number: number as u64,
                    title,
                    html_url,
                    state,
                    draft: draft != 0,
                    author,
                });
            }
            Ok(out)
        })
        .await
    }

    pub async fn get_living_card(
        &self,
        repo_alias: &str,
        number: u64,
    ) -> Result<Option<LivingCardRecord>, StateError> {
        let repo = repo_alias.to_owned();
        self.with_conn(move |conn| {
            let row = conn
                .query_row(
                    "SELECT repo_alias, number, chat_id, topic_id, message_id, content_hash
                     FROM living_cards
                     WHERE repo_alias = ?1 AND number = ?2",
                    params![repo, number as i64],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, Option<i64>>(3)?,
                            r.get::<_, i64>(4)?,
                            r.get::<_, String>(5)?,
                        ))
                    },
                )
                .optional()?;

            match row {
                None => Ok(None),
                Some((repo_alias, number, chat_id, topic_id, message_id, content_hash)) => {
                    let topic =
                        TopicTarget::from_optional_id(topic_id).map_err(StateError::CorruptData)?;
                    Ok(Some(LivingCardRecord {
                        repo_alias,
                        number: number as u64,
                        chat_id,
                        topic,
                        message_id,
                        content_hash,
                    }))
                }
            }
        })
        .await
    }

    pub async fn upsert_living_card(&self, card: &LivingCardRecord) -> Result<(), StateError> {
        let card = card.clone();
        self.with_conn(move |conn| {
            conn.execute(
                "INSERT INTO living_cards (
                    repo_alias, number, chat_id, topic_id, message_id, content_hash
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(repo_alias, number) DO UPDATE SET
                    chat_id = excluded.chat_id,
                    topic_id = excluded.topic_id,
                    message_id = excluded.message_id,
                    content_hash = excluded.content_hash",
                params![
                    card.repo_alias,
                    card.number as i64,
                    card.chat_id,
                    card.topic.as_api_thread_id(),
                    card.message_id,
                    card.content_hash,
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn list_living_cards(&self) -> Result<Vec<(String, u64)>, StateError> {
        self.with_conn(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT repo_alias, number
                 FROM living_cards
                 ORDER BY repo_alias ASC, number ASC",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
            let mut cards = Vec::new();
            for row in rows {
                let (repo_alias, number) = row?;
                cards.push((repo_alias, number as u64));
            }
            Ok(cards)
        })
        .await
    }

    pub async fn get_meta(&self, key: &str) -> Result<Option<String>, StateError> {
        let key = key.to_owned();
        self.with_conn(move |conn| {
            let val = conn
                .query_row(
                    "SELECT value FROM kv_meta WHERE key = ?1",
                    params![key],
                    |r| r.get::<_, String>(0),
                )
                .optional()?;
            Ok(val)
        })
        .await
    }

    pub async fn set_meta(&self, key: &str, value: &str) -> Result<(), StateError> {
        let key = key.to_owned();
        let value = value.to_owned();
        self.with_conn(move |conn| {
            conn.execute(
                "INSERT INTO kv_meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn query_digest_summary(
        &self,
        now_unix: i64,
        stale_days: u32,
    ) -> Result<DigestSummary, StateError> {
        self.with_conn(move |conn| {
            let sql = format!(
                "SELECT w.repo_alias, w.repo_full_name, w.number, w.kind, w.title, w.html_url,
                        w.author, w.assignees_json, w.draft, w.updated_at_unix,
                        {HAS_OPEN_READY_PR_SQL} AS has_open_ready_pr
                 FROM work_items w
                 WHERE w.state = 'open'
                 ORDER BY w.updated_at_unix ASC, w.repo_alias ASC, w.number ASC"
            );
            let mut stmt = conn.prepare(&sql)?;

            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, i64>(8)?,
                    r.get::<_, i64>(9)?,
                    r.get::<_, i64>(10)?,
                ))
            })?;

            let stale_cutoff = now_unix - i64::from(stale_days) * 86_400;
            let mut unassigned = Vec::new();
            let mut in_progress = Vec::new();
            let mut draft_prs = Vec::new();
            let mut prs_waiting_review = Vec::new();
            let mut stale = Vec::new();

            for row in rows {
                let (
                    repo_alias,
                    repo_full_name,
                    number,
                    kind_str,
                    title,
                    html_url,
                    author,
                    assignees_json,
                    draft,
                    updated_at_unix,
                    has_open_ready_pr,
                ) = row?;
                let kind = WorkItemKind::parse(&kind_str).map_err(StateError::CorruptData)?;
                let assignees: Vec<String> = serde_json::from_str(&assignees_json)?;
                let draft = draft != 0;
                let stage = classify_open_item(kind, &assignees, draft, has_open_ready_pr != 0);
                let item = DigestItem {
                    repo_alias,
                    repo_full_name,
                    number: number as u64,
                    kind,
                    draft,
                    title,
                    html_url,
                    author,
                    assignees,
                    updated_at_unix,
                };
                match stage {
                    OpenStage::Unassigned => unassigned.push(item.clone()),
                    OpenStage::InProgress => in_progress.push(item.clone()),
                    OpenStage::DraftPr => draft_prs.push(item.clone()),
                    OpenStage::PrWaitingReview => prs_waiting_review.push(item.clone()),
                    OpenStage::InReview => {}
                }
                if stage != OpenStage::InReview && item.updated_at_unix <= stale_cutoff {
                    stale.push(item);
                }
            }

            Ok(DigestSummary {
                now_unix,
                stale_days,
                unassigned,
                in_progress,
                draft_prs,
                prs_waiting_review,
                stale,
            })
        })
        .await
    }

    pub async fn query_cockpit_stats(
        &self,
        forge_login: &str,
        now_unix: i64,
        stale_days: u32,
    ) -> Result<CockpitStats, StateError> {
        let login_lower = forge_login.to_ascii_lowercase();
        self.with_conn(move |conn| {
            let sql = format!(
                "SELECT w.kind, w.assignees_json, w.draft, w.updated_at_unix,
                        {HAS_OPEN_READY_PR_SQL} AS has_open_ready_pr
                 FROM work_items w
                 WHERE w.state = 'open'"
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })?;

            let stale_cutoff = now_unix - i64::from(stale_days) * 86_400;
            let mut stats = CockpitStats::default();

            for row in rows {
                let (kind_str, assignees_json, draft, updated_at_unix, has_open_ready_pr) = row?;
                let kind = WorkItemKind::parse(&kind_str).map_err(StateError::CorruptData)?;
                let assignees: Vec<String> = serde_json::from_str(&assignees_json)?;
                let stage =
                    classify_open_item(kind, &assignees, draft != 0, has_open_ready_pr != 0);

                match stage {
                    OpenStage::Unassigned => {
                        stats.open_issues += 1;
                        stats.unassigned_issues += 1;
                    }
                    OpenStage::InProgress => {
                        stats.open_issues += 1;
                        stats.in_progress_issues += 1;
                    }
                    OpenStage::InReview => {
                        stats.open_issues += 1;
                        stats.in_review_issues += 1;
                    }
                    OpenStage::DraftPr => {
                        stats.draft_prs += 1;
                    }
                    OpenStage::PrWaitingReview => {
                        stats.prs_waiting_review += 1;
                    }
                }
                if stage != OpenStage::InReview && updated_at_unix <= stale_cutoff {
                    stats.stale_items += 1;
                }
                if !login_lower.is_empty()
                    && assignees
                        .iter()
                        .any(|a| a.to_ascii_lowercase() == login_lower)
                {
                    stats.assigned_to_me += 1;
                }
            }

            Ok(stats)
        })
        .await
    }

    pub async fn upsert_dm_draft(&self, draft: &DmDraft) -> Result<(), StateError> {
        let draft = draft.clone();
        self.with_conn(move |conn| {
            conn.execute(
                "INSERT INTO dm_drafts (
                    telegram_id, chat_id, prompt_message_id, label, repo_alias, updated_at_unix
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(telegram_id) DO UPDATE SET
                    chat_id = excluded.chat_id,
                    prompt_message_id = excluded.prompt_message_id,
                    label = excluded.label,
                    repo_alias = excluded.repo_alias,
                    updated_at_unix = excluded.updated_at_unix",
                params![
                    draft.telegram_id,
                    draft.chat_id,
                    draft.prompt_message_id,
                    draft.label,
                    draft.repo_alias,
                    draft.updated_at_unix,
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn get_dm_draft(&self, telegram_id: i64) -> Result<Option<DmDraft>, StateError> {
        self.with_conn(move |conn| {
            let row = conn
                .query_row(
                    "SELECT telegram_id, chat_id, prompt_message_id, label, repo_alias, updated_at_unix
                     FROM dm_drafts
                     WHERE telegram_id = ?1",
                    params![telegram_id],
                    |r| {
                        Ok(DmDraft {
                            telegram_id: r.get(0)?,
                            chat_id: r.get(1)?,
                            prompt_message_id: r.get(2)?,
                            label: r.get(3)?,
                            repo_alias: r.get(4)?,
                            updated_at_unix: r.get(5)?,
                        })
                    },
                )
                .optional()?;
            Ok(row)
        })
        .await
    }

    pub async fn clear_dm_draft(&self, telegram_id: i64) -> Result<(), StateError> {
        self.with_conn(move |conn| {
            conn.execute(
                "DELETE FROM dm_drafts WHERE telegram_id = ?1",
                params![telegram_id],
            )?;
            Ok(())
        })
        .await
    }
}

const HAS_OPEN_READY_PR_SQL: &str = "(w.kind = 'issue' AND EXISTS (
    SELECT 1
    FROM pr_issue_links l
    JOIN work_items pr
      ON pr.repo_alias = l.repo_alias AND pr.number = l.pr_number
    WHERE l.repo_alias = w.repo_alias
      AND l.issue_number = w.number
      AND pr.kind = 'pull_request'
      AND pr.state = 'open'
      AND pr.draft = 0
))";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenStage {
    Unassigned,
    InProgress,
    InReview,
    DraftPr,
    PrWaitingReview,
}

fn classify_open_item(
    kind: WorkItemKind,
    assignees: &[String],
    draft: bool,
    has_open_ready_pr: bool,
) -> OpenStage {
    match kind {
        WorkItemKind::Issue => {
            if has_open_ready_pr {
                OpenStage::InReview
            } else if !assignees.is_empty() {
                OpenStage::InProgress
            } else {
                OpenStage::Unassigned
            }
        }
        WorkItemKind::PullRequest => {
            if draft {
                OpenStage::DraftPr
            } else {
                OpenStage::PrWaitingReview
            }
        }
    }
}

fn init_schema(conn: &Connection) -> Result<(), StateError> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;

         CREATE TABLE IF NOT EXISTS poll_cursors (
             repo_alias TEXT PRIMARY KEY,
             last_updated_at TEXT NOT NULL
         );

         CREATE TABLE IF NOT EXISTS work_items (
             repo_alias TEXT NOT NULL,
             number INTEGER NOT NULL,
             repo_full_name TEXT NOT NULL,
             kind TEXT NOT NULL,
             state TEXT NOT NULL,
             title TEXT NOT NULL,
             body TEXT NOT NULL,
             html_url TEXT NOT NULL,
             author TEXT NOT NULL,
             assignees_json TEXT NOT NULL,
             labels_json TEXT NOT NULL,
             draft INTEGER NOT NULL,
             created_at_unix INTEGER NOT NULL,
             updated_at_unix INTEGER NOT NULL,
             updated_at_raw TEXT NOT NULL,
             PRIMARY KEY (repo_alias, number)
         );

         CREATE TABLE IF NOT EXISTS pr_issue_links (
             repo_alias TEXT NOT NULL,
             pr_number INTEGER NOT NULL,
             issue_number INTEGER NOT NULL,
             PRIMARY KEY (repo_alias, pr_number, issue_number)
         );

         CREATE TABLE IF NOT EXISTS living_cards (
             repo_alias TEXT NOT NULL,
             number INTEGER NOT NULL,
             chat_id INTEGER NOT NULL,
             topic_id INTEGER NULL,
             message_id INTEGER NOT NULL,
             content_hash TEXT NOT NULL,
             PRIMARY KEY (repo_alias, number)
         );

         CREATE TABLE IF NOT EXISTS kv_meta (
             key TEXT PRIMARY KEY,
             value TEXT NOT NULL
         );

         CREATE TABLE IF NOT EXISTS dm_drafts (
             telegram_id INTEGER PRIMARY KEY,
             chat_id INTEGER NOT NULL,
             prompt_message_id INTEGER NOT NULL,
             label TEXT NOT NULL,
             repo_alias TEXT NOT NULL,
             updated_at_unix INTEGER NOT NULL
         );",
    )?;
    Ok(())
}

fn row_to_work_item(r: &rusqlite::Row<'_>) -> rusqlite::Result<Result<WorkItem, StateError>> {
    let repo_alias: String = r.get(0)?;
    let repo_full_name: String = r.get(1)?;
    let number: i64 = r.get(2)?;
    let kind_str: String = r.get(3)?;
    let state_str: String = r.get(4)?;
    let title: String = r.get(5)?;
    let body: String = r.get(6)?;
    let html_url: String = r.get(7)?;
    let author: String = r.get(8)?;
    let assignees_json: String = r.get(9)?;
    let labels_json: String = r.get(10)?;
    let draft: i64 = r.get(11)?;
    let created_at_unix: i64 = r.get(12)?;
    let updated_at_unix: i64 = r.get(13)?;
    let updated_at_raw: String = r.get(14)?;

    Ok((|| {
        Ok(WorkItem {
            repo_alias,
            repo_full_name,
            number: number as u64,
            kind: WorkItemKind::parse(&kind_str).map_err(StateError::CorruptData)?,
            state: WorkItemState::parse(&state_str).map_err(StateError::CorruptData)?,
            title,
            body,
            html_url,
            author,
            assignees: serde_json::from_str(&assignees_json)?,
            labels: serde_json::from_str(&labels_json)?,
            draft: draft != 0,
            created_at_unix,
            updated_at_unix,
            updated_at_raw,
        })
    })())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_issue(number: u64, assignees: Vec<&str>, updated_at_unix: i64) -> WorkItem {
        WorkItem {
            repo_alias: "intel".to_owned(),
            repo_full_name: "org/intelligence".to_owned(),
            number,
            kind: WorkItemKind::Issue,
            state: WorkItemState::Open,
            title: format!("Issue #{number}"),
            body: String::new(),
            html_url: format!("https://git.example.com/issues/{number}"),
            author: "raihan".to_owned(),
            assignees: assignees.into_iter().map(str::to_owned).collect(),
            labels: vec!["spec".to_owned()],
            draft: false,
            created_at_unix: 100,
            updated_at_unix,
            updated_at_raw: "2026-12-01T00:00:00Z".to_owned(),
        }
    }

    #[tokio::test]
    async fn stores_general_and_topic_living_cards_and_pr_links() {
        let store = StateStore::open_in_memory().await.unwrap();

        let general_card = LivingCardRecord {
            repo_alias: "intel".to_owned(),
            number: 1,
            chat_id: -1001,
            topic: TopicTarget::General,
            message_id: 50,
            content_hash: "h1".to_owned(),
        };
        store.upsert_living_card(&general_card).await.unwrap();
        assert_eq!(
            store.get_living_card("intel", 1).await.unwrap(),
            Some(general_card)
        );

        let topic_card = LivingCardRecord {
            repo_alias: "intel".to_owned(),
            number: 2,
            chat_id: -1001,
            topic: TopicTarget::Topic(42),
            message_id: 51,
            content_hash: "h2".to_owned(),
        };
        store.upsert_living_card(&topic_card).await.unwrap();
        assert_eq!(
            store.get_living_card("intel", 2).await.unwrap(),
            Some(topic_card)
        );
        assert_eq!(
            store.list_living_cards().await.unwrap(),
            vec![("intel".to_owned(), 1), ("intel".to_owned(), 2)]
        );

        let issue = sample_issue(1, vec![], 1_000);
        store.upsert_work_item(&issue).await.unwrap();
        let mut pr = sample_issue(10, vec!["bob"], 2_000);
        pr.kind = WorkItemKind::PullRequest;
        store.upsert_work_item(&pr).await.unwrap();

        assert_eq!(
            store.replace_pr_links("intel", 10, &[1]).await.unwrap(),
            vec![1]
        );
        assert_eq!(
            store.linked_prs_for_issue("intel", 1).await.unwrap().len(),
            1
        );
        assert_eq!(
            store.replace_pr_links("intel", 10, &[2]).await.unwrap(),
            vec![1, 2]
        );
        assert!(
            store
                .linked_prs_for_issue("intel", 1)
                .await
                .unwrap()
                .is_empty()
        );

        let digest = store.query_digest_summary(300_000, 3).await.unwrap();
        assert_eq!(digest.unassigned.len(), 1);
        assert_eq!(digest.unassigned[0].repo_display_name(), "intelligence");
        assert!(digest.in_progress.is_empty());
        assert!(digest.draft_prs.is_empty());
        assert_eq!(digest.prs_waiting_review.len(), 1);
        assert_eq!(digest.stale.len(), 2);
    }

    #[tokio::test]
    async fn classifies_digest_and_cockpit_stats_across_all_open_stages() {
        let store = StateStore::open_in_memory().await.unwrap();
        let now = 500_000;
        let fresh = now - 10_000;
        let stale_ts = now - 4 * 86_400;

        // #1: Unassigned & stale
        store
            .upsert_work_item(&sample_issue(1, vec![], stale_ts))
            .await
            .unwrap();
        // #2: Claimed without PR & stale -> In Progress + Stale
        store
            .upsert_work_item(&sample_issue(2, vec!["bob"], stale_ts))
            .await
            .unwrap();
        // #3: Claimed + linked only to draft PR #10 -> stays In Progress (fresh)
        store
            .upsert_work_item(&sample_issue(3, vec!["alice"], fresh))
            .await
            .unwrap();
        let mut draft_pr = sample_issue(10, vec![], fresh);
        draft_pr.kind = WorkItemKind::PullRequest;
        draft_pr.draft = true;
        store.upsert_work_item(&draft_pr).await.unwrap();
        store.replace_pr_links("intel", 10, &[3]).await.unwrap();

        // #4: Claimed + linked to open ready PR #11 -> In Review (excluded from In Progress & Stale)
        store
            .upsert_work_item(&sample_issue(4, vec!["alice"], stale_ts))
            .await
            .unwrap();
        let mut ready_pr = sample_issue(11, vec![], fresh);
        ready_pr.kind = WorkItemKind::PullRequest;
        ready_pr.draft = false;
        store.upsert_work_item(&ready_pr).await.unwrap();
        store.replace_pr_links("intel", 11, &[4]).await.unwrap();

        let digest = store.query_digest_summary(now, 3).await.unwrap();
        assert_eq!(
            digest
                .unassigned
                .iter()
                .map(|i| i.number)
                .collect::<Vec<_>>(),
            vec![1]
        );
        assert_eq!(
            digest
                .in_progress
                .iter()
                .map(|i| i.number)
                .collect::<Vec<_>>(),
            vec![2, 3]
        );
        assert_eq!(
            digest
                .draft_prs
                .iter()
                .map(|i| i.number)
                .collect::<Vec<_>>(),
            vec![10]
        );
        assert_eq!(
            digest
                .prs_waiting_review
                .iter()
                .map(|i| i.number)
                .collect::<Vec<_>>(),
            vec![11]
        );
        assert_eq!(
            digest.stale.iter().map(|i| i.number).collect::<Vec<_>>(),
            vec![1, 2]
        );

        let stats = store.query_cockpit_stats("alice", now, 3).await.unwrap();
        assert_eq!(
            stats,
            CockpitStats {
                open_issues: 4,
                unassigned_issues: 1,
                in_progress_issues: 2,
                in_review_issues: 1,
                prs_waiting_review: 1,
                draft_prs: 1,
                stale_items: 2,
                assigned_to_me: 2,
            }
        );
    }

    #[tokio::test]
    async fn manages_dm_draft_lifecycle() {
        let store = StateStore::open_in_memory().await.unwrap();
        assert!(store.get_dm_draft(101).await.unwrap().is_none());

        let first = DmDraft {
            telegram_id: 101,
            chat_id: 101,
            prompt_message_id: 55,
            label: "spec".to_owned(),
            repo_alias: "intel".to_owned(),
            updated_at_unix: 1_000,
        };
        store.upsert_dm_draft(&first).await.unwrap();
        assert_eq!(store.get_dm_draft(101).await.unwrap(), Some(first));

        let updated = DmDraft {
            telegram_id: 101,
            chat_id: 101,
            prompt_message_id: 56,
            label: "optimasi".to_owned(),
            repo_alias: "agents".to_owned(),
            updated_at_unix: 1_200,
        };
        store.upsert_dm_draft(&updated).await.unwrap();
        assert_eq!(store.get_dm_draft(101).await.unwrap(), Some(updated));

        store.clear_dm_draft(101).await.unwrap();
        assert!(store.get_dm_draft(101).await.unwrap().is_none());
    }
}
