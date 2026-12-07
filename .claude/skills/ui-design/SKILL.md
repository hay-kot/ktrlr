---
name: ui-design
description: ktrlr's UI conventions (Hayden's rules): no layout shift, one drag color, quiet selection, only real options, Hive's look, shared form widgets, text areas for writing, fixed chrome rows. Use before you add or change anything people see in the ktrlr app, its shipped mods or layouts.
---

# ktrlr UI conventions

Hayden's rules for the app's look and behavior. Each one has a place in the code that already follows it: copy that, don't invent a new style. The longer list of his preferences, with how often he said each, is `.hive/design-docs/hayden-preferences.md` ("UI and interaction").

## No layout shift: fade and disable, never hide

A control that can't act right now stays where it is, faded and disabled, with a tooltip that says why. Removing it moves everything next to it, which Hayden finds distracting.

- Page bar sidebar button: `defaults/mods/page-bar/main.js` (`sidebarButton`). On a page without a sidebar it is `button(..., false).opacity(0.4)` with the tooltip "This page has no sidebar", and it keeps the side of the last page that had one (`page-bar.sidebar-side` in shared state).
- Back and forward in the same bar disable in place (`button(..., enabled)`).
- Only hide something when it can never apply on this machine or platform (the window caption buttons on macOS).
- A whole section may go away when Hayden asked for it (Agents hides while nothing needs him: `hide_when_empty` on its layout block), never its header alone. The block, header and body, goes or stays together.

## One drag color: the `drag` theme token

Every drag affordance uses the theme's `drag` color: the Agents panel's blue. It is the accent unless a theme sets `drag`. Never use `accent` or a hex value for a drag state.

- Rust: `settings::DRAG` (`src/settings.rs`), used as `c(settings::DRAG)`.
- Mods: `theme().drag`.
- Layout dividers: `hover` and `active` default to `drag` (`Divider::color_for`, `src/layout.rs`). Don't set them in a shipped layout. A resizable boundary without a divider (pane gaps) draws a `drag` line while it is hovered or dragged (`separator`, `src/window.rs`).
- Pane grip and drop target: `src/window/pane_drag.rs`.
- Dragged tabs: `Reorder` from the built-in `ktrlr-ui` module (`defaults/ktrlr-ui/ktrlr-ui.js`), used by `page-bar` and `session-tabs`. The tab in hand gets a `drag` border. A bar that sets its own border after `tab()` asks `reorder.held(id)`.
- A row in hand is the whole row, lifted: the row itself at 90% opacity with a 1 px `drag` border, never a small chip. Rust: `ui::lifted_row` (the session tree's `TreeDrag`); mods: the held row in `defaults/mods/sheet-side/terminals.js`.
- Drop lines in lists: `defaults/mods/sheet-side/spaces.js`. In the session tree: `row_reorder` in `src/window/session_tree.rs` (gpui's `on_drag` / `drag_over` / `on_drop`, a 2 px `drag` border on the side the row lands). Top-level Pinned rows reorder the same way (`pin_reorder`, a `PinDrag` that nothing else accepts); the rows keep the new order until the daemon's `pins` event.

## Quiet selection: a left bar, a quiet surface and accent text

A selected row in a tree or a flat list gets a 2 px `focus` bar on its left edge, a quiet surface step (the `row_step` token, barely off the well) and the `focus` color on its text, as in Hive's sidebar (amber on the Hive theme; `.hive/screenshots/hayden/hive-sidebar-full.png`). Never a saturated fill such as `selected`. Hover is the same `row_step`, text unchanged.

- `ui::quiet_selection` in `src/ui/mod.rs`; mods use `t.row_step` and `t.focus` (`terminals.js`, `agents.js`).
- Flat lists (Tasks, Runs, the Inbox list) take it through `ui::list_row(id, group, height, selected)`, with `tokens::size::LIST_ROW` (one line) or `LIST_ROW_TALL` (a title and a second line). Hayden picked one selection look for every list (2026-12-06); only tabs keep their own selected background.

## Focus shows only for the keyboard

A tree or list row shows where the keyboard is only when the keyboard put it there (focus-visible): arrow keys, or a command such as `sessions.focus`. A click never draws a focus mark. The mark has selection's shape, fainter (a dimmer left bar and the hover tint), never a box outline: a box cuts through the tree's guide lines.

- `ui::keyboard_focus` in `src/ui/mod.rs`; the session tree tracks how it got focus in `session_tree_by_keyboard` (test: `the_session_tree_shows_its_cursor_only_for_the_keyboard`).
- Every list, tree and menu cursor steps through `ui::list_nav::step` (one APG key table, `NavKey` from `nav_key`), and `ui::list_nav::ByKeyboard` holds focus-visible. A new view calls them instead of matching arrow keys itself; `session_tree_by_keyboard` is one.
- Trees move a cursor and a flat list with a detail pane moves the selection (Hayden, D2): the session tree, Tasks and the Drive tree keep a `cursor` beside `selected` (Enter opens, Left and Right fold, the mark shows through `ByKeyboard`), while the Inbox and Runs move the selection itself, so the open detail follows the keys. Both scroll the row into view with `scroll_to_item`.

## Menus hang from their button

A menu or popover opened from a button sits below that button, left edges aligned, and flips above it when the window has no room below. It never opens at the pointer and never covers its button. Only a right-click context menu opens at the pointer.

- Rust views: `ui::menu` takes a `ui::MenuAt`. Track the button with `ui::Anchors::track(key)` (the button must be `relative()`) and open with `anchors.below(key, pointer)`. See the Filter and status buttons in `src/tasks_view/`.
- Mods: `openOverlay({ kind: "popup" })` without `at` from a click handler hangs from the clicked element on its own (`ktrlr_shell::clicked`, `position_popup` in `src/window.rs`, which calls `popover::place`). Pass `at` only for a right-click menu or a fixed place. Every menu row is 28 px (`MENU_ROW`, mods read `shell().row.menu`) and a popup sizes to its content, so no caller passes a computed `height`; an explicit one is only a cap.
- One placement: `ui::popover::place(MenuAt)` hangs a Rust popover from its button (gap `popover::GAP`, window margin `popover::MARGIN`), and `popover::room` caps a list to the room on the side it opens. `ui::menu`, `FilterMenu`, `QueryField` completion and `ui::Select` all go through it, so a new popover calls it and keeps no gap, margin or flip rule of its own. `position_popup` for mods is `place` too.
- Rust menus are `ui::menu` plus a `ui::MenuList` the owner keeps beside its menu state (fresh on every open) and feeds from its key handler while the menu is open, giving the view the focus when it opens the menu. Keys: Up and Down wrap, Home and End, Enter picks, Esc closes, a letter jumps to the next item that starts with it. Rows are `tokens::size::MENU_ROW` (28 px), the keyboard cursor wears `selected`, hover `hover`, and a pick (click or Enter) runs `on_select` then closes the menu, so a caller adds no close of its own. See `src/ui/menu.rs`.

## Rows and tabs act alike

A terminal or session does the same things wherever it shows: a sidebar row, a tab. A double-click renames it in place, an X on hover closes it, and right-click offers Rename and Close. The X keeps its place when hidden (opacity), so hovering never shifts anything. Where the X sits on the row's trailing status, the status fades out while the row is hovered, so only one of them shows (`ui::hidden_on_hover`; the Agents panel swaps its duration for its pin the same way). A terminal alone in its tab renames the tab, so both places show one name, and the tree lists terminals in tab order so moving one moves the other.

- Rename edits the label where it stands, as in Hive (`.hive/reference/inline-rename-hive.png`): the same font, size and spot, the text selected, a cursor, no box, border or padding, and nothing beside it moves. The field is as wide as its text and stops where the row ends. Enter or a click elsewhere saves; Esc keeps the old name. One widget: `ui::inline_edit` in `src/ui/mod.rs` (Rust), `Rename` from the mods' shared `ktrlr-ui` module.
- Tree: `row_actions` in `src/window/session_tree.rs`. Tabs: `defaults/mods/session-tabs/main.js`. Terminals section: `TerminalRows` in `defaults/mods/sheet-side/terminals.js`. The mods take `Rename` from `ktrlr-ui`; never copy a helper into a mod (`scripts/ktrlr-ui.test.ts` fails on a copy).
- Hover actions sit in the row's trailing slot, as in Hive (`.hive/reference/hive-session-row-actions.png`), and the row's status fades out under them (`ui::hidden_on_hover`), never overlap. A session row shows + (add a terminal or agent to it) and ⋮, and a stopped session its Start left of them, all on hover only (`ui::hover_only`). Session rows carry no branch text (Hayden): it made the tree busy; a terminal row shows ⋮ and its X. Every row with a context menu has ⋮, and ⋮ opens that same menu hung from the button (one definition: `row_menu` in `src/window/session_tree.rs`). A session has no X: Recycle lives in its menu. No fold chevron on session rows: fold from the menu or the keys.

## Dialog buttons: Cancel left, primary right

Every dialog puts its buttons in the same order, as macOS does: Cancel (or the dismissing action) on the left, the primary action on the right. Enter takes the primary action and Esc cancels; a dialog with a text area where Enter types a newline uses Cmd/Ctrl+Enter, with the key chip on the button. Hayden's rule, hc-ikq30o6j.

- Rust: `Dialog::actions(cancel, primary)` in `src/ui/dialog.rs` takes both and draws them in that order, so a dialog cannot pick its own. It also sets their widths: a form dialog's Cancel fits its label and the primary fills the rest of the footer; a `.narrow()` one fits both at the right. Callers never `.grow()` a dialog button. A destructive answer passes `.danger(true)`, which makes the primary red. Owners map keys with `dialog::key_answer(key, modifiers, enter_types)` from their keystroke interceptor (`Dialog` has no focus). See `src/confirm.rs` and `src/session_risk.rs`.
- Mods: `defaults/mods/prompt` adds Cancel first, then the primary. Do the same in a new mod dialog.

## Only real options

Menus list what works on this machine now. No "not installed" rows and no entries Hayden never uses.

- The new tab menu shows only agents that the installed check finds (`defaults/mods/new-menu/main.js`, `knownAgents()`).
- Views in that menu come from the feature registry (`features.json` `adds.views`, `viewKinds()`), so a feature that is off shows nothing.
- Every entry point asks the app's one gate: `viewKinds(spaceId)` (Rust `SessionView::fits`), which `tab.new` and `pane.split` also enforce. Tasks never shows where it can't open.
- No raw command ids as labels (`launcher.open`), and no parameterized or internal commands in menus built from the registry. Launchers live on keys and the palette, not in the split chooser.
- The plain Terminals space stays a standard terminal: its split icons split at once, no chooser.
- One highlighted row: the keyboard cursor wears `selected`, hover the lighter `hover`.
- A failed action raises one toast, titled in words ("Couldn't do that"), never with an op name; the error is the body.

## Hive's look is the bar

When in doubt, match Hive: Linear-style tasks, Hive's sidebar, tabs, session tree and dialogs. Use theme tokens (`c("chrome")`, `theme().border`), never hex values. The token map to Hive is `.hive/research/hive-theme-map.md`, and reference screenshots are in `.hive/reference/`. Before you call UI work done, put your screenshot next to the matching Hive screenshot and fix what differs.

## Forms use the shared widgets

Build forms and dialogs from `src/ui/mod.rs`, in Hive's style: `field`, `search_field`, `text_area`, `control` (a select), `menu`, `chip`, `icon_button`, `segmented`. Keep them compact. Use a select, not a segmented row, for a list that can grow. The primary action is an accent button with its key hint. A dialog has a header with an X. No list stays open by default.

The form widgets and the dialog are in `src/ui/`, and `src/new_session.rs` is the worked example:

- `Dialog` (`ui/dialog.rs`): scrim and a 520px panel, a header (icon tile, title, `.trailing()` controls, X), the body, an `.error()` band and the footer's `.actions(cancel, primary)`. Esc and a click on the scrim call `.on_dismiss()`. Every dialog uses it: New Session, Edit (`src/item_edit.rs`), the confirms and the session risk dialog. A form is 520px and its primary fills the footer; a confirm (a short question, "Close 1 terminal?") calls `.narrow()`: 400px, both buttons sized to their labels at the right of the footer.
- `Select` (`ui/select.rs`): a closed control that opens a popover list. `.searchable()` adds a search box that typing on the closed control opens. Rows can carry a quiet `.detail()` line and a `.disabled(note)`. The owning form forwards keys to `handle_key` from a keystroke interceptor, because inputs take Esc, Tab, Enter and the arrows as actions.
- `form_field`, `text_field`, `text_area_field` (`ui/form.rs`): a label with an optional "(optional)" suffix, and the warm focus ring.
- `Button` (`ui/button.rs`): `Primary` (warm accent, a `.kbd()` chip; `.grow()` fills a row outside a dialog) or `Secondary` (outlined). Disabled buttons fade.
- Text sizes: title 14, labels 12, field text 13, row details 11. Hive's dialog is the reference (`.hive/reference/new-session-side-by-side.png`).
- Put data loading behind a trait so a `#[gpui::test]` can drive the keys with a fake.

## Long forms are sections: title left, fields right

A form with more than a handful of fields (an editor in a pane, a settings page) is a stack of sections, as in Tailwind's settings forms (Hayden, t-fycp7ivl): each section a row with its title and a one-line description on the left and its fields on the right, a thin `border` rule between sections. When the form's box is narrower than `form_section::BREAKPOINT` (640 unzoomed px), each title and description stacks above its fields. The breakpoint reads the pane's width, not the window's, so a split pane stacks while the window is wide.

- `ui::form_section` (`src/ui/form_section.rs`): keep a `Columns` in the view, put `columns.probe()` in the form's `relative()` box, and draw `sections(columns.stacked(), [Section::new(id, title, description, fields), ...])`. Fields inside a section stay `form_field`, `text_field` and the rest. The workspace editor (`src/workspace_view/mod.rs`) is the worked example: Workspace, Tools, Instructions, Schedules, and Problems first when the manifest has any.
- Split a section when a tall field would push the next group off the first screen (the editor's 200 px context box became its own Instructions section so the MCP switches show without scrolling).
- Dialogs stay one column (`Dialog`, 520 px): sections are for panes.

## On/off is a switch, never a checkbox

A setting that is on or off, and takes effect as it flips, is a switch (Hayden, t-fycp7ivl: "I don't like these check boxes"): a pill track with a round knob, `accent` with the `accent_foreground` knob when on, the `ring` track with a `dim` knob when off, in every theme (`every_theme_draws_a_switch_knob_apart_from_its_track`). Tab reaches it, Space and Enter flip it, the keyboard's place shows as the warm ring, and a disabled one fades in place (`fade::DISABLED`).

- Rust: `ui::Switch::new(id, on).disabled(..).label(..).on_change(..)` (`src/ui/switch.rs`, gpui-kit's `Switch` underneath). A row that flips on a click too keeps its own `on_click`: the switch stops its click from reaching the row. Pass `track_focus(handle)` when the view runs its own Tab order (the workspace editor's checklist rows). A row that is itself the focus stop with the form's ring wears `ui::switch::face(on)` alone (the New Session pin).
- Mods: gpui-base's `Switch` around `SwitchFace.new(id, { on })` from `ktrlr`, sized by `shell().switch` (Settings, Notifications, the welcome window). Fade the words beside a disabled switch, not the switch twice.
- The label goes beside the switch: before it in a toolbar (Diff's "Hide viewed"), after it in a list of options (MCP servers).
- Checkboxes stay where ticking builds a set rather than turning something on: a filter's values (`ui::filter`), Settings > Alerts' events and kinds, and Diff's per-file viewed marks (GitHub's review mark).

## Filters

Any list that narrows by fields uses `ui::filter` (`src/ui/filter.rs`), not a flat menu of every value. The Filter button opens a two-level popover: level one lists the fields (with "n selected"), level two lists one field's values as checkboxes with a count, checked first and then most used. A search box on level one matches fields and values together.

Filters show in one place: the list's query text (Hayden). The dropdown is a builder for it: ticking a value writes its token (`repo:`, `status:`, `tag:` ...) into the query, unticking removes it, and editing the text moves the ticks. No chips row and no separate Clear: an X inside the field clears the query (faded when empty), and the Filter button keeps its count badge. The field colors the tokens (key `dim`, value normal, an unknown key underlined in red) and completes them as you type: keys first, then that key's values from the same lists the dropdown shows (Tab or Enter takes one, Esc closes the list). The syntax is the one agents use, so people and agents share it.

- Use `ui::QueryField` (`src/ui/query_field.rs`): the field, X, Filter button, dropdown and completions in one. The owner gives it a `Grammar` (keys, list keys, how a tick edits the text, the count) and plain `FilterField`s each render, and listens for `QueryEvent::Change`. Single-line inputs take decorations (vendor patch B32). The tasks view (`src/tasks_view/query.rs`) and the Code tabs' sidebar (`src/sessions/filter.rs`) use it; any other filtered list does too.
- Keys, forwarded from a keystroke interceptor: arrows move, typing searches, Enter enters a field or toggles a value, Space toggles when the search is empty, Esc goes back a level and then closes. `F` opens it when no text field has the keyboard.
- It hangs from its button like every menu (`ui::MenuAt`), and level two is a `uniform_list`, so a few hundred values stay cheap.

## Sidebar sections share one shape

The sidebar is a stack of sections: the titled children of the `sidebar-lists` column (Sessions, Terminals, Agents, and later Chats). A new section is a block with a `title` there, from a layout or a mod; nothing else lists them.

- Header: a full-width band (`section_header` token, `SECTION_HEADER` = 34 px in `src/ui/tokens.rs`, `HEADER_HEIGHT` in sheet-side) with a 1 px `border` line below, the title in 12.5 px `foreground`, its buttons, then the count (`dim`) and the fold chevron at the far right, inset 16 px like the rows. The rows sit in a recessed well (`section_body` token, set as `background` on each section block in the layout), so the content reads as under its header and the next band closes the well, as in Hive's sidebar (`.hive/screenshots/hayden/hive-sidebar-recessed.png`). The band is always the lighter one: unless a theme sets the two tokens, `add_component_tokens` (`src/settings.rs`) takes `chrome` and the page (`surface`, or `popover` in a light theme) and makes the lighter one the band, in every theme (test: `every_theme_draws_the_section_band_lighter_than_its_well`). JS: `heading` in `defaults/mods/sheet-side/main.js`; Rust: `ui::section_header` (`src/ui/mod.rs`), which the session tree and Drive both use. Keep the two the same.
- Rows have one shape in every section, Pinned's (Hayden, hc-xl3hsx0u): square corners, full bleed (no side margin on the list), 30 px with 4 px above each (a terminal leaf is 28 px with no gap), 4 px more above the first (`ROWS_TOP`, `ROW_TOP` in rows.js) so 8 px sits under the header as under the last row (`ROWS_PAD`) in every section (t-ax8lu2ht), text inset 14 px (+16 per level) and 12 px on the right, hover `row_step`, selection by `quiet_selection`. Group headers (repo, workspace, machine, the Agents groups) take the same box with their quiet 11.5 px label. A group is a band, not a tree level: its sessions sit at its inset, as in Hive (`.hive/screenshots/hayden/hive-sidebar-full.png`). No tooltip on a plain row. Rust: `tree_shape` and `terminal_row_body` in `src/window/session_tree.rs`, on `tree::SESSIONS`; mods: `defaults/mods/sheet-side/rows.js` (`ROW_GAP`, `ROW_INSET`). Rail cells (the folded sidebar) stay rounded icon buttons.
- A click on a header folds the section to its header row (`layout.collapse`); the chevron at the right points down when open and right when folded, and always shows.
- Right-click on a header opens the Sections menu for that section: show or hide each section, then Move up and Move down (only the moves that exist).
- Drag a header to move the section: the drop line is the `drag` color (`src/window/section_drag.rs`).
- Visibility, folds and order are layout clicks (`layout.toggle`, `layout.collapse`, `layout.move`), so each page keeps its own across restarts. Never write them to config files.

## Sidebar icons: one size, one stroke, one colour rule

Hayden (t-hz8h3ox3): icon sizes must not vary around the sidebar, and no `+` is white or bold. Every sidebar and section-header icon takes its size from `src/ui/sidebar_icons.rs` (Rust) or `defaults/mods/sheet-side/icons.js` (sheet-side), never a number: header actions are `HEADER_BUTTON` 22 / `HEADER_ICON` 14, fold chevrons `CHEVRON` 12, row action buttons `ROW_BUTTON` 20 and every icon on a row (marks, status, program, actions) `ROW_ICON` 14. The top bar and footer are chrome and keep their larger `CHROME_BUTTON` / `CHROME_ICON`.

- Colour: `dim` at rest, `foreground` with the `hover` fill. No icon is brighter than its neighbours. Only a state brightens one: a filter that is on (accent plus a dot), an agent's status.
- Rust: build buttons with `sidebar_icons::header_button` / `row_button` (or the `_frame` versions for an icon that shows a state). A gpui SVG draws in its own colour, not its parent's, so hover brightening goes through `button_icon`'s group.
- The scope bar (Code tab filter) is a sidebar row, not a bordered field: search icon, a short placeholder ("Filter") with the grammar in its tooltip, the X, then Filter and Views as header icons, `SECTION_HEADER` tall with the section titles' 16 px inset (`QueryField::sidebar`).
- `sidebar_icons_follow_one_spec` checks that both spec copies agree and that the sidebar files hold no literal icon size.

## Trees: one row, indent guides, machines as labels

Every tree that nests uses one row (Hayden, t-dalo9ohv, after Zed's project panel): `ui::tree` (`src/ui/tree.rs`). A new tree takes one of its styles, or a new `Tree` const there, never its own padding. There are two kinds of tree.

- Session-like trees (sessions, chats, terminals, agents, and the tasks, schedules, inbox and workflow sections) use `tree::SESSIONS`: a 4 px gap above each row, a 14 px inset, a 28 px terminal leaf under an L connector (`Tree::stem`, in `dim`), and no indent guides (Hayden, t-gyu0xfaq, 2026-12-06: he prefers the old tree for session trees, which reverses Phase 6.8's guides there). Row heights for windowing come from the style (`row_window::row_height`). The sheet-side mod matches it (`rows.js`, the Agents helpers' line markers and the worktree rows).
- File-system trees (Drive, file pickers, the diff pane's file tree) use `tree::FILES` with a fold chevron and indent guides, and `tree::SIDEBAR` where a file-like sidebar tree needs the 16 px inset (nothing uses it yet). The rules below are for these.
- Indent step: `tree::STEP` (16 px, about one icon and its gap) per level, icon and label aligned per level.
- Indent guides: a 1 px line per level above the row, at the middle of the parent's first column (chevron or icon), the row's full height, in the `guide` token (half of `dim`: `border` vanishes on the sidebar's well). Each row draws its own guides, so a tree must list a parent's rows right after it with no gap; anything between them that is not a row (an error line) draws `guides(depth)` too.
- A machine is a label (`ui::section_label`) over its tree, not a level of it: the first level under it is depth 0 (the Inbox's sheets, inboxes at 1). Drive has no machine level; its machines come through the project picker.
- Selection stays `ui::quiet_selection`, not Zed's outline: a box cuts through the guides.

## Remote errors use the connection strip

A machine or remote that can't be reached shows in one shared strip at the bottom of its list: an alert and "Couldn't connect to <machine>" (or "N machines unreachable"), the full error on hover. Never as wrapped text in the list, which shifts its rows (Hayden, t-nmb7fcyx). A machine that is down may keep its group row, dimmed, with no message on it.

- Component: `ui::connection_strip` (`src/ui/connection_strip.rs`): `line(machine, error)` builds a line and `strip(id, lines)` draws the strip, or nothing while there are no lines. Drive's tree (`banners` in `src/drive_view/mod.rs`) and the Inbox panel (`Listing::strip_lines` in `src/inbox_view/panel.rs`) use it.

## Documents read like Hive's

Rendered documents (Drive's reader, and any view that reads Markdown at length) take their type from one place: `src/markdown/typography.rs`, which follows Hive's Drive reader (t-28fjophh), checked against Tailwind's prose, GitHub and Butterick (t-vf5y9tm0, `.hive/research/2026-12-06-drive-reader-typography.md`). Change a value there, never on a view.

Markdown renders through `src/markdown/` (t-b90rbfo3): the reader is `markdown::reader` with `reader::Options`, and Hive's fences, mermaid cards, highlighting, copy buttons and document links come from there. Don't build a view with a bare `TextView::markdown`; the other callers move onto it one by one.

- People tune the four numbers that matter, in settings.json `drive.reader` and Settings > Drive, live: `text_size` 15, `line_spacing` 1.6, `paragraph_spacing` 0.75 of the text size, `width` 680 (about 85-90 characters a line). Everything else is relative to `text_size`, so a larger reader keeps its rhythm. Don't add a setting a reference reader doesn't offer.
- Body text and headings in `foreground`, quotes and list markers `dim`. Hive's `muted` body ink read too dim to Hayden (t-vf5y9tm0): keep body text at full ink.
- Headings 1.41/1.22/1.11/1.04 of the body at line height 1.3, semibold. The header's title is the h1 size.
- Inline code must stand out from the prose (Hayden): a chip in the `inline_code` tint (the ink at 12% on the page, as GitHub's) with 5/1 px padding and radius 4, its own `inline_code_foreground` ink (a third of the way to the accent), at 0.86 of the body. Never the `code`/`raised` fill: it vanishes on dark themes.
- Code blocks at 0.86 of the body, line height 1.5, 12/14 px padding, radius 7, a 1 px `border` rim. Tables are rules between rows: no frame but the last rule, no column lines, a quiet `dim` header with no fill.
- The reader is in the UI font (Inter), as Hive's is. GPUI has no letter spacing, so Hive's tracking is the one open difference.
- The whole pane scrolls the document, margins included, and the text runs to the pane's bottom edge: no padding on the scroll viewport, which would clip the text short of the edge (`reader::column`).

## Text areas where people write

Comments, prompts and other free text get a multi-line text area: Enter types a newline, Cmd+Enter (Ctrl+Enter off macOS) sends, and the hint says so. See `ui::text_area` in `src/tasks_view/detail.rs`.

## One shell on every page

The page bar and every bar right under it (the sidebar's scope row, a pane's tab bar, the Tasks toolbar, Drive's top bar) are `ui::shell::BAR` (40 px) tall, so their lines meet across the sidebar divider (Hayden, t-ax8lu2ht). Page tabs and pane tabs are one tab: `shell::TAB` tall, `TAB_RADIUS` round, the `tab_selected` fill when selected and `tab_hover` under the pointer, no outline; only the text size differs. Rust uses `src/ui/shell.rs`; mods read `shell()` and the two tokens. A test holds the shipped page layouts' bars to `BAR` (`shipped_page_layouts_use_the_shell_bar`). A new page or a bar under the page bar takes these, never its own numbers.

## Chrome rows keep their size

Page bars and tab rows have a fixed height. Their column is `"resizable": false`, and `layout_sync` ignores a saved size whose parent can't resize, so an old drag can't bring a taller bar back. A test checks the shipped page layouts (`shipped_page_bars_cannot_be_resized`, `src/layout_sync.rs`).

## Side panels resize from their edge

Every side panel resizes like a layout divider (Hayden): a 6 px grab area on its edge with the row-resize or col-resize cursor, a 1 px `drag` line while hovered or held, a minimum width, and a double-click that goes back to the default. The width is kept per page, like a sidebar's. Hayden has had to ask for this on nearly every new panel (t-epxb6xua), so it is the default, not an option. Layout dividers do this in `src/window.rs` (`separator`, `reset_divider`). A panel inside a view is built with `ui::side_width::SideWidth` (`src/ui/side_width.rs`): a `Spec` with its shared.json key, side, default (px or a share of the view), minimum and largest share, then `panel(edge_id, get, cx)` for the box and `drag_listener` while `resizing()`. Drive's tree and comments column, the diff file tree, the task detail and the Runs and Inbox lists use it. The drag follows the pointer from the window's capture phase, so the pointer can leave the panel. `every_side_panel_resizes` fails on a column drawn at a fixed width with a border on its side.

## Where state goes

Which pages are open is app view state in shared.json (`page.tabs`), not layout files. A view (Tasks) is pane content in a tab's split tree, saved with the tab in its machine's core document like a terminal (`.hive/design-docs/composable-panes.md`); never a second list of tabs. Views read their data through daemon ops, and their items carry the machine they belong to (`.hive/design-docs/ktrlr-architecture.md`, "every feature is multi-machine").

## Shared components wear role tokens

A count, a chip, a section heading, a row's buttons and a code block look the same in every view and mod, because they name a role, not a base color (`add_component_tokens` in `src/settings.rs`; a theme may set any of them). Hayden compared the Approvals mod with Hive's applet (hc-pdqf3rbo, `.hive/reference/approvals-polish/`).

- Count: a filled `badge` pill with dark ink (`ui::count_badge`, mods `Badge`), beside a neutral icon, never a bare colored number.
- Chip: `chip`/`chip_foreground`, sentence case, never bright caps (`ui::chip` with `Tone::Neutral`, mods `Chip`). A chip that carries meaning takes a tone: "Recommended" is green `Tone::Success` (mods `tone: "success"`), as in Hive's Approvals applet (hc-bdnuf12r).
- Tags: one field of chips, never comma-separated text (`ui::TagInput`, mods `TagInput`). The Edit dialog (`src/session_edit.rs`) edits a session's or chat's name and tags together, as tight as the Rename prompt (hc-nkvw2nl6).
- Section heading: sentence case in `label`, never uppercase letter-spaced (`ui::section_label`, mods `SectionLabel`).
- A row's buttons: one filled `primary`, the rest `secondary`. A dialog's full-width call to action stays the warm `ui::Button` primary.
- Code blocks: `code` behind `code_foreground` text, set once for every TextView (`apply_theme`, `src/mods.rs`).
- The row the keys act on: a `focus` bar, `row_step` and accent text for a selection, a fainter bar for the keyboard's place (`ui::quiet_selection`, `ui::keyboard_focus`).
- UI text is the interface font, Inter (Hayden, approval #49), the Drive reader included: `settings::DEFAULT_UI_FONT`, bundled as static weights (Regular, Medium, SemiBold, Bold) because GPUI draws an embedded variable font at one weight. Never name a font on a view: inherit the window's `ui_font_family`, or `mono()` for monospace. Monospace only for terminals, code, diffs and ids.

## One owner per status, one scale per number

Hayden (2026-12-06 audit, `.hive/design-docs/2026-12-06-ui-component-consolidation.md`): the same status drew in different colours in different views, and the same tree acted differently in two places. Each kind of status has one owner, and every number a view draws has a scale.

- Status: `src/status.rs` owns every status's theme token, words, chip tone and rank: `AgentStatus`, `Level` (notifications), `PrState`, `CiState`, `FileChange`, `RunStatus`, `Link`. Parse the daemon's word (`AgentStatus::parse`) and ask it (`.token()`, `.label()`, `.tone()`); never `match` a status word to a colour in a view. Mods read the same table from `shell().status` (`theme()[shell().status.agent.blocked.token]`). A finished agent is `accent`; an agent that needs you is `blocked`.
- Needs you is not an error. A notification at level `needs` (an agent waits) is `blocked` amber; `error` (something failed) is `danger` red. Error text is `ui::danger()`, never `blocked`.
- Amber that is not a status (focus, the epic tone, a selected card) is `ui::warm()`.
- Marks: `ui::status_mark(status, size)` draws an agent's spinner, alert or check; `ui::status_mark::spinner` is the one spinner (turn `motion::SPIN`).
- Scales: `src/ui/tokens.rs` has `text` (CAPTION 11, DETAIL 11.5, BODY 12.5, FIELD 13, TITLE 14, HEADING 16; there is no 12, Hayden), `radius` (SM 4, CONTROL_SM 5 for a 20 px control, MD 6, CONTROL 7 for a 28 px control, LG 8, XL 10, DIALOG 12 for dialogs and floats; Hayden, #50), `fade` (DISABLED, INACTIVE, HELD), `Tint` (Wash, Fill, Edge via `tokens::tint`), `size` (row, list row, menu row, section header, icons) and `motion`. Name a step, not a number. Mods get them from `shell()`: a mod sets `const TEXT = shell().text;` and `const RADIUS = shell().radius;` once and writes `text_size(TEXT.body)`, `rounded(RADIUS.control)`. `tests/theme_colors.rs` fails on a literal text size, radius or fade in Rust and on a literal text size or an on-scale radius in a shipped mod; an off-scale value goes in its allowlist with a reason, never in silently.
- Tints in a mod: `tint(color, "wash" | "fill" | "edge")` from `ktrlr`, never alpha digits appended to a colour (`t.blocked + "26"`).
- Loading, failed and empty: hold a view's fetch in `ui::Load<T>` and draw it with `ui::load_note` (`Place::Pane` for a whole pane, `Place::List` inside a list). Empty is `empty_state` or `empty_hint`, never a view's own text.
- Bars: a bar under the page bar is `ui::shell::bar()`. A section's header is `ui::section_header`.
- A view that follows the daemon watches through `daemon::watch_view` (or `watch_view_in`, `on_counter`), never its own loop. Under test it does not watch; a test calls the view's handler.
- `tests/theme_colors.rs` fails on a status token named outside `status.rs` in Rust and on appended alpha in a shipped mod. Its allowlist says why for each line.

## No literal colours: every surface follows the theme

Hayden (t-tuo78rtl): Settings and toasts did not match the theme, and some mods kept their own dark palette in light themes. UI code and bundled mods name theme tokens (`c("name")` in Rust, `theme().name` in a mod), never `#rrggbb`, `rgb(0x..)`, `hsla(..)` or `Hsla::black()`. When a role has no token, add one to the theme, derived in `add_component_tokens` (`src/settings.rs`) so user themes need not set it: `danger` (from ansi1), `scrim` (dims the page under a dialog or slide-over), `shadow` (a popover's drop shadow), `info`, the component roles above.

- Text on a coloured fill (a session mark's letter, a program tile) uses the one contrast rule: `ui::button::ink_on` in Rust, `inkOn(color)` in a mod.
- A session mark's colour is the theme's own `ansiN`, not a fixed hue table.
- `tests/theme_colors.rs` fails on any other literal. Its allowlist is short and each entry says why: the theme presets, the win98 look, the vt missing-key sentinel, program identity colours, SVG masks, `ink_on`, the Windows close-button red. `"#00000000"` (no colour) is fine. A layout's own `colors` block is a look and is not code.

## Terminal names

A terminal row is named by one rule (`src/terminal_name.rs`, published as `display` on every pane): a rename wins, else the program when it is not the shell, else the cwd's last folder (`~` for home). Rows that would read the same get a dim second label (the cwd's parent path, or the machine). The default tab name "shell" is no rename. Rows in Pinned and in the Terminals section use it alike; do not name a terminal in JS or in a view.
