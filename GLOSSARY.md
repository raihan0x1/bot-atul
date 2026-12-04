# Telegram Forum Cockpit

A self-hosted engineering team cockpit that mirrors Git Forge work into a Telegram Forum Group as living cards and scheduled lead digests.

## Language

**Forge**:
A Git hosting platform (such as Gitea or GitHub) that owns the canonical state of issues and pull requests.
_Avoid_: Git server, provider, backend

**Work Item**:
An issue or pull request tracked from a Forge.
_Avoid_: Ticket, task, job

**Topic Route**:
A rule that maps matching Work Items to a single Telegram Forum Topic.
_Avoid_: Channel rule, room filter, pipe

**Living Card**:
The single Telegram message in a Forum Topic that mirrors a Work Item and stays updated in place as the Work Item changes.
_Avoid_: Notification, ticket card, post, alert

**Lead Digest**:
A scheduled summary posted to a Forum Topic highlighting unassigned Work Items, in-progress Work Items, stale Work Items, and pull requests awaiting review.
_Avoid_: Reminder, report, standup, pulse

**Member Map**:
The directory pairing a Telegram user identity, role (`lead` or `member`), and Forge account for permissions, attribution, and mentions.
_Avoid_: User table, account link, auth map
