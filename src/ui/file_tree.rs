//! The file trees' rows and icons, one look for every tree (Drive's and the diff
//! pane's). The icons are Material Icon Theme 5.40.0 (MIT,
//! `assets/material-icons`), picked and mapped as Hive Drive picks them
//! (`cmd/desktop/frontend/src/components/drive/driveIcon.ts` in colonyops/hive).
//! Only the icons Drive's usual files and folders map to are shipped; anything
//! else takes the plain file or folder icon.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::icons::{Icon, icon};
use super::sidebar_icons;
use crate::settings::{color as c, z};

/// The height of a tree row.
pub const ROW_HEIGHT: f32 = 30.0;

/// A tree row: the depth's indent, a fold chevron, the icon (`row_icon`, or a state mark of the
/// same size) and the label, which truncates. `fold` is the folder's open state; a file (`None`)
/// keeps the chevron's place, so its icon lines up under its folder's. Callers add the row's id,
/// hover, selection and trailing parts.
pub fn row(depth: usize, fold: Option<bool>, row_icon: impl IntoElement, label: impl IntoElement) -> Div {
    let chevron = div().flex_none().w(z(sidebar_icons::CHEVRON)).when_some(fold, |d, open| d.child(icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, sidebar_icons::CHEVRON, c("dim"))));
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(z(6.0))
        .h(z(ROW_HEIGHT))
        .pl(z(10.0 + 16.0 * depth as f32))
        .pr(z(10.0))
        .text_size(z(12.5))
        .text_color(c("foreground"))
        .child(chevron)
        .child(row_icon)
        .child(div().flex_1().min_w_0().truncate().child(label))
}

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_bytes!(concat!("../../assets/material-icons/", $name, ".svg")) as &[u8])),*]
    };
}

const ICONS: &[(&str, &[u8])] = icons![
    "file", "folder", "folder-open", "markdown", "json", "rust", "toml", "typescript", "react_ts", "javascript", "python", "go", "console", "yaml",
    "html", "css", "image", "svg", "document", "lock", "database", "docker", "makefile", "nodejs", "readme", "folder-tasks", "folder-tasks-open",
    "folder-docs", "folder-docs-open", "folder-theme", "folder-theme-open", "folder-images", "folder-images-open", "folder-src", "folder-src-open",
    "folder-test", "folder-test-open", "folder-scripts", "folder-scripts-open", "folder-config", "folder-config-open", "folder-resource",
    "folder-resource-open",
];

// One image per icon for the whole app, so GPUI rasterizes each once.
static IMAGES: LazyLock<HashMap<&'static str, Arc<Image>>> =
    LazyLock::new(|| ICONS.iter().map(|(name, bytes)| (*name, Arc::new(Image::from_bytes(ImageFormat::Svg, bytes.to_vec())))).collect());

/// The icon for a file name: by whole name first, then by its suffixes, longest first.
pub fn for_file(name: &str) -> &'static str {
    let lower = name.to_lowercase();
    let by_name = match lower.as_str() {
        "dockerfile" => Some("docker"),
        "makefile" => Some("makefile"),
        "package.json" => Some("nodejs"),
        "readme.md" => Some("readme"),
        _ => None,
    };
    by_name.or_else(|| suffixes(&lower).find_map(by_extension)).unwrap_or("file")
}

fn suffixes(name: &str) -> impl Iterator<Item = &str> {
    name.match_indices('.').map(move |(i, _)| &name[i + 1..])
}

fn by_extension(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "md" | "markdown" => "markdown",
        "json" | "jsonc" => "json",
        "rs" => "rust",
        "toml" => "toml",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "react_ts",
        "js" | "mjs" | "cjs" => "javascript",
        "py" => "python",
        "go" => "go",
        "sh" | "bash" | "zsh" | "fish" => "console",
        "yaml" | "yml" => "yaml",
        "html" | "htm" => "html",
        "css" => "css",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" => "image",
        "svg" => "svg",
        "txt" | "log" => "document",
        "lock" => "lock",
        "sql" | "db" | "sqlite" => "database",
        "dockerfile" => "docker",
        _ => return None,
    })
}

/// The icon for a folder, open or folded. The folders Drive's skills write most borrow the icon
/// of what the theme knows them as, as Hive does (plans as tasks, research as docs).
pub fn for_folder(name: &str, open: bool) -> &'static str {
    let base = match name.to_lowercase().as_str() {
        "tasks" | "plans" | "todos" => "folder-tasks",
        "docs" | "notes" | "research" | "references" => "folder-docs",
        "design" | "design-docs" | "designs" => "folder-theme",
        "images" | "screenshots" => "folder-images",
        "src" => "folder-src",
        "test" | "tests" => "folder-test",
        "scripts" => "folder-scripts",
        "config" => "folder-config",
        "assets" | "reports" => "folder-resource",
        _ => "folder",
    };
    if !open {
        return base;
    }
    ICONS.iter().map(|(n, _)| *n).find(|n| n.strip_suffix("-open") == Some(base)).unwrap_or(base)
}

/// A row's file or folder icon, at the sidebar's row icon size.
pub fn row_icon(name: &str) -> Img {
    image(name, z(sidebar_icons::ROW_ICON))
}

pub fn image(name: &str, size: Pixels) -> Img {
    let image = IMAGES.get(name).or_else(|| IMAGES.get("file")).expect("the file icon is shipped").clone();
    img(image).size(size).flex_none()
}

#[cfg(test)]
mod tests {
    use super::{ICONS, for_file, for_folder};

    #[test]
    fn names_map_as_hive_maps_them() {
        assert_eq!(for_file("plan.md"), "markdown");
        assert_eq!(for_file("README.md"), "readme");
        assert_eq!(for_file("Dockerfile"), "docker");
        assert_eq!(for_file("site.toml"), "toml");
        assert_eq!(for_file("a.d.ts"), "typescript");
        assert_eq!(for_file("shot.PNG"), "image");
        assert_eq!(for_file("notes"), "file");
        assert_eq!(for_folder("plans", false), "folder-tasks");
        assert_eq!(for_folder("research", true), "folder-docs-open");
        assert_eq!(for_folder("misc", true), "folder-open");
    }

    #[test]
    fn every_mapped_icon_is_shipped() {
        let shipped: Vec<&str> = ICONS.iter().map(|(n, _)| *n).collect();
        let names = ["a.md", "a.json", "a.rs", "a.toml", "a.ts", "a.tsx", "a.js", "a.py", "a.go", "a.sh", "a.yml", "a.html", "a.css", "a.png", "a.svg", "a.txt", "a.lock", "a.sql", "Dockerfile", "Makefile", "package.json", "readme.md", "x"];
        for name in names {
            assert!(shipped.contains(&for_file(name)), "{name}");
        }
        for folder in ["tasks", "docs", "design", "images", "src", "tests", "scripts", "config", "assets", "other"] {
            assert!(shipped.contains(&for_folder(folder, false)) && shipped.contains(&for_folder(folder, true)), "{folder}");
        }
    }
}
