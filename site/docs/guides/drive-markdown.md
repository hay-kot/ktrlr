---
title: Markdown in Drive
description: "What the Drive reader draws from Markdown: front matter, mermaid, links, charts, ktrlr's fences and glossaries."
---

# Markdown in Drive

The Drive reader draws GitHub-flavored Markdown plus fences of ktrlr's own: charts, file trees, call paths, PR cards and glossaries.

![A bar chart drawn from a ktrlr-chart fence in the Drive reader: 429 answers on /v1/orders per deploy, the fixed window against the token bucket, with an alert threshold line, a legend and a Table button.](../assets/shots/shot-drive-markdown-chart.webp)

Every fence also draws in the Conversation View, task descriptions and comments, reviews and inbox items. Elsewhere a fence shows as plain YAML. The [fence gallery](../docs/fences-demo.md) shows every fence with its source.

## Front matter

A YAML block at the top of a document shows as a **Properties** table. Its `title` becomes the document's heading:

```markdown
---
title: Rate limit bursts
status: draft
owner: demo
---
```

## Plain Markdown

The reader draws:

- headings, lists, task lists (`- [ ]`, `- [x]`), tables, strikethrough and footnotes,
- block quotes and GitHub alerts: `> [!NOTE]`, `> [!TIP]`, `> [!IMPORTANT]`, `> [!WARNING]` and `> [!CAUTION]`,
- `<details>` blocks, closed until you click their summary (`<details open>` starts open),
- images by a path relative to the document, read from the document's machine,
- fenced code with syntax colors, a **Copy** button and a **Wrap** button for long lines.

## Links and wikilinks

Relative links and wikilinks open the document in the same reader. A wikilink uses a document's name or its path in the project, with optional text after a `|`:

```markdown
See [[rate-limit-bursts]], [[plans/rate-limit-bursts]] or [[rate-limit-bursts|the plan]].
```

A link to no document shows muted with a wavy underline.

From a session or chat, click a `.hive/` link or a wikilink to open it beside the source. Drive picks the session's repository or workspace project and selects the document in the tree. A path such as `box/drive/shared/plans/rate-limit-bursts.md` names the project directly.

To check where a link points, use `ktrl drive resolve`:

```sh
ktrl drive resolve --project local/drive/acme/api --from research/limiter-options.md --name rate-limit-bursts
```

## Mermaid diagrams

A `mermaid` fence draws as a diagram card. The controls at its top right zoom from 25% to 400%. Drag to pan. The full screen control opens an overlay, and <kbd>Esc</kbd> closes it. A fence that Mermaid cannot read shows the error in red.

![A mermaid flowchart open full screen from the Drive reader: Client, Edge proxy, a Token bucket decision, then Orders service or 429 + Retry-After, with zoom controls at the top right.](../assets/shots/shot-drive-markdown-mermaid.webp)

````markdown
```mermaid
graph LR
  client[Client] --> edge[Edge proxy]
  edge --> limiter{Token bucket}
  limiter -->|token left| orders[Orders service]
  limiter -->|empty| reject[429 + Retry-After]
```
````

## Charts

A `ktrlr-chart` fence draws a chart from data in the fence. ktrlr runs no query. `title` is required. Pick a `kind`:

| `kind` | Use it for | Keys |
| --- | --- | --- |
| `timeseries` (default) | Values over time | `start` and `step` in unix seconds, or `times`; `fill: area` |
| `bar` | Amounts per category | `categories`; `orientation: horizontal`; `layout: stacked` |
| `line` | A trend over steps that are not times, such as releases | `categories`; `fill: area` |
| `histogram` | One measure counted into bins | `edges`, one more than the values |
| `stat` | A few headline numbers, one tile each with a sparkline | A `unit` per series |

Every kind takes `series` (each a `name` and `values`, with `null` for a gap). `unit` is optional: `ms`, `s`, `bytes`, `percent` or any text such as `req/min`. `as_of` and `links` (buttons that open the source) are optional too. Timeseries, line and bar charts take up to 4 `thresholds`. The screenshot above shows this fence:

````markdown
```ktrlr-chart
title: 429 answers on /v1/orders
kind: bar
unit: req/min
categories: [Deploy 41, Deploy 42, Deploy 43]
series:
  - name: fixed window
    values: [1840, 2210, 1975]
  - name: token bucket (staging)
    values: [96, 120, 88]
thresholds:
  - value: 200
    label: alert
```
````

In a chart:

- Hover to see every series' value.
- Click a legend entry to hide or show its series. <kbd>Alt</kbd>-click shows only that one.
- Click the chart, then press <kbd>Left</kbd>, <kbd>Right</kbd>, <kbd>Home</kbd> or <kbd>End</kbd> to move through the values.
- Click **Table** to see a table of the values.
- On a time series, drag across the plot to zoom and <kbd>Shift</kbd>+scroll to pan. Double-click or press <kbd>Esc</kbd> to reset.

A bad fence shows its error above the source. The full key list and limits are in the [app guide](../docs/guide.md).

## File trees, call paths and PR cards

| Fence | Draws | Main keys |
| --- | --- | --- |
| `ktrlr-tree` | A folding tree of files with a status and a note each | `root`, `files` (`path`, `status`: `added`, `modified`, `deleted`, `renamed` with `from`, `note`) |
| `ktrlr-calls` | A call path through the code | `name`, `at` (`file:line`), nested `calls`, `focus: true` on the call that matters, `note` |
| `ktrlr-forge` | Cards for pull requests and issues | `items` with `kind` (`pr` or `issue`), `ref` (`owner/repo#n`), `title`, `state`; optional `checks`, `labels`, `url` |

````markdown
```ktrlr-tree
root: crates/api/src
files:
  - path: limits.rs
    status: modified
    note: TokenBucket behind the limits.token_bucket flag
  - path: limits_test.rs
    status: added
```
````

## Glossary

A `glossary` fence defines words that a document uses in a specific sense. It draws as a definition list. The first use of each term in a section gets a dotted underline that shows the definition on hover.

````markdown
```glossary
- term: retry storm
  def: Many clients retrying at once after a deploy or an outage.
  aliases: [storm]
```
````

Each entry needs `term` and `def`. The first sentence of `def` is the short form. `aliases`, `avoid`, `code` and `see` are optional. A fence with the body `use: auto` draws "Terms in this document". `use: [retry storm]` lists only those terms.

A project keeps a glossary for all its documents in `glossary.md` or in Markdown files under `glossary/`. A machine's `shared/glossary.md` holds terms for every project on that machine. The narrowest definition wins: the document, then the project, then shared.

To look terms up for a document:

```sh
ktrl glossary match --project local/drive/acme/api --doc plans/rate-limit-bursts.md
```

## Text size

**Settings > Drive** sets the reader's text size, line spacing, paragraph spacing and line width. These are `drive.reader` in `settings.json`:

```json
{ "drive": { "reader": { "text_size": 15, "line_spacing": 1.6, "paragraph_spacing": 0.75, "width": 680 } } }
```

| Key | What it sets | Range |
| --- | --- | --- |
| `text_size` | Body text in points; headings and code follow it | 10 to 24 |
| `line_spacing` | Line height, as a multiple of the text size | 1 to 2.4 |
| `paragraph_spacing` | Space under a paragraph, list or code block | 0 to 2 |
| `width` | The widest a line gets | 400 to 1600 |

**Settings > Look > Markdown text size** sets the text size of every view that draws Markdown, Drive's included.

## Related

- [Drive](drive.md)
- [Comment and annotate](annotate.md)
- [Fence gallery](../docs/fences-demo.md): every fence with its source
- [Use ktrlr from an agent](../agents/ktrl.md#write-documents-to-drive)
