---
name: ui-design
description: ktrlr's UI conventions (Hayden's rules), one section per pattern (tree, flat list, menu, dialog, inline rename, drag, status, empty/load/error) with its component, keys, states and test, plus the principles (no layout shift, only real options, Hive's look, theme tokens and scales) and the shared surfaces (sidebar sections, shell bars, side panels, forms, documents). Use before you add or change anything people see in the ktrlr app, its shipped mods or layouts.
---

# ktrlr UI conventions

Hayden's rules for the app's look and behavior. Each pattern below names the component that does it, its keys, its states and the test that holds it: use the component, don't rebuild the pattern in a view. The longer list of his preferences, with how often he said each, is `.hive/design-docs/hayden-preferences.md` ("UI and interaction"); the consolidation that produced this layout is `.hive/design-docs/2026-12-06-ui-component-consolidation.md`.

How to use it: find the pattern your change touches, use its component, and run its test. If a rule here and the code disagree, the code's test wins: fix this file. When Hayden states a new rule, add it to the pattern it belongs to, with his words or the task id.

# Principles

## No layout shift: fade and disable, never hide

A control that can't act right now stays where it is, faded and disabled, with a tooltip that says why. Removing it moves everything next to it, which Hayden finds distracting.

- Page bar sidebar button: `defaults/mods/page-bar/main.js` (`sidebarButton`). On a page without a sidebar it is `button(..., false).opacity(0.4)` with the tooltip "This page has no sidebar", and it keeps the side of the last page that had one (`page-bar.sidebar-side` in shared state). The button is the page's one sidebar button: it folds a layout's `sidebar` node, or the sidebar a view draws itself (Drive's tree) which the page answers through `pageSidebar()`; the Drive page without a layout `sidebar` node draws no tree toggle of its own (Hayden, audit item 12). Every other Drive view (a pane, a split, a page with a layout sidebar) draws its own tree toggle in its top bar (`page_bar_folds_tree` is false), because a folded tree must always have a control (t-czx6kw2p). `layout.toggle|show|hide {id:"sidebar"}` and View > Toggle Sidebar act first on the focused pane's own sidebar (`OwnSidebar` in `ui/side_width.rs`: Drive, diff, workflow), then on the layout node, then on the Drive page's tree (`own_sidebar` in `window.rs`). A new view with a foldable sidebar implements `OwnSidebar` and keeps a visible control.
- Back and forward in the same bar disable in place (`button(..., enabled)`).
- Hover never moves anything: a hidden control keeps its place with opacity (`ui::hover_only`, `ui::hidden_on_hover`).
- Only hide something when it can never apply on this machine or platform (the window caption buttons on macOS).
- A whole section may go away when Hayden asked for it (Agents hides while nothing needs him: `hide_when_empty` on its layout block), never its header alone. The block, header and body, goes or stays together.

## Only real options

Menus list what works on this machine now. No "not installed" rows and no entries Hayden never uses.

- The new tab menu shows only agents that the installed check finds (`defaults/mods/new-menu/main.js`, `knownAgents()`).
- Views in that menu come from the feature registry (`features.json` `adds.views`, `viewKinds()`), so a feature that is off shows nothing.
- Every entry point asks the app's one gate: `viewKinds(spaceId)` (Rust `SessionView::fits`), which `tab.new` and `pane.split` also enforce. Tasks never shows where it can't open.
- No raw command ids as labels (`launcher.open`), and no parameterized or internal commands in menus built from the registry. Launchers live on keys and the palette, not in the split chooser.
- The plain Terminals space stays a standard terminal: its split icons split at once, no chooser.
- A failed action raises one toast, titled in words ("Couldn't do that"), never with an op name; the error is the body.

## Hive's look is the bar

When in doubt, match Hive: Linear-style tasks, Hive's sidebar, tabs, session tree and dialogs. The token map to Hive is `.hive/research/hive-theme-map.md`, and reference screenshots are in `.hive/reference/` and `.hive/screenshots/hayden/`. Before you call UI work done, put your screenshot next to the matching Hive screenshot and fix what differs. Screenshots come from a demo home (AGENTS.md, "Screenshots and videos").

## Theme tokens, role tokens and scales: no literals

Hayden (t-tuo78rtl): Settings and toasts did not match the theme, and some mods kept their own dark palette in light themes. UI code and bundled mods name theme tokens (`c("name")` in Rust, `theme().name` in a mod), never `#rrggbb`, `rgb(0x..)`, `hsla(..)` or `Hsla::black()`. When a role has no token, add one to the theme, derived in `add_component_tokens` (`src/settings.rs`) so user themes need not set it: `danger` (from ansi1), `scrim` (dims the page under a dialog or slide-over), `shadow` (a popover's drop shadow), `info`, `guide`, `row_step`, `pane_focus` (a focused pane's border, the accent at 55%; Hayden, t-ysgrrmqp), and the component roles below.

- Role tokens: a count, a chip, a section heading, a row's buttons and a code block look the same in every view and mod, because they name a role, not a base color (hc-pdqf3rbo, `.hive/reference/approvals-polish/`). Count: a filled `badge` pill with dark ink (`ui::count_badge`, mods `Badge`), beside a neutral icon, never a bare colored number. Chip: `chip`/`chip_foreground`, sentence case, never bright caps (`ui::chip` with `Tone::Neutral`, mods `Chip`); a chip that carries meaning takes a tone ("Recommended" is `Tone::Success`, hc-bdnuf12r). Tags: one field of chips, never comma-separated text (`ui::TagInput`, mods `TagInput`). Section heading: sentence case in `label`, never uppercase letter-spaced (`ui::section_label`, mods `SectionLabel`). A row's buttons: one filled `primary`, the rest `secondary`. Code blocks: `code` behind `code_foreground` (`apply_theme`, `src/mods.rs`).
- Scales: `src/ui/tokens.rs` has `text` (CAPTION 11, DETAIL 11.5, BODY 12.5, FIELD 13, TITLE 14, HEADING 16; there is no 12, Hayden), `radius` (SM 4, CONTROL_SM 5 for a 20 px control, MD 6, CONTROL 7 for a 28 px control, LG 8, XL 10, DIALOG 12 for dialogs and floats; Hayden, #50), `fade` (DISABLED, INACTIVE, HELD), `Tint` (Wash, Fill, Edge via `tokens::tint`), `size` (row, list row, menu row, section header, icons) and `motion`. Name a step, not a number. Mods get them from `shell()`: set `const TEXT = shell().text;` and `const RADIUS = shell().radius;` once and write `text_size(TEXT.body)`, `rounded(RADIUS.control)`. Tints in a mod: `tint(color, "wash" | "fill" | "edge")` from `ktrlr`, never alpha digits appended to a colour (`t.blocked + "26"`).
- Contrast: text on a coloured fill (a session mark's letter, a program tile) uses one rule, `ui::button::ink_on` in Rust and `inkOn(color)` in a mod. A session mark's colour is the theme's own `ansiN`, not a fixed hue table.
- Fonts: UI text is Inter (Hayden, approval #49), the Drive reader included: `settings::DEFAULT_UI_FONT`, bundled as static weights because GPUI draws an embedded variable font at one weight. Never name a font on a view: inherit the window's `ui_font_family`, or `mono()` for monospace. Monospace only for terminals, code, diffs and ids.
- Motion: animations run without a script and stop when not shown (`tokens::motion`; mods `.frames(...)`, `svg(arc).spin(ms)`, `.loop(...)`, `.transition(...)`). Timers are for data, not for drawing. One spinner: `ui::status_mark::spinner` (turn `motion::SPIN`).
- Test: `tests/theme_colors.rs` fails on a literal colour, a literal text size, radius or fade in Rust, a literal text size or an on-scale radius in a shipped mod, appended alpha in a mod, and a status token named outside `status.rs`. Its allowlist is short and each entry says why (theme presets, the win98 look, the vt missing-key sentinel, program identity colours, SVG masks, `ink_on`, the Windows close-button red). `"#00000000"` (no colour) is fine. A layout's own `colors` block is a look and is not code. `every_theme_draws_the_section_band_lighter_than_its_well` and `every_theme_draws_a_switch_knob_apart_from_its_track` check derived tokens in every theme.

## Mods share code through `ktrlr-ui`, never copies

Helpers more than one mod needs live in the built-in `ktrlr-ui` module (`defaults/ktrlr-ui/ktrlr-ui.js`, declarations locked in `api/`): `Rename`, `Reorder`, `formatShortcut`, `findNode` and the sidebar width helpers. Svgs that more than one mod or a Rust view draws live in `defaults/ui-icons/` and reach mods as `icons/ui/<name>.svg`. A mod is rebuilt in Rust when it needs real work, not as a sweep (Hayden, review answer 5). Tests: `scripts/ktrlr-ui.test.ts` fails on a copied helper, `tests/ui_icons.rs` on an svg path into another mod or one that does not ship.

# Patterns

## Tree

Every tree that nests uses one row (Hayden, t-dalo9ohv, after Zed's project panel): `ui::tree` (`src/ui/tree.rs`). A new tree takes one of its styles, or a new `Tree` const there, never its own padding.

- Session-like trees (sessions, chats, terminals, agents, and the Tasks, Schedules and Workflows sections) use `tree::SESSIONS`: a 4 px gap above each row, a 14 px inset, a 28 px terminal leaf under an L connector (`Tree::stem`, in `dim`), and no indent guides (Hayden, t-gyu0xfaq: he prefers the old tree for session trees, which reverses Phase 6.8's guides there). Row heights for windowing come from the style (`row_window::row_height`). The sidebar mod matches it (`rows.js`, the Agents helpers' line markers, the worktree rows).
- The Inbox section uses `tree::INBOX`: `SESSIONS` with a fold chevron on its folders (t-xctgeb18; a click on the row or Left and Right fold it, the daemon keeps the state per machine) and the chevron's place kept empty on an inbox, so its icon lines up under its folder's. No guides.
- File-system trees (Drive, file pickers, the diff pane's file tree) use `tree::FILES`: a fold chevron and indent guides. The Tasks list takes `tree::FILES`'s indent and chevrons but draws no guides (Hayden, t-u0z3xytq: "we don't need these tree lines in the tasks view").
- Indent step: `tree::STEP` (16 px) per level, icon and label aligned per level. Guides: a 1 px `guide` line per level, at the middle of the parent's first column (chevron or icon), the row's full height. Each row draws its own guides, so a parent's rows follow it with no gap; anything between them that is not a row (an error line) draws `guides(depth)` too.
- A machine is a label (`ui::section_label`) over its tree, not a level of it: the first level under it is depth 0. A repo, machine or folder group in the session tree is a band, not a level: its sessions sit at its inset, as in Hive (`.hive/screenshots/hayden/hive-sidebar-full.png`). Drive has no machine level; its machines come through the project picker.
- Selection is `ui::quiet_selection`, not Zed's outline: a box cuts through the guides and connectors. Session rows carry no fold chevron (fold from the menu or the keys) and no branch text (Hayden: it made the tree busy).

Keys (APG tree; `ui::list_nav::step` with `NavKey` from `nav_key`, `Edge::Clamp`): a tree moves a cursor beside the selection, so Drive doesn't load a document per key (Hayden, D2).

| Key | Does |
| --- | --- |
| Up, Down | move the cursor to the previous or next visible row |
| Home, End | first or last row |
| PageUp, PageDown | `list_nav::PAGE` (10) rows |
| Right | opens a folded row, then enters it |
| Left | folds an open row, else goes to the parent |
| Enter, Space | opens the row (the task, the document, the terminal) |

States: rest; hover (`row_step`); selected (quiet selection); keyboard cursor (`ui::keyboard_focus`, only while `list_nav::ByKeyboard` says the keyboard put it there; a click clears it); dimmed (stopped, offline). The cursor row scrolls into view (`scroll_to_item`).

Where: `src/window/session_tree.rs` (`tree_shape`, `terminal_row_body`, `session_tree_by_keyboard`), `src/tasks_view/tree.rs` and `list.rs`, `src/drive_view/`, `src/ui/file_tree.rs`, the Inbox section (`src/inbox_view/panel.rs`; it takes the keyboard on a page whose sidebar has no Sessions or Chats tree, `page_focus` in `src/window.rs`, t-4j1svdup).

Tests: `a_sessions_tree_draws_connectors_and_no_guides`, `a_row_draws_one_guide_per_level_above_it`, `a_files_guide_hangs_from_its_folders_chevron` (`src/ui/tree.rs`); `right_opens_a_folded_row_then_enters_it`, `left_folds_an_open_row_else_goes_to_the_parent` (`src/ui/list_nav.rs`); `the_session_tree_shows_its_cursor_only_for_the_keyboard`, `arrows_move_expand_and_collapse` (`src/sessions/tree.rs`); `the_tree_takes_arrows_enter_and_folds_and_a_click_clears_the_keyboard_mark` (Drive); `the_cursor_walks_the_visible_rows_and_folds_parents` (Tasks); `sidebar_rows_window`.

## Flat list

A flat list with a detail pane (Runs, the Inbox list) moves the selection itself, so the open detail follows the keys (Hayden, D2). Every flat list uses one selection look, the quiet one (Hayden, review answer 1, 2026-12-06); only tabs keep their own selected background.

- Component: `ui::list_row(id, group, height, selected)` with `tokens::size::LIST_ROW` (one line, 40 px: as tall as a `BAR`, so a list's bottom lines meet its detail header's, test `a_list_row_is_as_tall_as_a_bar_so_the_bottom_lines_meet_at_the_divider`) or `LIST_ROW_TALL` (a title and a second line). It draws `ui::quiet_selection` and the hover step.
- Keys: `list_nav::step` with `Edge::Clamp`: Up and Down move the selection, Home and End, PageUp and PageDown by `PAGE`. Letters stay with the list's search box when it has one.
- States: rest, hover, selected, faded (offline, `fade::INACTIVE` with a tooltip that says why). The selected row scrolls into view.
- Where: `src/runs_view.rs`, `src/inbox_view/`.
- Tests: `a_flat_list_moves_and_clamps_at_its_ends`, `a_page_moves_by_its_rows_and_lands_on_a_row_it_may` (`list_nav`); `the_list_keys_move_the_selection` (Runs); `the_reading_keys_move_through_what_the_search_and_sort_show` (Inbox).

## Menu and popover

A menu or popover opened from a button hangs below that button, left edges aligned, and flips above it when the window has no room below. It never opens at the pointer and never covers its button. Only a right-click context menu opens at the pointer.

- Placement: one function. `ui::popover::place(MenuAt)` hangs a Rust popover from its button (gap `popover::GAP`, window margin `popover::MARGIN`), and `popover::room` caps a list to the room on the side it opens. `ui::menu`, `FilterMenu`, `QueryField` completion and `ui::Select` go through it, and `position_popup` for mods is `place` too, so a new popover keeps no gap, margin or flip rule of its own. Track the button with `ui::Anchors::track(key)` (the button is `relative()`) and open with `anchors.below(key, pointer)`.
- Mods: `openOverlay({ kind: "popup" })` without `at` from a click handler hangs from the clicked element (`ktrlr_shell::clicked`). Pass `at` only for a right-click menu or a fixed place. A popup sizes to its content: no caller passes a computed `height`; an explicit one is only a cap.
- Rows: every menu row is 28 px (`tokens::size::MENU_ROW`, mods `shell().row.menu`; Hayden, D1). A row with a second line keeps its own height (`Select` 36, the palette's rows 40); the Filter menu's rows have one line, so they are 28 too (`one_line_rows_are_menu_rows`, `src/ui/filter.rs`; Hayden, item 35). A popup that lists rows takes no height at all and fits them (the + menu's `newMenu`). One highlighted row: the keyboard cursor wears `selected`, hover the lighter `hover`.
- Rust menus: `ui::menu` plus a `ui::MenuList` the owner keeps beside its menu state (fresh on every open) and feeds from its key handler while the menu is open, taking the focus when it opens. A pick (click or Enter) runs `on_select` and then closes, so a caller adds no close of its own. ⋮ on a row opens the same menu as its right-click, hung from the button (one definition: `row_menu` in `src/window/session_tree.rs`).

Keys (APG menu; `list_nav::step` with `Edge::Wrap`):

| Key | Does |
| --- | --- |
| Up, Down | previous or next item, wrapping, skipping headers and dividers |
| Home, End | first or last item |
| a letter | the next item that starts with it, wrapping |
| Enter | picks the item under the cursor |
| Esc | closes |
| a modified key | left to the owner |

Tests: `the_popover_hangs_below_its_trigger_and_flips_above_near_the_window_bottom` (`src/ui/popover.rs`); `down_and_up_skip_rows_that_are_not_items_and_wrap`, `a_letter_jumps_to_the_next_item_with_that_initial_and_wraps`, `enter_picks_the_item_under_the_cursor_and_nothing_without_one` (`src/ui/menu.rs`); `a_menu_wraps_past_its_ends` (`list_nav`); `the_filter_menu_takes_arrows_enter_and_escape` (Runs), `a_context_menu_takes_arrows_enter_and_escape` (Drive), `the_file_menu_takes_arrows_and_enter` and `the_file_menu_hangs_from_its_button_and_esc_closes_it` (Diff); `keys_move_by_item_and_the_scroll_index_counts_the_headers` (`Select`).

## Pick one of a few options

Two looks, by job (Hayden, UI audit item 19, pick B; Hive does the same):

- Underline: picks a panel's scope, what the whole panel is about. The command palette's All, Go to, Actions and Keys. Text with an amber 2 px underline under the chosen one, which keeps its height on every tab.
- Segmented: filters what a view shows. `ui::segmented` and `ui::segment` in Rust; a mod draws the same box (the bell's All, Finished and Other in `defaults/mods/notifications/main.js`: `border` outline, `radius.lg`, 2 px inside, 24 px segments in `radius.md`, `raised` when chosen). Tasks' status control and the New Session switch are segmented too.

Never a third look: no filled accent pill. A list that can grow is a `Select`, not either of these.

## Palette

Every group heading in the command palette is one quiet style: sentence case, `muted` semibold at `text::DETAIL`, with a dim second part (a session's repo and branch), and no tile. Chats are a group of their own. Rows that read the same carry a dim second label from the pane's `detail` (`terminal_name::details`). The mode row and the search line are `shell().bar` tall. Test: `scripts/palette.test.ts`.

## Dialog

Every dialog puts its buttons in the same order, as macOS does: Cancel (or the dismissing action) on the left, the primary action on the right (Hayden, hc-ikq30o6j). A dialog has a header with an X. No list in it stays open by default. Dialogs stay one column; sections are for panes.

- Component: `ui::Dialog` (`src/ui/dialog.rs`): scrim and panel, a header (icon tile, title, `.trailing()` controls, X), the body, an `.error()` band and the footer's `.actions(cancel, primary)`. Every Rust dialog uses it: New Session (`src/new_session.rs`, the worked example), Edit (`src/item_edit.rs`, a session's or chat's name and tags together, hc-nkvw2nl6), the confirms (`src/confirm.rs`) and the session risk dialog (`src/session_risk.rs`).
- Sizes: a form is 520 px, its Cancel fits its label and the primary fills the rest of the footer; a confirm (a short question, "Close 1 terminal?") calls `.narrow()`: 400 px, both buttons sized to their labels at the right. `Dialog` sets these widths; callers never `.grow()` a dialog button. A destructive answer passes `.danger(true)`, which makes the primary red.
- Mods: `defaults/mods/prompt` adds Cancel first, then the primary. Do the same in a new mod dialog.
- A dialog of pages, as Settings, grows with the window (Hayden, t-d7g80z2g): a share of it (`width: 0.8, height: 0.85`) held by `minWidth`/`maxWidth`/`minHeight`/`maxHeight`, and a fixed height so switching pages never resizes it. The pages scroll inside, their column capped (`PAGE_WIDTH` in `defaults/frame/settings/main.js`) and centered, so a wide window doesn't stretch a row's label away from its control. The spec is `app.settings` in `src/window.rs`.
- Settings' page list is grouped (Hayden, t-hm4bt0my): each page in `SECTIONS` names a `group` from `GROUPS`, the nav draws a `SectionLabel` heading per group with a shown page, and Up and Down walk every page across groups while no field has the keyboard (`defaults/frame/settings/main.js`). A new page picks its group; it never adds a flat row. A Filter row (the sidebar-row style, `BAR` tall) stays over the scrolling list and filters every page by title or plugin id; a group with no match goes, heading and all. Plugin entries carry count badges in status tones (`shell().status.level` error and needs), summed on the Plugins heading; core pages keep their dots.

Keys (`dialog::key_answer(key, modifiers, enter_types)`, called from the owner's keystroke interceptor, since `Dialog` has no focus):

| Key | Does |
| --- | --- |
| Esc, a click on the scrim | cancel (`.on_dismiss()`) |
| Enter | the primary action |
| Cmd+Enter (Ctrl+Enter off macOS) | the primary action when a text area takes Enter as a newline; the key chip shows on the button |

States: ready; primary disabled (faded, `fade::DISABLED`) until the form is valid; working (the primary says so); failed (the `.error()` band, the dialog stays open with what was typed).

Tests: `esc_cancels_and_enter_confirms_unless_a_text_area_types_it`, `a_form_dialog_fills_its_footer_with_the_primary_and_a_narrow_one_keeps_both_right` (`src/ui/dialog.rs`); `a_failed_create_stays_in_the_dialog_plainly`.

## Inline rename and row actions

A terminal or session does the same things wherever it shows: a sidebar row, a tab. A double-click renames it in place, an X on hover closes it, and right-click offers Rename and Close. A terminal alone in its tab renames the tab, so both places show one name, and the tree lists terminals in tab order so moving one moves the other.

- Rename edits the label where it stands, as in Hive (`.hive/reference/inline-rename-hive.png`): the same font, size and spot, the text selected, a cursor, no box, border or padding, and nothing beside it moves. The field is as wide as its text and stops where the row ends. Component: `ui::inline_edit` (`src/ui/mod.rs`) in Rust, `Rename` from `ktrlr-ui` in mods.
- Keys: Enter or a click elsewhere saves; Esc keeps the old name.
- Row actions sit in the row's trailing slot, as in Hive (`.hive/reference/hive-session-row-actions.png`), on hover only (`ui::hover_only`), and the row's trailing status fades out under them (`ui::hidden_on_hover`), never overlaps. A session row shows + (add a terminal or agent) and ⋮, and a stopped session its Start left of them; a terminal row shows ⋮ and its X. A session has no X: Recycle lives in its menu. Every row with a context menu has ⋮.
- Names: a terminal is named by one rule (`src/terminal_name.rs`, published as `display` on every pane): a rename wins, else the program when it is not the shell, else the cwd's last folder (`~` for home); rows that would read the same get a dim second label. A tab's name is `TabInfo.label` (`src/tab_label.rs`). Never name a terminal or a tab in JS or in a view.
- Where: `row_actions` in `src/window/session_tree.rs`, `defaults/mods/session-tabs/main.js`, `TerminalRows` in `defaults/mods/sidebar/terminals.js`.
- Tests: `tree_rows_rename_in_place_and_close_like_their_tabs`, `a_page_tab_renames_from_a_double_click_or_its_menu`, `a_rename_beats_the_program_and_the_folder`, the `tab_label` unit tests.

## Drag

Every drag affordance uses the theme's `drag` token: the Agents panel's blue, the accent unless a theme sets `drag`. Never `accent` or a hex value for a drag state. Rust: `c(settings::DRAG)`; mods: `theme().drag`.

- A row in hand is the whole row, lifted: the row itself at 90% opacity (`fade::HELD`) with a 1 px `drag` border, never a small chip. Rust: `ui::lifted_row` (the session tree's `TreeDrag`); mods: the held row in `defaults/mods/sidebar/terminals.js`.
- Drop lines: a 2 px `drag` border on the side the row lands. Session tree: `row_reorder` (gpui's `on_drag` / `drag_over` / `on_drop`); Pinned: `pin_reorder` with a `PinDrag` nothing else accepts, keeping the new order until the daemon's `pins` event; session and chat rows: `session_reorder` with a `SessionDrag` that lands only in its own repo or workspace group, among rows as running or stopped as it (`tree::group_slots`, `dropped_order`), the order kept in `kv` on the group's machine (`ktrlr.session_order`); mods: `defaults/mods/sidebar/spaces.js`. Inbox section: `InboxPanel::draggable` with an `InboxDrag` nothing else accepts; the pointer's zone on the row (`zone_at`: a folder's top and bottom quarters order it, the middle drops inside, an inbox splits in two) draws a 2 px line above or below, or a 1 px `drag` border around a folder, only where `drop_plan` finds a move; the list shows the new order at once and the daemon keeps it (`inbox.update` and `inbox_folder.update` `before`). Section headers: `src/window/section_drag.rs`.
- Tabs: `Reorder` from `ktrlr-ui` (page-bar, session-tabs); the tab in hand gets a `drag` border, and a bar that sets its own border after `tab()` asks `reorder.held(id)`.
- Dividers and edges: layout dividers' `hover` and `active` default to `drag` (`Divider::color_for`, `src/layout.rs`); don't set them in a shipped layout. A resizable boundary without a divider (pane gaps, side panels) draws a 1 px `drag` line while hovered or held (`separator`, `src/window.rs`). Pane grip and drop target: `src/window/pane_drag.rs`.
- Tests: `drag_follows_the_final_accent_unless_a_theme_sets_it`, `dividers_light_up_in_the_drag_color_unless_given_their_own`, `dragging_a_pinned_row_sends_pin_move_with_the_row_it_lands_before`, `dragging_a_session_row_stores_its_groups_new_order`, `dragging_a_row_onto_another_draws_the_line_and_a_drop_sends_the_move` (Inbox), `a_drop_that_loops_crosses_machines_or_changes_nothing_has_no_plan`, `dragging_a_tree_terminal_moves_its_tab`, `a_tab_dragged_off_the_shipped_tab_bar_joins_a_split`.

## Status

The same status draws the same way everywhere, because each kind has one owner (Hayden, 2026-12-06 audit).

- Owner: `src/status.rs` holds every status's theme token, words, chip tone and rank: `AgentStatus`, `Level` (notifications), `PrState`, `CiState`, `FileChange`, `RunStatus`, `Link`. Parse the daemon's word (`AgentStatus::parse`) and ask it (`.token()`, `.label()`, `.tone()`); never `match` a status word to a colour in a view. Mods read the same table from `shell().status` (`theme()[shell().status.agent.blocked.token]`).
- Meaning: a finished agent is `accent`; an agent that needs you is `blocked` amber. Needs you is not an error: a notification at level `needs` is `blocked`, `error` (something failed) is `danger` red, and error text is `ui::danger()`, never `blocked`. Amber that is not a status (focus, the epic tone, a selected card) is `ui::warm()`.
- Chips: a pill (full radius, as in Hive), and the tone says what the chip means (Hayden, 2026-12-08, Tasks 26): `Tone::Accent` (the theme's `accent`) is an epic's progress; `Tone::Outline` is a link to something else (a parent epic); `Tone::Neutral` is a label (tags); a session chip takes its session's status tone from `src/status.rs`; `Tone::Danger` is Blocked. `Tone::Warm` is amber for a status that needs you or is pending (`AgentStatus::Blocked`, `Level::NeedsYou`, `CiState::Pending`, `Review::Required`, `PrState::Merged`), set only by `status.rs`; a view never picks it. Tests: `a_chip_is_a_pill`, `accent_draws_the_themes_accent_and_warm_draws_the_amber_status_colour` (`src/ui/mod.rs`).
- Marks: `ui::status_mark(status, size)` draws an agent's spinner, alert or check. Only a status brightens an icon in the sidebar.
- Tests: `every_agent_status_round_trips_and_ranks_blocked_first`, `needing_the_person_and_failing_are_different_colours`, `the_mod_table_has_every_family_and_word` (`src/status.rs`); `tests/theme_colors.rs` for status tokens outside `status.rs`.

## Empty, loading and error

A view says what it is waiting for, what failed and what is missing in one shared way, and a failure never shifts the rows under it.

- Load: hold a view's fetch in `ui::Load<T>` and draw it with `ui::load_note` (`Place::Pane` for a whole pane, `Place::List` inside a list). A failed read keeps the last good list and tries again on the next news.
- Empty: `ui::empty_state` (a pane: title and a hint, such as how to make the first item) or `ui::empty_hint` (a section or list: one quiet line at a row's place), never a view's own text.
- Remote errors: a machine that can't be reached shows in one strip at the bottom of its list, "Couldn't connect to <machine>" (or "N machines unreachable") with the full error on hover, never as wrapped text in the list (Hayden, t-nmb7fcyx). A machine that is down may keep its group row, dimmed, with no message on it. Component: `ui::connection_strip` (`line(machine, error)`, `strip(id, lines)`); Drive's tree (`banners`) and the Inbox panel (`Listing::strip_lines`) use it.
- Following the daemon: a view watches through `daemon::watch_view` (or `watch_view_in`), never its own loop. Under test it does not watch; a test calls the view's handler.
- Tests: `a_reply_becomes_ready_or_failed` (`src/ui/load.rs`); `a_failed_read_says_so_and_keeps_the_last_list`, `a_failed_list_read_tries_again_on_the_next_news`; `an_empty_drive_says_so_instead_of_loading`, `a_failed_load_offers_retry_and_a_reconnect_reads_everything_again`, `an_unreachable_machine_shows_in_a_strip_under_the_tree_without_moving_it` (Drive); `sidebar_empty_hints_take_a_rows_place`.

# Surfaces

## Sidebar sections

The sidebar is a stack of sections: the titled children of the `sidebar-lists` column (Pinned, Terminals, Sessions, Agents, Chats, Tasks, Schedules, Inbox, Workflows). A new section is a block with a `title` there, from a layout or a mod; nothing else lists them.

- Header: a full-width band (`section_header` token, `SECTION_HEADER` = 34 px in `src/ui/tokens.rs`, `HEADER_HEIGHT` in sidebar) with a 1 px `border` line below, the title in 12.5 px `foreground`, its buttons, then the count (`dim`) and the fold chevron at the far right, inset 16 px. The rows sit in a recessed well (`section_body`, set as `background` on each section block in the layout), and the next band closes the well, as in Hive (`.hive/screenshots/hayden/hive-sidebar-recessed.png`). The band is always the lighter one: `add_component_tokens` takes `chrome` and the page and makes the lighter one the band. Rust: `ui::section_header`; JS: `heading` in `defaults/mods/sidebar/main.js`. Keep the two the same.
- Rows have one shape in every section, Pinned's (Hayden, hc-xl3hsx0u): square corners, full bleed, the `tree::SESSIONS` row (30 px with 4 px above each, a terminal leaf 28 px with none), nothing more above the first and 4 px under the last, so a list sits 4 px from both rules; only an empty section's help line keeps 8 px under it (`tokens::size::SECTION_ROWS_END` and `SECTION_HINT_END`, `ROWS_END` and `HINT_END` in rows.js; Hayden, t-cr34cek8, which undoes t-ax8lu2ht's extra room), text inset 14 px (+16 per level) and 12 px on the right, hover `row_step`, selection by `quiet_selection`. Machine, tag and Agents group headers take the same box with their quiet 11.5 px label. Sessions and Chats use Hayden's D1 (t-8bishrsw, `design-docs/sidebar-hierarchy-v5-2026-12-07.html`): a repo or workspace group is a quiet label, not a row of its own weight: the name as typed (sentence case, never uppercased or letter-spaced), one tone (no dim owner), `muted`, semibold, at `text::DETAIL`, with no letter tile, no count and never a colour, on a 26 px row (`row_window::GROUP_ROW`) at the 14 px inset. Groups take no colour at all: there is no group Color row or `group.color` (Hayden dropped it twice; old `ktrlr.group_color` kv records are ignored). Each group but the first (or one right under its machine's label) gets 14 px above it in place of the 4 px gap (`row_window::GROUP_SPACE`, `sessions::tree::spaced_groups`; Hayden likes the gap), with no rule between groups. A session's name sits `SESSION_LEAD` (10 px) in from its group's label, 24 px from the sidebar's edge, with no reserved slot ahead of it; its 8 px colour square sits at the row's end, after a stopped row's zzz, and hides on hover like the zzz. Its terminals and panes hang one level under the name: their connector's column starts at the name's left edge (`terminals_hang_from_the_name` tests the name's offset, the square's side and the connector). A row's hover actions (Start, +, ⋮, X) sit in one overlay at the right, 2 px apart: none of them sits in the row's flow, where a hidden status would push it away. No tooltip on a plain row. Rust: `tree_shape` and `terminal_row_body` in `src/window/session_tree.rs`; mods: `defaults/mods/sidebar/rows.js`. Rail cells (the folded sidebar) stay rounded icon buttons.
- Keep the sidebar clean (Hayden, t-xcc7zfpx): no new per-row mark, badge or status text on a sidebar row unless Hayden asks for it. Put new per-session state where the session is open (the status bar, the branch selector, a panel). The git-state mark (adeb9276) came off for this reason.
- A click on a header folds the section (`layout.collapse`); the chevron points down when open and right when folded, and always shows. Right-click opens the Sections menu: show or hide each section, then Move up and Move down (only the moves that exist). Drag a header to move the section. Visibility, folds and order are layout clicks (`layout.toggle`, `layout.collapse`, `layout.move`), so each page keeps its own across restarts; never write them to config files.
- Icons (Hayden, t-hz8h3ox3: sizes must not vary, and no `+` is white or bold): sizes come from `src/ui/sidebar_icons.rs` (Rust) or `defaults/mods/sidebar/icons.js`, never a number: header actions `HEADER_BUTTON` 22 / `HEADER_ICON` 14, fold chevrons `CHEVRON` 12, row action buttons `ROW_BUTTON` 20, every icon on a row `ROW_ICON` 14. The top bar and footer are chrome and keep `CHROME_BUTTON` / `CHROME_ICON`. Colour: `dim` at rest, `foreground` with the `hover` fill; only a state brightens one (a filter that is on, an agent's status). Rust buttons: `sidebar_icons::header_button` / `row_button` (or `_frame` for an icon that shows a state); hover brightening goes through `button_icon`'s group, because a gpui SVG draws in its own colour.
- The filter bar (Code tab filter) is a sidebar row, not a bordered field: search icon, "Filter" with the grammar in its tooltip, the X, then Filter and Views as header icons, `SECTION_HEADER` tall with the 16 px inset (`QueryField::sidebar`).
- Tests: `every_theme_draws_the_section_band_lighter_than_its_well`, `sidebar_icons_follow_one_spec`, `sidebar_terminal_rows_match_the_pinned_rows`, `sidebar_rows_window`.

## Shell bars, chrome rows and side panels

- One shell on every page: the page bar and every bar right under it (the sidebar's filter row, a pane's tab bar, the Tasks toolbar, Drive's top bar) are `ui::shell::BAR` (40 px) tall, so their lines meet across the sidebar divider (Hayden, t-ax8lu2ht). A bar under the page bar is `ui::shell::bar()`. Page tabs and pane tabs are one tab: `shell::TAB` tall, `TAB_RADIUS` round, `tab_selected` when selected and `tab_hover` under the pointer, no outline. Mods read `shell()`. Test: `shipped_page_layouts_use_the_shell_bar`.
- Chrome rows keep their size: page bars and tab rows have a fixed height, their column is `"resizable": false`, and `layout_sync` ignores a saved size whose parent can't resize. Test: `shipped_page_bars_cannot_be_resized` (`src/layout_sync.rs`).
- Side panels resize from their edge (Hayden, t-epxb6xua: he asked for this on nearly every new panel, so it is the default): a 6 px grab area with the resize cursor, a 1 px `drag` line while hovered or held, a minimum width, and a double-click back to the default; the width is kept per page. Layout dividers do this in `src/window.rs` (`separator`, `reset_divider`). A panel inside a view uses `ui::side_width::SideWidth` (`src/ui/side_width.rs`): a `Spec` with its shared.json key, side, default, minimum and largest share, then `panel(edge_id, get, cx)` and `drag_listener` while `resizing()`. The drag follows the pointer from the window's capture phase. A mod's panel uses `SideWidth` from `ktrlr-ui` (`defaults/ktrlr-ui/ktrlr-ui.js`), the same edge, limits and shared.json shape; Settings' section list is the worked example (t-d7g80z2g). The edge is deferred so it paints over the rows beside it; the window's overlays draw in `ui::layer::overlays`, one deferred layer above it, so a dialog or popup covers the edge and takes the pointer there (Hayden, t-5240dsz3). Anything new that floats over the page goes through that layer or a higher priority. Tests: `every_side_panel_resizes` fails on a column drawn at a fixed width with a border on its side; `scripts/ktrlr-ui.test.ts` drives the mod helper; `an_overlay_over_a_side_panels_edge_hides_it_from_the_pointer` holds the layer order.

## Forms

Build forms from `src/ui/`, in Hive's style, compact; `src/new_session.rs` is the worked example. Put data loading behind a trait so a `#[gpui::test]` can drive the keys with a fake.

- Widgets: `field`, `search_field`, `text_area`, `control`, `chip`, `icon_button`, `segmented` (`src/ui/mod.rs`); `form_field`, `text_field`, `text_area_field` (`ui/form.rs`: a label with an optional "(optional)" suffix and the warm focus ring); `Button` (`ui/button.rs`: `Primary`, warm accent with a `.kbd()` chip, `.grow()` fills a row outside a dialog; `Secondary`, outlined; disabled buttons fade). A toolbar of actions is `Button::icon(id, Icon, tip, kind)` (Hayden, t-vlyspr25): a 28 px square named by its tooltip, its own Tab stop that Enter or Space clicks, one `Primary` in the row, a delete set apart with `.danger_ink()`; `.with_icon` puts an icon before a label and `.selected` marks a picked option. Text sizes: title 14, labels 12.5, field text 13, row details 11 (`.hive/reference/new-session-side-by-side.png`).
- `Select` (`ui/select.rs`): a closed control that opens a popover list; use it, not a segmented row, for a list that can grow. `.searchable()` adds a search box that typing on the closed control opens. Rows can carry a `.detail()` line and a `.disabled(note)`. The owning form forwards keys to `handle_key` from a keystroke interceptor, because inputs take Esc, Tab, Enter and the arrows as actions.
- Long forms are sections (Hayden, t-fycp7ivl, after Tailwind's settings forms): each section a row with its title and a one-line description on the left and its fields on the right, a thin `border` rule between sections; below `form_section::BREAKPOINT` (640 px of the pane, not the window) each title stacks above its fields. Use `ui::form_section` (`Columns`, `columns.probe()`, `sections(columns.stacked(), [Section::new(...)])`); `src/workspace_view/mod.rs` is the worked example. Split a section when a tall field would push the next group off the first screen.
- Settings rows sit in a card, as Settings > Features draws them (Hayden, t-z2h2zzgi: he likes it and wants it reused): one bordered card, each row a title with its description under it on the left and the control flush with the card's right edge, a rule between rows. Rust: `ui::setting::card` and `ui::setting::row` (`src/ui/setting.rs`; the workspace editor's Tools lists); the settings frame's `card()`/`row()` read the same sizes from `shell().setting`. Don't put a control in a fixed column unless the page lines up controls of one kind (the Look and Drive steppers). A control hugs its content and sits at the right of its slot, column or not: the stepper is `flex_none` and the column is `justify_end` (Hayden, t-nynxhpa4: a stepper stretched across the column looked wrong).
- On/off is a switch, never a checkbox (Hayden, t-fycp7ivl): `ui::Switch::new(id, on).disabled(..).label(..).on_change(..)` (`src/ui/switch.rs`); mods use gpui-base's `Switch` around `SwitchFace.new(id, { on })`, sized by `shell().switch`. Tab reaches it, Space and Enter flip it, a disabled one fades in place. The label goes before it in a toolbar and after it in a list of options. A row that is itself the focus stop wears `ui::switch::face(on)` alone. Checkboxes stay where ticking builds a set: a filter's values, Settings > Notifications' events and kinds, Diff's per-file viewed marks.
- Filters show in one place, the list's query text (Hayden): `ui::QueryField` (`src/ui/query_field.rs`) is the field, X, Filter button, two-level dropdown and completions in one. The dropdown is a builder for the text: ticking a value writes its token (`repo:`, `status:`, `tag:` ...), unticking removes it, editing the text moves the ticks. No chips row and no separate Clear. The field colours the tokens (an unknown key underlined in red) and completes keys, then values. The syntax is the one agents use. The owner gives it a `Grammar` and `FilterField`s and listens for `QueryEvent::Change`; Tasks (`src/tasks_view/query.rs`) and the Code sidebar (`src/sessions/filter.rs`) use it. Keys: arrows move, typing searches, Enter enters a field or toggles a value, Space toggles when the search is empty, Esc goes back a level and then closes; `F` opens it when no text field has the keyboard. Tests: `the_dropdown_toggles_values_in_place`, `each_key_narrows_by_its_own_field`.
- A search field's placeholder is a few words that fit the field at its narrowest ("Filter", "Search or filter", "Search"), never the grammar: a narrow pane cuts it mid-word. The grammar goes in the tooltip, `QueryField::hint` for a boxed field and `QueryField::sidebar` for a sidebar row (Tasks, Inbox, the Code filter).
- Text areas where people write: comments, prompts and other free text get a multi-line `ui::text_area`: Enter types a newline, Cmd+Enter (Ctrl+Enter off macOS) sends, and the hint says so (`src/tasks_view/detail.rs`).

## Documents

Rendered documents (Drive's reader, and any view that reads Markdown at length) take their type from `src/markdown/typography.rs`, which follows Hive's Drive reader (t-28fjophh), checked against Tailwind's prose, GitHub and Butterick (t-vf5y9tm0, `.hive/research/2026-12-06-drive-reader-typography.md`). Change a value there, never on a view.

- Every Markdown caller renders through `src/markdown/` (t-b90rbfo3): `markdown::reader` with `reader::Options` for documents, `markdown::Body` for short bodies, and `markdown::body::for_mods` behind mods' Markdown TextViews. Hive's fences, mermaid cards, highlighting, copy buttons and document links come from there. `tests/markdown_callers.rs` fails on a bare `TextView::markdown` outside `src/markdown/`.
- People tune four numbers, in settings.json `drive.reader` and Settings > Drive, live: `text_size` 15, `line_spacing` 1.6, `paragraph_spacing` 0.75 of the text size, `width` 680. Everything else is relative to `text_size`. Don't add a setting a reference reader doesn't offer.
- Each view has its own text size (Hayden, t-hr7r9s4i: feeds and memories read smaller than Drive): settings.json `markdown` (inbox 13, memories 13, conversation 14, tasks 13), stepped in Settings > Look > Markdown text size. A view passes `markdown::reader::settings_for(Surface::...)` to `Body::long_form`, or sets that size on the element around a compact body, so the renderer never picks a view's size from one global. A new view that renders Markdown gets a `Surface` and a key there.
- The conversation composer follows Hayden's reference (t-8v2ss51p): one `raised` box with the text on top and a control row inside it (`+`, model and mode chips, then a filled `foreground` send square with an up arrow, faded with nothing to send). Under the box, outside it, a quiet `text::DETAIL` context line: repo or workspace, machine and subagents, wrapping onto a second row in a narrow pane. No letter badge, branch, changes or folder there: the status bar shows the branch and changes, and Hayden found the badge and folder not useful (t-ab80b7bk). Session facts go in that line, not in a side card (t-vxhjrryp: a card breaks up the flow). The turn's activity line (what the agent does, its clock, Stop) is the transcript's last row while a turn runs, never a band above the composer: a band kept room and hid what scrolled under it (Hayden, t-ab80b7bk; `tail_row`). Attached files sit above the text as a wrapping row of small pills (Hayden, t-84ydou9k): a `foreground` `Tint::Fill` (the `chip` fill is the box's own `raised` and vanishes there), a tiny thumbnail or file-type icon, the name cut in the middle so its end stays (`attach::short_name`), the full path as the tooltip, and an x that shows on hover and keeps its place (`file_badge`). Rust: `composer_box` in `src/conversation_view.rs`, `context_line` in `src/conversation_view/session_info.rs`.
- Body text in `prose`, a step under `foreground` (`settings::PROSE_INK`, 0.86 of the way from `surface`; Hive's `muted` body at 0.6 read too dim to Hayden, t-vf5y9tm0), and bold in Inter SemiBold in full `foreground`, so bold stands apart by ink and weight (Hayden, t-qf1g2929, option B4). He was unsure about the darker body: if it reads dim, set `PROSE_INK` to 1.0 and bold stands apart by weight alone (option B1, the fallback). Never tint bold with the accent: links and inline code already use it. Quotes and list markers `dim`. Headings 1.6/1.3/1.12/1.0/0.93 of the body at line height 1.3; h1 Bold with a `border` rule under it, h2 to h4 SemiBold, h5 and h6 Medium; h1 to h3 `foreground`, h4 `muted`, h5 and h6 `dim` (option H1). No uppercase headings (GPUI has no letter spacing) and no indented sections.
- Inline code stands out (Hayden): a chip in the `inline_code` tint with 5/1 px padding and radius 4, its own `inline_code_foreground` ink, at 0.86 of the body; never the `code`/`raised` fill, which vanishes on dark themes. Code blocks at 0.86 of the body, line height 1.5, 12/14 px padding, radius 7, a 1 px `border` rim. Tables are rules between rows, no column lines, a quiet `dim` header with no fill.
- A `glossary` fence draws as a definition list in the fence frame (term semibold, aliases, avoid, code and see in `dim` `text::DETAIL`), and a body marks its terms through `markdown::glossary::wire`: the word in `foreground` with a 1 px `dim` underline and the short definition as a `ui::Tip`, never the link colour (t-pwjeg34t). The Drive reader marks the terms `glossary.match` names for the document (project, shared and its own) as a range highlight: a dotted `dim` underline with the tip on hover (`RangeHighlight::underline` and `tooltip`, `term_marks` in `src/drive_view/comments.rs`), because its source must stay the document's for comments and search. A `use:` fence draws "Terms in this document" under a `section_label`.
- The whole pane scrolls the document, margins included, and the text runs to the pane's bottom edge (`reader::column`). The document ends with ten lines of room after its last line, so its end scrolls up off that edge (Hayden, t-habmgjjo; `reader::document` and its end block). GPUI has no letter spacing, so Hive's tracking is the one open difference.

## Where state goes

Which pages are open is app view state in shared.json (`page.tabs`), not layout files. A view (Tasks) is pane content in a tab's split tree, saved with the tab in its machine's core document like a terminal (`.hive/design-docs/composable-panes.md`); never a second list of tabs. Views read their data through daemon ops, and their items carry the machine they belong to (`.hive/design-docs/ktrlr-architecture.md`, "every feature is multi-machine").
