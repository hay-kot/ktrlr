---
name: ktrlr-render
description: "Draw charts, diagrams, file trees, call paths and PR or issue cards in your replies and Markdown files with ktrlr's fences (ktrlr-chart, mermaid, ktrlr-tree, ktrlr-calls, ktrlr-forge, glossary). Use when an answer has numbers to compare, a flow or architecture to show, a set of changed files, a call path, or PRs and issues to list."
---

# Rich output in ktrlr

ktrlr draws these fenced blocks as rich cards wherever it renders Markdown: your replies in its conversation view, Drive documents (`.hive/`), task descriptions and comments, reviews and inbox items. Anywhere else they read as plain YAML or text, so they never hurt.

Rules for every fence:

- Put the fence at the start of a line (column 1), not inside a list or a quote, or it stays code.
- The body is the whole input. ktrlr runs no query and reads no file for it: write the data in.
- A body that does not fit draws its error above the source. Keep to the keys below.
- Pick a fence only when it reads better than a sentence or a table. A plain Markdown table is fine for a few exact values.

## `ktrlr-chart`: numbers

Use for numbers a reader compares or follows over time: build times, latency, counts per category. `title` is required. `kind` is `timeseries` (default: `start` and `step` in unix seconds, or `times`), `bar` (`categories`; `orientation: horizontal` for long labels; `layout: stacked` for parts of a whole), `line` (a trend over ordered steps that are not times, with `categories`), `histogram` (`edges`, one more than the values) or `stat` (a few headline numbers, one tile per series). Optional: `unit` (`ms`, `s`, `bytes`, `percent`, or any text such as `req/s`), `as_of`, `thresholds` (up to 4 `value` and `label`), `links` (`label` and `url`). Every series has the same number of `values`; `null` is a gap.

```ktrlr-chart
title: Build time per day
kind: bar
unit: min
categories: [Mon, Tue, Wed, Thu, Fri]
series:
  - name: main
    values: [14.2, 13.8, 6.1, 5.9, 6.3]
thresholds:
  - value: 10
    label: budget
```

## `mermaid`: diagrams

Use for flows, sequences, state machines and architecture: anything with boxes and arrows. It draws as a diagram card that zooms and opens full screen. Keep labels short and quote labels that hold punctuation.

```mermaid
graph LR
  agent[Agent] -->|ask_create| daemon[(Daemon)]
  daemon -->|needs notification| bell[Bell]
  bell -->|ask.answer| daemon
```

## `ktrlr-tree`: files

Use for the files a change touches or the layout of a new package. `files` is a flat list; `path` is relative to `root` and carries no `:line` (put line refs in `note`). `status` is `added`, `modified`, `deleted` or `renamed` (with `from`).

```ktrlr-tree
root: crates/daemon/src
files:
  - path: asks.rs
    status: added
    note: the ask record and its wait
  - path: lib.rs
    status: modified
    note: "binds ask_handlers at :412"
```

## `ktrlr-calls`: call paths

Use for how a request flows through the code. One root call with nested `calls`. `at` is `file:line`, `kind` is `function`, `method`, `component`, `computed` or `external`, `focus: true` marks the call that matters, `note` is one line beside it.

```ktrlr-calls
name: handle_request
at: src/server.rs:88
calls:
  - name: Router::dispatch
    kind: method
    at: src/router.rs:40
    calls:
      - name: ask::create
        at: src/asks.rs:61
        focus: true
        note: holds the reply until the person answers
```

## `ktrlr-forge`: PRs and issues

Use when you list pull requests or issues. Each item needs `kind` (`pr` or `issue`), `ref` (`owner/repo#n`), `title` and `state` (`open`, `draft`, `merged` or `closed`). Optional: `url`, `author`, `checks`, `diff`, `comments`, `labels`, `updated`; `snapshot` at the top says when you looked.

```ktrlr-forge
snapshot: 2026-12-09T15:30
items:
  - kind: pr
    ref: acme/shop#412
    title: Add recipe tags
    state: open
    checks: passing
    labels: [feature]
  - kind: issue
    ref: acme/shop#398
    title: Tag filter ignores case
    state: closed
```

## `glossary`: terms

Use when a body uses words in a specific sense a reader would get wrong. Each entry has `term` and `def` (its first sentence is the short form), and optional `aliases`, `avoid`, `code` and `see`. ktrlr underlines the terms where the body uses them.

```glossary
- term: gate session
  aliases: [the gate]
  def: The one session that runs the full build and tests on main after a push.
  avoid: [CI]
```
