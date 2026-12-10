---
name: docs-style
description: The style guide for ktrlr's docs on ktrlr.app (site/ and docs/): voice, Hayden's writing rules, words to avoid, the shape of each page type (feature page, tutorial, concept, reference), UI and code formatting, and screenshots. Use before you write or edit any page under site/docs or docs/, a README section, or text that ends up on the site.
---

# ktrlr docs style

The site documents every feature, one page per feature area (`site/features.yml` maps each feature to its page). Readers arrive with a task in mind ("comment on an image", "add a machine"), or they are agents reading the Markdown copy. Write for both: short, exact, every command runnable.

The research behind these rules, with sources, is `.hive/research/2026-12-09-docs-research.md`. `references/page-types.md` has a template per page type. `references/examples.md` shows before and after rewrites.

## Voice: Simplified Technical English

Write in ASD-STE100 Simplified Technical English (asd-ste100.org). Hayden found the first pages too wordy: a page says what to do and stops.

- Use common words from the STE approved vocabulary. Product names, UI labels, commands, flags, paths and identifiers stay as they are.
- One word for one meaning. Do not change words for style ("open" stays "open", not "launch" on the next line).
- Active voice and present tense: "ktrlr opens the document", not "the document will be opened".
- A procedure sentence has 20 words or fewer. A description sentence has 25 words or fewer. `docs-verify`'s lint fails a longer one.
- One instruction per sentence and per step.
- No idioms, metaphors or hedges ("pretty much", "under the hood", "should probably", "in most cases").
- Second person ("you"). Say what a thing does, never how good it is. No praise, no hype, no suspense.
- No em or en dashes. Use a hyphen, or `--` for a dash-like break. No emojis.
- Do not use: delve, seamless(ly), powerful, robust, crucial, paramount, truly, essentially, leverage, utilize, simply, just, easy, easily, effortless, blazing, navigate, landscape, tapestry, testament, beacon, furthermore, moreover, ultimately, in conclusion.
- Do not start a paragraph with a transition word ("However", "Additionally", "Firstly").
- Use the app's own nouns, as the UI shows them: session, chat, agent workspace, machine, Drive, project, inbox, workflow, plugin, mod, layout, memory, task, epic. `concepts/glossary.md` is the list.
- Name the machine when a reader could guess wrong about where a thing runs.

## Keep it short

- Lead with the task. No intro paragraph, no recap, no "why it matters" section.
- Prefer steps, tables and code blocks to paragraphs. A paragraph has three sentences or fewer.
- Do not explain what a screenshot already shows, or repeat what a linked page says.
- A concept page can explain why, in short sections. A feature page explains only what a reader needs to do the task.
- When you rewrite a page, aim for about half the words of the old one.

## Formatting

- Headings: sentence case. A task heading starts with a verb ("Comment on an image"). A concept heading is a noun ("Scopes"). One `#` per page; do not skip levels; no links in headings.
- Steps: an intro sentence, then a numbered list with one action per step. Where before what ("In the Drive reader, select text"), goal before action ("To keep a comment, press <kbd>Cmd</kbd>+<kbd>Enter</kbd>"). "Optional:" starts an optional step.
- UI labels in bold, as written in the UI, without the element type: "Click **Send**", not "click the Send button". Menus: **Settings > Machines**. Keys: `<kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd>`, with the Linux key after it when it differs.
- Code font for commands, flags, file names, paths, op names, config keys and values. A command block uses `sh` and holds only what to type, no `$` prompt, no output. Show output in a separate `text` block when it helps.
- Every command block runs as written. No `...` placeholders in a copyable block; use a named placeholder in angle brackets (`<session>`) and say what goes there in the sentence before.
- Link text says where it goes ("see [Machines](machines.md)"), never "here". Link to other pages by relative `.md` path; `sync.mts` and Zensical resolve them.
- Admonitions (`!!! note`, `!!! warning`) only for things a reader would otherwise get wrong, at most two per page.
- Do not hard-wrap prose. One paragraph or list item per line.

## Page shape

Every page starts with front matter (`title`, `description`: one sentence, used in search and `llms.txt`), then:

1. `# Title`, then one sentence: what this is for.
2. A screenshot or clip of the feature in use, with alt text that says what it shows (`docs-screenshots` skill).
3. The body for the page type (`references/page-types.md`). For a feature page: "Turn it on" if a feature flag gates it, then one `##` per task, then "From an agent or the CLI", then "Settings and files".
4. "Related" at the end: two to five links to neighbouring pages.

## Diagrams

Every diagram is a mermaid diagram (a ```` ```mermaid ```` fence; `site/zensical.toml` turns it on) or a component the site renders. No ASCII art: no box drawings, arrows or slash and pipe pictures in a `text` block. A file tree or command output can stay a plain `text` block, because it is not a diagram. Keep a diagram to about ten nodes, label edges with verbs, and check it in the dark and the light theme.

## Facts

- Check every claim against the code or a real run before you write it (`docs-verify` skill). Wrong docs are worse than missing docs.
- The source of truth for behaviour is the code, then `defaults/AGENTS.md`, then the changelog. When they disagree, the code wins and the others get fixed or flagged.
- Do not document what is not shipped. "[UI coming]" and "[CLI only]" features say so on the page.
- Platform differences: say which platform, once, where it matters ("On macOS ... On Linux ...").
- No real hosts, user names, paths, repos or people in examples or images. Use `acme/api`, `acme/web`, the machine `box`, the user `demo`.
