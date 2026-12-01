use std::time::Duration;

use reqwest::StatusCode;
use serde::{Deserialize, Serialize};

use crate::domain::{RepoRef, WorkItem, WorkItemKind, WorkItemState};
use crate::forge::{Forge, ForgeError, ForgeFuture};

const GITEA_PAGE_LIMIT: usize = 50;

#[derive(Clone)]
pub struct GiteaForge {
    client: reqwest::Client,
    base_url: String,
    token: String,
}

#[derive(Debug, Deserialize)]
struct GiteaUser {
    login: String,
}

#[derive(Debug, Deserialize)]
struct GiteaLabel {
    id: i64,
    name: String,
}

#[derive(Debug, Deserialize)]
struct GiteaPullRequestMeta {
    #[serde(default)]
    merged: bool,
    #[serde(default)]
    draft: bool,
}

#[derive(Debug, Deserialize)]
struct GiteaIssue {
    number: u64,
    state: String,
    title: String,
    #[serde(default)]
    body: Option<String>,
    html_url: String,
    #[serde(default)]
    user: Option<GiteaUser>,
    #[serde(default)]
    assignee: Option<GiteaUser>,
    #[serde(default)]
    assignees: Option<Vec<GiteaUser>>,
    #[serde(default)]
    labels: Option<Vec<GiteaLabel>>,
    #[serde(default)]
    pull_request: Option<GiteaPullRequestMeta>,
    created_at: String,
    updated_at: String,
}

#[derive(Debug, Serialize)]
struct CreateIssueRequest<'a> {
    title: &'a str,
    body: &'a str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    labels: Vec<i64>,
}

#[derive(Debug, Serialize)]
struct AssigneesRequest<'a> {
    assignees: Vec<&'a str>,
}

impl GiteaForge {
    pub fn new(base_url: impl Into<String>, token: impl Into<String>) -> Result<Self, ForgeError> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self {
            client,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            token: token.into(),
        })
    }

    fn auth_header(&self) -> String {
        format!("token {}", self.token)
    }

    async fn fetch_repo_labels(&self, repo: &RepoRef) -> Result<Vec<GiteaLabel>, ForgeError> {
        let mut all = Vec::new();
        let mut page = 1usize;
        loop {
            let url = format!(
                "{}/api/v1/repos/{}/{}/labels",
                self.base_url, repo.owner, repo.name
            );
            let resp = self
                .client
                .get(&url)
                .header("Authorization", self.auth_header())
                .query(&[
                    ("limit", GITEA_PAGE_LIMIT.to_string()),
                    ("page", page.to_string()),
                ])
                .send()
                .await?;
            let batch: Vec<GiteaLabel> = parse_json_response(resp).await?;
            let count = batch.len();
            all.extend(batch);
            if count < GITEA_PAGE_LIMIT {
                break;
            }
            page += 1;
        }
        Ok(all)
    }

    async fn resolve_label_ids(
        &self,
        repo: &RepoRef,
        labels: &[String],
    ) -> Result<Vec<i64>, ForgeError> {
        if labels.is_empty() {
            return Ok(Vec::new());
        }
        let repo_labels = self.fetch_repo_labels(repo).await?;
        let mut ids = Vec::with_capacity(labels.len());
        for wanted in labels {
            let found = repo_labels
                .iter()
                .find(|l| l.name.eq_ignore_ascii_case(wanted))
                .ok_or_else(|| ForgeError::LabelNotFound {
                    repo: repo.full_name(),
                    label: wanted.clone(),
                })?;
            if !ids.contains(&found.id) {
                ids.push(found.id);
            }
        }
        Ok(ids)
    }

    async fn get_single_issue(
        &self,
        repo: &RepoRef,
        number: u64,
    ) -> Result<GiteaIssue, ForgeError> {
        let url = format!(
            "{}/api/v1/repos/{}/{}/issues/{number}",
            self.base_url, repo.owner, repo.name
        );
        let resp = self
            .client
            .get(&url)
            .header("Authorization", self.auth_header())
            .send()
            .await?;
        parse_json_response(resp).await
    }
}

impl Forge for GiteaForge {
    fn poll_work_items<'a>(
        &'a self,
        repo: &'a RepoRef,
        since: Option<&'a str>,
    ) -> ForgeFuture<'a, Vec<WorkItem>> {
        Box::pin(async move {
            let mut items = Vec::new();
            let mut page = 1usize;
            let url = format!(
                "{}/api/v1/repos/{}/{}/issues",
                self.base_url, repo.owner, repo.name
            );

            // Gitea hardcodes created_desc sorting, silently caps pages at 50 items,
            // and applies AND semantics to `labels`, so we drain all pages without label filters.
            loop {
                let mut query = vec![
                    ("state", "all".to_owned()),
                    ("limit", GITEA_PAGE_LIMIT.to_string()),
                    ("page", page.to_string()),
                ];
                if let Some(since_ts) = since {
                    query.push(("since", since_ts.to_owned()));
                }

                let resp = self
                    .client
                    .get(&url)
                    .header("Authorization", self.auth_header())
                    .query(&query)
                    .send()
                    .await?;
                let batch: Vec<GiteaIssue> = parse_json_response(resp).await?;
                let count = batch.len();
                for raw in batch {
                    items.push(into_work_item(repo, raw)?);
                }
                if count < GITEA_PAGE_LIMIT {
                    break;
                }
                page += 1;
            }

            Ok(items)
        })
    }

    fn create_issue<'a>(
        &'a self,
        repo: &'a RepoRef,
        title: &'a str,
        body: &'a str,
        labels: &'a [String],
    ) -> ForgeFuture<'a, WorkItem> {
        Box::pin(async move {
            let label_ids = self.resolve_label_ids(repo, labels).await?;
            let url = format!(
                "{}/api/v1/repos/{}/{}/issues",
                self.base_url, repo.owner, repo.name
            );
            let payload = CreateIssueRequest {
                title,
                body,
                labels: label_ids,
            };
            let resp = self
                .client
                .post(&url)
                .header("Authorization", self.auth_header())
                .json(&payload)
                .send()
                .await?;
            let created: GiteaIssue = parse_json_response(resp).await?;
            into_work_item(repo, created)
        })
    }

    fn claim_issue<'a>(
        &'a self,
        repo: &'a RepoRef,
        number: u64,
        forge_login: &'a str,
    ) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            let assignees_url = format!(
                "{}/api/v1/repos/{}/{}/issues/{number}/assignees",
                self.base_url, repo.owner, repo.name
            );
            let resp = self
                .client
                .post(&assignees_url)
                .header("Authorization", self.auth_header())
                .json(&AssigneesRequest {
                    assignees: vec![forge_login],
                })
                .send()
                .await?;

            let status = resp.status();
            if status.is_success() {
                return Ok(());
            }

            // Fallback for Gitea < 1.27 which lacks atomic POST .../assignees.
            if status == StatusCode::NOT_FOUND || status == StatusCode::METHOD_NOT_ALLOWED {
                let existing = self.get_single_issue(repo, number).await?;
                let mut merged = collect_assignees(existing.assignees, existing.assignee);
                if !merged
                    .iter()
                    .any(|login| login.eq_ignore_ascii_case(forge_login))
                {
                    merged.push(forge_login.to_owned());
                }
                let patch_url = format!(
                    "{}/api/v1/repos/{}/{}/issues/{number}",
                    self.base_url, repo.owner, repo.name
                );
                let patch_payload = serde_json::json!({ "assignees": merged });
                let patch_resp = self
                    .client
                    .patch(&patch_url)
                    .header("Authorization", self.auth_header())
                    .json(&patch_payload)
                    .send()
                    .await?;
                if patch_resp.status().is_success() {
                    return Ok(());
                }
                let code = patch_resp.status().as_u16();
                let body = patch_resp.text().await.unwrap_or_default();
                return Err(ForgeError::Api { status: code, body });
            }

            let body = resp.text().await.unwrap_or_default();
            Err(ForgeError::Api {
                status: status.as_u16(),
                body,
            })
        })
    }
}

async fn parse_json_response<T: for<'de> Deserialize<'de>>(
    resp: reqwest::Response,
) -> Result<T, ForgeError> {
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(ForgeError::Api {
            status: status.as_u16(),
            body,
        });
    }
    resp.json::<T>().await.map_err(ForgeError::from)
}

fn into_work_item(repo: &RepoRef, raw: GiteaIssue) -> Result<WorkItem, ForgeError> {
    let (kind, state, draft) = match raw.pull_request {
        Some(pr) => {
            let state = if pr.merged {
                WorkItemState::Merged
            } else if raw.state.eq_ignore_ascii_case("closed") {
                WorkItemState::Closed
            } else {
                WorkItemState::Open
            };
            (WorkItemKind::PullRequest, state, pr.draft)
        }
        None => {
            let state = if raw.state.eq_ignore_ascii_case("closed") {
                WorkItemState::Closed
            } else {
                WorkItemState::Open
            };
            (WorkItemKind::Issue, state, false)
        }
    };

    let created_at_unix = parse_rfc3339_unix(&raw.created_at)?;
    let updated_at_unix = parse_rfc3339_unix(&raw.updated_at)?;

    Ok(WorkItem {
        repo_alias: repo.alias.clone(),
        repo_full_name: repo.full_name(),
        number: raw.number,
        kind,
        state,
        title: raw.title,
        body: raw.body.unwrap_or_default(),
        html_url: raw.html_url,
        author: raw.user.map(|u| u.login).unwrap_or_default(),
        assignees: collect_assignees(raw.assignees, raw.assignee),
        labels: raw
            .labels
            .unwrap_or_default()
            .into_iter()
            .map(|l| l.name)
            .collect(),
        draft,
        created_at_unix,
        updated_at_unix,
        updated_at_raw: raw.updated_at,
    })
}

fn collect_assignees(
    assignees: Option<Vec<GiteaUser>>,
    fallback: Option<GiteaUser>,
) -> Vec<String> {
    let mut out: Vec<String> = assignees
        .unwrap_or_default()
        .into_iter()
        .map(|u| u.login)
        .collect();
    if out.is_empty()
        && let Some(user) = fallback
    {
        out.push(user.login);
    }
    out
}

fn parse_rfc3339_unix(raw: &str) -> Result<i64, ForgeError> {
    raw.parse::<jiff::Timestamp>()
        .map(|ts| ts.as_second())
        .map_err(|e| ForgeError::Parse(format!("invalid timestamp `{raw}`: {e}")))
}
