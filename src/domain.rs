use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoRef {
    pub alias: String,
    pub owner: String,
    pub name: String,
}

impl RepoRef {
    #[must_use]
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkItemKind {
    Issue,
    PullRequest,
}

impl WorkItemKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Issue => "issue",
            Self::PullRequest => "pull_request",
        }
    }

    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "issue" => Ok(Self::Issue),
            "pull_request" => Ok(Self::PullRequest),
            other => Err(format!("unknown work item kind: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkItemState {
    Open,
    Closed,
    Merged,
}

impl WorkItemState {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
            Self::Merged => "merged",
        }
    }

    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "open" => Ok(Self::Open),
            "closed" => Ok(Self::Closed),
            "merged" => Ok(Self::Merged),
            other => Err(format!("unknown work item state: {other}")),
        }
    }
}

#[must_use]
pub fn repo_display_name<'a>(repo_full_name: &'a str, repo_alias: &'a str) -> &'a str {
    repo_full_name
        .rsplit('/')
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(repo_alias)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkItem {
    pub repo_alias: String,
    pub repo_full_name: String,
    pub number: u64,
    pub kind: WorkItemKind,
    pub state: WorkItemState,
    pub title: String,
    pub body: String,
    pub html_url: String,
    pub author: String,
    pub assignees: Vec<String>,
    pub labels: Vec<String>,
    pub draft: bool,
    pub created_at_unix: i64,
    pub updated_at_unix: i64,
    pub updated_at_raw: String,
}

impl WorkItem {
    #[must_use]
    pub fn repo_display_name(&self) -> &str {
        repo_display_name(&self.repo_full_name, &self.repo_alias)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedPr {
    pub number: u64,
    pub title: String,
    pub html_url: String,
    pub state: WorkItemState,
    pub draft: bool,
    pub author: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TopicTarget {
    General,
    Topic(i64),
}

impl TopicTarget {
    /// Converts a configured or stored topic ID into a `TopicTarget`.
    ///
    /// Telegram reserves `1` internally for the General topic and rejects
    /// `message_thread_id = 1` with HTTP 400; `None` represents General.
    pub fn from_optional_id(id: Option<i64>) -> Result<Self, String> {
        match id {
            None => Ok(Self::General),
            Some(1) => Err(
                "topic_id = 1 is forbidden because Telegram rejects message_thread_id = 1; omit topic_id for General"
                    .to_owned(),
            ),
            Some(n) if n <= 0 => Err(format!("topic_id must be > 1, got {n}")),
            Some(n) => Ok(Self::Topic(n)),
        }
    }

    #[must_use]
    pub fn as_api_thread_id(self) -> Option<i64> {
        match self {
            Self::General => None,
            Self::Topic(id) => Some(id),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteKind {
    Issue,
    PullRequest,
    Any,
}

impl RouteKind {
    #[must_use]
    pub fn matches(self, kind: WorkItemKind) -> bool {
        match self {
            Self::Any => true,
            Self::Issue => kind == WorkItemKind::Issue,
            Self::PullRequest => kind == WorkItemKind::PullRequest,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicRoute {
    pub repos: Vec<String>,
    pub kind: RouteKind,
    pub labels: Vec<String>,
    pub target: TopicTarget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MemberRole {
    Lead,
    #[default]
    Member,
}

impl MemberRole {
    #[must_use]
    pub fn is_lead(self) -> bool {
        matches!(self, Self::Lead)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub telegram_id: i64,
    pub telegram_username: Option<String>,
    pub forge_login: String,
    pub role: MemberRole,
}

#[derive(Debug, Clone, Default)]
pub struct MemberMap {
    by_tg_id: HashMap<i64, Member>,
    by_forge_lower: HashMap<String, Member>,
}

impl MemberMap {
    pub fn new(members: Vec<Member>) -> Result<Self, String> {
        let mut by_tg_id = HashMap::with_capacity(members.len());
        let mut by_forge_lower = HashMap::with_capacity(members.len());
        let mut seen_tg = HashSet::new();
        for mut member in members {
            let login = member.forge_login.trim().to_owned();
            if login.is_empty() {
                return Err("member forge_login must not be empty".to_owned());
            }
            member.forge_login = login;
            member.telegram_username = member
                .telegram_username
                .as_deref()
                .map(|u| u.trim().trim_start_matches('@').to_owned())
                .filter(|u| !u.is_empty());

            if !seen_tg.insert(member.telegram_id) {
                return Err(format!(
                    "duplicate member telegram_id: {}",
                    member.telegram_id
                ));
            }
            let lower = member.forge_login.to_ascii_lowercase();
            if by_forge_lower.contains_key(&lower) {
                return Err(format!(
                    "duplicate member forge_login: {}",
                    member.forge_login
                ));
            }
            by_forge_lower.insert(lower, member.clone());
            by_tg_id.insert(member.telegram_id, member);
        }
        Ok(Self {
            by_tg_id,
            by_forge_lower,
        })
    }

    #[must_use]
    pub fn by_telegram_id(&self, telegram_id: i64) -> Option<&Member> {
        self.by_tg_id.get(&telegram_id)
    }

    #[must_use]
    pub fn by_forge_login(&self, forge_login: &str) -> Option<&Member> {
        self.by_forge_lower.get(&forge_login.to_ascii_lowercase())
    }

    #[must_use]
    pub fn display_assignee(&self, forge_login: &str) -> String {
        if let Some(member) = self.by_forge_login(forge_login)
            && let Some(username) = &member.telegram_username
        {
            return format!("@{username}");
        }
        forge_login.to_owned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestItem {
    pub repo_alias: String,
    pub repo_full_name: String,
    pub number: u64,
    pub kind: WorkItemKind,
    pub draft: bool,
    pub title: String,
    pub html_url: String,
    pub author: String,
    pub assignees: Vec<String>,
    pub updated_at_unix: i64,
}

impl DigestItem {
    #[must_use]
    pub fn repo_display_name(&self) -> &str {
        repo_display_name(&self.repo_full_name, &self.repo_alias)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestSummary {
    pub now_unix: i64,
    pub stale_days: u32,
    pub unassigned: Vec<DigestItem>,
    pub in_progress: Vec<DigestItem>,
    pub draft_prs: Vec<DigestItem>,
    pub prs_waiting_review: Vec<DigestItem>,
    pub stale: Vec<DigestItem>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CockpitStats {
    pub open_issues: usize,
    pub unassigned_issues: usize,
    pub in_progress_issues: usize,
    pub in_review_issues: usize,
    pub prs_waiting_review: usize,
    pub draft_prs: usize,
    pub stale_items: usize,
    pub assigned_to_me: usize,
}
