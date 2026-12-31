# ktrlr: drive the person's window

Ktrlr shows sessions, tabs and panes. herdr-core (`hc`) runs their terminals
and keeps them alive when the window closes. Use `ktrlr` only to change
what the person sees. For starting, reading, messaging, waiting on or cleaning
up agents and programs, read `hc --skill` and use hc.
Your terminal address is `$HC_TERMINAL_ID`; it is not a pane ID.

## Inspect before acting

```sh
ktrlr ls          # spaces > tabs > terminals, including pane IDs
ktrlr status      # current layout, focus, overlays, the window's dialogs, zoom, file/mod errors and warnings
ktrlr commands    # available commands, arguments and descriptions
```

`ls` and `status` talk to the running window, not a new app. `commands`
prints the built-in command list even without an open window. Do not launch bare
`ktrlr` to inspect it: that opens or raises the window. Do not stop,
signal or restart the person's app or core. A window closing does not kill
its terminals.

`app.check_updates` checks for newer releases. Settings reports "Up to date"
only after a successful check; on failure, check the connection and retry.
The core follows the app: an app update brings herdr-core to the version it
pins. A package-managed core is left to its package manager.
Dismiss a core update error with its × or `overlay.close {id:"core-update-error"}`;
it stays dismissed until the error changes or the update recovers.

## Features the person turned off

The window shows only the features the person turned on (`features.json`,
Settings → Features). Commands and mods of a feature that is off fail with
"<Feature> is turned off". You can still use the feature through `hc` and
`ktrl`. After you do, run `ktrlr do feature.used --id <id>` so the window can
offer to turn it on. Do not turn features on yourself with `feature.set`
unless the person asks.

## Show something when asked

New spaces and tabs are shown immediately: only create them when asked.
To start one the person will look at later without moving them there, pass
`--focus false`:

```sh
ktrlr do space.new --name eng-123 --folder ~/code/app/eng-123 --argv '["claude"]' --task "Implement ENG-123" --focus false
```

Pick an explicit, useful name for every new space and tab; don't rely on
default names. Use IDs from `ls` rather than guessing or acting on the wrong
focused pane. `nav.go --session s-1a2b` shows one in the page tab that lists it.
Tabs opened from the + agent menu are unnamed. `ls` lists their position
even when the tab bar shows the program or its session title.

```sh
ktrlr do space.new --name api --folder /path/to/api
ktrlr do tab.new --name "fix login" --argv '["claude"]' --task "Look at the login bug"
ktrlr do pane.split --direction right --pane p12
ktrlr do agent.focus --terminal t7
ktrlr do agent.select --index 3
ktrlr do sessions.focus
```

The sidebar's sessions tree lists the ktrl daemon's coding sessions
(`ktrl session create`), grouped by repo (worktrees under their repo),
with each session's terminals and agent status. By default repos and the sessions in each sort by name, A-Z, case-insensitive and natural (hive-2 before hive-10).
`sessions.sort {by?}` (or the section's sort menu) orders by `priority` (one flat list, the session that needs the person most first), `repo`, `machine` or `tag`; without `by` it opens the menu.
Terminals of any other
space show under Terminals. `sessions.focus` hands it the keyboard.
A session's agent, branch, copied files and extra terminals can come from
the daemon's per-repo rules (`rules` in `daemon.json`; `ktrl rules resolve`
shows what applies to a repo).

Sessions of the machines the daemon links to (`ktrl machine list`) show in the
same tree under a heading for their machine. Their ids carry the machine,
`box/s-k3j9x0ab`, and every `session.*` command takes that id as shown; a bare
id means this computer, and so does `local/s-k3j9x0ab` as ktrl prints it. A machine whose link is down keeps its rows, dimmed,
with the last-seen time in the tooltip, and what needs the machine is faded
until the link is back (the daemon also refuses it: "box is offline; nothing
changed"). `machine:box` in the sidebar filter narrows the tree to one machine.

`session.new` takes `machine` (default this computer). With a linked machine the
new-session dialog has a Machine select: one whose link is down is faded with the
reason and cannot be picked, and picking one lists that machine's own repositories
and agents. The + on a repo heading under a machine opens the dialog on that machine
and repo. A create that fails shows the daemon's message in the dialog. `share.join.open` (`code`, `machine` optional) opens the Join dialog; a live share opens as its own read-only tab, and `share.leave` (`joined`) leaves it or forgets an ended one. A guest suggests a message with `share.propose` (`joined`, `text`) and takes it back with `share.withdraw` (`joined`, `proposal`); the host answers a waiting message's card with `share.approve` or `share.reject` (`share`, `proposal`), and only an approve sends it to the agent. The host also runs `share.invite` (`share`, optional `role` of `viewer` or `participant`, a new code for a share that has none), `share.remove` (`share`, `guest`) and `share.extend` (`share`, one more hour). A guest row's role list offers Viewer, Participant and Editor; the app asks a person before it makes an Editor, while an agent's `share.role` runs at once and the host gets a toast that names the agent. `share.role` (`share`, `guest`, `role`) picks as the list does. An Editor's messages skip Approve while the daemon says the agent asks before it changes anything, and in every mode once a person said yes for the share (`share.role` with `straight_to_agent`, which an agent cannot give; the app's Editor confirm gives it, and asks only when the agent does not ask and nobody said yes yet): the card reads "Sending for <name> as Editor", and the guest row shows `approval on: ...` while they still wait. The Share page (`page.open` kind `share`, or Share under the page bar's +) has a tree of every hosted and joined share, and `share.show` (`share`, `part` and `split` optional, `document` a place in the list of a joined share, `plans/a.md`) shows one with the tabs and splits it was left with; `part` is `agent` (the conversation), `chat` (what its people write to each other; the agent never reads it), `people` (guests, roles, the invite, what guests also see and Stop sharing) `documents` (the project's Drive documents), `diff` (the session's branch diff, with the share's comment threads beside it: drag over line numbers to start one; a guest sees the changed rows only) or `tasks` (the tasks of the session), the last three only while guests see them, and `role_list` (a guest id) opens that guest's role list there. Closing its tab ends nothing. `share.parts` (`share`, `documents`, `tasks` and `diff` true or false, any of them) shows guests the documents of the project, the tasks and the diff of the session, or takes them away: an agent's call can only take them away. New files of the diff that look like keys are held back; the People pane lists them with the reason, and its Show to guests asks first, then shows that version of the file (`share.diff_show`). The People pane's Commands row sets who answers the agent (`share.level`); a person's pick of Skip all permissions asks first, every time. `share.stop_all` ends every hosted share. Needs you lists the guests who ask, the messages that wait and the diff files held back. Sharing is off by default and not usable yet.

Chats (the `chats` feature, on by default) are sessions that talk to an agent in an
agent workspace folder, with no checkout. They live in Code: the Chats section of its
sidebar (there is no Chats page; `page.open {kind: "chats"}` shows Code) lists them as
machine (only with a linked machine) > workspace > chat > terminals, and a
workspace with no chat still has a row whose + starts one at once, with no dialog:
`chat.new {workspace}` (a workspace id from `ktrl workspace list`; the chat is named
after the workspace). The palette's Go to scope lists "New chat in <workspace>" for
every machine's workspace (with "on <machine>" when it is not this computer). The
Chats header's + and `session.new
{kind: "chat", workspace?, machine?}` open the new-session dialog on its Chats
segment: Machine, Workspace (that machine's `workspace.list` rows), name, prompt
and "Pin" (`pin.add` after the chat is made). `pin.add {session}`
(Pin in its row menu; Unpin reverses it) also lists it in Pinned.
Its menu's End is `session.stop`.

The Pinned section tops the Code sidebar. `pin.add {terminal | session, before?}`
pins a terminal (`t7`, `box/t7`) or a session or chat (`s-1`, `box/s-1`), at the end
or before the pin `before` names (`terminal:box/t7`, `session:s-1`);
`pin.remove {terminal | session}` unpins it; `pin.move {terminal | session, before?}`
moves a pin. The daemon keeps the pins, so every client of it shows the same list,
across machines. A pinned session or chat starts folded and opens to its terminals,
a pinned terminal is one row named "session · terminal", and a pin whose target the
app cannot find shows dimmed with Unpin. With nothing pinned the section says how
to pin. A pane or tab menu that holds a terminal has Pin and Unpin too.

The Chats section is the last, folded section of the Code sidebar: a library of every
chat, one group per workspace (a workspace with no chat has no row). A workspace shows
its running chats; ended (stopped) ones fold into an "N ended" row that a click opens in
place. An ended (dimmed) chat opens read-only from anywhere; Send or Start starts it.
A chat a schedule started has a clock on its row.

The Code sidebar's sections size themselves. Pinned, Agents and Terminals are auto: as tall as
their rows, up to 40% of the sidebar, then they scroll. `layout.auto {id, auto?}` (Auto height
in a section's header menu) flips it. Dragging the line under a section gives it a height of its
own and turns auto off. The last open section (Sessions) takes the rest. Order, sizes and auto
flags are kept per layout.

`workspace.open {id, schedule?}` opens a workspace's editor as the tab "<name> settings" (its
chats, name, agent, command, MCP servers, skills, context, schedules, Delete; Save
and Discard in the header send only what changed; external is read-only; schedules
show timing in words and an on switch, open in place with a time picker checked by
`schedule.preview`, and a switch row turns the schedule on or off on the workspace's machine; the plugin chip in the header opens the plugin's Settings page; `schedule` unfolds that one). A click on a workspace row's name in
the Chats section opens it too. `workspace.new {machine?, plugin?, existing?}` opens the
form that makes a workspace, or with `existing: true` lists a folder by its
path as a plugin (`plugin.add`) and opens the workspace at its top. `workspace.delete {id, confirmed?}` deletes one: a person is asked first,
and an external workspace only loses its plugin entry; its folder stays. `workspace.to_plugin {id, to?, copy?}` and `workflow.to_plugin {workflow, to?, copy?}` move (or with `copy: true` copy) one into a plugin of its machine's own collection; an agent passes `to`.

```sh
ktrlr do workspace.open --id local/workspace/homelab
ktrlr do workspace.new --machine box
ktrlr do workspace.delete --id local/workspace/old --confirmed true
```

A daemon session has a lifecycle the app runs through the daemon:

```sh
ktrlr do session.stop --id s-k3j9x0ab      # ends its terminals; the row stays, dimmed
ktrlr do session.start --id s-k3j9x0ab     # agent and shells again, same checkout
ktrlr do session.open --id s-k3j9x0ab --terminal shell   # one terminal: agent, shell or a launch name
ktrlr do session.recycle --id s-k3j9x0ab   # frees the checkout; the row goes
ktrlr do session.delete --id s-k3j9x0ab    # removes the checkout and the record
```

`ktrlr do session.tags --id s-k3j9x0ab --tags 'bug, ui'` sets the session's tags to exactly those (a list works too). Without `--tags` it opens the tag editor. `ktrlr do session.switch --session s-k3j9x0ab --to codex` moves one agent of a session or chat and keeps its conversation (the daemon's `session.switch`; add `--agent <name>` for an agent other than the one that changed last; also "Switch agent..." in every agent's row menu and pane menu): without `--to` it opens a menu of the agents the daemon can switch to, each marked "keeps the conversation" or "sends a summary"; a busy toast shows while it runs, a working agent asks before it is stopped (`--force` skips it), and a toast says how the conversation moved. A stopped session refuses it. Every agent has one list of actions (`agent_actions` on `panes()` and `agents()`, `agents[].actions` on `spaces()`), and its pane and tab menus, its sidebar row, its code session's row (not a chat's), the Agents section and the palette all show it: Conversation View or Terminal View, New conversation, Resume past conversation... (`ktrlr do agent.history --session s-k3j9x0ab --agent pi` opens the history picker of that agent's program), Switch agent..., Interrupt (`ktrlr do agent.interrupt --session s-k3j9x0ab --agent pi`: the daemon's `conversation.interrupt` in the conversation view, an Esc into the agent's terminal otherwise), Close agent and its notify modes. What can't act now shows faded with the reason.

`id` defaults to the shown session, and a plain space fails. Recycle and delete
refuse a checkout with uncommitted or unpushed work: the error says what, and
`--force true` goes on anyway. A person at the window gets the risk dialog at
once (it says "Checking for unsaved work..." until the daemon answers) before
a recycle or delete; a recycle with nothing at risk goes ahead without a
confirm. A script is never asked.

A session still being made shows a spinner and the step it is on in its row;
one whose create failed shows "failed", and a toast that stays says why. Clicking
either opens its run: `run.open {id}` (the session's `run_id`) shows the run as a
tab with its steps and live log, and `run.retry {id}` and `run.cancel {id}` act
on it (a retry opens the run it starts). `needs_you.open {ask?}` (`cmd-shift-y`, `ctrl-shift-y` off macOS) opens the Needs you pop-over from its button in the page bar: everything that waits for the person on every machine, questions first on a card, commands that need a yes, guests who ask to join a share and messages guests suggest as rows with their buttons, diff files held back from guests with Open, and questions their agent went on without last. It answers `{overlay: "needs-you"}`, and `overlay.close` closes it. `ask` picks a question by its id. A call of yours moves the person's keyboard there, so use it only when they want to see the questions (`ktrlr do needs_you.open --ask ask-3k9x0abq`).

`runs.open {id?, session?}` shows the Runs page: every run newest first, with
Status and Kind filters (only values some run has), and the selected run's steps
and log beside the list. `id` selects a run; `session` lists one session's runs.

```sh
ktrlr do runs.open
ktrlr do runs.open --session s-2
ktrlr do run.open --id r-k3j9x0ab
ktrlr do run.retry --id r-k3j9x0ab
```

With the `inbox` feature on (the default), Code's sidebar has an
Inbox section that groups every machine's inboxes (each machine runs its own) by machine and folder, with unread
counts, and a Workflows section beside it (a row per workflow, an alert mark on an error; its + button is `workflow.new {machine?, title?, plugin?}` and a row's menu has Edit... (`workflow.edit {workflow}`: title and tags in one dialog), Refresh, Run now for each chat, session or task node a cron feeds (`workflow.run {workflow, node}`: starts it at once with this minute's cron message, even when the workflow is off or the node is at max_live; the row's tooltip says when a cron is next due) and Delete, `workflow.delete {workflow, confirmed?}`). The Inbox header's + and folder buttons are `inbox.new {title?, machine?, folder?}` and `inbox_folder.new {name?, machine?, parent?}`, and an inbox row's menu has Edit... (`inbox.edit {id, kind?}`: name and tags in one dialog), Move to folder and Delete (`inbox.move {inbox, folder?}`, `inbox.delete {inbox, confirmed?, force?}`; a fed inbox needs `force: true` from an agent), a folder's menu has Edit... (`inbox.edit {id, kind: "folder"}`), New folder inside... (`inbox_folder.new {parent}`), Move to folder... (`inbox_folder.move {folder, parent?}`, empty parent for the top) and Delete (`inbox_folder.delete {folder, confirmed?}`; its inboxes and folders move up into its parent). Folders nest to any depth and a person drags an inbox or a folder to reorder it or drop it into a folder (`inbox.update {inbox, folder?, before?}` and `inbox_folder.update {folder, parent?, before?}`, `before` a sibling or an empty text for last). Folders fold: a click on a folder row, or Left and Right, closes and opens it (`inbox_folder.update {folder, collapsed}` keeps it per machine). A create asks a person for the machine too when other machines are known. `inbox.panel {show?}` swaps the sidebar between the sessions' sections and those two. `inbox.open
{inbox?, item?}` opens an inbox (`<machine>/<id>`, like `local/in-3k9x0abq`) as a tab in its own space, not in the active session: its cards in one column under Today, Yesterday, This week and Older, and a
collapsed Archived group (archived cards are never unread). A click, or `item`, opens a card in the side panel with its updates and an
Archive button, with Start session (`inbox.start_session {item?}`, `s`: the New Session dialog prefilled from the item, which the session keeps as `source_item` and the opened card lists) and Send to session (`inbox.send {item?, session?}`, `shift-s`: the item's title, link and body summary typed into a running agent) before them, then a ⋮ with those two and the item actions of `actions.yml` (`inbox.action {item, action}`; one with inputs or a session launch opens a dialog). Session and statusbar actions show in a session row's menu and on the status bar (`session.action {session, action}`), from the session's machine's file. `inbox.archive {item?, items?, archived?}` archives or restores an item (`e` in the tab, or the Archive button every open card shows; the selection goes to the next card), `inbox.archive_read {inbox?}` archives every read card but a question that waits (the ... menu's Archive all read, with an Undo toast), a question card moves to Archived by itself once its ask ends, and
`inbox.refresh {inbox?, workflow?}` polls the sources now (`workflow.refresh` of the daemon). The Inbox and Workflows sections follow the Code tab's filter (`kind:inbox` or `kind:workflow`, `tag:`
on an inbox's or its folder's tags or a workflow's, `machine:`, title words): a Code view `kind:inbox tag:work` with sections
`["inbox"]` is an inbox view, and a project page (`tag:project/<name>`) lists that project's inboxes and workflows too. With the Tasks feature on, a Tasks section (`{"view": "tasks-panel"}`, hidden until shown) lists the tasks still to do that the filter lets through (`kind:task`, `tag:`, `machine:`, `repo:` on the task's repo, title words); a click is `tasks.open {id}`, its menu Open and Edit... (`task.edit {id}`). With the Chats feature, a Schedules section (`{"view": "schedules-panel"}`, hidden until shown) lists the workspaces' schedules the filter lets through (`kind:schedule`, `tag:` on a schedule's tags or its workspace's); a click opens the workspace, its menu has Edit... (`schedule.edit {id}`, id `<machine>/workspace/<key>#<schedule>`). A chat passes `tag:` on its own tags or its workspace's; a workspace row's Edit... is `workspace.edit {id}` (name and tags). A repository group's menu (right-click, or its ⋮ on hover) has Checkout settings... (`repo.checkout_settings {repo, machine?}`): whether new sessions of that repository are a full clone or a worktree, and whether they are copied on write (macOS only), saved on that machine. With the Runs feature, a Runs section (`{"view": "runs-panel"}`, hidden until shown) lists the newest 50 runs the filter lets through (`kind:run`, `status:`, `tag:` on a run's tags or its session's); a click is `runs.open {id}`, its menu has Edit tags... (`run.edit {id}`). An inbox tab has `inbox.search {query?}`
(`author: repo: kind:pr|issue state: tag: is:unread`, `tag:` on the inbox's, folder's and repo's tags; words match title or `repo#num`), `inbox.sort {order?}` (newest,
oldest, unread), `inbox.details {show?}` (the selected card's side panel), `inbox.mark {item?, read?}` (one card's read mark), `inbox.go` (Code page, Inbox panel and an inbox tab, `cmd-shift-i`) and keys `j k enter p o e u r shift-a / esc` (`inbox.next|prev|details|open_url|archive|mark|refresh|seen|search|escape`). A card is read once it
went off the top of the list, or was selected, opened or archived; its inbox shows cards in full or short (`ktrl inbox update <inbox> --cards full|short`) (`ktrlr do inbox.open --inbox local/in-3k9x0abq`). `ktrlr do pane.split '{"direction":"right","view":"inbox","props":{"inbox":"local/in-3k9x0abq"}}'` puts an inbox beside the focused pane of a session or chat; an opened card takes that pane when it is narrow. `ktrl inbox item post [<inbox>] "<outcome>"` posts a card: a result a person would want hours later (something shipped, broke or needs a decision), never progress, plans or that work started. Keep one card per thing and update it with the same `--key`, set `--urgent` only for what is worth interrupting someone, and name only an inbox the person or the workspace named (`ktrl inbox item post --help` has the kinds: note, release, pr, chart, image). Without an inbox the card goes to the calling session's own inbox (`ktrl inbox list --session <id>`), which `pane.split` shows beside the session with `"props":{"session":"<id>"}`. Inboxes and workflows are separate records of the daemon: `ktrl inbox create|update|delete` and `ktrl inbox folder ...` manage inboxes and folders (generated ids `in-...`, `fo-...`), `ktrl workflow create|get|put|delete|preview|refresh` manage the YAML workflows (`wf-...`), and a workflow's `deliver` nodes name the inboxes it fills. `ktrl workflow migrate --dry-run` shows how old workflows move.
`workflow.open {workflow}` opens a workflow (`<machine>/<id>`, or `<id>` for this machine) as a graph in its own space; drag the canvas to pan, Cmd/Ctrl and
scroll to zoom. The palette on the left (`workflow.palette`, or the header's palette button) lists the node types of the workflow's machine (`workflow.node_types`), grouped, with a filter; dragging one onto the graph, or a double-click, adds that node through `workflow.change`; a drag from an output port onto another node adds a wire the same way; a click selects a node or a wire and Delete, Backspace or Remove in its right-click menu (`workflow.remove {pane?, node?, wire?}`) removes it, a node with its wires; and `workflow.undo` (Cmd-Z, Ctrl-Z off macOS) takes the tab's last change back. Anything else changes by editing the workflow's YAML file (agents write it with their file tools; `file.edit {workflow}` or the tab's Open in editor opens it in the person's editor), and the tab follows each save. The side panel renders the workflow's and the clicked node's Markdown `description`; `workflow.panel` (or `b`, or the header's panel button) hides or shows it for every workflow tab, kept across restarts. Preview (`workflow.preview`) runs the saved workflow and marks each node card done, failed or skipped, with its counts or its error. The tab is named after the workflow. Source nodes are `github`, `exec` and `cron`; an exec node's command runs on the workflow's machine (the guide in `~/.config/ktrlr/AGENTS.md` has its output contract).

`diff.open {session?}` shows a coding session's diff as a tab in its space
(default: the shown space's session): what it compares, a file list,
and every file in one stream with sticky headers and syntax colors. It reads
again when the checkout changes. A diff tab nobody has looked at since the app started reads on its first `diff.*` command, and the answer waits for that read. Review only: no stage or commit. `diff.open {base: "turn", before, after, path?}` opens one conversation turn's changes, as its card does. `diff.next_commit` and `diff.prev_commit` step through the branch's commits, oldest first; `diff.target {base: "branch"}` goes back to the whole branch.

```sh
ktrlr do diff.open
ktrlr do diff.open --session box/s-2
```
Experimental (feature `conversation`): `conversation.switch {pane?, session?, agent?, view?, force?, send?}` switches the pane that shows a claude, codex or pi session's agent between its terminal and its conversation view (messages), in place. Terminals are the default: a pane offers the conversation view for every agent that has one, and the app refuses the switch with the daemon's reason for an agent that has none. Settings > Agents (`agent.view` on the daemon) picks the view a newly started agent of a program opens in, Terminal by default: with Conversation, a new session or a new agent tab of that agent opens its conversation tab, not a terminal (`session.open` answers `conversation` then). Agents already started keep their view. Every agent terminal of a session switches on its own pane: a second agent (`claude-2`) keeps its own conversation, and closing an agent's conversation pane or tab ends that agent (`conversation.close {pane?, session?, agent?}`, which the x on its row runs too). The pane's right-click menu offers it as "Conversation View" and "Terminal View", and "New conversation" (`conversation.new {pane?, session?, agent?, force?}`) starts the pane's agent on a new conversation in the same pane and view, and the conversation header has Terminal View and Interrupt icon buttons (Esc in the composer also interrupts, and the send button is a stop button while the agent works and the composer is empty). A reply that starts with `!` runs the rest as a shell command (`conversation.shell` on the daemon: the login shell in the session's folder on its machine, no input) instead of going to the agent: it shows as a `! <command>` row whose output grows, Esc stops it first, and the agent gets the command and its output with the next message; while the text starts with `!` the composer's border is the accent and the line under it says where the command runs. The session keeps the agent's permission mode across switches both ways; the mode chip in the line under the composer opens the agent's modes (`conversation.mode {session, mode}` on the daemon) and Shift+Tab in the composer steps through the everyday ones. The model chip beside the send button sets the agent's model and effort (`conversation.model {session, model?, effort?}` on the daemon), which the session also keeps across switches. The paperclip button, a drop on the pane, Cmd+V and `conversation.add_files {pane?, paths}` make attachment badges (small pills, the name cut in the middle, an x on hover; images show a thumbnail); on send the app puts each file on the session's machine (`conversation.attach`) and `conversation.send {attachments}` gives the paths to the agent's CLI. A selection settled in a reply floats a Quote button; it, or `conversation.quote {pane?, text, comment?}`, puts the text above the composer as a quote card with a comment field, and Send puts each quote first as a Markdown block quote with its comment under it, then the typed text; `terminal.quote {terminal?, pane?}` (the pane menu's Quote in conversation) does the same with a terminal's selection. While the agent works, Enter sends and Cmd+Enter (Ctrl+Enter off macOS) queues the message (`conversation.queue` on the daemon, which holds it and writes it when the turn ends); with the agent idle both send. A queued message is a row in a strip above the composer, in the order it goes out, with its first line and Edit (`conversation.queue_remove`, the words go back in the composer), Send now (`conversation.queue_send`) and Remove; drag a row or press Alt+Up and Alt+Down on a focused row to reorder (`conversation.queue_move`). The send button's tooltip and the composer's placeholder say what Enter does from the view's `steer` (native: steers the turn; after_turn: sends after this turn). Typing `@` in the composer completes a file or folder of the session's folder (`conversation.files {session, query}` on the session's machine), and `/` as the first word (`$` for a codex skill) completes one of the agent's commands and skills from the view's `commands`; a command only the agent's terminal runs (kind `terminal`, such as `/login` or `/config`) is tagged Terminal, and picking or sending it switches the pane to the terminal with `send`, which the daemon types there once the agent is ready. A quiet line under the composer holds the session's subagents and shells chips at the left, and the context meter and permission mode chip at the right; it wraps in a narrow pane. The branch and changes are in the status bar; a click on the branch opens the branch picker (`mod.open {name: "branch-picker"}` opens it for the shown session), which switches or creates the session's branch through `branch.switch`, and also holds the commit field and the Push and Catch up rows (`repo.commit`, `branch.push`, `branch.sync`). While a turn runs, the transcript's last row shows what the agent does, the turn's clock and Stop. The view drives only the agent's own CLI under the person's own login (claude stream-json, `codex app-server`, `pi --mode rpc`) and reads only that CLI's output and transcript: ktrlr never reads or uses an agent's login token and calls no model provider's API. A working agent is refused unless `force`, which stops its turn. A question the agent asks (claude's AskUserQuestion, codex's request_user_input) waits as a compact numbered list, one question at a time when it asks several: number keys pick, the number after the last option types an Other answer, Enter goes on or answers, Shift+Tab goes back, and S skips the shown question. Skip question leaves that question out of the answers, Decline answers none and the turn goes on, and Stop ends the turn. A `ktrl ask` of the session (`ask.create`) shows as the same card, in the transcript of the agent that asked and in the strip over its terminal, never in another agent's (the ask names it: `ask.create {agent?}`), and steps through its questions when it has several (`questions`), with one `ask.answer` for all of them; its Decline cancels the ask, and in the transcript it takes the same keys when no agent question waits. `conversation.question {pane?, key?, other?}` sends one of those keys, or sets the shown question's Other text. claude's ExitPlanMode draws as a Plan card (the plan in Markdown, a note field, Keep planning, Approve and accept edits, Approve); `conversation.answer {mode}` approves and sets the permission mode in one step. The view draws harness messages (task notifications, hook feedback, compactions) as dim one-line rows that open to the raw text, and images as thumbnails; a click on one opens it full size in a modal dialog (`overlay.close` or Escape closes it).
`file.edit {session, path, line?}` opens a file of the session's checkout at a line
in the person's editor (settings.json `editor`): by default `$EDITOR +line ./path`
in a pane beside the diff, on the session's machine; `zed` or `code` by URL.
A diff pane's file header Edit button and a Cmd-click (Ctrl-click) on a line number run it.

```sh
ktrlr do file.edit --session box/s-2 --path src/main.rs --line 12
```

An agent puts a review of the session's branch with `ktrl review put` (the review's
comments sit on rows of the same diff); `ktrl review state <session>` and `ktrl review
list --repo owner/repo` read them. The diff pane shows them: the Overview page (`diff.overview` opens and closes it; the file list's
Overview row does too; a diff with a description, a review or comments opens on it) shows the branch's description (`review.put`'s `description`, the newest one written on the branch the checkout is on now, with a line when it was written for an older commit or one the branch no longer has, and Clear, which `review.clear_description` also does), its commits and every review's comments as threads with the rows they are about (an author's newer review supersedes its earlier open comments, which fold under Earlier rounds and stay out of a send), beside a facts column, and each comment is a card under its rows in the Branch comparison. `diff.walk` steps
through the comments (`diff.next_comment`, `diff.prev_comment`, `diff.dismiss`, `diff.stop_walk`, which also closes the Overview).
The person's own comments are the session's draft: `diff.comment {path, line, end_line?, side?, text?}` (or `kind: file`),
`diff.note {path?, text?}` and `diff.reply {comment?, text?}` open a comment box (or save at once with `text`), and
`diff.send {note?, to?, agent?, open?, pane?}` types the draft and the open agent comments into the agent; `open: "menu"`, `"note"` or `"github"` shows the Send menu, the note box or the Post to GitHub dialog instead. `app.copy {text}` copies text. `ktrl review publish <session> [--comment <id>]... [--event comment|approve|request-changes|pending] [--body t] [--dry-run]` posts the draft (or the named comments) to the GitHub pull request of the session's branch as one review; `--dry-run` prints the requests without posting.
A session with a review the person has not seen has a dot on its row.

A recycle or delete a person confirms takes the session out of the tree at once,
terminals included. A stop dims the row ("stopping..."). If the daemon fails the
call, the row comes back marked "recycle failed", "delete failed" or "stop
failed", and a toast says why. `space.close` on a session's space is a recycle.
Closing a session's last tab or pane closes only the tab: the session stays in
the tree with no terminals, and a click on its row starts a terminal in its
folder. A plain space asks "Close N terminals?" before it closes.

`agent.select` uses the same navigation order as `agent.next` (1 = first).
In `keys.json`, `agent.select:3` selects the third agent in that order.

For a remote space:

```sh
ktrlr do space.new --name "remote api" --machine vps --folder /srv/api
```

The folder is on that machine; tabs and splits in the space stay there.
New-space keys and clicks follow the focused space's machine. Script commands
without `--machine` still use this computer; `--machine ''` explicitly chooses it.
The agent menu checks and starts agents in the remote Unix user's
login/interactive shell (sh, bash, zsh, dash, ksh or fish), including its
configured PATH. Other shells keep the sh launcher.
`terminal.open --folder /path --place down` starts the split in that folder,
including when `--argv` supplies a program. Without `--folder`, it follows the
focused terminal's folder. If an inherited local folder was deleted, new spaces,
tabs and splits retry in that machine's home. An explicit invalid folder
still fails.
`hc machine ls` lists machines (`ktrl machine list` adds the state of the ktrl daemon's link to each, the same Settings > Machines shows). Use `hc run --on vps ...`, `hc exec --on vps ...`
and `hc file ... --on vps ...` for remote work, not your local file tools.

`do` accepts `--key value` arguments (JSON for arrays/objects) or one JSON
object. Unknown argument names fail and list valid names. Target IDs (`id`,
`pane`, `space`, `target`, `terminal`) must be strings; other non-null types fail before
the current-target default can apply. Null keeps its omitted-argument meaning.
Use `commands` to confirm the command's exact shape:

```sh
ktrlr do pane.split '{"direction":"right","pane":"p12"}'
```

`pane.swap {pane?, direction | target}` trades the places of `pane` (default:
the focused one) and its neighbor in a direction, or `target`, another pane of
the same tab. Give `direction` or `target`, not both. Focus stays with the same pane:

```sh
ktrlr do pane.swap '{"pane":"p12","target":"p14"}'
```

`terminal.send_key {keys, terminal?}` sends one key such as `ctrl-b` in keys.json
syntax. It defaults to the focused terminal, requires an attached view, and uses
the program's current keyboard mode and the same connection as typing.

`terminal.select_all {terminal?}` selects a terminal's whole screen and scrollback,
ready for `terminal.copy`. Without a target it follows keyboard focus. In vim and
other alternate-screen apps, it selects only that screen. Cmd+A runs it on macOS;
Linux and Windows have no default, so Ctrl+A stays with the shell.

`terminal.select {terminal?, at?: {row, col} | "cursor", to?: {row, col}, mode?: "cell" | "word" | "line"}`
replaces the selection, at the program cursor by default. Cells are zero-based and rows
count from the oldest retained history through the active screen. With `to`, the view
follows the exact moving end. Line mode with `to` covers whole screen rows, including blank
and soft-wrapped rows. Without `to`, word and line act like double and triple click.
`terminal.adjust_selection {terminal?, direction}` moves
the inclusive moving end and follows it in the view: left, right, up, down, page_up,
page_down, home, end, line_start, line_end. It fails without a selection.
`terminal.clear_selection {terminal?}` clears it; `terminal.copy` copies the focused terminal's selection.
These add no default keys or built-in copy mode. Mods read the inclusive selection
endpoints from `focused().selection` or `terminals()`; null means none (or no
attached view). Use `selection.end` as a copy-mode cursor. Selection facts update
when the selection changes, without refreshing readers on ordinary terminal output.
A copy-mode mod can read an attached view with `terminalRows(terminal, from, count)`.
It returns up to 128 rows at a time in the same coordinate space as the selection,
with cell text, wide-character flags, and soft-wrap boundaries.

`terminal.search` opens a find bar in the focused terminal. It searches that
terminal's screen and scrollback; Enter and Shift-Enter move between matches,
Escape closes the bar while its find field has focus, and each terminal keeps its own query (reopening selects it, so typing replaces it).
Clicking the terminal while the bar is open puts typing, including Escape, back in the program; the bar and its matches stay. With a conversation pane focused, `terminal.search` opens that pane's find bar instead; `conversation.find {pane?, query?, step?: "older" | "newer"}` drives it and answers `{query, matches, current, searching}`.

It prints the created IDs (for example `{ "pane": "...", "terminal": "..." }`)
or `{ "error": "..." }` and exits 1. Read the result, then inspect `ls` or
`status` to confirm. Commands invoked by an agent never open a missing-argument
dialog: supply all required arguments. A successful launch reply means the
terminal was created, not that its program started correctly. If it exits
with a nonzero code within two seconds, the window shows an error toast with
the exit code and last output lines.

On Windows, Settings → Machines can run "This computer" inside a WSL
distribution. Choose Restart or run `app.restart` to apply a selection; until
then the current environment stays active. If the selected distribution lacks
herdr-core, Setup offers to install it there. Ktrlr keeps WSL running after
closing the window. Switching environments lets the old distro stop.
`app.restart` saves layout
documents before relaunching and keeps terminals running; `app.update` requires
a downloaded update. Local folders, shells, and commands use that distribution,
while the app home stays on Windows.

A terminal started with hc opts into the window with `ktrlr.space=<id>`.
`ktrlr.tab=<id>` chooses its tab; without it, Ktrlr creates a tab in that space.
Ktrlr turns on core keep for every terminal it shows, so a program a signal ends
comes back as a shell. Add `ktrlr.keep=0` to opt out: then the pane closes when
the program ends, and its pin goes.
Workers without a label or a pane stay hidden. Do not add labels just to run a
background worker. Use app commands when the user wants to see a new tab or
split, hc for orchestration that need not change the screen.

Closing a pane, tab or space ends the terminals in it. Core ends their dependent
children and keeps children started with `--outlive-parent` running. On cores
older than 0.1.13, Ktrlr also ends hidden children when closing. `terminal.kill`
always follows the sub-agent tree. Both walks stop at children with a pane or a
`ktrlr.space` label. Core still applies parent-lifetime rules to every exit.

## Customize layouts, keys, or mods

First read `~/.config/ktrlr/AGENTS.md` (or `$KTRLR_APP_HOME/AGENTS.md` if
set). It is the installed guide to settings, layouts, commands and mods.
Read the generated `.d.ts` files beside it for full API details; do not edit
those files or the generated guide. The app rewrites them on start.

- `terminal_line_height` (default 1, 0.8..2) adjusts terminal rows;
  `terminal_cell_width` (default 1, 0.8..2) adjusts terminal columns;
  `terminal_scroll_speed` (default 1, 0.1..5) adjusts wheel and trackpad
  scrolling, including mouse reports. Set them in settings.json or the
  layout's look; the layout wins.
- Layout containers can round their corners with `corners` and square pane
  frames follow the curve. See the installed guide for the four radii,
  outside color and when the corners stay square.
- Give a tab block a solid background and set its `pane.corners` against
  that same color to round each pane. The focus line and program fill follow
  the curve. A lone pane still rounds when its frame is hidden.
  An enclosing container cover takes precedence.
- Ktrlr (`main`) offers Pane gaps, Sidebar button, Session marks and Helpers
  in Settings > Look. Code offers only Session status bar.
  Pane gaps can be off or 4, 8 or 12 pixels. The sidebar button can fold
  the sidebar to a narrow rail or hide it. Session marks use colors or letters.
  Helpers start shown or folded in the agents list, and Ktrlr remembers your
  own folds.
- A layout can declare switches and short choices with root `options`.
  Settings > Look shows them for the active layout. Choices live in
  `settings.json` under `layouts.<layout name>`. Mods read the resolved
  values with `layoutOptions()` and re-render when they change. A value's
  `set` can change look, visibility and size fields of existing nodes before
  they render. Set fields win over saved clicks while selected. Values
  that would reveal missing mods are unavailable in Settings. `layout()`
  returns the layout as written with saved clicks. Option sets affect
  the window only.
- Pages are the top tabs: each is a whole layout with its own sidebar.
  The bar shows only opened pages: a new window has Code; + lists every
  kind. Every tab closes (the last leaves Code) and drags to reorder. Runs
  and Drive are single (one tab); Code, Tasks and layouts of your own (root
  `"page": {"title", "icon"}`) open several at once: `page.open {kind}` (shows an open tab of the kind;
  `new: true` adds one),
  `page.select {id}`, `page.move {id, index}`, `page.pin|unpin {id?}` (a pinned tab stays in a group at the left and does not close), `page.icon_only {id?, on?}` (the icon alone; null: as its saved view's `tab` says), `page.close {id}`, `tab.reopen` (the last closed page tab, tab, pane or stopped session, newest first; Cmd+Shift+T on macOS; an agent resumes its conversation, or starts fresh on a machine whose ktrl can't resume: `ktrl machine surface <machine>`), `tab.close_others|close_right|duplicate|menu {id?}`, `page.close_others|close_right {id?}`,
  `page.rename {id?, name}` (empty: the page's own name),
  `page.filter {id?, filter}` (what a Code tab's sidebar lists, sessions,
  chats, terminals and Pinned alike: machine:, repo:, tag:, status:,
  kind:session|chat|terminal|inbox|workflow|task|schedule|run|drive; a qualifier narrows only kinds with its field), `machine.scope {machine?}` (the window's machine scope, which every page tab lists
  inside; none: every machine), `page.duplicate {id?}`. Code opens several tabs. Each tab shows the item last picked in it (its panes and focus are the item's); with none it opens its sidebar's first item.
- Home defaults to `~/.config/ktrlr`; `KTRLR_APP_HOME` selects another.
- Mods live in `mods/<name>/` with `main.js` for a view or `link.js` for
  Ctrl/Cmd-clicked terminal links. They are trusted JavaScript with command
  and network access. `mod.json` declares link rules. A personal layout's
  root `link_handlers` array selects the mods and their order. An optional
  `palette` list in `mod.json` adds named actions to the command palette.
  `"focusable": true` in `mod.json` lets `pane.go` move onto a copy; it receives
  `"focus"` from `nextCommand()` and focuses its own keyboard handle.
- A mod's `watchFolder(dir)` promise has `cancel()`; cancel it when the folder
  is no longer shown. It resolves with `[]` and releases only that call.
- Shipped mods belong to Ktrlr: duplicate with `mod.clone` before editing.
  Shipped layouts likewise use `layout.clone` for a personal copy.
  Discover required arguments with `ktrlr commands`.
- `InputState`, `TextareaState` and `EditorState` use `focus()` to take the
  keyboard and `blur()` to hand it back to Ktrlr. `release()` frees the state.
- Save to reload. A broken save keeps the old version running and reports
  an error in `status`; a still-working screen is not proof the edit worked.
- Make only the requested change. Don't touch unrelated mods or settings.
- To pause streaming or polling while the window is hidden, check
  `window()?.visible` in the timer and stop when false (`window()` is null
  during `ktrlr check`). Read it in `render` and restart when true. See
  `ktrlr.d.ts` for platform differences.
- Use theme colors. Do not retain a mod's `cx` across callbacks; each
  callback receives its own. Native animations, not redraw timers, keep
  the window cheap to run. Root `on_size_change((size, cx) => …)` reports
  logical pixels after layout, including resizes without pointer movement.
  For a drag that leaves its element, use `on_window_mouse_move` and
  `on_window_mouse_up` on a plain layout element. The installed guide covers
  cancellation when the pointer returns without the held button.
  Optional `View.close(cx)` gets one bounded final call; start cleanup there,
  not in an earlier task. The installed guide explains its 250 ms quit budget
  and which cleanup commands go out before shutdown.

After every mod change:

```sh
ktrlr check ~/.config/ktrlr/mods/<name>
ktrlr status
ktrlr shot /tmp/mod.png   # then look at the picture
```

`check` loads and renders the mod's view if it has one. It validates link rules.
For mods with link rules and standalone link mods, it checks the `handleLink`
export in `link.js` without running the module.
It exits nonzero with the exact error. Its shared state starts empty and stays
in memory, leaving shared.json untouched. Its `init()` still runs: import
`checking` from `"ktrlr"` and guard
process side effects with `if (checking()) return;`. It is true throughout a
check and false in a live window; `exec`, `hc` and `writeTextFile` still run
and warn during checks. Never call a mod done without a passing check.
Then confirm it is shown correctly in the running window with `shot`; don't claim a visual
check you haven't made.

`ktrlr shot [file.png]` saves the window's current frame and prints its
absolute path (default: `ktrlr-shot.png` in your current folder). It is the
app's own rendering at full pixel size: terminals, images, overlays and
floats included, even when the window is covered or minimized. No screen
capture or permissions. It needs a running window that has drawn a frame;
`KTRLR_APP_HOME` selects the window, as for `status`.

A Drive pane shows an HTML document as a page in a web view on macOS, and as
source with a note and an Open in browser action on Linux and Windows. The page
reloads when its document changes. A web view (an HTML document in a Drive pane, on macOS) is a hole in
`shot`'s frame. `ktrlr do drive.snapshot --out /abs/page.png [--pane <id>]` writes a PNG of
the page alone and prints `{ "snapshot": ... }`, or fails with "no HTML document
on screen". The pane's chrome and overlays are not in that picture.

A top-level `mermaid` fence in a Drive Markdown document draws as a diagram card in the
reader. Unlike an HTML page it is part of the window's own frame, so `shot` shows it.
`ktrlr do drive.diagrams [--pane <id>] [--out /abs/folder]` prints each fence's
`state` (ready, pending or failed, with `error` and `error_line`) and size, and `--out`
writes `diagram-<index>.svg` for each ready one. A pending diagram settles in
milliseconds: ask again before a `shot`.
`ktrlr do drive.diagram '{"index":0}'` shows one full screen in a modal overlay (a
`shot` then shows it at 94% of the window); `ktrlr do overlay.close` closes it. The reader also draws `ktrlr-tree` (changed files), `ktrlr-calls` (a call tree), `ktrlr-forge` (PR and issue cards) and `ktrlr-chart` (a timeseries, bar, line, histogram or stat chart) fences natively; `~/.config/ktrlr/AGENTS.md` has their formats.

A file anywhere on a machine opens in a Drive reader tab from its link,
`ktrlr://file/<machine>/<absolute path>` (`local` is this computer, each segment
%-encoded): `ktrlr do link.open --url ktrlr://file/box/home/me/notes/plan.md`. The
app reads it through that machine's daemon. A tab that shows it already comes forward. A `.csv` or `.tsv` file opens as a table that reads only the rows on screen, at any size (`ktrl drive table` reads the same). In a session or chat, a `.hive/` link or wikilink opens beside its source with the project and file selected. A path like `box/drive/shared/plans/a.md` names its project directly.

A Drive row has a menu (right click, the "..." at its end, or More actions in the reader's top
bar) with New folder here, Rename (F2), Move to (a folder list; a person also drags a row onto a folder, with Undo in the toast; files dropped from Finder or pasted with Cmd+V are copied in through `drive.upload`), Edit tags (`drive.edit {id}`, id `<project id>/<path>`; tagged items list in Code's Drive section, `{"view": "drive-panel"}`), Reveal, Copy path, Send to agent (a document) and Delete; More actions also has Copy as Markdown and Save as Markdown for a Markdown
document (not commands: an agent reads the file with `ktrl drive file`); both menus have Copy share link for Markdown and HTML (`cloud.share`; an agent runs `ktrl cloud share`). The commands do the same
with no dialog, and each answers the daemon's reply, or `{ "error": ... }` with its text:
`ktrlr do drive.mkdir '{"project":"local/drive/shared","path":"plans/new"}'`,
`ktrlr do drive.rename '{"path":"plans/a.md","name":"b"}'` (the extension stays: `b.md`),
`ktrlr do drive.move '{"path":"plans/a.md","to":"notes/a.md"}'` (`to` is the new path, name included),
`ktrlr do drive.delete '{"path":"plans/b.md"}'` (permanent; a folder must be empty), then
`drive.reveal` and `drive.copy_path`, `drive.collapse_all`, `drive.expand_all` and `drive.locate '{"path":"plans/a.md"}'` (opens the folders above it in the tree), and `ktrlr do drive.send '{"path":"plans/a.md","session":"box/s-1a2b"}'`
(types `Read <absolute path>` into that session's agent; a session on another machine than the document's fails). `project` and `pane` default to the first Drive view on
screen. `drive.copy_path` with `project` and no Drive view on screen reads the folder from the daemon and answers `{pending}`. With `KTRLR_CONTROL_AS_PERSON=1` and `"person": true`, a call without `name`, `to`, `path` or `session`
opens the dialog and a delete asks first; `shot` shows them. Without the variable a `"person": true` call
fails and nothing runs. Read the result with
`ktrl drive list <project>`.

A Markdown document takes comments: a person selects text in the reader and clicks the Comment button that
shows beside the selection's end, below it or above it after an upward drag (or presses `c`), writes in the composer that floats by the selection (its header
drags it) and saves with Cmd+Enter (Ctrl+Enter off macOS) or Add comment. The comments column at the reader's right
edge lists them in document order, each with its lines and one line of its quote; a click on a card scrolls the reader
to its text, and Edit on a card edits its text in place. Feedback on the whole document goes in the Send dialog's note. `ktrlr do drive.comment '{"text":"Say why","quote":"the old way"}'` comments on
that quote (without `quote`: on the reader's selection, else on the whole document) and answers the draft's comments; a person's call with no `text` opens the composer. Read them with `ktrl drive comments <project> <path>`.
An image (png, jpg, gif, webp) opens fitted to the reader's width and takes comments on regions: a person drags a box on it, the composer floats under the box, and each region shows as a numbered box with its card's number. A person zooms it (pinch, Cmd+scroll, Cmd +/-, the top bar's Fit and 100%, keys 0 and 1) and pans it (Space+drag); regions stay in image pixels at any zoom. Comment on a region yourself with `ktrl drive comment <project> <path> "<text>" --region x,y,w,h` in the image's own pixels (`ktrl drive read` gives its width and height). An HTML document (macOS) takes comments on its rendered page: a person selects text and clicks the Comment button beside it (or presses `c`), or turns on the reader's crosshair and clicks an element, and the page marks each one. Comment yourself with `ktrl drive comment <project> <path> "<text>" --quote "<rendered text>" --selector "<css>"`; the selector and the quote's context find the spot again after the file changes, and a quote the page no longer has shows as Outdated.
`ktrl drive comments` gives each region comment a `crop` PNG and the review a `marked` PNG with every region drawn, on the document's machine. Paste with an image on the clipboard adds it to the open folder as `screenshot-<UTC time>.png`; `ktrl drive upload <project> <path> --data <base64>` writes any new file.
The Send button (Cmd+Enter in the reader, Ctrl+Enter off macOS) opens a dialog of the running agents on every machine and types the draft into the one picked as a Document Feedback message that carries each quote:
`ktrlr do drive.send_comments '{"session":"box/s-1a2b","note":"Start with the intro"}'` sends at once (`note` is optional: a comment on the whole document, typed first, not kept in the draft; the dialog has a Note field too, sent with Cmd+Enter) and answers `{project, path, session, sent}`; a person's call
with no `session` opens the dialog. A send that could not type the text raises a toast that copies it. A sent review leaves the reader but stays in the daemon (`ktrl drive comments` lists it); the clock left of Send, or the Sent reviews switch at the column's foot, shows it again read-only. Ktrlr Cloud threads (`ktrl cloud pull_comments`) show under the draft, with each author and an agent's badge, and their open quotes are marked in the reader. A person answers on the card (Reply, Resolve, Reopen); an agent uses `ktrl cloud reply` and `ktrl cloud resolve`, which post under its session's badge. Clear draft at the column's foot discards the unsent draft after a confirm (`ktrlr do drive.discard_comments`; an agent's call answers `{project, path, discarded}`), kept as a dismissed review.

`ktrlr record <seconds> [file.mp4] [--fps n]` takes `shot` frames for that
long (default 10 fps) and encodes them with ffmpeg, which must be installed.
It prints the video's path and a poster PNG's path beside it. When a frame
takes longer than the rate allows, the previous one repeats, so the video
keeps its length.

## Problems and safety

Never experiment with pointer/key automation on the person's real display.
When developing the app on Linux, its `scripts/sandbox` provides an isolated
home, core and display: `up`, `do`, `status`, `shot`, then `down` when done.
Never stop a server or session you didn't start.
