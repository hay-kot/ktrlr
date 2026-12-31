//! Every command the app runs, defined once. Keys, menus, mods and
//! `ktrlr do` all run these; key checks, `ktrlr commands` and the docs come
//! from this list. Mods' own commands are `<mod>.<command>`.

use serde_json::{Value, json};

pub struct Arg {
    pub name: &'static str,
    pub required: bool,
}

pub struct Command {
    pub name: &'static str,
    pub args: &'static [Arg],
    pub about: &'static str,
}

const fn req(name: &'static str) -> Arg {
    Arg { name, required: true }
}

const fn opt(name: &'static str) -> Arg {
    Arg { name, required: false }
}

const fn cmd(name: &'static str, args: &'static [Arg], about: &'static str) -> Command {
    Command { name, args, about }
}

pub const COMMANDS: &[Command] = &[
    // What exists.
    cmd(
        "space.new",
        &[opt("name"), opt("folder"), opt("tab"), opt("argv"), opt("task"), opt("machine"), opt("focus")],
        "Make a space: its name (default: none, so it's called after where its first terminal is), the folder its terminals start in (default: the focused terminal's), its first tab's name (default: none, so it's called by its number), optionally an agent (argv) and its first message (task), and the machine it lives on (`hc machine ls`; default the focused space's machine for keys and clicks, this computer for scripts; empty string: this computer; its terminals start in that machine's home unless folder). It is shown at once; focus false keeps the shown space and tab (with no space shown, the new space is shown).",
    ),
    cmd(
        "session.new",
        &[opt("repo"), opt("machine"), opt("kind"), opt("workspace")],
        "Open the new-session dialog: pick a repository (or paste a remote), name it, choose an agent and write a prompt; it makes a coding session through the ktrl daemon and shows its space. repo (a name from `ktrl repo list`, owner/repo, or a remote) preselects the repository, and machine the machine (default: this computer). Without them, a Code tab's filter gives its first machine: and repo:. kind chat opens the dialog on its Chats segment, which starts a chat instead: a workspace (an id from `ktrl workspace list`, which also sets the machine), a name, a prompt and Pin.",
    ),
    cmd(
        "chat.new",
        &[req("workspace")],
        "Start a chat in an agent workspace at once, with no dialog: workspace is an id from `ktrl workspace list` (like `local/workspace/homelab`, or `box/workspace/gtm` on another machine, which is where the chat runs). The chat is named after the workspace, with a number when that name is taken, and its space is shown when it is ready. session.new with kind chat opens the dialog instead, to name it, write a prompt or pin it.",
    ),
    cmd("space.close", &[opt("id"), opt("confirmed")], "Close a space and end its terminals (asks first unless confirmed)."),
    cmd(
        "session.color",
        &[opt("id"), opt("color")],
        "Mark a session (default: the shown one) with a color: a swatch token (swatch_red ... swatch_slate, the Color row), another theme token such as ansi6, or #rrggbb; empty clears it. A daemon session keeps it with the session.",
    ),
    cmd(
        "sound.set",
        &[opt("path")],
        "Choose the one sound every notification plays: path is a sound file (.wav .aiff .aif .mp3 .m4a .caf). It is copied into the app home's sounds/ folder, so it survives the original moving, and settings.json `sounds.file` and `sounds.enabled: true` are written. macOS plays all of them; Linux needs ffplay or mpv for mp3 and m4a (paplay and pw-play play wav and aiff); Windows plays wav and mp3. A file that cannot play falls back to Ktrlr's sound and Settings says why. Without path (or null) it goes back to Ktrlr's own sounds and deletes the copy.",
    ),
    cmd("sound.preview", &[], "Play the notification sound once: the chosen file, or Ktrlr's own. Nothing when sounds are off."),
    cmd(
        "session.notify",
        &[opt("id"), req("mode")],
        "Set how a session notifies you (default: the shown one): default (the Notifications settings), always (a desktop notification also while Ktrlr is in front, unless you look at it) or mute (nothing is delivered; the history keeps the rows). A daemon session keeps the mode with the session.",
    ),
    cmd(
        "session.dismiss_setup",
        &[opt("id")],
        "Dismiss the \"setup failed\" note of an active session whose setup commands failed (default: the shown one). The session keeps the run it dismissed in its props (ktrlr.setup_seen), so the note stays gone in every window, and a later run's failure shows again. A click on the note opens the log and dismisses it too.",
    ),
    cmd(
        "session.edit",
        &[opt("id")],
        "Open Edit for a daemon session or chat (default: the shown one): its name and its tags in one dialog, saved as one session.update. space.rename with no name opens it for a daemon session too.",
    ),
    cmd(
        "terminal.edit",
        &[opt("pane"), opt("terminal")],
        "Open Edit for a terminal (by pane or terminal address; default: the focused one): its name (empty: the automatic one) and its tags, which live on the daemon of the terminal's machine (tag.edit) and end with the terminal.",
    ),
    cmd("task.edit", &[req("id")], "Open Edit for a task or epic: its title and its tags in one dialog, saved as one task.update."),
    cmd(
        "session.tags",
        &[opt("id"), opt("tags")],
        "Set a daemon session's tags (default: the shown one): tags is a list or a comma-separated string, and the session ends up with exactly those (the daemon's session.update add_tags and remove_tags are the diff). With no tags, open Edit (session.edit).",
    ),
    cmd(
        "session.stop",
        &[opt("id")],
        "Stop a daemon session (default: the shown one): its terminals end, and its checkout, name and record stay. It stays in the sessions tree, dimmed, until session.start brings its agent and shells back.",
    ),
    cmd("session.start", &[opt("id")], "Start a stopped daemon session (default: the shown one) again: its agent and shells run in the same checkout. The first prompt is not kept."),
    cmd(
        "session.open",
        &[opt("id"), opt("terminal"), opt("agent"), opt("resume")],
        "Start one terminal in a daemon session (default: the shown one), in its checkout and with its environment: terminal `agent` (default) is its agent, `shell` a new shell, or the name of a terminal it was created with. A stopped session becomes active. An agent the active session runs already is shown, its conversation tab or its terminal's pane when the window has one, and no second one starts, unless `agent` or `resume` is given. It is how a session with no open tabs gets a terminal again. With terminal `agent`, `agent` names another agent program to open beside the session's, and `resume` a past conversation (`ktrl conversation history`) to continue; one that a conversation view runs already is shown there.",
    ),
    cmd(
        "session.tasks",
        &[opt("id")],
        "Show a daemon session's (default: the shown one) tasks inside it: the session's tab with a Tasks pane, else a new one, filtered to its repository, or for a chat to the tasks assigned to it.",
    ),
    cmd(
        "session.recycle",
        &[opt("id"), opt("force")],
        "End a daemon session (default: the shown one) and free its checkout for the next session; a worktree session's worktree and branch are removed. A checkout with uncommitted or unpushed work is refused with that work listed: a person sees a dialog, a script an error, and force true goes on anyway.",
    ),
    cmd(
        "session.delete",
        &[opt("id"), opt("force")],
        "Delete a daemon session (default: the shown one): end its terminals, remove the checkout the daemon made (a folder given by path is only forgotten) and drop the record. A person sees the risk dialog first; work at risk is refused as in session.recycle unless force true.",
    ),
    cmd(
        "machine.remove",
        &[req("machine"), opt("confirmed")],
        "Remove a machine the daemon links to: it closes the link and herdr-core forgets the machine. Terminals and data on the machine stay there. A person confirms first unless confirmed is true. Other machine changes are the daemon's machine.* ops.",
    ),
    cmd(
        "diff.open",
        &[opt("session"), opt("base"), opt("against"), opt("commit"), opt("before"), opt("after"), opt("path")],
        "Open a coding session's diff as a tab (default: the shown space's session): every changed file in one stream with a file list, against the session's branch by default. Review only: it does not stage or commit. A tab that shows that session's diff already is shown instead. base and its fields compare something else, as diff.target takes them (a conversation turn's card passes base turn with before and after), and path scrolls to that file. A chat or a session without a checkout opens it with the reason it has nothing to show. It reads again when the session's checkout changes (the daemon's diff.changed).",
    ),
    cmd(
        "conversation.switch",
        &[opt("pane"), opt("session"), opt("agent"), opt("view"), opt("force"), opt("send")],
        "Experimental (feature conversation). Switch the pane that shows a claude, codex or pi session's agent between its terminal and its conversation view, in place and keeping the conversation: view conversation (the default) or terminal. Names a pane, else the pane of a session's agent (`agent`, else its last-active one), else the shown space's. With view terminal, send is text the agent's terminal gets once it is ready, such as a terminal-only command (/login). A working agent, or one waiting on a claude Stop hook, is refused unless force is true, which stops its turn or ends the hook; from the pane's Terminal View button the app asks first.",
    ),
    cmd(
        "conversation.new",
        &[opt("pane"), opt("session"), opt("agent"), opt("force")],
        "Experimental (feature conversation). The agent a pane shows (else a session's `agent`, else its last-active one, in the shown space's session by default) starts a new conversation in the same pane and view, on a new id (the daemon's conversation.new). The old conversation stays in the agent's own records. A working agent, or one waiting on a claude Stop hook, is refused unless force is true; from the pane menu the app asks first.",
    ),
    cmd(
        "session.switch",
        &[opt("session"), opt("pane"), opt("agent"), opt("to"), opt("how"), opt("force")],
        "Move one agent of a session or chat to another agent and keep its conversation (the daemon's session.switch): the agent a pane shows, else the named session's `agent` (default its last-active one; the shown space's session by default). to is the agent's command line (codex, pi, claude --model opus). Without to a person gets a menu of the agents installed on the session's machine that it can switch to, each marked with how the conversation moves: it is kept as the new agent's own transcript (claude, codex, pi), or the new agent gets a summary. how is transcript or handoff, default as the daemon chooses. A working agent is refused unless force is true, which stops its turn; a person is asked first. A busy toast shows while it runs, and a notice says how the conversation moved. A stopped session is refused.",
    ),
    cmd(
        "conversation.close",
        &[opt("pane"), opt("session"), opt("agent")],
        "End one agent of a session or chat, as the x on its row does (the daemon's conversation.close): its process and terminal end and its other agents keep running. Its record stays, so opening its program again resumes its conversation. A chat stops when its last agent ends. Names the agent a pane shows, else a session and its `agent`.",
    ),
    cmd(
        "conversation.add_files",
        &[opt("pane"), req("paths")],
        "Experimental (feature conversation). Attach files of this computer to the message being written in a conversation pane (default: the focused one, else the only one), as a drop on the composer does: paths is a list of absolute paths. Each file shows as a badge above the text until the message is sent or its x removes it. A file over 8 MiB, a folder or a missing file is refused with the reason and the others are kept. Answers { attached, refused }.",
    ),
    cmd(
        "conversation.quote",
        &[opt("pane"), req("text"), opt("comment")],
        "Experimental (feature conversation). Quote text in the message being written in a conversation pane (default: the focused one, else the only one), as the Quote button on a selection in a reply does: text shows as a card above the composer, with comment in its comment field when given. Send puts each quote first as a Markdown block quote with its comment under it, then the typed text. Answers { quotes }, how many cards wait.",
    ),
    cmd(
        "conversation.shells",
        &[opt("pane"), opt("shown")],
        "Experimental (feature conversation). Show or hide the background shells popover of a conversation pane (default: the focused one, else the only one), as a click on its shells chip does: shown true or false, else it toggles. It lists the shells and monitors the agent left running past the call that started them, with their last output lines, the addresses they printed, Stop and Dismiss. Answers { shown, shells: [{ call, title, status }] }.",
    ),
    cmd(
        "conversation.questions",
        &[opt("pane"), opt("shown")],
        "Experimental (feature conversation). Open or fold the card of the questions an agent asked and went on without (ktrl ask create --wait 0) in a conversation pane (default: the focused one, else the only one), as a click on its question chip does: shown true or false, else it toggles. The open card takes conversation.question's keys, and left and right step to another question. Opened by an agent it leaves the person's keyboard where it is and takes their keys after a click. With no question it stays folded. Answers { shown, questions: [{ id, questions }] }.",
    ),
    cmd(
        "conversation.widgets",
        &[opt("pane"), opt("shown")],
        "Experimental (feature conversation). Show or hide the popover with the widgets of the agent's extensions (pi's setWidget) in a conversation pane (default: the focused one, else the only one), as a click on its chip does: shown true or false, else it toggles. With no widget it stays hidden. Answers { shown, widgets: [{ key, text }], statuses: [{ key, text }] }, where statuses are the extensions' status texts (pi's setStatus) in the line under the composer.",
    ),
    cmd(
        "conversation.scroll",
        &[opt("pane"), opt("pages"), opt("to")],
        "Experimental (feature conversation). Scroll a conversation pane's transcript (default: the focused one, else the only one) as the wheel does: pages moves by the pane's height, negative up toward older messages, and may be fractional; to \"bottom\" jumps to the latest and follows new output again, as the jump button and End do. to \"previous_message\" or \"next_message\" goes to the person's message before or after the one that shows, as Alt+Up and Alt+Down do. Scrolled more than a pane's height up, the jump button shows. Answers { following }.",
    ),
    cmd(
        "conversation.find",
        &[opt("pane"), opt("query"), opt("step")],
        "Experimental (feature conversation). Open the find bar of a conversation pane (default: the focused one, else the only one), as Cmd+F does there. It searches the person's messages and the agent's replies as shown, not their Markdown, also the ones off screen; tool calls and thinking are left out. query replaces the search text; case is ignored unless it has a capital letter. step \"older\" or \"newer\" goes to the next match that way and scrolls to it, as Enter and Shift+Enter do. Answers { query, matches, current, searching }: current counts from 1, and searching is true while the index still runs, so ask again for the final count.",
    ),
    cmd(
        "conversation.question",
        &[opt("pane"), opt("key"), opt("other")],
        "Experimental (feature conversation). Answer the question card waiting in a conversation pane (default: the focused one, else the only one) as the keyboard does. The card is the agent's own question, else the session's oldest `ktrl ask`: key is one key as an empty composer passes it to the card (1-9 pick an option, the number after the last option goes to Other, enter for Next or Answer, shift-tab back, s skips the shown question of a multi-question ask). other sets the shown question's Other text. Decline and Stop stay clicks. Answers { taken } and fails when no question is waiting.",
    ),
    cmd(
        "file.edit",
        &[opt("session"), opt("path"), opt("workflow"), opt("file"), opt("machine"), opt("line"), opt("pane")],
        "Open a file of a session's checkout (session and path, relative to it, as diff.changes names it; without path, the checkout folder itself), a workflow's YAML file (workflow, `<machine>/<id>`, beside its tab), or any file by its absolute path on a machine (file, with machine, default local; Drive's Open in editor uses it, and the terminal editor opens it in a new space in the file's folder there), at line in the person's editor (settings.json editor). The terminal editor (default) runs $VISUAL or $EDITOR as `editor +line ./path` (helix: `./path:line`; settings.json editor_line) in a pane split beside the session's diff pane (or pane), in the checkout on the session's machine, so a remote session's file opens there. zed or code open it through their URL, with their ssh remote mode for another machine (zed takes no line there). A deleted file is refused.",
    ),
    cmd(
        "diff.target",
        &[opt("base"), opt("against"), opt("commit"), opt("before"), opt("after"), opt("path"), opt("pane")],
        "Change what a diff pane compares (default pane: the focused diff, else the only one): base is branch (default; against is a full ref such as refs/remotes/origin/dev, default the remote's default branch; with base commit it decides which commits are the branch's), uncommitted, staged, unstaged, last_commit, commit (commit is a commit id, default the newest of the branch) or turn (what one conversation turn changed: before and after are the snapshots its turns entry in conversation.show names). path scrolls to that file. The pane keeps it with the tab.",
    ),
    cmd("diff.next_file", &[opt("pane")], "In a diff pane, scroll to the next file (in an isolated diff, show the next file)."),
    cmd("diff.prev_file", &[opt("pane")], "In a diff pane, scroll to the previous file (in an isolated diff, show the previous file)."),
    cmd("diff.next_hunk", &[opt("pane")], "In a diff pane, scroll to the next hunk, across files."),
    cmd("diff.prev_hunk", &[opt("pane")], "In a diff pane, scroll to the previous hunk, across files."),
    cmd(
        "diff.prev_commit",
        &[opt("pane")],
        "In a diff pane, show the commit before the one shown (older); from any other target, the branch's newest commit. The answer has the place: commit 3 of commits 12, from the branch's oldest.",
    ),
    cmd(
        "diff.next_commit",
        &[opt("pane")],
        "In a diff pane, show the commit after the one shown (newer); from any other target, the branch's oldest commit, so a review reads them in order. The bar over the diff has the same steps. Go back to the whole branch with diff.target.",
    ),
    cmd("diff.isolate", &[opt("pane")], "In a diff pane, show only the file at the top, or every file again."),
    cmd("diff.fold", &[opt("pane")], "In a diff pane, fold or unfold the file at the top to its header."),
    cmd("diff.rail", &[opt("pane")], "In a diff pane, hide or show the file list."),
    cmd("diff.split", &[opt("pane")], "In a diff pane, show the old and new sides side by side, or in one column again. The pane keeps it with the tab."),
    cmd("diff.wrap", &[opt("pane")], "Wrap long lines in the diff, or keep each on one line and scroll sideways. Every diff pane in every window follows the choice."),
    cmd(
        "diff.viewed",
        &[opt("pane")],
        "In a diff pane, mark the file at the top viewed (it folds, and the next file not viewed comes up) or clear its mark. The mark is the session's (review.viewed) and stops counting once the file's diff changes.",
    ),
    cmd("diff.hide_viewed", &[opt("pane")], "In a diff pane, leave viewed files out of the stream and the file list, or show them again. The pane keeps it with the tab."),
    cmd(
        "diff.overview",
        &[opt("pane")],
        "In a diff pane, open or close the Overview page: what is compared with Walk, the files, each open agent review with its summary and an X that dismisses it, and every comment in order (a click opens it in the diff). While a walk is on, it replies to the walk's comment. Answers `overview`.",
    ),
    cmd(
        "diff.walk",
        &[opt("pane")],
        "In a diff pane, start a walk through the open agent comments in the file list's order, a file's own comment first, then by line. It needs the Branch comparison, where the cards are drawn. While it runs, n and p (diff.next_comment, diff.prev_comment) move between comments and scroll each into view, d dismisses the current one and moves on, and escape stops. The bar shows `comment 3 of 10`.",
    ),
    cmd("diff.next_comment", &[opt("pane")], "In a diff pane, go to the next comment of the walk. Nothing happens outside a walk."),
    cmd("diff.prev_comment", &[opt("pane")], "In a diff pane, go to the previous comment of the walk. Nothing happens outside a walk."),
    cmd("diff.dismiss", &[opt("pane")], "In a diff pane, dismiss the walk's comment and move on to the next. It needs a walk; a card's own X dismisses any comment."),
    cmd("diff.stop_walk", &[opt("pane")], "In a diff pane, close the Overview page when it shows, else end the walk and leave the comments as they are."),
    cmd(
        "diff.comment",
        &[opt("kind"), opt("path"), opt("line"), opt("end_line"), opt("side"), opt("text"), opt("pane")],
        "In a diff pane, open a comment box for your own comment (a draft the agent gets with Send). Default: lines, on the rows you dragged over, else the row at the top of the view; path and line (end_line, side additions or deletions) name the rows from a script. kind file comments on a file (path, default the file at the top); for the changes as a whole, send with a note. With text it saves at once instead of leaving the box open; Cmd+Enter (Ctrl+Enter) saves and Escape cancels the open box. It answers `composer` (lines, file, reply or edit; null when none is open) and `draft` (your comments so far).",
    ),
    cmd("diff.note", &[opt("path"), opt("text"), opt("pane")], "In a diff pane, open a box for a comment on a whole file (default: the file at the top); with text it saves at once."),
    cmd(
        "diff.reply",
        &[opt("comment"), opt("text"), opt("pane")],
        "In a diff pane, open a reply box under an open agent comment (default: the walk's comment; r does this during a walk). The reply goes out under that comment with Send. With text it saves at once.",
    ),
    cmd(
        "diff.send",
        &[opt("note"), opt("to"), opt("agent"), opt("open"), opt("pane")],
        "In a diff pane, type your draft comments and every open agent comment (with your replies under them) into the session's agent (the one that changed last) as a `# Code Review Feedback` text. note leads it as a comment on the changes (not stored); to is another session on the same machine (a chat), agent another agent of this session, by its name. It is refused with nothing to send, and to the agent while the agent waits on a prompt. It answers `sending`; `sent` is the number of comments the last send typed. A failed send raises a toast that can copy the text. open menu shows the Send menu (the other places to send to), open note the box for a note and open github the Post to GitHub dialog (refused without an open GitHub pull request or a comment to post), as their clicks do, instead of sending.",
    ),
    cmd(
        "diff.search",
        &[opt("query"), opt("step"), opt("pane")],
        "In a diff pane, put the keyboard in the search field. With query, search the shown rows for it (case-insensitive unless it has a capital) and go to the first match; step 1 or -1 goes to the next or previous match. It answers the match count and which one is shown. Escape in the field clears it.",
    ),
    cmd(
        "run.open",
        &[req("id")],
        "Open a run (a background command the daemon ran, such as a session's create) as a tab: its steps with status and duration, and its log, live while it runs. A tab that shows the run already is shown instead. The id is a session's `run_id`, or `ktrl run list`'s.",
    ),
    cmd(
        "workspace.open",
        &[req("id"), opt("schedule")],
        "Open an agent workspace (an id from `ktrl workspace list`, like `local/workspace/homelab`) in an editor tab: name, command, MCP servers, skill packages, context and problems, saved with Save through the daemon. A tab that shows it already is shown instead. An external workspace shows read-only. schedule (a schedule id from its manifest) unfolds that schedule's editor in the Schedules section.",
    ),
    cmd(
        "workspace.new",
        &[opt("machine"), opt("plugin"), opt("existing")],
        "Open a tab that makes an agent workspace on a machine (default: local; the form's Machine picker changes it) in a plugin (plugin picks one of the machine's own plugins; the form's Plugin picker changes it; default: the one last used on that machine, else none): a folder name, name, command, MCP servers, skill packages and context. With existing true the tab registers a folder that already has an agent-workspace.yaml (its path on that machine) instead. Both end in the editor on the new workspace.",
    ),
    cmd(
        "workspace.edit",
        &[req("id")],
        "Open Edit for a chat workspace (`local/workspace/homelab`): its name and its tags in one dialog. Its tags count for its chats and schedules on a Code page. The Edit... entry of a workspace row's menu in the Chats section does the same.",
    ),
    cmd(
        "repo.checkout_settings",
        &[req("repo"), opt("machine")],
        "Open the checkout settings of a repository on a machine (default: local): whether its new sessions are a full clone or a worktree, and whether full clones and worktrees are copied on write (macOS only). Saved in that machine's daemon.json; sessions that exist keep their checkouts. The Checkout settings... entry of a repository group's menu in the Sessions section does the same.",
    ),
    cmd(
        "drive.edit",
        &[req("id")],
        "Open Edit for a Drive document or folder (`local/drive/hay-kot/ktrlr/plans/a.md`; the project id alone is the project folder): its tags. A tagged item shows on a Code page whose filter it passes, in the Drive section. Edit tags... in a Drive row's menu or the Drive section does the same.",
    ),
    cmd(
        "run.edit",
        &[req("id")],
        "Open Edit for a run (`r-1a2b3c4d`, `box/r-1a2b3c4d`): its tags. A run also counts its session's tags on a Code page. The Edit tags... entry of a row's menu in the Runs section does the same.",
    ),
    cmd(
        "schedule.edit",
        &[req("id")],
        "Open Edit for a workspace's schedule (`local/workspace/homelab#daily`): its name and its own tags in one dialog. The Edit... entry of a row's menu in the Schedules section does the same.",
    ),
    cmd(
        "workspace.delete",
        &[req("id"), opt("confirmed")],
        "Delete an agent workspace and its chats: the folder moves to the Trash of its machine. An external workspace is only unregistered. A person confirms first unless confirmed is true; without it an agent's call fails and says what it would delete. Its editor tabs close.",
    ),
    cmd("run.retry", &[req("id")], "Start an ended run again (a failed session create repeats itself on the same session) and open the run it starts. It is a new run, linked to this one."),
    cmd(
        "drive.open",
        &[opt("project"), opt("path"), opt("pick"), opt("memories"), opt("memory")],
        "Show the Drive page: a project picker over every machine's Drive projects (grouped Repos, Workspaces, Shared, Personal), the project's folders and documents, and the open document. project (an id from drive.projects, like local/drive/hay-kot/ktrlr) shows that project; path opens that document in it; pick: true opens the project picker for the person to choose. memories: true shows the project's Memories page in the reader's place (the memories of its scope, retired ones faded, a filter over them, New memory in its top bar, and Edit, Approve, Retire or Restore, Delete, Move or copy, Accurate or Wrong with a note, and its History with Restore before this on the selected one), and memory (an id from memory.list, like local/mem-1a2b3c4d) selects one there. A Drive pane in a tab (the new-tab menu) reads the same way and keeps its document across restarts.",
    ),
    cmd(
        "drive.snapshot",
        &[opt("pane"), req("out")],
        "Write a PNG of the page an HTML document shows in a Drive pane. pane is a pane id (default: the first Drive pane on screen that shows an HTML document); out is an absolute path ending in .png. It answers { snapshot: out } once the file is written, or fails with \"no HTML document on screen\". Only macOS shows HTML as a page. A web view is a hole in the window's own frame (`ktrlr shot`, `mise run shot`), so this is the only way to see what a page draws; the pane's chrome and overlays are not in it.",
    ),
    cmd(
        "drive.diagrams",
        &[opt("pane"), opt("out")],
        "Report the Mermaid fences of the Markdown document in a Drive pane, in order. pane is a pane id (default: the first Drive pane on screen that shows a Markdown document). It answers { diagrams: [{ index, line, state, width?, height?, error?, error_line? }] }: state is ready (width and height are the diagram's own size in px), pending (still rendering: ask again) or failed (error is Mermaid's message, error_line the 1-based line inside the fence when it names one). out (an absolute folder) also writes diagram-<index>.svg for each ready one: the SVG the card draws. Fails with \"no Markdown document on screen\".",
    ),
    cmd(
        "drive.diagram",
        &[opt("pane"), req("index")],
        "Show the index-th Mermaid diagram (from 0, as drive.diagrams numbers them) of the Markdown document in a Drive pane full screen, in a modal overlay at 94% of the window with the card's zoom and pan controls. pane is a pane id (default: the first Drive pane on screen that shows a Markdown document). It answers { overlay: id }; opening it again replaces it, and Escape or overlay.close closes it. Fails with \"no diagram <index>\" or \"no Markdown document on screen\". The overlay keeps the diagram's text from when it opened and does not follow later edits.",
    ),
    cmd(
        "drive.mkdir",
        &[opt("pane"), opt("project"), opt("path"), opt("in")],
        "Make a folder in a Drive project, and every missing folder above it. path is the folder, like plans/new, relative to the project; project defaults to the one the Drive view shows (an id from drive.projects), and pane to the first Drive view on screen (a pane id, or page for the Drive page). It answers { project, path, created } with each folder made, or the daemon's refusal: a name that is empty, hidden (starts with a dot) or has .., a path that exists already, a file in the way. A person's call with no path opens the New folder dialog inside folder `in` (default: the top of the project); an agent's call without path fails. A project on a machine that is offline fails and says nothing changed.",
    ),
    cmd(
        "drive.rename",
        &[opt("pane"), opt("project"), opt("path"), opt("name")],
        "Rename a document or folder of a Drive project, in the folder it is in. path defaults to the open document, and name is the new name alone, with no slash and no leading dot. A document keeps its kind: a name without its extension gets it (b becomes b.md), and a name with the other kind's extension is refused. Answers { project, from, to, kind, moved }; a rename to the same name has moved false and changes nothing. The open document follows in every pane and window that shows it. A person's call with no name opens the Rename dialog; an agent's call without name fails. It does not move between folders.",
    ),
    cmd(
        "drive.move",
        &[opt("pane"), opt("project"), opt("path"), opt("to")],
        "Move a document or folder of a Drive project to another folder, or to a new path. path defaults to the open document, and to is its new path in the same project, including its name, like plans/old/a.md; missing folders above it are made. A document keeps its kind: a name without its extension gets it. Answers { project, from, to, kind, moved }; a move onto its own path has moved false and changes nothing. A folder cannot move into itself, nothing is overwritten, and the project folder cannot move. The open document follows in every pane and window that shows it. A person's call with no to opens the Move to dialog; an agent's call without to fails. Use drive.rename to change only the name.",
    ),
    cmd(
        "drive.comment",
        &[opt("pane"), opt("project"), opt("path"), opt("text"), opt("quote")],
        "Comment on a Markdown document in a Drive pane: the comment is added to the document's draft, kept on the document's machine, and shows in the reader's comments column. It is on quote when given (text that occurs in the document's Markdown), else on the text selected in the reader, else on the whole document. text is the comment. path defaults to the open document and must be it; the document must be Markdown. Answers { project, path, comments: [{ id, text, quote }] } with every comment of the draft. A person's call with no text opens the composer on the selection (or quote) and answers { asked }; an agent's call without text fails. Read the comments with ktrl drive comments.",
    ),
    cmd(
        "drive.send_comments",
        &[opt("pane"), opt("project"), opt("path"), opt("session"), opt("note")],
        "Send the draft comments on a Markdown document in a Drive pane to an agent: they are typed into the session's agent as a Document Feedback message, with each comment's quote, and the draft is marked sent. path defaults to the open document and must be it. session is a session or chat id from the sessions list, on any machine (box/s-1a2b); an agent that waits on a prompt is refused. note is a comment on the whole document, typed first and not kept in the draft. Answers { project, path, session, sent }. A person's call with no session opens the Send comments dialog and answers { asked: \"session\" }; an agent's call without session fails. With no comments in the draft it fails.",
    ),
    cmd(
        "drive.discard_comments",
        &[opt("pane"), opt("project"), opt("path"), opt("confirmed")],
        "Discard the unsent draft comments on a document in a Drive pane: they leave the reader's comments column and are not sent. Nothing is deleted: the daemon keeps the draft as a dismissed review, which ktrl drive comments --status dismissed lists. path defaults to the open document and must be it. A person's call asks first and answers { asked: \"confirm\" } unless confirmed is true; an agent's call discards at once and answers { project, path, discarded }. With no comments in the draft it fails.",
    ),
    cmd(
        "drive.delete",
        &[opt("pane"), opt("project"), opt("path"), opt("confirmed")],
        "Delete a document or an empty folder of a Drive project for good: there is no trash. path defaults to the open document. A folder that holds anything is refused, and so is the project folder itself. Answers { project, path, kind }. A person confirms first unless confirmed is true; an agent's call deletes at once. A pane that was opened for the document closes with it, and any other pane clears it.",
    ),
    cmd(
        "drive.memory_delete",
        &[opt("pane"), req("id"), opt("confirmed")],
        "Delete a memory for good, with its links, feedback and revisions, from the Memories page of a Drive pane: id is a memory id from memory.list (local/mem-1a2b3c4d, box/mem-1a2b3c4d). Answers { id }. A person confirms first unless confirmed is true; an agent's call deletes at once (ktrl memory delete does the same without a window). To keep a memory that no longer holds for the evidence that names it, retire it instead.",
    ),
    cmd(
        "drive.memory_verdict",
        &[opt("pane"), req("verdict"), opt("note"), opt("send")],
        "Pick Accurate or Wrong under the memory a Drive pane shows, as a click does: verdict is accurate or wrong, and the one-line note opens for a reason, with note's text when given. Nothing is sent until send is true (or the person presses Enter or Send); Esc in the note drops the pick. Answers { id, verdict, sent }. ktrl memory feedback gives a verdict without a window.",
    ),
    cmd(
        "drive.reveal",
        &[opt("pane"), opt("project"), opt("path")],
        "Show a Drive item in the system's file manager (selected in Finder on macOS, its folder elsewhere). path defaults to the open document, else the project folder. Answers { path } with the absolute path. Only the computer you sit at has the file: a project on another machine fails with \"On <machine>\".",
    ),
    cmd(
        "drive.copy_path",
        &[opt("pane"), opt("project"), opt("path"), opt("relative")],
        "Copy the absolute path of a Drive item to the clipboard. path defaults to the open document, else the project folder. Answers { text }: the path on the project's own machine, with the machine in front (box:/srv/drive/a.md) when that is not this computer. relative: true copies the path inside the project instead (plans/a.md, as Copy relative path in a row's menu does), which every machine shares.",
    ),
    cmd(
        "drive.collapse_all",
        &[opt("pane")],
        "Fold every folder of a Drive view's Files tree, as Collapse all in the Files heading's menu and Cmd+Left (Ctrl+Left off macOS) in the tree do. pane is a pane id or page (default: the first Drive view on screen). Answers { folded } with the number of folded folders.",
    ),
    cmd(
        "drive.expand_all",
        &[opt("pane")],
        "Open every folder of a Drive view's Files tree, and the Files section when it is folded, as Expand all in the Files heading's menu and Cmd+Right (Ctrl+Right off macOS) in the tree do. Answers { folded: 0 }.",
    ),
    cmd(
        "drive.locate",
        &[opt("pane"), opt("path"), opt("alone")],
        "Show a Drive item in its view's Files tree: the folders above it open, a folded tree or Files section opens, a search clears, and the tree's cursor goes to its row, scrolled into view. path defaults to the open document. alone: true folds every other folder first (Collapse to open document in the Files heading's menu). Show in tree in the reader's More actions and Cmd+Alt+L (Ctrl+Alt+L off macOS) do it for the open document and give the tree the keyboard. Answers { path }; fails with \"no <path> in this project\" when the tree does not list it, or \"No document is open\".",
    ),
    cmd(
        "drive.table_show",
        &[opt("pane"), opt("row"), opt("column"), opt("sort"), opt("descending"), opt("filter")],
        "Move the open CSV or TSV table's cursor to row and column (from 0, in the shown order) and scroll to it, and ask for a sort (a column from 0, descending: true for the other way, null for the file's order) or a filter (rows that contain the text; \"\" for none). The Text view switches back to the table. Answers { rows, complete, sort, filter, pending, cursor, shown }, shown true once the cursor's cell has loaded: a new sort or filter shows once the document's machine has built it, so pending is true until then; call again with no arguments to read the state. Fails with \"No table is open\" when the view shows no table.",
    ),
    cmd(
        "drive.send",
        &[opt("pane"), opt("project"), opt("path"), opt("session")],
        "Send an agent a line that points at a Drive document: \"Read <absolute path>\", typed into the session's agent with enter pressed, never forced. path defaults to the open document; session is a session or chat id from the sessions list (box/s-1a2b on another machine). Answers { project, path, session }. The path exists only on the document's own machine, so a session on another machine fails with \"The document is on <machine>\"; an agent that waits on a prompt is refused with the daemon's words. A person's call with no session opens the Send to agent dialog and answers { asked: \"session\" }; an agent's call without session fails.",
    ),
    cmd(
        "runs.open",
        &[opt("id"), opt("session")],
        "Show the Runs page: every run the daemon has, newest first, with a status and a kind filter and the selected run's steps and log beside the list. id selects that run (the filters clear so it shows); session narrows the list to the runs of that session. Cancel and Retry in the page act on the selected run.",
    ),
    cmd(
        "needs_you.open",
        &[opt("ask")],
        "Open the Needs you pop-over, which hangs from its button in the page bar: everything that waits for the person on every machine. The questions of `ktrl ask` and of the agents themselves show on a card to answer there, commands that need a yes, guests who ask to join a share and messages guests suggest have their buttons on a row, and an agent that waits on something only its own screen can answer has Open, as has a diff file held back from the guests of a share. Questions their agent went on without come last. A second call puts the keyboard in the open pop-over. ask (an id from `ktrl ask list`) opens that question; it fails when no such question is open. The `cmd-shift-y` key (`ctrl-shift-y` off macOS) does it. Needs the needs-you feature.",
    ),
    cmd(
        "inbox.open",
        &[opt("inbox"), opt("item")],
        "Open an inbox as a tab: its cards in one column, newest first under Today, Yesterday, This week and Older. inbox is `<machine>/<id>` as `ktrl inbox list` shows it (default: the one selected in the Inbox panel, else the first). item is a card's id (`ktrl inbox item list`): it opens in the side panel, or over the list in a narrow pane, and the column scrolls to it, as a click on its notification does. The inbox's own tab is shown when it is open already; a pane beside a session is not that tab (`pane.split {direction, view: \"inbox\", props: {inbox}}` makes one). Opening the tab reads nothing: a card is read once it went off the top of the list, or when it is selected, opened or archived. Needs the inbox feature.",
    ),
    cmd(
        "workflow.open",
        &[req("workflow")],
        "Open a workflow as a tab: the workflow view, a graph of the workflow's nodes (sources, scripts, deliver nodes) and the wires between them. Drag the canvas to pan, scroll with Cmd (Ctrl off macOS) held or use the +/- buttons to zoom, and Fit shows the whole graph. workflow is `<machine>/<id>` (`ktrl workflow list`), or a bare `<id>` for this machine. A tab that shows the workflow already is shown instead. A click on a row of the Workflows panel does the same. Needs the inbox feature.",
    ),
    cmd(
        "workflow.new",
        &[opt("machine"), opt("title"), opt("plugin")],
        "Make an empty workflow (`workflow.create` of the daemon) on machine (default: this one), in the machine's own plugin named by plugin (an agent's call without one gets the daemon's refusal), and open it as `workflow.open` does. title names it (default: \"New workflow\"). A person's call without machine, title or plugin opens a dialog with a name field, a machine picker when the app knows other machines (this computer first; a machine that is not connected is listed faded) and a Plugin picker (that machine's own plugins and New plugin...; it starts on the plugin last used on that machine, else its only one, and Create waits for a plugin). The + button of the Workflows section does the same. Needs the inbox feature.",
    ),
    cmd(
        "workflow.run",
        &[req("workflow"), req("node")],
        "Run now: start a workflow's chat or session node that a cron source feeds, at once, with the cron's message for this minute (`workflow.run` of the daemon). workflow is `<machine>/<id>` or a bare `<id>` for this machine; node is the node's id. It starts even when the workflow is switched off or the node is at max_live, and a second run of the node in the same minute is refused. It answers at once; a refused or failed start raises a toast. Run now in a row's menu in the Workflows section does the same; it lists the nodes a cron feeds. Needs the inbox feature.",
    ),
    cmd(
        "workflow.panel",
        &[opt("pane")],
        "In a workflow tab (default: the focused one, else the only one), show or hide the descriptions panel so the graph takes the whole width. Every workflow tab shares the choice, and it is kept across restarts. Replies {shown}. The tab's panel button and B do the same.",
    ),
    cmd(
        "workflow.palette",
        &[opt("pane")],
        "In a workflow tab (default: the focused one, else the only one), show or hide the node palette on the left: the node types of the workflow's machine, grouped, with a filter. Drag a type onto the graph, or double-click it, to add a node (`workflow.change` of the daemon). Every workflow tab shares the choice. Replies {shown}. The tab's palette button does the same.",
    ),
    cmd(
        "workflow.remove",
        &[opt("pane"), opt("node"), opt("wire")],
        "In a workflow tab (default: the focused one, else the only one), remove a node with its wires, or a wire (`wire`: {from, out, to}), from the workflow through `workflow.change` of the daemon. With neither, it removes the selected node or wire. Cmd-Z (`workflow.undo`) brings it back. A toast names any other node whose settings still name a removed one. Replies {removed}: false when there is nothing to remove or a change is still on its way. Delete or Backspace on the graph, and Remove in a node's or a wire's right-click menu, do the same.",
    ),
    cmd(
        "workflow.undo",
        &[opt("pane")],
        "In a workflow tab (default: the focused one, else the only one), undo the last change the tab made to the workflow (a node added from the palette, a wire drawn between ports), by sending its opposite to the daemon. Replies {undone}: false when the tab has nothing to undo or a change is still on its way. Cmd-Z (Ctrl-Z off macOS) in the tab does the same.",
    ),
    cmd(
        "workflow.preview",
        &[opt("pane")],
        "In a workflow tab (default: the focused one, else the only one), run Preview: `workflow.preview` of the daemon on the saved workflow, which saves nothing. Each node card then shows its run (done with its counts, failed with its error, or skipped when nothing reached it). Replies {started}: false while a preview already runs or the workflow has no graph. The tab's Preview button does the same.",
    ),
    cmd(
        "workflow.delete",
        &[req("workflow"), opt("confirmed")],
        "Delete a workflow (`workflow.delete` of the daemon): its file goes, the items it delivered stay in their inboxes, and its tabs close. workflow is `<machine>/<id>` or a bare `<id>` for this machine. A person confirms first unless confirmed is true; an agent's call deletes at once. A row's menu in the Workflows section does the same. Needs the inbox feature.",
    ),
    cmd(
        "workflow.to_plugin",
        &[req("workflow"), opt("to"), opt("copy")],
        "Move a workflow into a plugin of its machine's own collection (`plugin.move` of the daemon), or with copy true copy it there (`plugin.copy`; the copy starts switched off). to is the plugin's id from `ktrl plugin list`. A move keeps its inbox items, read marks, runs and switch, and closes its tabs, since its id changes to `<plugin>:<stem>`. A person's call without to opens a menu of the plugins it can go into; an agent's call needs to. Move to plugin... and Copy to plugin... in a row's menu in the Workflows section do the same. Needs the inbox feature.",
    ),
    cmd(
        "workspace.to_plugin",
        &[req("id"), opt("to"), opt("copy")],
        "Move an agent workspace (`local/workspace/notes`) into a plugin of its machine's own collection (`plugin.move` of the daemon), or with copy true copy its own files there (`plugin.copy`; its schedules start off). to is the plugin's id from `ktrl plugin list`. A move keeps its chats, schedules, memories and Drive folder, and closes its editor tabs; it is refused while a chat could be resumed. A person's call without to opens a menu of the plugins it can go into; an agent's call needs to. Move to plugin... and Copy to plugin... in a workspace row's menu in the Chats section do the same.",
    ),
    cmd(
        "inbox.new",
        &[opt("title"), opt("machine"), opt("folder")],
        "Make an inbox (`inbox.create` of the daemon) on machine (default: this one; the folder's machine when folder is given) with title, in folder (`<machine>/<id>`, default none). A person's call without title opens a dialog with a name field, and a machine picker when other machines are known and machine is not given; an agent's call needs title. The + button of the Inbox section does the same. Needs the inbox feature.",
    ),
    cmd(
        "inbox.move",
        &[req("inbox"), opt("folder")],
        "Move an inbox into a folder (`inbox.update` of the daemon): folder is `<machine>/<id>` of a folder on the inbox's machine, or an empty text for no folder. A person's call without folder opens a menu of that machine's folders and No folder; an agent's call needs folder. Needs the inbox feature.",
    ),
    cmd(
        "inbox.delete",
        &[req("inbox"), opt("confirmed"), opt("force")],
        "Delete an inbox (`inbox.delete` of the daemon) with its memberships and tags, and close its tabs. inbox is `<machine>/<id>` or a bare `<id>` for this machine. The daemon refuses while a workflow still delivers to the inbox and names the workflows: a person then sees a second confirm that deletes anyway, an agent's call fails with the daemon's words unless force is true. A person confirms first unless confirmed is true. A row's menu in the Inbox section does the same. Needs the inbox feature.",
    ),
    cmd(
        "inbox_folder.new",
        &[opt("name"), opt("machine"), opt("parent")],
        "Make an inbox folder (`inbox_folder.create` of the daemon) named name on machine (default: this one; the parent's machine when parent is given), inside parent (`<machine>/<id>` of a folder, default none: at the top). Folders nest to any depth. A person's call without name opens a dialog with a name field, and a machine picker when other machines are known and machine is not given; an agent's call needs name. The folder button of the Inbox section does the same. Needs the inbox feature.",
    ),
    cmd(
        "inbox_folder.move",
        &[req("folder"), opt("parent")],
        "Move an inbox folder into another folder (`inbox_folder.update` of the daemon): parent is `<machine>/<id>` of a folder on the same machine, not the folder itself or one inside it, or an empty text for the top. A person's call without parent opens a menu of the folders it can go into and Top level; an agent's call needs parent. A folder row's menu in the Inbox section has Move to folder... and New folder inside... (`inbox_folder.new {parent}`). Needs the inbox feature.",
    ),
    cmd(
        "inbox_folder.delete",
        &[req("folder"), opt("confirmed")],
        "Delete an inbox folder (`inbox_folder.delete` of the daemon): its inboxes and folders stay and move up into its parent (to the top when it has none), and its tags go. folder is `<machine>/<id>` or a bare `<id>` for this machine. A person confirms first unless confirmed is true; an agent's call deletes at once. A row's menu in the Inbox section does the same. Needs the inbox feature.",
    ),
    cmd(
        "inbox.refresh",
        &[opt("inbox"), opt("workflow")],
        "Poll the workflow sources now (`workflow.refresh` of the daemon): the sources of the workflows that deliver to inbox (`<machine>/<id>`), or those of workflow (`<machine>/<id>`), or without either the focused inbox tab's inbox (the `r` key), else every workflow on every machine that answers. It answers at once; the items come in as the poll finishes. Needs the inbox feature.",
    ),
    cmd(
        "inbox.archive",
        &[opt("item"), opt("items"), opt("archived")],
        "Archive an inbox item, or bring it back: it leaves the inbox's open list for its Archived group (`inbox_item.archive` of the daemon). item is `<machine>/i-xxxx` as `ktrl inbox item list` shows it (default: the selected item of the focused inbox tab), or items a list of them; archived false unarchives (default: the opposite of what the item is now, and true for items). The selection goes to the next card. The `e` key in an inbox tab and the Archive button on each open card do the same. It answers at once. Needs the inbox feature.",
    ),
    cmd(
        "inbox.archive_read",
        &[opt("inbox"), opt("pane")],
        "Archive every read card of an inbox (`inbox.archive_read` of the daemon): inbox is `<machine>/<id>` (default: the focused inbox tab's). Unread cards stay, and so does a question that waits for its answer. A toast says how many went, with Undo. The inbox's ... menu has it as Archive all read. It answers at once. Needs the inbox feature.",
    ),
    cmd(
        "inbox.action",
        &[req("item"), req("action")],
        "Run an item action of this machine's `actions.yml` on an inbox item (`action.run` of the daemon, as a run): item is `<machine>/i-xxxx`, action the action's id as `ktrl action list` shows it. An action with inputs, or one that starts a session, opens a dialog for its inputs and machine first; any other runs at once. A refused or failed start raises a toast. The entries of an item's ⋮ menu do the same. Needs the inbox feature.",
    ),
    cmd(
        "session.action",
        &[req("session"), req("action")],
        "Run a session or status bar action of `actions.yml` on a session (`action.run` of the daemon, as a run): it runs on the session's machine, with that machine's `actions.yml`, in the session's folder. session is the session's id (`box/s-xxxx` for one on another machine), action the action's id. An action with inputs opens a dialog first; any other runs at once. A refused or failed start raises a toast. The session row menu's action entries and the status bar's action buttons do the same.",
    ),
    cmd(
        "inbox.start_session",
        &[opt("item")],
        "Open the New Session dialog for an inbox item: on the item's machine, with its repository, the head branch of a pull request, a name from its title and a first prompt that carries its title, link and a summary of its body. The session records the item it came from (`source_item`), and the opened card lists it. item is `<machine>/i-xxxx` (default: the selected item of the focused inbox tab). A person's call only: an agent calls `session.create` with source_item, and branch for a pull request's head. The `s` key in an inbox tab, the item's ⋮ menu and the opened card do the same. Needs the inbox feature.",
    ),
    cmd(
        "inbox.send",
        &[opt("item"), opt("session")],
        "Send an inbox item to a running session or chat: types its title, link and a summary of its body into the agent with enter pressed (`session.send`), never forced, so an agent waiting on a prompt refuses. item is `<machine>/i-xxxx` (default: the selected item of the focused inbox tab); session is a session or chat id from the sessions list (box/s-1a2b on another machine). A person's call without session opens the Send to session dialog, which lists the running sessions and chats of every machine; an agent's call needs session. Answers { item, session } once the agent has the text. The `shift-s` key in an inbox tab, the item's ⋮ menu and the opened card do the same. Needs the inbox feature.",
    ),
    cmd(
        "inbox.next",
        &[opt("pane")],
        "In an inbox tab, select the next card of the open ones as the column shows them (after a search and the sort), and scroll to it. With nothing selected it takes the first. It stops at the last. The `j` and down keys do it.",
    ),
    cmd("inbox.prev", &[opt("pane")], "In an inbox tab, select the previous open card. It stops at the first. The `k` and up keys do it."),
    cmd("inbox.open_url", &[opt("pane")], "In an inbox tab, open the selected card's link in the browser. The `o` key does it."),
    cmd(
        "inbox.seen",
        &[opt("inbox"), opt("pane")],
        "Mark every card of an inbox read (`inbox.seen` of the daemon): inbox is `<machine>/<id>` (default: the focused inbox tab's). The `shift-a` key does it. It answers at once.",
    ),
    cmd(
        "inbox.search",
        &[opt("query"), opt("pane")],
        "In an inbox tab, put the keyboard in the search box, or with query set the search: `author:octo repo:acme/app kind:pr state:open tag:work is:unread` (`tag:` matches the tags of the item's inbox, its folder and its repository), `-` negates, a comma lists values, and other words match the title or `repo#num`. It filters the loaded open and archived items; the tab keeps it. The `/` key does it.",
    ),
    cmd(
        "inbox.sort",
        &[opt("order"), opt("pane")],
        "In an inbox tab, order the open cards: order is newest (default), oldest or unread (newest first, unread ahead of read inside each day divider). Without order it goes to the next one. The tab keeps it.",
    ),
    cmd(
        "inbox.details",
        &[opt("show"), opt("pane")],
        "In an inbox tab, open or close the selected card in the side panel: show true or false, without it the panel flips. In a narrow pane the card takes the whole pane. An inbox whose cards show in full (`inbox.update` cards full, the default) has no panel until a card is opened; one with short cards shows the selected card there, a click opens it, and the tab keeps that. The Enter key opens the card and the `p` key flips the panel.",
    ),
    cmd(
        "inbox.mark",
        &[opt("item"), opt("read"), opt("pane")],
        "In an inbox tab, mark one card read or unread (`inbox_item.mark` of the daemon): item is an open card of that inbox (default: the selected one), read true or false (default: the opposite of what the card is now). A card is also marked read when it is selected or opened, and when it goes off the top of the list. The `u` key does it.",
    ),
    cmd("inbox.escape", &[opt("pane")], "In an inbox tab, close an opened card; then clear the search; then the selection. The Esc key does it."),
    cmd(
        "inbox.edit",
        &[req("id"), opt("kind")],
        "Open Edit for an inbox or a folder: its name and its tags in one dialog. The name goes to `inbox.update` or `inbox_folder.update` and the tags to `tag.edit`, on the daemon of the record's machine. kind is inbox (the default) or folder; id is `<machine>/<id>` as `inbox.list` shows it (`local/in-xxxxxxxx`, `local/fo-xxxxxxxx`), or a bare id for this machine. The Edit... entry of the Inbox panel's row menu does the same. Needs the inbox feature.",
    ),
    cmd(
        "workflow.edit",
        &[req("workflow")],
        "Open Edit for a workflow: its title in one dialog (its tags go through `tag.edit`), saved with `workflow.rename` of the daemon: the file's `name:` changes, its comments and every other line stay, and its id never changes. workflow is `<machine>/<id>` or a bare `<id>` for this machine. The Edit... entry of a row's menu in the Workflows section does the same. Needs the inbox feature.",
    ),
    cmd(
        "inbox.go",
        &[],
        "Go to the inbox from any page: show the Code page, swap its sidebar to the Inbox and Workflows sections, and show the inbox tab of the inbox selected in the panel (else the first), opening one when none is open. The `cmd-shift-i` key (`ctrl-shift-i` off macOS) does it. Needs the inbox feature.",
    ),
    cmd(
        "inbox.panel",
        &[opt("show")],
        "Swap the Code sidebar between its sessions sections and the Inbox and Workflows sections alone. show is inbox or sessions; without it the sidebar flips. The tab keeps the sections it had and gets them back. Needs the inbox feature.",
    ),
    cmd("run.cancel", &[req("id")], "Cancel a run that has not ended: its process is stopped. A creating session whose run is cancelled becomes failed, and can be retried or deleted."),
    cmd(
        "agent.interrupt",
        &[opt("pane"), opt("session"), opt("agent")],
        "Stop the turn of one agent of a session or chat (the agent a pane shows, else the named agent of the named or shown session, else its last-active one), as Esc does where it runs: an agent in the conversation view through the daemon's conversation.interrupt, an agent in a terminal by an Esc sent to that terminal, which must show in a pane. Every agent menu lists it.",
    ),
    cmd(
        "agent.history",
        &[opt("session"), opt("agent")],
        "Open the past conversations of one agent's program for its session's repo or chat folder (the history picker the + menu's clock opens), to resume one in a new tab. session defaults to the shown one, agent to its last-active one. Every agent menu lists it as Resume past conversation.",
    ),
    cmd(
        "agent.notify",
        &[opt("session"), opt("agent"), opt("terminal"), req("mode")],
        "Set how one agent notifies you: default (its session's mode), always or mute. It wins over its session's mode. The agent is named by session and agent, or by its terminal's address.",
    ),
    cmd("space.rename", &[opt("id"), opt("name")], "Rename a space (asks the person when no name; an empty name: called after where its first terminal is again)."),
    cmd("space.move", &[req("id"), req("index")], "Move a space to a position (1 = first)."),
    cmd(
        "tab.new",
        &[opt("name"), opt("space"), opt("machine"), opt("folder"), opt("argv"), opt("launcher"), opt("task"), opt("mod"), opt("view"), opt("props"), opt("focus")],
        "Make a tab in a space (default: the selected one; name default: none, so it's called by its number) with a terminal in folder (default: the focused terminal's), optionally an agent (argv) and its first message (task) or a launcher from settings.json (`launcher`: its id); or with a mod as its only pane (`mod`, its `props`: a file, a board), or a view (`view`: a kind from viewKinds() such as tasks, in the spaces its `where` names; `props` default to the space's machine and, in a session, its repo as `scope`; the inbox view takes `props: {inbox}`, or `{session}` for a session's own inbox; without them a person's call opens a menu of that one and the others, and an agent's call takes the one `inbox.open` would show). It is shown at once; focus false adds it last in its space and keeps the shown space and the target space's selected tab. machine without space puts it in that machine's plain terminals space (empty or local: this computer's `terminals`, else `<machine>/terminals`), which holds terminals no session owns and is made with its first tab. With no space open, it goes to the plain terminals space of the machine the shown Code tab is scoped to (this computer's when it names none or several).",
    ),
    cmd("tab.close", &[opt("id"), opt("confirmed")], "Close a tab and end its terminals. tab.reopen brings it back."),
    cmd("tab.close_others", &[opt("id")], "Close every other tab of a tab's space (default: the selected tab), as tab.close does each one; tab.reopen brings them back one by one."),
    cmd("tab.close_right", &[opt("id")], "Close the tabs after a tab in its space (default: the selected tab), as tab.close does each one."),
    cmd(
        "tab.duplicate",
        &[opt("id")],
        "Copy a tab (default: the selected one) right after it, with its splits and views. Terminals start new in the copy, as tab.reopen starts them: a session's agent, shell or launch terminal (a second agent beside the first), a plain one as a shell in its folder.",
    ),
    cmd(
        "tab.reopen",
        &[],
        "Reopen the last closed tab, as a browser does: a session's or terminals' tab (or one closed pane of a split) in its place with its splits and views, a top-bar page tab, or a session or chat that was stopped (session.start). A closed terminal ended, so new ones start in its place: a session's agent, shell or launch terminal again, a plain terminal as a shell in its folder. Each call goes one further back through the last 20, which survive a restart; one that can't come back (its session is gone) is skipped.",
    ),
    cmd("tab.rename", &[opt("id"), opt("name")], "Rename a tab (asks the person when no name; an empty name: called by its number again)."),
    cmd("tab.move", &[opt("id"), opt("index"), opt("by")], "Move a tab (the active one if no id) to a position in its space (1 = first), or `by` places left (-) or right (+), wrapping."),
    cmd(
        "tab.join",
        &[req("id"), req("target"), opt("edge")],
        "Move a whole tab into another tab of its space: its split tree goes beside the target pane, on edge (left, right, top or bottom; default right), and the emptied tab closes. The terminals keep running.",
    ),
    cmd(
        "tab.drag",
        &[req("id")],
        "Hand a tab dragged out of a tab bar to the window while the button is held: dropped on another tab's pane edge, it joins that tab (tab.join). The shown tab hands the screen to its neighbor while it is in hand, and comes back when it lands nowhere. For tab bar mods.",
    ),
    cmd(
        "pane.split",
        &[req("direction"), opt("pane"), opt("argv"), opt("launcher"), opt("mod"), opt("view"), opt("props")],
        "Split a pane (default: the focused one) \"right\" or \"down\" with a new terminal (with argv: an agent, in a shell that stays, as in tab.new; with launcher: a launcher from settings.json), or with a mod (`mod`, its `props`) or a view (`view`: tasks, inbox, ...; `props` as in tab.new) beside it.",
    ),
    cmd("pane.close", &[opt("pane")], "Close a pane and end its terminal."),
    cmd(
        "launcher.open",
        &[req("id")],
        "Open a launcher from settings.json `launchers` in a popup terminal, in the focused terminal's folder and on its machine; it closes when the program ends. One popup per launcher: called again, it hides the popup and keeps the program (or ends it with \"persist\": false), then shows the same one. Each launcher is also the command launcher.<id>.",
    ),
    cmd("terminal.open", &[opt("argv"), opt("folder"), opt("place"), opt("name")], "Start a terminal: as a new tab (place \"tab\", default), or \"right\"/\"down\" of the focused pane."),
    cmd("terminal.keep", &[req("terminal"), opt("place")], "Give a running terminal without a pane (a sub-agent) a pane: a new tab, or \"right\"/\"down\"."),
    cmd("terminal.park", &[req("terminal")], "Take a terminal's pane away and disable core keep; it keeps running (a sub-agent shows under its parent again)."),
    cmd(
        "terminal.right_click",
        &[req("to"), opt("terminal")],
        "Where right-clicks in a terminal (default: the focused one) go when its program takes the mouse: \"program\" or \"menu\" (Ktrlr's, the default). Shift+right-click is always the menu.",
    ),
    cmd(
        "pin.add",
        &[opt("terminal"), opt("session"), opt("before")],
        "Pin a terminal (an address such as t7 or box/t7) or a session or chat (an id such as s-1 or box/s-1) to the Pinned list, at the end or before the pin named by before (`terminal:box/t7` or `session:s-1`). Pinning a pinned target changes nothing. The daemon keeps pins, so every Ktrlr client of it shows them.",
    ),
    cmd("pin.remove", &[opt("terminal"), opt("session")], "Unpin a terminal or a session or chat. It works for a pin whose target is gone."),
    cmd("pin.move", &[opt("terminal"), opt("session"), opt("before")], "Move a pin to the end of the Pinned list, or before the pin named by before (`terminal:box/t7` or `session:s-1`)."),
    cmd("terminal.kill", &[req("terminal")], "End a terminal and its sub-agents. Spare branches whose first sub-agent has a pane or a ktrlr.space label. Core still applies parent-lifetime rules."),
    // What you see.
    cmd("space.select", &[opt("index"), opt("id")], "Show a space (by position or id)."),
    cmd("space.next", &[], "Show the next space."),
    cmd("space.prev", &[], "Show the previous space."),
    cmd("tab.select", &[opt("index"), opt("id")], "Show a tab (by position in the space, or id)."),
    cmd("tab.settle", &[opt("id")], "Put a tab away on this screen (default: the shown one): out of the lists, still running. It comes back when shown or when an agent in it needs you."),
    cmd("tab.unsettle", &[opt("id")], "Bring a settled tab back to the lists."),
    cmd("tab.next", &[], "Show the next tab."),
    cmd("tab.prev", &[], "Show the previous tab."),
    cmd("pane.zoom", &[opt("pane")], "Show only this pane of its tab, or all again."),
    cmd(
        "tab.menu",
        &[opt("id")],
        "Open a tab's right-click menu (default: the selected tab) on its focused pane: Rename, Pin, under Agent the actions of the agent a one-pane tab shows, under Tab New tab, Duplicate tab, Close, Close other tabs, Close tabs to the right, Reopen closed tab.",
    ),
    cmd(
        "session.menu",
        &[opt("session")],
        "Open a daemon session's row menu (default: the shown session), as its right-click or its ... button in the sessions sidebar does: Edit, Color, Notify me, Pin; for a code session under Agent its agent's actions (agent_actions; one submenu per agent under Agents when it has several; a chat's row lists none); under Session Ship settings and its actions (more than three in an Actions submenu); then Stop or Start, Recycle, Delete.",
    ),
    cmd(
        "pane.menu",
        &[opt("pane")],
        "Open a pane's right-click menu (default: the focused pane) near its top left corner: Edit; under Agent its agent's actions (agent_actions, notify modes in a Notify submenu); under Pane the splits (other views in a Split right with submenu), Zoom and Pin; then Close pane.",
    ),
    cmd("pane.rename", &[opt("pane"), opt("name")], "Name a pane (default: the focused one; asks the person when no name; an empty name: unnamed again)."),
    cmd("pane.focus", &[opt("pane"), opt("terminal")], "Focus a pane (or the pane showing a terminal)."),
    cmd("pane.go", &[req("direction")], "Focus the pane or focusable mod to the \"left\", \"right\", \"up\" or \"down\"."),
    cmd(
        "pane.resize",
        &[req("direction"), opt("pane"), opt("px")],
        "Move the border of a pane (default: the focused one) \"left\", \"right\", \"up\" or \"down\" by px (default 40), like dragging the divider.",
    ),
    cmd(
        "pane.swap",
        &[opt("direction"), opt("pane"), opt("target")],
        "Swap a pane (default: the focused one) with its neighbor in a direction, or with another pane of its tab (target). Give exactly one of direction or target.",
    ),
    cmd("pane.detach", &[opt("pane")], "Take a pane (default: the focused one) out of its split into a tab of its own, right after its tab. The terminal keeps running."),
    cmd("terminal.peek", &[req("terminal")], "Peek at a running terminal over the tab, with keep-as-tab and close controls."),
    cmd("terminal.show", &[opt("terminal"), opt("pane")], "Show a terminal in a pane for now, in place of its own (no terminal: back)."),
    cmd("terminal.select_all", &[opt("terminal")], "Select a terminal's whole screen and scrollback (default: the focused one), ready to copy. On the alternate screen, select only that screen."),
    cmd(
        "terminal.select",
        &[opt("terminal"), opt("at"), opt("to"), opt("mode")],
        "Start a terminal selection (default: the focused one), replacing the old selection. at defaults to \"cursor\" or takes {row, col}: zero-based cells, rows from the top of the history including the active screen. mode is \"cell\" (default), \"word\" or \"line\" (like double/triple click). With to: {row, col}, the endpoints are exact and the view follows to. Line mode with to selects whole screen rows. Mods read the inclusive endpoints from focused().selection or terminals(); selection.end is the moving end.",
    ),
    cmd(
        "terminal.adjust_selection",
        &[opt("terminal"), req("direction")],
        "Move the selection's moving end: left, right, up, down, page_up, page_down, home, end, line_start or line_end. The view follows the moving end. Fails if there is no selection. Defaults to the focused terminal.",
    ),
    cmd("terminal.clear_selection", &[opt("terminal")], "Clear a terminal's selection (default: the focused one)."),
    cmd(
        "terminal.quote",
        &[opt("terminal"), opt("pane")],
        "Experimental (feature conversation). Quote a terminal's selection (default: the focused terminal) in a conversation's message as a card with a comment field, as conversation.quote does: in the conversation pane named by pane, else the first one in the terminal's space. Fails when nothing is selected or no conversation is open there. The pane menu offers it as Quote in conversation while the terminal has a selection. Answers { quotes }.",
    ),
    cmd("terminal.copy", &[], "Copy the focused terminal's selection. With nothing selected, that key goes to the program."),
    cmd(
        "terminal.scroll",
        &[opt("lines"), opt("pages"), opt("to"), opt("terminal")],
        "Scroll a terminal's view of its history (default: the focused one). Give exactly one of: lines (a whole number; negative goes up, toward history), pages (a number, fractions allowed; one page is the terminal's rows), to: \"top\" (oldest history) or \"bottom\" (the live screen). This scrolls Ktrlr's view, not the program.",
    ),
    cmd(
        "terminal.send_key",
        &[req("keys"), opt("terminal")],
        "Send one key in keys.json syntax, such as ctrl-b, to a terminal (default: the focused one). It uses the program's current keyboard mode and goes through the same connection as typing. The terminal must have a view.",
    ),
    cmd(
        "terminal.paste",
        &[],
        "Paste into the focused terminal (copied files as if dropped; an image alone as terminal.paste_image pastes it). From a key or menu, a paste that would run lines asks first (settings.json paste_protection); from ktrlr do it never asks.",
    ),
    cmd(
        "terminal.paste_image",
        &[],
        "Ctrl+V: the clipboard's image as a file on the focused terminal's machine, when that's another one; on Windows, paste clipboard text; otherwise Ctrl+V goes to the terminal.",
    ),
    cmd(
        "terminal.search",
        &[],
        "Search the focused terminal's screen and scrollback; the find bar and query stay with that terminal. When a conversation pane has the keyboard, open its find bar instead (conversation.find).",
    ),
    cmd("sessions.focus", &[], "Move the keyboard to the sessions tree in the sidebar: arrows move and open or close, Enter opens a session or terminal, Escape goes back."),
    cmd("agent.focus", &[req("terminal")], "Show an agent (sub-agents too)."),
    cmd(
        "nav.go",
        &[opt("session"), opt("agent"), opt("terminal"), opt("tab"), opt("pane")],
        "Go to a session or chat (session: an id, `box/s-1a2b` on another machine), an agent or terminal (terminal: its address), a session's tab or a pane: exactly one of them, except that a terminal may come with its session, which it goes to once the terminal is gone, and that `agent` (an agent's name) comes with its session and opens that agent's pane, in the conversation view too. It picks the page tab first: the one that shows it or showed it last, if its filter still lists it; else the open tab whose filter lists it and is the narrowest (ties: the shown tab, then the one shown last); else a new Code tab with no filter. Then it shows the space, tab and pane, with the keyboard on it. A session with no open tab shows as its sidebar row would open it. The palette, notifications, the bell and session chips go here; space.select, tab.select and pane.focus stay in the shown page tab.",
    ),
    cmd("sessions.sort", &[opt("by")], "Order the Sessions section: by priority, repo (default), machine or tag. Without by, open its sort menu."),
    cmd("nav.back", &[], "Go back to what the window showed before: the page tab, the session shown and the task selected (mouse back button too)."),
    cmd("nav.forward", &[], "Go forward again after nav.back (mouse forward button too)."),
    cmd("agent.next", &[], "Show the next agent, in the order the agents list shows them."),
    cmd("agent.prev", &[], "Show the previous agent."),
    cmd("agent.select", &[req("index")], "Show an agent by position (1 = first), in the same navigation order as `agent.next`."),
    cmd("layout.switch", &[opt("name")], "Show a layout (layouts/<name>.json), or the next one."),
    cmd("layout.clone", &[req("name"), opt("as")], "Duplicate and show a layout, using the requested destination or the next available copy name."),
    cmd("mod.clone", &[req("name"), opt("as")], "Duplicate a mod as <name>-copy (or as)."),
    cmd("layout.set", &[req("layout")], "Replace a personal layout tree; shipped layouts accept only click/look fields (not structure)."),
    cmd(
        "layout.toggle",
        &[req("id"), opt("page")],
        "Hide or show a layout node. With id `sidebar` it acts on the focused pane's own sidebar first; `page: true` skips that and acts on the page's sidebar, as the page bar's button does.",
    ),
    cmd("layout.show", &[req("id"), opt("page")], "Show a layout node (`page` as in `layout.toggle`)."),
    cmd("layout.hide", &[req("id"), opt("page")], "Hide a layout node (`page` as in `layout.toggle`)."),
    cmd("layout.flip", &[req("id")], "Move a layout node to the other end of its row or column (a sidebar to the other side). Kept per layout, like a resize."),
    cmd(
        "layout.auto",
        &[req("id"), opt("auto")],
        "Set a sidebar section's height to follow its rows (auto) up to a share of the sidebar, or keep the height it has now; without auto it flips. Dragging a section's divider turns it off. Kept per layout, like a resize.",
    ),
    cmd("layout.collapse", &[req("id"), opt("collapsed")], "Fold a layout node to its header row, or unfold it (a sidebar section); without collapsed it flips. Kept per layout, like a resize."),
    cmd("layout.move", &[req("id"), req("to")], "Put a layout node at index to among its row's or column's children (sidebar sections in another order). Kept per layout, like a resize."),
    cmd("layout.resize", &[req("id"), opt("px"), opt("weight")], "Size a layout node."),
    cmd("layout.select", &[req("stack"), req("child")], "Show one child of a stack."),
    cmd("layout.reset", &[opt("name")], "Reset a shipped layout and its clicks (the old file is kept aside)."),
    cmd("mod.open", &[req("name")], "Toggle a mod as the overlay its mod.json describes; calling again closes it. A popup whose mod shows in a slot (a page-bar pill) opens from that slot."),
    cmd(
        "overlay.close",
        &[opt("id")],
        "Close an overlay or dialog: id is an overlay id, a name from `ktrlr status` overlays (the newest by that name) or dialogs (new_session, session_risk, session_edit, pair_phone, name, question). Default: the top dialog or popup, else the open dialog, else the newest window such as Welcome or What's new.",
    ),
    // The app.
    cmd("app.help", &[], "Toggle the keys dialog."),
    cmd("app.welcome", &[], "Show the welcome again."),
    cmd("app.whats_new", &[], "Open Settings > Updates at the release notes (a release with a spotlight also opens a window once by itself after an update)."),
    cmd("app.palette", &[opt("scope")], "Toggle the command palette: every command and place by name, with its key; calling again closes it. scope opens it on one: all, goto, actions, mods or keys."),
    cmd(
        "app.settings",
        &[opt("section"), opt("anchor"), opt("machine"), opt("source")],
        "Open Settings (default: setup). Sections are setup, look, keyboard (macOS only), features, drive, plugins (Plugins: what needs you on every machine, then each installed plugin with its switch on the picked machine), plugins:add (the Plugins page with the Add plugin dialog open: read a source on a machine, pick plugins, then trust and install in one step; machine picks where installs go and source reads that source at once; short form app.settings:plugins:add@<machine>), plugin:<id> (one plugin's page: its switch, inputs, inboxes, jobs and source per machine), machines, alerts (titled Notifications), sharing (whether this computer hosts shared conversations and which relay and code server a share uses; off by default and not usable yet), updates and config (titled Paths: every file, folder, binary and database each machine's daemon uses, from daemon.paths). anchor works on every page: it scrolls a block to the top of the page and marks it for a moment. Plugins takes needs (Needs you; when nothing needs you the page opens at the top) and installed. A plugin page takes problems, machine (the top), inputs, bindings, jobs, adds and source, and machine picks the machine shown. A core page takes its group ids: setup the machine names (local is This computer), look page, theme, size-and-fonts, markdown-text-size and conversation, features, drive reader, keyboard option-key, machines, alerts notifications, toasts and sounds, updates channel, versions, daily-count and notes (the release notes), agents views, and config the group ids daemon.paths reports (such as binaries). The short form is app.settings:<section>#<anchor>@<machine>, as a plugin problem's settings field gives it. An unknown plugin opens Plugins, an unknown anchor the top of the page and an unknown machine the usual pick. While Settings is open, a call with a section, an anchor or a machine opens it again there (an anchor or machine alone: on setup, as when it is closed); a call with none leaves it as it is.",
    ),
    cmd(
        "feature.set",
        &[req("id"), req("enabled")],
        "Turn a feature (needs-you, sessions, chats, tasks, runs, drive, inbox, conversation) on or off in features.json. What it adds shows or goes at once.",
    ),
    cmd(
        "page.open",
        &[req("kind"), opt("new")],
        "Show a page of a kind (pageKinds(): code, tasks, ...): the active tab when it is that kind, else its first tab, else a new one. new: true opens another tab of a kind that allows several (the page menu).",
    ),
    cmd("page.select", &[req("id")], "Show the page tab with this id (pages())."),
    cmd(
        "page.move",
        &[opt("id"), opt("index"), opt("by")],
        "Move a page tab (the shown one if no id) to a position (1 = first), or `by` places left (-) or right (+), wrapping. It stays in its group: the pinned tabs, or the rest.",
    ),
    cmd("page.pin", &[opt("id")], "Pin a page tab (default: the shown one): it joins the end of the pinned group at the left of the bar, and does not close until page.unpin."),
    cmd("page.unpin", &[opt("id")], "Unpin a page tab (default: the shown one): it becomes the first tab after the pinned ones."),
    cmd(
        "page.icon_only",
        &[opt("id"), opt("on")],
        "Show a page tab (default: the shown one) as its icon alone, with its name in the tooltip: on true or false is the tab's own setting and wins over its saved view's `tab`; null goes back to what the view says. Without on it switches.",
    ),
    cmd("page.rename", &[opt("id"), req("name")], "Rename a page tab (default: the shown one). An empty name gives it back its page's own name."),
    cmd(
        "page.filter",
        &[opt("id"), opt("filter")],
        "Set what a page tab's sidebar lists (default: the shown tab), in the tasks search grammar: machine: (local: this computer), repo:, tag:, status: (a session's active, stopped, creating, failed; a run's running, failed), kind: (session, chat, terminal, inbox, workflow, task, schedule, run, drive), - to negate, other words match an item's name. A qualifier an item's kind lacks (a chat's repo:, an inbox's status:) lets it through. Empty: everything. On a Tasks tab it sets the tab's search instead (is:, tag:, status: and the rest of the tasks grammar). The tab keeps it across restarts. Without filter, the sidebar's filter field takes the keyboard.",
    ),
    cmd(
        "phone.pair",
        &[opt("machine")],
        "Open Pair a phone: a QR code and a ktrlr://pair link with a machine's ssh user, host, port and host key (default machine: local, this computer), read through its daemon. The Ktrlr iPhone app scans it in Add a device and pins the host key. An address such as a Tailscale name shows only when the machine has one. The code holds no secret: the phone's public key still goes into ~/.ssh/authorized_keys by hand. Settings > Machines has the button. Dialog name: pair_phone.",
    ),
    cmd(
        "share.open",
        &[req("session"), req("agent")],
        "Open the Share dialog for an agent's conversation in a session or chat (session as the sidebar names it, `box/s-1a2b` on another machine; agent as the session names it). With sharing off on the conversation's machine it asks first, then makes an invite link for one to four guests (one unless the person picks more). On a conversation that is shared already it shows the link, or makes another when the last one is off. Sharing is off by default and not usable yet. Dialog name: share.",
    ),
    cmd(
        "share.allow",
        &[req("share"), req("guest")],
        "Let a guest into a share: share is its id with its machine (`box/sh-1a2b3c4d`), guest the number the toast or `ktrl share show` gives. Sharing is off by default and not usable yet.",
    ),
    cmd("share.deny", &[req("share"), req("guest")], "Turn a guest away from a share, with the same ids as share.allow. Sharing is off by default and not usable yet."),
    cmd(
        "share.join.open",
        &[opt("code"), opt("machine")],
        "Open the Join dialog: an invite link or a one-time code, the name the host sees and, with more than one machine linked, the machine that holds the link (default: this computer). code fills the first field, as a ktrlr://join#<code> link does. The dialog follows the join in place, and a live share opens as its own tab. Sharing is off by default and not usable yet.",
    ),
    cmd(
        "share.leave",
        &[req("joined")],
        "Leave a joined shared conversation, by its id with its machine (`local/sj-1a2b3c4d`). On a share that already ended it forgets it and closes its tab. Sharing is off by default and not usable yet.",
    ),
    cmd(
        "share.approve",
        &[req("share"), req("proposal"), opt("digest")],
        "Approve a guest's waiting message: the agent gets exactly that text, as a plain message and never a command or a shell line. share is the share's id with its machine (`box/sh-1a2b3c4d`), proposal the id `ktrl share show` lists. A guest who left cannot be approved. digest (optional) is the proposal's SHA-256 from `ktrl share show`: when the text is no longer the text it names, nothing is sent. Sharing is off by default and not usable yet.",
    ),
    cmd(
        "share.reject",
        &[req("share"), req("proposal"), opt("digest")],
        "Reject a guest's waiting message: the agent never sees it and the guest is told. Same ids and optional digest as share.approve. Sharing is off by default and not usable yet.",
    ),
    cmd(
        "share.propose",
        &[req("joined"), req("text")],
        "As a guest, suggest a message in a joined shared conversation (joined is `local/sj-1a2b3c4d`). It waits for the host, who approves or rejects it before the agent sees it; at most three wait at once and each is 8 KiB at most. Sharing is off by default and not usable yet.",
    ),
    cmd(
        "share.role",
        &[req("share"), req("guest"), req("role")],
        "Change what a guest of a share may do, as a pick in the guest's role list in the share's People pane does: viewer, participant or editor. A person's pick of editor asks first with the daemon's warning when the agent does not ask and nobody said yes. An agent's call runs at once; a failure shows on the guest's row when a People pane of the share is open, else in a toast. Same ids as share.allow. Sharing is off by default and not usable yet.",
    ),
    cmd(
        "share.parts",
        &[req("share"), opt("documents"), opt("tasks")],
        "Show the guests of a share the documents of its project or the tasks of its session, or take them away: documents and tasks are true or false, at least one of them, share the share's id with its machine (`box/sh-1a2b3c4d`). Guests read every Markdown document of the project's Drive folder, and nothing outside it, and the tasks assigned to the session with everything under them. Only a person may switch either on, with the switches in the share's People pane: an agent's call with true fails, false always works. Sharing is off by default and not usable yet.",
    ),
    cmd("share.withdraw", &[req("joined"), req("proposal")], "As a guest, take back one of your own waiting messages. Sharing is off by default and not usable yet."),
    cmd("share.stop", &[req("share"), opt("confirmed")], "End a share now: its guests hear that it ended (a click asks first unless confirmed). Sharing is off by default and not usable yet."),
    cmd(
        "share.invite",
        &[req("share"), opt("role"), opt("uses")],
        "Make a new invite link for a share, which works for one hour. It replaces the share's last link. share is its id with its machine (`box/sh-1a2b3c4d`). uses (optional) is how many guests it lets in, 1 (the default) to 4. role (optional) is what they may do: viewer or participant (the default). A share holds at most four guests. Sharing is off by default and not usable yet.",
    ),
    cmd(
        "share.remove",
        &[req("share"), req("guest")],
        "Take a guest out of a share: the guest's share ends as removed and any message they have waiting is dropped. Same ids as share.allow. Sharing is off by default and not usable yet.",
    ),
    cmd(
        "share.extend",
        &[req("share")],
        "Add one hour to a share that ends by itself. A share the host stops by hand has nothing to extend. Same id as share.invite. Sharing is off by default and not usable yet.",
    ),
    cmd(
        "share.show",
        &[req("share"), opt("part"), opt("split"), opt("role_list"), opt("document")],
        "Show a share on the Share page, hosted (local/sh-...) or joined (local/sj-...), with the tabs and splits it was left with. part (agent, the conversation; chat, what its people write to each other and the agent never reads; people, who is in it with their roles, the invite and Stop sharing; documents, the documents of its project, or tasks, the tasks of its session, while guests see them) shows that part of it, in the tab that has it or a new one; split true puts it beside the focused pane. role_list (a guest id, with part people) opens that guest's role list. document (with part documents) opens a document by its folder and name as the list shows them. page.open with kind share opens the page itself. Sharing is off by default and not usable yet.",
    ),
    cmd("share.stop_all", &[], "End every share this app hosts, on every machine, without a question. Sharing is off by default and not usable yet."),
    cmd("machine.menu", &[], "Open the machine picker: All machines, this computer or one machine, with each machine's link state."),
    cmd("machine.toggle", &[], "Switch the window's machine scope between All machines and the one machine picked last."),
    cmd(
        "machine.scope",
        &[opt("machine")],
        "Set the window's machine scope: one machine (local: this computer), whose items alone every view lists, or every machine without machine. Kept across restarts. A page tab's machine: filter terms narrow inside it. New sessions, terminals and launchers start on the scoped machine; with every machine, on this computer. The machine picker runs it.",
    ),
    cmd(
        "page.duplicate",
        &[opt("id")],
        "Open a copy of a page tab (default: the shown one), with its name, view and query, right after it. A copy of a pinned tab is not pinned and opens after the pinned ones.",
    ),
    cmd(
        "link.open",
        &[req("url")],
        "Open a ktrlr://file/<machine>/<path> link: the file at that absolute path of the machine (local: this computer), read through its daemon, in a Drive reader tab of the active session. Markdown and HTML show as in Drive, other text read-only. A tab that shows the file already comes forward instead. The system opens ktrlr: links a browser or another app hands it the same way.",
    ),
    cmd("url.open", &[req("url")], "Open an http or https address in the system browser. Anything else is refused. A toast for a workflow notification runs it on a click."),
    cmd("saved_view.list", &[opt("kind")], "The saved views (settings.json views): {code, tasks}, or one kind's list. Each is {id, name, query, mode?, group?, show_empty?, icon?, tab?}."),
    cmd(
        "saved_view.open",
        &[req("kind"), req("id")],
        "Open a saved view as a new page tab of its kind (code or tasks), with the view's query (and a tasks view's board and grouping), and show it. The tab is titled after the view until someone renames it.",
    ),
    cmd("saved_view.apply", &[opt("id"), opt("view")], "Put a saved view in a page tab (default: the shown one): its query, board, grouping and label. No view (or null) shows everything again."),
    cmd("saved_view.menu", &[opt("id")], "Open a Code or Tasks tab's view menu (default: the shown tab): its views, then Save, Revert and Save as for the tab."),
    cmd(
        "saved_view.save",
        &[opt("id"), opt("name"), opt("new"), opt("group"), opt("show_empty")],
        "Save a page tab's query (default: the shown tab) as a view, with a Tasks tab's board, group (none, status, epic, repo, machine, session or tag:<namespace>) and show_empty (status sections with no tasks show too); group and show_empty, when given, are set on the tab first. A tab that came from a view updates it, and every other tab on that view that still showed the old query follows; name also renames it. A tab with no view, or new: true, makes a new view named name, and the tab shows it. Replies {id}.",
    ),
    cmd(
        "saved_view.icon",
        &[opt("id"), opt("icon")],
        "Set the icon on the tabs of a page tab's view (default: the shown tab): one of code, chats, inbox, tasks, board, drive, terminal, runs, flow, diff, conversation; null puts the page's own back. A tab with no view saves one first. From a menu, no icon opens the picker.",
    ),
    cmd("saved_view.delete", &[req("kind"), req("id")], "Delete a saved view. Its tabs stay open with their queries and go back to their page's own title."),
    cmd("page.close", &[req("id")], "Close a page tab. Any page closes; closing the last one leaves Code. A pinned tab is refused: page.unpin it first."),
    cmd("page.close_others", &[opt("id")], "Close every other page tab but the pinned ones (default: the shown one) and show it; tab.reopen brings them back one by one."),
    cmd("page.close_right", &[opt("id")], "Close the page tabs after one (default: the shown one), but not the pinned ones."),
    cmd(
        "tasks.open",
        &[opt("id"), opt("view"), opt("query"), opt("group"), opt("show_empty")],
        "Show the tasks view (switching to the tasks layout when no block shows it), select a task by id, pick the list or board view, and put a query in its search box with the caret after it. group (none, status, epic, repo, machine, session or tag:<namespace>, such as tag:stage) sections the list, with Done and Cancelled folded to start; show_empty true also shows status sections with no tasks. Each changes only what it names.",
    ),
    cmd("tasks.delete", &[req("id"), opt("confirmed")], "Delete a task, its comments and its blocker links. A person confirms first unless confirmed is true; a task with tasks under it is refused."),
    cmd(
        "tasks.filter",
        &[opt("field"), opt("open")],
        "Open the shown tasks view's Filter menu under its button, at one field (status, type, assignee, blocked, archived, repo, machine, tag) when given; open false closes it. F does the same in the view.",
    ),
    cmd(
        "tasks.display",
        &[opt("open"), opt("list")],
        "Open the shown tasks view's Display popover under its button (Group by, Show empty groups); list true also opens its Group by list. open false closes it.",
    ),
    cmd(
        "tasks.detail",
        &[opt("open")],
        "Close the shown tasks view's detail panel, or reopen it on the task it closed on. open true or false sets it; without it the panel flips. Esc and the panel's X close it too.",
    ),
    cmd("feature.used", &[req("id")], "Say an agent used a feature: when it is off, the person is offered to turn it on (once per run)."),
    cmd("app.check_updates", &[], "Look for a newer Ktrlr release now."),
    cmd("app.update_core", &[], "Bring herdr-core to the version this Ktrlr pins; terminals keep running."),
    cmd("app.reset", &[], "The escape hatch: set the shown layout and keys aside, back to the default screen."),
    cmd(
        "app.theme",
        &[req("name")],
        "Use a theme (a preset or themes/<name>.json) for the half of its lightness: a light theme shows while the appearance is light, a dark one while it is dark (settings.json appearance).",
    ),
    cmd(
        "theme.colors",
        &[opt("name")],
        "Say what each color of the shown theme is, or the one named: { theme, colors: [{ name, value, source, follows, shows }], problems }. source is who set it: layout, settings.json, theme, or derived when nobody did; follows is the color or the rule it takes then, and shows is where you see it. problems lists color names that do nothing, with the likely right one. It changes nothing and rewrites no file.",
    ),
    cmd("app.zoom_in", &[], "Make everything bigger."),
    cmd("app.zoom_out", &[], "Make everything smaller."),
    cmd("app.zoom_reset", &[], "Back to normal size."),
    cmd("app.copy", &[req("text")], "Copy text to the clipboard."),
    cmd(
        "app.reveal",
        &[req("path")],
        "Show a file or folder of this computer in the system's file manager (selected in Finder on macOS, its folder elsewhere). path is absolute; it is never opened or launched.",
    ),
    cmd("app.update", &[], "Restart into the update Ktrlr downloaded (your terminals keep running)."),
    cmd("app.restart", &[], "Restart Ktrlr without requiring a downloaded update (your terminals keep running)."),
    cmd("app.quit", &[], "Quit (macOS)."),
    cmd("app.hide", &[], "Hide the app (macOS)."),
    cmd("app.hide_others", &[], "Hide other apps (macOS)."),
    cmd("app.show_all", &[], "Show all apps (macOS)."),
    cmd("window.close", &[], "Close the window (on Linux, quits)."),
    cmd("window.minimize", &[], "Minimize the window."),
    cmd("window.maximize", &[], "Maximize the window, or back."),
];

pub fn find(name: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|c| c.name == name)
}

/// A key's `name:value` shorthand: the value fills the first argument (a
/// number fills `index` when there is one).
pub fn shorthand(c: &Command, value: &str) -> Value {
    let has = |name: &str| c.args.iter().any(|a| a.name == name);
    let index = value.parse::<u64>().ok().filter(|_| has("index"));
    // A signed step ("tab.move:-1" in keys.json) moves by places.
    let by = value.strip_prefix(['-', '+']).and(value.parse::<i64>().ok()).filter(|_| has("by"));
    match (index, c.args.first()) {
        _ if by.is_some() => json!({ "by": by }),
        (Some(i), _) => json!({ "index": i }),
        (None, Some(a)) => json!({ a.name: value }),
        (None, None) => Value::Null,
    }
}

/// Reject misspelled arguments before a command can use its current-target default.
/// Null is the argument-free form used by keys and mods.
pub fn validate_args(c: &Command, args: &Value) -> Result<(), String> {
    let valid = if c.args.is_empty() { "none".into() } else { c.args.iter().map(|a| a.name).collect::<Vec<_>>().join(", ") };
    match args {
        Value::Null => Ok(()),
        Value::Object(args) => {
            let unknown: Vec<_> = args.keys().filter(|key| !c.args.iter().any(|a| a.name == key.as_str())).map(String::as_str).collect();
            if !unknown.is_empty() {
                return Err(format!("{}: unknown argument(s): {}; valid arguments: {valid}", c.name, unknown.join(", ")));
            }
            for (key, value) in args {
                if matches!(key.as_str(), "id" | "pane" | "space" | "terminal" | "target") && !value.is_string() && !value.is_null() {
                    return Err(format!("{}: argument {key} must be a string (or null to omit it)", c.name));
                }
            }
            Ok(())
        }
        _ => Err(format!("{}: arguments must be an object; valid arguments: {valid}", c.name)),
    }
}

/// The first required argument that's missing (an empty string counts as missing).
pub fn missing(c: &Command, args: &Value) -> Option<&'static str> {
    c.args.iter().filter(|a| a.required).map(|a| a.name).find(|k| match args.get(k) {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.trim().is_empty(),
        _ => false,
    })
}

/// Commands whose reply waits for work that ends later: a snapshot's PNG, a Drive write's or file.edit's daemon call, a
/// look at files to attach, the new app put in place.
pub fn replies_later(name: &str) -> bool {
    matches!(
        name,
        "drive.snapshot"
            | "drive.mkdir"
            | "drive.rename"
            | "drive.move"
            | "drive.delete"
            | "drive.memory_delete"
            | "drive.send"
            | "drive.comment"
            | "drive.send_comments"
            | "drive.discard_comments"
            | "file.edit"
            | "inbox.send"
            | "conversation.add_files"
            | "app.update"
    )
}

/// Commands that act on what a diff pane shows, so on a pane nobody has seen yet the answer waits for its first read.
/// `diff.open` and `diff.target` pick what is read, so they have nothing to wait for.
pub fn waits_for_diff_read(name: &str) -> bool {
    // `diff.target:staged` is `diff.target` too.
    let name = name.split(':').next().unwrap_or_default();
    name.starts_with("diff.") && !matches!(name, "diff.open" | "diff.target")
}

/// Commands that can start a terminal, whose reply waits for its machine.
pub fn starts_terminals(name: &str) -> bool {
    matches!(name, "space.new" | "tab.new" | "tab.reopen" | "tab.duplicate" | "pane.split" | "terminal.open" | "launcher.open") || name.starts_with(crate::launchers::PREFIX)
}

/// The list as data, for `ktrlr commands` and mods.
pub fn listing() -> Value {
    Value::Array(
        COMMANDS
            .iter()
            .map(|c| {
                let args: Vec<Value> = c.args.iter().map(|a| json!({ "name": a.name, "required": a.required })).collect();
                json!({ "name": c.name, "args": args, "about": c.about })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The guide agents read (written to the home folder) names every command.
    #[test]
    fn the_guide_names_every_command() {
        let guide = include_str!("../defaults/AGENTS.md");
        let missing: Vec<&str> = COMMANDS.iter().map(|c| c.name).filter(|n| !guide.contains(&format!("`{n}"))).collect();
        assert!(missing.is_empty(), "defaults/AGENTS.md (## Commands) doesn't name: {missing:?}");
    }

    /// The arguments of the call whose `(` starts `text`, split at its own commas.
    fn call_arguments(text: &str) -> Vec<String> {
        let (mut depth, mut quoted, mut arguments, mut current) = (0, false, Vec::new(), String::new());
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' if quoted => {
                    current.push(c);
                    current.extend(chars.next());
                    continue;
                }
                '"' => quoted = !quoted,
                _ if quoted => {}
                '(' | '[' | '{' => {
                    depth += 1;
                    if depth == 1 {
                        continue;
                    }
                }
                ')' | ']' | '}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                ',' if depth == 1 => {
                    arguments.push(std::mem::take(&mut current).trim().to_owned());
                    continue;
                }
                _ => {}
            }
            current.push(c);
        }
        arguments.push(current.trim().to_owned());
        arguments
    }

    /// `AppWindow::ask` takes its command as text, so a daemon op's name compiles there and Confirm then answers "unknown command".
    #[test]
    fn every_question_confirms_with_a_command_that_exists() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut sources = vec![src.join("window.rs")];
        sources.extend(std::fs::read_dir(src.join("window")).unwrap().map(|entry| entry.unwrap().path()).filter(|path| path.extension().is_some_and(|e| e == "rs")));
        let (mut seen, mut wrong) = (0, Vec::new());
        for path in &sources {
            let text = std::fs::read_to_string(path).unwrap();
            for (at, call) in text.match_indices(".ask(") {
                seen += 1;
                let arguments = call_arguments(&text[at + call.len() - 1..]);
                let command = arguments.get(3).map_or("", String::as_str);
                let known = command.strip_prefix('"').and_then(|c| c.strip_suffix('"')).is_some_and(|name| find(name).is_some());
                if !known {
                    wrong.push(format!("{}:{}: {command}", path.display(), text[..at].lines().count()));
                }
            }
        }
        assert!(seen > 15, "found only {seen} questions: the scan is broken");
        assert!(wrong.is_empty(), "ask() needs the literal name of a window command; for a daemon op use ask_then with its call: {wrong:#?}");
    }

    #[test]
    fn unknown_arguments_are_rejected_for_every_command() {
        for c in COMMANDS {
            let error = validate_args(c, &json!({ "typo": "target" })).unwrap_err();
            assert!(error.contains(c.name), "{error}");
            assert!(error.contains("unknown argument(s): typo"), "{error}");
            assert!(error.contains("valid arguments:"), "{error}");
            assert!(validate_args(c, &Value::Null).is_ok());
            assert!(validate_args(c, &json!({})).is_ok());
            assert!(validate_args(c, &json!(["target"])).is_err());
            let args: serde_json::Map<String, Value> = c.args.iter().map(|a| (a.name.into(), json!("target"))).collect();
            assert!(validate_args(c, &Value::Object(args)).is_ok());
        }
        let close = find("space.close").unwrap();
        assert_eq!(validate_args(close, &json!({"space": "X", "confirmed": true})), Err("space.close: unknown argument(s): space; valid arguments: id, confirmed".into()));
        assert!(validate_args(close, &json!({"id": "X", "confirmed": true})).is_ok());
    }

    #[test]
    fn malformed_targets_cannot_fall_back_to_the_current_work() {
        for (name, arg) in [("tab.close", "id"), ("pane.close", "pane"), ("space.close", "id"), ("tab.new", "space"), ("terminal.show", "terminal"), ("pane.swap", "pane"), ("pane.swap", "target")] {
            let c = find(name).unwrap();
            for value in [json!(123), json!(false), json!([]), json!({"id": "target"})] {
                let error = validate_args(c, &json!({arg: value})).unwrap_err();
                assert!(error.contains(name) && error.contains(arg), "{error}");
            }
            // Null keeps its existing omitted-argument meaning for optional targets.
            for value in [Value::Null, json!("target")] {
                assert!(validate_args(c, &json!({arg: value})).is_ok());
            }
        }
    }

    #[test]
    fn names_are_unique_and_shorthand_fills_the_first_argument() {
        let mut names: Vec<&str> = COMMANDS.iter().map(|c| c.name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), COMMANDS.len());
        assert_eq!(shorthand(find("tab.select").unwrap(), "3"), json!({ "index": 3 }));
        assert_eq!(shorthand(find("agent.select").unwrap(), "3"), json!({ "index": 3 }));
        assert_eq!(shorthand(find("pane.split").unwrap(), "right"), json!({ "direction": "right" }));
        let move_ = find("space.move").unwrap();
        assert_eq!(missing(move_, &json!({ "id": " ", "index": 1 })), Some("id"));
        assert_eq!(missing(move_, &json!({ "id": "sp1", "index": 1 })), None);
        // Names are optional: none is Ktrlr's automatic one.
        assert_eq!(missing(find("space.new").unwrap(), &json!({})), None);
    }
}
