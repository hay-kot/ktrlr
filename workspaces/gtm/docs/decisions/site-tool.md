# Site tool

Status: decided by Hayden, 2026-12-05. Tool: Zensical.

## Decision

The site is built with Zensical. The landing page is a custom Zensical template with its own CSS, so it can carry the look in `../site-design.md`. The docs pages use Zensical's theme, restyled with the same colors and fonts.

The proposal was a hand-written HTML landing page plus mdBook. Hayden chose Zensical: one tool for both parts, Material-quality docs and good search, at the cost of a beta tool and a Python toolchain.

## What we needed

- Markdown that people and agents both edit, ideally the same files as `README.md` and `docs/`, with no extra front matter.
- A landing page that carries the message, not a docs index.
- A light toolchain. We already have Rust and bun, and every install must pass the 3-day minimum release age.
- Search, theming that can match ktrlr's look, a maintainer we can count on, and GitHub Pages.

## The candidates

Facts checked against GitHub, PyPI and each project's docs on 2026-12-05.

| | Zensical | mdBook | Astro Starlight | Plain HTML |
| --- | --- | --- | --- | --- |
| Latest | 0.1.5, 2026-12-02 | 0.5.4, 2026-07-06 | 0.43.2, 2026-11-26 | n/a |
| Stage | Beta since 2026-11-05; stable planned in about 3 months | Stable | Pre-1.0, a breaking minor every 1-2 months | n/a |
| Maintainer | Zensical (the Material for MkDocs team), now a company with a paid tier | Rust project dev-tools team, 4 people | Astro org, now part of Cloudflare | us |
| Runtime | Python 3.11+, wheels with a Rust core, PyPI only | One Rust binary | Node 22+; Bun "with rough edges" | none |
| Markdown | Plain; title from the first heading | Plain, plus a `SUMMARY.md` table of contents | Needs `title` front matter on every page | n/a |
| Landing page | A custom MiniJinja template chosen per page | None | `splash` template, or custom `.astro` pages | the whole point |
| Search | Own client-side engine | elasticlunr, client-side | Pagefind | none |
| Theming | CSS, block and partial overrides | CSS, Handlebars overrides that do not get upstream fixes | Replace any component, plus CSS | total |
| Pages deploy | Workflow from `zensical new` | CI recipe in its docs | Official `withastro/action` | upload the folder |

## Why Zensical

- Plain Markdown with the title from the first heading, so `README.md` and `docs/` go in as they are.
- One tool for the landing page and the docs. The landing page is a custom template, which gives full control of its markup.
- The best search and docs navigation of the options, with no work from us.
- The Material for MkDocs team maintains it, and Material is the most used docs theme in this space.

## Costs we accept

- **Beta.** Zensical plans to leave beta around February 2027. Template block and partial names may change between versions, so the landing page uses its own full template and extends `main.html` only where it must.
- **Python.** uv runs it. We pin the exact version in `site/pyproject.toml` and the lock file, and CI installs from the lock. Zensical's own workflow runs an unpinned `pip install`, which would skip the 3-day rule; we do not use it as is.
- **Release pace.** About two releases a week. With the 3-day rule we often run one version behind. That is fine. We upgrade on purpose, not on every build.
- **The dev server** is a preview server, not for production. We only use it locally.
- **No MkDocs plugin API yet.** We use only the built-in features.

## Rejected

- **HTML plus mdBook.** The lightest and most stable option, but two systems to style, a plainer docs look and a hand-kept `SUMMARY.md`.
- **Starlight.** The Node tree, bun's rough edges, required front matter and frequent breaking changes.
- **Plain HTML for everything.** No search, and docs in a format worse than Markdown.

## How the docs get in

A small script copies `README.md`, `docs/*.md` and `defaults/AGENTS.md` into `site/docs/` before a build and fixes the relative links. The repo files stay the single source. In `site/`, edit only the landing page, the theme overrides, the config and the docs index.
