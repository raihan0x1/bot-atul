use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{Mutex, watch};
use tokio::time::Instant;
use tracing::warn;

use crate::domain::TopicTarget;

const DEFAULT_GROUP_SPACING: Duration = Duration::from_millis(3400);
const MAX_RATE_LIMIT_RETRIES: usize = 3;

#[derive(Debug, Error)]
pub enum TelegramError {
    #[error("HTTP error calling Telegram: {0}")]
    Http(#[from] reqwest::Error),
    #[error("Telegram API error ({error_code}): {description}")]
    Api {
        error_code: i64,
        description: String,
    },
    #[error("invalid Telegram response: {0}")]
    Parse(String),
    #[error("shutdown requested during backoff")]
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InlineKeyboardMarkup {
    pub inline_keyboard: Vec<Vec<InlineKeyboardButton>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CopyTextButton {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InlineKeyboardButton {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callback_data: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_text: Option<CopyTextButton>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
}

impl InlineKeyboardButton {
    #[must_use]
    pub fn url(text: String, url: String) -> Self {
        Self {
            text,
            url: Some(url),
            callback_data: None,
            copy_text: None,
            style: None,
        }
    }

    #[must_use]
    pub fn callback(text: String, callback_data: String) -> Self {
        Self {
            text,
            url: None,
            callback_data: Some(callback_data),
            copy_text: None,
            style: None,
        }
    }

    #[must_use]
    pub fn callback_primary(text: String, callback_data: String) -> Self {
        Self {
            text,
            url: None,
            callback_data: Some(callback_data),
            copy_text: None,
            style: Some("primary".to_owned()),
        }
    }

    #[must_use]
    pub fn copy_text(text: String, copy_value: String, style: Option<&str>) -> Self {
        Self {
            text,
            url: None,
            callback_data: None,
            copy_text: Some(CopyTextButton { text: copy_value }),
            style: style.map(str::to_owned),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BotCommand {
    pub command: &'static str,
    pub description: &'static str,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Update {
    pub update_id: i64,
    #[serde(default)]
    pub message: Option<Message>,
    #[serde(default)]
    pub callback_query: Option<CallbackQuery>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Message {
    pub message_id: i64,
    #[serde(default)]
    pub message_thread_id: Option<i64>,
    pub chat: Chat,
    #[serde(default)]
    pub from: Option<TelegramUser>,
    #[serde(default)]
    pub text: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Chat {
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TelegramUser {
    pub id: i64,
    #[serde(default)]
    pub username: Option<String>,
    pub first_name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CallbackQuery {
    pub id: String,
    pub from: TelegramUser,
    #[serde(default)]
    pub message: Option<CallbackMessage>,
    #[serde(default)]
    pub data: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CallbackMessage {
    pub chat: Chat,
    pub message_id: i64,
    #[serde(default)]
    pub date: i64,
}

#[derive(Debug, Serialize)]
struct LinkPreviewOptions {
    is_disabled: bool,
}

#[derive(Debug, Serialize)]
struct SendMessageRequest<'a> {
    chat_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    message_thread_id: Option<i64>,
    text: &'a str,
    parse_mode: &'static str,
    link_preview_options: LinkPreviewOptions,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_markup: Option<&'a InlineKeyboardMarkup>,
}

#[derive(Debug, Serialize)]
struct EditMessageTextRequest<'a> {
    chat_id: i64,
    message_id: i64,
    text: &'a str,
    parse_mode: &'static str,
    link_preview_options: LinkPreviewOptions,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_markup: Option<&'a InlineKeyboardMarkup>,
}

#[derive(Debug, Serialize)]
struct AnswerCallbackQueryRequest<'a> {
    callback_query_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<&'a str>,
    show_alert: bool,
}

#[derive(Debug, Serialize)]
struct SetMyCommandsRequest<'a> {
    commands: &'a [BotCommand],
}

#[derive(Debug, Deserialize)]
struct SentMessage {
    message_id: i64,
}

#[derive(Debug, Deserialize)]
struct ResponseParameters {
    #[serde(default)]
    retry_after: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct TelegramResponse<T> {
    ok: bool,
    result: Option<T>,
    #[serde(default)]
    error_code: Option<i64>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    parameters: Option<ResponseParameters>,
}

pub struct TelegramClient {
    client: reqwest::Client,
    api_base_url: String,
    bot_token: String,
    group_spacing: Duration,
    next_group_slot: Mutex<Instant>,
}

impl TelegramClient {
    pub fn new(
        api_base_url: impl Into<String>,
        bot_token: impl Into<String>,
    ) -> Result<Self, TelegramError> {
        Self::with_group_spacing(api_base_url, bot_token, DEFAULT_GROUP_SPACING)
    }

    pub fn with_group_spacing(
        api_base_url: impl Into<String>,
        bot_token: impl Into<String>,
        group_spacing: Duration,
    ) -> Result<Self, TelegramError> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(75))
            .build()?;
        Ok(Self {
            client,
            api_base_url: api_base_url.into().trim_end_matches('/').to_owned(),
            bot_token: bot_token.into(),
            group_spacing,
            next_group_slot: Mutex::new(Instant::now()),
        })
    }

    fn endpoint(&self, method: &str) -> String {
        format!("{}/bot{}/{}", self.api_base_url, self.bot_token, method)
    }

    async fn wait_group_slot(&self, shutdown: &watch::Receiver<bool>) -> Result<(), TelegramError> {
        if self.group_spacing.is_zero() {
            return Ok(());
        }
        let target_instant = {
            let mut next = self.next_group_slot.lock().await;
            let now = Instant::now();
            let scheduled = (*next).max(now);
            *next = scheduled + self.group_spacing;
            scheduled
        };
        let now = Instant::now();
        if target_instant > now {
            sleep_interruptible(target_instant - now, shutdown).await?;
        }
        Ok(())
    }

    async fn post_json<Req, Resp>(
        &self,
        method: &str,
        payload: &Req,
        pace_group: bool,
        ignore_not_modified: bool,
        shutdown: &watch::Receiver<bool>,
    ) -> Result<Option<Resp>, TelegramError>
    where
        Req: Serialize,
        Resp: for<'de> Deserialize<'de>,
    {
        let mut attempt = 0usize;
        loop {
            if pace_group {
                self.wait_group_slot(shutdown).await?;
            }
            if *shutdown.borrow() {
                return Err(TelegramError::Shutdown);
            }

            let resp = self
                .client
                .post(self.endpoint(method))
                .json(payload)
                .send()
                .await?;
            let envelope: TelegramResponse<Resp> = resp.json().await?;
            if envelope.ok {
                return Ok(envelope.result);
            }

            let error_code = envelope.error_code.unwrap_or(500);
            let description = envelope.description.unwrap_or_default();

            if ignore_not_modified
                && error_code == 400
                && description
                    .to_ascii_lowercase()
                    .contains("message is not modified")
            {
                return Ok(None);
            }

            if error_code == 429 && attempt < MAX_RATE_LIMIT_RETRIES {
                let retry_secs = envelope
                    .parameters
                    .and_then(|p| p.retry_after)
                    .unwrap_or(5)
                    .max(1);
                attempt += 1;
                warn!(
                    method,
                    retry_secs, attempt, "Telegram 429 rate limit; pausing outbound queue"
                );
                let backoff = Duration::from_secs(retry_secs) + Duration::from_millis(250);
                // Also push shared group slot out so concurrent tasks don't slam into 429.
                if pace_group {
                    let mut next = self.next_group_slot.lock().await;
                    let resume_at = Instant::now() + backoff;
                    if resume_at > *next {
                        *next = resume_at;
                    }
                }
                sleep_interruptible(backoff, shutdown).await?;
                continue;
            }

            return Err(TelegramError::Api {
                error_code,
                description,
            });
        }
    }

    pub async fn send_message(
        &self,
        chat_id: i64,
        topic: Option<TopicTarget>,
        html: &str,
        keyboard: Option<&InlineKeyboardMarkup>,
        shutdown: &watch::Receiver<bool>,
    ) -> Result<i64, TelegramError> {
        let message_thread_id = topic.and_then(TopicTarget::as_api_thread_id);
        debug_assert_ne!(message_thread_id, Some(1));

        let req = SendMessageRequest {
            chat_id,
            message_thread_id,
            text: html,
            parse_mode: "HTML",
            link_preview_options: LinkPreviewOptions { is_disabled: true },
            reply_markup: keyboard,
        };
        let sent: SentMessage = self
            .post_json("sendMessage", &req, chat_id < 0, false, shutdown)
            .await?
            .ok_or_else(|| {
                TelegramError::Parse("sendMessage succeeded without result object".to_owned())
            })?;
        Ok(sent.message_id)
    }

    pub async fn edit_message_text(
        &self,
        chat_id: i64,
        message_id: i64,
        html: &str,
        keyboard: Option<&InlineKeyboardMarkup>,
        shutdown: &watch::Receiver<bool>,
    ) -> Result<(), TelegramError> {
        let req = EditMessageTextRequest {
            chat_id,
            message_id,
            text: html,
            parse_mode: "HTML",
            link_preview_options: LinkPreviewOptions { is_disabled: true },
            reply_markup: keyboard,
        };
        let _: Option<serde_json::Value> = self
            .post_json("editMessageText", &req, chat_id < 0, true, shutdown)
            .await?;
        Ok(())
    }

    pub async fn get_updates(
        &self,
        offset: Option<i64>,
        timeout_secs: u64,
        shutdown: &watch::Receiver<bool>,
    ) -> Result<Vec<Update>, TelegramError> {
        if *shutdown.borrow() {
            return Err(TelegramError::Shutdown);
        }
        let mut query = vec![("timeout", timeout_secs.to_string())];
        if let Some(off) = offset {
            query.push(("offset", off.to_string()));
        }
        let resp = self
            .client
            .get(self.endpoint("getUpdates"))
            .query(&query)
            .send()
            .await?;
        let envelope: TelegramResponse<Vec<Update>> = resp.json().await?;
        if envelope.ok {
            return Ok(envelope.result.unwrap_or_default());
        }
        Err(TelegramError::Api {
            error_code: envelope.error_code.unwrap_or(500),
            description: envelope.description.unwrap_or_default(),
        })
    }

    pub async fn answer_callback_query(
        &self,
        callback_query_id: &str,
        text: Option<&str>,
        show_alert: bool,
        shutdown: &watch::Receiver<bool>,
    ) -> Result<(), TelegramError> {
        let req = AnswerCallbackQueryRequest {
            callback_query_id,
            text,
            show_alert,
        };
        let _: Option<bool> = self
            .post_json("answerCallbackQuery", &req, false, false, shutdown)
            .await?;
        Ok(())
    }

    pub async fn set_my_commands(
        &self,
        commands: &[BotCommand],
        shutdown: &watch::Receiver<bool>,
    ) -> Result<(), TelegramError> {
        let req = SetMyCommandsRequest { commands };
        let _: Option<bool> = self
            .post_json("setMyCommands", &req, false, false, shutdown)
            .await?;
        Ok(())
    }
}

async fn sleep_interruptible(
    duration: Duration,
    shutdown: &watch::Receiver<bool>,
) -> Result<(), TelegramError> {
    let mut rx = shutdown.clone();
    tokio::select! {
        () = tokio::time::sleep(duration) => Ok(()),
        _ = rx.changed() => Err(TelegramError::Shutdown),
    }
}
