# Site design brief

Status: draft. Inspiration: soloterm.com, which Hayden likes for its crisp lines, square boxes, chunky blocks, color, motion and layout. The goal is the same feel in ktrlr's own identity, so nobody reads it as a copy.

## What Solo does

From its HTML and CSS on 2026-12-05 (Tailwind v4, Laravel with Vue):

- A centered column ruled by 1px hairlines: `border-x` on the column, `border-t` between sections, and grids with `gap-px` over a border-colored fill, so cells share one line.
- Square corners everywhere (`rounded-none`). Only avatars and status dots are round.
- 45 degree diagonal hatch fills (`repeating-linear-gradient(315deg, ...)` on a 10px tile) in gutters and empty cells.
- Solid blue blocks (`blue-800`) with a hard offset shadow, `4px 4px 0` in `blue-900`. This is the "chunky block".
- Large display type in a light weight (TWK Lausanne 300 and 350, leading about 1.08), monospace for commands and labels.
- Motion: thin-line isometric illustrations with pulse and flow, dashed SVG arrows whose `stroke-dashoffset` animates, a logo marquee, `animate-pulse` status dots.
- Light background, warm near-black ink `#2A2524`, warm gray `#78716B`, blue `#155DFC`.

## What we keep (the feel)

- Hairline grid structure, square boxes and cells that share lines.
- Chunky solid blocks with a hard offset shadow, used sparingly for calls to action and key facts.
- Big, calm type with mono labels.
- Small, purposeful motion.

## What we change (the identity)

| Solo | ktrlr |
| --- | --- |
| Light page | Dark first: page `#101318`, surfaces `#151922`, raised `#1b2029`, lines `#232936`. These are the app's own Hive theme colors. |
| Blue blocks | Amber blocks `#f5b23f` with dark text `#101318` and a darker amber shadow. Amber is the only warm color, as in the app. |
| Diagonal hatch | Horizontal pinstripes: pairs of thin parallel lines, taken from the stripes on the controller icon. |
| Light display weight (Lausanne 300) | Geist with tight tracking, and Geist Mono for labels and code, both OFL and shipped with the app. The app ships Geist as one static regular weight, so headings are regular too. A variable Geist would allow a heavier display weight; that needs a new font download. |
| Isometric line illustrations in blue on white | Isometric line diagrams, which Hayden asked for (2026-12-05), in our own form: light strokes on the dark ground, amber links, machine addresses as labels, and a daemon drawn as an amber key cap, not a cube. Product UI fragments in HTML for everything else. |
| Animated flow arrows and a logo marquee | Status motion: agent rows that move between Working, Blocked, Done and Idle, a cursor that types, a dot that blinks on Blocked. |
| Plain labels | Terminal addresses as labels on boxes (`t7`, `vps/t7`, `local/session/fix-login`). Nobody else has that motif. |
| Offset shadow down and right | Keep the direction, which is a common convention. Use a 6px step and a 1px line on the block so it reads as a key cap, after the controller's buttons. |

## Do not copy

- Their exact shapes: thin slabs with a `>` prompt mark, a blue cube between two slabs, cards fanned in a row. Draw our own scenes from ktrlr's topology.
- The "01 / 02 / 03" numbered cards with labeled arrows between them.
- One call shown three times in MCP, HTTP and CLI columns. ktrl's one-catalog story is ours to tell, but show it in another form, for example one op with a switch between CLI and MCP.
- A command palette mock as a section.
- The check-icon eyebrow above the headline.
- Their copy structure ("A layer above...", a founder block with a drawing).

## Page outline

Follows the pitch pillars in `messaging.md`.

Hayden's notes (2026-12-05, second round in plannotator): background effects instead of bare rules (a faint dot grid outside the column, a dot field, amber glow and grain in the hero, crosses where the lines meet), no pinstripes, cells of even height, the Tasks panel mirrors the app's Tasks list, agent workspaces get a section of example cards (GTM, trips, fitness, release), and the limits list becomes a feature grid with "in development" badges for planned work. First round: a centered hero, bands and rules that run to the screen edges instead of striped side gutters, no invented UI (mirror the app or leave it out), and a nav of Docs, Blog, GitHub and Install.

1. Header: icon, name, Docs, Blog, GitHub and an amber Install key.
2. Hero, centered: the control plane one-liner, the install command, then a mirror of the app's Code page built in HTML from a real capture (made-up names, only parts the app ships).
3. Any agent, any stack: a strip of agent tiles from the app's own presets.
4. Three cells: sessions, agents, machines.
5. Agents work together: an orchestrator hands out tasks; a live task board fragment and the CLI or MCP switch.
6. Many machines: the isometric diagram of the app, the local daemon and two remote daemons.
7. Bespoke agents: a chat in the Ktrlr agent workspace builds an "Acme GTM" agent workspace, step by step, as an animation.
8. Built on herdr: credit for herdr-core and herdr-app, with herdr's mark linking to herdr.dev.
9. Honest limits.
10. End call to action and footer.
