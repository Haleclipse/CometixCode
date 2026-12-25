//! Maps to: CC `utils/ghPrStatus.ts`: the current branch's open pull request,
//! through `gh pr view`.

use std::time::Duration;

/// Maps to: CC `PrReviewState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrReviewState {
    Approved,
    Pending,
    ChangesRequested,
    Draft,
    Merged,
    Closed,
}

/// Maps to: CC `PrStatus`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrStatus {
    pub number: u64,
    pub url: String,
    pub review_state: PrReviewState,
}

/// Maps to: CC `GH_TIMEOUT_MS`.
const GH_TIMEOUT: Duration = Duration::from_millis(5000);

/// Maps to: CC `deriveReviewState(isDraft, reviewDecision)`: a draft is a
/// draft whatever its review.
pub fn derive_review_state(is_draft: bool, review_decision: &str) -> PrReviewState {
    if is_draft {
        return PrReviewState::Draft;
    }
    match review_decision {
        "APPROVED" => PrReviewState::Approved,
        "CHANGES_REQUESTED" => PrReviewState::ChangesRequested,
        _ => PrReviewState::Pending,
    }
}

/// Maps to: CC `fetchPrStatus()`: `None` on any failure, on the default
/// branch (where `gh pr view` answers with the last merged PR), for a PR whose
/// head is a default branch, and for one that is merged or closed. Blocking:
/// it runs `gh` and reads git files.
pub fn fetch_pr_status() -> Option<PrStatus> {
    if !crate::utils::git::get_is_git(&crate::utils::cwd::get_cwd()) {
        return None;
    }
    let (branch, default_branch) = (
        crate::utils::git::get_branch(),
        crate::utils::git::get_default_branch(),
    );
    if branch == default_branch {
        return None;
    }
    let output = crate::utils::exec_file_no_throw::exec_file_no_throw_with_cwd(
        "gh",
        &[
            "pr",
            "view",
            "--json",
            "number,url,reviewDecision,isDraft,headRefName,state",
        ],
        GH_TIMEOUT,
        None,
        false,
    );
    if output.code != 0 || output.stdout.trim().is_empty() {
        return None;
    }
    parse_pr_view(&output.stdout, &default_branch)
}

/// The `try` of `fetchPrStatus`: a reply that does not parse, or is not an
/// object, is `null`.
fn parse_pr_view(stdout: &str, default_branch: &str) -> Option<PrStatus> {
    let data = crate::utils::slow_operations::json_parse(stdout)
        .ok()?
        .to_json();
    let data = data.as_object()?;
    let text = |key: &str| data.get(key).and_then(serde_json::Value::as_str);
    let head = text("headRefName");
    if head == Some(default_branch) || head == Some("main") || head == Some("master") {
        return None;
    }
    if matches!(text("state"), Some("MERGED" | "CLOSED")) {
        return None;
    }
    Some(PrStatus {
        number: data.get("number")?.as_u64()?,
        url: text("url")?.to_string(),
        review_state: derive_review_state(
            data.get("isDraft") == Some(&serde_json::Value::Bool(true)),
            text("reviewDecision").unwrap_or_default(),
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_open_pr_off_the_default_branch_is_reported() {
        let view = |head: &str, state: &str, draft: bool, decision: &str| {
            serde_json::json!({
                "number": 7, "url": "https://example.invalid/pr/7", "reviewDecision": decision,
                "isDraft": draft, "headRefName": head, "state": state,
            })
            .to_string()
        };
        let parsed = |stdout: String| parse_pr_view(&stdout, "trunk").map(|pr| pr.review_state);
        assert_eq!(
            parsed(view("feature", "OPEN", false, "APPROVED")),
            Some(PrReviewState::Approved)
        );
        assert_eq!(
            parsed(view("feature", "OPEN", true, "APPROVED")),
            Some(PrReviewState::Draft)
        );
        assert_eq!(
            parsed(view("feature", "OPEN", false, "REVIEW_REQUIRED")),
            Some(PrReviewState::Pending)
        );
        for head in ["trunk", "main", "master"] {
            assert_eq!(parsed(view(head, "OPEN", false, "")), None, "{head}");
        }
        for state in ["MERGED", "CLOSED"] {
            assert_eq!(parsed(view("feature", state, false, "")), None, "{state}");
        }
        assert_eq!(parse_pr_view("not json", "trunk"), None);
    }
}
