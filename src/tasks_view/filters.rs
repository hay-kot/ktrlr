//! The tasks view's fields for the shared filter (`ui::filter`): what each
//! can be narrowed by, how many tasks have each value, and which values the
//! query already checks.

use std::collections::BTreeMap;

use gpui::SharedString;
use serde_json::Value;

use super::query::{Field, Query};
use super::{STATUS_LABELS, machine_label, text};
use crate::daemon::{LOCAL_MACHINE, machine_of};
use crate::ui::{FilterField, FilterValue, Icon};

fn status_icon(status: &str) -> Icon {
    match status {
        "in_progress" => Icon::StatusInProgress,
        "done" => Icon::StatusDone,
        "cancelled" => Icon::StatusCancelled,
        _ => Icon::StatusOpen,
    }
}

fn tags(item: &Value) -> impl Iterator<Item = &str> {
    item["tags"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

/// Values a query checks that no task has still show, with a count of zero,
/// so the chip and the menu agree with the text.
fn listed(counts: BTreeMap<String, usize>, query: &Query, field: Field) -> Vec<FilterValue> {
    let mut counts = counts;
    for typed in query.listed(field) {
        if !counts.keys().any(|k| k.eq_ignore_ascii_case(&typed)) {
            counts.insert(typed, 0);
        }
    }
    counts
        .into_iter()
        .map(|(name, count)| FilterValue {
            checked: query.has(field, &name),
            value: SharedString::from(name.clone()),
            label: name.into(),
            icon: None,
            count,
        })
        .collect()
}

/// The machines the Filter menu lists, this computer first. Machines the query names that nobody has still show, with a count of zero.
fn machine_values(
    items: &BTreeMap<String, Value>,
    linked: &[String],
    query: &Query,
) -> Vec<FilterValue> {
    let mut names: Vec<String> = vec![LOCAL_MACHINE.to_owned()];
    let mut others: Vec<String> = linked
        .iter()
        .cloned()
        .chain(items.values().map(|i| machine_of(i).to_owned()))
        .chain(query.machine.iter().cloned())
        .filter(|m| !m.eq_ignore_ascii_case(LOCAL_MACHINE))
        .collect();
    others.sort_by_key(|m| m.to_lowercase());
    others.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    names.extend(others);
    names
        .into_iter()
        .map(|name| FilterValue {
            checked: query.has(Field::Machine, &name),
            count: items
                .values()
                .filter(|i| machine_of(i).eq_ignore_ascii_case(&name))
                .count(),
            label: machine_label(&name).to_owned().into(),
            icon: None,
            value: name.into(),
        })
        .collect()
}

/// `linked` names the other machines the daemon links to. The Machine field shows only when there is one: with one machine it can never narrow anything.
pub(super) fn fields(
    items: &BTreeMap<String, Value>,
    linked: &[String],
    query: &Query,
) -> Vec<FilterField> {
    let count = |matches: &dyn Fn(&Value) -> bool| items.values().filter(|i| matches(i)).count();
    let fixed =
        |field: Field, value: &str, label: &str, icon: Option<Icon>, count: usize| FilterValue {
            value: value.to_owned().into(),
            label: label.to_owned().into(),
            icon,
            count,
            checked: query.has(field, value),
        };
    let field = |kind: Field, label: &str, icon: Icon, values: Vec<FilterValue>| FilterField {
        key: kind.key().into(),
        label: label.to_owned().into(),
        icon,
        values,
    };
    let mut repos = BTreeMap::new();
    let mut tag_counts = BTreeMap::new();
    for item in items.values() {
        if !text(item, "repo").is_empty() {
            *repos.entry(text(item, "repo").to_owned()).or_insert(0) += 1;
        }
        for tag in tags(item) {
            *tag_counts.entry(tag.to_owned()).or_insert(0) += 1;
        }
    }
    let many_machines =
        !linked.is_empty() || items.values().any(|i| machine_of(i) != LOCAL_MACHINE);
    let mut fields = vec![
        field(
            Field::Status,
            "Status",
            Icon::StatusInProgress,
            STATUS_LABELS
                .iter()
                .map(|(s, l)| {
                    fixed(
                        Field::Status,
                        s,
                        l,
                        Some(status_icon(s)),
                        count(&|i| text(i, "status") == *s),
                    )
                })
                .collect(),
        ),
        field(
            Field::Type,
            "Type",
            Icon::Layers,
            vec![
                fixed(
                    Field::Type,
                    "epic",
                    "Epic",
                    None,
                    count(&|i| text(i, "type") == "epic"),
                ),
                fixed(
                    Field::Type,
                    "task",
                    "Task",
                    None,
                    count(&|i| text(i, "type") == "task"),
                ),
            ],
        ),
        field(
            Field::Assignee,
            "Assignee",
            Icon::Terminal,
            vec![
                fixed(
                    Field::Assignee,
                    "assigned",
                    "Assigned to a session",
                    None,
                    count(&|i| !text(i, "session_id").is_empty()),
                ),
                fixed(
                    Field::Assignee,
                    "unassigned",
                    "Unassigned",
                    None,
                    count(&|i| text(i, "session_id").is_empty()),
                ),
            ],
        ),
        field(
            Field::Blocked,
            "Blocked",
            Icon::Ban,
            vec![
                fixed(
                    Field::Blocked,
                    "yes",
                    "Blocked",
                    None,
                    count(&|i| i["blocked"] == true),
                ),
                fixed(
                    Field::Blocked,
                    "no",
                    "Not blocked",
                    None,
                    count(&|i| i["blocked"] != true),
                ),
            ],
        ),
        field(
            Field::Archived,
            "Archived",
            Icon::Folder,
            vec![fixed(
                Field::Archived,
                "yes",
                "Show archived",
                None,
                count(&super::query::is_archived),
            )],
        ),
        field(
            Field::Repo,
            "Repository",
            Icon::GitBranch,
            listed(repos, query, Field::Repo),
        ),
        field(
            Field::Tag,
            "Tag",
            Icon::Tag,
            listed(tag_counts, query, Field::Tag),
        ),
    ];
    if many_machines {
        let at = fields
            .iter()
            .position(|f| f.key == Field::Tag.key())
            .unwrap_or(fields.len());
        fields.insert(
            at,
            field(
                Field::Machine,
                "Machine",
                Icon::Terminal,
                machine_values(items, linked, query),
            ),
        );
    }
    fields
}

#[cfg(test)]
mod tests {
    use super::fields;
    use crate::tasks_view::query::parse;
    use crate::ui::filter::harness::{below_button, host};
    use gpui::TestAppContext;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    /// A few hundred tasks over 150 repos and 60 tags.
    pub(crate) fn fixture() -> BTreeMap<String, Value> {
        (0..400)
            .map(|i| {
                let id = format!("hc-{i:04}");
                let status = ["open", "in_progress", "done", "cancelled"][i % 4];
                let item = json!({"id": id, "title": format!("Task {i}"), "status": status, "type": "task", "repo": format!("org/repo-{:03}", i % 150), "tags": [format!("tag-{:02}", i % 60), format!("tag-{:02}", (i * 7) % 60)], "session_id": if i % 5 == 0 { "s1" } else { "" }, "blocked": i % 9 == 0});
                (id, item)
            })
            .collect()
    }

    #[test]
    fn fields_count_every_task_and_check_what_the_query_names() {
        let items = fixture();
        let built = fields(
            &items,
            &[],
            &parse("repo:org/repo-007,org/ghost status:done tag:ghost"),
        );
        let by = |key: &str| built.iter().find(|f| f.key == key).unwrap();
        assert_eq!(
            by("repo").values.len(),
            151,
            "150 repos plus the typed one nobody has"
        );
        assert_eq!(by("tag").values.iter().filter(|v| v.count == 0).count(), 1);
        assert!(
            by("repo")
                .values
                .iter()
                .any(|v| v.value == "org/repo-007" && v.checked)
        );
        assert_eq!(
            by("status")
                .values
                .iter()
                .find(|v| v.value == "done")
                .map(|v| (v.count, v.checked)),
            Some((100, true))
        );
        assert_eq!(
            by("blocked").values.iter().map(|v| v.count).sum::<usize>(),
            400
        );
        assert!(
            by("tag")
                .values
                .iter()
                .any(|v| v.value == "ghost" && v.checked && v.count == 0)
        );
    }

    #[test]
    fn the_machine_field_lists_the_machines_with_this_computer_first() {
        let mut items = fixture();
        assert!(
            fields(&items, &[], &parse(""))
                .iter()
                .all(|f| f.key != "machine"),
            "one machine: nothing to filter by"
        );
        let remote = |id: &str, machine: &str| {
            (
                id.to_owned(),
                json!({"id": id, "machine": machine, "status": "open", "type": "task", "title": "x"}),
            )
        };
        items.extend([
            remote("box/t-1", "box"),
            remote("box/t-2", "box"),
            remote("pi/t-1", "pi"),
        ]);
        let built = fields(&items, &["vps".to_owned()], &parse("machine:box,ghost"));
        let machine = built
            .iter()
            .find(|f| f.key == "machine")
            .expect("remote tasks make the field show");
        let row = |v: &crate::ui::FilterValue| {
            (v.value.to_string(), v.label.to_string(), v.count, v.checked)
        };
        assert_eq!(
            machine.values.iter().map(row).collect::<Vec<_>>(),
            [
                ("local".into(), "This computer".into(), 400, false),
                ("box".into(), "box".into(), 2, true),
                ("ghost".into(), "ghost".into(), 0, true),
                ("pi".into(), "pi".into(), 1, false),
                ("vps".into(), "vps".into(), 0, false),
            ]
        );
        let only_linked = fields(&fixture(), &["box".to_owned()], &parse(""));
        assert!(
            only_linked.iter().any(|f| f.key == "machine"),
            "a linked machine shows the field before it has tasks"
        );
    }

    #[gpui::test]
    fn the_repository_level_lays_out_only_the_rows_in_view(cx: &mut TestAppContext) {
        let items = fixture();
        let (menu, _events, cx) = host(cx, fields(&items, &[], &parse("")));
        cx.update(|window, app| {
            menu.update(app, |m, cx| {
                m.open(below_button(), Some("repo"), window, cx)
            })
        });
        cx.run_until_parked();
        assert_eq!(cx.read(|cx| menu.read(cx).row_labels(cx).len()), 150);
        assert!(cx.debug_bounds("test-filter-row-0").is_some());
        assert!(
            cx.debug_bounds("test-filter-row-100").is_none(),
            "rows far down are not laid out"
        );
        cx.simulate_input("repo-042");
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| menu.read(cx).row_labels(cx))
                .first()
                .map(String::as_str),
            Some("org/repo-042"),
            "the search narrows to the right repository"
        );
    }
}
