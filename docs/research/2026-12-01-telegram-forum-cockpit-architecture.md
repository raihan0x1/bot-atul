# Primary-Source Research Report: Telegram Forum Cockpit (Rust + Gitea `v1.27.3` / GitHub)

*All findings verified directly against live primary sources on 2026-12-01 (Telegram Bot API 10.5, `tdlib/telegram-bot-api` C++ source, `go-gitea/gitea` tag `v1.27.3`, `docs.github.com`, `crates.io` API, and OSS GitHub repositories).*

---

## 1. Product Landscape & Gap Check (OSS Self-Hosted Git-Forge ↔ Telegram Bots)

### Audited Primary Repositories & Built-In Integrations

| Tool / Repo | Stack / Storage | Forge Support | (a) Label → Forum Topic | (b) Editable Living Cards | (c) Polling (No Webhook/Admin) | (d) Scheduled Lead Digest | (e) `Claim` / `/new` Write-Back | Primary Source |
|---|---|---|---|---|---|---|---|---|
| **Gitea built-in Telegram webhook** (`v1.27.3`) | Built-in Go | Gitea | **No** (1 static `thread_id` per webhook URL) | **No** (`sendMessage` only) | **No** (webhook, needs repo admin) | **No** | **No** | [services/webhook/telegram.go](https://github.com/go-gitea/gitea/blob/v1.27.3/services/webhook/telegram.go), [routers/web/repo/setting/webhook.go#L427-L440](https://github.com/go-gitea/gitea/blob/v1.27.3/routers/web/repo/setting/webhook.go#L427-L440) |
| **GitHub-GitLab-Notifier** (★8, MIT, active 2026-11) | Single Go binary + SQLite | GitHub, GitLab | **Partial** (auto-creates topics by *event type*, not labels) | **No** (append-only) | **No** (signed webhooks only) | **No** | **No** | [marensovich/GitHub-GitLab-Notifier](https://github.com/marensovich/GitHub-GitLab-Notifier) |
| **gh-notify-go** (★0, active 2026-11) | Go + **Postgres** (no SQLite) | GitHub, GitLab, Gitea, Forgejo, GitVerse | **Partial** (topic picker + label filter per webhook binding) | **No** (append-only) | **No** (GitHub App / webhooks) | **No** (burst rate-limit rollup only) | **No** | [faustyu1/gh-notify-go](https://github.com/faustyu1/gh-notify-go) |
| **GithubBot** (★11, MIT, active 2026-11) | Go + **MongoDB** | GitHub only | **No** | **No** (append-only) | **No** (webhooks + OAuth) | **No** | **Yes** (reply-to-comment, create/assign/merge) | [AshokShau/GithubBot](https://github.com/AshokShau/GithubBot) |
| **notifine** (★62, active 2026-02) | Rust + AWS CDK | GitHub, GitLab | **Partial** (static topic via `/start` + branch filter) | **No** (append-only) | **No** (webhooks) | **No** | **No** | [mhkafadar/notifine](https://github.com/mhkafadar/notifine) |
| **laravel-telegram-git-notifier** (★37, active 2026-11) | PHP 8.4 / Laravel | GitHub, GitLab | **Partial** (multi-topic config) | **No** (append-only) | **No** (webhooks) | **No** | **No** | [cslant/laravel-telegram-git-notifier](https://github.com/cslant/laravel-telegram-git-notifier) |
| **WebHook-Notifier** (★19, active 2026-02) | Python / FastAPI | GitHub, GitLab, Gitea (`push` only) | **No** | **No** | **No** (polling is RSS-only) | **No** | **No** | [hxsyzl/WebHook-Notifier](https://github.com/hxsyzl/WebHook-Notifier) |
| **telegram-gitea-bot / igm-gitea-telegram-bot / hg/gitea-telegram** (★0–1) | Python/Java/TS | Gitea | **No** (or static thread) | **No** | **No** (`hg/gitea-telegram` reads Gitea DB directly!) | **No** | Only `hg/gitea-telegram` (reply) | [DenisArger/telegram-gitea-bot](https://github.com/DenisArger/telegram-gitea-bot), [andrewoficial/igm-gitea-telegram-bot](https://github.com/andrewoficial/igm-gitea-telegram-bot), [hg/gitea-telegram](https://github.com/hg/gitea-telegram) |
| **telegram-action** (★1019) & **Apprise** | GitHub Action / Python lib | CI / Generic | **No** (static `message_thread_id`) | **No** (`sendMessage` only) | **No** | **No** | **No** | [appleboy/telegram-action](https://github.com/appleboy/telegram-action), [caronc/apprise telegram.py](https://github.com/caronc/apprise/blob/master/apprise/plugins/telegram.py) |

### Key Finding on Gitea's Built-In Telegram Webhook (`v1.27.3` vs `v28+`)
- In Gitea `v1.27.3`, `telegramHookParams()` constructs a hardcoded URL: `https://api.telegram.org/bot%s/sendMessage?chat_id=%s&message_thread_id=%s` ([webhook.go#L432](https://github.com/go-gitea/gitea/blob/v1.27.3/routers/web/repo/setting/webhook.go#L432)). It sends `parse_mode: "HTML"` and deprecated `disable_web_page_preview: true` ([telegram.go#L25-L29](https://github.com/go-gitea/gitea/blob/v1.27.3/services/webhook/telegram.go#L25-L29)). (Gitea `main` / v28+ later migrated to Bot API 10.x `InputRichMessage`.) It cannot route by label, cannot edit prior messages, requires repo admin rights, and emits append-only spam.

### Honest Gap Assessment
**A genuine product gap exists.** Virtually every OSS Git↔Telegram tool is a **webhook-driven, append-only event firehose**. Even the best 2026 forum-topic bots (`marensovich/GitHub-GitLab-Notifier`, `faustyu1/gh-notify-go`) route by *event type* or static per-webhook binding and post a new message on every state change. **None** combine:
1. **Stateful in-place Living Cards (`editMessageText`)** eliminating notification fatigue,
2. **Label → Forum Topic routing**,
3. **Zero-webhook / zero-admin outbound polling** (huge for self-hosted Gitea behind NAT/VPN or repos without admin privileges),
4. **Scheduled weekday Lead Digest** for stale/unassigned work items, and
5. **Minimal write-back (`Claim` + `/new`)** in a single static binary + embedded SQLite.

*Caveat*: The differentiation is entirely in **noise-control UX and operational simplicity** (single binary, no public ingress, no Postgres/MongoDB). If the bot triggers Telegram's 20/min flood limits on initial backfill or spams messages on topic moves, it loses that advantage immediately.

---

## 2. Telegram Bot API Primary-Source Constraints (Bot API 10.5, Nov 22, 2026)

Primary docs: [core.telegram.org/bots/api](https://core.telegram.org/bots/api), [core.telegram.org/bots/faq](https://core.telegram.org/bots/faq), and official Bot API server source [tdlib/telegram-bot-api](https://github.com/tdlib/telegram-bot-api).

### Rate Limits & `429` Handling
- **Published thresholds** ([bots/faq#my-bot-is-hitting-limits-how-do-i-avoid-this](https://core.telegram.org/bots/faq#my-bot-is-hitting-limits-how-do-i-avoid-this)):
  - **Single chat**: Avoid **> 1 message/second** (short bursts allowed; sustained traffic returns `429`).
  - **Group / Supergroup**: Bots **cannot send more than 20 messages/minute** in a group. **Crucial**: All Forum Topics live inside **one supergroup `chat_id`** and share this single 20/min ceiling.
  - **Global bulk broadcast**: **~30 messages/second** across chats (Paid Broadcasts via `allow_paid_broadcast` raise this to 1,000/s at 0.1 Stars/msg, requiring ≥100k MAU and 100k Stars).
- **`editMessageText` rate limits**: Not given a separate higher bucket; edits share Telegram's per-chat/per-group flood control, and running a self-hosted `tdlib/telegram-bot-api` server does **not** bypass MTProto server-side limits.
- **`429` / `Retry-After`**: On flood control, Telegram returns `{"ok": false, "error_code": 429, "parameters": {"retry_after": <int seconds>}}` ([bots/api#making-requests](https://core.telegram.org/bots/api#making-requests), [#responseparameters](https://core.telegram.org/bots/api#responseparameters)). Always pause the chat queue for `retry_after` seconds (plus small jitter) rather than retrying immediately.
- **Design trap**: An initial sync of 40 open issues—or a bulk milestone/label edit—will instantly hit the **20/min per-supergroup cap**. You need a per-chat token-bucket outbound queue (~18–19 ops/min steady rate) that **coalesces** multiple dirty updates to the same card into one `editMessageText`.

### `editMessageText` Behavior & Formatting Pitfalls
- **Parameters** ([bots/api#editmessagetext](https://core.telegram.org/bots/api#editmessagetext)): Takes `chat_id` + `message_id` (does **NOT** accept `message_thread_id`, because `message_id` is unique across the supergroup).
- **`message is not modified` (`400 Bad Request`)**: Verified directly in `tdlib/telegram-bot-api` ([Client.cpp#L110-L113](https://github.com/tdlib/telegram-bot-api/blob/master/telegram-bot-api/Client.cpp#L110-L113)):
  > `"message is not modified: specified new message content and reply markup are exactly the same as a current content and reply markup of the message"`
  Per TDLib maintainer `levlam` ([tdlib/telegram-bot-api#624](https://github.com/tdlib/telegram-bot-api/issues/624)), treat this as idempotent success. Better: store a content+markup hash in SQLite and skip no-op `editMessageText` calls so they don't burn your 20/min budget.
- **Max length**: **1–4096 characters after entity parsing** ([bots/api#sendmessage](https://core.telegram.org/bots/api#sendmessage), [#editmessagetext](https://core.telegram.org/bots/api#editmessagetext)). Truncate card text safely with margin (e.g., ≤3800 chars) on UTF-8 char boundaries.
- **Link previews**: Use `link_preview_options: {"is_disabled": true}` ([bots/api#linkpreviewoptions](https://core.telegram.org/bots/api#linkpreviewoptions)); `disable_web_page_preview` was replaced by `LinkPreviewOptions`.
- **`parse_mode`: Use `HTML`, NOT `MarkdownV2`**:
  - **HTML** ([bots/api#html-style](https://core.telegram.org/bots/api#html-style)): Only `<`, `>`, `&` must be escaped as `&lt;`, `&gt;`, `&amp;` (plus `&quot;` in attributes like `<a href="...">`). **Gotcha**: Telegram supports **only 4 named HTML entities** (`&lt;`, `&gt;`, `&amp;`, `&quot;`) plus numeric entities—do not emit `&apos;` or `&nbsp;`! Bonus: HTML cleanly supports `<blockquote expandable>` (great for long descriptions/CI details) and native localized `<tg-time unix="..." format="r">` relative timestamps.
  - **MarkdownV2** ([bots/api#markdownv2-style](https://core.telegram.org/bots/api#markdownv2-style)): Requires escaping **18 characters** (`_ * [ ] ( ) ~ \` > # + - = | { } . !`) outside entities, `\` and `` ` `` inside code blocks, `\` and `)` inside link URLs, and manual disambiguation of `___`. Unescaped hyphens/dots in Git issue titles or PR branches constantly cause `400` parse failures.

### Forum Topic API Gotchas (CRITICAL)
1. **`General` topic `message_thread_id` trap — OMIT it, NEVER pass `1`!**
   Verified directly in `tdlib/telegram-bot-api` C++ source ([Client.h#L70](https://github.com/tdlib/telegram-bot-api/blob/master/telegram-bot-api/Client.h#L70), [Client.cpp#L9491-L9494](https://github.com/tdlib/telegram-bot-api/blob/master/telegram-bot-api/Client.cpp#L9491-L9494), [Client.cpp#L20863-L20932](https://github.com/tdlib/telegram-bot-api/blob/master/telegram-bot-api/Client.cpp#L20863-L20932)) and open issue [#798](https://github.com/tdlib/telegram-bot-api/issues/798):
   - Internally `GENERAL_FORUM_TOPIC_ID = 1`.
   - When calling `sendMessage` into a forum supergroup with `message_thread_id = 1`, Bot API **explicitly rejects it with `400 Bad Request: message thread not found`** (`if (forum_topic_id == GENERAL_FORUM_TOPIC_ID) return fail_query(400, ...)`). To post in `General`, **omit `message_thread_id` (`None`)**.
   - On incoming `Message` objects from `General`, Bot API maps `GENERAL_FORUM_TOPIC_ID` → `0` (omits `message_thread_id`) and sets `is_topic_message` to false (omitted).
   - Dedicated methods exist for General: `closeGeneralForumTopic`, `reopenGeneralForumTopic`, `editGeneralForumTopic`, `hideGeneralForumTopic`, `unhideGeneralForumTopic` (none take `message_thread_id`).
2. **NO `getForumTopics` endpoint exists in Telegram Bot API (still absent in Bot API 10.5)** ([bots/api](https://core.telegram.org/bots/api), [tdlib/telegram-bot-api#835](https://github.com/tdlib/telegram-bot-api/issues/835)).
   - Bots **cannot list existing forum topics** at startup. Topic IDs must either be: (a) created by the bot via `createForumTopic` (requires `can_manage_topics` admin right; returns `ForumTopic.message_thread_id`) and persisted in SQLite, (b) configured explicitly in config, or (c) captured from an incoming command inside that topic.
3. **`closeForumTopic` behavior** ([bots/api#closeforumtopic](https://core.telegram.org/bots/api#closeforumtopic)):
   - Requires the bot to be a chat administrator with `can_manage_topics` (unless the bot itself created the topic). Closing blocks regular members from posting new messages in that topic; `editMessageText` operates on `(chat_id, message_id)` independently of topic closed state, and an admin bot with `can_manage_topics` can still post/reopen.
4. **No "move message between topics" API**: If a Work Item's routing label changes from Topic A to Topic B, Telegram cannot move the message. You must either keep the Living Card in its original topic (updating its label line in-place) or post a new card in Topic B and tombstone/delete the old one (note bots cannot delete messages >48h old without appropriate admin deletion permissions; [tdlib/telegram-bot-api#403](https://github.com/tdlib/telegram-bot-api/issues/403)).

### Inline Keyboards & Callbacks
- **`callback_data` limit**: Strictly **1–64 bytes** (UTF-8 bytes, not chars; [bots/api#inlinekeyboardbutton](https://core.telegram.org/bots/api#inlinekeyboardbutton)). Encode compact IDs (e.g. `c:<repo_id>:<issue_num>` ≈ 10–16 bytes), never raw `owner/repo` strings.
- **Mixing URL + callback buttons**: Each `InlineKeyboardButton` must set **exactly one** action field (besides `text`, `icon_custom_emoji_id`, `style`), and `InlineKeyboardMarkup.inline_keyboard` is `Array<Array<InlineKeyboardButton>>` ([bots/api#inlinekeyboardmarkup](https://core.telegram.org/bots/api#inlinekeyboardmarkup)), so URL buttons (`Open #42`) and callback buttons (`Claim`) mix freely in the **same row**.
- **Bot API 10.x bonus**: `InlineKeyboardButton.style` supports `"primary"` (blue), `"success"` (green), `"danger"` (red) — zero-cost visual hierarchy for `Claim`.
- **`answerCallbackQuery` mandatory**: Clients display a loading progress indicator until `answerCallbackQuery` is called (even with empty text; 0–200 chars optional toast/alert) ([bots/api#callbackquery](https://core.telegram.org/bots/api#callbackquery), [#answercallbackquery](https://core.telegram.org/bots/api#answercallbackquery)). Note `CallbackQuery.message` is `MaybeInaccessibleMessage` (`InaccessibleMessage` has `date == 0`; [#inaccessiblemessage](https://core.telegram.org/bots/api#inaccessiblemessage)).

---

## 3. Rust Ecosystem Primary-Source Check

All versions, release dates, MSRVs, and dependency counts pulled live from [crates.io API](https://crates.io) and official GitHub repos on 2026-12-01.

### Telegram Bot Client: `teloxide` vs `frankenstein` vs Raw `reqwest`

| Dimension | `teloxide` `0.17.0` (`teloxide-core` `0.13.0`) | `frankenstein` `0.54.0` | Raw `reqwest` `0.13.5` |
|---|---|---|---|
| **Last crates.io release** | **2025-07-11** (>16 months stale!) ([crates.io](https://crates.io/crates/teloxide)) | **2026-11-28** (3 days ago) ([crates.io](https://crates.io/crates/frankenstein)) | **2026-09-08** ([crates.io](https://crates.io/crates/reqwest)) |
| **Bot API coverage** | **Bot API 9.1** published (`master` unreleased at 9.2; PR [#1482](https://github.com/teloxide/teloxide/pull/1482) for 10.3 still open) ([CHANGELOG](https://github.com/teloxide/teloxide/blob/master/CHANGELOG.md)) | **Bot API 10.5** (tracks every release within days, incl. 9.4–10.5) ([CHANGELOG](https://github.com/ayrat555/frankenstein/blob/master/CHANGELOG.md)) | Exact subset you need (Bot API 10.5) |
| **Forum Topics (`message_thread_id`)** | Yes | Yes (incl. Bot API 10.x `style`, `LinkPreviewOptions`, etc.) | Yes (~10 lines of `serde` structs) |
| **Direct required deps** | **17** (`teloxide`) + **24** (`teloxide-core`) incl. `dptree`, `chrono`, `uuid`, `stacker`, `derive_more`, `rgb` | **6** (`bon`, `macro_rules_attribute`, `paste`, `serde`, `serde_with`, `thiserror`) + optional `client-reqwest` | **0 extra** (already needed for Gitea/GitHub!) |
| **`reqwest` & TLS** | Published `0.13.0` pins **`reqwest ^0.12.7`** + default `native-tls` (forces dual `reqwest 0.12+0.13`!) | **`reqwest ^0.13`** with **`rustls`** default (`client-reqwest`) or sync `ureq 3` (`client-ureq`) | **`reqwest 0.13.5`** with `rustls` — single shared HTTP client & TLS stack |
| **Maintenance / Risk** | 4.3k★, MIT, active PRs on `master` but stalled release cadence | 380★, `#![forbid(unsafe_code)]`, **very active**, frequent breaking semver bumps, **WTFPL license** | Industry standard (977M dl, MIT/Apache-2.0) |
| **Compile time & binary size** | Heaviest (huge generated Bot API type/requester tree + `dptree` macros + dual `reqwest`) | Medium (full Bot API 10.5 type generation via `bon`, light runtime) | **Smallest & fastest** (only ~7–8 methods serialized) |

**Verdict (Telegram client)**:
- **Avoid `teloxide 0.17.0`**: Stale on crates.io (Bot API 9.1), pins `reqwest 0.12` (clashing with `reqwest 0.13`), pulls 40+ direct deps and `dptree` machinery for a bot with only 1 slash command (`/new`) and 1 callback button (`Claim`).
- **Best fit**: **Raw `reqwest 0.13` + ~200 lines of `serde` DTOs** — this bot only calls ~8 Telegram methods (`getMe`, `getUpdates`, `sendMessage`, `editMessageText`, `answerCallbackQuery`, `createForumTopic`, `closeForumTopic`, `setMyCommands`). You get zero extra compile/binary bloat, immunity to Bot API breaking changes in unrelated objects (Stories/Gifts/Stars), and first-class handling of `429 retry_after` and `400 message is not modified`.
- **Strong runner-up**: **`frankenstein 0.54.0` (`features = ["client-reqwest"]`)** if you want typed Bot API 10.5 bindings immediately and don't mind WTFPL or pinning minor versions. (Note: `frankenstein` is a pure API client—you still write the `getUpdates` loop and 20/min token bucket yourself, which is actually desirable here.)

### Embedded SQLite: `rusqlite` (bundled) vs `sqlx` (sqlite)

| Dimension | `rusqlite` `0.43.0` (`bundled`) | `sqlx` `0.9.1` (`runtime-tokio`, `sqlite`) |
|---|---|---|
| **Release / MSRV / License** | **2026-11-15**, MSRV **`1.89.0`**, MIT ([crates.io](https://crates.io/crates/rusqlite)) | **2026-11-18**, MSRV **`1.94.0`**, Apache-2.0 ([crates.io](https://crates.io/crates/sqlx)) |
| **Direct required deps** | **5** (`bitflags`, `fallible-iterator`, `fallible-streaming-iterator`, `libsqlite3-sys 0.40`, `smallvec`) | **35+** (`sqlx-core`: 20 req + `sqlx-sqlite`: 15 req incl. `flume`, `futures-*`, `crossbeam-queue`, `hashbrown`, `indexmap`, `url`, `tracing`) + optional `sqlx-macros` |
| **Bundled SQLite** | SQLite **3.54.1** via `libsqlite3-sys` (`cc` + `bundled_bindings`) ([Cargo.toml](https://github.com/rusqlite/rusqlite/blob/master/libsqlite3-sys/Cargo.toml)) | Uses the exact same `libsqlite3-sys` (`>=0.30.1, <0.41.0`) with `bundled` feature ([sqlx-sqlite/Cargo.toml](https://github.com/launchbadge/sqlx/blob/main/sqlx-sqlite/Cargo.toml)) |
| **Async architecture** | Synchronous C FFI — wrap 1 WAL-mode `Connection` in a tiny actor/channel or `spawn_blocking` | **Also wraps sync C FFI in OS threads**: *"Each SQLite connection has a dedicated thread"* driven over a `flume` channel ([worker.rs#L28](https://github.com/launchbadge/sqlx/blob/main/sqlx-sqlite/src/connection/worker.rs#L28)) |
| **Static `musl` build** | Native `x86_64-unknown-linux-musl` builds cleanly via `cc`; cross-arch (`aarch64`/`armv7` musl) needs proper musl C cross-compiler (`zigbuild`/`cross`) to avoid C ABI issues ([rusqlite#914](https://github.com/rusqlite/rusqlite/issues/914), [#1290](https://github.com/rusqlite/rusqlite/issues/1290)) | Identical `libsqlite3-sys` C cross-compile constraint, plus heavier Rust compile/link time |

**Verdict (SQLite)**: **`rusqlite 0.43.0` (`features = ["bundled"]`)** wins decisively for a small single-binary state store (card registry, poll cursors, Telegram↔Forge user map, digest state). `sqlx-sqlite` adds 30+ crates and a higher MSRV (`1.94`) only to run the same `libsqlite3-sys` on a background OS thread anyway.

### Scheduler Quick Check
- For a single weekday Lead Digest (e.g., Mon–Fri 09:00 in a configured IANA timezone), **`jiff 1.0.3`** (2026-11-24, MSRV `1.85`, built-in TZDB/DST support, 4 deps; [crates.io/crates/jiff](https://crates.io/crates/jiff)) + `tokio::time::sleep_until` in ~20 lines avoids pulling `tokio-cron-scheduler 0.15.1` (last updated 2025-10-28, pulls `chrono`, `chrono-tz`, `croner`, `uuid`, `num-derive`; [crates.io/crates/tokio-cron-scheduler](https://crates.io/crates/tokio-cron-scheduler)). If arbitrary cron syntax is later required, `cron 0.17.0` ([crates.io/crates/cron](https://crates.io/crates/cron)) is far lighter.

---

## 4. Gitea (`v1.27.3`) & GitHub REST API Parity

*Note on Gitea versioning*: `v1.27.3` was released **2026-08-29** ([tag v1.27.3](https://github.com/go-gitea/gitea/releases/tag/v1.27.3)). Starting `v28.0.0` (2026-09-29, latest `v28.4.0`), Gitea dropped the leading `1.`. All Gitea lines below are verified at exact tag **`v1.27.3`**.

### `GET /repos/{owner}/{repo}/issues` vs `/pulls` & Polling Parity

| Capability | Gitea `v1.27.3` (Verified Source) | GitHub REST (`2022-11-28` / `2026-03-10`) | Design Implication / Gotcha |
|---|---|---|---|
| **Query params on `/issues`** | `state` (`open`/`closed`/`all`), `type` (`issues`/`pulls`), `labels`, `milestones`, `q`, `since` (RFC 3339), `before`, `created_by`, `assigned_by`, `mentioned_by`, `page`, `limit` ([issue.go#L254-L329](https://github.com/go-gitea/gitea/blob/v1.27.3/routers/api/v1/repo/issue.go#L254-L329)) | `state` (`open`/`closed`/`all`, default `open`), `labels`, `milestone`, `assignee`, `creator`, `mentioned`, `sort` (`created`/`updated`/`comments`), `direction`, `since` (ISO 8601), `per_page`, `page` ([docs](https://docs.github.com/en/rest/issues/issues?apiVersion=2022-11-28#list-repository-issues)) | GitHub lacks `type=issues|pulls` (inspect `pull_request` key). **Gitea lacks `sort` on `/issues`** — it hardcodes `SortByCreatedDesc` ([issue.go#L420](https://github.com/go-gitea/gitea/blob/v1.27.3/routers/api/v1/repo/issue.go#L420))! Always drain all pages of `since` on Gitea. |
| **Page size cap** | Default `30`, **hard cap `50`** (`API.MaxResponseItems`) unless admin overrides `app.ini` ([setting/api.go](https://github.com/go-gitea/gitea/blob/v1.27.3/modules/setting/api.go)) | Default `30`, max **`100`** (`per_page`) | Never assume `limit=100` returns 100 rows on Gitea; follow `Link` header / `X-Total-Count` or loop until `len(items) < page_size`. |
| **`ETag` / `If-Modified-Since` (`304`)** | **NOT SUPPORTED** on `/issues`, `/pulls`, or `/issues/{index}/timeline` (verified absent across `issue.go`, `pull.go`, `issue_comment.go`; `httpcache` only used on file blobs) | **SUPPORTED** (`ETag` / `If-None-Match` → `304 Not Modified`); **304s do NOT count against 5,000 req/hr primary rate limit** ([best practices](https://docs.github.com/en/rest/using-the-rest-api/best-practices-for-using-the-rest-api?apiVersion=2022-11-28#use-conditional-requests), [rate limits](https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api?apiVersion=2022-11-28)) | On Gitea, rely on `state=all&since=<cursor>` for tiny JSON payloads. On GitHub, send `If-None-Match` too so 15s polling (240 req/hr/repo) burns ~0 quota when idle. |
| **`since` boundary semantics** | **Inclusive `>=`** at 1-second Unix resolution: `issue.updated_unix >= UpdatedAfterUnix` ([issue_search.go#L262-L264](https://github.com/go-gitea/gitea/blob/v1.27.3/models/issues/issue_search.go#L262-L264)) | Returns items updated at/after `since` | **Do NOT add `+1s`** to the cursor (risks dropping same-second updates). Pass exact `max(updated_at)` and deduplicate via SQLite state hash. |
| **`labels` filter semantics** | **TRAP**: Swagger doc says *"any"* ([issue.go#L278](https://github.com/go-gitea/gitea/blob/v1.27.3/routers/api/v1/repo/issue.go#L278)), **but SQL is `AND`** (`count(*) = len(includedLabelIDs)` in [issue_search.go#L158-L165](https://github.com/go-gitea/gitea/blob/v1.27.3/models/issues/issue_search.go#L158-L165) via [db/options.go#L94-L98](https://github.com/go-gitea/gitea/blob/v1.27.3/modules/indexer/issues/db/options.go#L94-L98))! | **AND** (issues must have all listed labels) | Do **not** filter by topic labels in the query string; poll all repo items and route to Forum Topics locally. |
| **PRs in `/issues` vs `/pulls`** | `/issues` returns PRs with `pull_request: {merged, merged_at, draft, html_url}` ([structs/issue.go#L32-L36](https://github.com/go-gitea/gitea/blob/v1.27.3/modules/structs/issue.go#L32-L36)). Missing `head`/`base`, `mergeable`, `requested_reviewers`, `merged_by`, review state ([structs/pull.go](https://github.com/go-gitea/gitea/blob/v1.27.3/modules/structs/pull.go)). **`/pulls` has NO `since` param** and expects integer label IDs ([pull.go#L50-L110](https://github.com/go-gitea/gitea/blob/v1.27.3/routers/api/v1/repo/pull.go#L50-L110)). | `/issues` returns PRs with minimal `pull_request` object. **`/pulls` has NO `since` param** ([docs](https://docs.github.com/en/rest/pulls/pulls?apiVersion=2022-11-28#list-pull-requests)). | **Unified polling pattern**: Poll `/issues?state=all&since=<cursor>` once per repo; ONLY call `GET /pulls/{number}` (and reviews) for items with `pull_request != null` whose `updated_at` changed! |

### Detecting PR-to-Issue Links (Gitea vs GitHub)
- **Gitea `v1.27.3`**:
  - Has **no dedicated `/pulls/{index}/closing-issues` REST endpoint** (verified across all handlers in [routers/api/v1/repo/pull.go](https://github.com/go-gitea/gitea/blob/v1.27.3/routers/api/v1/repo/pull.go)).
  - **Does** record cross-references on the **referenced issue's** timeline at `GET /repos/{owner}/{repo}/issues/{index}/timeline` ([issue_comment.go#L123-L212](https://github.com/go-gitea/gitea/blob/v1.27.3/routers/api/v1/repo/issue_comment.go#L123-L212)): a `TimelineComment` of type `pull_ref` (`CommentTypePullRef`, [models/issues/comment.go#L76](https://github.com/go-gitea/gitea/blob/v1.27.3/models/issues/comment.go#L76)) includes `ref_issue` (the PR) and `ref_action` (`"closes"`, `"reopens"`, `"none"`, `"neutered"`; [structs/issue_comment.go#L82-L86](https://github.com/go-gitea/gitea/blob/v1.27.3/modules/structs/issue_comment.go#L82-L86), [modules/references/references.go#L63-L73](https://github.com/go-gitea/gitea/blob/v1.27.3/modules/references/references.go#L63-L73)).
  - **Practical approach**: Because polling `/timeline` per issue is N+1 HTTP calls, **parse the PR body with regex** using Gitea's exact default `CloseKeywords` (`close, closes, closed, fix, fixes, fixed, resolve, resolves, resolved`; [setting/repository.go#L232](https://github.com/go-gitea/gitea/blob/v1.27.3/modules/setting/repository.go#L232)) → zero extra requests and works on both Gitea & GitHub. Optionally query `/issues/{index}/timeline` only on changed issues if you need commit/comment refs.
- **GitHub**:
  - REST `/pulls/{pull_number}` does **not** expose linked/closing issues.
  - Options: (1) same PR body keyword regex (zero extra calls, misses manual UI "Development" sidebar links), (2) REST `GET /repos/{owner}/{repo}/issues/{issue_number}/timeline` (`connected`, `disconnected`, `cross-referenced` events — [issue-event-types](https://docs.github.com/en/rest/using-the-rest-api/issue-event-types?apiVersion=2022-11-28#connected)), or (3) **GraphQL `PullRequest.closingIssuesReferences`** ([graphql objects#pullrequest](https://docs.github.com/en/graphql/reference/objects#pullrequest)) as the authoritative source when GitHub support is added.

### Token Scopes, Permissions, Assignees Semantics & Audit Attribution

1. **CRITICAL SCOPE TRAP on Gitea `v1.27.3`**:
   - In [routers/api/v1/api.go#L1553-L1673](https://github.com/go-gitea/gitea/blob/v1.27.3/routers/api/v1/api.go#L1553-L1673), `/issues`, `/issues/{index}`, `/issues/{index}/assignees`, and `/issues/{index}/timeline` require `AccessTokenScopeCategoryIssue` (**`write:issue`** implies `read:issue`; [access_token_scope.go#L77-L122](https://github.com/go-gitea/gitea/blob/v1.27.3/models/auth/access_token_scope.go#L77-L122)).
   - **HOWEVER**, `/pulls` and `/pulls/{index}` live under `AccessTokenScopeCategoryRepository` ([api.go#L1428-L1537](https://github.com/go-gitea/gitea/blob/v1.27.3/routers/api/v1/api.go#L1428-L1537))! A PAT with only `write:issue` gets **`403` on `/pulls`** unless it **also** has **`read:repository`**.
   - **Minimum PAT scopes**:
     - **Gitea `v1.27.3`**: `write:issue` + `read:repository` (and the underlying user must have **repo Write permission on Issues/PRs**, otherwise `POST /issues` silently strips `labels` and ignores `assignees`/`milestone`/`deadline`; [issue.go#L589-L622](https://github.com/go-gitea/gitea/blob/v1.27.3/routers/api/v1/repo/issue.go#L589-L622)).
     - **GitHub Fine-grained PAT**: `Issues: Read and write` + `Pull requests: Read` (+ implicit `Metadata: Read`); Classic PAT: `repo` (private) / `public_repo` (public). Without push/triage access, `assignees` and `labels` are silently dropped ([docs](https://docs.github.com/en/rest/issues/issues?apiVersion=2022-11-28#update-an-issue)).

2. **Assignees Semantics — SURPRISING GOOD NEWS for Gitea `v1.27.3`**:
   - **`PATCH /repos/{owner}/{repo}/issues/{index}`** on **both** Gitea ([issue.go#L787-L799](https://github.com/go-gitea/gitea/blob/v1.27.3/routers/api/v1/repo/issue.go#L787-L799), [services/issue/assignee.go#L88-L166](https://github.com/go-gitea/gitea/blob/v1.27.3/services/issue/assignee.go#L88-L166)) and GitHub ([docs](https://docs.github.com/en/rest/issues/issues?apiVersion=2022-11-28#update-an-issue)) **REPLACES the entire assignees array** (`[]` clears all) — using `PATCH` for `Claim` creates a lost-update race when two engineers click `Claim`. (Note: Gitea `v1.27.3` has `content_version` optimistic locking on `body` edits only, NOT on `assignees`.)
   - **HOWEVER, Gitea `v1.27.3` added atomic append/remove endpoints matching GitHub!**
     - **Gitea `v1.27.3`**: **`POST /repos/{owner}/{repo}/issues/{index}/assignees`** (`201 Created`) and `DELETE .../assignees` (`200 OK`), added in 2026 ([issue_assignee.go](https://github.com/go-gitea/gitea/blob/v1.27.3/routers/api/v1/repo/issue_assignee.go), [services/issue/assignee.go#L205-L246](https://github.com/go-gitea/gitea/blob/v1.27.3/services/issue/assignee.go#L205-L246)) — atomically appends in a DB transaction without clobbering existing assignees! *(Fallback note: if supporting older Gitea <1.27, check for 404/405 and fall back to read-modify-write `PATCH`.)*
     - **GitHub**: **`POST /repos/{owner}/{repo}/issues/{issue_number}/assignees`** (`201 Created`, preserves existing assignees, max 10; [docs](https://docs.github.com/en/rest/issues/assignees?apiVersion=2022-11-28#add-assignees-to-an-issue)).
   - **Recommendation**: Use `POST .../issues/{index}/assignees` (`{"assignees": ["<login>"]}`) for `Claim` on **both** Gitea `v1.27.3` and GitHub!

3. **Audit Attribution with a Single PAT**:
   - On both Gitea (`PosterID: ctx.Doer.ID`, [issue.go#L580](https://github.com/go-gitea/gitea/blob/v1.27.3/routers/api/v1/repo/issue.go#L580)) and GitHub, all writes (`POST /issues`, `POST .../assignees`) appear in Forge audit/timeline history as performed by the **PAT owner**.
   - **Gitea-only `Sudo` header trap**: Gitea supports `Sudo: <username>` (or `?sudo=<username>`) to set `ctx.Doer = user` ([api.go#L106-L134](https://github.com/go-gitea/gitea/blob/v1.27.3/routers/api/v1/api.go#L106-L134)), **but strictly requires `ctx.Doer.IsAdmin` (site administrator)**—which violates least privilege and has no GitHub equivalent.
   - **Recommended pattern**: Use a dedicated **bot/machine user** (`cockpit-bot`) with least-privilege repo Write/Triage access + minimal PAT scopes (`write:issue` + `read:repository` on Gitea), and append provenance to `/new` issue bodies (e.g., `_Opened via Telegram by @tg_handle (@forge_login)_`).

---

## Top 8 Design-Breaking Traps to Bake Into the Architecture Day 1

1. **General Topic `message_thread_id = 1` crashes with `400`** → Always serialize `General` as omitted (`None`), never `1`.
2. **No `getForumTopics` in Telegram Bot API** → Persist topic IDs in SQLite (created via `createForumTopic` or configured/discovered from commands).
3. **20 msgs/min shared per supergroup (across all topics, sending + editing)** → Enforce a per-chat outbound token bucket + dirty-card coalescing + SQLite content/markup hash to skip no-op edits (and treat `400 message is not modified` as success).
4. **HTML > MarkdownV2** (and only 4 named HTML entities: `&lt; &gt; &amp; &quot;`) → Never emit MarkdownV2 or `&apos;`/`&nbsp;`.
5. **No "move message to topic" in Telegram** → Explicitly decide whether label changes keep cards in place or repost+tombstone.
6. **Gitea `/issues` has NO `ETag`, NO `sort` param (always `created_desc`), a silent 50-item page cap, and `labels` is `AND` (despite Swagger saying "any")** → Poll `state=all&since=<exact_cursor>` without label filters, drain all pages, and only enrich changed PRs via `GET /pulls/{index}`.
7. **Gitea PAT scope split** → `/pulls` needs `read:repository`, while `/issues` needs `write:issue`.
8. **Use `POST .../issues/{index}/assignees` (NOT `PATCH`) for `Claim`** → Atomic append exists on **both** Gitea `v1.27.3` and GitHub, eliminating concurrent-claim overwrite races.

---
*Skipped/not benchmarked*: empirical Rust binary size / compile-time builds on local disk (read-only research scope) and non-GitHub Forgejo-specific forks beyond `go-gitea/gitea` `v1.27.3`. *Risk to note*: Gitea's `POST .../issues/{index}/assignees` was added in 2026 (`v1.27.x`); if anyone runs an older Gitea (<1.27), `Claim` must detect `404/405` and fall back to read-modify-write `PATCH`.
