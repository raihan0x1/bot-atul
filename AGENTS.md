# AGENTS.md

Coding agent guide for `bot-atul` (Telegram Forum Cockpit in Rust). Consult `GLOSSARY.md` for canonical terminology and `docs/adr/` for architectural decisions before making changes.

## Commands

- Format check: `cargo fmt --check`
- Lint: `cargo clippy --all-targets -- -D warnings`
- Test suite: `cargo test`
- Release build: `cargo build --release --locked`

## Architecture Rules

- Never run blocking SQLite (`rusqlite`) or filesystem I/O directly on async Tokio runtime threads; wrap DB calls in `tokio::task::spawn_blocking` and use `tokio::fs` for async file reads.
- Always serialize `TopicTarget::General` as `message_thread_id: None` (omitted); Telegram rejects `1` with HTTP 400.
- Route outbound Telegram messages/edits through the supergroup rate limiter and skip no-op edits via SQLite content hash.
- Git Forge is the single Source of Truth for Work Items; do not invent local ticket states outside Forge state.

## Agent skills

### Issue tracker

GitHub Issues on `raihan0x1/bot-atul` via the `gh` CLI. See `docs/agents/issue-tracker.md`.

### Triage labels

Five canonical triage labels (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`). See `docs/agents/triage-labels.md`.

### Domain docs

Single-context layout (`GLOSSARY.md` and `docs/adr/` at the repo root). See `docs/agents/domain.md`.
