pub mod gitea;

use std::future::Future;
use std::pin::Pin;

use thiserror::Error;

use crate::domain::{RepoRef, WorkItem};

pub type ForgeFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, ForgeError>> + Send + 'a>>;

#[derive(Debug, Error)]
pub enum ForgeError {
    #[error("HTTP error calling Forge: {0}")]
    Http(#[from] reqwest::Error),
    #[error("Forge API returned HTTP {status}: {body}")]
    Api { status: u16, body: String },
    #[error("label `{label}` not found on repo `{repo}`")]
    LabelNotFound { repo: String, label: String },
    #[error("invalid Forge payload: {0}")]
    Parse(String),
}

pub trait Forge: Send + Sync {
    fn poll_work_items<'a>(
        &'a self,
        repo: &'a RepoRef,
        since: Option<&'a str>,
    ) -> ForgeFuture<'a, Vec<WorkItem>>;

    fn create_issue<'a>(
        &'a self,
        repo: &'a RepoRef,
        title: &'a str,
        body: &'a str,
        labels: &'a [String],
    ) -> ForgeFuture<'a, WorkItem>;

    fn claim_issue<'a>(
        &'a self,
        repo: &'a RepoRef,
        number: u64,
        forge_login: &'a str,
    ) -> ForgeFuture<'a, ()>;
}
