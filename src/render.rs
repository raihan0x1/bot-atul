use jiff::Timestamp;
use jiff::tz::TimeZone;
use sha2::{Digest, Sha256};

use crate::domain::{
    CockpitStats, DigestItem, DigestSummary, LinkedPr, Member, MemberMap, RepoRef, RouteKind,
    TopicRoute, WorkItem, WorkItemKind, WorkItemState,
};
use crate::telegram::{InlineKeyboardButton, InlineKeyboardMarkup};

const MAX_TELEGRAM_CHARS: usize = 3800;
const MAX_BODY_PREVIEW_CHARS: usize = 500;
const MAX_CALLBACK_DATA_BYTES: usize = 64;
const WORD_BOUNDARY_LOOKBACK: usize = 28;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedCard {
    pub html: String,
    pub keyboard: InlineKeyboardMarkup,
    pub content_hash: String,
}

/// Escapes only the four named entities Telegram HTML supports cleanly.
#[must_use]
pub fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            other => out.push(other),
        }
    }
    out
}

#[must_use]
pub fn truncate_chars(input: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = input.chars().count();
    if count <= max_chars {
        return input.to_owned();
    }
    let mut truncated: String = input.chars().take(max_chars - 1).collect();
    truncated.push('…');
    truncated
}

#[must_use]
pub fn render_living_card(
    item: &WorkItem,
    linked_prs: &[LinkedPr],
    members: &MemberMap,
) -> RenderedCard {
    let status_badge = card_status_badge(item, linked_prs);
    let url = escape_html(&item.html_url);
    let title = escape_html(&truncate_chars(&item.title, 240));
    let repo_name = escape_html(item.repo_display_name());

    let title_html = if item.state == WorkItemState::Open {
        format!("<b><a href=\"{url}\">{title}</a></b>")
    } else {
        format!("<s><a href=\"{url}\">{title}</a></s>")
    };

    let assignees_html = if item.assignees.is_empty() {
        "<i>Unassigned</i>".to_owned()
    } else {
        format_assignees(&item.assignees, members)
    };

    let mut meta_lines = Vec::new();
    if !item.labels.is_empty() {
        let labels_html = item
            .labels
            .iter()
            .map(|l| format!("{} <code>{}</code>", label_icon(l), escape_html(l)))
            .collect::<Vec<_>>()
            .join("  ");
        meta_lines.push(labels_html);
    }
    let fallback_date = format_utc_date(item.updated_at_unix);
    meta_lines.push(format!(
        "👤 {assignees_html} — 🕒 <tg-time unix=\"{}\" format=\"r\">{fallback_date}</tg-time>",
        item.updated_at_unix
    ));

    let mut header = format!(
        "{status_badge} — <code>{repo_name}</code> #{}\n\
         {title_html}\n\n\
         {}",
        item.number,
        meta_lines.join("\n")
    );

    if !linked_prs.is_empty() {
        header.push_str("\n\n🔀 <b>Linked PRs</b>");
        for pr in linked_prs {
            let pr_status = status_label(WorkItemKind::PullRequest, pr.state, pr.draft);
            let pr_url = escape_html(&pr.html_url);
            let pr_title = escape_html(&truncate_chars(&pr.title, 90));
            let pr_author = escape_html(&members.display_assignee(&pr.author));
            header.push_str(&format!(
                "\n• <a href=\"{pr_url}\">PR #{}</a> {pr_title} — {pr_author} ({pr_status})",
                pr.number
            ));
        }
    }

    let html = if item.state == WorkItemState::Open {
        append_body_preview(header, &item.body)
    } else {
        truncate_chars(&header, MAX_TELEGRAM_CHARS)
    };

    let mut row = vec![InlineKeyboardButton::url(
        format!("Open #{}", item.number),
        item.html_url.clone(),
    )];
    if item.kind == WorkItemKind::Issue && item.state == WorkItemState::Open {
        let claim_btn = if item.assignees.is_empty() {
            InlineKeyboardButton::callback_primary(
                "🙋 Claim".to_owned(),
                format!("c:{}:{}", item.repo_alias, item.number),
            )
        } else {
            InlineKeyboardButton::callback(
                "🤝 Join".to_owned(),
                format!("c:{}:{}", item.repo_alias, item.number),
            )
        };
        row.push(claim_btn);
    }
    let keyboard = InlineKeyboardMarkup {
        inline_keyboard: vec![row],
    };

    let content_hash = hash_card(&html, &keyboard);
    RenderedCard {
        html,
        keyboard,
        content_hash,
    }
}

#[must_use]
pub fn render_lead_digest(
    summary: &DigestSummary,
    members: &MemberMap,
    quiet_when_empty: bool,
) -> Option<String> {
    if summary.unassigned.is_empty()
        && summary.in_progress.is_empty()
        && summary.draft_prs.is_empty()
        && summary.prs_waiting_review.is_empty()
        && summary.stale.is_empty()
    {
        if quiet_when_empty {
            return None;
        }
        return Some(
            "📋 <b>Lead Digest</b>\n\n\
             <blockquote>✅ All clear — <code>0</code> unassigned, <code>0</code> in progress, <code>0</code> PRs waiting review, <code>0</code> stale.</blockquote>"
                .to_owned(),
        );
    }

    let pr_word = pluralize(summary.prs_waiting_review.len(), "PR", "PRs");
    let draft_part = if summary.draft_prs.is_empty() {
        String::new()
    } else {
        format!(" — 📝 <code>{}</code> draft", summary.draft_prs.len())
    };
    let mut out = format!(
        "📋 <b>Lead Digest</b>\n\
         🟡 <code>{}</code> unassigned — 🔵 <code>{}</code> in progress\n\
         🟣 <code>{}</code> {pr_word} waiting review{draft_part} — ⏰ <code>{}</code> stale\n",
        summary.unassigned.len(),
        summary.in_progress.len(),
        summary.prs_waiting_review.len(),
        summary.stale.len(),
    );

    let mut sections = Vec::new();
    push_digest_section(
        &mut sections,
        "🟣 PR Waiting Review",
        &summary.prs_waiting_review,
        |item| format_pr_digest_row(item, members),
    );
    push_digest_section(
        &mut sections,
        &format!("⏰ Stale (≥{}d)", summary.stale_days),
        &summary.stale,
        |item| {
            let days = (summary.now_unix - item.updated_at_unix).max(0) / 86_400;
            let ref_label = match (item.kind, item.draft) {
                (WorkItemKind::PullRequest, true) => format!("Draft PR #{}", item.number),
                (WorkItemKind::PullRequest, false) => format!("PR #{}", item.number),
                (WorkItemKind::Issue, _) => format!("#{}", item.number),
            };
            let owner = if !item.assignees.is_empty() {
                format_assignees(&item.assignees, members)
            } else if item.kind == WorkItemKind::PullRequest && !item.author.is_empty() {
                escape_html(&members.display_assignee(&item.author))
            } else {
                "unassigned".to_owned()
            };
            format!(
                "• <code>{}</code> <a href=\"{}\">{ref_label}</a> {} — {days}d, {owner}",
                escape_html(item.repo_display_name()),
                escape_html(&item.html_url),
                escape_html(&truncate_chars(&item.title, 75)),
            )
        },
    );
    push_digest_section(
        &mut sections,
        "🟡 Unassigned",
        &summary.unassigned,
        |item| {
            format!(
                "• <code>{}</code> <a href=\"{}\">#{}</a> {}",
                escape_html(item.repo_display_name()),
                escape_html(&item.html_url),
                item.number,
                escape_html(&truncate_chars(&item.title, 85)),
            )
        },
    );
    push_digest_section(
        &mut sections,
        "🔵 In Progress",
        &summary.in_progress,
        |item| {
            let owners = if item.assignees.is_empty() {
                "unassigned".to_owned()
            } else {
                format_assignees(&item.assignees, members)
            };
            let days = (summary.now_unix - item.updated_at_unix).max(0) / 86_400;
            let age_suffix = if days >= 1 {
                format!(", {days}d")
            } else {
                String::new()
            };
            format!(
                "• <code>{}</code> <a href=\"{}\">#{}</a> {} — {owners}{age_suffix}",
                escape_html(item.repo_display_name()),
                escape_html(&item.html_url),
                item.number,
                escape_html(&truncate_chars(&item.title, 75)),
            )
        },
    );
    push_digest_section(&mut sections, "📝 Draft PR", &summary.draft_prs, |item| {
        format_pr_digest_row(item, members)
    });

    let closing_chars = DIGEST_CLOSING.chars().count();
    let full_lens: Vec<usize> = sections
        .iter()
        .map(|section| {
            let rows_joined_chars = section
                .rows
                .iter()
                .map(|r| r.chars().count())
                .sum::<usize>()
                + section.rows.len().saturating_sub(1);
            section.header.chars().count() + rows_joined_chars + closing_chars
        })
        .collect();
    let total_budget = MAX_TELEGRAM_CHARS.saturating_sub(out.chars().count());
    let budgets = allocate_section_budgets(&full_lens, total_budget);
    for (section, budget) in sections.iter().zip(budgets) {
        append_digest_section_with_budget(&mut out, section, budget);
    }

    Some(out.trim_end().to_owned())
}

fn format_assignees(assignees: &[String], members: &MemberMap) -> String {
    assignees
        .iter()
        .map(|login| escape_html(&members.display_assignee(login)))
        .collect::<Vec<_>>()
        .join(", ")
}

fn format_pr_digest_row(item: &DigestItem, members: &MemberMap) -> String {
    let author_suffix = if item.author.is_empty() {
        String::new()
    } else {
        format!(
            " — {}",
            escape_html(&members.display_assignee(&item.author))
        )
    };
    format!(
        "• <code>{}</code> <a href=\"{}\">PR #{}</a> {}{author_suffix}",
        escape_html(item.repo_display_name()),
        escape_html(&item.html_url),
        item.number,
        escape_html(&truncate_chars(&item.title, 85)),
    )
}

#[must_use]
pub fn render_cockpit_home(
    member: Option<&Member>,
    sender_id: i64,
    repos: &[RepoRef],
    routes: &[TopicRoute],
    stats: &CockpitStats,
    stale_days: u32,
) -> (String, InlineKeyboardMarkup) {
    let Some(member) = member else {
        let html = format!(
            "<b>Cockpit</b>\n\n\
             <blockquote>Your Telegram ID <code>{sender_id}</code> is not in Member Map yet.</blockquote>\n\n\
             Send this ID to your lead to add it to <code>config.toml</code>."
        );
        let kb = InlineKeyboardMarkup {
            inline_keyboard: vec![vec![InlineKeyboardButton::copy_text(
                "Copy My ID".to_owned(),
                sender_id.to_string(),
                Some("primary"),
            )]],
        };
        return (html, kb);
    };

    let login = escape_html(&member.forge_login);

    if member.role.is_lead() {
        let issue_word = pluralize(stats.open_issues, "open issue", "open issues");
        let pr_word = pluralize(stats.prs_waiting_review, "PR", "PRs");
        let in_review_part = if stats.in_review_issues == 0 {
            String::new()
        } else {
            format!(", 🟣 <code>{}</code> in review", stats.in_review_issues)
        };
        let draft_part = if stats.draft_prs == 0 {
            String::new()
        } else {
            format!(" — 📝 <code>{}</code> draft", stats.draft_prs)
        };
        let html = format!(
            "🎛 <b>Cockpit</b> — <code>{login}</code> (Lead)\n\n\
             <blockquote>📋 <code>{}</code> {issue_word} — 🟡 <code>{}</code> unassigned, 🔵 <code>{}</code> in progress{in_review_part}\n\
             🟣 <code>{}</code> {pr_word} waiting review{draft_part} — ⏰ <code>{}</code> stale (≥{stale_days}d)</blockquote>\n\n\
             <i>Pick a category to create an issue, or use <code>/new</code>.</i>",
            stats.open_issues,
            stats.unassigned_issues,
            stats.in_progress_issues,
            stats.prs_waiting_review,
            stats.stale_items,
        );

        let max_repo_alias_bytes = repos.iter().map(|r| r.alias.len()).max().unwrap_or(0);
        let category_buttons: Vec<InlineKeyboardButton> = canonical_route_labels(routes)
            .into_iter()
            .filter(|label| 4 + max_repo_alias_bytes + 1 + label.len() <= MAX_CALLBACK_DATA_BYTES)
            .take(6)
            .map(|label| {
                InlineKeyboardButton::callback(
                    format!("{} {}", label_icon(&label), display_label_title(&label)),
                    format!("n:l:{label}"),
                )
            })
            .collect();

        let mut rows = Vec::new();
        if !category_buttons.is_empty() {
            if category_buttons.len() <= 3 {
                rows.push(category_buttons);
            } else {
                for chunk in category_buttons.chunks(2) {
                    rows.push(chunk.to_vec());
                }
            }
        }
        rows.push(vec![
            InlineKeyboardButton::callback("📋 Digest Preview".to_owned(), "d:preview".to_owned()),
            InlineKeyboardButton::callback("🔄 Refresh".to_owned(), "s:refresh".to_owned()),
        ]);

        return (
            html,
            InlineKeyboardMarkup {
                inline_keyboard: rows,
            },
        );
    }

    let pr_word = pluralize(stats.prs_waiting_review, "PR", "PRs");
    let draft_part = if stats.draft_prs == 0 {
        String::new()
    } else {
        format!(" ({} draft)", stats.draft_prs)
    };
    let html = format!(
        "🎛 <b>Cockpit</b> — <code>{login}</code> (Member)\n\n\
         <blockquote>👤 <code>{}</code> assigned to you\n\
         🟡 <code>{}</code> unassigned — 🔵 <code>{}</code> in progress\n\
         🟣 <code>{}</code> {pr_word} waiting review{draft_part}</blockquote>\n\n\
         Tap <b>🙋 Claim</b> (or <b>🤝 Join</b>) on any open card in the group.",
        stats.assigned_to_me,
        stats.unassigned_issues,
        stats.in_progress_issues,
        stats.prs_waiting_review,
    );
    let kb = InlineKeyboardMarkup {
        inline_keyboard: vec![vec![InlineKeyboardButton::callback(
            "🔄 Refresh".to_owned(),
            "s:refresh".to_owned(),
        )]],
    };
    (html, kb)
}

#[must_use]
pub fn render_repo_picker(
    label: &str,
    repos: &[RepoRef],
    routes: &[TopicRoute],
) -> (String, InlineKeyboardMarkup) {
    let icon = label_icon(label);
    let label_title = escape_html(&display_label_title(label));
    let html = format!(
        "<b>{icon} New {label_title}</b>\n\
         <i>Step 1 of 2</i>\n\n\
         Choose a repository."
    );

    let repo_buttons: Vec<InlineKeyboardButton> = eligible_repos_for_label(label, repos, routes)
        .into_iter()
        .filter_map(|repo| {
            let data = format!("n:r:{}:{label}", repo.alias);
            (data.len() <= MAX_CALLBACK_DATA_BYTES)
                .then(|| InlineKeyboardButton::callback(repo.name.clone(), data))
        })
        .collect();

    let cols = if repo_buttons.iter().any(|b| b.text.chars().count() > 14) {
        1
    } else {
        2
    };
    let mut rows: Vec<Vec<InlineKeyboardButton>> = repo_buttons
        .chunks(cols)
        .map(<[InlineKeyboardButton]>::to_vec)
        .collect();
    rows.push(vec![InlineKeyboardButton::callback(
        "← Back".to_owned(),
        "s:home".to_owned(),
    )]);

    (
        html,
        InlineKeyboardMarkup {
            inline_keyboard: rows,
        },
    )
}

#[must_use]
pub fn render_title_prompt(label: &str, repo_name: &str) -> (String, InlineKeyboardMarkup) {
    let icon = label_icon(label);
    let label_title = escape_html(&display_label_title(label));
    let html = format!(
        "<b>{icon} New {label_title}</b>\n\
         <i>Step 2 of 2</i>\n\n\
         <blockquote><b>Repo</b> <code>{}</code>\n\
         <b>Label</b> <code>{}</code></blockquote>\n\n\
         Send the issue title as your next message.\n\
         Add details on a second line if needed.",
        escape_html(repo_name),
        escape_html(label),
    );
    let kb = InlineKeyboardMarkup {
        inline_keyboard: vec![vec![
            InlineKeyboardButton::callback("← Change Repo".to_owned(), format!("n:l:{label}")),
            InlineKeyboardButton::callback("✖ Cancel".to_owned(), "n:cancel".to_owned()),
        ]],
    };
    (html, kb)
}

#[must_use]
pub fn render_draft_submitted(label: &str, repo_name: &str) -> String {
    let label_title = escape_html(&display_label_title(label));
    format!(
        "<b>New {label_title}</b>\n<code>{}</code> — submitted",
        escape_html(repo_name),
    )
}

#[must_use]
pub fn render_digest_preview_keyboard() -> InlineKeyboardMarkup {
    InlineKeyboardMarkup {
        inline_keyboard: vec![vec![
            InlineKeyboardButton::callback("🔄 Refresh".to_owned(), "d:preview".to_owned()),
            InlineKeyboardButton::callback("← Back".to_owned(), "s:home".to_owned()),
        ]],
    }
}

#[must_use]
pub fn render_new_usage(repos: &[RepoRef], routes: &[TopicRoute]) -> String {
    let example_repo = repos.first().map_or("api", |r| r.alias.as_str());
    let labels = canonical_route_labels(routes);
    let example_label = labels.first().map_or("spec", String::as_str);

    format!(
        "<b>Invalid /new syntax</b>\n\n\
         <blockquote><code>/new &lt;repo&gt; &lt;label&gt; &lt;title&gt;</code>\n\
         <i>Optional details on line 2.</i>\n\n\
         <b>Example</b>\n\
         <code>/new {} {} Fix timeout on worker</code></blockquote>",
        escape_html(example_repo),
        escape_html(example_label),
    )
}

#[must_use]
pub fn render_created_reply(
    repo_name: &str,
    item: &WorkItem,
    label: &str,
    include_cockpit_button: bool,
) -> (String, InlineKeyboardMarkup) {
    let html = format!(
        "✅ <b>Issue #{} created</b>\n\n\
         <blockquote><b><a href=\"{}\">{}</a></b>\n\
         <code>{}</code>, <code>{}</code></blockquote>",
        item.number,
        escape_html(&item.html_url),
        escape_html(&truncate_chars(&item.title, 200)),
        escape_html(repo_name),
        escape_html(label),
    );
    let mut row = vec![InlineKeyboardButton::url(
        format!("Open #{}", item.number),
        item.html_url.clone(),
    )];
    if include_cockpit_button {
        row.push(InlineKeyboardButton::callback(
            "🎛 Cockpit".to_owned(),
            "s:home".to_owned(),
        ));
    }
    let kb = InlineKeyboardMarkup {
        inline_keyboard: vec![row],
    };
    (html, kb)
}

#[must_use]
pub fn suggested_branch_name(item: &WorkItem) -> String {
    let prefix = branch_prefix_for_labels(&item.labels);
    let subject = item
        .title
        .split_once(':')
        .and_then(|(left, right)| {
            let left = left.trim();
            let valid_cc = !left.is_empty()
                && left.len() <= 32
                && left.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'(' | b')' | b'-' | b'_' | b'/')
                });
            (valid_cc && !right.starts_with("//")).then_some(right.trim())
        })
        .filter(|s| !s.is_empty())
        .unwrap_or(item.title.as_str());

    const MAX_SLUG_LEN: usize = 36;
    let mut slug = String::new();
    let mut word = String::new();
    for ch in subject.chars().chain(std::iter::once(' ')) {
        if ch.is_ascii_alphanumeric() {
            word.push(ch.to_ascii_lowercase());
        } else if !word.is_empty() {
            let sep = usize::from(!slug.is_empty());
            if slug.len() + sep + word.len() <= MAX_SLUG_LEN {
                if !slug.is_empty() {
                    slug.push('-');
                }
                slug.push_str(&word);
            } else if slug.is_empty() {
                let clipped: String = word.chars().take(MAX_SLUG_LEN).collect();
                slug.push_str(&clipped);
                break;
            } else {
                break;
            }
            word.clear();
        }
    }

    if slug.is_empty() {
        format!("{prefix}/issue-{}", item.number)
    } else {
        format!("{prefix}/{}-{slug}", item.number)
    }
}

#[must_use]
pub fn render_claim_kickoff_dm(item: &WorkItem, joined: bool) -> (String, InlineKeyboardMarkup) {
    let badge = if joined {
        "🤝 <b>Joined</b>"
    } else {
        "🔵 <b>Claimed</b>"
    };
    let repo_name = escape_html(item.repo_display_name());
    let title = escape_html(&truncate_chars(&item.title, 200));
    let url = escape_html(&item.html_url);
    let branch = suggested_branch_name(item);
    let escaped_branch = escape_html(&branch);

    let html = format!(
        "{badge} — <code>{repo_name}</code> #{}\n\
         <b><a href=\"{url}\">{title}</a></b>\n\n\
         <blockquote>• <b>Branch</b> <code>{escaped_branch}</code>\n\
         • <b>PR</b> Include <code>Closes #{}</code> in your PR title or description so status updates automatically.</blockquote>",
        item.number, item.number,
    );

    let kb = InlineKeyboardMarkup {
        inline_keyboard: vec![
            vec![
                InlineKeyboardButton::copy_text(
                    "📋 Copy git checkout -b".to_owned(),
                    format!("git checkout -b {branch}"),
                    Some("primary"),
                ),
                InlineKeyboardButton::copy_text(
                    format!("📋 Copy Closes #{}", item.number),
                    format!("Closes #{}", item.number),
                    None,
                ),
            ],
            vec![InlineKeyboardButton::url(
                format!("Open #{}", item.number),
                item.html_url.clone(),
            )],
        ],
    };

    (html, kb)
}

fn branch_prefix_for_labels(labels: &[String]) -> &'static str {
    for label in labels {
        match label.to_ascii_lowercase().as_str() {
            "bug" | "fix" => return "fix",
            "perf" | "optimasi" | "optimization" => return "perf",
            "chore" | "docs" | "infra" | "maintenance" => return "chore",
            "feature" | "feat" | "spec" => return "feat",
            _ => {}
        }
    }
    "task"
}

#[must_use]
pub fn canonical_route_labels(routes: &[TopicRoute]) -> Vec<String> {
    let mut labels = Vec::new();
    for route in routes {
        if route.kind == RouteKind::PullRequest {
            continue;
        }
        for label in &route.labels {
            if !labels
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(label))
            {
                labels.push(label.clone());
            }
        }
    }
    labels
}

#[must_use]
pub fn has_issue_route_label(label: &str, routes: &[TopicRoute]) -> bool {
    routes.iter().any(|r| {
        r.kind != RouteKind::PullRequest && r.labels.iter().any(|l| l.eq_ignore_ascii_case(label))
    })
}

fn eligible_repos_for_label<'a>(
    label: &str,
    repos: &'a [RepoRef],
    routes: &[TopicRoute],
) -> Vec<&'a RepoRef> {
    let matching: Vec<&TopicRoute> = routes
        .iter()
        .filter(|r| {
            r.kind != RouteKind::PullRequest
                && r.labels.iter().any(|l| l.eq_ignore_ascii_case(label))
        })
        .collect();
    if matching.is_empty() || matching.iter().any(|r| r.repos.is_empty()) {
        return repos.iter().collect();
    }
    let filtered: Vec<&RepoRef> = repos
        .iter()
        .filter(|repo| {
            matching
                .iter()
                .any(|r| r.repos.iter().any(|alias| alias == &repo.alias))
        })
        .collect();
    if filtered.is_empty() {
        repos.iter().collect()
    } else {
        filtered
    }
}

fn display_label_title(label: &str) -> String {
    let mut chars = label.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => {
            let mut out = first.to_ascii_uppercase().to_string();
            out.push_str(chars.as_str());
            out
        }
    }
}

fn pluralize<'a>(count: usize, singular: &'a str, plural: &'a str) -> &'a str {
    if count == 1 { singular } else { plural }
}

fn format_utc_date(unix: i64) -> String {
    Timestamp::from_second(unix)
        .map(|ts| ts.to_zoned_datetime(TimeZone::UTC).date().to_string())
        .unwrap_or_else(|_| "—".to_owned())
}

const DIGEST_CLOSING: &str = "</blockquote>\n";

struct DigestSection {
    header: String,
    rows: Vec<String>,
}

fn push_digest_section<F>(
    sections: &mut Vec<DigestSection>,
    heading: &str,
    items: &[DigestItem],
    format_row: F,
) where
    F: Fn(&DigestItem) -> String,
{
    if items.is_empty() {
        return;
    }
    sections.push(DigestSection {
        header: format!("\n<b>{heading}</b> ({})\n<blockquote>", items.len()),
        rows: items.iter().map(format_row).collect(),
    });
}

fn allocate_section_budgets(full_lens: &[usize], total_budget: usize) -> Vec<usize> {
    let mut budgets = vec![0usize; full_lens.len()];
    let mut uncapped: Vec<usize> = (0..full_lens.len()).collect();
    let mut remaining = total_budget;

    while !uncapped.is_empty() {
        let fair_share = remaining / uncapped.len();
        let mut settled_any = false;
        let mut next_uncapped = Vec::with_capacity(uncapped.len());

        for idx in uncapped {
            if full_lens[idx] <= fair_share {
                budgets[idx] = full_lens[idx];
                remaining = remaining.saturating_sub(full_lens[idx]);
                settled_any = true;
            } else {
                next_uncapped.push(idx);
            }
        }

        uncapped = next_uncapped;
        if !settled_any {
            break;
        }
    }

    if !uncapped.is_empty() {
        let base = remaining / uncapped.len();
        let extra = remaining % uncapped.len();
        for (pos, idx) in uncapped.into_iter().enumerate() {
            budgets[idx] = base + usize::from(pos < extra);
        }
    }

    budgets
}

fn append_digest_section_with_budget(out: &mut String, section: &DigestSection, budget: usize) {
    let overhead = section.header.chars().count() + DIGEST_CLOSING.chars().count();
    if budget <= overhead {
        return;
    }
    let body_budget = budget - overhead;
    let rows_joined_chars = section
        .rows
        .iter()
        .map(|r| r.chars().count())
        .sum::<usize>()
        + section.rows.len().saturating_sub(1);

    let mut body = String::new();
    if rows_joined_chars <= body_budget {
        for (idx, row) in section.rows.iter().enumerate() {
            if idx > 0 {
                body.push('\n');
            }
            body.push_str(row);
        }
    } else {
        let total = section.rows.len();
        let mut body_chars = 0usize;
        for (idx, row) in section.rows.iter().enumerate() {
            let sep = usize::from(idx > 0);
            let row_chars = row.chars().count();
            let remaining_after = total - idx - 1;
            let suffix_reserve = if remaining_after > 0 {
                1 + format!("<i>… and {remaining_after} more</i>")
                    .chars()
                    .count()
            } else {
                0
            };
            if body_chars + sep + row_chars + suffix_reserve <= body_budget {
                if idx > 0 {
                    body.push('\n');
                }
                body.push_str(row);
                body_chars += sep + row_chars;
            } else {
                let remaining = total - idx;
                let marker = format!("<i>… and {remaining} more</i>");
                let marker_chars = marker.chars().count();
                if body_chars + sep + marker_chars <= body_budget {
                    if idx > 0 {
                        body.push('\n');
                    }
                    body.push_str(&marker);
                }
                break;
            }
        }
    }

    if !body.is_empty() {
        out.push_str(&section.header);
        out.push_str(&body);
        out.push_str(DIGEST_CLOSING);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum InlineSpan {
    Text(String),
    Bold(String),
    Code(String),
}

impl InlineSpan {
    fn as_str(&self) -> &str {
        match self {
            Self::Text(s) | Self::Bold(s) | Self::Code(s) => s,
        }
    }

    fn with_text(&self, text: String) -> Self {
        match self {
            Self::Text(_) => Self::Text(text),
            Self::Bold(_) => Self::Bold(text),
            Self::Code(_) => Self::Code(text),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PreviewLine {
    is_heading: bool,
    spans: Vec<InlineSpan>,
}

impl PreviewLine {
    fn visible_chars(&self) -> usize {
        self.spans.iter().map(|s| s.as_str().chars().count()).sum()
    }
}

fn push_blank_line(lines: &mut Vec<PreviewLine>) {
    if !lines.is_empty() && !lines.last().is_some_and(|l| l.spans.is_empty()) {
        lines.push(PreviewLine {
            is_heading: false,
            spans: Vec::new(),
        });
    }
}

fn is_horizontal_rule(line: &str) -> bool {
    line.len() >= 3
        && (line.chars().all(|c| c == '-')
            || line.chars().all(|c| c == '*')
            || line.chars().all(|c| c == '_'))
}

fn parse_atx_heading(line: &str) -> Option<&str> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &line[hashes..];
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let heading = rest.trim();
    (!heading.is_empty()).then_some(heading)
}

fn push_bold_and_code_spans(spans: &mut Vec<InlineSpan>, input: &str) {
    let mut pos = 0;
    let mut bold_buf = String::new();
    while pos < input.len() {
        let rest = &input[pos..];
        if rest.starts_with('`')
            && let Some(end) = rest[1..].find('`')
        {
            let inner = &rest[1..1 + end];
            if !inner.is_empty() {
                if !bold_buf.is_empty() {
                    spans.push(InlineSpan::Bold(std::mem::take(&mut bold_buf)));
                }
                spans.push(InlineSpan::Code(inner.to_owned()));
                pos += 1 + end + 1;
                continue;
            }
        }
        let ch = rest.chars().next().expect("non-empty rest");
        bold_buf.push(ch);
        pos += ch.len_utf8();
    }
    if !bold_buf.is_empty() {
        spans.push(InlineSpan::Bold(bold_buf));
    }
}

fn parse_inline_spans(line: &str) -> Vec<InlineSpan> {
    let mut spans = Vec::new();
    let mut text_buf = String::new();
    let mut pos = 0;

    while pos < line.len() {
        let rest = &line[pos..];
        if rest.starts_with('`')
            && let Some(end) = rest[1..].find('`')
        {
            let inner = &rest[1..1 + end];
            if !inner.is_empty() {
                if !text_buf.is_empty() {
                    spans.push(InlineSpan::Text(std::mem::take(&mut text_buf)));
                }
                spans.push(InlineSpan::Code(inner.to_owned()));
                pos += 1 + end + 1;
                continue;
            }
        }
        if rest.starts_with("**")
            && let Some(end) = rest[2..].find("**")
        {
            let inner = &rest[2..2 + end];
            if !inner.is_empty() {
                if !text_buf.is_empty() {
                    spans.push(InlineSpan::Text(std::mem::take(&mut text_buf)));
                }
                push_bold_and_code_spans(&mut spans, inner);
                pos += 2 + end + 2;
                continue;
            }
        }
        let ch = rest.chars().next().expect("non-empty rest");
        text_buf.push(ch);
        pos += ch.len_utf8();
    }

    if !text_buf.is_empty() {
        spans.push(InlineSpan::Text(text_buf));
    }
    spans
}

fn parse_preview_lines(raw: &str) -> Vec<PreviewLine> {
    let mut lines = Vec::new();
    let mut in_fence = false;

    for raw_line in raw.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            if trimmed.is_empty() {
                push_blank_line(&mut lines);
            } else {
                lines.push(PreviewLine {
                    is_heading: false,
                    spans: vec![InlineSpan::Code(trimmed.to_owned())],
                });
            }
            continue;
        }
        if is_horizontal_rule(trimmed) {
            continue;
        }
        if trimmed.is_empty() {
            push_blank_line(&mut lines);
            continue;
        }

        let mut content = trimmed;
        while let Some(rest) = content.strip_prefix('>') {
            content = rest.trim_start();
        }
        if content.is_empty() {
            push_blank_line(&mut lines);
            continue;
        }
        if is_horizontal_rule(content) {
            continue;
        }

        if let Some(heading) = parse_atx_heading(content) {
            let cleaned = heading.replace("**", "");
            let mut spans = Vec::new();
            push_bold_and_code_spans(&mut spans, &cleaned);
            if !spans.is_empty() {
                lines.push(PreviewLine {
                    is_heading: true,
                    spans,
                });
            }
            continue;
        }

        let normalized = if let Some(rest) = content
            .strip_prefix("- ")
            .or_else(|| content.strip_prefix("* "))
        {
            format!("• {}", rest.trim_start())
        } else {
            content.to_owned()
        };
        let spans = parse_inline_spans(&normalized);
        if !spans.is_empty() {
            lines.push(PreviewLine {
                is_heading: false,
                spans,
            });
        }
    }

    while lines.last().is_some_and(|l| l.spans.is_empty()) {
        lines.pop();
    }
    lines
}

fn slice_spans(spans: &[InlineSpan], max_chars: usize) -> Vec<InlineSpan> {
    let mut remaining = max_chars;
    let mut out = Vec::new();
    for span in spans {
        if remaining == 0 {
            break;
        }
        let text = span.as_str();
        let take = text.chars().count().min(remaining);
        let chunk: String = text.chars().take(take).collect();
        if !chunk.is_empty() {
            out.push(span.with_text(chunk));
        }
        remaining -= take;
    }
    out
}

fn truncate_preview_line(line: &PreviewLine, avail: usize) -> Option<PreviewLine> {
    if avail == 0 {
        return None;
    }
    let chars: Vec<char> = line
        .spans
        .iter()
        .flat_map(|s| s.as_str().chars())
        .take(avail + 1)
        .collect();
    if chars.len() <= avail {
        return Some(line.clone());
    }

    let mut cut = if chars[avail].is_whitespace() {
        avail
    } else {
        let min_ws = avail.saturating_sub(WORD_BOUNDARY_LOOKBACK);
        (min_ws..avail)
            .rev()
            .find(|&i| {
                chars[i].is_whitespace()
                    && chars[..i].iter().any(|c| !c.is_whitespace() && *c != '•')
            })
            .unwrap_or(avail)
    };
    while cut > 0 && chars[cut - 1].is_whitespace() {
        cut -= 1;
    }
    if !chars[..cut].iter().any(|c| !c.is_whitespace() && *c != '•') {
        return None;
    }
    Some(PreviewLine {
        is_heading: line.is_heading,
        spans: slice_spans(&line.spans, cut),
    })
}

fn truncate_preview_lines(lines: &[PreviewLine], budget: usize) -> (Vec<PreviewLine>, bool) {
    let mut kept = Vec::new();
    let mut used = 0usize;
    let mut truncated = false;

    for line in lines {
        let sep = usize::from(!kept.is_empty());
        if line.spans.is_empty() {
            if used + sep >= budget {
                truncated = true;
                break;
            }
            kept.push(line.clone());
            used += sep;
            continue;
        }

        let line_len = line.visible_chars();
        if used + sep + line_len <= budget {
            kept.push(line.clone());
            used += sep + line_len;
            continue;
        }

        truncated = true;
        if used + sep + 1 >= budget || line.is_heading {
            break;
        }
        let avail = budget - used - sep - 1;
        if let Some(partial) = truncate_preview_line(line, avail) {
            kept.push(partial);
        }
        break;
    }

    while let Some(last) = kept.last() {
        if last.spans.is_empty() || (truncated && last.is_heading) {
            kept.pop();
        } else {
            break;
        }
    }

    if kept.is_empty()
        && budget > 1
        && let Some(first) = lines.iter().find(|l| !l.spans.is_empty())
        && let Some(partial) = truncate_preview_line(first, budget - 1)
    {
        kept.push(partial);
    }

    (kept, truncated)
}

fn render_preview_html(lines: &[PreviewLine], truncated: bool) -> String {
    let mut out = String::new();
    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        for span in &line.spans {
            match span {
                InlineSpan::Text(s) => out.push_str(&escape_html(s)),
                InlineSpan::Bold(s) => {
                    out.push_str("<b>");
                    out.push_str(&escape_html(s));
                    out.push_str("</b>");
                }
                InlineSpan::Code(s) => {
                    out.push_str("<code>");
                    out.push_str(&escape_html(s));
                    out.push_str("</code>");
                }
            }
        }
    }
    if truncated && !out.is_empty() {
        out.push('…');
    }
    out
}

fn append_body_preview(mut header: String, raw_body: &str) -> String {
    let cleaned = strip_provenance_footer(raw_body).trim();
    if cleaned.is_empty() {
        return truncate_chars(&header, MAX_TELEGRAM_CHARS);
    }

    let lines = parse_preview_lines(cleaned);
    if lines.is_empty() {
        return truncate_chars(&header, MAX_TELEGRAM_CHARS);
    }

    let wrapper_overhead = "\n\n<blockquote expandable></blockquote>".chars().count();
    let header_len = header.chars().count();
    let available = MAX_TELEGRAM_CHARS.saturating_sub(header_len + wrapper_overhead);
    if available < 40 {
        return truncate_chars(&header, MAX_TELEGRAM_CHARS);
    }

    let mut visible_limit = available.min(MAX_BODY_PREVIEW_CHARS);
    let rendered = loop {
        let (kept, truncated) = truncate_preview_lines(&lines, visible_limit);
        let html = render_preview_html(&kept, truncated);
        if html.chars().count() <= available {
            break html;
        }
        if visible_limit <= 20 {
            break String::new();
        }
        visible_limit = (visible_limit * 3) / 4;
    };

    if !rendered.is_empty() {
        header.push_str(&format!(
            "\n\n<blockquote expandable>{rendered}</blockquote>"
        ));
    }
    header
}

fn strip_provenance_footer(body: &str) -> &str {
    for marker in [
        "\n\n---\n_Opened via Telegram by ",
        "\n---\n_Opened via Telegram by ",
    ] {
        if let Some(pos) = body.rfind(marker) {
            return &body[..pos];
        }
    }
    body
}

fn label_icon(label: &str) -> &'static str {
    match label.to_ascii_lowercase().as_str() {
        "feature" | "feat" | "spec" => "✨",
        "perf" | "optimasi" | "optimization" => "⚡",
        "bug" | "fix" => "🐛",
        "chore" | "docs" | "infra" | "maintenance" => "🔧",
        "research" | "rnd" => "🧪",
        _ => "🏷",
    }
}

fn card_status_badge(item: &WorkItem, linked_prs: &[LinkedPr]) -> &'static str {
    match item.kind {
        WorkItemKind::Issue => match item.state {
            WorkItemState::Closed | WorkItemState::Merged => "✅ <b>DONE</b>",
            WorkItemState::Open => {
                if linked_prs
                    .iter()
                    .any(|pr| pr.state == WorkItemState::Open && !pr.draft)
                {
                    "🟣 <b>IN REVIEW</b>"
                } else if !item.assignees.is_empty() {
                    "🔵 <b>IN PROGRESS</b>"
                } else {
                    "🟡 <b>OPEN</b>"
                }
            }
        },
        WorkItemKind::PullRequest => match (item.state, item.draft) {
            (WorkItemState::Merged, _) => "✅ <b>PR MERGED</b>",
            (WorkItemState::Closed, _) => "⛔ <b>PR CLOSED</b>",
            (WorkItemState::Open, true) => "📝 <b>DRAFT PR</b>",
            (WorkItemState::Open, false) => "🟣 <b>PR REVIEW</b>",
        },
    }
}

fn status_label(kind: WorkItemKind, state: WorkItemState, draft: bool) -> &'static str {
    match (kind, state, draft) {
        (WorkItemKind::Issue, WorkItemState::Open, _) => "Open",
        (WorkItemKind::Issue, WorkItemState::Closed | WorkItemState::Merged, _) => "Closed",
        (WorkItemKind::PullRequest, WorkItemState::Open, true) => "Draft PR",
        (WorkItemKind::PullRequest, WorkItemState::Open, false) => "Open PR",
        (WorkItemKind::PullRequest, WorkItemState::Closed, _) => "Closed PR",
        (WorkItemKind::PullRequest, WorkItemState::Merged, _) => "Merged PR",
    }
}

fn hash_card(html: &str, keyboard: &InlineKeyboardMarkup) -> String {
    let mut hasher = Sha256::new();
    hasher.update(html.as_bytes());
    hasher.update(b"\0");
    let kb_json = serde_json::to_string(keyboard).unwrap_or_default();
    hasher.update(kb_json.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{MemberRole, RouteKind, TopicTarget};

    fn members() -> MemberMap {
        MemberMap::new(vec![Member {
            telegram_id: 1,
            telegram_username: Some("alice".to_owned()),
            forge_login: "alice-dev".to_owned(),
            role: MemberRole::Member,
        }])
        .unwrap()
    }

    #[test]
    fn html_escapes_only_four_supported_entities() {
        let escaped = escape_html(r#"A & B <tag> "quoted" 'single'"#);
        assert_eq!(escaped, "A &amp; B &lt;tag&gt; &quot;quoted&quot; 'single'");
        assert!(!escaped.contains("&apos;"));
        assert!(!escaped.contains("&nbsp;"));
    }

    #[test]
    fn card_renders_rich_icon_states_and_clean_hierarchy() {
        let mut item = WorkItem {
            repo_alias: "intel".to_owned(),
            repo_full_name: "org/intelligence".to_owned(),
            number: 7,
            kind: WorkItemKind::Issue,
            state: WorkItemState::Open,
            title: "Fix <script> & 'quotes'".to_owned(),
            body: "Detail\n\n---\n_Opened via Telegram by @alice (@alice-dev)_".to_owned(),
            html_url: "https://git.example.com/org/intelligence/issues/7".to_owned(),
            author: "alice-dev".to_owned(),
            assignees: vec![],
            labels: vec!["perf".to_owned()],
            draft: false,
            created_at_unix: 1_764_547_200,
            updated_at_unix: 1_764_547_200,
            updated_at_raw: "2026-12-01T00:00:00Z".to_owned(),
        };

        // 1. Unassigned -> OPEN + primary Claim button + expandable body quote (no metadata blockquote)
        let open_card = render_living_card(&item, &[], &members());
        assert_eq!(open_card.keyboard.inline_keyboard[0].len(), 2);
        assert_eq!(open_card.keyboard.inline_keyboard[0][0].text, "Open #7");
        let claim_btn = &open_card.keyboard.inline_keyboard[0][1];
        assert_eq!(claim_btn.text, "🙋 Claim");
        assert_eq!(claim_btn.style.as_deref(), Some("primary"));
        assert!(claim_btn.callback_data.as_deref().unwrap().len() <= 64);
        assert!(
            open_card
                .html
                .contains("🟡 <b>OPEN</b> — <code>intelligence</code> #7")
        );
        assert!(open_card.html.contains("⚡ <code>perf</code>"));
        assert!(open_card.html.contains("👤 <i>Unassigned</i>"));
        assert!(!open_card.html.contains("Opened via Telegram"));
        assert!(!open_card.html.contains('·'));
        assert!(!open_card.html.contains("<blockquote>"));
        assert!(
            open_card
                .html
                .contains("<blockquote expandable>Detail</blockquote>")
        );
        assert!(
            open_card
                .html
                .contains("<tg-time unix=\"1764547200\" format=\"r\">")
        );
        assert!(open_card.html.chars().count() <= MAX_TELEGRAM_CHARS);

        // 2. Assigned -> IN PROGRESS + non-primary Join button
        item.assignees = vec!["alice-dev".to_owned()];
        let progress_card = render_living_card(&item, &[], &members());
        assert!(progress_card.html.contains("🔵 <b>IN PROGRESS</b>"));
        assert!(progress_card.html.contains("👤 @alice"));
        let join_btn = &progress_card.keyboard.inline_keyboard[0][1];
        assert_eq!(join_btn.text, "🤝 Join");
        assert_eq!(join_btn.style, None);
        assert_ne!(open_card.content_hash, progress_card.content_hash);

        // 3. Ready open PR linked -> IN REVIEW (draft PR keeps IN PROGRESS)
        let draft_pr = LinkedPr {
            number: 18,
            title: "WIP optimization".to_owned(),
            html_url: "https://git.example.com/org/intelligence/pulls/18".to_owned(),
            state: WorkItemState::Open,
            draft: true,
            author: "alice-dev".to_owned(),
        };
        let draft_card = render_living_card(&item, &[draft_pr], &members());
        assert!(draft_card.html.contains("🔵 <b>IN PROGRESS</b>"));

        let ready_pr = LinkedPr {
            number: 18,
            title: "Reduce prompt tokens".to_owned(),
            html_url: "https://git.example.com/org/intelligence/pulls/18".to_owned(),
            state: WorkItemState::Open,
            draft: false,
            author: "alice-dev".to_owned(),
        };
        let review_card = render_living_card(&item, std::slice::from_ref(&ready_pr), &members());
        assert!(review_card.html.contains("🟣 <b>IN REVIEW</b>"));
        assert!(review_card.html.contains("🔀 <b>Linked PRs</b>"));
        assert!(review_card.html.contains("PR #18"));

        // 4. Closed -> DONE, strikethrough title, compact (no body preview), only Open #7 button
        item.state = WorkItemState::Closed;
        let closed_card = render_living_card(&item, &[ready_pr], &members());
        assert_eq!(closed_card.keyboard.inline_keyboard[0].len(), 1);
        assert_eq!(closed_card.keyboard.inline_keyboard[0][0].text, "Open #7");
        assert!(closed_card.html.contains("✅ <b>DONE</b>"));
        assert!(closed_card.html.contains("<s><a href="));
        assert!(!closed_card.html.contains("<blockquote expandable>"));
        assert_ne!(review_card.content_hash, closed_card.content_hash);
    }

    #[test]
    fn digest_renders_rich_sections_with_pr_author_and_quiet() {
        let empty = DigestSummary {
            now_unix: 1_000_000,
            stale_days: 3,
            unassigned: vec![],
            in_progress: vec![],
            draft_prs: vec![],
            prs_waiting_review: vec![],
            stale: vec![],
        };
        assert!(render_lead_digest(&empty, &members(), true).is_none());
        let all_clear = render_lead_digest(&empty, &members(), false).unwrap();
        assert!(all_clear.contains("📋 <b>Lead Digest</b>"));
        assert!(all_clear.contains("✅ All clear"));
        assert!(all_clear.contains("<code>0</code> in progress"));
        assert!(all_clear.contains("<blockquote>"));
        assert!(!all_clear.contains('·'));

        let only_in_progress = DigestSummary {
            now_unix: 1_000_000,
            stale_days: 3,
            unassigned: vec![],
            in_progress: vec![DigestItem {
                repo_alias: "intel".to_owned(),
                repo_full_name: "org/intelligence".to_owned(),
                number: 8,
                kind: WorkItemKind::Issue,
                draft: false,
                title: "Wire cache layer".to_owned(),
                html_url: "https://git.example.com/8".to_owned(),
                author: "lead-dev".to_owned(),
                assignees: vec!["alice-dev".to_owned()],
                updated_at_unix: 970_000,
            }],
            draft_prs: vec![],
            prs_waiting_review: vec![],
            stale: vec![],
        };
        assert!(render_lead_digest(&only_in_progress, &members(), true).is_some());

        let populated = DigestSummary {
            now_unix: 1_000_000,
            stale_days: 3,
            unassigned: vec![DigestItem {
                repo_alias: "intel".to_owned(),
                repo_full_name: "org/intelligence".to_owned(),
                number: 5,
                kind: WorkItemKind::Issue,
                draft: false,
                title: "Need spec".to_owned(),
                html_url: "https://git.example.com/5".to_owned(),
                author: "lead-dev".to_owned(),
                assignees: vec![],
                updated_at_unix: 900_000,
            }],
            in_progress: vec![
                DigestItem {
                    repo_alias: "intel".to_owned(),
                    repo_full_name: "org/intelligence".to_owned(),
                    number: 8,
                    kind: WorkItemKind::Issue,
                    draft: false,
                    title: "Fresh claimed issue".to_owned(),
                    html_url: "https://git.example.com/8".to_owned(),
                    author: "lead-dev".to_owned(),
                    assignees: vec!["alice-dev".to_owned()],
                    updated_at_unix: 970_000,
                },
                DigestItem {
                    repo_alias: "intel".to_owned(),
                    repo_full_name: "org/intelligence".to_owned(),
                    number: 9,
                    kind: WorkItemKind::Issue,
                    draft: false,
                    title: "Two day claimed issue".to_owned(),
                    html_url: "https://git.example.com/9".to_owned(),
                    author: "lead-dev".to_owned(),
                    assignees: vec!["bob-dev".to_owned()],
                    updated_at_unix: 800_000,
                },
            ],
            draft_prs: vec![DigestItem {
                repo_alias: "intel".to_owned(),
                repo_full_name: "org/intelligence".to_owned(),
                number: 19,
                kind: WorkItemKind::PullRequest,
                draft: true,
                title: "WIP refactor".to_owned(),
                html_url: "https://git.example.com/pulls/19".to_owned(),
                author: "alice-dev".to_owned(),
                assignees: vec![],
                updated_at_unix: 950_000,
            }],
            prs_waiting_review: vec![DigestItem {
                repo_alias: "intel".to_owned(),
                repo_full_name: "org/intelligence".to_owned(),
                number: 18,
                kind: WorkItemKind::PullRequest,
                draft: false,
                title: "Speed up prompt".to_owned(),
                html_url: "https://git.example.com/pulls/18".to_owned(),
                author: "alice-dev".to_owned(),
                assignees: vec![],
                updated_at_unix: 950_000,
            }],
            stale: vec![
                DigestItem {
                    repo_alias: "intel".to_owned(),
                    repo_full_name: "org/intelligence".to_owned(),
                    number: 12,
                    kind: WorkItemKind::PullRequest,
                    draft: false,
                    title: "Stale ready PR".to_owned(),
                    html_url: "https://git.example.com/pulls/12".to_owned(),
                    author: "alice-dev".to_owned(),
                    assignees: vec![],
                    updated_at_unix: 600_000,
                },
                DigestItem {
                    repo_alias: "intel".to_owned(),
                    repo_full_name: "org/intelligence".to_owned(),
                    number: 14,
                    kind: WorkItemKind::PullRequest,
                    draft: true,
                    title: "Stale draft PR".to_owned(),
                    html_url: "https://git.example.com/pulls/14".to_owned(),
                    author: "alice-dev".to_owned(),
                    assignees: vec![],
                    updated_at_unix: 500_000,
                },
            ],
        };
        let html = render_lead_digest(&populated, &members(), true).unwrap();
        assert!(html.contains("🟡 <code>1</code> unassigned — 🔵 <code>2</code> in progress"));
        assert!(html.contains("🟣 <code>1</code> PR waiting review — 📝 <code>1</code> draft — ⏰ <code>2</code> stale"));

        let pos_review = html
            .find("<b>🟣 PR Waiting Review</b> (1)\n<blockquote>")
            .unwrap();
        let pos_stale = html
            .find("<b>⏰ Stale (≥3d)</b> (2)\n<blockquote>")
            .unwrap();
        let pos_unassigned = html.find("<b>🟡 Unassigned</b> (1)\n<blockquote>").unwrap();
        let pos_in_progress = html
            .find("<b>🔵 In Progress</b> (2)\n<blockquote>")
            .unwrap();
        let pos_draft = html.find("<b>📝 Draft PR</b> (1)\n<blockquote>").unwrap();
        assert!(pos_review < pos_stale);
        assert!(pos_stale < pos_unassigned);
        assert!(pos_unassigned < pos_in_progress);
        assert!(pos_in_progress < pos_draft);

        assert!(
            html.contains("<code>intelligence</code> <a href=\"https://git.example.com/5\">#5</a>")
        );
        assert!(html.contains("#8</a> Fresh claimed issue — @alice\n"));
        assert!(!html.contains("#8</a> Fresh claimed issue — @alice, 0d"));
        assert!(html.contains("#9</a> Two day claimed issue — bob-dev, 2d"));
        assert!(html.contains("PR #18</a> Speed up prompt — @alice"));
        assert!(html.contains("PR #19</a> WIP refactor — @alice"));
        assert!(html.contains("PR #12</a> Stale ready PR — 4d, @alice"));
        assert!(html.contains("Draft PR #14</a> Stale draft PR — 5d, @alice"));
        assert!(html.contains("</blockquote>"));
        assert!(!html.contains('·'));
    }

    #[test]
    fn digest_fair_budget_preserves_in_progress_and_draft_when_unassigned_overflows() {
        let unassigned = (1..=60)
            .map(|n| DigestItem {
                repo_alias: "intel".to_owned(),
                repo_full_name: "org/intelligence".to_owned(),
                number: n,
                kind: WorkItemKind::Issue,
                draft: false,
                title: format!(
                    "Long unassigned issue #{n} requiring investigation across multiple services"
                ),
                html_url: format!("https://git.example.com/org/intelligence/issues/{n}"),
                author: "lead-dev".to_owned(),
                assignees: vec![],
                updated_at_unix: 970_000,
            })
            .collect();
        let summary = DigestSummary {
            now_unix: 1_000_000,
            stale_days: 3,
            unassigned,
            in_progress: vec![
                DigestItem {
                    repo_alias: "intel".to_owned(),
                    repo_full_name: "org/intelligence".to_owned(),
                    number: 90,
                    kind: WorkItemKind::Issue,
                    draft: false,
                    title: "Active claimed task one".to_owned(),
                    html_url: "https://git.example.com/org/intelligence/issues/90".to_owned(),
                    author: "lead-dev".to_owned(),
                    assignees: vec!["alice-dev".to_owned()],
                    updated_at_unix: 980_000,
                },
                DigestItem {
                    repo_alias: "intel".to_owned(),
                    repo_full_name: "org/intelligence".to_owned(),
                    number: 91,
                    kind: WorkItemKind::Issue,
                    draft: false,
                    title: "Active claimed task two".to_owned(),
                    html_url: "https://git.example.com/org/intelligence/issues/91".to_owned(),
                    author: "lead-dev".to_owned(),
                    assignees: vec!["bob-dev".to_owned()],
                    updated_at_unix: 980_000,
                },
            ],
            draft_prs: vec![DigestItem {
                repo_alias: "intel".to_owned(),
                repo_full_name: "org/intelligence".to_owned(),
                number: 120,
                kind: WorkItemKind::PullRequest,
                draft: true,
                title: "WIP draft PR".to_owned(),
                html_url: "https://git.example.com/org/intelligence/pulls/120".to_owned(),
                author: "alice-dev".to_owned(),
                assignees: vec![],
                updated_at_unix: 980_000,
            }],
            prs_waiting_review: vec![DigestItem {
                repo_alias: "intel".to_owned(),
                repo_full_name: "org/intelligence".to_owned(),
                number: 119,
                kind: WorkItemKind::PullRequest,
                draft: false,
                title: "Ready PR for review".to_owned(),
                html_url: "https://git.example.com/org/intelligence/pulls/119".to_owned(),
                author: "alice-dev".to_owned(),
                assignees: vec![],
                updated_at_unix: 980_000,
            }],
            stale: vec![],
        };

        let html = render_lead_digest(&summary, &members(), true).unwrap();
        assert!(html.chars().count() <= MAX_TELEGRAM_CHARS);
        assert!(html.contains("<b>🟡 Unassigned</b> (60)"));
        assert!(html.contains("… and "));
        assert!(html.contains("<b>🟣 PR Waiting Review</b> (1)"));
        assert!(html.contains("PR #119</a> Ready PR for review"));
        assert!(html.contains("<b>🔵 In Progress</b> (2)"));
        assert!(html.contains("#90</a> Active claimed task one — @alice"));
        assert!(html.contains("#91</a> Active claimed task two — bob-dev"));
        assert!(html.contains("<b>📝 Draft PR</b> (1)"));
        assert!(html.contains("PR #120</a> WIP draft PR — @alice"));
    }

    #[test]
    fn cockpit_home_renders_category_selector_member_and_unmapped_states() {
        let repos = vec![
            RepoRef {
                alias: "intel".to_owned(),
                owner: "org".to_owned(),
                name: "intelligence".to_owned(),
            },
            RepoRef {
                alias: "agents".to_owned(),
                owner: "org".to_owned(),
                name: "agents".to_owned(),
            },
        ];
        let routes = vec![
            TopicRoute {
                repos: vec![],
                kind: RouteKind::Issue,
                labels: vec![
                    "feature".to_owned(),
                    "perf".to_owned(),
                    "bug".to_owned(),
                    "chore".to_owned(),
                ],
                target: TopicTarget::Topic(20),
            },
            TopicRoute {
                repos: vec![],
                kind: RouteKind::PullRequest,
                labels: vec!["ignored-pr-label".to_owned()],
                target: TopicTarget::Topic(40),
            },
        ];
        assert_eq!(
            canonical_route_labels(&routes),
            vec!["feature", "perf", "bug", "chore"]
        );

        let stats = CockpitStats {
            open_issues: 5,
            unassigned_issues: 2,
            in_progress_issues: 2,
            in_review_issues: 1,
            prs_waiting_review: 1,
            draft_prs: 1,
            stale_items: 1,
            assigned_to_me: 2,
        };

        let lead = Member {
            telegram_id: 1,
            telegram_username: Some("lead".to_owned()),
            forge_login: "lead-dev".to_owned(),
            role: MemberRole::Lead,
        };
        let (lead_html, lead_kb) = render_cockpit_home(Some(&lead), 1, &repos, &routes, &stats, 3);
        assert!(lead_html.contains("<code>5</code> open issues"));
        assert!(lead_html.contains("<code>2</code> unassigned"));
        assert!(lead_html.contains("<code>2</code> in progress"));
        assert!(lead_html.contains("<code>1</code> in review"));
        assert!(lead_html.contains("<code>1</code> PR waiting review"));
        assert!(lead_html.contains("<code>1</code> draft"));
        assert!(lead_html.contains("<code>1</code> stale"));
        assert!(!lead_html.contains('·'));
        assert_eq!(lead_kb.inline_keyboard.len(), 3);
        assert_eq!(lead_kb.inline_keyboard[0][0].text, "✨ Feature");
        assert_eq!(
            lead_kb.inline_keyboard[0][0].callback_data.as_deref(),
            Some("n:l:feature")
        );
        assert_eq!(lead_kb.inline_keyboard[0][1].text, "⚡ Perf");
        assert_eq!(
            lead_kb.inline_keyboard[0][1].callback_data.as_deref(),
            Some("n:l:perf")
        );
        assert_eq!(lead_kb.inline_keyboard[1][0].text, "🐛 Bug");
        assert_eq!(
            lead_kb.inline_keyboard[1][0].callback_data.as_deref(),
            Some("n:l:bug")
        );
        assert_eq!(lead_kb.inline_keyboard[1][1].text, "🔧 Chore");
        assert_eq!(
            lead_kb.inline_keyboard[1][1].callback_data.as_deref(),
            Some("n:l:chore")
        );
        assert_eq!(
            lead_kb.inline_keyboard[2][0].callback_data.as_deref(),
            Some("d:preview")
        );
        assert_eq!(
            lead_kb.inline_keyboard[2][1].callback_data.as_deref(),
            Some("s:refresh")
        );

        let reg = Member {
            telegram_id: 2,
            telegram_username: Some("bob".to_owned()),
            forge_login: "bob-dev".to_owned(),
            role: MemberRole::Member,
        };
        let (mem_html, mem_kb) = render_cockpit_home(Some(&reg), 2, &repos, &routes, &stats, 3);
        assert!(mem_html.contains("<code>2</code> assigned to you"));
        assert!(mem_html.contains("<code>2</code> unassigned"));
        assert!(mem_html.contains("<code>2</code> in progress"));
        assert!(mem_html.contains("<code>1</code> PR waiting review (1 draft)"));
        assert!(mem_html.contains("<b>🙋 Claim</b> (or <b>🤝 Join</b>)"));
        assert!(!mem_html.contains('·'));
        assert_eq!(mem_kb.inline_keyboard.len(), 1);
        assert_eq!(
            mem_kb.inline_keyboard[0][0].callback_data.as_deref(),
            Some("s:refresh")
        );

        let (unmapped_html, unmapped_kb) =
            render_cockpit_home(None, 999, &repos, &routes, &stats, 3);
        assert!(unmapped_html.contains("999"));
        assert_eq!(
            unmapped_kb.inline_keyboard[0][0]
                .copy_text
                .as_ref()
                .unwrap()
                .text,
            "999"
        );
    }

    #[test]
    fn repo_picker_and_title_prompt_filter_repos_and_fit_callback_limit() {
        let repos = vec![
            RepoRef {
                alias: "intel".to_owned(),
                owner: "org".to_owned(),
                name: "intelligence".to_owned(),
            },
            RepoRef {
                alias: "agents".to_owned(),
                owner: "org".to_owned(),
                name: "agents".to_owned(),
            },
        ];
        let routes = vec![
            TopicRoute {
                repos: vec![],
                kind: RouteKind::Issue,
                labels: vec!["spec".to_owned()],
                target: TopicTarget::Topic(20),
            },
            TopicRoute {
                repos: vec!["agents".to_owned()],
                kind: RouteKind::Issue,
                labels: vec!["optimasi".to_owned()],
                target: TopicTarget::Topic(30),
            },
        ];

        let (spec_html, spec_kb) = render_repo_picker("spec", &repos, &routes);
        assert!(spec_html.contains("New Spec</b>"));
        assert!(spec_html.contains("Step 1 of 2"));
        assert_eq!(spec_kb.inline_keyboard[0].len(), 2);
        assert_eq!(spec_kb.inline_keyboard[0][0].text, "intelligence");
        assert_eq!(
            spec_kb.inline_keyboard[0][0].callback_data.as_deref(),
            Some("n:r:intel:spec")
        );
        assert_eq!(spec_kb.inline_keyboard[0][1].text, "agents");
        assert_eq!(
            spec_kb.inline_keyboard[1][0].callback_data.as_deref(),
            Some("s:home")
        );

        let long_repos = vec![
            RepoRef {
                alias: "api".to_owned(),
                owner: "org".to_owned(),
                name: "very-long-service-name".to_owned(),
            },
            RepoRef {
                alias: "ml".to_owned(),
                owner: "org".to_owned(),
                name: "ml-service".to_owned(),
            },
        ];
        let (_, long_kb) = render_repo_picker("spec", &long_repos, &routes);
        assert_eq!(long_kb.inline_keyboard[0].len(), 1);
        assert_eq!(long_kb.inline_keyboard[0][0].text, "very-long-service-name");
        assert_eq!(long_kb.inline_keyboard[1].len(), 1);
        assert_eq!(long_kb.inline_keyboard[1][0].text, "ml-service");
        assert_eq!(
            long_kb.inline_keyboard[2][0].callback_data.as_deref(),
            Some("s:home")
        );

        let (_, opt_kb) = render_repo_picker("optimasi", &repos, &routes);
        assert_eq!(opt_kb.inline_keyboard[0].len(), 1);
        assert_eq!(
            opt_kb.inline_keyboard[0][0].callback_data.as_deref(),
            Some("n:r:agents:optimasi")
        );

        let (prompt_html, prompt_kb) = render_title_prompt("spec", "intelligence");
        assert!(prompt_html.contains("Step 2 of 2"));
        assert!(prompt_html.contains("<code>intelligence</code>"));
        assert_eq!(
            prompt_kb.inline_keyboard[0][0].callback_data.as_deref(),
            Some("n:l:spec")
        );
        assert_eq!(
            prompt_kb.inline_keyboard[0][1].callback_data.as_deref(),
            Some("n:cancel")
        );

        for kb in [spec_kb, opt_kb, prompt_kb] {
            for row in kb.inline_keyboard {
                for btn in row {
                    if let Some(data) = btn.callback_data {
                        assert!(data.len() <= MAX_CALLBACK_DATA_BYTES);
                    }
                }
            }
        }
    }

    #[test]
    fn body_preview_formats_markdown_cleanly_and_preserves_snake_case() {
        let header = "HEADER".to_owned();
        let body = "## Context\n\
            `api-service` calls `/api/v1/images/*` on `media-service` for **Campaign image** (`IMAGE_BACKEND=remote`, `s3_path`).\n\n\
            > Quoted <script> & \"quotes\"\n\
            - **Step 1 (`media-service`):** Safe concurrency\n\
            * Second item with snake_case_name and *single star\n\n\
            ---\n\
            _Opened via Telegram by @alice (@alice-dev)_";

        let rendered = append_body_preview(header, body);
        let preview = rendered
            .split("<blockquote expandable>")
            .nth(1)
            .and_then(|s| s.strip_suffix("</blockquote>"))
            .expect("expected expandable blockquote");

        assert!(preview.contains("<b>Context</b>"));
        assert!(preview.contains("<code>api-service</code>"));
        assert!(preview.contains("<b>Campaign image</b>"));
        assert!(preview.contains("<code>IMAGE_BACKEND=remote</code>"));
        assert!(preview.contains("Quoted &lt;script&gt; &amp; &quot;quotes&quot;"));
        assert!(
            preview
                .contains("• <b>Step 1 (</b><code>media-service</code><b>):</b> Safe concurrency")
        );
        assert!(preview.contains("• Second item with snake_case_name and *single star"));
        assert!(!preview.contains("##"));
        assert!(!preview.contains("**"));
        assert!(!preview.contains('`'));
        assert!(!preview.contains("Opened via Telegram"));
        assert_eq!(
            preview.matches("<b>").count(),
            preview.matches("</b>").count()
        );
        assert_eq!(
            preview.matches("<code>").count(),
            preview.matches("</code>").count()
        );
    }

    #[test]
    fn body_preview_truncates_at_word_boundary_and_drops_orphan_heading() {
        let intro = "Ringkasan awal untuk fitur generate campaign yang cukup panjang agar mendekati batas pratinjau.";
        let filler = " Kata tambahan untuk mengisi panjang baris pertama hingga mendekati batas lima ratus karakter di kartu Telegram supaya pemotongan terjadi bersih.";
        let mut long_para = String::from(intro);
        for _ in 0..3 {
            long_para.push_str(filler);
        }
        let body = format!(
            "## Context\n{long_para}\n\n## Scope & Requirements\n1. Pertama adalah langkah berikutnya"
        );

        let rendered = append_body_preview("HEADER".to_owned(), &body);
        assert!(rendered.chars().count() <= MAX_TELEGRAM_CHARS);
        let preview = rendered
            .split("<blockquote expandable>")
            .nth(1)
            .and_then(|s| s.strip_suffix("</blockquote>"))
            .expect("expected expandable blockquote");

        assert!(preview.ends_with('…'));
        assert!(!preview.contains("Scope &amp; Requirements"));
        assert!(!preview.contains("##"));
        assert!(!preview.contains("**"));
        assert!(!preview.contains("su…"));
        assert_eq!(
            preview.matches("<b>").count(),
            preview.matches("</b>").count()
        );
        assert_eq!(
            preview.matches("<code>").count(),
            preview.matches("</code>").count()
        );

        let heading_only_long = format!("## {}", "Headingpanjang ".repeat(50));
        let rendered_heading = append_body_preview("HEADER".to_owned(), &heading_only_long);
        let heading_preview = rendered_heading
            .split("<blockquote expandable>")
            .nth(1)
            .and_then(|s| s.strip_suffix("</blockquote>"))
            .expect("expected expandable blockquote for single long heading");
        assert!(heading_preview.starts_with("<b>"));
        assert!(heading_preview.ends_with("</b>…"));
        assert_eq!(
            heading_preview.matches("<b>").count(),
            heading_preview.matches("</b>").count()
        );
    }

    #[test]
    fn suggested_branch_name_maps_labels_strips_cc_and_caps_at_word_boundary() {
        let mut item = WorkItem {
            repo_alias: "intel".to_owned(),
            repo_full_name: "org/Socialens-Services".to_owned(),
            number: 84,
            kind: WorkItemKind::Issue,
            state: WorkItemState::Open,
            title: "feat(campaign): add campaign ideas, drafts, visual planning, and orchestration"
                .to_owned(),
            body: String::new(),
            html_url: "https://git.example.com/org/Socialens-Services/issues/84".to_owned(),
            author: "lead-dev".to_owned(),
            assignees: vec![],
            labels: vec!["feature".to_owned()],
            draft: false,
            created_at_unix: 1_764_547_200,
            updated_at_unix: 1_764_547_200,
            updated_at_raw: "2026-12-01T00:00:00Z".to_owned(),
        };
        assert_eq!(
            suggested_branch_name(&item),
            "feat/84-add-campaign-ideas-drafts-visual"
        );

        item.number = 11;
        item.labels = vec!["perf".to_owned()];
        item.title =
            "perf(imager): parallelize remote backend, return presigned S3 URLs".to_owned();
        assert_eq!(
            suggested_branch_name(&item),
            "perf/11-parallelize-remote-backend-return"
        );

        item.labels = vec!["bug".to_owned()];
        item.title = "Fix: timeout on worker".to_owned();
        assert_eq!(suggested_branch_name(&item), "fix/11-timeout-on-worker");

        item.labels = vec!["chore".to_owned()];
        item.title = "日本語タイトル 🚀".to_owned();
        assert_eq!(suggested_branch_name(&item), "chore/issue-11");

        item.labels = vec![];
        item.title = "https://example.com/docs".to_owned();
        assert_eq!(
            suggested_branch_name(&item),
            "task/11-https-example-com-docs"
        );
    }

    #[test]
    fn render_claim_kickoff_dm_builds_copy_buttons_and_states() {
        let item = WorkItem {
            repo_alias: "intel".to_owned(),
            repo_full_name: "org/Socialens-Services".to_owned(),
            number: 84,
            kind: WorkItemKind::Issue,
            state: WorkItemState::Open,
            title: "feat(campaign): add campaign ideas & drafts".to_owned(),
            body: String::new(),
            html_url: "https://git.example.com/org/Socialens-Services/issues/84".to_owned(),
            author: "lead-dev".to_owned(),
            assignees: vec!["alice-dev".to_owned()],
            labels: vec!["feature".to_owned()],
            draft: false,
            created_at_unix: 1_764_547_200,
            updated_at_unix: 1_764_547_200,
            updated_at_raw: "2026-12-01T00:00:00Z".to_owned(),
        };

        let (claimed_html, claimed_kb) = render_claim_kickoff_dm(&item, false);
        assert!(claimed_html.contains("🔵 <b>Claimed</b> — <code>Socialens-Services</code> #84"));
        assert!(claimed_html.contains("feat(campaign): add campaign ideas &amp; drafts"));
        assert!(claimed_html.contains("<code>feat/84-add-campaign-ideas-drafts</code>"));
        assert!(claimed_html.contains("<code>Closes #84</code>"));

        assert_eq!(claimed_kb.inline_keyboard.len(), 2);
        let copy_branch_btn = &claimed_kb.inline_keyboard[0][0];
        assert_eq!(copy_branch_btn.style.as_deref(), Some("primary"));
        assert_eq!(
            copy_branch_btn.copy_text.as_ref().unwrap().text,
            "git checkout -b feat/84-add-campaign-ideas-drafts"
        );
        let copy_closes_btn = &claimed_kb.inline_keyboard[0][1];
        assert_eq!(
            copy_closes_btn.copy_text.as_ref().unwrap().text,
            "Closes #84"
        );
        assert_eq!(claimed_kb.inline_keyboard[1][0].text, "Open #84");

        let (joined_html, _) = render_claim_kickoff_dm(&item, true);
        assert!(joined_html.contains("🤝 <b>Joined</b> — <code>Socialens-Services</code> #84"));
    }
}
