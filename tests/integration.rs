use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;

use bot_atul::config::{Config, Secrets};
use bot_atul::domain::{RepoRef, TopicTarget};
use bot_atul::engine::Engine;
use bot_atul::forge::gitea::GiteaForge;
use bot_atul::forge::{Forge, ForgeError};
use bot_atul::state::StateStore;
use bot_atul::telegram::{
    CallbackMessage, CallbackQuery, Chat, Message, TelegramClient, TelegramUser, Update,
};

#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    target: String,
    body: String,
}

type HandlerFn = Arc<dyn Fn(&RecordedRequest) -> (u16, Value) + Send + Sync>;

struct MockServer {
    base_url: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
}

impl MockServer {
    async fn start<F>(handler: F) -> Self
    where
        F: Fn(&RecordedRequest) -> (u16, Value) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let reqs_clone = Arc::clone(&requests);
        let handler: HandlerFn = Arc::new(handler);

        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let reqs = Arc::clone(&reqs_clone);
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let Some(req) = read_http_request(&mut socket).await else {
                        return;
                    };
                    let (status, json_body) = handler(&req);
                    reqs.lock().unwrap().push(req);

                    let body_bytes = serde_json::to_vec(&json_body).unwrap();
                    let reason = match status {
                        200 => "OK",
                        201 => "Created",
                        400 => "Bad Request",
                        404 => "Not Found",
                        429 => "Too Many Requests",
                        _ => "Error",
                    };
                    let header = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body_bytes.len()
                    );
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(&body_bytes).await;
                });
            }
        });

        Self {
            base_url: format!("http://{addr}"),
            requests,
        }
    }

    fn take_requests(&self) -> Vec<RecordedRequest> {
        std::mem::take(&mut *self.requests.lock().unwrap())
    }
}

async fn read_http_request(socket: &mut tokio::net::TcpStream) -> Option<RecordedRequest> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 2048];
    let header_end;
    loop {
        let n = socket.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }

    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();

    let mut content_length = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
        {
            content_length = v.trim().parse().unwrap_or(0);
        }
    }

    while buf.len() < header_end + content_length {
        let n = socket.read(&mut tmp).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = String::from_utf8_lossy(
        &buf[header_end..header_end + content_length.min(buf.len() - header_end)],
    )
    .to_string();

    Some(RecordedRequest {
        method,
        target,
        body,
    })
}

#[allow(clippy::too_many_arguments)]
fn issue_json(
    number: u64,
    state: &str,
    title: &str,
    body: &str,
    labels: &[&str],
    assignees: &[&str],
    pr: Option<(bool, bool)>,
    updated_at: &str,
) -> Value {
    let label_objs: Vec<Value> = labels
        .iter()
        .enumerate()
        .map(|(i, name)| json!({"id": (i + 1) as i64, "name": name}))
        .collect();
    let assignee_objs: Vec<Value> = assignees.iter().map(|l| json!({"login": l})).collect();
    let pr_obj = pr.map(|(merged, draft)| json!({"merged": merged, "draft": draft}));

    json!({
        "number": number,
        "state": state,
        "title": title,
        "body": body,
        "html_url": format!("https://git.example.com/org/intelligence/issues/{number}"),
        "user": {"login": "lead"},
        "assignees": assignee_objs,
        "labels": label_objs,
        "pull_request": pr_obj,
        "created_at": "2026-11-20T00:00:00Z",
        "updated_at": updated_at,
    })
}

fn test_config(forge_base_url: &str, tg_base_url: &str) -> Arc<Config> {
    let toml_text = format!(
        r#"
[forge]
kind = "gitea"
base_url = "{forge_base_url}"
poll_interval_secs = 15

[telegram]
api_base_url = "{tg_base_url}"
group_id = -100999
digest_topic_id = 42

[digest]
timezone = "Asia/Jakarta"
time = "09:00"
weekdays_only = true
stale_days = 3
quiet_when_empty = false

[[repos]]
alias = "intel"
owner = "org"
name = "intelligence"

[[routes]]
repos = ["intel"]
kind = "issue"
labels = ["spec"]
topic_id = 10

[[routes]]
repos = ["intel"]
kind = "issue"
labels = ["optimasi"]
topic_id = 20

[[routes]]
kind = "pull_request"
topic_id = 30

[[members]]
telegram_id = 111
telegram_username = "alice"
forge_login = "alice-dev"
role = "lead"

[[members]]
telegram_id = 222
telegram_username = "bob"
forge_login = "bob-dev"
"#
    );

    Arc::new(
        Config::from_toml_str(
            &toml_text,
            Secrets {
                telegram_bot_token: "test-tg-token".to_owned(),
                forge_token: "test-forge-token".to_owned(),
                state_db_path: PathBuf::from(":memory:"),
            },
        )
        .unwrap(),
    )
}

#[tokio::test]
async fn gitea_drains_50_item_pages_resolves_labels_and_claims_with_fallback() {
    let server = MockServer::start(|req| {
        if req.method == "GET"
            && req
                .target
                .starts_with("/api/v1/repos/org/intelligence/issues?")
        {
            assert!(!req.target.contains("labels="));
            if req.target.contains("page=1") {
                let page1: Vec<Value> = (1..=50)
                    .map(|n| {
                        issue_json(
                            n,
                            "open",
                            &format!("Item {n}"),
                            "",
                            &["spec"],
                            &[],
                            None,
                            "2026-12-01T00:00:00Z",
                        )
                    })
                    .collect();
                return (200, Value::Array(page1));
            }
            let page2 = vec![
                issue_json(
                    51,
                    "open",
                    "Item 51",
                    "",
                    &["spec"],
                    &[],
                    None,
                    "2026-12-01T00:01:00Z",
                ),
                issue_json(
                    52,
                    "open",
                    "Item 52",
                    "",
                    &["spec"],
                    &[],
                    None,
                    "2026-12-01T00:02:00Z",
                ),
            ];
            return (200, Value::Array(page2));
        }

        if req.method == "GET"
            && req
                .target
                .starts_with("/api/v1/repos/org/intelligence/labels")
        {
            return (200, json!([{"id": 24, "name": "spec"}]));
        }

        if req.method == "POST" && req.target == "/api/v1/repos/org/intelligence/issues" {
            let body: Value = serde_json::from_str(&req.body).unwrap();
            assert_eq!(body["labels"], json!([24]));
            return (
                201,
                issue_json(
                    53,
                    "open",
                    body["title"].as_str().unwrap(),
                    body["body"].as_str().unwrap(),
                    &["spec"],
                    &[],
                    None,
                    "2026-12-01T00:03:00Z",
                ),
            );
        }

        // Issue #1 uses atomic POST; Issue #2 simulates Gitea < 1.27 returning 404.
        if req.method == "POST" && req.target == "/api/v1/repos/org/intelligence/issues/1/assignees"
        {
            return (201, json!({}));
        }
        if req.method == "POST" && req.target == "/api/v1/repos/org/intelligence/issues/2/assignees"
        {
            return (404, json!({"message": "not found"}));
        }
        if req.method == "GET" && req.target == "/api/v1/repos/org/intelligence/issues/2" {
            return (
                200,
                issue_json(
                    2,
                    "open",
                    "Legacy fallback",
                    "",
                    &["spec"],
                    &["alice-dev"],
                    None,
                    "2026-12-01T00:00:00Z",
                ),
            );
        }
        if req.method == "PATCH" && req.target == "/api/v1/repos/org/intelligence/issues/2" {
            let body: Value = serde_json::from_str(&req.body).unwrap();
            assert_eq!(body["assignees"], json!(["alice-dev", "bob-dev"]));
            return (
                200,
                issue_json(
                    2,
                    "open",
                    "Legacy fallback",
                    "",
                    &["spec"],
                    &["alice-dev", "bob-dev"],
                    None,
                    "2026-12-01T00:05:00Z",
                ),
            );
        }

        (404, json!({}))
    })
    .await;

    let forge = GiteaForge::new(&server.base_url, "pat").unwrap();
    let repo = RepoRef {
        alias: "intel".to_owned(),
        owner: "org".to_owned(),
        name: "intelligence".to_owned(),
    };

    let items = forge
        .poll_work_items(&repo, Some("2026-12-01T00:00:00Z"))
        .await
        .unwrap();
    assert_eq!(items.len(), 52);

    let created = forge
        .create_issue(&repo, "New spec", "Details", &["SPEC".to_owned()])
        .await
        .unwrap();
    assert_eq!(created.number, 53);

    let err = forge
        .create_issue(&repo, "Bad", "Body", &["missing-label".to_owned()])
        .await
        .unwrap_err();
    assert!(matches!(err, ForgeError::LabelNotFound { .. }));

    forge.claim_issue(&repo, 1, "alice-dev").await.unwrap();
    forge.claim_issue(&repo, 2, "bob-dev").await.unwrap();

    let reqs = server.take_requests();
    assert!(reqs.iter().any(|r| r.target.contains("since=2026-12-01")));
    assert!(
        reqs.iter()
            .any(|r| r.method == "PATCH" && r.target.ends_with("/issues/2"))
    );
}

#[tokio::test]
async fn telegram_handles_general_topic_not_modified_and_429_retry() {
    let attempts = Arc::new(Mutex::new(0usize));
    let attempts_clone = Arc::clone(&attempts);

    let server = MockServer::start(move |req| {
        if req.target.ends_with("/sendMessage") {
            let mut count = attempts_clone.lock().unwrap();
            *count += 1;
            if *count == 1 {
                return (
                    429,
                    json!({
                        "ok": false,
                        "error_code": 429,
                        "description": "Too Many Requests: retry after 1",
                        "parameters": {"retry_after": 1}
                    }),
                );
            }
            return (200, json!({"ok": true, "result": {"message_id": 777}}));
        }
        if req.target.ends_with("/editMessageText") {
            return (
                400,
                json!({
                    "ok": false,
                    "error_code": 400,
                    "description": "Bad Request: message is not modified"
                }),
            );
        }
        (404, json!({"ok": false}))
    })
    .await;

    let tg = TelegramClient::with_group_spacing(&server.base_url, "tok", Duration::ZERO).unwrap();
    let (_tx, rx) = watch::channel(false);

    let msg_id = tg
        .send_message(-100999, Some(TopicTarget::General), "Hello", None, &rx)
        .await
        .unwrap();
    assert_eq!(msg_id, 777);

    // Must treat 400 message is not modified as Ok(()).
    tg.edit_message_text(-100999, 777, "Hello", None, &rx)
        .await
        .unwrap();

    let reqs = server.take_requests();
    let send_reqs: Vec<_> = reqs
        .iter()
        .filter(|r| r.target.ends_with("/sendMessage"))
        .collect();
    assert_eq!(send_reqs.len(), 2);
    let body: Value = serde_json::from_str(&send_reqs[1].body).unwrap();
    assert!(body.get("message_thread_id").is_none());
}

#[tokio::test]
async fn engine_end_to_end_living_cards_pr_merge_claim_new_and_digest() {
    #[derive(Default)]
    struct ForgeState {
        items: Vec<Value>,
        next_num: u64,
    }

    let forge_state = Arc::new(Mutex::new(ForgeState {
        items: vec![
            issue_json(
                1,
                "open",
                "Add Redis cache",
                "Needs TTL 600s",
                &["spec"],
                &[],
                None,
                "2026-11-25T00:00:00Z",
            ),
            issue_json(
                2,
                "closed",
                "Historical closed issue",
                "",
                &["spec"],
                &[],
                None,
                "2026-11-20T00:00:00Z",
            ),
            issue_json(
                3,
                "open",
                "Implement cache PR",
                "Closes #1",
                &[],
                &["bob-dev"],
                Some((false, false)),
                "2026-11-26T00:00:00Z",
            ),
        ],
        next_num: 4,
    }));
    let forge_state_srv = Arc::clone(&forge_state);

    let forge_server = MockServer::start(move |req| {
        if req.method == "GET"
            && req
                .target
                .starts_with("/api/v1/repos/org/intelligence/issues?")
        {
            let st = forge_state_srv.lock().unwrap();
            return (200, Value::Array(st.items.clone()));
        }
        if req.method == "GET"
            && req
                .target
                .starts_with("/api/v1/repos/org/intelligence/labels")
        {
            return (200, json!([{"id": 10, "name": "spec"}]));
        }
        if req.method == "POST" && req.target == "/api/v1/repos/org/intelligence/issues" {
            let body: Value = serde_json::from_str(&req.body).unwrap();
            let mut st = forge_state_srv.lock().unwrap();
            let num = st.next_num;
            st.next_num += 1;
            let created = issue_json(
                num,
                "open",
                body["title"].as_str().unwrap(),
                body["body"].as_str().unwrap(),
                &["spec"],
                &[],
                None,
                "2026-12-01T09:05:00Z",
            );
            st.items.push(created.clone());
            return (201, created);
        }
        if req.method == "POST" && req.target == "/api/v1/repos/org/intelligence/issues/1/assignees"
        {
            let body: Value = serde_json::from_str(&req.body).unwrap();
            let claimer = body["assignees"][0].as_str().unwrap().to_owned();
            let mut st = forge_state_srv.lock().unwrap();
            if let Some(item) = st.items.iter_mut().find(|v| v["number"] == 1) {
                let mut assignees = item["assignees"].as_array().cloned().unwrap_or_default();
                if !assignees
                    .iter()
                    .any(|entry| entry["login"].as_str() == Some(claimer.as_str()))
                {
                    assignees.push(json!({"login": claimer}));
                }
                item["assignees"] = Value::Array(assignees);
                item["updated_at"] = json!("2026-12-01T09:06:00Z");
            }
            return (201, json!({}));
        }
        (404, json!({}))
    })
    .await;

    let next_msg_id = Arc::new(Mutex::new(100i64));
    let tg_server = MockServer::start(move |req| {
        if req.target.ends_with("/sendMessage") {
            let mut id = next_msg_id.lock().unwrap();
            *id += 1;
            return (200, json!({"ok": true, "result": {"message_id": *id}}));
        }
        if req.target.ends_with("/editMessageText") || req.target.ends_with("/answerCallbackQuery")
        {
            return (200, json!({"ok": true, "result": true}));
        }
        (404, json!({"ok": false}))
    })
    .await;

    let config = test_config(&forge_server.base_url, &tg_server.base_url);
    let state = StateStore::open_in_memory().await.unwrap();
    let forge = Arc::new(GiteaForge::new(&config.forge.base_url, "pat").unwrap());
    let telegram = Arc::new(
        TelegramClient::with_group_spacing(&config.telegram.api_base_url, "tok", Duration::ZERO)
            .unwrap(),
    );
    let (_tx, shutdown) = watch::channel(false);

    let engine = Engine {
        config: Arc::clone(&config),
        state,
        forge,
        telegram,
        shutdown,
    };

    // 1. Initial backfill: creates 1 Living Card for #1 (with PR #3 attached), skips closed #2, skips duplicate card for #3.
    engine.reconcile_all_repos().await;
    let tg_reqs = tg_server.take_requests();
    assert_eq!(tg_reqs.len(), 1);
    let send_body: Value = serde_json::from_str(&tg_reqs[0].body).unwrap();
    assert_eq!(send_body["message_thread_id"], json!(10));
    assert_eq!(
        send_body["reply_markup"]["inline_keyboard"][0][1]["style"],
        json!("primary")
    );
    let card_text = send_body["text"].as_str().unwrap();
    assert!(card_text.contains("<code>intelligence</code> #1"));
    assert!(card_text.contains("PR #3"));

    // 2. Identical re-poll: 0 Telegram requests!
    engine.reconcile_all_repos().await;
    assert!(tg_server.take_requests().is_empty());

    // 3. Label change on #1 (`spec` -> `optimasi`): keeps card in-place (editMessageText on message_id 101, not new sendMessage).
    {
        let mut st = forge_state.lock().unwrap();
        st.items[0]["labels"] = json!([{"id": 2, "name": "optimasi"}]);
        st.items[0]["updated_at"] = json!("2026-12-01T09:01:00Z");
    }
    engine.reconcile_all_repos().await;
    let tg_reqs = tg_server.take_requests();
    assert_eq!(tg_reqs.len(), 1);
    assert!(tg_reqs[0].target.ends_with("/editMessageText"));
    let edit_body: Value = serde_json::from_str(&tg_reqs[0].body).unwrap();
    assert_eq!(edit_body["message_id"], json!(101));

    // 4. Claim callback from unmapped user -> alert toast, no Forge claim.
    engine
        .handle_telegram_update(Update {
            update_id: 1,
            message: None,
            callback_query: Some(CallbackQuery {
                id: "cb_bad".to_owned(),
                from: TelegramUser {
                    id: 999,
                    username: Some("stranger".to_owned()),
                    first_name: "Stranger".to_owned(),
                },
                message: Some(CallbackMessage {
                    chat: Chat {
                        id: -100999,
                        kind: "supergroup".to_owned(),
                    },
                    message_id: 101,
                    date: 1_700_000_000,
                }),
                data: Some("c:intel:1".to_owned()),
            }),
        })
        .await
        .unwrap();
    let tg_reqs = tg_server.take_requests();
    assert_eq!(tg_reqs.len(), 1);
    assert!(tg_reqs[0].target.ends_with("/answerCallbackQuery"));
    assert!(tg_reqs[0].body.contains("not in Member Map"));

    // 5. Claim callback from regular member @bob -> assigns on Forge, edits card with Join button, answers Claimed.
    engine
        .handle_telegram_update(Update {
            update_id: 2,
            message: None,
            callback_query: Some(CallbackQuery {
                id: "cb_ok".to_owned(),
                from: TelegramUser {
                    id: 222,
                    username: Some("bob".to_owned()),
                    first_name: "Bob".to_owned(),
                },
                message: Some(CallbackMessage {
                    chat: Chat {
                        id: -100999,
                        kind: "supergroup".to_owned(),
                    },
                    message_id: 101,
                    date: 1_700_000_000,
                }),
                data: Some("c:intel:1".to_owned()),
            }),
        })
        .await
        .unwrap();
    let tg_reqs = tg_server.take_requests();
    let edit_req = tg_reqs
        .iter()
        .find(|r| r.target.ends_with("/editMessageText") && r.body.contains("@bob"))
        .expect("expected card edit with @bob");
    let edit_body: Value = serde_json::from_str(&edit_req.body).unwrap();
    let join_btn = &edit_body["reply_markup"]["inline_keyboard"][0][1];
    assert_eq!(join_btn["text"], json!("🤝 Join"));
    assert!(join_btn.get("style").is_none());
    assert!(
        tg_reqs
            .iter()
            .any(|r| r.target.ends_with("/answerCallbackQuery") && r.body.contains("Claimed #1"))
    );
    assert!(tg_reqs.iter().any(|r| {
        r.target.ends_with("/sendMessage")
            && r.body.contains("\"chat_id\":222")
            && r.body.contains("Claimed")
            && r.body.contains("git checkout -b")
            && r.body.contains("Closes #1")
    }));

    // 5b. Join callback from @alice appends assignee and answers Joined; repeat click answers Already on.
    engine
        .handle_telegram_update(Update {
            update_id: 20,
            message: None,
            callback_query: Some(CallbackQuery {
                id: "cb_join".to_owned(),
                from: TelegramUser {
                    id: 111,
                    username: Some("alice".to_owned()),
                    first_name: "Alice".to_owned(),
                },
                message: Some(CallbackMessage {
                    chat: Chat {
                        id: -100999,
                        kind: "supergroup".to_owned(),
                    },
                    message_id: 101,
                    date: 1_700_000_000,
                }),
                data: Some("c:intel:1".to_owned()),
            }),
        })
        .await
        .unwrap();
    let tg_reqs = tg_server.take_requests();
    assert!(tg_reqs.iter().any(|r| {
        r.target.ends_with("/editMessageText")
            && r.body.contains("@bob")
            && r.body.contains("@alice")
    }));
    assert!(
        tg_reqs
            .iter()
            .any(|r| r.target.ends_with("/answerCallbackQuery") && r.body.contains("Joined #1"))
    );
    assert!(tg_reqs.iter().any(|r| {
        r.target.ends_with("/sendMessage")
            && r.body.contains("\"chat_id\":111")
            && r.body.contains("Joined")
            && r.body.contains("Closes #1")
    }));

    engine
        .handle_telegram_update(Update {
            update_id: 21,
            message: None,
            callback_query: Some(CallbackQuery {
                id: "cb_repeat".to_owned(),
                from: TelegramUser {
                    id: 111,
                    username: Some("alice".to_owned()),
                    first_name: "Alice".to_owned(),
                },
                message: Some(CallbackMessage {
                    chat: Chat {
                        id: -100999,
                        kind: "supergroup".to_owned(),
                    },
                    message_id: 101,
                    date: 1_700_000_000,
                }),
                data: Some("c:intel:1".to_owned()),
            }),
        })
        .await
        .unwrap();
    let tg_reqs = tg_server.take_requests();
    assert!(
        tg_reqs
            .iter()
            .any(|r| r.target.ends_with("/answerCallbackQuery") && r.body.contains("Already on #1"))
    );
    assert!(!tg_reqs.iter().any(|r| r.target.ends_with("/sendMessage")));

    // 6a. `/new` command from non-lead @bob -> rejected without creating Forge issue.
    engine
        .handle_telegram_update(Update {
            update_id: 3,
            message: Some(Message {
                message_id: 499,
                message_thread_id: None,
                chat: Chat {
                    id: 222,
                    kind: "private".to_owned(),
                },
                from: Some(TelegramUser {
                    id: 222,
                    username: Some("bob".to_owned()),
                    first_name: "Bob".to_owned(),
                }),
                text: Some("/new intel spec Unauthorized task".to_owned()),
            }),
            callback_query: None,
        })
        .await
        .unwrap();
    {
        let st = forge_state.lock().unwrap();
        assert!(st.items.iter().all(|v| v["number"] != 4));
    }
    let tg_reqs = tg_server.take_requests();
    assert!(
        tg_reqs
            .iter()
            .any(|r| r.target.ends_with("/sendMessage") && r.body.contains("Only leads"))
    );

    // 6b. `/new` command in DM from lead @alice -> creates issue #4 with provenance footer & Living Card.
    engine
        .handle_telegram_update(Update {
            update_id: 4,
            message: Some(Message {
                message_id: 500,
                message_thread_id: None,
                chat: Chat {
                    id: 111,
                    kind: "private".to_owned(),
                },
                from: Some(TelegramUser {
                    id: 111,
                    username: Some("alice".to_owned()),
                    first_name: "Alice".to_owned(),
                }),
                text: Some("/new intel spec Optimize query\nCheck index usage".to_owned()),
            }),
            callback_query: None,
        })
        .await
        .unwrap();
    {
        let st = forge_state.lock().unwrap();
        let created_item = st.items.iter().find(|v| v["number"] == 4).unwrap();
        assert!(
            created_item["body"]
                .as_str()
                .unwrap()
                .contains("_Opened via Telegram by @alice (@alice-dev)_")
        );
    }
    let tg_reqs = tg_server.take_requests();
    assert!(
        tg_reqs
            .iter()
            .any(|r| r.target.ends_with("/sendMessage") && r.body.contains("-100999"))
    );
    assert!(
        tg_reqs
            .iter()
            .any(|r| r.target.ends_with("/sendMessage") && r.body.contains("Issue #4 created"))
    );

    // 7. Lead Digest once per day (second call same date is idempotent no-op).
    let now_unix: i64 = "2026-12-01T09:00:00+07:00"
        .parse::<jiff::Timestamp>()
        .unwrap()
        .as_second();
    assert!(
        engine
            .run_digest_once(now_unix, "2026-12-01")
            .await
            .unwrap()
    );
    assert!(
        !engine
            .run_digest_once(now_unix, "2026-12-01")
            .await
            .unwrap()
    );
    let tg_reqs = tg_server.take_requests();
    assert_eq!(tg_reqs.len(), 1);
    let digest_body: Value = serde_json::from_str(&tg_reqs[0].body).unwrap();
    assert_eq!(digest_body["message_thread_id"], json!(42));
    let digest_html = digest_body["text"].as_str().unwrap();
    assert!(digest_html.contains("<code>intelligence</code>"));
    assert!(digest_html.contains("Unassigned"));
    assert!(digest_html.contains("Stale"));
    assert!(digest_html.contains("PR Waiting Review"));
    assert!(digest_html.contains("PR #3"));
    assert!(!digest_html.contains("<b>🔵 In Progress</b>"));

    // 8. `/start`, DM `Refresh` & `Digest Preview`, and unmapped `/help`.
    engine
        .handle_telegram_update(Update {
            update_id: 5,
            message: Some(Message {
                message_id: 501,
                message_thread_id: None,
                chat: Chat {
                    id: 111,
                    kind: "private".to_owned(),
                },
                from: Some(TelegramUser {
                    id: 111,
                    username: Some("alice".to_owned()),
                    first_name: "Alice".to_owned(),
                }),
                text: Some("/start".to_owned()),
            }),
            callback_query: None,
        })
        .await
        .unwrap();
    engine
        .handle_telegram_update(Update {
            update_id: 6,
            message: Some(Message {
                message_id: 502,
                message_thread_id: None,
                chat: Chat {
                    id: 999,
                    kind: "private".to_owned(),
                },
                from: Some(TelegramUser {
                    id: 999,
                    username: None,
                    first_name: "Stranger".to_owned(),
                }),
                text: Some("/help".to_owned()),
            }),
            callback_query: None,
        })
        .await
        .unwrap();
    let tg_reqs = tg_server.take_requests();
    assert_eq!(tg_reqs.len(), 2);
    let start_body: Value = serde_json::from_str(&tg_reqs[0].body).unwrap();
    let start_text = start_body["text"].as_str().unwrap();
    assert!(start_text.contains("Cockpit"));
    assert!(start_text.contains("open issues"));
    assert!(start_text.contains("in progress"));
    assert!(start_text.contains("in review"));
    assert_eq!(
        start_body["reply_markup"]["inline_keyboard"][0][0]["callback_data"],
        json!("n:l:spec")
    );
    assert_eq!(
        start_body["reply_markup"]["inline_keyboard"][0][1]["callback_data"],
        json!("n:l:optimasi")
    );
    assert_eq!(
        start_body["reply_markup"]["inline_keyboard"][1][0]["callback_data"],
        json!("d:preview")
    );
    assert_eq!(
        start_body["reply_markup"]["inline_keyboard"][1][1]["callback_data"],
        json!("s:refresh")
    );
    let unmapped_body: Value = serde_json::from_str(&tg_reqs[1].body).unwrap();
    assert!(unmapped_body["text"].as_str().unwrap().contains("999"));
    assert_eq!(
        unmapped_body["reply_markup"]["inline_keyboard"][0][0]["copy_text"]["text"],
        json!("999")
    );

    // Refresh & Digest Preview in DM edit in-place; Digest Preview allowed for lead and rejected for member.
    engine
        .handle_telegram_update(Update {
            update_id: 7,
            message: None,
            callback_query: Some(CallbackQuery {
                id: "cb_refresh".to_owned(),
                from: TelegramUser {
                    id: 111,
                    username: Some("alice".to_owned()),
                    first_name: "Alice".to_owned(),
                },
                message: Some(CallbackMessage {
                    chat: Chat {
                        id: 111,
                        kind: "private".to_owned(),
                    },
                    message_id: 102,
                    date: 1_700_000_000,
                }),
                data: Some("s:refresh".to_owned()),
            }),
        })
        .await
        .unwrap();
    engine
        .handle_telegram_update(Update {
            update_id: 8,
            message: None,
            callback_query: Some(CallbackQuery {
                id: "cb_prev_deny".to_owned(),
                from: TelegramUser {
                    id: 222,
                    username: Some("bob".to_owned()),
                    first_name: "Bob".to_owned(),
                },
                message: Some(CallbackMessage {
                    chat: Chat {
                        id: 222,
                        kind: "private".to_owned(),
                    },
                    message_id: 103,
                    date: 1_700_000_000,
                }),
                data: Some("d:preview".to_owned()),
            }),
        })
        .await
        .unwrap();
    engine
        .handle_telegram_update(Update {
            update_id: 9,
            message: None,
            callback_query: Some(CallbackQuery {
                id: "cb_prev_ok".to_owned(),
                from: TelegramUser {
                    id: 111,
                    username: Some("alice".to_owned()),
                    first_name: "Alice".to_owned(),
                },
                message: Some(CallbackMessage {
                    chat: Chat {
                        id: 111,
                        kind: "private".to_owned(),
                    },
                    message_id: 102,
                    date: 1_700_000_000,
                }),
                data: Some("d:preview".to_owned()),
            }),
        })
        .await
        .unwrap();
    let tg_reqs = tg_server.take_requests();
    assert!(
        tg_reqs
            .iter()
            .any(|r| r.target.ends_with("/editMessageText") && r.body.contains("open issues"))
    );
    assert!(
        tg_reqs
            .iter()
            .any(|r| r.target.ends_with("/answerCallbackQuery") && r.body.contains("Only leads"))
    );
    assert!(tg_reqs.iter().any(|r| {
        r.target.ends_with("/editMessageText")
            && r.body.contains("Lead Digest")
            && r.body.contains("s:home")
    }));
}

fn dm_callback_update(update_id: i64, user_id: i64, msg_id: i64, data: &str) -> Update {
    let username = match user_id {
        111 => Some("alice".to_owned()),
        222 => Some("bob".to_owned()),
        _ => None,
    };
    Update {
        update_id,
        message: None,
        callback_query: Some(CallbackQuery {
            id: format!("cb_{update_id}"),
            from: TelegramUser {
                id: user_id,
                username,
                first_name: "User".to_owned(),
            },
            message: Some(CallbackMessage {
                chat: Chat {
                    id: user_id,
                    kind: "private".to_owned(),
                },
                message_id: msg_id,
                date: 1_700_000_000,
            }),
            data: Some(data.to_owned()),
        }),
    }
}

fn dm_text_update(update_id: i64, user_id: i64, msg_id: i64, text: &str) -> Update {
    Update {
        update_id,
        message: Some(Message {
            message_id: msg_id,
            message_thread_id: None,
            chat: Chat {
                id: user_id,
                kind: "private".to_owned(),
            },
            from: Some(TelegramUser {
                id: user_id,
                username: Some("alice".to_owned()),
                first_name: "Alice".to_owned(),
            }),
            text: Some(text.to_owned()),
        }),
        callback_query: None,
    }
}

#[tokio::test]
async fn interactive_dm_selector_creates_issue_and_supports_cancel() {
    let created_items = Arc::new(Mutex::new(Vec::<Value>::new()));
    let created_items_srv = Arc::clone(&created_items);

    let forge_server = MockServer::start(move |req| {
        if req.method == "GET"
            && req
                .target
                .starts_with("/api/v1/repos/org/intelligence/labels")
        {
            return (200, json!([{"id": 10, "name": "spec"}]));
        }
        if req.method == "POST" && req.target == "/api/v1/repos/org/intelligence/issues" {
            let body: Value = serde_json::from_str(&req.body).unwrap();
            let mut list = created_items_srv.lock().unwrap();
            let num = (list.len() + 1) as u64;
            let item = issue_json(
                num,
                "open",
                body["title"].as_str().unwrap(),
                body["body"].as_str().unwrap(),
                &["spec"],
                &[],
                None,
                "2026-12-01T10:00:00Z",
            );
            list.push(item.clone());
            return (201, item);
        }
        (404, json!({}))
    })
    .await;

    let next_msg_id = Arc::new(Mutex::new(200i64));
    let tg_server = MockServer::start(move |req| {
        if req.target.ends_with("/sendMessage") {
            let mut id = next_msg_id.lock().unwrap();
            *id += 1;
            return (200, json!({"ok": true, "result": {"message_id": *id}}));
        }
        if req.target.ends_with("/editMessageText") || req.target.ends_with("/answerCallbackQuery")
        {
            return (200, json!({"ok": true, "result": true}));
        }
        (404, json!({"ok": false}))
    })
    .await;

    let config = test_config(&forge_server.base_url, &tg_server.base_url);
    let state = StateStore::open_in_memory().await.unwrap();
    let forge = Arc::new(GiteaForge::new(&config.forge.base_url, "pat").unwrap());
    let telegram = Arc::new(
        TelegramClient::with_group_spacing(&config.telegram.api_base_url, "tok", Duration::ZERO)
            .unwrap(),
    );
    let (_tx, shutdown) = watch::channel(false);

    let engine = Engine {
        config: Arc::clone(&config),
        state: state.clone(),
        forge,
        telegram,
        shutdown,
    };

    // 1. Lead taps category button -> edits DM in-place to Step 1 Repo Picker.
    engine
        .handle_telegram_update(dm_callback_update(1, 111, 50, "n:l:spec"))
        .await
        .unwrap();
    let tg_reqs = tg_server.take_requests();
    assert!(tg_reqs.iter().any(|r| {
        r.target.ends_with("/editMessageText")
            && r.body.contains("Step 1 of 2")
            && r.body.contains("n:r:intel:spec")
            && r.body.contains("s:home")
    }));

    // 2. Non-lead taps n:l:spec -> alert only, no edit.
    engine
        .handle_telegram_update(dm_callback_update(2, 222, 60, "n:l:spec"))
        .await
        .unwrap();
    let tg_reqs = tg_server.take_requests();
    assert_eq!(tg_reqs.len(), 1);
    assert!(
        tg_reqs[0].target.ends_with("/answerCallbackQuery")
            && tg_reqs[0].body.contains("Only leads")
    );

    // 3. Lead taps repo -> edits DM in-place to Step 2 prompt and persists draft.
    engine
        .handle_telegram_update(dm_callback_update(3, 111, 50, "n:r:intel:spec"))
        .await
        .unwrap();
    assert!(state.get_dm_draft(111).await.unwrap().is_some());
    let tg_reqs = tg_server.take_requests();
    assert!(
        tg_reqs
            .iter()
            .any(|r| r.target.ends_with("/editMessageText") && r.body.contains("Step 2 of 2"))
    );

    // 4. Lead taps Cancel -> clears draft and returns Home in-place.
    engine
        .handle_telegram_update(dm_callback_update(4, 111, 50, "n:cancel"))
        .await
        .unwrap();
    assert!(state.get_dm_draft(111).await.unwrap().is_none());
    let tg_reqs = tg_server.take_requests();
    assert!(
        tg_reqs
            .iter()
            .any(|r| r.target.ends_with("/editMessageText") && r.body.contains("Cockpit"))
    );

    // 5. Full flow: pick spec -> pick intel -> send plain message -> issue + Living Card created.
    engine
        .handle_telegram_update(dm_callback_update(5, 111, 50, "n:l:spec"))
        .await
        .unwrap();
    engine
        .handle_telegram_update(dm_callback_update(6, 111, 50, "n:r:intel:spec"))
        .await
        .unwrap();
    let _ = tg_server.take_requests();
    let _ = forge_server.take_requests();

    engine
        .handle_telegram_update(dm_text_update(
            7,
            111,
            51,
            "Improve queue\nAdd backoff metric",
        ))
        .await
        .unwrap();

    assert!(state.get_dm_draft(111).await.unwrap().is_none());
    {
        let items = created_items.lock().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["title"], json!("Improve queue"));
        let body = items[0]["body"].as_str().unwrap();
        assert!(body.contains("Add backoff metric"));
        assert!(body.contains("_Opened via Telegram by @alice (@alice-dev)_"));
    }

    let forge_reqs = forge_server.take_requests();
    assert!(
        forge_reqs
            .iter()
            .any(|r| r.method == "POST" && r.target.ends_with("/issues"))
    );
    let tg_reqs = tg_server.take_requests();
    // Living Card sent to topic 10 in group -100999
    assert!(tg_reqs.iter().any(|r| {
        r.target.ends_with("/sendMessage")
            && r.body.contains("-100999")
            && r.body.contains("\"message_thread_id\":10")
            && r.body.contains("Improve queue")
    }));
    // Confirmation sent in DM with Cockpit back button
    assert!(tg_reqs.iter().any(|r| {
        r.target.ends_with("/sendMessage")
            && r.body.contains("Issue #1 created")
            && r.body.contains("<code>intelligence</code>")
            && r.body.contains("s:home")
    }));
    // Prompt message updated to submitted state (removing Cancel/Change Repo buttons)
    assert!(tg_reqs.iter().any(|r| {
        r.target.ends_with("/editMessageText")
            && r.body.contains("\"message_id\":50")
            && r.body.contains("submitted")
    }));

    // 6. Subsequent plain DM chatter without active draft does nothing.
    engine
        .handle_telegram_update(dm_text_update(8, 111, 52, "Just a random note"))
        .await
        .unwrap();
    assert!(tg_server.take_requests().is_empty());
    assert!(forge_server.take_requests().is_empty());
}
