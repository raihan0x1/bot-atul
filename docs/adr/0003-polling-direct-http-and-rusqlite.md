# Incremental Polling, Direct Telegram HTTP, and Embedded `rusqlite`

Status: accepted

The service syncs Forge changes via fast incremental polling (configurable, default 15s) rather than requiring inbound webhooks, calls the Telegram Bot API directly using `reqwest` (`rustls`) with minimal `serde` DTOs, stores local card/cursor state in SQLite via `rusqlite` (`bundled`), and schedules the weekday Lead Digest with `jiff` plus `tokio::time::sleep_until`.

## Considered Options

- **Webhooks for MVP**: Rejected because 3 of 4 target Gitea repositories lack repo-admin access and self-hosted teams frequently run behind NAT/VPN without public ingress; webhooks remain a future optional mode.
- **`teloxide` (`0.17.0`)**: Rejected because its crates.io release is >16 months stale (Bot API 9.1), pins `reqwest 0.12`, and adds ~40 direct dependencies for a bot calling ~8 Telegram methods.
- **`sqlx` (`0.9.1`)**: Rejected because it adds 35+ dependencies and a higher MSRV while still wrapping `libsqlite3-sys` on background OS threads.

## Consequences

- Zero inbound ports or Forge repo-admin privileges are needed to deploy.
- Outbound Telegram sends and edits must pass through a per-supergroup rate limiter (shared 20 msgs/min ceiling) with SQLite content-hash deduplication, and `General` topic messages must omit `message_thread_id` (never pass `1`).
