<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./docs/banner-dark.webp">
  <img alt="raihan0x1/bot-atul — Telegram Forum cockpit for Git Forges" src="./docs/banner-light.webp">
</picture>

[![CI](https://img.shields.io/github/actions/workflow/status/raihan0x1/bot-atul/ci.yml?branch=main&style=flat-square&label=CI&labelColor=121A2E)](https://github.com/raihan0x1/bot-atul/actions/workflows/ci.yml)
[![License](https://img.shields.io/github/license/raihan0x1/bot-atul?style=flat-square&label=License&labelColor=121A2E&color=1E5141)](./LICENSE)

Self-hosted, single-binary Rust service that turns a Telegram Forum Group into a live engineering cockpit backed by your Git Forge (`Gitea` first, `GitHub`-ready architecture).

## What It Does

- **Living Cards (No Notification Spam):** Tracks issues and pull requests via incremental Forge polling (default `15s`) and edits one message in place per Work Item using content-hash deduplication.
- **Label → Forum Topic Routing:** Ordered `first-match-wins` rules map Work Items into specific Forum Topics without duplicating cards.
- **PR-to-Issue Merging:** Pull requests referencing `Closes #N` / `Fixes #N` / `Part of #N` update the parent issue's Living Card inline instead of creating a second card.
- **Weekday Lead Digest:** Posts a scheduled summary (unassigned and in-progress Work Items, stale items, draft PRs, and PRs waiting review) to your chosen Forum Topic.
- **Lightweight Write-Back:** Inline `🙋 Claim` button (transitions to `🤝 Join` once assigned, appending assignees atomically for any mapped member) and `/new <repo_alias> <label> <title>` command (restricted to `role = "lead"`) with Telegram provenance attribution.
- **Zero Webhooks / Zero Open Ports:** Outbound-only HTTPS polling + embedded SQLite (`WAL` mode), ideal behind NAT/VPN or on repos without admin rights.

## Quickstart

1. Copy the template config and env file:
   ```bash
   cp config.example.toml config.toml
   cp .env.example .env
   ```
2. Create a dedicated bot/machine account (or PAT) on your Forge:
   - **Gitea `v1.27.3+` PAT scopes:** `write:issue` **and** `read:repository` (required because `/pulls` is scoped under `repository`, while `/issues` is under `issue`), with repo Write/Triage access.
   - **Telegram Bot:** add the bot to your supergroup with Topics enabled (keep work topics open for thread replies).
3. Fill in `config.toml` (repos, Forum Topic IDs, `[[members]]`) and `.env` (`TELEGRAM_BOT_TOKEN`, `FORGE_TOKEN`).
   - **Important:** to route to the `General` topic, **omit** `topic_id` / `digest_topic_id`. Never set `1` (Telegram rejects `message_thread_id = 1` with HTTP 400).
4. Run with Docker Compose:
   ```bash
   docker compose up -d --build
   ```
   Or build locally:
   ```bash
   cargo build --release --locked
   TELEGRAM_BOT_TOKEN=... FORGE_TOKEN=... CONFIG_PATH=config.toml STATE_DB_PATH=data/state.db ./target/release/bot-atul
   ```

## Development

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release --locked
```

See [GLOSSARY.md](./GLOSSARY.md) for canonical domain terms and [`docs/adr/`](./docs/adr) for architecture decisions.

## License

MIT — see [LICENSE](./LICENSE).
