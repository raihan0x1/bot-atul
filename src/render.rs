use sha2::{Digest, Sha256};

use crate::domain::{DigestSummary, LinkedPr, MemberMap, WorkItem, WorkItemKind, WorkItemState};
use crate::telegram::{InlineKeyboardButton, InlineKeyboardMarkup};

const MAX_TELEGRAM_CHARS: usize = 3800;
const MAX_BODY_PREVIEW_CHARS: usize = 500;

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
    let badge = status_badge(item.kind, item.state, item.draft);
    let url = escape_html(&item.html_url);
    let title = escape_html(&truncate_chars(&item.title, 240));
    let repo_alias = escape_html(&item.repo_alias);

    let mut header = format!(
        "<b>{badge}</b> · <code>[{repo_alias}]</code> #{}\n<b><a href=\"{url}\">{title}</a></b>\n",
        item.number
    );

    if !item.labels.is_empty() {
        let labels_html = item
            .labels
            .iter()
            .map(|l| format!("<code>{}</code>", escape_html(l)))
            .collect::<Vec<_>>()
            .join(", ");
        header.push_str(&format!("\n<b>Labels:</b> {labels_html}"));
    }

    let assignees_html = if item.assignees.is_empty() {
        "<i>Unassigned</i>".to_owned()
    } else {
        item.assignees
            .iter()
            .map(|login| escape_html(&members.display_assignee(login)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    header.push_str(&format!("\n<b>Assignee:</b> {assignees_html}"));

    if !linked_prs.is_empty() {
        header.push_str("\n<b>PRs:</b>");
        for pr in linked_prs {
            let pr_badge = match (pr.state, pr.draft) {
                (WorkItemState::Merged, _) => "🟣",
                (WorkItemState::Closed, _) => "⚪",
                (WorkItemState::Open, true) => "📝",
                (WorkItemState::Open, false) => "🔀",
            };
            let pr_url = escape_html(&pr.html_url);
            let pr_title = escape_html(&truncate_chars(&pr.title, 100));
            let pr_author = escape_html(&members.display_assignee(&pr.author));
            header.push_str(&format!(
                "\n• {pr_badge} <a href=\"{pr_url}\">PR #{}</a> — {pr_title} ({pr_author})",
                pr.number
            ));
        }
    }

    let html = append_body_preview(header, &item.body);

    let mut row = vec![InlineKeyboardButton::url(
        format!("Open #{}", item.number),
        item.html_url.clone(),
    )];
    if item.kind == WorkItemKind::Issue && item.state == WorkItemState::Open {
        row.push(InlineKeyboardButton::callback(
            "🙋 Claim".to_owned(),
            format!("c:{}:{}", item.repo_alias, item.number),
        ));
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
        && summary.stale.is_empty()
        && summary.prs_waiting_review.is_empty()
    {
        if quiet_when_empty {
            return None;
        }
        return Some(
            "☀️ <b>Lead Digest</b>\nAll clear — 0 unassigned, 0 stale, 0 PR waiting review."
                .to_owned(),
        );
    }

    let mut out = String::from("☀️ <b>Lead Digest</b>\n");
    append_digest_section(&mut out, "🟡 Unassigned", &summary.unassigned, |item| {
        format!(
            "• <code>[{}]</code> <a href=\"{}\">#{}</a> {}",
            escape_html(&item.repo_alias),
            escape_html(&item.html_url),
            item.number,
            escape_html(&truncate_chars(&item.title, 90)),
        )
    });
    append_digest_section(
        &mut out,
        &format!("⏳ Stale (&gt;= {}d)", summary.stale_days),
        &summary.stale,
        |item| {
            let days = (summary.now_unix - item.updated_at_unix).max(0) / 86_400;
            let owner = if item.assignees.is_empty() {
                "unassigned".to_owned()
            } else {
                item.assignees
                    .iter()
                    .map(|a| escape_html(&members.display_assignee(a)))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            format!(
                "• <code>[{}]</code> <a href=\"{}\">#{}</a> {} ({days}d · {owner})",
                escape_html(&item.repo_alias),
                escape_html(&item.html_url),
                item.number,
                escape_html(&truncate_chars(&item.title, 80)),
            )
        },
    );
    append_digest_section(
        &mut out,
        "🔀 PR Waiting Review",
        &summary.prs_waiting_review,
        |item| {
            format!(
                "• <code>[{}]</code> <a href=\"{}\">PR #{}</a> {}",
                escape_html(&item.repo_alias),
                escape_html(&item.html_url),
                item.number,
                escape_html(&truncate_chars(&item.title, 90)),
            )
        },
    );

    Some(truncate_chars(out.trim_end(), MAX_TELEGRAM_CHARS))
}

fn append_digest_section<F>(
    out: &mut String,
    heading: &str,
    items: &[crate::domain::DigestItem],
    format_row: F,
) where
    F: Fn(&crate::domain::DigestItem) -> String,
{
    if items.is_empty() {
        return;
    }
    let header = format!("\n<b>{heading}</b> ({})\n", items.len());
    if out.chars().count() + header.chars().count() > MAX_TELEGRAM_CHARS {
        return;
    }
    out.push_str(&header);

    for (idx, item) in items.iter().enumerate() {
        let line = format!("{}\n", format_row(item));
        if out.chars().count() + line.chars().count() > MAX_TELEGRAM_CHARS - 40 {
            let remaining = items.len() - idx;
            out.push_str(&format!("<i>… and {remaining} more</i>\n"));
            break;
        }
        out.push_str(&line);
    }
}

fn append_body_preview(mut header: String, raw_body: &str) -> String {
    let cleaned = strip_provenance_footer(raw_body).trim();
    if cleaned.is_empty() {
        return truncate_chars(&header, MAX_TELEGRAM_CHARS);
    }

    let wrapper_overhead = "\n\n<blockquote expandable></blockquote>".chars().count();
    let header_len = header.chars().count();
    let available = MAX_TELEGRAM_CHARS.saturating_sub(header_len + wrapper_overhead);
    if available < 40 {
        return truncate_chars(&header, MAX_TELEGRAM_CHARS);
    }

    let budget = available.min(MAX_BODY_PREVIEW_CHARS);
    // Reserve headroom for HTML escapes (&amp; etc.) before fitting inside budget.
    let mut preview_limit = budget;
    let escaped_preview = loop {
        let candidate = truncate_chars(cleaned, preview_limit);
        let escaped = escape_html(&candidate);
        if escaped.chars().count() <= budget || preview_limit <= 20 {
            break escaped;
        }
        preview_limit = (preview_limit * 3) / 4;
    };

    header.push_str(&format!(
        "\n\n<blockquote expandable>{escaped_preview}</blockquote>"
    ));
    truncate_chars(&header, MAX_TELEGRAM_CHARS)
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

fn status_badge(kind: WorkItemKind, state: WorkItemState, draft: bool) -> &'static str {
    match (kind, state, draft) {
        (WorkItemKind::Issue, WorkItemState::Open, _) => "🟢 Open",
        (WorkItemKind::Issue, WorkItemState::Closed | WorkItemState::Merged, _) => "✅ Closed",
        (WorkItemKind::PullRequest, WorkItemState::Open, true) => "📝 Draft PR",
        (WorkItemKind::PullRequest, WorkItemState::Open, false) => "🔀 Open PR",
        (WorkItemKind::PullRequest, WorkItemState::Closed, _) => "⚪ Closed PR",
        (WorkItemKind::PullRequest, WorkItemState::Merged, _) => "🟣 Merged PR",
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
    use crate::domain::{DigestItem, Member, MemberRole};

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
    fn card_omits_claim_button_when_closed_and_caps_lengths() {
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
            assignees: vec!["alice-dev".to_owned()],
            labels: vec!["spec".to_owned()],
            draft: false,
            created_at_unix: 100,
            updated_at_unix: 100,
            updated_at_raw: "2026-12-01T00:00:00Z".to_owned(),
        };

        let open_card = render_living_card(&item, &[], &members());
        assert_eq!(open_card.keyboard.inline_keyboard[0].len(), 2);
        let cb = open_card.keyboard.inline_keyboard[0][1]
            .callback_data
            .as_deref()
            .unwrap();
        assert!(cb.len() <= 64);
        assert!(!open_card.html.contains("Opened via Telegram"));
        assert!(open_card.html.contains("@alice"));
        assert!(open_card.html.chars().count() <= MAX_TELEGRAM_CHARS);

        item.state = WorkItemState::Closed;
        let closed_card = render_living_card(&item, &[], &members());
        assert_eq!(closed_card.keyboard.inline_keyboard[0].len(), 1);
        assert_ne!(open_card.content_hash, closed_card.content_hash);
    }

    #[test]
    fn digest_renders_sections_or_quiet() {
        let empty = DigestSummary {
            now_unix: 1_000_000,
            stale_days: 3,
            unassigned: vec![],
            stale: vec![],
            prs_waiting_review: vec![],
        };
        assert!(render_lead_digest(&empty, &members(), true).is_none());
        assert!(
            render_lead_digest(&empty, &members(), false)
                .unwrap()
                .contains("All clear")
        );

        let populated = DigestSummary {
            now_unix: 1_000_000,
            stale_days: 3,
            unassigned: vec![DigestItem {
                repo_alias: "intel".to_owned(),
                number: 5,
                kind: WorkItemKind::Issue,
                title: "Need spec".to_owned(),
                html_url: "https://git.example.com/5".to_owned(),
                assignees: vec![],
                updated_at_unix: 900_000,
            }],
            stale: vec![],
            prs_waiting_review: vec![],
        };
        let html = render_lead_digest(&populated, &members(), true).unwrap();
        assert!(html.contains("Unassigned"));
        assert!(html.contains("#5"));
    }
}
