# Clean Rust Single-Binary Rewrite for Self-Hosted Teams

Status: accepted

We are replacing the legacy Python helpdesk bot cleanly with a single-binary Rust service focused exclusively on small engineering teams using Telegram Forum Groups. Legacy helpdesk workflows (6-step DM intake, customer message relay, Excel exports) and multi-tenant SaaS concerns (OAuth, billing, web UI, tenant isolation) are explicitly out of scope.

## Consequences

- Distribution is a single low-memory static binary plus one config file and embedded SQLite state, suitable for internal servers and public open-source self-hosting.
- Implementation replaces the legacy Python codebase cleanly on `main` without maintaining dual `v1`/`v2` trees (older code remains in Git history).
