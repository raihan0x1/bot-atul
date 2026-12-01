use std::collections::HashSet;
use std::path::PathBuf;

use jiff::tz::TimeZone;
use serde::Deserialize;
use thiserror::Error;

use crate::domain::{Member, MemberMap, MemberRole, RepoRef, RouteKind, TopicRoute, TopicTarget};

const DEFAULT_CONFIG_PATH: &str = "config.toml";
const DEFAULT_STATE_DB_PATH: &str = "data/state.db";
const DEFAULT_TELEGRAM_API_BASE: &str = "https://api.telegram.org";
const MAX_REPO_ALIAS_BYTES: usize = 40;
const MIN_POLL_INTERVAL_SECS: u64 = 5;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read config file `{path}`: {source}")]
    ReadFile {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse TOML config: {0}")]
    ParseToml(#[from] toml::de::Error),
    #[error("missing required environment variable `{0}`")]
    MissingEnv(&'static str),
    #[error("invalid configuration: {0}")]
    Validation(String),
}

#[derive(Debug, Clone)]
pub struct Secrets {
    pub telegram_bot_token: String,
    pub forge_token: String,
    pub state_db_path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct ForgeConfig {
    pub kind: ForgeKind,
    pub base_url: String,
    pub poll_interval_secs: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForgeKind {
    Gitea,
}

#[derive(Debug, Clone)]
pub struct TelegramConfig {
    pub api_base_url: String,
    pub group_id: i64,
    pub digest_topic: TopicTarget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DigestTime {
    pub hour: i8,
    pub minute: i8,
}

#[derive(Debug, Clone)]
pub struct DigestConfig {
    pub timezone: TimeZone,
    pub time: DigestTime,
    pub weekdays_only: bool,
    pub stale_days: u32,
    pub quiet_when_empty: bool,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub forge: ForgeConfig,
    pub telegram: TelegramConfig,
    pub repos: Vec<RepoRef>,
    pub routes: Vec<TopicRoute>,
    pub default_topic: Option<TopicTarget>,
    pub digest: DigestConfig,
    pub members: MemberMap,
    pub secrets: Secrets,
}

#[derive(Debug, Deserialize)]
struct RawConfig {
    forge: RawForge,
    telegram: RawTelegram,
    #[serde(default)]
    routing: RawRouting,
    #[serde(default)]
    digest: RawDigest,
    #[serde(default)]
    repos: Vec<RawRepo>,
    #[serde(default)]
    routes: Vec<RawRoute>,
    #[serde(default)]
    members: Vec<RawMember>,
}

#[derive(Debug, Deserialize)]
struct RawForge {
    kind: String,
    base_url: String,
    #[serde(default = "default_poll_interval")]
    poll_interval_secs: u64,
}

#[derive(Debug, Deserialize)]
struct RawTelegram {
    group_id: i64,
    digest_topic_id: Option<i64>,
    #[serde(default = "default_telegram_api_base")]
    api_base_url: String,
}

#[derive(Debug, Default, Deserialize)]
struct RawRouting {
    default_topic_id: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct RawDigest {
    #[serde(default = "default_timezone")]
    timezone: String,
    #[serde(default = "default_digest_time")]
    time: String,
    #[serde(default = "default_true")]
    weekdays_only: bool,
    #[serde(default = "default_stale_days")]
    stale_days: u32,
    #[serde(default)]
    quiet_when_empty: bool,
}

impl Default for RawDigest {
    fn default() -> Self {
        Self {
            timezone: default_timezone(),
            time: default_digest_time(),
            weekdays_only: true,
            stale_days: default_stale_days(),
            quiet_when_empty: false,
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawRepo {
    alias: String,
    owner: String,
    name: String,
}

#[derive(Debug, Deserialize)]
struct RawRoute {
    #[serde(default)]
    repos: Vec<String>,
    #[serde(default = "default_route_kind")]
    kind: String,
    #[serde(default)]
    labels: Vec<String>,
    topic_id: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct RawMember {
    telegram_id: i64,
    telegram_username: Option<String>,
    forge_login: String,
    #[serde(default = "default_member_role")]
    role: String,
}

fn default_poll_interval() -> u64 {
    15
}

fn default_telegram_api_base() -> String {
    DEFAULT_TELEGRAM_API_BASE.to_owned()
}

fn default_timezone() -> String {
    "UTC".to_owned()
}

fn default_digest_time() -> String {
    "09:00".to_owned()
}

fn default_true() -> bool {
    true
}

fn default_stale_days() -> u32 {
    3
}

fn default_route_kind() -> String {
    "any".to_owned()
}

fn default_member_role() -> String {
    "member".to_owned()
}

impl Config {
    pub async fn load() -> Result<Self, ConfigError> {
        let config_path =
            std::env::var("CONFIG_PATH").unwrap_or_else(|_| DEFAULT_CONFIG_PATH.to_owned());
        let toml_text = tokio::fs::read_to_string(&config_path)
            .await
            .map_err(|source| ConfigError::ReadFile {
                path: config_path,
                source,
            })?;

        let secrets = Secrets {
            telegram_bot_token: required_env("TELEGRAM_BOT_TOKEN")?,
            forge_token: required_env("FORGE_TOKEN")?,
            state_db_path: PathBuf::from(
                std::env::var("STATE_DB_PATH")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| DEFAULT_STATE_DB_PATH.to_owned()),
            ),
        };

        Self::from_toml_str(&toml_text, secrets)
    }

    pub fn from_toml_str(toml_text: &str, secrets: Secrets) -> Result<Self, ConfigError> {
        let raw: RawConfig = toml::from_str(toml_text)?;

        let forge_kind = match raw.forge.kind.trim().to_ascii_lowercase().as_str() {
            "gitea" => ForgeKind::Gitea,
            other => {
                return Err(ConfigError::Validation(format!(
                    "unsupported forge.kind `{other}` (currently supported: `gitea`)"
                )));
            }
        };

        let forge_base_url = validate_http_url("forge.base_url", &raw.forge.base_url)?;
        if raw.forge.poll_interval_secs < MIN_POLL_INTERVAL_SECS {
            return Err(ConfigError::Validation(format!(
                "forge.poll_interval_secs must be >= {MIN_POLL_INTERVAL_SECS}"
            )));
        }

        if raw.telegram.group_id >= 0 {
            return Err(ConfigError::Validation(
                "telegram.group_id must be a negative supergroup chat ID (e.g. -1001234567890)"
                    .to_owned(),
            ));
        }
        let telegram_api_base =
            validate_http_url("telegram.api_base_url", &raw.telegram.api_base_url)?;
        let digest_topic = TopicTarget::from_optional_id(raw.telegram.digest_topic_id)
            .map_err(|e| ConfigError::Validation(format!("telegram.digest_topic_id: {e}")))?;

        let default_topic =
            match raw.routing.default_topic_id {
                None => None,
                Some(id) => Some(TopicTarget::from_optional_id(Some(id)).map_err(|e| {
                    ConfigError::Validation(format!("routing.default_topic_id: {e}"))
                })?),
            };

        let timezone = TimeZone::get(&raw.digest.timezone).map_err(|e| {
            ConfigError::Validation(format!(
                "invalid digest.timezone `{}`: {e}",
                raw.digest.timezone
            ))
        })?;
        let digest_time = parse_hh_mm(&raw.digest.time)?;
        if raw.digest.stale_days == 0 {
            return Err(ConfigError::Validation(
                "digest.stale_days must be >= 1".to_owned(),
            ));
        }

        if raw.repos.is_empty() {
            return Err(ConfigError::Validation(
                "at least one [[repos]] entry is required".to_owned(),
            ));
        }
        let mut repos = Vec::with_capacity(raw.repos.len());
        let mut aliases = HashSet::new();
        for r in raw.repos {
            let alias = r.alias.trim().to_owned();
            let owner = r.owner.trim().to_owned();
            let name = r.name.trim().to_owned();
            validate_repo_alias(&alias)?;
            if owner.is_empty() || name.is_empty() {
                return Err(ConfigError::Validation(format!(
                    "repo `{alias}` must have non-empty owner and name"
                )));
            }
            if !aliases.insert(alias.clone()) {
                return Err(ConfigError::Validation(format!(
                    "duplicate repo alias `{alias}`"
                )));
            }
            repos.push(RepoRef { alias, owner, name });
        }

        let mut routes = Vec::with_capacity(raw.routes.len());
        for (idx, r) in raw.routes.into_iter().enumerate() {
            for repo_alias in &r.repos {
                if !aliases.contains(repo_alias) {
                    return Err(ConfigError::Validation(format!(
                        "routes[{idx}] references unknown repo alias `{repo_alias}`"
                    )));
                }
            }
            let kind = match r.kind.trim().to_ascii_lowercase().as_str() {
                "issue" => RouteKind::Issue,
                "pull_request" | "pr" => RouteKind::PullRequest,
                "any" => RouteKind::Any,
                other => {
                    return Err(ConfigError::Validation(format!(
                        "routes[{idx}].kind `{other}` must be `issue`, `pull_request`, or `any`"
                    )));
                }
            };
            let target = TopicTarget::from_optional_id(r.topic_id)
                .map_err(|e| ConfigError::Validation(format!("routes[{idx}].topic_id: {e}")))?;
            let labels = r
                .labels
                .into_iter()
                .map(|l| l.trim().to_owned())
                .filter(|l| !l.is_empty())
                .collect();
            routes.push(TopicRoute {
                repos: r.repos,
                kind,
                labels,
                target,
            });
        }

        let mut parsed_members = Vec::with_capacity(raw.members.len());
        for (idx, m) in raw.members.into_iter().enumerate() {
            let role = match m.role.trim().to_ascii_lowercase().as_str() {
                "lead" => MemberRole::Lead,
                "member" => MemberRole::Member,
                other => {
                    return Err(ConfigError::Validation(format!(
                        "members[{idx}].role `{other}` must be `lead` or `member`"
                    )));
                }
            };
            parsed_members.push(Member {
                telegram_id: m.telegram_id,
                telegram_username: m.telegram_username,
                forge_login: m.forge_login,
                role,
            });
        }
        let members = MemberMap::new(parsed_members).map_err(ConfigError::Validation)?;

        Ok(Self {
            forge: ForgeConfig {
                kind: forge_kind,
                base_url: forge_base_url,
                poll_interval_secs: raw.forge.poll_interval_secs,
            },
            telegram: TelegramConfig {
                api_base_url: telegram_api_base,
                group_id: raw.telegram.group_id,
                digest_topic,
            },
            repos,
            routes,
            default_topic,
            digest: DigestConfig {
                timezone,
                time: digest_time,
                weekdays_only: raw.digest.weekdays_only,
                stale_days: raw.digest.stale_days,
                quiet_when_empty: raw.digest.quiet_when_empty,
            },
            members,
            secrets,
        })
    }

    #[must_use]
    pub fn find_repo(&self, alias: &str) -> Option<&RepoRef> {
        self.repos.iter().find(|r| r.alias == alias)
    }
}

fn required_env(name: &'static str) -> Result<String, ConfigError> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .ok_or(ConfigError::MissingEnv(name))
}

fn validate_http_url(field: &str, value: &str) -> Result<String, ConfigError> {
    let trimmed = value.trim().trim_end_matches('/').to_owned();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return Err(ConfigError::Validation(format!(
            "{field} must start with http:// or https://"
        )));
    }
    Ok(trimmed)
}

fn validate_repo_alias(alias: &str) -> Result<(), ConfigError> {
    if alias.is_empty() || alias.len() > MAX_REPO_ALIAS_BYTES {
        return Err(ConfigError::Validation(format!(
            "repo alias `{alias}` must be 1..={MAX_REPO_ALIAS_BYTES} bytes (to keep Telegram callback_data within 64 bytes)"
        )));
    }
    if !alias
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(ConfigError::Validation(format!(
            "repo alias `{alias}` may only contain ASCII letters, digits, `-`, or `_`"
        )));
    }
    Ok(())
}

fn parse_hh_mm(raw: &str) -> Result<DigestTime, ConfigError> {
    let (h_str, m_str) = raw.trim().split_once(':').ok_or_else(|| {
        ConfigError::Validation(format!("digest.time `{raw}` must use HH:MM format"))
    })?;
    if h_str.len() != 2 || m_str.len() != 2 {
        return Err(ConfigError::Validation(format!(
            "digest.time `{raw}` must use zero-padded HH:MM format"
        )));
    }
    let hour: i8 = h_str
        .parse()
        .map_err(|_| ConfigError::Validation(format!("invalid hour in digest.time `{raw}`")))?;
    let minute: i8 = m_str
        .parse()
        .map_err(|_| ConfigError::Validation(format!("invalid minute in digest.time `{raw}`")))?;
    if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) {
        return Err(ConfigError::Validation(format!(
            "digest.time `{raw}` out of 00:00..23:59 range"
        )));
    }
    Ok(DigestTime { hour, minute })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_secrets() -> Secrets {
        Secrets {
            telegram_bot_token: "123:abc".to_owned(),
            forge_token: "forge-secret".to_owned(),
            state_db_path: PathBuf::from("data/state.db"),
        }
    }

    const VALID_TOML: &str = r#"
[forge]
kind = "gitea"
base_url = "https://git.example.com/"
poll_interval_secs = 15

[telegram]
group_id = -1001234567890
digest_topic_id = 42

[digest]
timezone = "Asia/Jakarta"
time = "09:00"
weekdays_only = true
stale_days = 3

[[repos]]
alias = "intel"
owner = "org"
name = "intelligence"

[[routes]]
repos = ["intel"]
kind = "issue"
labels = ["spec"]
topic_id = 10

[[members]]
telegram_id = 111
telegram_username = "@alice"
forge_login = "alice-dev"
role = "lead"

[[members]]
telegram_id = 222
telegram_username = "bob"
forge_login = "bob-dev"
"#;

    #[test]
    fn valid_config_loads_and_normalizes() {
        let cfg = Config::from_toml_str(VALID_TOML, dummy_secrets()).expect("valid config");
        assert_eq!(cfg.forge.base_url, "https://git.example.com");
        assert_eq!(cfg.telegram.digest_topic, TopicTarget::Topic(42));
        let alice = cfg.members.by_telegram_id(111).unwrap();
        assert_eq!(alice.telegram_username.as_deref(), Some("alice"));
        assert_eq!(alice.role, MemberRole::Lead);
        assert_eq!(
            cfg.members.by_telegram_id(222).unwrap().role,
            MemberRole::Member
        );
    }

    #[test]
    fn rejects_invalid_member_role() {
        let bad_role = VALID_TOML.replace(r#"role = "lead""#, r#"role = "admin""#);
        assert!(Config::from_toml_str(&bad_role, dummy_secrets()).is_err());
    }

    #[test]
    fn rejects_topic_id_one_in_routes_default_and_digest() {
        for bad in [
            VALID_TOML.replace("topic_id = 10", "topic_id = 1"),
            VALID_TOML.replace("digest_topic_id = 42", "digest_topic_id = 1"),
            format!("{VALID_TOML}\n[routing]\ndefault_topic_id = 1\n"),
        ] {
            let err = Config::from_toml_str(&bad, dummy_secrets()).unwrap_err();
            assert!(err.to_string().contains("topic_id = 1"), "err={err}");
        }
    }

    #[test]
    fn rejects_overlong_alias_bad_timezone_bad_time_and_low_poll() {
        let long_alias = VALID_TOML.replace("intel", &"a".repeat(41));
        assert!(Config::from_toml_str(&long_alias, dummy_secrets()).is_err());

        let bad_tz = VALID_TOML.replace("Asia/Jakarta", "Mars/Olympus");
        assert!(Config::from_toml_str(&bad_tz, dummy_secrets()).is_err());

        let bad_time = VALID_TOML.replace("09:00", "25:00");
        assert!(Config::from_toml_str(&bad_time, dummy_secrets()).is_err());

        let low_poll = VALID_TOML.replace("poll_interval_secs = 15", "poll_interval_secs = 2");
        assert!(Config::from_toml_str(&low_poll, dummy_secrets()).is_err());
    }
}
