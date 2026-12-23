//! The made-up files of the demo's computers. A folder exists when a file is under it. Paths are relative to the home folder.

use std::collections::BTreeSet;

pub(super) const FILES: &[(&str, &str)] = &[
    ("agents/notes/ideas.md", "# Ideas\n\n- A week of dinners from what is in the fridge\n- Soup night every Thursday"),
    ("code/recipes/README.md", "# Recipes\n\nA small app that keeps the recipes you cook.\nRun the tests with: bun test"),
    ("code/recipes/package.json", "{\n  \"name\": \"recipes\",\n  \"scripts\": { \"test\": \"bun test\" }\n}"),
    ("code/recipes/src/import/parse.ts", "export function parseRecipe(html: string) {\n  return toRecipe(findRecipeData(html))\n}"),
    ("code/recipes/src/units/convert.ts", "export function scale(amount: number, by: number) {\n  return amount * by\n}"),
    ("code/website/README.md", "# Website\n\nThe public pages of the recipe app."),
    ("code/website/package.json", "{\n  \"name\": \"website\",\n  \"scripts\": { \"build\": \"astro build\" }\n}"),
    ("code/website/src/pages/pricing.astro", "---\nconst plans = ['Home', 'Family', 'Kitchen']\n---\n<h1>Pricing</h1>"),
    ("code/website/src/styles/theme.css", ":root {\n  color-scheme: light dark;\n}"),
];

/// `path` under `folder`, where the empty folder is home.
fn under<'a>(path: &'a str, folder: &str) -> Option<&'a str> {
    if folder.is_empty() { Some(path) } else { path.strip_prefix(folder)?.strip_prefix('/') }
}

pub(super) fn is_folder(folder: &str) -> bool {
    folder.is_empty() || FILES.iter().any(|(path, _)| under(path, folder).is_some())
}

pub(super) fn contents(path: &str) -> Option<&'static str> {
    FILES.iter().find(|(held, _)| *held == path).map(|(_, contents)| *contents)
}

/// The names in `folder`, a folder's ending in `/`.
pub(super) fn list(folder: &str) -> Vec<String> {
    let names: BTreeSet<String> = FILES.iter().filter_map(|(path, _)| under(path, folder)).map(|rest| rest.split_once('/').map_or_else(|| rest.to_owned(), |(name, _)| format!("{name}/"))).collect();
    names.into_iter().collect()
}

/// The folder or file that `typed` names from `folder`. None for a path outside the home folder.
pub(super) fn resolve(folder: &str, typed: &str, home: &str) -> Option<String> {
    let (start, rest) = if typed.is_empty() || typed == "~" {
        ("", "")
    } else if let Some(rest) = typed.strip_prefix("~/") {
        ("", rest)
    } else if typed.starts_with('/') {
        ("", typed.strip_prefix(home).filter(|rest| rest.is_empty() || rest.starts_with('/'))?)
    } else {
        (folder, typed)
    };
    let mut parts: Vec<&str> = start.split('/').filter(|part| !part.is_empty()).collect();
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            name => parts.push(name),
        }
    }
    Some(parts.join("/"))
}
