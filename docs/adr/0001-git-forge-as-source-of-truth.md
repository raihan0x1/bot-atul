# Git Forge as Single Source of Truth

Status: accepted

Work Items (issues and pull requests) live exclusively in the Git Forge (Gitea first, GitHub next). Telegram displays Living Cards that mirror Forge state in place and exposes only lightweight write-back actions (`Claim` and `/new`) that mutate the Forge directly. We reject maintaining a separate local ticket status model because dual trackers cause status drift and abandonment.

## Consequences

- Every task stays linked to real commits and pull requests in the Forge without double-entry.
- Write-back actions require a Forge token with issue write and repository read access (`write:issue` + `read:repository` on Gitea `v1.27.3`), and `/new` appends a Telegram provenance footer when using a shared bot token.
