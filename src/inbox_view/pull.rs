//! What the detail pane shows of a GitHub pull request beyond its row: who reviews it and each of its checks. The poll's search
//! leaves these out (GitHub times out resolving every check for a page of results), so the pane asks `inbox_item.pr` for the
//! selected pull request only, on the item's own machine.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

use crate::daemon;
use crate::run_view::text;
use crate::settings::{color as c, z};
use crate::status::{Check, Review};
use crate::ui::{self, Icon, Load, Place, sidebar_icons, tokens};

#[derive(Clone, Debug, PartialEq)]
pub struct Reviewer {
    pub login: String,
    pub review: Review,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CheckRow {
    pub name: String,
    pub check: Check,
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PullDetail {
    pub reviewers: Vec<Reviewer>,
    pub checks: Vec<CheckRow>,
}

impl PullDetail {
    /// The reply of `inbox_item.pr`. A reviewer or a check in a state this app does not know is left out rather than drawn wrong.
    pub fn from_reply(reply: &Value) -> PullDetail {
        let rows = |key: &str| reply[key].as_array().cloned().unwrap_or_default();
        PullDetail {
            reviewers: rows("reviewers")
                .iter()
                .filter_map(|r| {
                    Some(Reviewer {
                        login: text(r, "login").to_owned(),
                        review: Review::parse(text(r, "state"))?,
                    })
                })
                .collect(),
            checks: rows("checks")
                .iter()
                .filter_map(|r| {
                    Some(CheckRow {
                        name: text(r, "name").to_owned(),
                        check: Check::parse(text(r, "state"))?,
                        url: text(r, "url").to_owned(),
                    })
                })
                .collect(),
        }
    }

    /// "2 failing, 1 pending, 5 passing", in the order the daemon lists the checks, for the Checks heading.
    pub fn check_summary(&self) -> String {
        [
            Check::Failing,
            Check::Pending,
            Check::Passing,
            Check::Skipped,
        ]
        .iter()
        .filter_map(|&state| {
            let n = self.checks.iter().filter(|row| row.check == state).count();
            (n > 0).then(|| format!("{n} {}", state.label().to_lowercase()))
        })
        .collect::<Vec<_>>()
        .join(", ")
    }
}

/// Whether the pane asks about an item at all: only GitHub pull requests have reviewers and checks to show.
pub fn applies(source_kind: &str, item_kind: &str) -> bool {
    source_kind == "github" && item_kind == "pr"
}

/// Words for the source an item came from, for the badge in the detail pane: the host only when it is not github.com.
pub fn source_label(kind: &str, scope: &str) -> String {
    match kind {
        "github" if scope.is_empty() || scope == "github.com" => "GitHub".to_owned(),
        "github" => format!("GitHub · {scope}"),
        "exec" => "Command".to_owned(),
        "" => String::new(),
        other => other.to_owned(),
    }
}

pub fn fetch(item: &str) -> Result<PullDetail, String> {
    daemon::call("inbox_item.pr", json!({ "item": item }))
        .map(|reply| PullDetail::from_reply(&reply))
        .map_err(|e| e.message)
}

/// The Reviewers and Checks sections. Both headings stay while the answer loads, so the pane below them moves only once.
pub fn sections(
    load: &Load<PullDetail>,
    open_url: impl Fn(String, &mut App) + Clone + 'static,
) -> Div {
    let (reviewers, checks, summary): (Vec<AnyElement>, Vec<AnyElement>, String) = match load {
        Load::Ready(detail) => (
            detail.reviewers.iter().map(reviewer_row).collect(),
            detail
                .checks
                .iter()
                .enumerate()
                .map(|(i, row)| check_row(i, row, open_url.clone()))
                .collect(),
            detail.check_summary(),
        ),
        _ => (Vec::new(), Vec::new(), String::new()),
    };
    div()
        .flex()
        .flex_col()
        .gap(z(12.0))
        .child(
            div()
                .debug_selector(|| "inbox-reviewers".into())
                .flex()
                .flex_col()
                .gap(z(6.0))
                .child(ui::section_label("Reviewers"))
                .children(ui::load_note(
                    "inbox-reviewers-note",
                    load,
                    |d| d.reviewers.is_empty(),
                    "No reviewers",
                    Place::List,
                ))
                .children(reviewers),
        )
        .child(
            div()
                .debug_selector(|| "inbox-checks".into())
                .flex()
                .flex_col()
                .gap(z(2.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(z(8.0))
                        .child(ui::section_label("Checks"))
                        .child(
                            div()
                                .text_size(z(tokens::text::DETAIL))
                                .text_color(c("dim"))
                                .child(summary),
                        ),
                )
                // A failed answer already shows under Reviewers; saying it twice adds nothing.
                .when(!matches!(load, Load::Failed(_)), |d| {
                    d.children(ui::load_note(
                        "inbox-checks-note",
                        load,
                        |d| d.checks.is_empty(),
                        "No checks",
                        Place::List,
                    ))
                })
                .children(checks),
        )
}

fn reviewer_row(reviewer: &Reviewer) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(z(8.0))
        .text_size(z(tokens::text::BODY))
        .child(ui::icon(Icon::User, sidebar_icons::ROW_ICON, c("dim")))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(reviewer.login.clone()),
        )
        .child(ui::chip(
            reviewer.review.label(),
            None,
            reviewer.review.tone(),
        ))
        .into_any_element()
}

fn check_row(
    index: usize,
    row: &CheckRow,
    open_url: impl Fn(String, &mut App) + 'static,
) -> AnyElement {
    let url = row.url.clone();
    let can_open = url.starts_with("https://") || url.starts_with("http://");
    div()
        .id(("inbox-check", index))
        .flex()
        .items_center()
        .gap(z(8.0))
        .h(z(tokens::size::MENU_ROW))
        .px(z(6.0))
        .mx(z(-6.0))
        .rounded(z(tokens::radius::SM))
        .text_size(z(tokens::text::BODY))
        .when(can_open, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(c("row_step")))
                .on_click(move |_, _, cx| open_url(url.clone(), cx))
        })
        .child(ui::icon(
            row.check.icon(),
            sidebar_icons::ROW_ICON,
            c(row.check.token()),
        ))
        .child(div().flex_1().min_w_0().truncate().child(row.name.clone()))
        .child(
            div()
                .flex_none()
                .text_size(z(tokens::text::DETAIL))
                .text_color(c("dim"))
                .child(row.check.label()),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{CheckRow, PullDetail, Reviewer, applies, source_label};
    use crate::status::{Check, Review};
    use serde_json::json;

    #[test]
    fn a_reply_reads_reviewers_and_checks_and_drops_states_it_does_not_know() {
        let detail = PullDetail::from_reply(&json!({
            "reviewers": [{"login": "octo", "state": "approved"}, {"login": "core", "state": "requested"}, {"login": "x", "state": "pending"}],
            "checks": [{"name": "lint", "state": "failing", "url": "https://ci/1"}, {"name": "build", "state": "passing", "url": ""}, {"name": "odd", "state": "weird"}],
        }));
        assert_eq!(
            detail.reviewers,
            [
                Reviewer {
                    login: "octo".into(),
                    review: Review::Approved
                },
                Reviewer {
                    login: "core".into(),
                    review: Review::Requested
                }
            ]
        );
        assert_eq!(
            detail.checks,
            [
                CheckRow {
                    name: "lint".into(),
                    check: Check::Failing,
                    url: "https://ci/1".into()
                },
                CheckRow {
                    name: "build".into(),
                    check: Check::Passing,
                    url: String::new()
                }
            ]
        );
        assert_eq!(PullDetail::from_reply(&json!({})), PullDetail::default());
    }

    #[test]
    fn the_check_summary_counts_each_state_and_skips_the_empty_ones() {
        let row = |check| CheckRow {
            name: String::new(),
            check,
            url: String::new(),
        };
        let detail = PullDetail {
            reviewers: vec![],
            checks: vec![
                row(Check::Failing),
                row(Check::Passing),
                row(Check::Passing),
                row(Check::Skipped),
            ],
        };
        assert_eq!(detail.check_summary(), "1 failing, 2 passing, 1 skipped");
        assert_eq!(PullDetail::default().check_summary(), "");
    }

    #[test]
    fn only_github_pull_requests_ask_and_the_badge_names_a_host_other_than_github_com() {
        assert!(applies("github", "pr") && !applies("github", "issue") && !applies("exec", "pr"));
        assert_eq!(source_label("github", "github.com"), "GitHub");
        assert_eq!(
            source_label("github", "ghe.acme.io"),
            "GitHub · ghe.acme.io"
        );
        assert_eq!(source_label("exec", "work/feed"), "Command");
    }
}
