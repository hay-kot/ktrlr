# Fence gallery

Every fence and Markdown feature the Drive reader draws, one section each: a line on what it is for, the rendered example, then its source to copy. The same document reads in Ktrlr Cloud. `the_fence_gallery_shows_every_fence_and_chart_kind` fails when a fence or a chart kind has no example here, and `the_fence_gallery_renders_with_no_error` fails when an example does not render, so a new fence lands with its section.

The formats are in `defaults/AGENTS.md` (written to `~/.config/ktrlr/AGENTS.md`). Open this file in Drive in a dark and a light theme to see both.

## ktrlr-tree: changed files

A collapsible file tree built from a flat list of paths, with a status and a note per file.

```ktrlr-tree
root: internal/auth
files:
  - path: service.go
    status: modified
    note: "NewService takes a clock; Login checks expiry"
  - path: service_test.go
    status: modified
    note: table tests for expired and revoked tokens
  - path: store/sql.go
    status: added
    note: Store backed by the sessions table
  - path: legacy/cookie.go
    status: deleted
  - path: tokens.go
    status: renamed
    from: token.go
  - path: a/very/deeply/nested/folder/with/a/long/path/to/show/how/the/tree/wraps/config_loader_for_regional_overrides.go
    status: modified
    note: "a long path and a long note: the row cuts the note and the tree keeps its columns, so nothing beside it moves when a folder folds"
```

Source:

````markdown
```ktrlr-tree
root: internal/auth
files:
  - path: service.go
    status: modified
    note: "NewService takes a clock; Login checks expiry"
  - path: service_test.go
    status: modified
    note: table tests for expired and revoked tokens
  - path: store/sql.go
    status: added
    note: Store backed by the sessions table
  - path: legacy/cookie.go
    status: deleted
  - path: tokens.go
    status: renamed
    from: token.go
  - path: a/very/deeply/nested/folder/with/a/long/path/to/show/how/the/tree/wraps/config_loader_for_regional_overrides.go
    status: modified
    note: "a long path and a long note: the row cuts the note and the tree keeps its columns, so nothing beside it moves when a folder folds"
```
````

## ktrlr-calls: call tree

How a call moves through the code: each call's place, its kind, a focused call and a note.

```ktrlr-calls
name: Handler.Login
at: internal/http/auth.go:41
kind: method
calls:
  - name: Service.Login
    at: internal/auth/service.go:88
    kind: method
    calls:
      - name: Store.Get
        at: internal/auth/store/sql.go:23
      - name: issueToken
        at: internal/auth/tokens.go:15
        focus: true
        explain: "The expiry uses time.Now directly, so tests cannot move the clock."
    more: 2
  - name: bcrypt.CompareHashAndPassword
    at: golang.org/x/crypto/bcrypt
    kind: external
```

Source:

````markdown
```ktrlr-calls
name: Handler.Login
at: internal/http/auth.go:41
kind: method
calls:
  - name: Service.Login
    at: internal/auth/service.go:88
    kind: method
    calls:
      - name: Store.Get
        at: internal/auth/store/sql.go:23
      - name: issueToken
        at: internal/auth/tokens.go:15
        focus: true
        explain: "The expiry uses time.Now directly, so tests cannot move the clock."
    more: 2
  - name: bcrypt.CompareHashAndPassword
    at: golang.org/x/crypto/bcrypt
    kind: external
```
````

## ktrlr-forge: PR and issue cards

PR and issue cards from a snapshot: state, labels and checks, read offline.

```ktrlr-forge
snapshot: 2026-11-23T14:05
items:
  - kind: issue
    ref: acme/api#412
    title: "Login: tokens never expire in tests"
    state: open
    labels: [bug, auth]
  - kind: pr
    ref: acme/api#418
    title: Inject a clock into the auth service
    state: draft
    checks: 3/6
  - kind: pr
    ref: infra/deploy#212
    url: https://gitea.example.com/infra/deploy/pulls/212
    title: Pin the runner image
    state: merged
    checks: 6/6
  - kind: issue
    ref: acme/web#77
    title: Closed as a duplicate
    state: closed
```

Source:

````markdown
```ktrlr-forge
snapshot: 2026-11-23T14:05
items:
  - kind: issue
    ref: acme/api#412
    title: "Login: tokens never expire in tests"
    state: open
    labels: [bug, auth]
  - kind: pr
    ref: acme/api#418
    title: Inject a clock into the auth service
    state: draft
    checks: 3/6
  - kind: pr
    ref: infra/deploy#212
    url: https://gitea.example.com/infra/deploy/pulls/212
    title: Pin the runner image
    state: merged
    checks: 6/6
  - kind: issue
    ref: acme/web#77
    title: Closed as a duplicate
    state: closed
```
````

## ktrlr-chart: timeseries

Values over time. Hover for every series at a time, drag to zoom, Table for the values. The default kind.

```ktrlr-chart
title: Request rate by service
kind: timeseries
unit: req/s
as_of: 2026-12-08T21:40Z
start: 1796744400
step: 60
series:
  - name: checkout
    values: [42.1, 43.0, 41.7, null, 44.2, 45.0, 47.9, 52.3, 49.1, 46.0]
  - name: search
    values: [28.3, 27.9, 29.1, 28.8, 28.0, 27.5, 29.9, 31.2, 30.4, 29.8]
links:
  - label: Grafana
    url: https://example.grafana.net/d/abc123
```

Source:

````markdown
```ktrlr-chart
title: Request rate by service
kind: timeseries
unit: req/s
as_of: 2026-12-08T21:40Z
start: 1796744400
step: 60
series:
  - name: checkout
    values: [42.1, 43.0, 41.7, null, 44.2, 45.0, 47.9, 52.3, 49.1, 46.0]
  - name: search
    values: [28.3, 27.9, 29.1, 28.8, 28.0, 27.5, 29.9, 31.2, 30.4, 29.8]
links:
  - label: Grafana
    url: https://example.grafana.net/d/abc123
```
````

## ktrlr-chart: timeseries with an area and a threshold

`fill: area` shades under each line and starts the axis at zero; a threshold draws a limit across the plot.

```ktrlr-chart
title: p95 latency, checkout
unit: ms
start: 1796744400
step: 300
fill: area
series:
  - name: p95
    values: [182, 185, 190, 431, 398, 240, 191, 188, 186, 184]
thresholds:
  - value: 300
    label: SLO 300 ms
```

Source:

````markdown
```ktrlr-chart
title: p95 latency, checkout
unit: ms
start: 1796744400
step: 300
fill: area
series:
  - name: p95
    values: [182, 185, 190, 431, 398, 240, 191, 188, 186, 184]
thresholds:
  - value: 300
    label: SLO 300 ms
```
````

## ktrlr-chart: many series

Eleven series: the first eight draw, the rest show as "3 more series", and the table view lists all eleven.

```ktrlr-chart
title: Memory by pod
unit: bytes
start: 1796744400
step: 600
series:
  - name: pod-0
    values: [10, 10, 10, 10, 10, 10, 10, 10]
  - name: pod-1
    values: [11, 12, 13, 14, 15, 16, 17, 11]
  - name: pod-2
    values: [12, 14, 16, 18, 13, 15, 17, 12]
  - name: pod-3
    values: [13, 13, 13, 13, 13, 13, 13, 13]
  - name: pod-4
    values: [14, 15, 16, 17, 18, 19, 20, 14]
  - name: pod-5
    values: [15, 17, 19, 21, 16, 18, 20, 15]
  - name: pod-6
    values: [16, 16, 16, 16, 16, 16, 16, 16]
  - name: pod-7
    values: [17, 18, 19, 20, 21, 22, 23, 17]
  - name: pod-8
    values: [18, 20, 22, 24, 19, 21, 23, 18]
  - name: pod-9
    values: [19, 19, 19, 19, 19, 19, 19, 19]
  - name: pod-10
    values: [20, 21, 22, 23, 24, 25, 26, 20]
```

Source:

````markdown
```ktrlr-chart
title: Memory by pod
unit: bytes
start: 1796744400
step: 600
series:
  - name: pod-0
    values: [10, 10, 10, 10, 10, 10, 10, 10]
  - name: pod-1
    values: [11, 12, 13, 14, 15, 16, 17, 11]
  - name: pod-2
    values: [12, 14, 16, 18, 13, 15, 17, 12]
  - name: pod-3
    values: [13, 13, 13, 13, 13, 13, 13, 13]
  - name: pod-4
    values: [14, 15, 16, 17, 18, 19, 20, 14]
  - name: pod-5
    values: [15, 17, 19, 21, 16, 18, 20, 15]
  - name: pod-6
    values: [16, 16, 16, 16, 16, 16, 16, 16]
  - name: pod-7
    values: [17, 18, 19, 20, 21, 22, 23, 17]
  - name: pod-8
    values: [18, 20, 22, 24, 19, 21, 23, 18]
  - name: pod-9
    values: [19, 19, 19, 19, 19, 19, 19, 19]
  - name: pod-10
    values: [20, 21, 22, 23, 24, 25, 26, 20]
```
````

## ktrlr-chart: one value

A single value draws as a dot, with a minute of axis around it.

```ktrlr-chart
title: Deploys this hour
start: 1796744400
step: 60
series:
  - name: deploys
    values: [3]
```

Source:

````markdown
```ktrlr-chart
title: Deploys this hour
start: 1796744400
step: 60
series:
  - name: deploys
    values: [3]
```
````

## ktrlr-chart: bar, grouped

Amounts per category, one bar per series. A threshold marks a limit.

```ktrlr-chart
title: Errors by service
kind: bar
unit: errors
as_of: 2026-12-09T14:00Z
categories: [checkout, search, payments, catalog, auth]
series:
  - name: us-east
    values: [42, 18, 7, 25, 3]
  - name: eu-west
    values: [30, 22, 12, 14, 5]
thresholds:
  - value: 35
    label: alert threshold
```

Source:

````markdown
```ktrlr-chart
title: Errors by service
kind: bar
unit: errors
as_of: 2026-12-09T14:00Z
categories: [checkout, search, payments, catalog, auth]
series:
  - name: us-east
    values: [42, 18, 7, 25, 3]
  - name: eu-west
    values: [30, 22, 12, 14, 5]
thresholds:
  - value: 35
    label: alert threshold
```
````

## ktrlr-chart: bar, stacked

Parts of a whole per category. The tooltip adds the total; values must be 0 or more.

```ktrlr-chart
title: Requests by status, per day
kind: bar
layout: stacked
categories: [Mon, Tue, Wed, Thu, Fri, Sat, Sun]
series:
  - name: 2xx
    values: [920, 980, 1010, 990, 1040, 610, 580]
  - name: 4xx
    values: [60, 72, 55, 80, 66, 31, 28]
  - name: 5xx
    values: [12, 9, 30, 8, 11, 4, 3]
```

Source:

````markdown
```ktrlr-chart
title: Requests by status, per day
kind: bar
layout: stacked
categories: [Mon, Tue, Wed, Thu, Fri, Sat, Sun]
series:
  - name: 2xx
    values: [920, 980, 1010, 990, 1040, 610, 580]
  - name: 4xx
    values: [60, 72, 55, 80, 66, 31, 28]
  - name: 5xx
    values: [12, 9, 30, 8, 11, 4, 3]
```
````

## ktrlr-chart: bar, horizontal with long labels

Categories down the side for long labels: the labels cut at 40% of the card, and the card grows a row per category.

```ktrlr-chart
title: p95 latency by endpoint
kind: bar
orientation: horizontal
unit: ms
categories: ["/api/checkout/confirm", "/api/search", "/api/cart", "/api/catalog/items/by-category/featured-and-seasonal", "/api/auth/refresh", "/api/profile"]
series:
  - name: p95
    values: [612, 480, 302, 251, 140, 95]
thresholds:
  - value: 500
    label: SLO 500 ms
```

Source:

````markdown
```ktrlr-chart
title: p95 latency by endpoint
kind: bar
orientation: horizontal
unit: ms
categories: ["/api/checkout/confirm", "/api/search", "/api/cart", "/api/catalog/items/by-category/featured-and-seasonal", "/api/auth/refresh", "/api/profile"]
series:
  - name: p95
    values: [612, 480, 302, 251, 140, 95]
thresholds:
  - value: 500
    label: SLO 500 ms
```
````

## ktrlr-chart: bar, horizontal and stacked

Stacked segments along a horizontal bar, with a 2 px gap between them.

```ktrlr-chart
title: Build time by stage
kind: bar
orientation: horizontal
layout: stacked
unit: s
categories: [web, api, worker]
series:
  - name: deps
    values: [40, 25, 18]
  - name: compile
    values: [95, 160, 70]
  - name: test
    values: [60, 120, 45]
```

Source:

````markdown
```ktrlr-chart
title: Build time by stage
kind: bar
orientation: horizontal
layout: stacked
unit: s
categories: [web, api, worker]
series:
  - name: deps
    values: [40, 25, 18]
  - name: compile
    values: [95, 160, 70]
  - name: test
    values: [60, 120, 45]
```
````

## ktrlr-chart: line over categories

A trend over ordered steps that are not times. A `null` breaks the line; quote labels YAML would read as numbers.

```ktrlr-chart
title: Bundle size by release
kind: line
unit: bytes
categories: ["1.8", "1.9", "1.10", "1.11", "1.12", "1.13", "1.14", "1.15"]
series:
  - name: main.js
    values: [412000, 418000, 431000, null, 452000, 449000, 470000, 468000]
  - name: vendor.js
    values: [880000, 881000, 902000, 905000, 899000, 930000, 931000, 940000]
thresholds:
  - value: 1000000
    label: budget
```

Source:

````markdown
```ktrlr-chart
title: Bundle size by release
kind: line
unit: bytes
categories: ["1.8", "1.9", "1.10", "1.11", "1.12", "1.13", "1.14", "1.15"]
series:
  - name: main.js
    values: [412000, 418000, 431000, null, 452000, 449000, 470000, 468000]
  - name: vendor.js
    values: [880000, 881000, 902000, 905000, 899000, 930000, 931000, 940000]
thresholds:
  - value: 1000000
    label: budget
```
````

## ktrlr-chart: line with an area

`fill: area` on a line starts the axis at zero.

```ktrlr-chart
title: Benchmark score by build
kind: line
fill: area
categories: [b101, b102, b103, b104, b105, b106, b107, b108, b109, b110, b111, b112]
series:
  - name: score
    values: [71, 73, 72, 75, 78, 77, 80, 79, 83, 82, 85, 86]
```

Source:

````markdown
```ktrlr-chart
title: Benchmark score by build
kind: line
fill: area
categories: [b101, b102, b103, b104, b105, b106, b107, b108, b109, b110, b111, b112]
series:
  - name: score
    values: [71, 73, 72, 75, 78, 77, 80, 79, 83, 82, 85, 86]
```
````

## ktrlr-chart: histogram

One measure counted into bins. `edges` has one more entry than the values; `unit` is the edges' unit and the values are counts.

```ktrlr-chart
title: Checkout request latency
kind: histogram
unit: ms
as_of: 2026-12-09T14:00Z
edges: [0, 25, 50, 75, 100, 150, 200, 300, 500, 1000]
series:
  - name: requests
    values: [120, 640, 1180, 860, 520, 210, 90, 40, 12]
```

Source:

````markdown
```ktrlr-chart
title: Checkout request latency
kind: histogram
unit: ms
as_of: 2026-12-09T14:00Z
edges: [0, 25, 50, 75, 100, 150, 200, 300, 500, 1000]
series:
  - name: requests
    values: [120, 640, 1180, 860, 520, 210, 90, 40, 12]
```
````

## ktrlr-chart: stat tiles

A few headline numbers: each series' last value and a sparkline, all in one card. A series may set its own unit; one with no value shows a dash.

```ktrlr-chart
title: Checkout right now
kind: stat
as_of: 2026-12-09T14:00Z
series:
  - name: Request rate
    unit: req/s
    values: [41, 42, 44, 43, 47, 52, 55, 53, 58, 61, 60, 63]
  - name: Error rate
    unit: percent
    values: [0.4, 0.5, 0.4, 0.6, 0.9, 1.2, 0.8, 0.7, 0.6, 0.5, 0.5, 0.4]
  - name: p95 latency
    unit: ms
    values: [212, 230, 225, 240, 262, 251]
  - name: Open incidents
    values: [0]
  - name: Queue depth
    values: [null]
```

Source:

````markdown
```ktrlr-chart
title: Checkout right now
kind: stat
as_of: 2026-12-09T14:00Z
series:
  - name: Request rate
    unit: req/s
    values: [41, 42, 44, 43, 47, 52, 55, 53, 58, 61, 60, 63]
  - name: Error rate
    unit: percent
    values: [0.4, 0.5, 0.4, 0.6, 0.9, 1.2, 0.8, 0.7, 0.6, 0.5, 0.5, 0.4]
  - name: p95 latency
    unit: ms
    values: [212, 230, 225, 240, 262, 251]
  - name: Open incidents
    values: [0]
  - name: Queue depth
    values: [null]
```
````

## mermaid: diagram

A Mermaid diagram as a card, with zoom, pan and full screen.

```mermaid
flowchart LR
  app[Ktrlr app] -->|ops| daemon[ktrl daemon]
  daemon --> store[(SQLite)]
  daemon -->|ssh| box[box daemon]
  daemon --> core[herdr-core]
```

Source:

````markdown
```mermaid
flowchart LR
  app[Ktrlr app] -->|ops| daemon[ktrl daemon]
  daemon --> store[(SQLite)]
  daemon -->|ssh| box[box daemon]
  daemon --> core[herdr-core]
```
````

## glossary: terms

Words this document uses in a specific sense. The first use in each section gets a quiet underline with the definition on hover.

```glossary
- term: gate session
  aliases: [the gate]
  def: The one session that runs the full build and tests on main after a push. It releases when main is green.
  avoid: [CI]
- term: slice
  def: A small working change that lands on main on its own, green.
```

Source:

````markdown
```glossary
- term: gate session
  aliases: [the gate]
  def: The one session that runs the full build and tests on main after a push. It releases when main is green.
  avoid: [CI]
- term: slice
  def: A small working change that lands on main on its own, green.
```
````

## Alerts

GitHub alerts: a left border and a title row with the kind's icon.

> [!NOTE]
> A note: context the reader should have.

> [!TIP]
> A tip: a better way to do something.

> [!IMPORTANT]
> Important: something the reader must know.

> [!WARNING]
> A warning: something that can go wrong.

> [!CAUTION]
> Caution: something that does damage.

Source:

````markdown
> [!NOTE]
> A note: context the reader should have.

> [!TIP]
> A tip: a better way to do something.

> [!IMPORTANT]
> Important: something the reader must know.

> [!WARNING]
> A warning: something that can go wrong.

> [!CAUTION]
> Caution: something that does damage.
````

## Tables

Rules between rows, no column lines, a quiet header.

| Fence | Draws | Interactive |
| --- | --- | --- |
| `ktrlr-tree` | A file tree | Folds |
| `ktrlr-chart` | A chart | Hover, legend, table, zoom |
| `mermaid` | A diagram | Zoom, pan, full screen |

Source:

````markdown
| Fence | Draws | Interactive |
| --- | --- | --- |
| `ktrlr-tree` | A file tree | Folds |
| `ktrlr-chart` | A chart | Hover, legend, table, zoom |
| `mermaid` | A diagram | Zoom, pan, full screen |
````

## Code

A highlighted code block with a copy button, and `inline code` in a sentence.

```rust
fn main() {
    println!("a plain code block, highlighted, with a copy button");
}
```

Source:

````markdown
```rust
fn main() {
    println!("a plain code block, highlighted, with a copy button");
}
```
````

## Images

An image path relative to the document.

![The ktrlr icon](../assets/icons/hicolor/64x64/apps/ktrlr.png)

Source:

````markdown
![The ktrlr icon](../assets/icons/hicolor/64x64/apps/ktrlr.png)
````

## Wikilinks

Links to other Drive documents by path or name.

A wikilink to a Drive document: [[fences-demo]], and one with its own text: [[fences-demo|this gallery]]. A link that matches nothing shows as plain text: [[no-such-doc]].

Source:

````markdown
A wikilink to a Drive document: [[fences-demo]], and one with its own text: [[fences-demo|this gallery]]. A link that matches nothing shows as plain text: [[no-such-doc]].
````
