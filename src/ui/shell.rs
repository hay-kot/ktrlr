//! The window's shell, one spec for every page (t-ax8lu2ht): the page bar and
//! every bar right under it (the sidebar's scope row, a pane's tab bar, the
//! Tasks toolbar, Drive's top bar) are `BAR` tall, so their bottom lines meet
//! across the sidebar divider. Page tabs and pane tabs share one tab: `TAB`
//! tall, `TAB_RADIUS` round, the `tab_selected` fill when selected and
//! `tab_hover` under the pointer. Mods read the same numbers from `shell()`,
//! and a test holds the shipped layouts to `BAR`.

/// The page bar, and every bar under it that starts a column.
pub const BAR: f32 = 40.0;
pub const TAB: f32 = 28.0;
pub const TAB_RADIUS: f32 = 8.0;

/// What `shell()` gives a mod.
pub fn spec() -> serde_json::Value {
    serde_json::json!({ "bar": BAR, "tab": { "height": TAB, "radius": TAB_RADIUS } })
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::BAR;

    /// Every block of a shipped page layout that is a bar of the shell: the top bar, a sidebar's scope row and a column's tab bar.
    fn bars(node: &Value, out: &mut Vec<(String, f64)>) {
        let id = node.get("id").and_then(Value::as_str).unwrap_or_default();
        if matches!(id, "topbar" | "scope" | "tabs")
            && let Some(px) = node.pointer("/size/px").and_then(Value::as_f64)
        {
            out.push((id.to_owned(), px));
        }
        for child in node.get("children").and_then(Value::as_array).into_iter().flatten() {
            bars(child, out);
        }
    }

    #[test]
    fn shipped_page_layouts_use_the_shell_bar() {
        let pages = [
            ("code", include_str!("../../defaults/layouts/code.json")),
            ("tasks", include_str!("../../defaults/layouts/tasks.json")),
            ("drive", include_str!("../../defaults/layouts/drive.json")),
            ("runs", include_str!("../../defaults/layouts/runs.json")),
            ("inbox", include_str!("../../defaults/layouts/inbox.json")),
        ];
        for (name, text) in pages {
            let mut found = Vec::new();
            bars(&serde_json::from_str(text).unwrap(), &mut found);
            assert!(found.iter().any(|(id, _)| id == "topbar"), "{name} has no topbar");
            for (id, px) in found {
                assert_eq!(px as f32, BAR, "{name}.json {id} is {px}px, not ui::shell::BAR");
            }
        }
    }
}
