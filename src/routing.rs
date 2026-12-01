use crate::domain::{TopicRoute, TopicTarget, WorkItem};

const LINK_KEYWORDS: &[&str] = &[
    "closes", "closed", "close", "fixes", "fixed", "fix", "resolves", "resolved", "resolve",
    "part of", "refs", "ref",
];

/// Resolves the target Telegram Forum Topic for a Work Item using ordered
/// `first-match-wins` routing rules, falling back to `default_topic`.
#[must_use]
pub fn resolve_topic_route(
    item: &WorkItem,
    routes: &[TopicRoute],
    default_topic: Option<TopicTarget>,
) -> Option<TopicTarget> {
    for route in routes {
        let repo_ok = route.repos.is_empty() || route.repos.iter().any(|r| r == &item.repo_alias);
        if !repo_ok || !route.kind.matches(item.kind) {
            continue;
        }
        let label_ok = route.labels.is_empty()
            || route.labels.iter().any(|wanted| {
                item.labels
                    .iter()
                    .any(|actual| actual.eq_ignore_ascii_case(wanted))
            });
        if label_ok {
            return Some(route.target);
        }
    }
    default_topic
}

/// Scans a pull request body for Forge closing/reference keywords followed by
/// `#<issue_number>`, returning unique issue numbers in order of appearance.
#[must_use]
pub fn extract_linked_issue_numbers(pr_body: &str) -> Vec<u64> {
    let mut numbers = Vec::new();
    let lower = pr_body.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if !is_start_boundary(pr_body, i) {
            i += 1;
            continue;
        }

        let Some(kw) = LINK_KEYWORDS
            .iter()
            .find(|kw| bytes[i..].starts_with(kw.as_bytes()))
        else {
            i += 1;
            continue;
        };

        let after_kw = i + kw.len();
        if let Some((num, next_idx)) = parse_hash_number(bytes, after_kw) {
            if !numbers.contains(&num) {
                numbers.push(num);
            }
            i = next_idx;
            continue;
        }
        i = after_kw;
    }

    numbers
}

fn is_start_boundary(original: &str, byte_idx: usize) -> bool {
    if byte_idx == 0 {
        return true;
    }
    if !original.is_char_boundary(byte_idx) {
        return false;
    }
    original[..byte_idx]
        .chars()
        .next_back()
        .is_none_or(|c| !c.is_alphanumeric() && c != '_')
}

fn parse_hash_number(bytes: &[u8], mut idx: usize) -> Option<(u64, usize)> {
    let mut saw_separator = false;
    while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
        saw_separator = true;
        idx += 1;
    }
    if idx < bytes.len() && bytes[idx] == b':' {
        saw_separator = true;
        idx += 1;
        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
    }
    if !saw_separator || idx >= bytes.len() || bytes[idx] != b'#' {
        return None;
    }
    idx += 1;

    let start = idx;
    while idx < bytes.len() && bytes[idx].is_ascii_digit() {
        idx += 1;
    }
    if idx == start {
        return None;
    }
    if idx < bytes.len() && (bytes[idx].is_ascii_alphanumeric() || bytes[idx] == b'_') {
        return None;
    }

    let digits = std::str::from_utf8(&bytes[start..idx]).ok()?;
    let num = digits.parse::<u64>().ok().filter(|&n| n > 0)?;
    Some((num, idx))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{RouteKind, WorkItemKind, WorkItemState};

    fn sample_item(labels: &[&str], kind: WorkItemKind) -> WorkItem {
        WorkItem {
            repo_alias: "intel".to_owned(),
            repo_full_name: "org/intelligence".to_owned(),
            number: 12,
            kind,
            state: WorkItemState::Open,
            title: "Test".to_owned(),
            body: String::new(),
            html_url: "https://example.com/12".to_owned(),
            author: "raihan".to_owned(),
            assignees: vec![],
            labels: labels.iter().map(|s| (*s).to_owned()).collect(),
            draft: false,
            created_at_unix: 100,
            updated_at_unix: 100,
            updated_at_raw: "2026-12-01T00:00:00Z".to_owned(),
        }
    }

    #[test]
    fn first_match_wins_and_matches_case_insensitively() {
        let routes = vec![
            TopicRoute {
                repos: vec!["intel".to_owned()],
                kind: RouteKind::Issue,
                labels: vec!["spec".to_owned()],
                target: TopicTarget::Topic(10),
            },
            TopicRoute {
                repos: vec!["intel".to_owned()],
                kind: RouteKind::Issue,
                labels: vec!["optimasi".to_owned()],
                target: TopicTarget::Topic(20),
            },
        ];

        let both = sample_item(&["OPTIMASI", "Spec"], WorkItemKind::Issue);
        assert_eq!(
            resolve_topic_route(&both, &routes, None),
            Some(TopicTarget::Topic(10))
        );

        let unmatched = sample_item(&["chore"], WorkItemKind::Issue);
        assert_eq!(resolve_topic_route(&unmatched, &routes, None), None);
        assert_eq!(
            resolve_topic_route(&unmatched, &routes, Some(TopicTarget::General)),
            Some(TopicTarget::General)
        );
    }

    #[test]
    fn extract_linked_issues_handles_positive_and_negative_cases() {
        let body = "Implements feature.\n\nCloses #12, fixes: #34\nPart of #12\n(Resolves #56.)\nRefs #78\nprefixcloses #99 foo#88 close #0 close #10abc";
        assert_eq!(extract_linked_issue_numbers(body), vec![12, 34, 56, 78]);
    }
}
