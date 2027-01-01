# ktrlr changelog

## [Unreleased]

## [0.1.377] - 2027-01-01

### Chats

#### Fixes

- A mode, model or effort you change in OpenCode's own terminal and use in a message there now stays when you go back to the conversation view. Before, ktrlr put back the one from before the terminal. One you pick in the conversation view and have not used in a message yet still wins.

### Plugins

#### Features

- A remote MCP server can get its token from a command, such as `op read`, when an agent connects. Set `headers_helper` on a remote server in `plugin.yaml` or `agent-workspace.yaml` to a command that prints the headers as JSON. The token is in no file ktrlr writes and not in the agent's environment. It works in Claude Code, Codex and pi; pi takes only the `Authorization` header. An older ktrlr on another machine leaves out a plugin's server that has this key, and does not load a workspace that has it in `mcp_servers`.

#### Fixes

- The `headers` of a remote MCP server now reach Codex. Before, Codex ignored them unless the value came from a variable.
- pi now gets a remote MCP server that has `${NAME}` in a header. Before, ktrlr left the server out for pi.
- A workspace with `${NAME}` in an MCP server now opens when a driver of your own writes the same MCP file as Claude Code or Codex and does not set `env_refs`. Before, it stopped with `different agent drivers generate incompatible MCP config`.

## [0.1.376] - 2027-01-01

### Sessions

#### Fixes

- Deleting or recycling a session no longer fails with `Directory not empty` when one of its programs still writes a file as it ends. Before, the session stayed in the list with half of its checkout gone.

## [0.1.375] - 2027-01-01

### Sessions

#### Fixes

- After an update or a restart, the diff or document on screen no longer waits for those in other tabs. A diff or Drive tab you have not opened yet loads when you first look at it. Before, with many sessions open, all of them loaded at once and the one you looked at could take seconds to fill.
- A new review keeps its dot in the sidebar until its diff is on screen. Before, a diff tab in the background could clear the dot before you had looked.

## [0.1.374] - 2026-12-31

### Sessions

#### Fixes

- A session or chat that is stopped while it starts again, opens an agent or switches to another agent no longer shows as active in open windows.
- A stopped session that is deleted just as something starts or opens it now stays deleted. Before, it could come back.
- A slow start of herdr-core is no longer cut off and begun again by the next part of ktrlr that needs it. Before, on a computer where that start took longer than 15 seconds, a new session could fail again and again with `herdr-core did not respond`. Now the start goes on, and the next try finds it running.

### Drive

#### Fixes

- A document or folder that you move or rename in Drive always keeps its tags. Before, it could lose them when Drive looked for changes at the same moment.

## [0.1.373] - 2026-12-31

### Chats

#### Fixes

- A chat that is stopped just as it starts now stays in the list as stopped. Before, it could disappear, and the stop failed with `no session`.
- A schedule that is off now looks off in the sidebar's Schedules section: it is faded like an off workflow, and the tooltip says when its switch on that machine is why. It follows the switch by itself, on this computer and on a linked machine. Before, every schedule looked as if it was on. A linked machine needs this version too; until then its schedules look as before.
- A chat that is stopped while it starts no longer shows as active in open windows.

### Workflows

#### Fixes

- A workflow that is switched on or off now shows that in the Workflows section by itself, on this computer and on a linked machine, whoever switched it: you, `ktrl plugin job set` or an agent. The same goes when you turn its whole plugin on or off, and for the workflows of a plugin you just installed. Before, the section kept the old state until something else changed. The list of schedules on a workspace's page and the plugins in Settings follow the same way. A linked machine needs this version too.

### Memory

#### Fixes

- A memory recalled in a session whose folder is below the root of its repository is now checked against the right files. Before, `ktrl memory recall` could call it out of date (`stale`) when the code it cites was still there, and rank it lower.

## [0.1.372] - 2026-12-31

### Sessions

#### Fixes

- The diff of a session whose folder is below the root of its repository now works. Changed files show their lines, where before they read as no longer changed. **Copy path** and **Open in editor** find the right file, and new files are named from the root like the others. These fixes need this version on the session's machine; until then **Copy path** is faded there.
- On a diff's Overview, a comment box now comes into view when it opens, and stays in view as it grows with your text. Before, a reply near the bottom edge opened partly out of sight, and one opened with `diff.reply` could be out of sight altogether.

### Workflows

#### Fixes

- A workflow that is made, edited, renamed or deleted on a linked machine now shows in the Workflows section by itself, also when an agent or `ktrl` does it. Before, the section kept the old list until something else changed. A workflow you make no longer shows as off when it is on.

### Notifications

#### Fixes

- The toast of a question now goes as soon as the question is settled, wherever you answered it: on its card, in Needs you, in a terminal or on another machine. Before, it stayed up for its full 16 seconds.

## [0.1.371] - 2026-12-31

### Sessions

#### Fixes

- The buttons that show when you point at a sidebar row are now easy to read when the title is long: they sit on the row's own colour, and the title fades out just before them. Before, the letters showed through. A button under the pointer also stands out more from its row, in every theme. In the older `main` layout the sidebar sections now have the same recessed background as on the Code page.
- A question now shows on its card in the conversation, or over the agent's terminal, whenever its agent waits for your answer. Before, a question asked with `ktrl ask create --wait 0` stayed folded behind the **1 question** chip even when the agent then waited on it with `ktrl ask wait`, as some pi extensions do. If you had the question open, the conversation scrolls to its card and you can type on. A question the agent went on without stays folded.

### Machines

#### Fixes

- When you remove a machine or it goes offline, its rows now leave Inbox and Workflows at once, and an offline machine shows in the strip at the bottom of the section. Before, they could stay until something else changed or the app restarted. The plugins in Settings and Drive's list of projects follow the same way, and Drive keeps showing a project you have open while its machine is offline. The memories list drops a removed machine's memories at once; for an offline machine it keeps the last known ones and names the machine in the strip.

## [0.1.370] - 2026-12-31

### Sessions

#### Fixes

- **Auto height** in a sidebar section's menu now works for Inbox, Workflows, Tasks, Schedules, Runs and Drive: the section is as tall as its rows and follows them when one is added, folded or filtered out. Before, it got a tall fixed height.
- Every sidebar section now has the same smallest height when you drag its edge. A list of up to three rows shows whole, with no empty space under it, a longer one ends at its third row and scrolls, and an empty section keeps its line. Machine and group names take room of their own, so they never push a row out. Before, a section could stop with a gap under its rows or cut a row in half.
- Every section in the sidebar now names machines by one rule: when more than one machine has rows, or when the only one with rows is not this computer. So **This computer** no longer stands alone over Workflows, Tasks, Schedules, Runs, Drive or sessions grouped by machine, and Inbox names another machine when only that one has inboxes. A machine that does not answer shows in the strip at the bottom of its section.

#### Improvements

- Every section in the sidebar now lines up. Titles, machine names, group names and the text of an empty section share one left edge, rows share the next one, and counts, tags and marks end at one right edge. **This computer** no longer pushes the sessions and chats under it further in, a machine and a group each look the same in every section, and Inbox rows are as tall as the others. Group names in **Agents** no longer show a status colour or a count, and folded machine and tag names in Sessions no longer show a count. The X of a terminal in **Terminals** now shows on hover only, as in Sessions.
- A mod's sidebar section can line up with the app's own: `shell().section` has the columns, and `setSectionHeight` takes the section's smallest height as a second value.

## [0.1.369] - 2026-12-31

### Sessions

#### Improvements

- The menu of a file in a diff now has **Copy file name**, **Copy relative path** (from the root of the repository) and **Copy path** (the absolute path, with the machine in front when it is another one). A right-click on a file in the changed-files list opens the same menu.

#### Fixes

- When you comment on a file in a diff while you are scrolled down in it, the comment box now comes into view, below the file's header and ready to type in. Before, it opened out of sight at the top of the file. Save or cancel takes you back to the line you were reading, unless you scrolled in the meantime. Comments on lines, replies and edits that open out of sight do the same. The comment button also shows a box you already started for that file, with your text in it.
- When a file joins a diff above the one you are reading, the diff now stays at your line. Before, it could jump to the top of another file.

## [0.1.368] - 2026-12-30

### Sessions

#### Improvements

- The selected row in the sidebar, Drive, the Inbox, Tasks, diffs, Settings and the list of past conversations is now one pale row in a tint of your theme's `focus` colour: yellow in Hive, blue in Paper. The bar on its left and the coloured text are gone. In the session tree only the open tab's row is filled, and its session's row only when the tab's row is hidden. Themes can set the new `row_selected` and `row_cursor` colours. In Hive Light the small amber marks on rows, such as the unread dot and the in-progress icon, are darker so they show on it.

## [0.1.367] - 2026-12-30

### Sessions

#### Fixes

- When an agent asks you a question, stops waiting and ends its turn, your later answer or reply now reaches it as a message. Before, only an agent that asked with `--wait 0` got it.

## [0.1.366] - 2026-12-30

### Sessions

#### Fixes

- The app no longer stands still for about 2 seconds shortly after it restarts for an update, when many diff and Drive tabs are open.

## [0.1.365] - 2026-12-29

### Sessions

#### Fixes

- **Send now** on a queued prompt for an ACP agent, just as another turn starts, now keeps the prompt first in the queue until that turn ends. Before, the agent could get the prompt in the middle of the turn.
- **Send now** on a queued prompt for an ACP agent, while the agent works on your late answer to one of its questions after a Stop, now sends the prompt when that turn ends, and the queue goes on. Before, the prompt stayed in the queue.
- A message you type for an ACP agent after a Stop, while the agent works on your late answer to one of its questions, now goes out when that turn ends, and the queue goes on. Before, the message stayed in the queue.

## [0.1.364] - 2026-12-29

### Sessions

#### Fixes

- [Backend only] An internal error in one call to the daemon no longer stops the daemon from answering every call after it.
- When you send a message to a Codex or ACP agent right after a restart of the daemon, the files that turn changes no longer go missing from the conversation, and they no longer show under the turn before it.
- A message you send to an ACP agent just as another turn starts now waits for the end of that turn. Before, it could go to the agent in the middle of the turn.

## [0.1.363] - 2026-12-29

### Machines

#### Fixes

- [Backend only] `port.listening` still lists a machine's ports when it cannot read the session store. It leaves out the session names and IDs.

### CLI

#### Improvements

- When a terminal shows a key late, the line in the app's log now names the program in front of it and the CPU time that program used, so you can tell a busy agent from one that waits. `ktrl debug terminal_cpu <terminal>` measures the same at any time. The daemon's log also has a line for each read of an agent's terminal that takes 250 ms or more.

## [0.1.362] - 2026-12-29

### Sessions

#### Fixes

- Enter on an agent's question in the Conversation View with nothing picked no longer sends an empty answer. The card stays until you pick or type an answer, or press **Decline**. For a guest of a shared conversation, that Enter declined the question.
- Typing in an agent's terminal no longer stops for a second or more while another agent reads that terminal with `ktrl session read`. A read of a program that fills the whole screen now gives its screen only, without the lines above it.

### Notifications

#### Features

- A **Needs you** button shows in the page bar, left of the bell, while something waits for you, with a count. It opens a list over the page: questions, commands that need a yes, guests who ask to join a shared conversation, and agents that wait in their terminal, from every machine. Answer there, or open the session. Questions that do not hold up their agent come last. The count does not depend on your notification settings. Turn on **Always show Needs you** in **Settings > Notifications** to keep the button when nothing waits.

#### Improvements

- **Needs you** is no longer a tab or a split. A tab that held only it closes, and in a split the other side takes the room. A terminal you opened in the old **Needs you** tab moves to **Terminals**. A layout of your own that has the view opens without it, and the file from before is in `backups/`. This breaks a mod that opens the view `needs-you`: use the command `needs_you.open`. A mod can read the count of the button with `needsYou()`.
- An agent's own question and a command that needs a yes can be answered in **Needs you**. Before, it only sent you to the agent.
- The toast for a guest who asks to join now leaves by itself after 16 seconds. The request stays in **Needs you** until you answer it.
- The **Share** button is gone from the page bar. The Share page is under **+** there.

## [0.1.361] - 2026-12-29

### Sessions

#### Features

- An agent can ask you a question and go on without the answer (`ktrl ask create --wait 0`, or `wait` 0 in `ask_create`). When you answer or reply, ktrlr sends the question, your answer and your note to that agent as a message, once it is idle. The message never goes into a permission prompt or over text you type. Messages you queued before a Stop stay in the queue. If the session is stopped, the question stays open and the agent gets the answer at the next start. Restart the agents that were running before this update. Until then, every question they ask with the `ask_create` tool shows as one that does not hold them up, also when they wait for your answer.
- A question that does not hold up its agent no longer takes the keys of the message box. In the Conversation View it is a chip under the box, **1 question** or **2 questions**. Click it to open the card over the conversation, and click it again or press Esc to fold it. Left and Right go to the other questions. Over a terminal it is one line, **1 question for you, not blocking**, that opens the card. `conversation.questions` does the same from a script.
- The conversation marks where the agent asked with a dim row, and shows your late answer as a message with the question under it.

### Drive

#### Improvements

- A document with very many Mermaid diagrams opens much faster.

### Notifications

#### Improvements

- The notification for a question with no header shows the question. Before, it said "a question".

### CLI

#### Improvements

- `ktrl ask create --input`, the `ask_create` MCP tool and `ask.create` refuse a field they do not know, on the ask and on each question, and name it. Before, they ignored it. This breaks a script that sends extra fields.

## [0.1.360] - 2026-12-29

### Sessions

#### Fixes

- `ktrlr do session.open` no longer starts a second agent, such as codex-2, beside the one that runs. The window shows the running agent when it is in the conversation view or a tab has its terminal. **Start agent** in a session with no open tabs shows a running conversation too.

### Chats

#### Improvements

- When Codex asks for approval in a conversation, the row shows the reason that Codex gives, in its own words.

### Drive

#### Fixes

- When you switch the theme, the marks of your comments in a document take the color of the new theme. Before, they kept the old one.

## [0.1.359] - 2026-12-29

### Chats

#### Fixes

- On the iPhone, a long line in a list inside a list wraps. Before, it could end in "...".
- On the iPhone, a very large or very deeply nested message shows as plain text, 500 lines at a time, so the app stays responsive. A long code block or question opens 500 lines at a time too.

### Tasks

#### Fixes

- A code block in a task's description or comment has room around its text, as in a Drive document. Before, the language and the code touched its left edge.

### Plugins

#### Fixes

- A code block in a plugin's Markdown has the same room around its text and the theme's code colors, as elsewhere in the app.

## [0.1.358] - 2026-12-29

### Drive

#### Fixes

- In a narrow pane, a document's Properties no longer break a value inside a word. The value moves under its name when it needs the room.
- A very large or very deeply nested document or message now shows as plain text, so the app stays responsive.

## [0.1.357] - 2026-12-29

### Sessions

#### Fixes

- If you stop a session while it switches to another agent and then open that agent yourself, it stays open. Before, the unfinished switch could close it.
- In a narrow pane the send button stays inside the message box of a conversation. A long model name now gets shorter instead of pushing it out.

## [0.1.356] - 2026-12-29

### Sessions

#### Fixes

- When Ktrlr restarts while a session switches to another agent, one agent goes on. Both could go on in the same folder when one of them reported something during the switch, such as a new mode or a `/clear`. A session or chat that you stop during a switch also starts again with one agent, and closing the new agent during a switch leaves the old one.

## [0.1.355] - 2026-12-28

### Settings

#### Features

- A theme file needs only three colors: `background`, `foreground` and `accent` under `colors`. The 16 terminal colors and the selection are now optional. Left out, they come from Graphite, or from Paper on a light background, and the quiet text and status colors are moved until they read on your background. A theme file that has `ansi` looks as before.
- A wrong color name in a theme file, in `colors` of `settings.json` or in a layout no longer goes unnoticed. **Settings > Look** names it and the color you probably meant. It also names a color that nothing shows. The rest of the file applies as before.
- [CLI only] `ktrlr do theme.colors` lists each color of the shown theme: its value, who set it, what it follows and where you see it. The theme guide has the same list.

#### Improvements

- An agent that needs you shows a "!" in the command palette too, where a finished one shows a dot.
- The main button of Settings, of the commit, pull request and machine dialogs and of a prompt takes the theme's accent, as in the app's other dialogs. It was white in dark themes and black in light ones. While it cannot be pressed it is gray. For a theme or `colors` of your own: these buttons no longer take `solid`, but `primary`, which follows your `accent`. Set `primary` and `primary_foreground` to the colors of your `solid` and `solid_foreground` to get the old look back. A plugin of yours that reads `solid` does not change.
- Windows 98 in the Main layout: the name on the shown tab was black on black. The tab now takes `pane_bar`, as the other bars around a terminal do.

#### Fixes

- Hive Light: the keys in Help, links in Welcome and Settings, the branch step and a merged pull request in the status line, the letters you typed in the command palette and accent chips such as **Zoomed** were too faint to read. They now take a new theme color, `accent_text`, which follows your `accent` and is stronger where that has less than 4.5:1. The same words also get stronger in other themes, and in your own, where the accent is that faint. Set `accent_text` to choose it yourself.
- The field you type in shows its focus border in **Open pull request** and in the branch popup.

## [0.1.354] - 2026-12-28

### Sessions

#### Improvements

- A tab whose agent needs you shows a "!" where it showed a dot, so it no longer differs from a finished one only by color.

#### Fixes

- A group of steps in a pi conversation no longer keeps its spinner after its work is done. It happened when the model thought without showing any words. Such a thought no longer leaves an empty row in the open group, and a group with only such thoughts is a plain **Thought 4s** with nothing to open.

### Settings

#### Improvements

- The field you type in now has the strongest border of its form. In most themes the other fields had a near-white or near-black border that drew the eye more. A new theme color, `field_border`, sets the quiet one; a theme that sets `ring` keeps its look in the app's forms. Two things differ for a theme or `colors` of your own: fields in Settings and in plugins take `field_border` (or your `ring`) and `focus`, where they took `input` and `accent`, and an accent too faint for a focus ring gets a stronger `focus` unless you set one.
- An agent that needs you is easier to tell from a finished one and from **Delete**. In Hive and Hive Light its color is now orange instead of the amber of the accent. Graphite, Ink, Moss, Paper and Atom One Dark get an orange instead of a red, Gruvbox Dark an orange instead of the accent's yellow (its cautions are now yellow), Rosé Pine Dawn a darker gold, and Windows 98 purple. A theme or `colors` of your own that sets `blocked` keeps its color.
- The color `done` now colors the mark of a finished agent as well as its word. Before, only the word took it and the dot always took the accent. If your own theme or `colors` sets `done`, the dot changes to that color. Without it, both follow `accent`.
- Checks that still run and changed files take the color `warning`, no longer the one of an agent that needs you. If your own theme sets `blocked` and you want the old look, set `ci_pending` and `git_modified` to the same color. A merged pull request and a required review show in the accent.
- Quiet text, error text and status marks are easier to read in the shipped themes that were too faint: Tokyo Night Day, Rosé Pine Dawn, Solarized, Catppuccin Latte, Nord, Kanagawa, Gruvbox Dark, Atom One Dark and Windows 98, and the hints in Graphite, Ink and Moss. Each color moved only as far as it had to. A theme of your own, or a shipped one you edited, does not change.
- Windows 98 in the normal layout: the names on a session's tabs, a pane's header and the status line were black on black, and now sit on gray. A new theme color, `pane_bar`, sets those bars. It follows `background` in every other theme.

#### Fixes

- Buttons, focused fields and dialog icons follow the theme's accent. In Graphite, Ink, Moss, Paper, Atom One Dark and other themes they had the color of an agent that needs you, so **Create session** and the field you type in looked like errors. The mark of a picked answer in a question follows the accent too. This also changes a theme or `colors` of your own: these controls no longer take your `blocked`, but your `accent`, or `primary` and `focus` if you set them.
- `primary`, `primary_foreground` and `focus` in a theme or in `colors` of `settings.json` now change the app's own buttons and focus rings. Before, most of the app ignored them. The label on a button stays readable when you set only `accent` or `primary`.

## [0.1.353] - 2026-12-28

### Sessions

#### Improvements

- A question card on the Mac is now one list: an outlined panel with a thin line between the answers, a circle or a square that shows what you picked, readable descriptions, and the number to press at the right of each answer. One button is filled, and Add a note, Skip, Decline and Reply are quiet beside it. It looks the same in a conversation, over a terminal, in Needs you and in an inbox, and the bell lists its answers the same way. Every key does what it did.
- An answered question now lists each picked answer on a line of its own with a tick.

#### Fixes

- **Update Ktrlr on all your computers.** A pane beside a session on another machine now shows the same thing on every computer that opens that session, and an older version cannot open these panes. Before, an inbox, Drive, diff, run, tasks, workspace or conversation pane could show the wrong thing, or nothing, on the other computer. If the computer is not linked to the machine that the pane shows, the pane says so.
- **Open these panes again once:** a pane beside a session on another machine that shows an inbox or a Drive project of your own computer. In layouts saved before this version, such a pane now shows the inbox or project of the session's machine.

### Inbox

#### Improvements

- A feed's day headings, such as **Yesterday**, and its **Archived** row are now a quiet label in the list's own color, not a tall filled band. The day held at the top keeps a line under it, so cards that scroll under it stay apart.
- A feed's bar is calmer: its name, **All** and **Unread** with the unread count, a search button and one **...** menu. Sort, **Refresh** and the feed's settings are in the menu. The search box opens on the button or `/`, and stays while it holds a search.
- A click on a card opens it beside the list in a **Full** feed too, as in **Short**. A click on a link, button or chart inside a card still does its own thing.
- A session's own inbox can show its cards in **Full** or **Short**, from its **...** menu or with `ktrl inbox update <inbox> --cards short`.
- An answered question leaves the list by itself: its card shows the answer for a moment, then moves to **Archived** on every device, the iPhone too. It waits while the pointer is over the list. The same goes for a question that was replied to, cancelled, withdrawn or expired.
- Every open card shows its **Archive** button all the time, not only under the pointer. After an archive the next card is selected.
- **Archive all read** in an inbox's **...** menu archives every read card, with **Undo**. Unread cards and questions that still wait stay. From a terminal: `ktrl inbox archive_read <inbox>`.
- The list's side padding matches the conversation's header. A card under the pointer no longer turns gray: its actions come up on their own small surface. A selected card keeps its own text colors.

#### Fixes

- On the Mac, a click on the text or the empty space of a question card does the same as a click anywhere else on its row. Before, it did nothing. Its answers, fields, links and buttons keep their own click.
- iPhone app only, in its next build (the dev channel does not deliver it): a link in a card, a question or a reply can no longer open **Add a device**. A pairing link from the Camera app, Messages or another app still does.
- iPhone app only, in its next build (the dev channel does not deliver it): when you bring back an archived card, or a new card comes in above, the cards you are reading in a feed stay where they are. At the very end of a feed they can still move, when the list gets shorter.
- A feed that went from **Short** to **Full** closed the card open beside the list. The card now stays open, and a closed panel stays closed, in both directions.

## [0.1.352] - 2026-12-28

### Sessions

#### Fixes

- iPhone app only, in its next build (the dev channel does not deliver it): while you type a reply, a note or an answer in your own words, the keyboard no longer covers the field or its send button.

### Notifications

#### Fixes

- A card's notification showed raw Markdown, such as `**212 GB**`. The toast, the bell and the desktop notification now show plain words. So does the `body` of a workflow's `notify` node, one line at a time, without tables or code blocks.
- When a session had a question that still waits and a newer row, such as an answered question or a plain notification, its row in the bell hid that question and its answers. The row now shows the newest question that still waits, with its own answers, and a click opens it. With no question waiting, the row shows the newest notification, as before.
- A session's row in the bell could offer the answers of another question of the same session. A row now offers only its own question's answers.

## [0.1.351] - 2026-12-28

### Sessions

#### Features

- **Needs you** lists every question your agents wait on, from every machine, and you answer it there. Open it with `Cmd+Shift+Y` (`Ctrl+Shift+Y` on Linux and Windows) or **Needs you** in the command palette. `Up` and `Down` pick a question, a number picks an answer and `Enter` sends it. A question stays after its session is gone. Below the questions, each agent that waits on something else has a row that opens it. Turn it off in Settings > Features. Agents use `needs_you.open`.
- When a machine does not answer, **Needs you** says **Couldn't connect to** that machine, and its questions fade until it is back.
- A question from `ktrl ask` now shows the text and links the agent sent, and marks the answer it recommends. **Add a note** sends words with your answer, and **Reply** sends words back without one.
- iPhone app only, in its next build (the dev channel does not deliver it): answer an ask of several questions, add a note, send a reply, and answer a question card in a feed.

### Notifications

#### Improvements

- The bell sends a question to **Needs you** when it has more than its answers: text, links, or room for a note or a reply. An ask of several questions goes there too. With Needs you turned off, the row opens the session instead. **Skip** is now **Decline**, as on the question card.
- While **Needs you** is on screen, a new question makes no toast. The sound and the desktop notification stay.

### Inbox

#### Features

- A session's own inbox can sit beside it: **Split right with** > **Inbox** > **This session's inbox** in a pane's menu (**This chat's inbox** in a chat). Each question the session asks is a card there that you answer in place. Afterwards the card says what was answered and by whom. Reading or archiving a card answers nothing. The pane comes back after a restart. Agents use `pane.split` with `props.session`.

## [0.1.350] - 2026-12-28

### Notifications

#### Fixes

- The bell could not answer an agent that asked several questions at once. Its row now says **Answer N questions** and opens the session, where you answer them all.

### Inbox

#### Features

- An inbox can sit beside a session or a chat. Pick **Open beside this session** (or **this chat**) in an inbox's menu, **Split right with** > **Inbox** in a pane's menu, or drag the inbox from the sidebar onto the edge of a pane. In a narrow pane a card opens in place of the list: `J` and `K` go to the next card, and `Esc` or the back arrow returns to the list where you left it. An open card stays open when you resize the pane, and the button **Open in a tab of its own** gives it more room. After a restart the pane comes back with its inbox and card. Agents use `pane.split` or `tab.new` with `view: "inbox"`.
- [CLI only] A session has an inbox of its own. `ktrl inbox item post <title>` posts a card there, `--session` picks another session, and a named inbox gets the same card too. `ktrl inbox list --session <id>` shows it. It never notifies, and it goes when the session is recycled or deleted.
- [CLI only] Every question a session asks is also a card in its inbox. `ktrl inbox item list` and `show` give the question, its status and the answer.

#### Improvements

- Update every machine and the iPhone app together. On its first start, v0.1.350 changes two stores: the inbox (`inbox.db`, migration 13) and the sessions store (`sessions.db`, migration 34, which now keeps questions). After that, an older ktrl does not start on that machine: it stops with "database is newer than this ktrl". Before it changes them, Ktrlr copies both files under `backups` in its data folder. That copy replaces the one v0.1.349 kept of the inbox, so the way back to v0.1.348 goes with it.
- A question from a linked machine that still runs an older ktrl does not show in the bell or over its terminal. An iPhone app built before this release shows a v0.1.350 question with no text and no answers. The iPhone app's next build reads them; the dev channel does not deliver it.
- For scripts and agents: an ask has `questions` and `answers` in place of `question`, `header`, `options`, `multi`, `other` and `answer`. The reply of `inbox_item.post` has `inboxes` in place of `inbox`.

#### Fixes

- In a narrow list the bar no longer cuts off its last buttons. **Feed settings** stays in view, and the sort, refresh and **All** / **Unread** move into its menu when there is no room.
- When you open a card in a narrow pane from a notification and go back, the day heading no longer covers the top of the card.
- After several new cards in a row, the sidebar could show an inbox's unread count from before the newest one, and the inbox's list could miss that card, until the next change. Both now show the newest cards.

### CLI

#### Features

- [CLI only] `ktrl ask reply <id> <text>` sends words back to the agent without an answer. `--note` adds words to `ktrl ask answer`, `cancel` and `withdraw`.
- [CLI only] `ktrl ask withdraw <id>` takes a question back, and `ktrl ask create --expires <seconds>` ends one that nobody answers.
- [CLI only] `ktrl ask create` takes `--recommend <label>`, `--body` and `--link`, and `--outlives-session` keeps a request open after its session stops. No screen shows the body and links yet.

#### Improvements

- A question from `ktrl ask` now stays over a daemon restart, and a settled one says who answered, skipped or withdrew it. It is kept 90 days instead of an hour, so an agent that did not wait can read the answer later.

#### Fixes

- `ktrl ask create --input` no longer drops `--agent`.
- `ktrl ask create` prints the question's id as soon as it starts to wait. An agent whose shell stops the command after two minutes can go on with `ktrl ask wait <id>`.

## [0.1.349] - 2026-12-28

### Notifications

#### Improvements

- The answers to a question are a list on the question card and in the bell's popup. Each answer is a full-width row that looks like a button, it says **Recommended** in words, and the reply in your own words comes last. In the bell's popup a number key answers the first question. The iPhone app gets the same with its next build, not on the dev channel.

### Inbox

#### Features

- You read a feed in its list now. A card shows its whole text with its chart or picture, and a very long note ends in **Show all**, which opens the rest in place. **Feed settings** has **Full** and **Short** for each feed, the same on every device: a short feed shows two lines a card and the selected card in the side panel, as before. In a narrow pane a card's icon, label and time sit on a small line over its title, and an opened card takes the whole pane.
- A card is read on its own: once it goes off the top of the list, or when you select, open or archive it. **Mark as read** on a day's heading reads that day's cards, and `U` or a card's ⋮ marks one card read or unread. A card that is in two feeds is read in both. What you had read stays read.
- For the iPhone app only; it comes with the app's next build, not on the dev channel. A feed reads in its list, **Full** or **Short** as its **Feed settings** say, and a card is read once you scroll past it. Swipe a card right to mark it read or unread and left to archive it, and **Undo** brings it back.
- [CLI only] `ktrl inbox item mark <id>` marks one card read, and `--read false` marks it unread. `ktrl inbox update <inbox> --cards short` sets how a feed shows its cards. Try it: `ktrl inbox item mark <id> --read false`

#### Improvements

- The Inbox section draws its folders as Drive draws files: Drive's folder icons, indent lines and row spacing. It also uses fewer levels. A folder that holds only one folder or one inbox shares that row (**Personal / scaffold**), the machine heading shows only when more than one machine has inboxes, and a folded folder shows the unread count of everything in it. Your folders stay where they are.
- A feed's day heading stands out from the cards and stays at the top while its cards scroll.
- Enter opens the selected card, and `O` opens its link.
- Update every machine and the iPhone app together. On its first start, v0.1.349 moves the inbox to a new schema with one read mark for each card. After that, an older ktrl does not start on that machine: it stops with "database is newer than this ktrl". A machine that still runs an older ktrl cannot mark one card read or unread. For scripts and agents: `inbox.seen` no longer answers `seen_up_to` and no longer turns cards unread with an earlier `up_to` (use `inbox_item.mark` with `read: false`), `inbox.list` always has `cards`, archiving a card reads it, and `workflow.migrate` no longer answers `marks`.

## [0.1.348] - 2026-12-28

### Chats

#### Improvements

- A Mermaid diagram in a conversation now opens full screen from its card's button, as in Drive, with the same zoom, pan, fit and Esc. Esc closes only the diagram and the keyboard goes back where it was. A reply that keeps coming does not close or reset it. Diagrams in Inbox cards, tasks, reviews and memories open the same way.

### Notifications

#### Fixes

- For the iPhone app only; it comes with the app's next build, not on the dev channel. The banner for a new question no longer covers the back button and the header: it sits under the header on every screen, and the rest of the screen stays usable. A burst of questions shows once, as one banner with "+N more", and the banner leaves sooner: after 8 seconds, or when you go to another screen. Needs you keeps every question.

### Inbox

#### Fixes

- The Mac feed fills its pane, with no centred column. A card's first line holds its icon, title, **Urgent**, time and unread dot, with the body under it at a readable width. The icon's shape and colour say what happened, and its tooltip gives the word. A pull request or issue shows its state in the icon, and its repository, number, author and checks on one quiet line. A day heading shows only when the feed has more than one day.
- An opened card leads with one icon and one label: a note says **Done** or **Problem**, or **Note** when it has no level, never "Note" beside a level. Other kinds keep their label, such as **Release · v2.14.0**. **Urgent**, the time and the unread dot sit on the right. The iPhone app gets the same with its next build.
- For the iPhone app only, with its next build: at a large text size, a feed card no longer cuts its bullets and text to one line.

## [0.1.347] - 2026-12-28

### Inbox

#### Features

- The iPhone app has an Inbox. This is for the iPhone app, which the dev channel does not deliver: it comes with the app's next build. Open the sidebar and tap **Inbox**, under Needs you. It lists the feeds of every machine, with their folder and unread count. A feed shows its cards newest first, drawn as on the Mac: note, release, pull request, issue, chart and image. A tap opens a card with its full text, its chart or picture, its link and its updates. A feed counts as read after two seconds on screen, as on the Mac. Swipe a card to archive it, and bring it back from **Archived**. The bell sets the feed's notify setting, the same one your computers follow. Changes made on a computer or by an agent show on the phone without a refresh, and the other way round. Without a link, what was loaded stays readable, and an archive or a notify change says that it did not happen. The demo mode has a few made-up feeds.
- The Inbox on the iPhone needs every computer it links on v0.1.346 or newer. Update your computers first.

### Chats

#### Fixes

- In the iPhone app, a code block in a chat could show only its first line. It now shows every line.

## [0.1.346] - 2026-12-27

### Inbox

#### Features

- The Inbox is a feed of cards. An inbox shows its cards in one column, and a click opens a card in a side panel that you can resize, with its full text and its updates. A card is a note, a release, a pull request, a chart or an image, and shows whether something went well, failed or is urgent. This view replaces the old list with its detail pane. J, K and the other keys work as before.
- The items you already have stay. On the first start after the update, Ktrlr moves them to cards, once. Update Ktrlr on all your machines together: an earlier version refuses the moved inbox, so there is no way back to one.
- Each inbox has one notify setting, behind the gear in its bar: every card, urgent only or muted. Every inbox starts on urgent only, also the ones you already have. A posted card and one that a workflow delivers follow the same rule. An update notifies only when the card turns urgent, fails, or when what was urgent worked out. A click on the notification opens the card. A workflow's notify step still notifies as before.
- `ktrl inbox item post` posts every kind of card, with `--level`, `--urgent`, `--kind`, `--data` and `--image <file>`. A post with the same `--key` updates the card. A pull request card needs only its link: Ktrlr reads its state, checks and size from GitHub and keeps them current.

#### Improvements

- The Inbox is on by default and no longer experimental, and its section shows in the Code sidebar. A saved Inbox setting stays as it was: if you had it off, it stays off until you turn it on in **Settings > Features**.
- An inbox item can carry `level`, `urgent` and, for a release or a chart, `data` when a workflow's command or script delivers it.
- [CLI only] **Breaking:** `inbox_item.list` and `inbox_item.show` no longer answer `payload`. Its fields are now the card's own: `title`, `body`, `level`, `urgent`, `url`, `kind`, `state` and `data`. A posted item has the kind `note` instead of `post`. A post with a key replaces the whole card, so a field you leave out goes back to its default, and it brings an archived card back when it says something new.

## [0.1.345] - 2026-12-27

### Chats

#### Features

- A shell that a pi extension runs in the background now shows as Claude's do: in the shells list with its command, status, run time, output and web addresses, and with a row that says how it ended. pi has no background shells of its own: this needs an extension that reports its shells to Ktrlr in the shape the pi extensions guide describes. Other extensions' shells do not show. **Stop** works when the extension also has a stop command.

#### Fixes

- When a Claude agent's process ends, a background shell that still ran no longer shows as Running in the background on its call. The call now says Background shell stopped, and the shells list says Ended with the agent's process. Before, the list said Stopped.

## [0.1.344] - 2026-12-26

### Chats

#### Fixes

- On Mac and Linux, a short message to an agent that stopped reading no longer leaves the chat on Working until you press Stop. When the agent neither reads it nor says anything for three minutes, Ktrlr ends the agent and the message shows as Not sent. An agent that is busy with a turn is left alone. Codex can still take a message while it hangs: there, press Stop.
- On Mac and Linux, a message that shows as Not sent after you stop a session, close its agent or move it to the terminal no longer reaches the agent after all, so **Send again** does not run it twice.
- A message that Claude, Codex or pi had already taken when you ended it shows once, as sent. Before, it also showed as Not sent. The agent has it but did not answer it, so send a new message to go on.
- An agent gets up to two seconds to finish when you stop its session, close it or move it to the terminal, and a new one starts on the conversation only after that. Before, Ktrlr ended it within a moment, and Claude's record of a command that still ran had no end. An agent that an earlier version started ends the old way one last time.

## [0.1.343] - 2026-12-26

### Chats

#### Fixes

- A Claude turn that you stop no longer ends with the error **error_during_execution**. A turn that fails still shows its error.
- **Stop** takes back the messages that wait in Claude: they go back to the queue. Before, Claude ran the next one right after the stop. A message you send after the stop still goes to Claude. This needs a Claude version that can drop them, such as 2.1.358; an older one goes on as before.
- A message you send to Claude or pi while Ktrlr catches up with it after a restart keeps its place below the earlier answer after the next restart too.
- Messages that pi refuses together, for example without an API key, show as not sent in the order you sent them, and each goes to pi once. Before, the first one went out again and showed below the second.
- A message you add to a running Codex turn is no longer lost when that turn ends while Ktrlr restarts. It starts the next turn, or waits in the queue when you had pressed Stop. Before, it showed as sent and Codex never got it.
- A message that still waits in Claude or pi when the agent ends now shows as not sent, so you can send it again. Before, it looked sent and nothing ran it.

## [0.1.342] - 2026-12-26

### Chats

#### Improvements

- OpenCode conversations have a mode choice: **build**, **plan** and the primary agents you added. You can change it while OpenCode runs, and OpenCode keeps it when Ktrlr restarts.
- [CLI only] `ktrl conversation answer --mode` works for Gemini, Copilot and OpenCode: the agent gets the answer, then the mode. Before, a Gemini or Copilot session showed the new mode but the agent never got it.

#### Fixes

- Messages you send while Ktrlr catches up with an agent after a restart now reach it in order. Gemini, Copilot and OpenCode get them one after the other, where the agent could get the second one while it worked on the first. pi adds one to the turn that still runs instead of refusing it. With Claude and pi, queued messages wait behind it, and it shows below the earlier messages instead of above them.
- A message you send to pi right behind another one now reaches it, also while pi has not answered the first. Before, pi could refuse it, and Ktrlr showed it as sent and the turn as over while pi went on. A message that pi refuses for another reason, such as a missing API key, now shows as not sent.
- Stop now works while Ktrlr catches up with Claude or pi after a restart: the turn that still runs stops, also one the agent began by itself, and the queue waits. A question that a pi extension left open closes too. An agent that does not react is ended, as with any other stop.
- Stop now works right after your first message to pi. Before, pi could ignore it and answer. A message you send right after a Stop waits until pi has stopped, where it could get stuck in pi.
- Stop now takes back a message that waits for Codex to open its conversation or to start its turn, and one that Codex refused because its turn was over: it goes back to the queue. A turn that Codex is about to start stops too. Before, Codex went on after the stop.
- When Claude refuses two models in a row, the session goes back to the last one that worked, also after a restart of Ktrlr. Before, it could end on the default model or on a refused one.
- Gemini, Copilot and OpenCode keep the mode, model or effort you picked when Ktrlr restarts while the agent opens its conversation or catches up. Before, a mode the agent reported itself or an earlier pick that it answered late could win.
- OpenCode's own plan mode reminder no longer shows as part of your message when an old conversation opens.

## [0.1.341] - 2026-12-26

### Sessions

#### Fixes

- When an agent in a terminal ends and leaves a shell behind, Ktrlr no longer types messages for the agent into that shell, which ran them as commands. `ktrl session send`, Send of a review and Drive comments, and a switch's summary now say that the terminal shows a shell prompt and type nothing. The summary waits in the conversation as not sent.
- An agent that exits, crashes or is killed inside its terminal no longer stays Running over the shell it leaves. Its row closes. In a code session the terminal stays as a plain terminal; a chat's terminal ends. Opening the agent again brings it back on its conversation instead of starting a second one. Until then, `ktrl session send` without a terminal refuses instead of typing into the session's shell. An agent suspended with Ctrl+Z still counts as running.
- When Ktrlr restarts during a switch in a code session and the old agent had exited to its shell, the new agent now stays. Before, Ktrlr ended the new agent and left the shell.
- An agent whose session folder is gone no longer comes back in your home folder after Ktrlr lost its terminal. It stays closed.

### Chats

#### Fixes

- Gemini, Copilot and OpenCode keep the model you set, and the effort and mode where Ktrlr offers them for the agent, when Ktrlr restarts while the agent opens its conversation. Before, the agent went on with its own defaults. What you pick while the conversation opens now counts too. OpenCode has no mode choice in Ktrlr yet.
- The earlier messages of a Gemini, Copilot or OpenCode conversation no longer show twice when Ktrlr stops at the moment it asks the agent for them.
- A message you send to Codex, Gemini, Copilot or OpenCode while Ktrlr catches up with the agent after a restart reaches the agent once and in order. Before, it could get lost or come back as not sent when the agent had it, and Ktrlr could end the agent in the middle of its answer. With Gemini, Copilot or OpenCode it waits first in the queue while an earlier turn still runs, and no queued message goes to the agent on top of it. A turn that starts once Ktrlr has caught up now lists its changed files.
- When Gemini, Copilot or OpenCode refuses an effort, the session keeps its model and shows the effort the agent has. Before, the next start went on with the agent's default model and asked for the refused effort again. When it refuses two models or efforts in a row, the session goes back to the last one that worked.
- Stop now works while Gemini, Copilot or OpenCode gets ready and while Ktrlr catches up with Codex, Gemini, Copilot or OpenCode after a restart. A message that waits for the agent goes back to the queue, and the turn that still runs stops. Before, the agent got the message after the stop, and the turn went on.

## [0.1.340] - 2026-12-26

### Chats

#### Features

- Subagents of the [pi-subagents](https://www.npmjs.com/package/pi-subagents) extension show in a pi conversation, as Claude's do. A call that starts several has a row for each in the subagents list: its status, last step, tokens and time, why it failed, and its model where it is not the conversation's. Several in one call show no last step, and their tokens only at the end, because the extension does not report more. The iPhone app counts and names them too.
- A pi subagent in the background stays at work in the list after its call and its turn have ended, also when Ktrlr restarts or pi ends first. The run's line says "1 subagent in the background", on the iPhone too. Its end shows on the call that started it. One that a slash command started has a row of its own. One that you detach with `/subagents-detach` goes on too, until pi ends. Other pi extensions can report subagents after their call too: [Report after the call](https://ktrlr.app/guides/pi-extensions/#report-after-the-call).
- You can stop one pi subagent, or all that one call started, while the others, the turn and the queue go on. **Stop** is in the subagents list, and **Stop all** on the card of a call with several. It works for `pi-subagents`, and for an extension that [names a stop command](https://ktrlr.app/guides/pi-extensions/#let-ktrlr-stop-a-subagent). Where one cannot be stopped alone, **Stop** is faded and says why. Agents use `ktrl conversation subagent_stop`.
- You can read what a pi subagent wrote and which tools it ran, while it works and after it ended. Pick it in the subagents list, or open the card of the call that started it. The transcript opens in the card, also when pi does not run. It works for `pi-subagents`, and for an extension that [names its session files](https://ktrlr.app/guides/pi-extensions/#let-ktrlr-open-a-transcript). Agents use `ktrl conversation subagent_show`.
- Subagents of pi's own `subagent` example extension show in a pi conversation too, and so do those of any pi extension that reports them to ktrlr. An extension does that with one small object in its tool's `details`. [Show a pi extension's subagents](https://ktrlr.app/guides/pi-extensions/) has the fields and an example. Subagents of any other extension still show as ordinary tool calls.
- A pi conversation shows what pi's extensions show in a terminal. Notices are rows in the conversation, on the iPhone too. On the desktop, status texts are in the line under the message box, and widgets of text open from a chip there.
- A pi extension that asks you to edit a text of several lines now gets your answer. Before, ktrlr declined it. Enter answers, and Shift+Enter starts a new line.

#### Improvements

- Tools that a pi tool runs, such as those of a `codemode` script, show under that tool's card when you open it, on the desktop and on the iPhone. That goes for the ones it runs after you send a message too. A run with many of them stays short. A call that started subagents always has its own card.
- The live line says which try it is while pi tries a failed model call again, such as "Retrying 2 of 5".
- A pi conversation shows a divider where pi compacted it, as Claude's does. Click it to read the summary.
- pi's `find` and `ls` count as searches in a run's line, and `ls` shows the folder it listed.
- A new Codex conversation lists Codex's models and skills before your first message, on the iPhone too, as Claude's and pi's do. When Codex cannot start, the conversation says why as soon as you open it, and your next message tries again.

#### Fixes

- When Gemini, Copilot or OpenCode refuses to start a conversation, for example because it needs a login, the conversation says why and your next message starts the agent again. Before, that message waited 3 minutes and came back as not sent. An old conversation the agent cannot open without a login stays, and no new one takes its place.
- The earlier messages of a Gemini, Copilot or OpenCode conversation no longer leave the view when the agent ends or is stopped while it loads them.
- A `!` command you ran in a pi chat stays a command row when pi's long log is shortened and Ktrlr restarts. Before, it came back as text at the start of the message you sent after it.
- Cmd-C copies the text you selected in a conversation even when the message box kept the keyboard: a selection dragged in from beside a reply, or one still showing after the keyboard went back to the message box. Before, it copied nothing. Selected text in other views copies the same way, and Cmd-C with nothing selected leaves the clipboard as it was.
- **Stop** in a pi conversation takes back the messages pi has not read yet. They wait first in the queue above the box. Before, pi could still read them after the stop, or together with your next message.
- A message queue you stopped with **Stop** stays stopped when Ktrlr or the agent starts again, for example after an update. Before, the first queued message went to the agent at once. A queue you did not stop still goes on.
- Tool calls in a pi or codex conversation keep how long they ran when Ktrlr restarts, for example after an update. Before, each of them read as if it had taken no time.
- A pick in the subagents list goes to the subagent's card also while the conversation follows its end. Before, it opened the card but stayed at the end.
- A question from a pi extension that waits only for a while closes when its time is over, and the session stops asking for you. Before, the card stayed, and your answer went nowhere.
- A question from a pi extension or an ACP agent's form is done once you answer it. Before, its row stayed as running.
- A form of an ACP agent that you declined still reads as declined after the daemon starts again.
- **Stop** also closes the open question of a pi extension. Before, its card stayed.
- A question from `ktrl ask` shows its card in the conversation also when the app fell behind the changes, or a linked machine did, and an answered one loses its card. Before, only a restart of Ktrlr put that right.
- A very large question from `ktrl ask`, or very many at once, no longer cuts the app off from ktrl. `ktrl ask create` now refuses what it took before: an option description over 4000 characters, and a new question while the waiting ones on that machine take 4 MiB together. The error says what to do. Settled questions still stay for an hour, but the oldest go sooner when all of them together pass 8 MiB.
- A pi turn no longer ends with an error when a retry or a compaction got past it.
- A tool call that pi dropped because its message failed no longer shows as running.
- Queued messages go out after you change Claude's effort or Codex's mode. Before, they could wait until your next message, which then went first. A message you send while the agent starts again goes behind them.
- A message or a second change right after you change Claude's effort or Codex's mode no longer runs the agent with the old setting.
- A message you send while Codex or an ACP agent still loads its conversation, for example right after a switch back from the terminal, stays in the conversation, after the earlier messages. Before, the agent answered it but your message was gone or stood above them.
- A `!` command you run before Codex or an ACP agent has loaded its conversation keeps its row, in its place and with its output. Before, the row was gone, stood above the earlier messages, or read as done while the command still ran.
- An image in a message that did not reach Codex or an ACP agent still opens after the agent loaded its conversation.
- A `!` command keeps its row when Ktrlr restarts, for example after an update, in more cases: a command you ran while no agent process ran, such as after the agent ended or right after a change of Codex's mode, a command whose agent ended before your next message, and a command that still ran when you sent a message. Before, the row was gone after the restart.
- A `!` command you ran while the agent was not running keeps its row and still goes to the agent with your next message, also when Ktrlr restarts before you send one. Before, the restart lost both.
- Switching an agent to its terminal, or closing it, while it starts no longer leaves a second agent running that no view shows.
- Closing an agent, or stopping, deleting or recycling its session, while it switches to its terminal no longer leaves the agent running there. A session you stop at that moment also brings the agent back when it starts again. Before, the agent stayed closed.
- Stopping, closing, deleting or recycling while an agent starts in a terminal no longer leaves that agent running. This covers a session or chat that starts, an agent you open, and a switch to another agent. A shell that starts in a session you stop goes too. All of this also holds when Ktrlr restarts before the terminal is there.
- **Stop**, **Close agent** and delete no longer wait for a terminal that is slow to start. The terminal ends as soon as it is there.
- **Stop** (of a turn or a session), **Close agent**, delete and recycle for a session on another machine no longer wait while another call to that machine is open, for example a switch or a start that is slow there. They still wait for each other. A message you sent just before, and that still waited here, comes back as not sent, so it does not run after the stop. For this, Ktrlr opens a third connection to each linked machine. When the machine does not let it in, for example because its key wants a touch for each login, the machine stays online and these wait as before.
- A switch to another agent that a restart of Ktrlr cuts off no longer leaves two agents running. The old agent goes on when it still runs and was not closed yet, and otherwise the new one. The summary for the new agent is not lost either: Ktrlr types it in the agent's terminal after the restart. In the conversation it shows as not sent, for you to send.
- Codex that runs in a terminal writes its own summary when you hand its conversation over to another agent. Before, codex refused, and the new agent got only a digest that Ktrlr made.
- The summary for the agent you switch to is typed in its terminal also when that terminal is still drawing its first screen. Before, codex could start without it.
- An agent whose terminal does not start stays in its conversation, which shows the error, and you can switch again. Before, it was left in the terminal view with no terminal. A new conversation that does not start leaves the old one running.
- Deleting a session that has unsaved work, or that the terminal core cannot end, no longer stops its agents when the delete is refused.
- An agent you switch to its terminal soon after it left an older one no longer closes when Ktrlr learns late that the old terminal ended.
- Two new conversations at almost the same moment in one agent's terminal no longer leave two agents running there.
- A change of Claude's effort or Codex's mode right after Ktrlr restarted no longer loses a message or ends a turn that runs. Until Ktrlr has caught up with the agent, it asks you to try again in a moment.
- A message you send while a conversation's agent is still starting reaches it. Before, the agent could start twice, and the message went to the copy that was then replaced.
- A `localhost` link in a skill's text, or on a pull request, issue or chart card, opens the port of the machine the session runs on, as links in a reply do. Before, it opened that port on this computer.
- Codex and other agents that Ktrlr starts in a conversation no longer hang when Ktrlr restarts in the second they start. Before, the conversation took messages and the agent never answered.
- A message that did not reach Codex or an ACP agent, such as Gemini, stays below the conversation's history when the agent loads it again, for example after Ktrlr restarts. Before, it moved above all of the history.
- The `/` and `$` lists of a Codex conversation show Codex's skills, on the iPhone too, and a `$skill` in your message reaches Codex as a skill. Before, the skills never showed, and the name went out as plain text. A Codex that already runs when you update gets them the next time it starts.
- When you send several messages while Codex loads its conversation and Ktrlr restarts at that moment, only the ones Codex did not get show as not sent. Before, the first one could show as not sent too, although Codex answered it.
- A Claude subagent that runs in the background keeps how long it ran when Ktrlr restarts. Before, it could read as too short, or as no time at all.
- A message that starts Codex again, for example in a stopped session, shows in the chat right away. Before, it showed only after Ktrlr read the conversation's history again.

### Plugins

#### Improvements

- The trust request for a plugin shows the commit it was read from.
- Trusting a plugin source with an install (Add plugin... or `ktrl plugin install --trust`) installs only the plugins you picked. Other installs that waited on that source used to run too. They now keep waiting, and Needs you lists them also when the source is trusted.
- Dismiss on a waiting plugin drops only the request, and the source stays trusted or untrusted as it was. `ktrl plugin source dismiss <source>` does the same.

#### Fixes

- Trusting a plugin source installs the version the request showed, also when something newer was pushed since. If the source no longer has that version, nothing is installed and the request shows what it would add now.
- The trust request lists mods, skills and workspaces that a plugin links to inside its own folder. A plugin with a link that leads out of its folder no longer installs or updates. Copies you already installed keep working.
- A plugin source with an `http://` or `git://` URL asks for trust on its own, separate from the https and ssh URLs of the same repository. If you trusted the https URL, a plugin installed over `http://` or `git://` keeps running, and its next update asks for the trust again. The same goes for a plugin whose source you untrusted. In Settings, the plugin shows "Source not trusted", and **Review update** on its page shows what the update adds. **Trust and update** then trusts the source and updates to that copy. `ktrl plugin update <plugin> --review` answers with the same request, and `--trust --digest <digest>` trusts and updates.
- A plugin source URL with a malformed user part is refused. Users and tokens in a URL work as before, but an `@` inside a user name has to be `%40` in an `ssh://` URL.
- When several plugins of a source wait and one cannot be installed any more, the others install, and the error names the one that cannot.
- You can dismiss a waiting plugin after its source folder is gone.

### Sessions

#### Improvements

- The iPhone app does less work while an agent writes: it draws its lists again and saves them only when something in them changed, and it asks your computer about a waiting question again only when that chat changed. When the connection drops, "as of" shows when your computer last answered, not when something last changed.

#### Fixes

- When you switch the agent of a terminal and its summary cannot reach the new agent, it is no longer lost. This happens when the terminal is not ready in time, ends first, or refuses the text, or when Ktrlr was off for more than an hour. The summary waits in the agent's Conversation View as a message that was not sent, where you can read, copy or send it, and a notification says why. Before, only the daemon log had it.
- An agent you closed in the conversation view and then opened again runs in the conversation view again, and its row says so, also when Ktrlr restarted in between. Before, its row said terminal, and neither a terminal nor the agent ran.
- A session whose last terminal ended turns stopped. Before, it could stay active until the next change in herdr-core.
- Stopping Ktrlr while herdr-core does not answer, just as a session stops, no longer takes up to 10 seconds longer. Such a session is stopped when Ktrlr starts again, and a terminal that started while it stopped ends then.
- A comment, a reply or a note you are typing in the diff stays on screen when the diff is read again and its lines, its file or the comment it answers are gone, or its file was marked viewed elsewhere. Before, the box went away with your text in it.
- A question you answer in the iPhone app leaves the screen at once, in a terminal, a chat and **Needs you**, also when your computer is slow to report it. It comes back with the reason when the answer does not go through. A question with many options scrolls and no longer pushes the back button under the clock.
- The iPhone app shows each question of an agent that asks several in its terminal, one after the other, with checkboxes and typed answers. Before, it stayed on the first one. The app looks at the terminal right before it sends an answer: when it asks something else by then, nothing is sent and you see the new question.
- The iPhone app opens after one Face ID. Before, its connection to your computer could ask for Face ID at the same moment, which closed the unlock's own prompt, so the app stayed locked after your face matched. A prompt that closes because you leave the app, open Notification Center or get a call comes back when you return. If it closes a second time while the app is open, tap **Unlock**.
- When you stop a session from the iPhone while it is still starting, the app says that the start goes on and that you can stop it once it runs. Before, it said that nothing changed, and **Try again** closed as if the session had stopped.
- When an answer from the iPhone fails late, its error no longer shows on a question you have not answered yet. It shows only when you have given that terminal no other answer since.
- On a computer with no editor, the iPhone app sees that you are typing an answer in the terminal, to a question with checkboxes or to a plan. Before, a tap on the phone could type a digit into your words.

### Drive

#### Fixes

- A comment you are typing on a Drive document stays when the document's machine stops answering for a while, or when the document moves. If the document is deleted, it closes only after you close the comment. An edit or a reply also stays when its comment was sent or deleted elsewhere. Before, your text was lost.

### Memory

#### Fixes

- A memory form, a retire reason or a feedback note you are typing stays when the memory's machine stops answering for a while, or when the memory is deleted elsewhere. Before, the page went back to "No memory selected".

### Cloud

#### Fixes

- Strangers who keep asking for sign-in codes for your address, or guess at them, can no longer lock you out of Ktrlr Cloud in a browser you signed in with before. The server remembers the last account of that browser with a second cookie for 180 days.
- A Ktrlr Cloud server takes at most 1,024 connections at once. The next one waits until another ends, so a client that opens many cannot use up the server's memory. An open page holds one for its live updates, and at most 512 of those are open at once, so sign-in and the rest keep working.
- A Ktrlr Cloud server warns in its log, at start and on an edit of `cloud.json`, when `smtp.url` does not require TLS and names another machine. The sign-in codes go through that mail.
- A Ktrlr Cloud server takes the same time to refuse a wrong sign-in code for every email. Before, an email that can sign in took slightly longer.
- Reading your cloud documents, links or comments stops with an error when the server's list never ends. Before, ktrl kept asking for pages.

### Notifications

#### Improvements

- The notification of an agent in the conversation view shows what it asks, or the command or file it wants to use. The desktop bell and the notification history show it too, as they do for an agent in a terminal.
- An agent in the conversation view on a linked machine that asks something while the connection is down raises its notification when the connection is back, also when it already waited on an earlier question.

### Machines

#### Fixes

- A Linux machine whose `sh` is dash, as on Debian and Ubuntu, or busybox, and that has an older ktrl but not this version, now links to that older ktrl. Before, it showed as offline.
- An iPhone app you install with `mise run ios-device` has the app lock. Before, the lock was off in that build. Run it again to get the lock.
- **Add a device** in the iPhone app says where a pairing code came from. For a link that you pasted or that opened the app, it also says how to check the key on your computer.
- `ktrl machine add` refuses a target that starts with `-`, which `hc` would read as an option.
- A link to a port of a linked machine opens that port in every spelling of the address. Before, `127.1`, `localhost.` and `user@localhost` opened a port of this computer.
- A linked machine can name only its own terminals. An address of another machine, or of this computer, in its answers no longer leads to a terminal there.
- A `localhost` link in a task, a memory, an inbox item or a workflow's description opens the port of the machine it came from. The same holds for an item's own link, its checks and the page that a session's action opens. Before, they opened that port on this computer.
- A linked machine that sends changes faster than this computer takes them in waits, so the memory ktrl uses for it stays limited.
- A linked machine's inbox notifications and questions reach you also when this computer fell behind that machine's changes or lost the connection for a while. Before, the ones from that time never came, and a question answered in the meantime stayed unread. Both machines need this version. Notifications that come while ktrl itself is stopped on this computer still do not show later.
- The notification bell, the order you dragged sessions into, the tag groups of the task list, and open Inbox, Drive, diff, memory and workspace views come right on their own after the app fell behind the changes, or a linked machine did. Before, they could stay old until the next change of the same kind.
- **Needs you** in the iPhone app keeps the `ktrl ask` questions of a linked machine that is slow to answer, also after the phone connects again. Before, they went away until something changed. The phone and the desktop app now also ask again by themselves when the list of questions could not be read.
- **Needs you** in the iPhone app no longer brings back a plugin's approval that was read while the list refreshed.
- **Needs you** in the iPhone app no longer brings back a permission request or a question of a conversation that you answered while the list refreshed, and it keeps one that came in that time. The same goes for the question of an agent in a terminal, and for the session's status in the list.

### Platforms

#### Improvements

- On macOS, Linux and Windows the app installs herdr-core only when the download is the exact release this version of the app was made for. It checks the download against a checksum that ships in the app. A mirror you set with `HERDR_RELEASES_URL` and an install in WSL work as before.
- The window comes up sooner after a start or an update when many terminals are open. The terminals on screen are drawn first, and the others follow a moment later.

#### Fixes

- Updates and the other downloads that Ktrlr and its install scripts make stop when a server sends them on to a plain `http://` address. The installer of herdr-core on WSL makes its own.
- On a Mac, file watches also come back in two rare cases after the system's file watching service (`fseventsd`) restarts: when it restarts twice in a row, and when nothing was watched at that moment. Before, such a watch could stay silent until the app or the daemon started again.

### Settings

#### Fixes

- A save of `daemon.json` or `actions.yml` from an editor that writes the file in place no longer leaves an "EOF while parsing" error on screen after the save applied. Ktrlr now waits for the rest of the save when it finds the file empty. A file you empty on purpose still shows its error, about a second later. `cloud.json` on a Ktrlr Cloud server waits the same way.
- A setting that Ktrlr or an agent changes while an editor saves `daemon.json` in place no longer loses your other settings or the change. Before, a change that came while the editor had emptied the file wrote only that one setting, or the editor's save then took the change away. Ktrlr now waits up to a second for the rest of the save.
- The same goes for an editor that saves `daemon.json` by moving the old file away and writing a new one, as vim does by default. Before, a setting changed in that moment was lost. Ktrlr waits only when it has seen the file before, so the first setting on a new machine is written at once.
- The "daemon.json has an error" toast now goes away once you fix the file and it reads well again. Before, it stayed until you dismissed it.

## [0.1.339] - 2026-12-24

### Plugins

#### Features

- A mod can show in the sidebar footer, left of the settings button: put `"slot": "footer"` in its `mod.json`. It shows on the Code and Main layouts with no copy of the layout, while the sidebar is open and wider than its rail. Mods that do not fit drop from the end, whole.
- A mod in the page bar or the footer can give `"slot_width"`, the width of what it draws, and Ktrlr puts the same gap beside it as between its own buttons. `slot_size` still works as before: the whole cell, with the mod's own padding.
- `BarButton` takes a `text` prop, a short reading beside the icon such as "42%", so a mod no longer draws its own button for it.

#### Improvements

- The buttons at the right end of the page bar, Share, the bell and the machine picker, sit one gap apart, and the first mod after them sits at that same gap.

### Sessions

#### Fixes

- `/new` and `/reset` clear a claude chat also right after a `!command`. Before, claude got them as plain words behind the command's output.
- The `/` list of a claude chat follows the commands and skills you add or remove while claude runs.

### Platforms

#### Fixes

- On a Mac, the window no longer freezes when the system's file watching service (`fseventsd`) restarts. File watches also come back after such a restart. Before, the daemon's never did, so it saw changes only through its slower regular checks.

## [0.1.338] - 2026-12-23

### Machines

#### Features

- Try the iPhone app without a computer: tap **Try the demo** on its first page. It shows made-up sessions, chats, questions and terminals that you can answer and type in. Nothing in it is real or saved, and **Leave** ends it.

#### Improvements

- The docs no longer call the iPhone app experimental. It is not in the App Store yet, so you build it from source.
- Settings > About in the iPhone app shows the app's version, links to the privacy policy, support and the source code, and the licences of what the app is built with.
- The iPhone app no longer offers **On Wi-Fi named** for an address, because it cannot read the name of the Wi-Fi yet. An address is tried automatically or never. An address that already has the rule keeps it.

#### Fixes

- The daemon no longer quits at start when one of its temporary files goes away at that moment.
- A machine you rename keeps its own connect command. The daemon could read `daemon.json` half written, and then tried ssh.
- The daemon closes files that the program which started it left open, so that program or another no longer waits on the daemon for output that never ends.
- A banner in the iPhone app names your computer by the name you gave it, not `local`.
- The iPhone app opens on a phone with no passcode while no computer is added. The lock starts with the first computer you add. The first page now links to ktrlr.app.

### Sessions

#### Fixes

- The action menus of sessions, agents and terminals in the iPhone app have no colour on their icons and text any more. **Stop**, **Recycle** and **Close** look like the other rows, and each still asks first.

## [0.1.337] - 2026-12-22

### Sessions

#### Features

- Pin a page tab: right-click it and pick **Pin tab**. Pinned tabs stay together at the left of the page bar, in their own order, and do not close until you unpin them. `ktrlr do page.pin` and `page.unpin` do the same.
- Show a page tab as its icon alone, with its name in the tooltip: right-click it and pick **Show icon only**. To do it for every tab of a saved view, such as Terminals, set `"tab": "icon"` on the view in `settings.json`. A small mark stays on the icon when the tab's filter is not its view's.

#### Fixes

- An edit of a saved view in `settings.json`, such as its icon, now shows in the page bar at once.

## [0.1.336] - 2026-12-22

### Machines

#### Fixes

- A machine you reach with `--via` can no longer affect the command this computer uses to link to it.
- "Open" on a plugin of another machine opens only a workspace or a workflow of that machine.

### Chats

#### Fixes

- A link in a message, a document or a pull request card opens only web and mail addresses, and `ktrlr://file` links in Ktrlr's own reader. Any other link shows a toast with its address instead.
- An SVG image in a message or a document no longer loads files from your computer.

### Cloud

#### Fixes

- The code server for shared conversations now limits what one connection may use.

## [0.1.335] - 2026-12-22

### Sessions

#### Improvements

- A key or a message-box edit that is not on screen 250 ms later, while the UI thread is free, now leaves an "input not on screen while the UI thread is free" line in app.log. It says where the input stopped: not yet sent to the core (`not_handed_on`), no output back (`no_echo`), not drawn (`not_rendered`), or drawn and not shown because the Mac skipped presenting frames (`not_presented`, with how long ago a frame last reached the screen). Before, such a freeze left no line at all. `ktrlr diagnostics` keeps it. A `ktrl session read` that takes 2 s or more writes a "slow session.read" line to daemon.log with the time of each step and the terminal it read.

#### Fixes

- `ktrl session read` of an agent that is working returns in about a quarter of a second. It took 2 s whenever the agent's screen kept moving (a spinner, a streamed answer), which slowed every orchestrator pass.

### Chats

#### Fixes

- A message with an image no longer comes back as Not sent when Ktrlr is slow to save it, for example on a busy disk. Only the time the agent takes to read it counts.

## [0.1.334] - 2026-12-19

### Platforms

#### Fixes

- The ktrl daemon no longer keeps one CPU core busy. Since v0.1.332, a background thread in the daemon ran without pause from start to stop, even with nothing to do. It now wakes about once a second.

## [0.1.333] - 2026-12-19

### Sessions

#### Improvements

- A "the UI thread paused" line in app.log now names the work the UI thread did, not its wait for events. It counts the samples in which the UI thread only waited (`idle`) and says how much of the delay came before the UI thread was asked (`fire_late_ms`), so a pause right after an update tells real work from a late timer. `ktrlr diagnostics` keeps both fields.

## [0.1.332] - 2026-12-19

### Chats

#### Improvements

- Highlighted code takes less memory: the highlighter keeps about 160 MB instead of 280 MB after it has shown 14 languages, and 50 MB instead of 95 MB for TypeScript alone. In exchange, a letter or digit outside ASCII ends an identifier, so in `const café = 1` only `caf` takes the variable colour, and a Python `def café()` loses its function colour. ASCII code highlights as before.

## [0.1.331] - 2026-12-19

### Sessions

#### Improvements

- A pause of the window now says where it came from. The "the UI thread paused" line in app.log names the functions the UI thread was in, a slow key names its terminal, its machine and whether an agent runs there, and pauses of 100 to 250 ms, short enough to miss before, are counted once a minute. `ktrlr diagnostics` keeps the new fields.

#### Fixes

- Diffs, changed-file counts and turn snapshots no longer fail with "cannot create a scratch index: File exists" after the app or a daemon was killed. Ktrlr also removes the scratch folders that killed processes left in the temp folder. For the same reason, `ktrlr shot` no longer fails on a file a killed app left, and `ktrlr record` no longer takes in frames from a killed recording.

## [0.1.330] - 2026-12-18

### Chats

#### Improvements

- A turn's changed-files card now sits under the turn's last line of tool calls, above the reply that ends the turn, instead of at the end of the turn. When the card comes while you read the reply, the reply stays where it is.

## [0.1.329] - 2026-12-18

### Chats

#### Features

- A finished turn in the conversation view shows a card with the files it changed in the checkout and their added and removed lines. Click a file to open the turn's diff at that file in the Diff tab, or the card's header for the whole turn. The card also counts changes from shell commands and formatters, and changes you made in the checkout during the turn. Agents open the same diff with `diff.open` or `diff.target` and base `turn`, with `before`, `after` and `path`.

## [0.1.328] - 2026-12-18

### Chats

#### Features

- While an agent works, Enter steers its turn when the agent can take the message (Claude, Codex and pi), and sends it after the turn for ACP agents (Gemini, Copilot and OpenCode). Cmd+Enter (Ctrl+Enter on Linux and Windows) queues a message instead. Queued messages wait above the box. You can edit, send now, remove or reorder them (drag, or Alt+Up and Alt+Down), and they survive a restart. Agents and scripts use `conversation.queue`, `conversation.queue_move`, `conversation.queue_remove` and `conversation.queue_send`.

## [0.1.327] - 2026-12-18

### Sessions

#### Fixes

- Recycle and delete no longer drop commits that only another local branch or the stash holds. Before, only the checked-out branch counted, so a clean checkout on `main` with work on other branches went through with no warning and the work was lost. The dialog, the iPhone app and `ktrl session risk` now list those commits with their branch, and the refusal names the branches. A worktree session still counts only its own branch, since the others stay. A recycled clone also drops its other local branches and stash, so a forced recycle leaves nothing behind for the next session.

### Chats

#### Features

- Select part of an agent's reply and click **Quote** to put it above the message box as a card, with a field for your comment. When you send, the agent gets each quote with your comment, then your message. In a terminal of the session, select text and choose **Quote in conversation** from the right-click menu. Agents and scripts can do the same with `conversation.quote` and `terminal.quote`.
- Cmd+F (Ctrl+Shift+F on Linux and Windows) in the conversation view searches your messages and the agent's replies, also the ones off screen, in the text as it shows. The bar counts the matches, Enter and Shift+Enter go to the older and newer one and scroll there, and the message tracker lights the turns that have one. Esc in the search field closes it without stopping the agent. `conversation.find` does the same for agents and scripts.

## [0.1.326] - 2026-12-18

### Sessions

#### Features

- A paste of several lines or control keys into a shell, or any program that did not turn on bracketed paste, asks first and shows what it would send. A paste that holds the paste-end sequence always asks. One line never asks, and it lands without its line break, so it waits for Enter. Pasting into an agent's prompt does not ask. Set `paste_protection` to `false` in `settings.json` to turn it off.

### Chats

#### Features

- The conversation view keeps what you typed but did not send, with its attached files, when you quit Ktrlr or it crashes. Each conversation has its own draft on this computer, and it is back in the box when you open the conversation again.

## [0.1.325] - 2026-12-18

### Sessions

#### Features

- The iPhone app starts, renames and closes the agents and terminals of a session. **New agent or terminal** is under a session's names at the top, and an agent can go on with a past conversation. Touch and hold an agent or terminal to rename it, copy its name or close it, or swipe its row to close it. Names are the same as on the desktop.

#### Improvements

- Rename in the iPhone app edits the name in its row. **Done** or a tap elsewhere saves it. In the list, a swipe that puts the keyboard away keeps the old name.
- **New session** in the iPhone app asks for the prompt first, and its buttons stay at the bottom while you scroll. **New terminal** has the same buttons.
- The iPhone app says what a stop, a close or a recycle ends before you confirm it. When the computer does not answer, it says that the action may still have happened, and **Try again** looks before it does it again.
- The iPhone app is made of pages that you leave with a swipe from the left edge. The bar at the bottom is gone: the tree has one row at the top with the plus, and a sidebar lists **Needs you**, **Sessions**, **Machines** and **Settings**. Open it with its button or with a swipe from the left edge of the tree. **Needs you** is a page of its own, and the amber mark at the top of every page counts the questions that wait elsewhere. Pull the tree down to filter it; the choice between chats, sessions and terminals is gone, since each section folds.
- Sections, sessions and tool calls in the iPhone app open and fold faster, and all at the same speed. With Reduce Motion they do not move.

#### Fixes

- A terminal that still runs after its session stopped shows under that session in the iPhone app, with its own name. It no longer shows under **Terminals** with the name of its command, where two services of one stack looked the same.
- On a Mac, typing in a terminal no longer freezes for up to a second while Mission Control opens or the screen is busy. The window kept waiting for the screen before it took the next key; now it goes on and shows the frame a moment later.

### Chats

#### Improvements

- The iPhone app shows a message that the agent never got as Not sent, with the reason. **Send again** sends it with its files, and **Dismiss** drops it. When the computer does not answer, the app says that the message may still have gone and leaves the next step to you.

### Settings

#### Improvements

- Settings in the iPhone app has one **Hub** section with the device, **Machines**, **Routes**, **This iPhone's key** and **Remove device**. Routes, the key, the themes and **Lock after** open as pages of their own, and **Remove device** asks in a sheet.

### Machines

#### Improvements

- **Add a device** in the iPhone app is one sheet that starts with three ways in: scan the code, paste the link or enter it by hand. A pairing code shows the hub's host key before the app connects, and this iPhone's key shows only when the hub does not know it yet.
- The Machines page in the iPhone app has two sections, **Reached by this iPhone** and **Reached by the hub**. Each machine shows a status colour and its state in words.

## [0.1.324] - 2026-12-17

### Sessions

#### Features

- The iPhone app is now one tree in the desktop sidebar's sections: Chats, Sessions and Terminals, with each session's agents and terminals under it. Tap a section to fold it. Stopped sessions wait behind one row per repository. The tree replaces the tabs, the filter chips and the list by status. The bar at the bottom filters the tree, cuts it down to the questions that need you, and starts a session or terminal. Settings and machines are behind the gear beside it.
- Every chat and terminal in the iPhone app has one row at the top that names it and its session. Tap the names to see the session's other agents and terminals, or swipe the row to go to the next one. An amber mark there means another one asks, and a tap goes to its question.

#### Improvements

- The iPhone app opens a session on the agent or terminal you used last in it.
- A question in the iPhone app shows on the agent or terminal that asks. Before, it also covered the session's other terminals.
- A strip at the bottom of the iPhone app says which computer it couldn't connect to, and a tap shows the whole error.

### Chats

#### Improvements

- Chats in the iPhone app fold tool calls into one line, as on the desktop. It says what the agent did, how long it took and how many calls failed, and a tap opens the calls.
- A light moves through the words of what runs now in the iPhone app's chats, and what the agent does shows at the end of the conversation. With Reduce Motion a spinner shows instead.
- Finished tool calls in the iPhone app have no check mark, so a failed one stands out. Long output and diffs show their first 10 lines, and a tap opens the rest.
- The text size of a chat in the iPhone app is now in its ••• menu.

#### Fixes

- A chat in the iPhone app keeps following an answer when a large piece of it arrives at once. Before, it stopped there and you had to tap the arrow.
- A chat no longer stays on Working when its agent stops reading a large message, such as one with an image. The message shows as Not sent, with the reason, and you can send it again or dismiss it. Ktrlr never sends it again on its own. An agent that is only slow to start gets three minutes.
- Stop works while a message is stuck. An agent that does not react to it is ended, and your next message starts it where it left off.
- A daemon restart no longer hangs on an agent that stopped reading.
- The daemon log names a call that is still running after 10 seconds. Before, a call that never ended left nothing there.

## [0.1.323] - 2026-12-17

### Chats

#### Improvements

- The marks for your messages beside a long Conversation View are short and faint until you point at them or reach them with Tab. Then they get as clear as before.

## [0.1.322] - 2026-12-17

### Sessions

#### Improvements

- The window does about 40% less work for the frame in which an agent starts or stops working, measured with 30 sessions open.

#### Fixes

- In the iPhone app, Open terminal on a Needs you question opens the terminal in its session, with the session's name, its other views and its actions. A tap on a question's banner goes to that terminal too. Before, Open terminal showed the terminal as if it had no session. The Compose key now also works in a session's terminal.
- The iPhone app shows the whole question of an agent in a terminal when it wraps over several lines. Before, only its last line showed, in Needs you and on the card in the session.
- A question of an agent in a terminal reads right in more cases in the iPhone app: it keeps a symbol at its start, as in "#88 or #87?", it leaves out a titled line drawn above it, and a wrapped question in Chinese, Japanese or Korean keeps its first line.
- The question card inside a session in the iPhone app names the agent that asks, such as "reviewer asks", also for VoiceOver. Before, the question of an agent in a terminal could look like a question of the agent whose chat was open.
- A run you have open gets the output it wrote while the window had lost its connection to the daemon. Before, those lines were missing until you closed and opened the run again, and a run that ended in that time kept loading.

### Chats

#### Features

- A long Conversation View has a strip of marks at its left, one for each message you sent. Point at one to see the message and the start of its answer, and click to go there. The arrow keys work on the strip too, and Option+Up and Option+Down (Alt on Linux and Windows) step through your messages from an empty message box.

#### Improvements

- In the Conversation View a light moves through the words of what the agent does now. It replaces the extra spinners on tool calls, and stays off when your system asks for reduced motion.
- The line for a group of tool calls starts with what they did and ends with the time and the number that failed. Finished calls no longer show a check each, and MCP tools read as "server: tool".
- A command without a description shows in monospace in the Conversation View, like a command that has one.

### Plugins

#### Improvements

- Breaking for mod authors: `spaces()`, `panes()` and `agents()` now give every mod the same locked list, rows and nested values included. A mod that edits one in place, such as with `agents().sort(...)` or `space.label = ...`, gets a TypeError (`sort` only once a row has to move). Copy first: `[...agents()].sort(...)`, `{ ...space, label }`. In TypeScript the lists are now `readonly`.

### Settings

#### Features

- Settings > Look has a new dark theme, T3 Dark. It takes its colours from T3 Code's default dark theme and is darker than Hive.

## [0.1.321] - 2026-12-17

### Sessions

#### Improvements

- The window uses much less CPU while agents work. The spinners beside working agents in the sidebar no longer redraw the whole window ten times a second.
- A terminal that prints no longer makes the window build the session lists in the sidebar again for each line, so the window uses about half the work while agents print.
- The window does about a fifth less work for the frame in which an agent starts or stops working, measured with 30 sessions open.
- Sessions that nobody looks at and where no agent works cost much less CPU. Their git counts in the sidebar can be up to a minute late. They are current again when you open the session or an agent starts to work.
- Keeping a session's git state current takes less CPU in a repository with a large submodule. Edits inside a submodule no longer count as uncommitted changes of the session, because a commit there cannot take them. The submodule shows when its commit moves or is staged, and the warning before a delete still names such edits.
- The sidebar no longer checks a repository again when only git's internal files changed, and Files and Changes ignore git's object store. ktrlr starts fewer git processes.
- The window holds a limited amount of output from finished runs, so it needs less memory after many long ones. A run you open again reads its output from the daemon.

#### Fixes

- A run you open shows its output from the start. Before, it could show only the last part when the window connected while the run was going.

### Chats

#### Fixes

- A message you send from the iOS app leaves the input once the daemon accepts it. Before, a send that ended after the chat closed kept the text on screen, so a second tap on Send sent it again.
- A reply that comes in while you send a message keeps its place in a hosted ACP agent's chat after a restart. Before, the replay could show your message before a line the agent had written earlier.

### Drive

#### Improvements

- The ktrl daemon uses less CPU while it watches a large Drive. Changes show as fast as before.
- The daemon looks through the whole Drive once a minute instead of once a second when your computer's file events prove to work. A change whose event gets lost can take up to a minute to show, and the daemon then goes back to looking every second.

### Workflows

#### Improvements

- The daemon uses less CPU while your workflows wait for their next run.

### CLI

#### Improvements

- `app.log` and `daemon.log` drop their oldest lines when they pass 10 MiB while ktrlr runs. Before, a log was cut only when its app or daemon started.

## [0.1.320] - 2026-12-17

### Sessions

#### Fixes

- A pull request opened from a session stays on the session when an older check of GitHub finishes after it. Before, the session showed neither the draft nor the pull request until the next check.
- The ktrl daemon stops within a few seconds while it reads a file that does not answer, such as one on a disconnected network drive, or while a call waits for a person's answer or an agent's turn. Before, an update or a restart could fail with "did not stop within 5s" and leave the old daemon running until the read or the wait ended. A change that is under way, such as a commit, still finishes first.
- Pasting an image into a terminal on another machine says so when ktrlr can't read the image. Before, nothing told you why the image was missing.

### Chats

#### Fixes

- An approval that a chat already answered no longer shows as open for a moment after the daemon restarts. An answer sent in that moment is refused until the chat finishes catching up with its agent.
- A Pi or Codex chat that is still working no longer reads as idle for a moment after the daemon restarts, which also made `ktrl session wait` return too early.
- Pasting a large image, or dropping a file from a slow or network disk, no longer freezes the window. The badge shows at once, and a message you send right away waits for the image.

### Plugins

#### Fixes

- A mod that imports packages from Git no longer freezes the window while they download. It shows "Loading…" until they are there.
- A mod that starts a program in the app's first seconds no longer makes the window wait for your shell's environment, and a mod that writes to a program which does not read no longer stops the window.

### Settings

#### Fixes

- Restart to update no longer freezes the window while the new version is checked and put in place.
- Zooming, picking a theme and saving a file in ktrlr's config folder no longer make the window wait for the disk. The change shows at once and `settings.json` is written right after. An edit you make to the file by hand at the same moment stays.
- Saving, deleting or giving an icon to a saved view no longer makes the window wait for the disk, and quitting no longer waits for a disk that does not answer.

## [0.1.319] - 2026-12-17

### CLI

#### Features

- `ktrlr diagnostics [file]` writes one file to send with a report about slow input or a stalled window. It holds the newest diagnostic lines and the versions, with no terminal text, prompts or paths.

### Sessions

#### Fixes

- Holding Cmd (Ctrl on Linux and Windows) over a path in a terminal no longer freezes the window while a slow or network disk answers.
- The Tasks page stays fast with thousands of tasks: it no longer copies every task and draws every row for each frame.
- A new tab, space, split, reopened tab or launcher no longer freezes the window until its terminal runs, which could take seconds on a slow machine or a busy daemon. What you type in the first second goes to the new terminal. If you go to another tab meanwhile, the new one opens without taking the screen.
- The window does less work while it draws: it no longer reads `keys.json` for each shortcut it shows, no longer goes through every release note several times a second, builds the sidebar's session list once instead of for each section, and no longer copies and scans a whole conversation to draw it, which made long chats slow.
- Opening or switching to a layout no longer freezes the window when its file does not answer, such as one in iCloud Drive. A layout ktrlr has read before opens at once as it was last read. For another one, an error shows after 2 seconds and the screen stays as it was.
- The layout you had open comes back after a restart, also when you quit before its plugin's folder answered.

## [0.1.318] - 2026-12-16

### Sessions

#### Improvements

- `app.log` says which daemon calls hold the connections when another waits more than 3 seconds, and when the window stops responding for more than 5.

#### Fixes

- One kind of call to the ktrl daemon that gets stuck no longer locks up Ktrlr. Image reads in a conversation have connections of their own, and any other call can hold at most two of the four that clicks use. A call that gets no connection within about a minute fails with a message that names the calls in the way. (#14)
- The daemon stops waiting for a file that does not answer, such as one on a disconnected network drive: after 10 seconds for an image in a conversation, 45 for other files. An image an agent names can no longer stop every other call while the daemon looks for it. (#14)
- Running an action on a session or an inbox item no longer freezes the window while the daemon lists the actions.
- Switching, pushing or catching up a session's branch no longer waits until ktrlr has read the git status of every other session. With many sessions, or one slow repository, the answer could take many seconds.

### Plugins

#### Fixes

- The window keeps drawing while ktrlr reads layout and mod folders in the background. Slow folders, including ones in iCloud Drive, no longer hold up that part of drawing. A plugin folder that does not answer keeps its last known layouts and mods, and changes everywhere else still show.

## [0.1.317] - 2026-12-16

### Sessions

#### Fixes

- A pi terminal tells ktrlr when `/new`, `/resume` or `/fork` moves it to another conversation, as Claude's does. Switch agent, Start and a restart after a crash then use that conversation without a question. A pi terminal that already runs does this after its next start. Codex still can't report it.
- A `/clear` or `/resume` in a Claude terminal now reaches a ktrl daemon that runs outside the default home. Before, the report went to another daemon.
- A Claude or Codex command that runs inside a wrapper, such as a `srt claude` profile, gets ktrlr's flags on the agent. Before, the wrapper got them.
- A Codex session waiting for sign-in shows as blocked, with a message to sign in from its terminal.

### Chats

#### Fixes

- The iPhone app's button that jumps to the latest message works while the chat still scrolls. One tap stops the scroll, goes to the end and follows new text again. Before, it did nothing until the chat stood still.

### Drive

#### Fixes

- Drive links in a session or chat open beside it with the document’s project picked and the file selected in the tree.

### Plugins

#### Fixes

- [Backend only] The move of old loose workspaces and workflows into a plugin no longer waits for an unrelated change when your plugins reload while it runs.

### Settings

#### Fixes

- Settings > Agents shows the ktrl tools, view and permission level that an agent really starts with, also when `daemon.json` sets them under `agents.settings`. A change there now takes effect. Before, the page showed and changed only the older keys, which a start read last. `ktrl agent detect`, `wire`, `view` and `set` had the same problem.
- [CLI only] `ktrl agent detect`, `set`, `wire` and `view` work with your own agent drivers: their permission levels, tools and view show and can be changed.

### Docs

#### Fixes

- The guides that agents read give commands that work: the setup skill creates a workspace with `--plugin` and `--permission`, and the window manual lists the arguments `diff.send` takes.
- The site guides use the names the app shows for the workspace form, the schedule switch, keyboard shortcuts and the status bar setting.
- The Windows 98 tips no longer name keys that do nothing.

## [0.1.316] - 2026-12-16

### Sessions

#### Features

- The iPhone app starts a plain terminal. Tap + on Sessions and pick New terminal, then the machine and a folder: home, a repository's checkout, or a path you type. The shell opens on the phone, and the desktop shows it under Terminals. Update ktrlr on the machine too: with an older one, Home on the hub can be another folder and a path under `~` does not work.
- The iPhone app continues a past conversation in a new session or chat. In New session, tap Conversation and pick one: the list has the past conversations of the agent and the repository or workspace you picked, also ones from sessions you recycled. A conversation that runs now shows its session and cannot be picked. Update ktrlr on the machine too.
- [CLI only] `ktrl session create <name> --resume <id>` starts a session or chat on a past conversation. For Claude and pi, ktrlr copies the conversation to the new checkout and the old one keeps its own. An id the agent does not have is an error, not a new conversation. `ktrl conversation past --remote <git url>` (or `--path`, or `--workspace`) lists the conversations with no session needed, and says which session runs one now.

#### Fixes

- [CLI only] The `srt` wrapper starts Claude and Pi. Before, no agent started in it. The agent's terminal takes keys, `ktrl` works inside, and Pi reaches the Claude and Codex APIs. The agent can no longer write the files it loads commands from, such as `~/.claude/settings.json`, hooks, plugins and Pi's extensions, so it cannot leave a command for an agent outside the sandbox. `allow_read` and `allow_write` in a wrapper file open more paths, and `ktrl agent render --wrap srt` lists them all.
- A Codex session no longer waits unseen on Codex's "Update available" menu: ktrlr starts Codex with its startup update check off. Add `-c check_for_update_on_startup=true` to your codex command to keep the menu.
- Codex's "Trust this folder?" question shows the session as blocked and raises a needs-you notification. Before, the session showed no status.

## [0.1.315] - 2026-12-16

### Sessions

#### Features

- Review a branch one commit at a time in the Diff pane. The commits button in the toolbar, or `]`, shows the branch's first commit on its own. A bar says which one it is ("Commit 3 of 12") with its subject, author and id, steps to the older and newer commit, and goes back to the whole branch. A merge shows what it brought into the branch.

#### Improvements

- The Overview of a diff lists the branch's commits oldest first, and a click on a commit's id opens its diff.

#### Fixes

- Showing one commit of a branch that you compare with another branch than the default one no longer forgets that branch.
- A past conversation from another checkout of the repo now resumes. Pick one in Resume past conversation, or use `ktrl session open <session> agent --resume <id>`, and ktrlr copies the Claude or pi conversation to the session's folder and continues it there. The other checkout keeps its own. Before, the agent started a new conversation. The list shows a conversation with several copies once.
- A pi chat whose workspace folder moved continues in the new folder. Before, pi asked about the old folder, which was gone.

## [0.1.314] - 2026-12-16

### Sessions

#### Features

- The iPhone app shows a session or chat with several agents as one chip per agent in the conversation view, beside the chips of its terminals, and opens the agent that changed last. Update the iPhone app together with ktrlr: an older iPhone app no longer follows a chat live. A session with one agent looks as before. A blocked agent's question or permission request is its own item in Needs you, and says which agent it is about.

#### Improvements

- An op on a session with several agents now fails when it names no agent. The error lists the agents: `session s-1a2b has agents claude, pi: pass --agent <name>`. Without a name, an agent's own call still means itself and a session with one agent still means that agent. This holds for the `conversation.*` ops, `session.read`, `session.send`, `session.switch`, `session.revive`, `review.send`, `drive.send_comments` and `session.ship`. Before, such a call went to the oldest agent. An ask with no name from outside the session's agents names no agent and goes to the bell.
- [CLI only] A session's record no longer shows a main agent. `session.show` and `session.list` have no `launch.agent`, `launch.identity`, `agent_session_id`, `ktrlr.view`, `ktrlr.mode`, `ktrlr.model`, `ktrlr.effort`, `ktrlr.agent_command` or `conversations` prop and no `slot` on a terminal: each agent is an entry of `agents`. `session.read` and `session.send` answer the address `conversation/<session>/<agent>` for every agent, and `session.open` names the agent in `conversation.terminal` as well as in `agent`.
- Right-click menus on agents, panes, tabs, sessions and chats group their items under headings (Agent, Pane, Tab, Session), and fold rarely used groups into a row that opens under it: an agent's notify modes, the views to split with, and more than three session actions. A code session with several agents has one such row per agent (#10).
- [CLI only] `ktrl hc --session <session>` takes `--agent <name>` and follows the same rule: your own agent, else the session's only agent, else an error that lists the agents. A command that takes no terminal, such as `ls`, needs no name.

#### Fixes

- Sessions and chats on a linked machine with an older ktrl list their agents, and the app's Conversation View, Close agent and Send to agent work on them again. Before, the app named the agent in a way that machine refused.
- Send to session in the Inbox works on a session with several agents: the agent that changed last gets the item.
- Switching an agent that runs in a terminal starts the new agent before it ends the old one. Before, the session could stop in between: the new agent showed as stopped, its handoff message was lost, and the next start opened a second terminal for it. A switch whose new agent can't start leaves the old agent running.
- An agent that a switch opens in a checkout ktrlr made no longer waits on its folder trust question.
- Switching an agent no longer hands over an old conversation. pi and codex don't tell ktrlr when `/new` or `/resume` in their terminal moves them to another conversation, so a switch could carry the one they started on. When a later conversation in the folder belongs to no agent, the switch now stops, names both and says how to pick the right one.
- Starting a stopped session ends an agent terminal that outlived the stop, so an agent never has two.

### Chats

#### Improvements

- A chat's row menu no longer lists its agents' actions. They are on each agent's own pane, tab and sidebar row, and the + starts new ones.

## [0.1.313] - 2026-12-16

### Sessions

#### Features

- Every agent pane and agent row has Switch agent, in code sessions and chats. The switch moves that agent and leaves the session's other agents alone. `session.switch`, `conversation.switch` and `conversation.new` take an `agent`.
- A click on a session row that shows no tab opens the agent that changed last. A session with one agent opens that agent.
- Every agent has one list of actions, and every place that shows it lists them: its pane and tab menus, its sidebar row, its session's or chat's row, the Agents section and the palette. The list is Conversation View or Terminal View, New conversation, Resume past conversation, Switch agent, Interrupt, Close agent and its notify modes. A session or chat with several agents lists each agent's actions under its name. An action that can't act now shows faded with the reason.

#### Fixes

- Right-clicking an agent's row in the sidebar offers its agent's actions, Conversation View included, also when the agent is alone in its tab (#8).
- The x on an agent's row ends only that agent, in a code session and in a chat, in a terminal and in the Conversation View. The session's other agents, shells and panes stay. Before, the x on the first agent stopped its session, and the x on an extra agent in a chat stopped the whole chat.

### Chats

#### Features

- Add agent and Switch agent work in a chat from the app, so a chat can hold claude and pi side by side.

## [0.1.312] - 2026-12-16

### Sessions

#### Improvements

- Every agent of a session is one record, and ktrlr opens, closes, stops, starts, revives and switches an agent through its record. Opening a program again brings back its closed agent under its name and resumes its own conversation, so reopening pi in a session with claude resumes pi's last conversation, never claude's. An agent of that program that runs is never reused: a second claude is `claude-2`. Stopping a session stops every agent that ran, and starting it brings each back in its own view (terminal or Conversation View) on its own conversation. `conversation.close` and `session.switch` work on any agent, not only the first. [Backend only] The session no longer keeps its agent's view, settings, command and its other agents in its props. `session.show` still answers them from the oldest running agent and the others, so today's app, mods and iPhone app work as before.

#### Fixes

- A `ktrl ask` from one agent of a chat no longer shows in another agent's Conversation View. An ask names the agent that put it, and its card, its bell row and its answer belong to that agent only. Closing an agent cancels its own asks and leaves the other agents' asks waiting.
- The session's status follows every agent. A blocked agent in a Conversation View shows on its session, raises a notification that names it, and `session.show` gives each agent its own `status`.
- Closing or exiting an agent ends only that agent. Its record stays, so opening its program again resumes it. A coding session keeps its shells and stays active.

### Chats

#### Improvements

- [UI coming] A chat can hold several agents. Add agent and Switch agent work in a chat, and the workspace's tools, skills and settings apply to each agent the chat starts, rendered for that agent's own program. Reopening pi in a claude chat resumes pi's own last conversation. Try it: `ktrl session open <chat> agent --agent pi`.

#### Fixes

- Starting a stopped chat brings back every agent that ran in it, each on its own conversation. Before, it brought back only the first agent. A chat with claude and pi in Conversation Views returns with both.
- Closing one agent of a chat with several agents leaves the chat and its other agents running. The chat stops when its last agent closes, as a chat with one agent did.

## [0.1.311] - 2026-12-16

### Sessions

#### Improvements

- [CLI only] Every op that acts on an agent takes `agent`, the agent's name in the session (`ktrl session send s-1a2b "hi" --agent pi`). `terminal` still works as its old name on the ops that had it. Without a name an op means the calling agent when it runs in that session, else the session's only agent, else its main agent. Each agent ktrlr starts has `KTRLR_AGENT` and a token of its own, so ktrl tells the daemon which agent of the session calls. `session.open` and `session.create` answer the name of the agent they start.

### Chats

#### Improvements

- The workspace picker in the New Session dialog's Chats segment has a search box, like the repository picker. Type to filter workspaces by name or folder, then use the arrows and Enter.

### Drive

#### Features

- A tagged Drive item in the sidebar's Drive section has Copy path in its menu. It copies the item's absolute path on its machine, so you can hand a document to an agent as context.

## [0.1.310] - 2026-12-16

### Sessions

#### Improvements

- The question card in the Conversation View is a raised panel with a rim and a shadow, so it stands apart from the transcript. Its picked row and the key chip on Next stay visible on the raised fill in light and dark themes.
- [Backend only] A session or chat keeps each of its agents as a record of its own. `session.list` and `session.show` answer them as `agents`, with each agent's name, driver, view, state, conversation id and terminal address. Nothing else reads them yet. Try it: `ktrl session show <session>`.

#### Fixes

- The pull request link copy button in a session clears its copied mark after a moment instead of failing because the plugin shell has no browser timer.
- A Claude or pi agent in a session resumes only a conversation that ran in that session's folder. Before, an agent tab could resume a conversation from another checkout, show its last message and exit. Now it starts a new conversation, and `daemon.log` names the other folder.
- `daemon.log` no longer warns that an agent exited right after a resume when you switch a new agent tab to the Conversation View. A pi tab on a conversation pi has not written yet now logs as a new start, not a reopen.

### Drive

#### Features

- An HTML document on this computer has Open in browser in its More actions menu. It opens the original file in your default browser. For a document on another machine, the item stays faded and names that machine.

### Platforms

#### Improvements

- [Backend only] The daemon detects when its shared state lock stays unavailable for 30 seconds. On macOS it saves a process sample under its profiles folder, so the next all-ops stall leaves thread and lock evidence before the process exits.

## [0.1.309] - 2026-12-15

### Sessions

#### Features

- [CLI only] Define custom agent drivers and named variants. A driver can inherit Claude, Codex or Pi launch options, or run its own executable in a terminal. `ktrl agent check` reports the drivers on a machine, and `ktrl agent render --agent <name>` previews an agent's launch arguments.
- [CLI only] Run an agent inside a sandbox wrapper such as `srt` or a container. Pick it per session with `--wrap`, per repository with a rule, or per agent in `agents.settings`. Terminal agents, Conversation View agents and revived agents all start through the wrapper, and `ktrl agent render --wrap <name>` shows what the sandbox must allow. Try it: `ktrl session create fix-it --path ~/code/api --agent claude --wrap srt`

#### Improvements

- `daemon.log` has one line per agent start, with its session, terminal, agent, conversation and whether it resumed. It warns when an agent exits within 10 seconds of a resume, with the first line of its output, and when a chat's main agent ends while other agents still run in it.
- The agent menus, the new session dialog, the Switch agent menu and the iPhone app list the agents the session's machine has drivers for, including your own drivers, and start them by driver name, so that machine's profile, settings and wrapper apply. Ktrlr ships drivers for Cursor, Gemini, Copilot, OpenCode, Amp, Grok and the other agents the menus listed before. `run` in `programs.json` is gone: that file only sets names and icons now.
- A session remembers which agent its command runs. An agent profile named `claude`, `codex` or `pi` whose command is another binary, such as a nightly build or a script around it, keeps that agent's Conversation View, resume and ktrl wiring.

#### Fixes

- A new agent tab beside a session's agent starts through its agent profile, with ktrl's tools and skills and a conversation id Ktrlr keeps. Before, the tab ran the bare program, so its profile flags were missing and its conversation could not be resumed.
- An agent tab opened in a chat keeps its own agent when you switch it between the terminal and the Conversation View. Before, the switch started the workspace's agent on the tab's conversation, and it exited.

### Chats

#### Features

- A workspace says how much its agent may do, and the machine that runs a chat picks the agent. `agent-workspace.yaml` is now version 7: `permission` is `ask`, `auto` or `full`, or left out for the agent's own setting, and the `command` template is gone. A chat runs the agent you name when you create it, else the machine's default agent, so one workspace works with claude, codex or pi. `agent.extras` gives one agent extra arguments, `agent.requires` limits a workspace to the agents it names, and `agent.sandbox: incompatible` refuses a sandboxed agent. The workspace editor has a Permissions select where the Agent preset and the command box were. Try it: `ktrl session create plan --workspace <workspace> --agent codex`

#### Improvements

- A version 6 workspace still loads. Ktrlr reads the permission level and the extra arguments out of its command each time it loads, and leaves the file as it is, so a machine with an older Ktrlr that reads the same synced file keeps working. An edit through the workspace editor or `workspace.update` saves it as version 7. A command Ktrlr cannot read leaves the file alone, and the workspace lists as broken with the reason.
- A workspace no longer passes `--strict-mcp-config` to Claude, so its MCP servers add to the ones you set up for Claude yourself.
- [Backend only] `workspace.create` and `workspace.update` take `permission` and `agent` and no `command`. `workspace.library` lists `permissions` and `agents` and no presets. `session.create` takes `agent` for a chat.

#### Fixes

- When a chat's main agent ends while an agent tab runs beside it, that tab becomes the chat's main agent, so a message to the chat reaches it. Before, the chat stayed active with no main agent and could not start one.
- A past conversation picked from a chat's history opens as an agent tab beside the chat's agent. Before, the app refused it with "session.open:agent does not apply to it".

- A chat whose agent changed starts that agent on its own conversation. The chat keeps the last conversation of each agent, so a change back to the first agent resumes where it stopped. An agent with no conversation in the chat takes its newest one in the workspace folder that no chat or session holds, else it starts a new one. Before, the new agent got the old agent's conversation id: pi made an empty session under Claude's id and its own conversation was left behind.
- The x on a chat's or session's main agent row closes only that agent while another agent runs in a terminal beside it, and the chat stays active until its last agent exits. Before, the x stopped the whole chat and ended the other agent in the middle of its turn. When the main agent runs in the Conversation View, its x still stops everything, and now asks "Stop every agent?" first.

### Plugins

#### Improvements

- The per-machine command overrides in `plugins.json` are gone, because a workspace has no command any more. At the next start the daemon removes them, backs the file up under `migrations/` in the data folder, and logs each one it dropped. When every override named the same agent and the machine has no default agent, that agent becomes the default.
- The trust prompt for a plugin says when a workspace lets its agent run anything without asking, and lists the arguments a workspace adds to an agent's command.

## [0.1.308] - 2026-12-14

### Sessions

#### Fixes

- The Conversation View's model chip shows the orange Claude mark for Claude, in light and dark themes. Before, it showed Anthropic's mark in gray.

## [0.1.307] - 2026-12-14

### Sessions

#### Features

- An agent can ask several questions in one `ktrl ask`. You get one card that steps through them with Back and Next, and Answer on the last one sends every answer together. This works in the Conversation View and in the strip over the agent's terminal. Before, each ask held one question, so an agent with three questions, such as pi, stacked three cards. The agent sends `questions` to `ask.create` or the `ask_create` tool, or runs `ktrl ask create --input` with the questions as JSON, and reads `answers`, one entry per question. The ktrl-ask skill tells agents to batch their questions. An ask of one question works as before. On the iPhone app an ask of several questions shows its first question and opens the session. Try it: `ktrl ask create --input questions.json`

#### Improvements

- The Conversation View's message box is quieter. The box holds a paperclip, the model and the send button, and the model chip shows Anthropic's mark for Claude. The context ring and the permission mode moved to the line under it, and the workspace and machine names left that line. A mode that skips approvals, such as Bypass permissions, shows a struck shield in the warning colour, not a yellow label. The send button is neutral until there is something to send, and is a stop button while the agent works and the box is empty. The placeholder names the agent and the marks: @ files, / commands, ! shell. A conversation with nothing said shows a short hint.

## [0.1.306] - 2026-12-13

### Machines

#### Features

- Settings > Machines has Pair a phone: a QR code with this computer's ssh user, host name, port and host key, for the experimental iPhone app. Add a device on the phone scans it, or takes the copied link, fills the form and trusts only that host key. The code also holds the computer's Tailscale name when Tailscale runs there, and says nothing of it otherwise. The phone's key still goes into `~/.ssh/authorized_keys` by hand. Try it: `ktrlr do phone.pair`

## [0.1.305] - 2026-12-13

### Sessions

#### Improvements

- The conversation history picker opens at once with a spinner and placeholder rows while the list loads, spins in the search field while a search runs, and says when it couldn't read the conversations, with a Try again button. The list loads faster: the daemon keeps each conversation's title and counts and reads again only the ones that changed, so the second open and every search keystroke skip the files that did not change.

#### Fixes

- Closing the session you are in, its last tab or its last pane shows an empty view instead of another session. A session that ends or is recycled under you, or that another screen closes, does the same. Closing one of several tabs or panes still moves to the one beside it.

## [0.1.304] - 2026-12-13

### Settings

#### Fixes

- A link or command that opens Settings at an anchor alone, such as `app.settings {anchor: "theme"}`, now works while Settings is already open. It used to do nothing until you closed the dialog.

## [0.1.303] - 2026-12-13

### Plugins

#### Improvements

- A plugin's job rows say what starts each job: a schedule's time, such as "Weekdays at 9:00", or a workflow's sources, such as "GitHub every 5m". `ktrl plugin job list` has the same words in `trigger`.

#### Fixes

- A workflow that takes its schedule from a plugin input with no value on a machine shows its problem with a Set input button, which opens the plugin's Inputs section. The problem used to point at What it adds.

### Sessions

#### Improvements

- The conversation history picker groups conversations under Today, Yesterday, This week and Earlier, fits its height to the list, and names the agent and repo at the top. Picking a conversation that is already open switches to its tab, also when a Conversation View runs it, and the arrow keys keep the selected row in sight.
- The history picker lists the past conversations of ACP agents (Gemini, Copilot, OpenCode and other ACP adapters) that can list and load their sessions, and a pick resumes through `session/load`.
- The clocks in the + menu line up.
- `ktrlr do session.open` takes `agent` and `resume`, as `ktrl session open` does.

## [0.1.302] - 2026-12-13

### Sessions

#### Features

- Pick up an old conversation from the + menu: each agent row has a clock that lists that agent's past conversations in this repo, from every checkout on the session's machine, newest first, with search. A pick opens it in a new tab and you keep going. Claude, Codex and pi are listed; a Codex conversation opens beside a Claude session's agent as its own tab.

### CLI

#### Features

- `ktrl conversation history <session> [query] [--agent <program>]` lists an agent's past conversations for a session's repo or a chat's folder, and `ktrl session open <session> agent --agent <program> --resume <id>` continues one, in the terminal or the Conversation View as the agent opens.

## [0.1.301] - 2026-12-13

### Drive

#### Fixes

- The Files tree scrolls smoothly on a large project. It builds only the rows near the scroll and sorts a listing once, not on every frame: a tree of 34,000 files and folders took over a second a frame to scroll and now takes about 3 ms, the same as a small one.

### Sessions

#### Fixes

- codex and pi no longer stop on their folder-trust question in a new copy-on-write checkout, as claude already doesn't. The daemon marks each clone, copy and worktree it makes trusted in codex's `config.toml` and pi's `trust.json` before the agent starts there. A folder you give a session stays your call, and so does a codex folder you set to untrusted.

## [0.1.300] - 2026-12-13

### Sessions

#### Fixes

- A session's claude no longer stops on "Is this a project you trust?" in a new copy-on-write checkout. The daemon marks each clone, copy and worktree it makes trusted for claude before claude starts there. A folder you give a session stays your call.

### Plugins

#### Improvements

- `app.settings` takes an `anchor` on every Settings page and scrolls that block to the top: `needs` and `installed` on Plugins, and each group on the core pages (for example `updates#notes`, `look#theme`). An unknown anchor opens the top of the page. Try it: `ktrlr do app.settings '{"section":"plugins","anchor":"installed"}'`

## [0.1.299] - 2026-12-13

### Plugins

#### Improvements

- Your own plugins' names change from Settings now. New plugin... asks for a title and makes the id from it, and a click on the title of your own plugin's page renames it in place (Enter or a click elsewhere saves, Esc cancels; an empty title goes back to the id).
- In the sidebar, a schedule that is off on its machine fades too, with the reason first in its tooltip, as a workflow does. `workspace.list` schedule rows carry `on`, `new` and `stopped`.

## [0.1.298] - 2026-12-13

### Plugins

#### Improvements

- [UI coming] Your own plugins can have a name to show. `ktrl plugin new <id> --title "Lab notes"` writes it, and `ktrl plugin set_title <id> <title>` changes it in place (an empty title goes back to the id). Only plugins in the machine's own collection take one. Try it: `ktrl plugin set_title lab "Lab notes"`
- The workspace editor switches a schedule with the same switch row as a plugin's page: a switch for the workspace's machine, the cron under the name and why it is off in the tooltip, instead of Run here and Stop here. Its plugin chip opens the plugin's page in Settings. In the sidebar, a workflow that is off on its machine fades, with the reason first in its tooltip.

## [0.1.297] - 2026-12-13

### Plugins

#### Improvements

- Settings shows where a plugin comes from in two words: Folder (a folder you or a collection keep, where edits apply at once) and Git (an installed copy that Update and Version move). Installed groups plugins into a band per folder with Open folder, a Git band with Check for updates and Update all, and Built-in. A plugin page's chip and its Version and source section use the same words. The CLI, files and ops still say `mine`, `collection` and `installed`.
- A plugin's page in Settings has one header line: title, id, origin, version, the machine picker and its switch. The On this machine card is gone. A plugin that didn't load shows its switch faded, "Not loaded: fix the problem first". Each problem is one row with a status dot and the button that fixes it: Open plugin.yaml opens the file on its machine, Pick inbox and Set input go to their section. Jobs come first, one row per job with a switch for the picked machine. Plugin problems from `plugin list` carry `file`, the file to edit on that machine, for a broken plugin.yaml or collection index.

## [0.1.296] - 2026-12-13

### Plugins

#### Features

- Add plugin... opens one dialog for every way in: pick the machine, paste a git URL, `github.com/<owner>/<repo>` or a folder, and Read. The next step lists the source's plugins with a switch each and what each adds, then installs them in one click: Install N, or Trust and install N when the machine doesn't trust the source yet. A folder can be followed as a collection instead of copied. Review... on a source that waits for trust opens the same step. It replaces the Browse sources page and the Add collection form. `ktrl plugin install --trust` (`plugin.install {trust: true}`) trusts the source and installs in one call, and `plugin source list` rows say who trusted each source (`trusted_by`).

## [0.1.295] - 2026-12-13

### Plugins

#### Improvements

- Settings > Plugins is one page. A header holds the machine picker (with more than one machine) and Add plugin.... Needs you lists one line per item with one button (Open, Review... or Show) and goes away when nothing waits. Installed is one list with a switch for the picked machine and a gear to each plugin's page, and a plugin that machine lacks stays in the list, faded. The cross-plugin jobs view and the Sources block are gone: a job's switch is on its plugin's page, and Add collection... is on Browse sources. Machines that don't answer show in a fixed strip at the bottom of the page, the error on hover. The nav lists every installed plugin, faded when it is off on the picked machine.

## [0.1.294] - 2026-12-12

### Plugins

#### Improvements

- Plugin settings use plain words. A new job reads "New workflow in Triage: off until you turn it on", with the reason in its tooltip. A job that is off reads "Off on this computer" or "Off everywhere", and "Runs on no linked machine" only shows when no machine that has it answers. Inputs show their title, description and value, with the type and env var in the tooltip. Inbox and Drive keys show their names, and What it adds shows each workspace's and workflow's name before its id. `plugin_job.list` rows carry `new_reason`, `plugin.pieces` rows a `title`, and `plugin_binding.list` rows the inbox key's `title`.

## [0.1.293] - 2026-12-12

### CLI

#### Features

- [CLI only] `ktrl core stdio` relays stdin and stdout to this machine's herdr-core in ktrlr's core session, so a client that reaches the machine over ssh, such as the experimental iPhone app, can show its terminals. Try it: `ktrl core stdio`

## [0.1.292] - 2026-12-12

### Sessions

#### Improvements

- Ship settings now cover only the pull request watch: failing checks, new reviews, conflicts and agent rounds. The `open` and `draft` settings are gone, along with the "Ready to open a pull request" notification. Open pull request is always in the branch popup, faded until the branch is pushed, and its dialog opens a draft unless you turn the switch off. `ktrl pr open` opens a draft unless `--draft false`. A `daemon.json`, rule or session that still sets `open` or `draft` loads, and the daemon logs one warning.

### Chats

#### Improvements

- A codex agent in Conversation View keeps running when the daemon restarts too. A turn in flight finishes in the view, and a message sent after the restart goes to the same codex.
- ACP agents in Conversation View (gemini, copilot, opencode) keep running when the daemon restarts as well. The session they opened stays open, a turn in flight finishes in the view, and the next message goes to the same process.
- A claude or pi agent that has run in Conversation View for a long time comes back faster after a daemon restart: the daemon reads its earlier turns from the agent's own history instead of replaying everything the agent printed.

#### Fixes

- After a daemon restart, a tool call you already approved in Conversation View no longer shows as waiting for approval again.
- A `!command` you ran in Conversation View still shows, in its place, after the daemon restarts.
- A daemon that stops in the middle of sending a long message to a Conversation View agent no longer garbles the next message the agent gets.

## [0.1.291] - 2026-12-12

### Sessions

#### Improvements

- The Ship settings dialog is wider, up to 820 px like the Settings page column and never wider than the window, so each description fits on a line or two beside its control.

### Chats

#### Improvements

- A pi agent in Conversation View keeps running when the daemon restarts, as a claude agent does. A run in flight finishes, and the view shows each message and tool call once. On macOS and Linux only; codex and ACP agents still end with the daemon.

## [0.1.290] - 2026-12-12

### Sessions

#### Improvements

- The Ship settings dialog looks like Settings: each row has its title and description on the left and a compact dropdown, switch or stepper on the right, and Use defaults and Done sit at the bottom right at the usual button size.

#### Fixes

- The pi agent mark is the same size as the claude, codex and opencode marks beside it. Before, it filled its whole box and looked larger.

## [0.1.289] - 2026-12-12

### Sessions

#### Improvements

- Ship settings no longer open pull requests on their own: the `auto` choice for `open` is gone, so `open` is `off` or `ask` and you open the pull request from the branch popup. A `daemon.json`, setup rule or session that still says `auto` reads as `off`, with a warning in the daemon log. The pull request watch (`watch.checks`, `watch.reviews`, `watch.conflicts`, `max_fix_rounds`) is unchanged.

## [0.1.288] - 2026-12-12

### Chats

#### Fixes

- The Terminal View button in the Conversation View's header switches the pane back to the agent's terminal again. Before, it failed with "conversation.switch: unknown argument(s): send".

## [0.1.287] - 2026-12-12

### Sessions

#### Features

- A session's menu has Ship settings..., a dialog that shows how ktrlr opens and watches its pull request and changes it for that session, with Use defaults to go back to `daemon.json` and your setup rules.
- With `open` set to `auto` in the ship settings, ktrlr asks the session's agent for a pull request title and description once its branch is pushed, and opens the pull request as soon as the draft arrives, as a draft unless `draft` is false. With `ask`, you get one "Ready to open a pull request" notification instead. Try it: `ktrl session ship <session> --open ask`
- ktrlr watches a session's open pull request when its ship settings ask for it. When the checks turn failing or fail again after a push, a new review arrives or it conflicts with its base, ktrlr notifies you, tells the session's agent to fix it (up to `max_fix_rounds` times per pull request), or catches the branch up, as `watch.checks`, `watch.reviews` and `watch.conflicts` say. Everything stays off until you turn it on. Try it: `ktrl session ship <session> --checks notify`
- With `open` set to `ask` or `auto` in the ship settings, the branch popup offers Open pull request once the branch is pushed, faded with the reason until then. It opens a dialog with the title and description your agent drafted, an Ask agent to draft link, and a draft switch. With a pull request open, the row names it and opens it in the browser.

### Chats

#### Improvements

- The workspace editor reads as the workspace's settings page. Its tab is "<name> settings", and its header shows Chats › name › Settings, the plugin, a short folder path with a copy button, "Unsaved changes" with Discard, and Save. A Chats section opens the workspace's chats or starts a new one. The command folds behind "Customise command" in a monospace editor. MCP servers and skill packages group by plugin, show how many are on, and narrow with a filter. Delete workspace moves to its own section at the bottom.
- Workspace schedules are a list: each row has the name, when it runs in words ("Weekdays at 9:00"), the next time, the last run and an on switch. A click opens it in place with a time picker (hourly, daily, weekdays, weekly, monthly or a custom cron), the next three times from the workspace's machine, problems next to their field, "If it was due while this computer was off" in words, and the ID made from the name under Advanced. `ktrl schedule preview --cron <expr>` checks a cron the same way.

## [0.1.286] - 2026-12-12

### Chats

#### Features

- OpenCode, Gemini, Copilot and pi ask you their questions on the Conversation View's question card, as Claude and Codex do. An ACP agent's form question and a pi extension's select, confirm or text prompt wait for your answer there, and the answer goes back to the agent; before, ktrlr declined them at once.

### Sessions

#### Features

- [CLI only] `ktrl pr open` opens the GitHub pull request of a session's pushed branch through gh on its machine, as a draft unless the ship settings say otherwise. `ktrl pr draft` lets the session's agent hand over the title and body for you to read first. Try it: `ktrl pr draft <session> --title "..." --body "..."`, then `ktrl pr open <session>`
- On a Mac, new sessions of a large repo can start in seconds: turn on copy-on-write for full clones, worktrees or both in the repo's Checkout settings... (right-click its group in the Sessions section), `daemon.json` or `ktrl repo checkout set`. ktrlr fetches a cache of the repo and copies it with APFS, so a kubernetes full clone took 3 seconds instead of 52. Both are off by default.

#### Improvements

- pi shows with its new colourful block mark everywhere ktrlr draws an agent's icon: session rows, tabs, the new session menu and the agent pickers.

## [0.1.285] - 2026-12-12

### Chats

#### Fixes

- The Conversation View's jump-to-latest button shows again in a long conversation. Scroll up more than a screen and the round arrow button appears over the bottom of the transcript, with a dot when new output arrived; a click, End or Cmd+Down jumps back and follows new output again. It never showed in a long chat, because the view could not tell how far from the end it was. Agents can scroll the transcript with `ktrlr do conversation.scroll`.

## [0.1.284] - 2026-12-12

### Sessions

#### Features

- [CLI only] Ship settings say whether ktrlr opens a session's pull request and what it does when the pull request's checks fail, it gets review comments or it conflicts with its base. Set them for a machine with `ship` in daemon.json, per repo with a rule's `ship`, and per session with `ktrl session ship`. Everything is off until you turn it on. Try it: `ktrl session ship <session>`

## [0.1.283] - 2026-12-12

### Sessions

#### Improvements

- Asking the person is its own agent skill, `ktrl-ask`, described by when to use it: when the agent needs you to decide before it goes on (a design choice, an approval, a missing fact). It is no longer buried in `ktrl-sessions`, and `ktrl mcp --tools ask` picks the ask tools alone.

### Chats

#### Features

- The Conversation View lists the shells Claude runs in the background, such as a preview server. A "1 shell running" chip under the reply box shows each shell's command, state, last output lines and the addresses it printed, with Stop and Dismiss.

#### Fixes

- The subagents chip under the Conversation View's reply box no longer counts every subagent the chat ever ran ("24 subagents"). It counts the running ones, and the ones that ended since your last message or `/clear`. With none, the chip goes.

## [0.1.282] - 2026-12-12

### Sessions

#### Features

- Every agent ktrlr starts has `KTRLR_VIEW`: `conversation` in the Conversation View, `terminal` in a session's terminal. Your own hooks, such as a claude SessionStart hook, can use it to add context for one view only.

#### Improvements

- A diff's Overview no longer holds up the app on a slow or large repository while it works out how far a review description is behind. It shows the description at once and fills in the count when git answers.

### Chats

#### Features

- [CLI only] `ktrl conversation task_output` reads the last lines and web addresses of a Claude background task, also after it or the agent ended, and `ktrl conversation task_stop` stops one. Try it: `ktrl conversation task_output <session> <call>`, with the id of the call that started the task

#### Fixes

- A background shell or Monitor call that a Claude agent starts no longer keeps its turn spinning in the Conversation View. The call ends when Claude answers it and carries the background task's id, status, exit code and output file.

## [0.1.281] - 2026-12-12

### Sessions

#### Features

- A branch description on a diff's Overview says when it is out of date: "Written for 7a42892, 3 commits behind", or that the branch no longer has that commit. Clear removes it, and agents can clear it with `ktrl review clear_description`.

#### Fixes

- A diff's Overview shows only the description a review wrote on the branch the session is on now. A session that switched branches kept showing the old branch's description.

## [0.1.280] - 2026-12-12

### Notifications

#### Improvements

- The notifications guide on ktrlr.app shows how to push toasts to your phone with ntfy: a copy of the toast mod with one `curl` call, the topic URL in a file, and a self-hosted ntfy server on a tailnet. It sends only while the app runs.

### Drive

#### Features

- Agents can move the cursor of an open CSV or TSV table, sort it and filter it with `ktrlr do drive.table_show`.

#### Improvements

- A CSV or TSV table scrolls and moves by whole rows and columns: the top row and the first column shown never show cut in half, with a trackpad, a wheel, the scrollbar or the keys.
- Sorting a large CSV or TSV table is faster and uses less memory: 10 million rows sort by a number column in about 1.6 seconds, down from 4.2. A sort or filter asked for again while it builds no longer stays on "Sorting..." for ever.

#### Fixes

- The full-cell view of a CSV or TSV table closes on Esc, an arrow key, a scroll, or a click on another cell or anywhere outside it. It shows the row number from the file, also in a sorted view, and a double-click opens it only for a cell that does not show whole.
- A quote inside a CSV field, such as an inch mark in `12" ruler`, no longer joins the rows after it into one.
- A CSV file emptied while it opens no longer stops every other table from loading.
- A sorted or filtered table no longer drops rows when its file changes while you look at it, and it no longer asks the machine for pages without a pause while the machine rebuilds a view.
- A table whose file fails to read says so, where it kept showing "Reading..." for ever.

## [0.1.279] - 2026-12-12

### Drive

#### Features

- A CSV or TSV file in Drive opens as a table instead of plain text. Files of any size open at once and scroll smoothly in both directions: the machine that holds the file reads only the rows on screen and counts the rest in the background. The table has a sticky header, row numbers, columns sized from the file that you can drag wider, sort by a header click, a filter field, cell selection with Cmd+C to copy as tab-separated text, Enter to see a long cell in full, and a Text switch back to the raw file. Quoted fields with commas or line breaks, tab and semicolon files, and UTF-8 with a BOM all read correctly. `ktrl drive table` reads the same windows from the CLI.

### CLI

#### Improvements

- `ktrl mcp` lists two more tools beside the selected ops: `op_search` finds any ktrl op from a few words or its name and returns its input schema, and `op_call` calls any op by name with the same result and errors as a listed tool. An agent served a short tool list can reach every op.
- `ktrl mcp` without `--tools` now lists a default set of 15 ops for session agents (tasks, sessions, asking the person, memory recall, `drive_show`) plus `op_search` and `op_call`: about 6.5k tokens of tool definitions, down from about 76k for every op. `--tools all` lists every op, and `--tools default,<toolset>` adds a toolset. Claude Code keeps `ask_create`, `ask_wait` and `op_search` loaded.

## [0.1.278] - 2026-12-12

### CLI

#### Improvements

- `ktrl mcp` no longer sends an output schema with each tool. They made up about 213k tokens of every tools list and agents do not need them to pick a tool. Tool calls still return structured results, and `api/ktrl-ops.json` keeps every op's output shape.

## [0.1.277] - 2026-12-12

### Drive

#### Features

- [UI coming] The daemon reads CSV and TSV files in Drive of any size, in place, a window of rows and columns at a time, on the machine that holds the file. It finds the delimiter, the header and the column widths, counts the rows in the background, and can sort and filter. Before, a CSV over 2 MiB could not be read. The table view that uses it comes next. Try it: `ktrl drive table <project> <path>`

## [0.1.276] - 2026-12-12

### Drive

#### Fixes

- Comment highlights on an HTML document stay on their text when a box inside the page scrolls, such as a wide table that scrolls on its own. Before, the highlight stayed where the text was when the page loaded and floated over other rows. A highlight is also cut to the box it scrolls in, and hides when a sticky table header or column covers its text.

## [0.1.275] - 2026-12-12

### Chats

#### Fixes

- After a restart, a Conversation View chat whose agent kept running shows its whole history down to the newest turn. Before, a long chat could stop partway, at the turn the daemon had reached when the window first read it, with nothing after.
- An image you attached to a message still shows after a restart, where it said "Image not available".

## [0.1.274] - 2026-12-11

### Sessions

#### Improvements

- The Post to GitHub dialog works from the keyboard: Tab moves through the comments, the verdict and the summary, Space ticks a comment, and Left and Right pick the verdict. The repository name now sits after the dialog's title.

## [0.1.273] - 2026-12-11

### Sessions

#### Features

- The Diff pane's Send menu has **Post to GitHub PR #n**, and `ktrl review publish <session>` does the same from the CLI: it posts your draft diff comments to the GitHub pull request of the session's branch as one review. The dialog lists your comments ticked and the agent's unticked, and takes the verdict and a summary. Comments on rows the pull request shows go inline, file comments become file threads, and comments that do not fit its diff go in the summary. `--event` picks comment, approve, request-changes or pending, `--comment <id>` picks comments (an agent's comment goes only when named), and `--dry-run` prints the requests without posting. A comment already posted to the pull request is never sent twice.

## [0.1.272] - 2026-12-11

### Sessions

#### Fixes

- You can select text in the diff view and copy it with Cmd-C (Ctrl-C off macOS). Copy takes only the code, without line numbers or +/- marks. Line comments still start from the line numbers.

### Chats

#### Fixes

- After a restart, a Conversation View chat whose agent kept running shows each turn at the time it happened. Before, every reply took the time of the restart, so turns read as hours long and your messages looked out of place. A subagent's prompt no longer shows as a message you sent.

### Plugins

#### Fixes

- A plugin source that waits for trust in Settings > All plugins now says what each plugin adds in short counted lines ("2 workspaces: foreman, setup."), and gives one warning line for each thing that matters for trust: an agent that runs without asking, a job that starts on its own, a workflow that runs commands, a command put on PATH. Each workspace's launch command, with placeholders in place of its template, waits under **Details**. The source shows as host/owner/repo. `plugin.install` and `plugin_source.list` return the same words as `adds.summary`. Before, the card printed every raw launch template in one paragraph.

## [0.1.271] - 2026-12-11

### Plugins

#### Features

- Paste a git URL (https or ssh, any host) in **Settings > All plugins > Browse sources** to install the plugin in it, optionally at a branch, tag or commit. A repo that is one plugin, with no `ktrlr-plugins.yaml`, now installs too. Each plugin lists what it adds before you install it, and a source the machine does not trust asks first. `ktrl plugin install <git URL> [--ref <ref>]` and `ktrl plugin catalog <source> --ref <ref>` do the same from the shell. Update and remove use the URL and ref the install recorded.

## [0.1.270] - 2026-12-11

### Plugins

#### Improvements

- A plugin install takes a plain git URL (https, ssh or `host/owner/repo`, with an optional `#ref`), and a repo that holds one plugin with no `ktrlr-plugins.yaml` index now installs as a collection of one. Before, such a repo was refused as "not a plugin collection". Try it: `ktrl plugin install https://github.com/<owner>/<repo>`

## [0.1.269] - 2026-12-11

### Chats

#### Features

- In the Conversation View, Up in the Reply box brings back the messages you sent in that conversation, newest first, and Down goes forward again until you are back at what you were typing. The arrows recall only from the first or last line, so they still move the cursor in a longer message, and an open command or file list keeps them.

## [0.1.268] - 2026-12-11

### Chats

#### Fixes

- When a Conversation View agent stops in the middle of a turn (a restart, a lost core, a crash or a stop), the turn now ends. Its unfinished tool calls show as ended instead of spinning, an empty call row with no command goes away, and the transcript says the turn was interrupted. Before, the turn could keep spinning after the restart.

## [0.1.267] - 2026-12-11

### Workflows

#### Features

- In a workflow tab, click a node or a wire and press Delete or Backspace, or right-click it and pick **Remove**, to take it out of the workflow. A node goes with its wires, and Cmd-Z (Ctrl-Z off macOS) brings either back. A toast says when another node's settings still name the removed node.

## [0.1.266] - 2026-12-11

### Sessions

#### Improvements

- A new review from the same agent replaces the open comments of its earlier review, so Send carries only the latest round. The replaced comments stay readable under Earlier rounds on the diff pane's Overview, and `ktrl review list --status superseded` lists them. A comment you drafted a reply to stays open.

### Workflows

#### Features

- A `task` workflow node files a task for each new item, for agents to pick up: its title, description, repo and assignee session are templates over the item, and it can go under an epic with tags. It shows in the node palette as **Create task**.

## [0.1.265] - 2026-12-11

### Chats

#### Fixes

- After a ktrlr update or another restart of the ktrl daemon, your new messages in a Conversation View chat show again. Before, a message could take the place of one you sent before the restart and not show at all.
- A Conversation View chat you cleared with `/clear` comes back on the conversation it went on in after the clear. Before, a restart or a stop and start could bring it back on a conversation claude never wrote.

### Workflows

#### Features

- In a workflow tab, drag from a node's output port onto another node to wire them. The wire follows the pointer and snaps to the input it lands on. Cmd-Z (Ctrl-Z off macOS) takes the wire back, as it does for a node added from the palette.

## [0.1.264] - 2026-12-11

### Workflows

#### Features

- `ktrl workflow change` adds, removes, wires and moves a workflow's nodes in one write, with the same checks as `ktrl workflow put`. A new node gets a free id and fields that pass the checks. The file is written again from its graph: keys keep a fixed order, scripts and other text over several lines stay `|` blocks, and comments are dropped. `ktrl workflow node_types` lists the node types a machine runs. The workflow view's node palette uses both.
- A workflow tab has a **Nodes** palette on the left: the node types of the workflow's machine in groups, with a filter. Drag a type onto the graph, or double-click it, to add that node to the workflow file. Cmd-Z (Ctrl-Z off macOS) takes the last added node back. The palette's right edge resizes it, and the header's palette button hides it.

## [0.1.263] - 2026-12-11

### Workflows

#### Improvements

- Workflow nodes are cards: an icon for the node's type, its id, its main settings on one line (a query and its interval, a command, a schedule, an inbox), and a run line. After **Preview**, each node shows a mark and a line for how its run went: done with its counts, failed with the error, or skipped when nothing reached it. Wires that carried messages turn green. A node with several outputs labels each one. The graph fits the view again when the panel folds or the window resizes, until you pan or zoom. `ktrlr do workflow.preview` runs Preview from a script or an agent.

## [0.1.262] - 2026-12-11

### Sessions

#### Features

- Conversation View agents start again when the ktrl daemon starts after a computer restart, with no click on them. Before, they started only when you opened them.

### Chats

#### Fixes

- In the conversation view, an agent reply's **Copy** and **Plain text** buttons sit on their own row under the reply and no longer cover its first line. The row shows when you hover the reply or Tab to one of its buttons, and nothing moves when it shows.

## [0.1.261] - 2026-12-11

### Sessions

#### Features

- Agents come back when herdr-core loses their terminals: after a crash, a stop of herdr-core or a computer restart. Each agent that ran starts again in its tab, in a session or a chat, on the conversation the tab had, also after `/clear` or `/resume`. An agent you exited comes back as a shell, and a stopped session stays stopped. Windows is not covered yet.

### Settings

#### Fixes

- Settings > Look no longer offers **Session marks** and **Helpers** on the Code page, where they changed nothing: Code has no sessions list that draws marks, and its Agents section never shows helpers. The `main` layout keeps both. A value saved for them under Code is ignored.

## [0.1.260] - 2026-12-11

### Sessions

#### Improvements

- The x on a session's agent row in the sidebar stops the session, in a terminal or the Conversation View. Before, it closed only the view, and the agent kept running with its row in place. While the agent is working or waiting on you, the row asks "Stop the agent?" first. A stopped code session in the Conversation View opens its conversation read-only, as a stopped chat does.

#### Fixes

- A Claude terminal now follows `/resume` to another conversation as it follows `/clear`, so Start continues the conversation the terminal moved to. Before, only `/clear` was seen, and a session could keep an old conversation's id.

### Chats

#### Fixes

- In the conversation view, Enter on a slash command in the command list now sends it, as the agent's terminal does: `/cle` and Enter runs `/clear`. Tab completes the command and leaves the cursor after a space for its arguments, and Esc closes the list.

### Machines

#### Fixes

- When ssh refuses a machine's key because the ssh agent it uses does not answer, such as a locked or restarting 1Password, the machine's link error now says so and names the agent's socket, instead of only "no such identity" and "Permission denied".
- A port forward opened for a session closes when that session stops, recycles or is deleted, so it no longer holds the port here after the session is gone. A link click in a session's terminal and the machine menu's **Listening** list forward for that session, and `ktrl port forward --session` names one. A forward opened by hand stays until you close it.
- A daemon that starts after one that crashed or was killed ends the port forward ssh the old one left running, so its local port is free again.

## [0.1.259] - 2026-12-11

### Settings

#### Fixes

- Settings > Look keeps up with changes on a slow computer. It read every theme file again on each redraw, and with the new shipped themes a redraw could run out of time and keep showing the old page.

## [0.1.258] - 2026-12-11

### Cloud

#### Improvements

- Ktrlr Cloud calls from the daemon, the Cloud server's mail relay connection, and mods' `fetch` and `WebSocket` offer post-quantum key exchange (hybrid X25519MLKEM768) first, and fall back to X25519 for a server that does not support it.

#### Fixes

- The Cloud server closes a connection whose request headers do not arrive within 30 seconds, and answers 408 to a request whose body and answer take longer than 60 seconds. Live comment streams stay open. Set both in `cloud.json` under `timeouts`.

## [0.1.257] - 2026-12-11

### Machines

#### Features

- The machine menu also lists the ports a session's process listens on in each connected machine, under **Listening**. Pick one to forward it and open it, for a dev server that prints no link (`ktrl port listening`).

## [0.1.256] - 2026-12-11

### Sessions

#### Fixes

- A claude terminal whose program name has capitals, such as `/Applications/Claude`, now gets the session hook, so a `/clear` in it moves the session to the new conversation as it does for `claude`.

### Drive

#### Features

- Drag a Drive row out to Finder or another app to copy it there. A document on another machine comes over as a copy.

## [0.1.255] - 2026-12-11

### Cloud

#### Fixes

- `ktrl cloud login` and `cloud.url` refuse an address with a user part before the host, such as `http://127.0.0.1:80@example.com`, which passed as this computer and would have sent the token in plain http.

### Chats

#### Fixes

- On Windows, a `!` shell command in a chat keeps its quotes, and it runs with your PowerShell profile like the rest of the session.
- A file sent to a chat on another machine is no longer refused when the two machines run different systems, such as a Windows computer sending `C:\shots\a.png` to a chat on a Mac, or the reverse.

### Drive

#### Features

- A document's menu has **Open in editor**. Zed and VS Code open a document on another machine through their ssh remote mode, and the terminal editor opens it in a new space there (`ktrlr do file.edit {file, machine}`).

#### Improvements

- An item of a project on another machine offers **Open in terminal** where **Reveal in Finder** sat faded: a terminal on that machine, in the item's folder.

## [0.1.254] - 2026-12-11

### Machines

#### Features

- Drop files on a session or chat row in the sidebar to send them to it: the session opens, and its conversation composer or terminal takes them as if you dropped them there, on its own machine.

## [0.1.253] - 2026-12-11

### Chats

#### Fixes

- In Conversation View, a Stop hook that wakes a claude agent (an `asyncRewake` hook that exits 2) shows as one quiet "Woken: ..." row that opens to the hook's text, not as hook feedback that reads like an error.

### Machines

#### Features

- A `localhost` link in a conversation, a Drive document or a diff from another machine opens that machine's port, forwarded here first, as a terminal link already did.
- The machine menu in the page bar lists your forwarded ports under **Forwarded ports**. Pick one to stop forwarding it.

### Chats

#### Improvements

- The conversation composer takes folders and files up to 1 GiB, not only files up to 8 MiB. A folder goes to the session's machine as a whole and a large file in parts, so a chat on another machine gets them there (`ktrl conversation attach --append`, `--unpack`).

## [0.1.252] - 2026-12-11

### Chats

#### Improvements

- Opening a stopped chat no longer starts it. A click in the sidebar or its ended list, the palette, a notification or `nav.go` shows the conversation read-only. Send a message or click **Start** to start it again (`ktrl conversation send --start`).

#### Fixes

- A stopped chat in Conversation View stays stopped when the daemon restarts on an update. Stop ends the chat's claude agent even when no terminal runs it, and a claude agent still running for a stopped chat ends at the next restart instead of being taken over.

### Settings

#### Features

- Ktrlr ships 13 more themes from Neovim and the terminal: Gruvbox (dark and light), Catppuccin (Mocha and Latte), Tokyo Night (night and day), Dracula, Nord, Rose Pine (main and dawn), Kanagawa and Solarized (dark and light). Pick them in **Settings > Look**. Code in Drive, diffs and conversations takes each theme's Neovim colours.

#### Improvements

- Atom One Dark's comments are a step brighter, so they read on a code block.

#### Fixes

- In **Settings > Look**, a long theme name (Catppuccin Mocha, Rose Pine Dawn, Tokyo Night Day) wraps to a second line instead of being cut off.

## [0.1.251] - 2026-12-11

### Sessions

#### Features

- The diff can stop wrapping long lines (Alt+Z, or the wrap button in the toolbar) and scroll sideways instead. The choice holds for every diff.

### Tasks

#### Improvements

- Drag a Tasks table header's edge to resize its column; the width is kept.

### Machines

#### Improvements

- With the window scoped to one machine, the page bar's machine picker stays a small icon button with its icon in yellow, instead of a wide pill with the machine's name. Hover it to see the machine.

## [0.1.250] - 2026-12-11

### Sessions

#### Features

- Conversation View shows how much of the agent's context window the conversation uses, as a small ring and a percent beside the send button. Hover it for the tokens. It works for claude, codex and pi, and shows once the agent reports its usage.

#### Improvements

- In Conversation View, claude's default model names the model it runs: **Default (Opus 5.5)** instead of **Default (recommended)**, on the model chip and in its menu.

## [0.1.249] - 2026-12-11

### Tasks

#### Features

- The Tasks list is a table with ID, Title, Status, Tags, Parent, Session and Updated columns. Click a header to sort by it, again to reverse, and a third time to go back to the work order. Tasks stay under their parents, and a tab keeps its sort. A narrow list drops the less useful columns first.

#### Improvements

- Board columns size to their cards: a title reads in two or three lines instead of six or more. An empty column shrinks to its header and still takes a drop.
- A board card shows its status and title first, then one line with the id, epic progress, Blocked, the parent and the session. Hover a cut-off parent or session to see its full name.
- Rows and cards name their machine only when the tasks shown come from more than one machine.

### Sessions

#### Features

- Agent reviews can give the branch a description (`ktrl review put` `description`), with Mermaid diagrams of the change before and after. The diff's Overview shows the newest one above the commits.

#### Improvements

- The diff's Overview shows agent comments as threads, as GitHub does: the file, "Comment on lines +5 to +7", the code they are about, the comment, the replies, a Reply box and Resolve. A resolved thread folds to one line.
- The Overview lists commits in their own Commits section, one row each, that folds. A click on a row shows the commit's message.
- A diff with a description, a review or comments opens on its Overview.
- Hidden lines between hunks open 20 at a time from either side, or all at once.
- The Overview's facts column has clear Comparison, Reviews and Your comments headings, and moves above the page's text in a narrow pane.

#### Fixes

- A file's header in the diff shows its comment, Viewed and ⋮ buttons all the time, the same set as the header that stays at the top while you scroll. They used to show only on hover there.
- Code in the diff, in review threads and in Drive's code viewer takes the new theme's colors when the theme or the system appearance changes. It used to keep the old theme's colors, so names and punctuation turned near-black on a dark theme or near-white on a light one.

## [0.1.248] - 2026-12-11

### Sessions

#### Improvements

- A claude agent in Conversation View keeps running when the daemon restarts, as it does on every update. A turn in flight finishes, and the view shows all of it once the daemon is back. On macOS and Linux only; codex, pi and ACP agents still end with the daemon.

### Notifications

#### Improvements

- Toasts show as a flat list in the bottom-right corner, newest on top, instead of a deck of cards tucked behind each other, so up to three are readable at once. A toast fades in and out, and the ones above a closed toast slide down into its place instead of jumping. While the pointer is on the list nothing moves under it.

#### Fixes

- Clicking a toast or bell row about an agent that has since ended (a stopped session, an ended chat) opens its session instead of failing with "Couldn't do that -- no terminal".

## [0.1.247] - 2026-12-11

### Chats

#### Fixes

- An ended chat leaves the Chats list at once and goes under its workspace's folded "N ended" row, instead of staying listed for a week. A stopped chat or session no longer shows a stale agent row for its open conversation.

### Machines

#### Improvements

- The machine picker sits at the far right of the page bar. With All machines it is an icon alone; with one machine picked it shows the machine's name on an accent tint, so a scoped window stands out.

### Drive

#### Features

- Open in terminal in a Drive folder's menu, or the Files heading's, starts a space in that folder on the project's machine.
- Cmd+Delete in the Drive tree (Delete off macOS) deletes the row under the cursor, after the same confirm as the menu's Delete.
- Copy relative path in a Drive row's menu copies the path inside the project, like `plans/a.md`. Agents use `drive.copy_path {"relative": true}`.
- Opening a Drive document from Recent, search, a link or `ktrl drive show` opens the folders above it in the Files tree and scrolls to its row.
- The Files tree folds all at once: Collapse all, Expand all and Collapse to open document in the Files heading's menu, and Cmd+Left and Cmd+Right in the tree (Ctrl off macOS). Show in tree in More actions, or Cmd+Alt+L, opens the folders above the open document and puts the tree's cursor on it. Agents use `drive.collapse_all`, `drive.expand_all` and `drive.locate`.

#### Fixes

- Edit tags in a Drive pane's menus opens the tags dialog again. It failed with an unknown pane argument.

## [0.1.246] - 2026-12-11

### Machines

#### Improvements

- With one machine picked, other machines' notifications toast only when they need you or report an error, and the bell counts only their needs-you rows. The palette lists other machines' places under "Other machines" when nothing on the picked machine matches. Going to something on another machine switches back to All machines.

## [0.1.245] - 2026-12-11

### Sessions

#### Improvements

- After `/clear` in a claude terminal, Start, reopen and the switch to Conversation View continue the new conversation. They used to go back to the cleared one.

#### Fixes

- Back and forward now cross page tabs, so back after a jump to another tab returns to the tab you left.
- A Drive link or session view that is already open shows in the page tab that lists its session.

### Machines

#### Improvements

- The machine picker moved from the foot of the Code sidebar to the page bar, so it shows on every page. A remote machine shows a dot for its link, and the menu says when a machine is offline or needs a login. Cmd+Shift+M (Ctrl+Shift+M) opens it, and Cmd+Ctrl+M (Ctrl+Alt+M) switches between All machines and the last machine picked.
- With one machine picked, the Tasks and Runs pages list only that machine's tasks and runs, and Drive's project picker lists only its projects. A project on another machine gives way to the first one on the picked machine.
- With one machine picked, new sessions, chats, tasks, workflows, inboxes, folders and schedules start on that machine. Each create dialog still lets you pick another one.

## [0.1.244] - 2026-12-11

### Sessions

#### Improvements

- An agent's tab tooltip names its conversation: the first message and when it was last used, or "New conversation".

#### Fixes

- The palette, toasts and the bell now show a session or agent in the page tab that lists it. Before, they changed only the shown tab, so a Chats tab could show a code session and a tag's tab was never picked.
- The palette lists sessions and chats with no tab open in this window, and a bell row for one opens it instead of failing with "no such session".
- A session chip in Tasks or Inbox, a memory's session link in Drive and an Agents row now show the session in the page tab that lists it. From the Tasks page a chip used to do nothing visible.
- A new or started session made from a Chats or a tag's tab shows in a tab that lists it, not in the one that hides it.
- Reopening a closed page tab shows what it showed when it closed, not its first sidebar item.

## [0.1.243] - 2026-12-11

### Sessions

#### Features

- [UI coming] `nav.go` shows a session, chat, agent, tab or pane in the page tab that lists it: the tab that showed it last, else the narrowest filter that lists it, else a new Code tab. The palette, notifications and the bell move to it next.

#### Fixes

- A page tab no longer keeps a session its filter hides, such as a code session picked while a Chats tab showed.

### Machines

#### Improvements

- With one machine picked, the sidebar drops its machine labels, since every row is on that machine, and Inbox and Workflows list only that machine. When the picked machine does not answer, a strip under Sessions and Chats says "Couldn't connect to <machine>", with the error on hover, even when the list is empty.

## [0.1.242] - 2026-12-11

### Sessions

#### Features

- New conversation in an agent pane's right-click menu starts that agent on a new conversation in the same tab, in its terminal or in Conversation View (`ktrl conversation new <session>`). The old conversation stays saved.

### Machines

#### Improvements

- The machine picker sets one machine scope for the whole window: every page tab lists only the picked machine's sessions, chats and terminals, and the choice stays across restarts. It used to set only the shown Code tab's filter, so switching tabs changed the machine. A tab's own `machine:` filter still narrows inside it. `page.machine` is now `machine.scope`.

## [0.1.241] - 2026-12-11

### Sessions

#### Fixes

- Moving a claude or pi agent to Conversation View no longer takes the newest conversation in the folder, which could be another agent's. It opens the agent's own conversation, or starts a new one.

## [0.1.240] - 2026-12-11

### Sessions

#### Improvements

- Start brings back the second agents that ran when the session stopped (claude-2 and so on), each on its own conversation. A stop used to end them for good.

## [0.1.239] - 2026-12-11

### Sessions

#### Improvements

- Start and Start agent continue the agent's conversation in a coding session, in its terminal as in Conversation View. A terminal agent used to start a new conversation each time. A second agent beside a running one still starts a new conversation.

## [0.1.238] - 2026-12-10

### Chats

#### Fixes

- A new chat now opens in Conversation View when its agent is set to open there (Settings > Agents, `ktrl agent view`). It used to start in a terminal whatever the setting.
- codex and opencode chats keep the agent's own conversation id. A chat used to make up an id for every agent, so a stopped codex or opencode chat could not resume the conversation it had. A Conversation View chat now resumes its conversation after Start also when the workspace's command cannot resume in a terminal.

## [0.1.237] - 2026-12-10

### Sessions

#### Fixes

- A switch between Conversation View and the terminal made while the app was closed no longer closes the session's tab at the next start: its pane shows the agent's conversation.
- Starting the agent of a stopped session whose agent was in Conversation View (Start agent, `ktrl session open <session> agent`) now opens that agent's conversation again. It used to start a second agent, claude-2, with an empty conversation. A claude-2 made this way stays until you close it or stop the session.

### Notifications

#### Fixes

- Pointing at the toast deck no longer moves it. The deck used to fan out and the toast under the pointer used to open, so a toast's x moved as the pointer went for it. The deck now always shows only its front toast and the edges of the ones behind it; the bell lists the rest, and a toast's tooltip shows its whole text. A toast closed with its x leaves its room empty until the pointer leaves the deck, so the next one shows above it and its x does not slide under the pointer. The "+N more" row is gone.

## [0.1.236] - 2026-12-10

### Sessions

#### Features

- In the Conversation View, a reply that starts with `!` runs a shell command instead of going to the agent, as in Claude Code. The command runs in the session's folder on the session's machine, its output shows in the conversation as it runs, and Esc stops it. The agent gets the command and its output with your next message. Works with claude, codex and pi. `ktrl conversation shell <session> "command"` does the same.

#### Fixes

- Switching an agent between Conversation View and its terminal from anywhere (`ktrl conversation switch`, an agent, another screen) now keeps the session's tab: the same pane shows the conversation, then the terminal again. A switch made outside the window used to close the session's tab, and the way back opened a new space named after the folder.

## [0.1.235] - 2026-12-10

### Sessions

#### Fixes

- A recycled or deleted session's space now closes with it, on every screen and after a restart, whoever ended the session. A session whose tab showed its conversation (or a Diff, Tasks or Drive view) used to keep its space, with a live-looking conversation pane, and the space came back after a restart. A space saved before this version is not closed for you: close a leftover one by hand.

## [0.1.234] - 2026-12-10

### Notifications

#### Fixes

- Pointing at the toast deck no longer moves it. The deck used to fan out and the toast under the pointer used to open, so a toast's x moved as the pointer went for it. Now a click on the edges behind the front toast, or Tab, fans the deck out, and a toast's tooltip shows its whole text. A toast closed with its x leaves its room empty until the pointer leaves the deck, so the next x does not slide under the pointer.
- The "+N more" row in the toast deck no longer goes see-through when the pointer is on it.

## [0.1.233] - 2026-12-10

### Sessions

#### Fixes

- A session no longer lists an agent terminal that has ended. After its agent moved to the Conversation View, the old terminal could stay in the session's terminals, as a second main agent, once a window had marked it seen.

## [0.1.232] - 2026-12-10

### Sessions

#### Fixes

- An agent's question card shows over the terminal of the agent that asked, and nowhere else. It used to show over the session's main agent terminal, even when another agent asked or that terminal had gone back to a shell. A `ktrl ask` from outside the session's terminals shows in the conversation and the bell only.

## [0.1.231] - 2026-12-10

### Platforms

#### Features

- An installed release sends one anonymous count a day to ktrlr.app's Plausible: the app's version, OS, architecture and channel, and nothing else, so we can count active installs. Turn it off in Settings > Updates, or with `updates.daily_count: false` in settings.json; `DO_NOT_TRACK=1` or `KTRLR_DAILY_COUNT=0` turns it off for one run, and builds from source never send. The welcome's last page says so.

## [0.1.230] - 2026-12-10

### Sessions

#### Fixes

- An agent's question card over its terminal floats above the agent's input box and status line instead of sitting on them, so you still see where the answer goes. A short pane keeps the card at the bottom edge, where it fits.
- A question card's option descriptions sit on their own line under the label, across the card, so long descriptions wrap in whole lines instead of a narrow column beside the label.

## [0.1.229] - 2026-12-10

### CLI

#### Fixes

- `ktrl notify --level` takes `error` and `success`, as `ktrl notification raise` already does.

### Workflows

#### Features

- A workflow's `notify` node takes `level: error` and `level: success` too, so a workflow can raise a failure or a success notification as well as `info` and `needs`.

## [0.1.228] - 2026-12-10

### Notifications

#### Features

- Toasts have a new look: one line each, stacked into a deck in the bottom-right corner with the newest in front. Point at the deck or Tab into it and it fans out, every toast's clock stops, and the toast under the pointer opens to its whole text. Each kind has its own mark: an amber alert when an agent needs you, a red x for a failure, a green check for a success and a grey dot for the rest, so an info toast no longer wears the same amber as one that needs you. A toast that needs you goes to its agent from a terminal button.
- `ktrl notification raise --level` and a mod's `notify()` take `error` and `success` too, and the toast, the bell and the history show them as a failure or a success.

### Memory

#### Improvements

- The memory detail view has a new layout. Its actions are icons beside the title, each named by a tooltip and reached with Tab, with Edit the one filled button and Delete set apart in red. A line of facts with icons sits under the title, and tags, paths and cites share one box. Feedback, Uses and History have the same header, and Uses lines up its columns. To give feedback, pick Accurate or Wrong first: a one-line note opens, Enter sends the verdict with the note and Esc drops it. `drive.memory_verdict` does the same from a command.

## [0.1.227] - 2026-12-10

### Docs

#### Improvements

- The ktrlr.app homepage shows four demo clips in a slider: agents across repos, a Drive review, the Tasks board and the Conversation View. Only the shown clip loads, and with reduced motion none plays. Each clip shows a cursor at every step, and the Conversation View clip shows the right-click switch from the terminal and back.

## [0.1.226] - 2026-12-10

### Docs

#### Improvements

- The ktrlr.app homepage shows four demo clips in a slider: agents across repos, a Drive review, the Tasks board and the Conversation View. Only the shown clip loads, and with reduced motion none plays.

## [0.1.225] - 2026-12-10

### Chats

#### Fixes

- A `ktrl ask` question now shows as the same card as an agent's own question, in the Conversation View and in the strip over the agent's terminal: numbered rows with their descriptions, Other as the last row, and Decline in place of a Skip button that cancelled the whole ask. In the Conversation View its number keys and Enter answer it too.

### Plugins

#### Improvements

- `gpui-kit.d.ts` no longer declares a `gpui-component` module, which no mod could import. The inline-token types stay in `gpui-base`.

## [0.1.224] - 2026-12-10

### Platforms

#### Features

- The Windows install script takes a channel like the macOS and Linux one: `$env:KTRLR_CHANNEL='dev'` before `irm ... | iex`, or `-Channel dev`. It installs Stable by default (Dev until a first build is promoted), tries the manifest download a second time when the first fails, and never replaces a newer installed app.

## [0.1.223] - 2026-12-10

### Platforms

#### Fixes

- On Windows, switching a session's agent now asks the old agent for its summary with PowerShell quoting, so a model, path or prompt with a `'` in it no longer breaks the command. On every OS, an empty model or effort value now passes as an empty argument instead of leaving its flag without one.

## [0.1.222] - 2026-12-10

### Platforms

#### Fixes

- On Windows, cancelling a run, or a step that runs out of time, now ends every process the command started, not only the command itself. The command first gets Ctrl+Break, and 2 seconds later the rest are ended. Its log names known Windows exit codes, such as a crash or Ctrl+Break, instead of showing only a number.
- On Windows, when the daemon exits, the ssh processes behind its port forwards (`ktrl port forward`) now end with it instead of running on.

## [0.1.221] - 2026-12-10

### Platforms

#### Features

- Releases now carry the Windows app (x64, unsigned): install it with `install.ps1`, and it updates itself like the Mac and Linux apps. The Windows build reaches a release after the Mac and Linux builds.

#### Fixes

- On Windows, a folder dropped into a terminal on another machine now copies over when its name or a file in it uses characters outside the system's ANSI code page.

## [0.1.220] - 2026-12-10

### Drive

#### Improvements

- The Drive project list and the links in a Drive document load faster on a large Drive: the daemon answers from the scan its file watcher already makes, not from a new walk of every folder.

#### Fixes

- A link in an open Drive document to a document that someone makes later now shows as found when that document appears, without a reopen.

### Chats

#### Fixes

- An empty Chats section now says "No chats yet. Click + to start one." When a machine has no workspace, the New chat dialog points to Settings > All plugins and `ktrl workspace create`. Both used to send you to an agent_workspaces folder that workspaces no longer live in.

### CLI

#### Improvements

- `ktrl --help` gives every command group a one-line description, such as `task` and `plugin job`. Before, most groups showed only a name.

#### Fixes

- `ktrl pin add`, `pin move`, `pin remove`, `session send` and `terminal send` now describe themselves in `--help` and in their MCP tool schemas. Before, each showed the note of a shared input, such as "One pin: a terminal or session on a machine".

### Platforms

#### Fixes

- On Windows, a chat message that is only a dropped `C:\...` image path now shows the image, and a plugin source can be a Windows folder such as `C:\plugins`.

## [0.1.219] - 2026-12-10

### Sessions

#### Improvements

- A diff pane in a big checkout opens and scrolls faster: the daemon works out the list of changed files once for each state of the checkout, not again for every block of files the pane reads.
- In the Conversation view, the subagents chip under the message box turns green with a spinner while any subagent runs, red after one fails until your next message, and opens a list of every subagent with its status, kind, time and the last thing it did.
- The subagents list in the Conversation view shows how many tokens each subagent used, and a running subagent's clock counts every second.

#### Fixes

- After a daemon restart, a Claude background subagent that never reported its end shows as stopped instead of finished, and one that finished shows its result.
- A Claude subagent started in the background no longer reads as finished the moment it starts: it stays running, past the end of its turn, until Claude says it ended.

### Drive

#### Fixes

- A Drive view that could not load while the daemon started no longer asks again for the same project list, document or comments on each daemon event while its retry still runs.
- A Markdown document in Drive ends with room after its last line, so the end scrolls up off the bottom edge instead of sitting against it.

## [0.1.218] - 2026-12-10

### Drive

#### Improvements

- Opening a Drive document with wikilinks is faster on a large Drive: Ktrlr no longer counts the documents of every project to find where the links point.
- An open Drive document is read again only when its own file changes, or the whole project does. A change to another file, or to the Drive folder, no longer reads the document, its links, its glossary terms and its comments again. On a Drive folder in iCloud, this happened every few seconds.

### Sessions

#### Improvements

- When several parts of the app ask the daemon for the same Drive, memory, glossary or repo read while it waits for a connection, the app sends one call and gives its answer to all of them.

#### Fixes

- A long question in the Conversation view's question card wraps inside the card instead of running past its edge, and each option's description shows in full: beside its label when there is room, under it otherwise.

### Chats

#### Fixes

- After you close a chat's Conversation tab, the chat's row in the tree names its agent (such as claude) instead of a "shell" row with a terminal icon. A click on it still opens the conversation again.

### Machines

#### Fixes

- Machines stay connected after Ktrlr updates. Before, every machine went offline as "not installed" until it was updated, because this computer looked only for its own new ktrl version there. It now links to the newest ktrl the machine has and shows it as needing an update.

### CLI

#### Features

- [CLI only] `ktrl update` brings a ktrl on a computer with no Ktrlr app to the newest build of its release channel. It never installs an older version, and `--channel dev|stable` picks the channel and keeps it in daemon.json. Try it: `ktrl update --channel dev`

### Platforms

#### Features

- The install script takes `--channel dev|stable` and installs Stable by default (Dev until a first build is promoted). It tries the download of the channel's manifest a second time when the first fails.

## [0.1.217] - 2026-12-10

### Plugins

#### Fixes

- Closing a menu, popup or other mod with a timer running no longer logs "a reload stranded script tasks". A real reload still says what it stranded and now names the mod, and the log says which files made a mod reload.
- Shipped mods (the sidebar, page bar, menus and the rest) and the app's own screens now run from the app itself instead of copies in `~/.config/ktrlr/mods`. A layout that names a shipped mod always finds it, also on the first start after a mod is renamed. Old copies are removed once if untouched; an edited one becomes `<name>-edited`. A folder in `mods/` with a shipped mod's name runs instead of it, so a clone stays yours.

### Machines

#### Features

- `ktrl machine surface <machine>` lists the ops and input fields a machine's ktrl accepts, also for a machine whose ktrl is older than this one. Mods ask `supports(op, { on, field })` and fade what an older machine can't do, with a tooltip that says to update it.

#### Fixes

- A reopened agent tab on a machine whose ktrl can't resume a conversation now starts the agent fresh there, instead of failing to open.

## [0.1.216] - 2026-12-10

### Sessions

#### Fixes

- A Conversation pane opened on this computer's session by its full id (`local/s-...`, as `tab.new` or a layout can name it) now follows the conversation as it runs. Before, it stayed on its first answer, such as "Starting claude", until the tab was reopened, and `conversation.switch` did not find it.

### Machines

#### Improvements

- A machine whose ktrl is newer than this computer's no longer counts as needing an update, so "Update your machines" no longer offers to install an older ktrl there. Settings > Machines says beside each machine's ktrl version whether it is older or newer than this computer's.

## [0.1.215] - 2026-12-10

### Sessions

#### Improvements

- The Conversation view no longer has a rail with Plan, Changes and Subagents beside a wide pane, or the header button that showed it. The view is the conversation alone. The todo card in the feed still shows the agent's plan, the status bar still shows the changes, and the context line still lists the subagents.

#### Fixes

- A diff pane left open on a removed session stops asking the daemon for its reviews, and a failed read is logged once instead of on every daemon event.

### Plugins

#### Fixes

- A mod that misuses a method (a `tooltip` on an `svg`, a state style on a `Switch`) now logs the warning once, not on every frame. One such call filled most of a day's app.log. The page bar's filter mark and the notifications switch no longer make these warnings.

### Drive

#### Fixes

- Text in a mermaid diagram now draws in the app's own fonts, and opening a document with diagrams no longer logs a line for each part of an SVG the renderer skips.

### Tasks

#### Fixes

- A Tasks pane in a tab now keeps its Display choices (Group by, Show empty groups and which sections are folded) across a restart, as a Tasks page tab already did. Before, only its search and list or board came back.

## [0.1.214] - 2026-12-10

### Sessions

#### Fixes

- In the Conversation view, `/clear` now draws a "Context cleared" divider with its time, and the rows before it fold behind one row that opens them, dimmed. A typed command such as `/context` draws as a command row with its output, not as a chat bubble, and `/compact` draws a "Compacted" divider. A `/word` that the agent has no command for is held once with a note, since the agent would read it as a message. Before, `/clear` looked like an ordinary message and the old turns stayed as they were.

### Plugins

#### Fixes

- A layout that shows a shipped mod (such as the sidebar) whose folder is missing now installs it again on the spot and loads it. Before, the pane said "no mod folder ~/.config/ktrlr/mods/sidebar" until the next start.

## [0.1.213] - 2026-12-10

### Sessions

#### Improvements

- A slow Drive or git read no longer holds up the app's other calls to the daemon. The app talks to the daemon over several connections, and Drive, diff, repo, memory and glossary reads share two of them, so clicks, tabs and mods stay quick while those reads run. On one machine, calls waited 8.6 s on average and up to 21 s behind such reads after a launch.

## [0.1.212] - 2026-12-10

### Sessions

#### Features

- "Switch agent..." in a coding session's row menu and in its conversation pane's right-click menu switches its agent, as `ktrl session switch` does. It lists the agents installed on the session's machine, each marked "keeps the conversation" or "sends a summary", shows a busy toast while it runs, asks before it stops a working agent, and says afterwards how the conversation moved.

#### Fixes

- A session whose agent starts in the Conversation view now has its folder marked trusted for claude, as a chat's folder is. Before, switching that agent to a terminal stopped on claude's "Do you trust the files in this folder?" question.
- When a session switches its agent to claude, a relative file path in the conversation now joins its working folder with the folder's own separator. Before, a Windows daemon gave claude mixed paths such as `/work/repo\src/a.rs`.

### Chats

#### Improvements

- An agent's questions now show as a compact numbered list: one row per option with its number, its description on the same line, Other as the last numbered row, and the keys in a footer line. The card has no coloured fill or accent.
- A question card has three separate ways out. Skip question (or S) leaves only the shown question of several unanswered and goes on. Decline answers none of them, and the agent's turn goes on. Stop still ends the turn. The old Skip button declined every question, so it is now Decline.
- `conversation.question {pane?, key?, other?}` answers a waiting question card from a key binding, the palette or a script, as the keyboard does: a number, `enter`, `shift-tab` or `s`, or the shown question's Other text.

### Machines

#### Features

- A call to a machine whose ktrl is too old for it now fails with an `unsupported` error that names the machine, its version and the op or field it lacks, and nothing is sent. Before, an older machine ran the call without any field it did not know, without a word. A merged list shows such a machine without rows, with the reason.
- A machine that runs its own Ktrlr app keeps its own update channel. Settings > Machines shows its channel (Stable or Dev) and "Updates itself with its own Ktrlr", its Update stays faded, and the "Update your machines" dialog skips it. `machine.update` refuses it, so a Mac on Dev never puts a newer ktrl over a Linux desktop on Stable, which would move that machine's data past its app. `ktrl machine list` shows each machine's `owner` (`app` or `ktrl`) and `channel`.

### Settings

#### Features

- On the stable channel, What's New and Settings > Updates > Release notes show one entry per stable release: everything since the last stable merged by area and kind, with its known issues first. "Show the N dev releases" under it opens each dev release's own notes. The dev channel still shows each release on its own.

### Plugins

#### Fixes

- A pane that shows a shipped mod (such as the sidebar) whose install failed now says why, for example "the shipped mod sidebar could not be installed in ~/.config/ktrlr/mods/sidebar: Permission denied", instead of asking to fix files Ktrlr writes itself. The failed install is also in app.log. A mod folder without main.js says so instead of "no mod folder".

#### Improvements

- `ktrlr status` lists an old name in a mod.json (such as the `status` slot, now `bar`) under a new `warnings` list instead of `errors`: the mod still loads.

## [0.1.211] - 2026-12-10

### Sessions

#### Features

- A status bar or session action can draw a GitHub logo (`icon: github`), or any icon from an `.svg` file: `icon` takes a path, absolute, `~/...` or relative to `actions.yml`. The machine that has the actions file reads the svg, so an action of a session on another machine shows it too.

### Machines

#### Features

- [CLI only] `ktrl machine list` shows each machine's `surface` (a hash of the ops and input fields its ktrl accepts) and its `skew`: whether its ktrl is the same version as this one, older or newer. The hub learns a machine's surface when it connects and keeps a copy per hash, so a later check can tell before a call whether an older machine supports it. Try it: `ktrl machine list`

## [0.1.210] - 2026-12-10

### Sessions

#### Features

- A reopened agent tab continues the agent's conversation instead of starting a new one, when the agent's transcript of it exists and no other running agent of the session has it. A duplicated tab's agent still starts a new conversation. `ktrl session open <id> agent --resume <conversation id>` does the same from the command line.
- `tab.menu {id?}` opens a tab's right-click menu from a key, the palette or a script, as `pane.menu` does for a pane.
- [CLI only] `ktrl session switch <session> --to <agent>` moves a coding session between claude, codex and pi and keeps its conversation: the text and every tool call and result are written into the new agent's own transcript, and the old transcript stays. Thinking does not carry over. An ACP agent such as gemini, copilot or opencode, on either end, gets a handoff instead: it starts a new conversation whose first message is a summary of the old one, written by the agent that was left (or a digest of the conversation when that agent cannot). `--how handoff` asks for a handoff between any two agents, and a transcript the daemon cannot write falls back to one. Try it: `ktrl session switch <session> --to codex`

#### Improvements

- The first frame comes about 10 ms sooner when the app starts: mods no longer build their editor type declarations again for each mod.
- The first launch after an app update no longer restarts herdr-core when the update keeps the same core version. Before, every update cut every terminal off for 1 to 6 seconds right after launch, and then drew each one again from blank.

#### Improvements

- The status bar's branch item shows the git step that is due as an icon and a count, with a tooltip that names it: uncommitted files, commits to push, a branch not on origin yet, or commits behind. The separate push and uncommitted icons beside it are gone.

#### Fixes

- The status bar and the branch selector now count only the commits a push sends. Before, a branch that took in main after it was pushed showed every merged main commit as "to push", for example "2948 to push" for a branch with one new commit. Each session's `git` record has a new `unpushed` count.
- A session whose agent opens in the Conversation view, with no terminal of its own, now lists its agent in the Sessions and Chats trees with its status. A click on the session or the agent opens its conversation tab. Before, the row looked empty and its Agent button started a second agent.
- Cmd+Shift+T (Reopen closed tab) now works on a Mac whose keys.json was never edited, and the tab menu shows its key. The new default did not reach keys files from before it.

### Drive

#### Improvements

- Bold and headings stand out in Drive documents and chat replies. Bold text is in full-strength ink over body text that is one small step softer, so a bold phrase no longer blends into its paragraph. Headings step down in size more clearly, h1 has a rule under it, and h4 and below are quieter in colour, so nested sections no longer run together.

#### Fixes

- The page bar's sidebar button (and Hide sidebar in its right-click menu) now always folds the sidebar its icon shows. With a Drive pane focused on the Code page, it folded Drive's file tree and left the page sidebar open. Cmd+B and View > Toggle Sidebar still act on the focused pane's own sidebar first. `layout.toggle|show|hide` take `page: true` to skip that step.
- A document written to Drive right after `drive.root` moved Drive to another folder now always shows up. Before, a write in the moment before the daemon had looked at the new folder could go unreported until the next change to that file.

### Machines

#### Improvements

- When the core's `hc` command is killed during a machine add, rename or remove, the error now names the signal ("hc ended on signal 9") instead of "hc failed with no message".

### Settings

#### Features

- Settings > Updates has a Channel row: Stable gets the releases picked by hand after they ran on dev, Dev gets every release. A new install starts on Stable, and an install that already ran an earlier release starts on Dev. Ktrlr never installs an older version: when you switch to a channel that is behind your build, it says so and waits for that channel to pass it. With no stable release out yet, a Stable install stays on its build. The choice is settings.json `updates.channel`.
- Settings > Updates lists the known issues of the stable version you run, and says when that version was withdrawn from stable, with the reason. A withdrawn version also puts a red dot on Updates in the Settings sidebar. There is nothing to press: Ktrlr takes the next stable when it ships.

#### Fixes

- The default dark and light themes no longer show a brown or peach highlight on the keyboard row of menus, the command palette, selects and question cards. The row is now a neutral grey that stays clear of the hover colour. A theme that sets `selected` itself keeps its colour.

### Plugins

#### Improvements

- Breaking: the shipped mods sheet-side and sheet-pane are now sidebar and pane-header, and their element ids start with sidebar- and pane-header-. A layout in the app home that names the old mods is rewritten on start (backup in backups/), and their data folders move. A plugin's layout still loads and its layout notes name the new mod. An unedited installed copy of an old mod is removed on start; an edited one stays where it is.

## [0.1.209] - 2026-12-09

### Sessions

#### Features

- The tab and page tab right-click menus add Close other tabs, Close tabs to the right and Duplicate tab (page tabs had Duplicate already). Each closed tab can come back with Reopen closed tab. A duplicated tab gets its splits and views, and new terminals: a session's agent opens as a second agent. Rows that have nothing to act on stay in place, faded.
- `pane.menu {pane?}` opens a pane's right-click menu from a key, the palette or a script.

#### Improvements

- The Code page no longer carries a second, hidden Sessions section. It only showed with the Coding sessions feature off, and then the Code page itself is off too: the plain spaces list of the main layout takes its place. A saved click on it is ignored.

#### Fixes

- Long right-click menus are no longer cut off. A menu is as tall as its rows up to the window and scrolls past that, so the pane menu keeps its Close pane row, and it widens for a long row such as "Split right with Agent..." before it cuts the label short. The sidebar's session and Sections menus and the + page menu do the same.
- "Split right with Diff" and the other Split right with rows no longer show Split right's Cmd+D: a key hint shows only on the row that does what the key does.

### Chats

#### Improvements

- When an agent asks several questions at once, the conversation view shows them one at a time, with a step row ("Question 1 of 3"), Back and Next. Answers stay while you move between questions, and Answer on the last one sends them all together. With the reply box empty, number keys pick an option, Enter goes to the next question or answers, and Shift+Tab goes back. A single question looks as before. A picked option now uses the theme's own colours instead of a brown fill.

### Drive

#### Fixes

- A large Mermaid diagram no longer flashes blank when you zoom it or open it full screen. Two big diagrams no longer push each other's pictures out of memory while both are on screen.

### Docs

#### Improvements

- The guides and command descriptions call the changed files beside a diff the file list, not the rail. The command is still `diff.rail`. "Rail" now means only the sidebar folded to icons.

### Plugins

#### Improvements

- Breaking: the page bar slot is `bar` (was `status`): a layout block `{"slot": "bar"}` and a mod.json `"slot": "bar"`. A layout or mod.json in the app home that said `status` is rewritten on start (backup in backups/). A plugin's layout and mod.json are not written: they still load as `bar`, and `ktrlr status` names the file to change. A mod's JS that compares `props().slot` to `"status"` must now compare it to `"bar"`.
- Breaking: `features()` and `features.list` report what a feature adds as `adds.sections` (was `adds.nodes`). A mod that read `adds.nodes` must read `adds.sections`. The features in the registry are built in and a plugin cannot declare one, so no file of a person or a plugin changes.

#### Fixes

- On Windows, `ktrl plugin update` no longer fails with "Access is denied" when something has the installed copy open. The new copy then goes into a folder beside the old one, and ktrlr deletes the old copy when it is free, at the latest at the next daemon start.

## [0.1.208] - 2026-12-09

### Sessions

#### Features

- Reopen closed tab, as in a browser: Cmd+Shift+T on macOS, and in the right-click menu of the tab bar, the page tabs and the sidebar's sections and session rows. It brings back the last closed tab with its splits and views, a closed pane of a split, a page tab with its name and filter, or a session or chat that was stopped, newest first through the last 20, which survive a restart. Closed terminals start again in their places: a session's agent, shell or launch terminal, a plain terminal as a shell in its folder.

#### Improvements

- The window opens sooner when the app starts: the font list and the herdr-core connection no longer hold it up, and the first frame comes about 300 ms earlier in a debug build.

#### Fixes

- When a git command the daemon runs for a session's status times out, the daemon now also ends any hook that command started. Before, the hook kept running and two daemon threads stayed waiting on it.

### Chats

#### Improvements

- Long cards in the conversation view no longer take over the screen. A command's full output, a full diff, a tool's input and a code block stay at most 400 pt tall and scroll inside the card. A diff card's "Show all N lines" opens the whole diff in place, and "Show less" folds it again. The side rail's Changes list scrolls after about ten files, and with more than ten it adds "N files · Open in diff view".

## [0.1.207] - 2026-12-09

### Sessions

#### Improvements

- The daemon keeps each session's git status current with far less work: it runs the full git read only when a checkout changed, at most every 30 seconds while an agent edits it, checks stopped sessions once a minute, and gives up on a git command that hangs after 10 seconds so one stuck checkout no longer stops the others. A new clone or worktree gets its index refreshed once, so its first `git status` calls no longer take a quarter second each. On 22 sessions this went from about 1,650 git processes a minute to about 175.

## [0.1.206] - 2026-12-09

### Sessions

#### Improvements

- Restored terminals show their screens on the window's first frame when the app starts, instead of a blank pane for a moment before the content appears.
- The per-agent setting in Settings > Agents now picks the view new agents of that program open in: "Open new claude agents in: Terminal | Conversation", Terminal for every agent by default. With Conversation, a new session (its prompt the first message) and a new agent tab open straight in Conversation View, without a terminal. It no longer decides whether panes offer Conversation View (the Conversation View feature does), and a session left in Conversation View comes back to it after a restart. `ktrl agent view` sets it; `daemon.json` now names it `agents.open_in`, and an `agents.views` entry moves there on the next daemon start.
- Breaking: `session.open` answers `conversation` instead of `terminal` when the agent opened in Conversation View.

#### Fixes

- The + menu no longer has a Session agent row: Start an agent lists the installed agents, and number keys 1 to 9 pick them. On a chat that row failed with "session.open:agent does not apply".

### Tasks

#### Features

- The Tasks board follows the view's group: grouped by `tag:stage`, `epic`, `repo`, `machine` or `session` it has a column per section, in the list's order, with a declared tag value kept as an empty column. Dragging a card to another `tag:<namespace>` column rewrites its tag (a drop on `No stage` removes it), and dragging to an `epic` column moves the task under that epic. The status columns can be dragged too. The Display button works on the board, and the Open, Active, Done and All segments filter a grouped board.

### Chats

#### Fixes

- The conversation view no longer loses its messages and replies when the agent's status changes: a chat showed only "Working" and its latest tool call.

## [0.1.205] - 2026-12-09

### Sessions

#### Improvements

- Sidebar session rows no longer show a git state mark; the sidebar stays clean, and git state lives in the branch selector and the status bar.
- The branch selector is now the one place for git. It shows the branch with its uncommitted, to-push and behind counts, holds the commit field with the Agent and Commit buttons, and has Push and Catch up rows that stay in place, faded, with their reason when they cannot run. The status bar shows the branch with the step that is due in one item, which opens the selector, and the Changes panel only lists changes. A long branch name is cut with an ellipsis and shows whole on hover.

### Tasks

#### Features

- `ktrl task group set <namespace> <value[:Label]>...` declares the order and labels of a tag namespace, so a Tasks list grouped by `tag:stage` shows its sections in that order with their labels, and keeps a declared value with no tasks as a faded section. `ktrl task group list` and `ktrl task group delete` read and remove records, and `--machine` picks the machine that holds a record (the local machine's order wins when several declare one). Display > Group by also lists declared namespaces no task carries yet.
- Tag sections read as words: `in-review` shows as "In review" unless the namespace declares a label. The Display popover lines up its controls, its Group by list widens so a namespace and its value count read in full, and `tasks.display {open?, list?}` opens it.

## [0.1.204] - 2026-12-09

### Sessions

#### Improvements

- In the conversation rail, a long path in Changes is cut to the rail's width and keeps its file name, instead of a fixed length. The todo card in the conversation draws the same list as the rail's Plan.

## [0.1.203] - 2026-12-09

### Sessions

#### Features

- A session row in the sidebar shows its git state at the row's end: a branch glyph and `uncommitted`, `3 to push` or `2 behind main`. It hides on hover like the row's other marks, and shows nothing when the session is up to date.

### Workflows

#### Fixes

- A plugin input, inbox or Drive value used in a chat or session node's prompt is no longer read as template syntax: a value that holds `{{` or `{%` reaches the prompt as written. `{{ inputs.<key> }}` also works inside `{% if %}` and filters now.

## [0.1.202] - 2026-12-09

### Sessions

#### Features

- The Changes panel's commit field shows the branch's last commit subject as its placeholder ("Last: ...") as a hint of the repo's style, and an Agent button beside Commit asks the session's agent to commit the changes. The button fades with a reason when the space has no session or no changes. `repo.status` now returns `last_subject`. Mods can change an input's placeholder with `InputState.set_placeholder`.

#### Improvements

- Breaking: a layout's pane area is `{"panes": "active"}` (was `{"tab": "active"}`, and `{"context": "active"}` in 0.1.0 layouts). A layout in the app home that used an old word is rewritten on start, with the layouts' saved clicks (backup in backups/). A plugin's layout is not written: it still loads and says which word to change in its layout notes.

### Chats

#### Fixes

- The conversation rail's Plan section now shows codex's plan when codex sends one, and the plan of a gemini, copilot or opencode conversation. For pi, which has no plan tool, it says "pi doesn't publish a plan" instead of "No plan yet".

### Inbox

#### Features

- A shell action can give `args` instead of `command`: a program and its arguments, run with no shell, each argument a template such as `"{{ item.url }}"`. A value is always exactly one argument, so a title with `;` or `$(...)` runs nothing.
- A new `open` action type opens a page from a menu or the status bar, with no shell: `url: "{{ session.pr.url or session.repo.web_url }}"` opens the branch's pull request, or else the repository. The page opens on the computer that clicked, and only an http, https or mailto address opens.

### Settings

#### Improvements

- The Settings section Alerts is now titled Notifications, and its Notifications group has no heading of its own. `app.settings` still takes `alerts` as the section id.

### Machines

#### Features

- [CLI only] `ktrl debug profile` captures where a machine's daemon, app or herdr-core spends CPU (`--kind cpu`, macOS `sample`) or what memory it holds (`--kind heap`, `vmmap` and `heap`), without root. It answers with a summary (busy threads, the functions that use the most CPU, memory by region and allocation size) and keeps the full capture on that machine. macOS only for now. Try it: `ktrl debug profile --process daemon --kind cpu`

## [0.1.201] - 2026-12-09

### Sessions

#### Improvements

- A gemini, copilot or opencode conversation that needs a login now says so: switch to the agent's terminal, log in there with the agent's own command, and send again. Replies from opencode that come as separate messages now show as separate messages instead of one.

## [0.1.200] - 2026-12-09

### Inbox

#### Features

- Action templates get typed values: `session.repo.owner`, `.name`, `.full_name`, `.remote` and `.web_url`, `session.pr.number`, `.url`, `.title`, `.state`, `.draft` and `.checks`, and `machine.name`, beside `item` and `inputs`. `{{ session.pr.url or session.repo.web_url }}` opens the pull request or else the repository. `template-context.schema.json` lists them. Breaking: `session.repo` is now an object and `session.web_url` is gone; `KTRLR_SESSION_REPO` and `KTRLR_SESSION_WEB_URL` keep their values.

### Sessions

#### Features

- A session's status bar button now catches the branch up with origin's default branch when it is behind: Catch up merges it into a branch that has an upstream and rebases a branch that has none, and never forces. When the changes clash, nothing is left half done: a card lists the files and Send to agent asks the session's agent to resolve them. `ktrl branch sync <session>` does the same from the CLI.

#### Fixes

- A gemini, copilot or opencode conversation now resumes: back in the terminal with the agent's own resume flag, and back in the conversation view or after a restart through the agent's replay, which replaces the earlier items instead of adding to them. A codex resume no longer leaves the earlier items beside its replay in the app.

### Tasks

#### Features

- The Tasks list can also group by a tag namespace (`tag:stage` sections `stage/backlog`, `stage/review` and so on by value, with `No stage` last), by epic, repo, machine or session. Display > Group by lists the namespaces your tasks use. A task with two values of one namespace shows in both sections. The + on a section makes a task with that tag, repo, machine, session or epic.

### Machines

#### Features

- [CLI only] `ktrl debug stats` shows how much memory, CPU, threads and open files a machine's daemon, the apps connected to it and its herdr-core used over the last hour, sampled every 10 seconds. `--machine` asks another machine and `--minutes` sets how far back it goes. On macOS it also shows the footprint, the memory number Activity Monitor shows. Try it: `ktrl debug stats --minutes 10`

## [0.1.199] - 2026-12-09

### Drive

#### Fixes

- A folded Drive tree can always be shown again. Drive in a pane, in a split or beside another sidebar has its own tree toggle in its top bar, and View > Toggle Sidebar (`layout.toggle {"id": "sidebar"}`) folds the sidebar of the pane that has the keyboard: Drive's tree, a diff's file list, a workflow's descriptions panel or a conversation's rail. Only the Drive page keeps the page bar's button as its one control.

### Tasks

#### Features

- The Tasks list can group by status: a Display button next to Filter sets Group by and Show empty groups. Each status is a section with a count, a + that creates a task in it, and a fold. Done and Cancelled start folded. Folds stay with the tab, and a saved view keeps the grouping (`tasks.open` and `saved_view.save` take `group` and `show_empty`).

## [0.1.198] - 2026-12-09

### Sessions

#### Features

- The rail beside a conversation in a wide pane now has its sections. Plan shows the agent's newest todo list with the current step marked (claude). Changes lists the checkout's changed files with their line counts and opens the diff on a click. Subagents lists each subagent with how it went, and a click shows its call in the feed.

#### Improvements

- Terminals are the default for every agent. Settings > Agents turns Conversation View on per agent, on each machine (`ktrl agent view`, `agents.views` in `daemon.json`). Sessions still start in the terminal. With it on, the agent's panes offer Conversation View and a session left there comes back to it after a restart. With it off, which is the default, a restart brings the session back to its terminal. An agent without a conversation view says why.
- Breaking: the command `page.scope` is now `page.machine`, with the same arguments. A keys.json or keys.macos.json in the app home that used the old name is rewritten on start (backup in backups/), and a call with the old name answers with the new one.
- Breaking: the saved-view commands `view.list`, `view.open`, `view.apply`, `view.menu`, `view.save`, `view.icon` and `view.delete` are now `saved_view.list`, `saved_view.open`, `saved_view.apply`, `saved_view.menu`, `saved_view.save`, `saved_view.icon` and `saved_view.delete`. A keys.json or keys.macos.json in the app home that used an old name is rewritten on start (backup in backups/), and a call with an old name answers with the new one. The command palette lists them under Saved view.

#### Fixes

- Switching a tab that runs another agent than its session, such as a claude tab in a pi session, to Conversation View now shows that agent. It started the session's agent instead. Back in the terminal, the tab runs the same agent again, and a tab whose agent has no conversation view says so.

### Workflows

#### Improvements

- Breaking: templates in workflow nodes (`title`, `body`, `prompt`, `remote`, `task`) and in launch-session actions (`remote`, `workspace`, `prompt`) now use Jinja syntax (minijinja). `{{ pr or repo }}` falls back, `{% if %}` branches, and filters such as `urlencode`, `join` and `tojson` format. Existing `{{path}}` templates keep working. A template that does not parse refuses the file when it loads, and printing a field the message does not have is an error that names it instead of an empty string. The default notify title is now `{{ title or id }}`.

### Platforms

#### Fixes

- On Windows, chats of claude, codex and pi in a folder are found again (a `\\?\` folder name broke the lookup), a plugin installed from git keeps the line endings of its repository, `app.log` starts over once it passes its limit instead of failing to open, a dropped folder with a non-ASCII name packs, and Drive and plugin folder paths show one kind of separator.

## [0.1.197] - 2026-12-09

### Sessions

#### Features

- gemini, copilot and opencode sessions get the conversation view through ACP, the Agent Client Protocol: messages, thinking, tool calls with their output, and Allow and Decline from the agent's own options. Modes, models, effort, `/` commands and the plan checklist are the agent's own, and `agent_wiring` gives them ktrl's MCP server. A conversation that the agent cannot reload starts anew with a note.
- Any agent can ask the person a question with options and wait for the answer: the `ask_create` MCP tool, or `ktrl ask create "..." --option A --option B` from a shell, which waits until the person answers. The ask lives on the session's machine, raises a needs row in the bell, and `ktrl ask answer`, `ask cancel`, `ask wait` and `ask list` work across machines. The person answers it from a card in the conversation, a strip over the agent's terminal, or the options under its row in the bell.
- Agents in a session now get a `ktrlr-render` skill that teaches the fences ktrlr draws in their replies and Markdown files: `ktrlr-chart`, `mermaid`, `ktrlr-tree`, `ktrlr-calls`, `ktrlr-forge` and `glossary`, each with one example. claude and pi get it with their skills; the `ktrl` MCP server's instructions name the fences for codex.
- A conversation in a wide pane (1180 pt with the default column width) docks a rail beside it for the plan, the changes and the subagents. The column keeps its width. The rail resizes from its edge, and a header button hides it. The button stays in its place, faded, in a narrower pane. The sections fill in over the next releases.
- A claude plan in a conversation is now a Plan card: the plan in Markdown, then Approve, Approve and accept edits, or Keep planning with a note for the agent. `conversation.answer` takes a `mode` to approve and change the permission mode in one step.
- In a conversation, `/` also lists the agent's commands that only its terminal runs, such as `/login`, `/config` and `/mcp`, tagged Terminal. Picking one, or sending it as the whole message, switches the pane to the agent's terminal and runs it there once the agent is ready.
- An action in `actions.yml` can show in the session status bar as its icon alone, with the label as its tooltip: set `statusbar: {label: false}`.
- The session status bar shows the next git step at its right: Commit opens Changes, Push pushes the branch, and Catch up and Up to date show faded with the reason.
- [CLI only] `ktrl branch push <session>` pushes a session's branch on its own machine, to its upstream or to the same name on origin. It never forces. Try it: `ktrl branch push <session>`
- [Backend only] A session's `git` now says how far its branch is behind and ahead of origin's default branch, and names the next git step: commit, catch up, push or up to date. Try it: `ktrl session show <session>`

#### Improvements

- A zero line count (`+0` or `-0`) in the diff toolbar, the diff overview and the status bar's git group now draws dim instead of green or red, so "-0" no longer reads as a removal. It keeps its place, so nothing shifts when the first removal appears.
- The command palette's group headings now share one quiet style, with no letter tile. Chats are a group of their own, and tabs with the same name get a dim second label that tells them apart. The mode row and the search line are as tall as the bars.
- The Filter menu's one-line rows are as tall as every other menu's, and the + menu fits its rows instead of a fixed height.
- In the Code sidebar, every terminal row's mark sits in one 16 px box, so agent and shell labels line up. The + in the Terminals, Sessions and Chats headers is one column: the count and the fold chevron have fixed slots, and extra buttons sit to its left.
- Breaking: the Code sidebar's filter row is the view kind `filter` (was `scope`). Layouts and layout clicks in the app home are rewritten on start, with a copy in backups/; a plugin layout that still says `scope` loads and shows a problem naming the new word.

#### Fixes

- The session status bar, a session's menu and an inbox item's ⋮ menu now draw an action's `icon`; they drew the shell icon for every shell action. `actions.yml` refuses an icon name the app does not have and lists the names it has. `globe`, `git-merge`, `eye` and `bug` are new.

### Tasks

#### Improvements

- The Open / Active / Done / All control stays in the toolbar on the board, faded, with a tooltip that says the columns already group tasks by status. The toolbar no longer moves when you switch between the list and the board.
- Chips are pills, and their colour says what they mean: an epic's progress uses the theme's accent, a parent is an outline, tags are grey, Blocked is red. A plain task has its own icon, a circle with a centre dot.
- The new-task field says "New epic" when nothing is selected, like the label above it, and "New task" under a task.
- The comment box shows its key as key chips followed by "post", as the dialogs do.
- List rows are 40 px tall, so the bottom lines meet the detail header's.

### Settings

#### Improvements

- Every Settings page now opens under a header strip with the page's name, the same as its entry in the list. Esc still closes Settings.
- Settings group headings are now small quiet labels, with one gap between groups on every page. Updates lists Ktrlr, herdr-core and the ktrl daemon in one Versions card.
- A Setup check's dot now sits on its title line, and hovering it says "Working", "Needs a fix" or "Not set".
- What's new is as tall as its notes, up to the window, instead of a fixed height. The "CLI only" and "Backend only" markers in release notes are plain neutral labels.

### Notifications

#### Improvements

- The bell's All, Finished and Other filters are a segmented control, as in Tasks, instead of a filled amber pill.
- The bell's header, filters, search field and rows share one 12 px inset on both sides, the unread bar no longer pushes a row's content, a row's dismiss X appears over its time, and the list fades out at the bottom edge while more rows are below.

### Drive

#### Features

- A `ktrlr-chart` fence now draws bar charts (vertical or horizontal, grouped or stacked), a line over categories such as releases, a histogram, and stat tiles with a sparkline, beside the time series it drew before. Time series, line and bar charts can draw threshold lines, such as an SLO. Axes in bytes or seconds now step in whole KiB or minutes.

#### Improvements

- The sidebar button in the page bar now folds Drive's file tree, in the same place as on every other page. The extra button in Drive's top bar is gone.

#### Fixes

- A histogram draws each bin as wide as its edges are apart, so uneven bins read on a true scale, and a threshold label at the top of a chart no longer crowds the data. Ktrlr Cloud draws both the same way.

### Cloud

#### Features

- Ktrlr Cloud draws the new `ktrlr-chart` kinds as the app does: bar, line over categories, histogram and stat tiles, and threshold lines.

#### Fixes

- An edit to `cloud.json` now applies within about a second on a busy computer, also when the file watch is slow to start or its events come late.

### Platforms

#### Features

- The app now writes its log to `app.log` beside `daemon.log` in the data folder (`ktrl daemon paths` names it), as well as to stderr, so an app started from the Dock or a desktop menu keeps a log. The file is private to you (0600) and starts over at an app start once it passed 10 MiB.

### CLI

#### Improvements

- The daemon keeps one backup per database from before a schema change, the newest, instead of one per change. If that backup fails, for example on a full disk, the database stays closed and unchanged, and its ops answer unavailable with the reason and the paths.
- The runs and inbox databases now link steps, log lines, inbox memberships and item events to their run or item, and drop them with it. The schema change drops such rows whose run or item no longer exists. The backup before it keeps them.

#### Fixes

- An edit to `daemon.json` now sends one `config.changed` event. An edit that both the file watch and the once-a-second check saw sent two, and a late second one could pass for the next edit's event.

### Docs

#### Features

- `docs/fences-demo.md` shows every fence the Drive reader draws, every chart kind and the alerts, tables, code, images and wikilinks, each with its source to copy. A test fails when a fence or a chart kind has no example there.

#### Improvements

- The guide, the command descriptions and the mod schema now call the + after the page tabs the page menu and the + in a session's tab bar the new-tab menu, instead of "the + menu" for both.

## [0.1.196] - 2026-12-09

### Plugins

#### Fixes

- A mod's `watchFolder` now reports a change within about a second on a busy Mac, also when the file watch is slow to start or its events come late, and starting a watch no longer holds up the mod while it sets up. A watch that cannot start now rejects with the reason instead of "stopped watching".

### Settings

#### Fixes

- An edit to settings, keys, themes, layouts or a mod in the app's home folder now applies within about a second on a busy Mac, also when the file watch is slow to start or its events come late. Opening a window no longer waits for the file watch to start.

### CLI

#### Fixes

- `daemon.log` and the app's log no longer quote the values a request carried: a refused call logs only its error kind, and a failure, error toast, failed command or refused config edit logs its text with every quoted value replaced by `"…"`. A line break inside a logged message is written as `\n`, so each event stays on one line.

## [0.1.195] - 2026-12-09

### Drive

#### Fixes

- `ktrl drive read --offset` with a small `--length` no longer fails with "not UTF-8 text" when the offset falls inside a wide character such as an emoji.
- `ktrl glossary list` and the errors it shows now give the right line for a term in a glossary file or document that starts with front matter. Before, the line left out the front matter.
- A chart over a long time span now spaces its ticks by whole weeks instead of drawing one every week, and a chart with extreme values no longer freezes or crashes the reader.
- An image opened from another project or machine now starts fitted to the pane, instead of at the zoom of an image with the same path that was open before.

### Cloud

#### Fixes

- A chart in Ktrlr Cloud over a long time span now spaces its ticks by whole weeks, and a chart with extreme values no longer freezes the page.

### Plugins

#### Fixes

- A plugin update check that cannot reach a source now names the source by its key in `daemon.log` and in `ktrl plugin check_updates`, so credentials in a git URL no longer show there.

## [0.1.194] - 2026-12-09

### CLI

#### Improvements

- A mod's script errors and console lines in the app's log now name the mod (`mod{name=...}`). A conversation whose transcript has lines that do not parse logs how many it left out, and the agent's transcript file when it cannot be read.

## [0.1.193] - 2026-12-09

### Sessions

#### Features

- The branch in a session's status bar now opens a branch picker. Search the session's local and remote branches, switch to one, or create a new branch from HEAD, named with your rules' branch prefix. It works for sessions on other machines too. A checkout with uncommitted changes can still create a branch, which takes the changes along, but cannot switch to another one. `ktrl branch list` and `ktrl branch switch` do the same from the command line.

#### Fixes

- Deleting a worktree session after switching its branch now removes only the branch the session was made on, not the one it is on.

### Drive

#### Features

- The Drive reader marks the glossary terms a document uses: the first use in each section gets a dotted underline that shows the definition on hover. A `glossary` fence with `use: auto` or `use: [term, ...]` draws a "Terms in this document" block. `ktrl drive read --terms` adds the terms to a read.
- A chart now answers the pointer and keyboard: hover shows a crosshair with every series' value, a click on a legend entry hides or shows its series (Alt-click shows only that one), after a click on the chart the arrow keys, Home and End move the crosshair, and a Table button lists the values.
- A chart zooms: drag across the plot to show that stretch, with the y axis fitted to it, Shift+scroll to pan along, and a double-click or Esc to show every value again. The mouse wheel alone still scrolls the document.
- `ktrl drive read` reads a document over 2 MiB a page at a time: `--offset` and `--length` print that stretch of the text, ending on a whole line, with the offset of the next page. It works for documents on other machines too.

#### Fixes

- A document written or changed under the Drive root now shows up within about a second on a busy computer, also when the file watch is slow to start or its events come late. The `shared` and `personal` projects appear at start without waiting for the watch, and a new `drive.root` no longer waits behind the old root's watch. `ktrl daemon paths` shows whether the Drive watch is live yet.
- A file opened from a `ktrlr://file` link now shows a change within about a second on a busy computer, and opening it no longer waits for the file watch to start.

### Cloud

#### Fixes

- A chart in Ktrlr Cloud now fits its y axis to what it shows, as the app does: hiding a series or zooming in rescales the axis to the values still drawn.

### Memory

#### Fixes

- A memories database made by 0.1.113 to 0.1.118 now upgrades on start, keeping its memories, tags and feedback, instead of stopping the daemon. ktrl keeps a copy of the old file under `backups` beside it.

### Machines

#### Fixes

- A machine whose daemon starts slowly on a busy computer now links once that daemon is up, instead of failing with "the ktrl daemon exited at start" and backing off. The daemon answers on its socket before it sets up its plugin folder watch, and a ktrl client that finds another daemon starting or stopping waits for it.
- An edit to `daemon.json`, `plugins.json` or `actions.yml` now applies within about a second on a busy computer, also when the file watch is slow to start or its events come late. Before, a machine added to `daemon.json` right after the daemon started could link over plain ssh and then wait out a long backoff.

### CLI

#### Improvements

- `daemon.log` is now plain text with no colour codes, so `grep` finds its fields. The daemon now logs machines that connect, fail or lose their link, and panics with their thread and place. The app's log (stderr) now has daemon calls that fail or are slow, the text of error toasts, and images that cannot load.
- `daemon.log` now records plugin installs, updates and removals, each session create and state change, run starts and ends, the project and path of a failed Drive op, and the path of a config file whose edit was refused or fixed. The app's log names the command when a `ktrlr do` call fails or times out. A poll or a reconnect that keeps failing now logs its first failure and its recovery, not each try.

### Plugins

#### Fixes

- An edit to a plugin's `plugin.yaml`, a collection's `ktrlr-plugins.yaml`, a workspace manifest or a workflow file now applies within about a second on a busy computer, also when the file watch is slow to start or its events come late. An edit made while a plugin folder was being added to the watch could be missed before.

## [0.1.192] - 2026-12-09

### Drive

#### Features

- A `glossary` fence defines words that one Markdown body uses in a specific sense. It works in Drive documents, review summaries, task descriptions and comments, and inbox items, and draws as a definition list. In a task, review or inbox body, the first use of each term in each section gets a quiet underline that shows the term's definition on hover.
- [CLI only] A Drive project can keep a glossary: `glossary` fences in its `glossary.md` or under its `glossary/` folder, plus the machine's `shared/glossary.md` for terms every project sees. Agents look terms up with `ktrl glossary list`, `ktrl glossary define` and `ktrl glossary match`, which find the terms a plan or text uses. These work across every linked machine. Try it: `ktrl glossary list`

## [0.1.191] - 2026-12-09

### Sessions

#### Improvements

- The line under the Conversation View's message box now shows only the repo or workspace, the machine and the subagents. The letter badge, the branch, the changes and the checkout folder are gone: the status bar already shows the branch and changes. The line wraps onto a second row in a narrow pane instead of running into itself.
- While a turn runs, the agent's activity line (what it does, the turn's time and Stop) is now the transcript's last row, under the latest message. The band above the message box is gone, so the transcript scrolls right down to the box.

## [0.1.190] - 2026-12-09

### Sessions

#### Fixes

- A codex session or chat that the daemon starts now runs `codex --no-daemon`, as the new-tab menu does. Before, it joined your shared Codex daemon, and its commands ran as the terminal that first started that daemon, without the session's own `ktrl` access.
- Starting a stopped session brings its agent back in the Conversation View, resuming the same conversation, instead of switching it to a terminal. The view keeps showing the conversation while the session is stopped.

### Drive

#### Features

- An image in Drive now zooms and pans: pinch, Cmd+scroll or Cmd +/- zoom around the pointer, the top bar shows the level with Fit and 100% buttons, and 0 and 1 fit it or show it at 100%. Space+drag pans. A region comment drawn at any zoom covers the same image pixels, so comments, crops and the marked image stay right, and their boxes grow with the zoom. While an image is open, Cmd +/- zoom the image instead of the app.

### Cloud

#### Features

- Ktrlr Cloud draws `ktrlr-chart` blocks as charts too, with hover, legend toggles, zoom, a table view and the links to the data.

### Settings

#### Improvements

- Ktrlr no longer collects a usage report, and Settings has no Privacy page. It never had a server to send a report to. Mods lose `telemetry()`, and a `"telemetry"` key left in settings.json is ignored.

## [0.1.189] - 2026-12-09

### Drive

#### Features

- A `ktrlr-chart` block in a Markdown document now draws a line chart from data written into the block: several series, gaps, an optional area fill, nice axis ticks, a legend, an "As of" time and buttons that open the source. Agent feed cards show a shorter chart.

### Sessions

#### Fixes

- Stopping a session now stops its Conversation View agents too. The view shows them stopped instead of still working, and a command an agent was running ends with it instead of carrying on in the background.
- The Herdr phone app, `hc`'s picker and `hc ls` now name a session's terminals after the session, as the sidebar does (`api-auth`, or `api-auth / shell` when it has several), with the repo or workspace added when two sessions share a name. Before, they showed the checkout folder and a tab number (`ktrlr-9iijiy / 1`), and every chat in a workspace read the same.

### Inbox

#### Fixes

- A deleted inbox no longer gets items back from a workflow poll that was already running when you deleted it.

### Plugins

#### Fixes

- Fixing a plugin's MCP server in its plugin.yaml now always clears the problem on the workspaces that use it. Before, the old problem could stay until some other edit.

### Platforms

#### Fixes

- The Windows installer (`install.ps1`) now downloads Ktrlr from its GitHub release, like `install.sh`, and leaves herdr-core to the app, which installs its pinned core on first start. Before, it fetched both from Herdr's release server. Each release now carries `install.ps1`.

## [0.1.188] - 2026-12-09

### Sessions

#### Fixes

- Moving to a pane with the keyboard now focuses a pane in the Conversation View too, so typing goes straight to its message box, as in a terminal pane.

## [0.1.187] - 2026-12-09

### Sessions

#### Improvements

- [Backend only] A conversation now describes each permission mode it offers (`mode_info`: label, a short hint, whether Shift+Tab steps through it, and whether it lets the agent act without asking), from the agent's own adapter, in the same order as `modes`. Try it: `ktrl conversation show <session>`
- [Backend only] Tool calls in a conversation now say what kind of tool they are (`kind`: shell, read, write, edit, grep, glob, web, todo, agent or skill), decided by the daemon from each agent's own tool names, so a client no longer needs a table per agent. MCP and unknown tools have no kind. Try it: `ktrl conversation show <session>`

## [0.1.186] - 2026-12-09

### Platforms

#### Fixes

- The daemon's data folder (`~/.local/share/ktrlr`) is now private to you: each start sets it to 0700 and its databases, logs and backups to 0600. Before, other users on the machine could read tasks, memories, the inbox and session history.

### Sessions

#### Fixes

- A Claude or Pi session's own agent no longer picks up the conversation of a second agent opened beside it in the same folder when it moves to the Conversation View. Codex sessions already worked this way.

## [0.1.185] - 2026-12-09

### Chats

#### Improvements

- Files attached in the conversation view's composer now show as small pills above the text: a tiny thumbnail or file icon, the name shortened in the middle so its end stays, the full path on hover, and an x that shows on hover. Several files wrap as a row. `conversation.add_files {pane?, paths}` attaches files from a key, the palette or a script.

#### Fixes

- A chat whose workspace command starts with an environment variable (`FOO=1 claude`) now gets the same claude setup as a plain `claude`: its folder is marked trusted, and a lost conversation is not resumed. A pi command with such a prefix also keeps its resume.

## [0.1.184] - 2026-12-09

### Plugins

#### Fixes

- While a running chat holds a workspace in the old workspace root, the plugin migration no longer adds the root's skill packages and MCP servers to your plugin again on every reload as `<name>-root`, `<name>-root-2` and so on. It copies each one once, and a root MCP server now also moves into a plugin that has no `plugin.yaml` yet.
- On start, the daemon removes the extra `<name>-root-N` copies of a skill package or MCP server that v0.1.183 added that way, when they match the first copy. A copy you edited stays. `ktrl plugin migration` then lists each piece once.

## [0.1.183] - 2026-12-09

### Sessions

#### Fixes

- After Claude reads a large image, the conversation view no longer shows Claude's own note about the image's size as a message from you.

### Chats

#### Features

- A chat that runs Codex can switch to the Conversation View and back. It keeps the thread Codex picks, and its terminal resumes that thread.

### Plugins

#### Features

- Every workspace, workflow, mod and layout now belongs to a plugin, with a `<plugin>:<name>` id. On each machine, the daemon moves the loose pieces once: the old workspace root, the own workflows folder, the root MCP servers and skills, and your own mods and layouts go into your plugin (the old default plugin, else `personal`), and the old default plugin's pieces get their new ids in place. Chats, schedules, job switches, tags and memories keep working. It backs up first, waits for a running chat to end before it moves that workspace, and `ktrl plugin migration` shows what moved. Once it is done, an `agent_workspaces.root` that comes back into `daemon.json` shows as a warning on the daemon.json row of `ktrl doctor`.

#### Improvements

- New workspace and New workflow no longer offer "No plugin": they start on the plugin you used last on that machine, or its only plugin, and Create waits until a plugin is chosen. An old bare id such as `ktrl workflow get mealie` says which id it has now.

## [0.1.182] - 2026-12-09

### Sessions

#### Features

- A second agent opened beside a session's or a chat's agent gets its own Conversation View: its pane menu offers the switch, the pane switches on its own, it shows as its own row in the session tree, and closing it ends that agent.

## [0.1.181] - 2026-12-08

### Sessions

#### Features

- [Backend only] Each agent terminal of a session can have its own conversation view, not only the session's own agent. A second claude or pi opened beside it starts with its own conversation, so its view never picks up the other agent's. The conversation ops take the agent terminal's name, the view comes back after a daemon restart, and `ktrl conversation close` ends an extra agent's conversation. Try it: `ktrl conversation close <session> <terminal>`

#### Fixes

- Moving a session's agent to the conversation view no longer closes a second agent opened beside it in the same session. Only the session's own agent moves, and a busy second agent no longer holds the switch.

## [0.1.180] - 2026-12-08

### Drive

#### Fixes

- Drive opened before its daemon answers shows Loading, not an error with Retry, and loads once the daemon connects. A project that no machine has says so in the tree and the memory list, instead of an error and a list that never loads.

### Plugins

#### Features

- New workspace and New workflow ask which plugin to make it in, and `ktrl workspace create` and `ktrl workflow create` take `--plugin`.

## [0.1.179] - 2026-12-08

### Plugins

#### Features

- [CLI only] `ktrl plugin migration` lists what the coming drop-default migration will move on a machine. Nothing moves yet.

### Memory

#### Features

- A memory in Drive shows how often recalls, searches and shows returned it, and the newest of those calls with a link to each session. The filter `is:unused` lists active memories that nothing returned in 60 days, each with Retire beside it.

#### Improvements

- [CLI only] `ktrl memory uses` keeps the last 90 days, at most 200 per memory, so the database stays small. The use counts on each memory keep every use.

## [0.1.178] - 2026-12-08

### Memory

#### Features

- [CLI only] Recalls, searches and shows answer the use they recorded. `ktrl memory feedback <id> used --use <use id>` says a memory helped, and `ktrl memory uses` shows that feedback on the use.

## [0.1.177] - 2026-12-08

### Memory

#### Features

- [CLI only] `ktrl memory uses <id>` lists the recalls, searches and shows that returned a memory, newest first. A read from another machine counts on the memory's machine, under the session that asked.

#### Improvements

- Agents can approve memories. An approval shows who gave it: a person by name or an agent by its session.

## [0.1.176] - 2026-12-08

### Sessions

#### Fixes

- A session whose agent command holds `--continue`, `-c` or `--resume` no longer fails to start ("--session-id cannot be combined with --continue"). Ktrlr drops them, and Settings > Agents flags the profile.

### Chats

#### Fixes

- A chat opens again in a workspace whose skill folder held a broken link that ktrlr had installed. It failed with "File exists (os error 17)". ktrlr now replaces any link, file or folder at a skill path it installed, and leaves an entry it did not install alone, with a problem that says so.

### Plugins

#### Features

- Settings > All plugins shows when an installed plugin has an update, on its row, its page and its source, with a Check for updates button. Each machine checks its own installs a minute after its daemon starts and every 6 hours, or on `ktrl plugin check_updates`.
- Settings > All plugins > Sources has Add collection. Pick the machine, then type or choose the folder that holds the collection's `ktrlr-plugins.yaml`.

#### Improvements

- Agents can now add and remove plugin collections, install, update, pin and remove plugins, trust sources and sign in to Ktrlr Cloud. These ops no longer refuse an agent's session.
- Plugin secrets are gone: `type: secret` inputs, `ktrl plugin secret`, and the masked field in Settings. ktrlr keeps no secrets, and plugins read tokens from the environment the person provides (shell, `op run`, sops/age).

#### Fixes

- Switches on the plugin pages take on the first click. Plugin, job and on/off input switches showed the old state after a change, a job you turned on stayed in Needs you, and Update, Remove, Trust and inbox picks waited for another change to show.

### Workflows

#### Features

- Run now for a workflow's `chat` or `session` node that a `cron` source feeds: Run now in the workflow row's menu, or `ktrl workflow run <workflow> <node>`, starts it at once with the cron's message for this minute, even when the workflow is off or the node is at `max_live`. The row's tooltip says when its cron is next due, and `ktrl workflow list` shows each cron's next three due times.

#### Improvements

- A schedule's fire and a workflow node's start record the same run kind, `unattended.start`, so the Runs page and `ktrl run list --kind unattended.start` show every unattended chat and session together. Runs recorded before keep their old kinds, `chat.schedule` and `workflow.start`.

#### Fixes

- A workflow whose `cron` source feeds a `chat` or `session` node no longer starts a chat for a due time that came while the workflow or its plugin was switched off, when you switch it on again.
- A `cron` due time that finds a `chat` or `session` node at its `max_live` is skipped, as a workspace schedule's fire is. It used to start late once a chat ended, or be lost to the next due time.

### Memory

#### Features

- Memories count how often a recall, search or show returns them. `ktrl memory show` and `ktrl memory list` answer `recalled_count`, `last_recalled_at` and the count for each op.

### Settings

#### Improvements

- Release notes group each release's changes by the area they touch, such as Plugins or Cloud, then by Features, Improvements and Fixes: in Settings > Updates, What's new and on the website. Releases from before this one keep their old layout.

#### Fixes

- Number steppers in Settings, such as Drive > Reader, no longer stretch across the row. They fit their value and sit at the right, like the switches.

## [0.1.175] - 2026-12-08

### Features

- What it adds on a plugin's Settings page lists the skill packages of its `skills.yml`, each with the skills it selects. `ktrl plugin pieces` lists them as `package` pieces.
- The built-in ktrlr plugin's Settings page has What it adds too: its Ktrlr workspace, which opens from there, and its skill packages. A Ktrlr workspace you removed on a machine stays listed, with how to bring it back.
- Settings has a Browse sources page under All plugins. Type a git URL, `github.com/owner/repo` or folder, or pick a source a machine already knows, and it lists what the source offers with Install, Open for a plugin already installed, or why one can't install. Pick the machine to install on. An install from a source that machine doesn't trust yet waits on the page with what it adds until you choose Trust and install. Sources on All plugins has a Browse button for each source.
- You can delete a document from Ktrlr Cloud: `ktrl cloud delete <project> <path>`, or Delete from cloud in a document's menu on the web. Its link, comment threads and search entry go with it, and its room in the quota comes back. The file in the Drive stays, and the next push uploads it again. `ktrl cloud status` marks an upload the server no longer holds as `missing`, and a push never skips one. A full quota now says to delete documents.

### Improvements

- Ktrlr Cloud's project picker groups projects as the desktop Drive does: Repos, Workspaces, Shared, Personal. A workspace shows by its folder's name, and a project's page names its kind beside its machine. The hub sends each document's project kind when it pushes. Projects that only an older ktrlr pushed group under their machine until one of their documents changes and goes up again, or `ktrl cloud push --force` sends it.

### Fixes

- One Esc closes Ktrlr Cloud's search palette (Cmd+K), with or without text in its field. Chrome took two.
- A plugin's inputs list in the order its `plugin.yaml` writes them, on its Settings page and in `ktrl plugin input list`, instead of by key.

## [0.1.174] - 2026-12-08

### Features

- Plugin inputs take `about`, `options`, `min` and `max` in `plugin.yaml`. A plugin's Settings page shows the about line and a number's bounds, and an input with options is a picker instead of a text field. A value outside them is refused. A value a machine set earlier that no longer fits says so on the page, and the default applies.

### Improvements

- Ktrlr Cloud has a page for every project and folder. The home lists every project with its machine, documents, last push and links, then the 10 latest pushes. A project or folder shows its folders and documents in a table with kind, last push, version and link; a click on a column header sorts it, and the browser keeps the sort. Each row has Share and a menu: open, open in a new tab, copy its link, share, copy the share link and stop sharing. Breadcrumbs lead back up, and a folder's name in the tree opens its page while the arrow beside it folds it. Every page has its own link (`/drive/<machine>/<project>/<folder>`, `/shared`) that survives a reload and a sign-in. A folder link that holds nothing now says so and links to the nearest folder that does.
- Ktrlr Cloud's tree has a Search documents field under the project picker. It searches the shown project only, and its hits (title, path and the matching text) take the place of Shared links, Recent and Files. Up and Down move through the hits, Enter opens one, and Esc brings the tree back. Picking another project drops the old hits and searches the new one. The bar's search still searches everything.

### Fixes

- On a plugin's Settings page, each inbox key's selector shows the inbox it points at instead of "Inbox". An unbound key reads "Choose an inbox...", and an inbox that is gone or a key the plugin no longer declares shows as a warning.

## [0.1.173] - 2026-12-08

### Features

- A plugin's Settings page has a What it adds section: its workspaces, workflows, skills, MCP servers, mods, layouts and commands on the picked machine, each with an Open where the app can open it. Problems with those pieces link there. `ktrl plugin pieces <plugin> [--machine box]` lists the same.

### Improvements

- Ktrlr Cloud's documents list is now a tree like the desktop Drive's. A project picker at the top switches between projects; the same project on two machines shows as two entries. Under it are Shared links with their count, Recent with the project's 8 newest documents, and Files with folders that fold. The arrow keys move a cursor through the tree without opening documents, and Enter opens one. Opening a document shows its project and unfolds its folder. When the list can't be read, the last tree stays and a strip at the bottom says so. On a narrow screen the tree opens as a drawer from a Files button.
- Agents may now run `ktrl plugin new`: an agent in the Ktrlr workspace makes the plugin it drafts itself. `ktrl plugin add`, collections, installs, trust and secrets stay yours to run.
- Settings > Updates lists every release's notes under the update section, newest first: the installed version is marked, and a release past it stands out. What's new opens that page at the notes instead of a separate window; a release with a spotlight still opens its window once after an update.

### Fixes

- A plugin that leaves its collection, or an inbox key renamed in `plugin.yaml`, no longer keeps its inbox locked. Its binding lists as orphaned in `ktrl plugin binding list`, another plugin or key can take the inbox over with its items, and `ktrl plugin binding unset` releases it.

## [0.1.172] - 2026-12-08

### Improvements

- The Ktrlr Cloud API lists the account's projects with `GET /api/v1/projects`: each machine and project with its document count, newest push and live links, in pages. `GET /api/v1/documents` and `GET /api/v1/search` take `machine` and `project` to keep to one source, and each listed document carries its live link (`link`, null without one).
- In chat views a skill's SKILL.md no longer prints as a message. A Skill tool call or a typed `/skill` is one row with the skill's name, arguments and description, folded, and it opens to the skill's Markdown. This covers claude and pi chats, and older chats read back the same way.

## [0.1.171] - 2026-12-08

### Features

- Type `/setup` in a Ktrlr workspace chat for a guided first run. The agent checks what already works, then goes through what is left one step at a time: health checks, agent CLIs and their wiring, repo folders, other machines, where things live, features, keys and theme, and a first workspace or plugin. It skips what is done and tells you the commands only you may run.
- Every file a plugin author writes has a JSON Schema with a description on each key: `ktrlr-plugins.yaml`, `plugin.yaml`, `agent-workspace.yaml`, workflows, `skills.yml`, `actions.yml` and `mod.json`. They are generated from the types ktrlr reads the files with, kept in `api/schemas/`, and written into the built-in plugin's `schemas/` folder, so an editor with the YAML language server completes and checks a file as you type. The `ktrlr-plugins` skill says how to point a file at its schema and validate a draft.

### Improvements

- In Ktrlr Cloud the documents list and the comments column resize from their edge: drag it, use Left and Right on the focused edge, or double-click it (or press Home) to go back to the default width. Each keeps its width in the browser.
- A plugin can have a `title` in `ktrlr-plugins.yaml` (`title: GTM`). Settings shows it in the page list, All plugins and the plugin's page, the page list sorts and filters by it, and toasts and `ktrl plugin list` carry it. The id stays the same, so nothing keyed by it moves. When two plugins have the same title, Settings adds each one's id after it. Scratch reads as Scratch without a title of its own.
- The website has a Release notes page built from the changelog at each deploy: one card per release with its Features, Fixes and Improvements, grouped by day, newest first, with a link to each version and its GitHub release, a jump list, and a filter by words and section. The old Changelog page sends readers there.

## [0.1.170] - 2026-12-08

### Features

- The Ktrlr workspace has a `ktrlr-plugins` skill that walks an agent through drafting a plugin: the collection entry, `plugin.yaml`, workspaces with schedules, workflows, mods, skills and commands, how to test each piece on this machine, and which commands only the person runs. The guide's plugin reference moved into it from `ktrlr-daemon`, and the mods guide shows how to write and check a mod inside a plugin.

## [0.1.169] - 2026-12-08

### Features

- `ktrlr-cloud accounts disable`, `enable` and `delete --yes` let a Ktrlr Cloud operator lock an account out at once or remove it with its documents. A deleted person's comments on other people's documents stay, shown as "someone".

### Fixes

- Ktrlr Cloud keeps its data folder `0700` and its database files `0600`, stores sign-in codes only under a keyed hash, and removes a sign-in mail once it is sent. A browser session now ends 90 days after sign-in at most, and the account page can sign out every other session. `/healthz` no longer shows database errors. On https the app sends HSTS and a Permissions-Policy, and the log warns when `trusted_proxies` is empty or `dev_log_mail` is on. Shared Markdown shows only inline images, and diagrams get a second sanitize pass with their CSS kept inside the diagram.
- Ktrlr Cloud link readers who are not signed in no longer see a commenter's email name or a token's name. They see the name the person set, or else `Owner` or `Reader` with a short code that stays the same within the document, and agents' comments carry the badge `agent`. Document titles are one line of at most 1,024 bytes and token names at most 64 characters, and paths, titles, display names, token names and agent badges with bidi control characters are refused, so a name cannot pass for another.
- Ktrlr Cloud holds each account to a quota of 2,000 documents and 512 MiB of document text, set by `quota` in `cloud.json` and applied without a restart; a push past it answers 413. Link reads, thread lists and search are limited to 300 a minute per client address, and search to 60 a minute per account, so one reader cannot slow the server for everyone. Document, share and thread lists come in pages. A search ignores one-letter words. A push removes only the content it replaced, and a flood of new addresses or emails can no longer reset someone's rate limit.

### Improvements

- A plugin problem that appears on any machine while Ktrlr runs shows a toast. Its Open button goes to the plugin's Settings page on that machine, at the section that fixes it.
- Links into a plugin's Settings page land on a section: `ktrlr do app.settings:plugin:<id>#<section>@<machine>` (or `anchor` and `machine` arguments) scrolls it to the top and marks it for a moment. Each problem on the page has a Go to link to the section that fixes it, and Open in Needs you goes there.
- `ktrl plugin list` and `ktrl plugin show` give each plugin problem the section of the plugin's Settings page that fixes it, and the `ktrlr do` target that opens it there on the problem's machine.

## [0.1.168] - 2026-12-08

### Fixes

- `ktrl cloud logout` revokes the hub's token on the Ktrlr Cloud server before it deletes the token file, so a copied token file stops working. The file goes even when the server cannot be reached, and the reply says the token is still live there. New tokens from the account page and `ktrlr-cloud accounts token create` expire after 90 days unless you pick otherwise (`--expires never`).
- A Ktrlr Cloud HTML document that moves its own frame to another address is closed, with a note and a way to show it again, and the reader sends it nothing more. A line above every HTML document says whose page it is and where it runs. The reader also limits how many messages a page can send each second and keeps the Comment button inside the page's frame.

## [0.1.167] - 2026-12-08

### Fixes

- Ktrlr Cloud refuses a sign-in address longer than 254 bytes, or one without a single `@`, before any other check, and a sign-in request over 4 KiB. One request with a very long address could crash the server. Policy globs need an `@`: write `*@example.com`, or `*@*` for every address.
- A Ktrlr Cloud push that rewrites a large document with comment threads no longer uses memory without bound or holds up other requests while it moves the threads. Over 100,000 changed lines or 2,000 line edits, threads in the changed part find their place by their quoted text.
- Ktrlr Cloud answers every failed sign-in code the same way and no longer says how many tries are left, so the answer never tells which addresses can sign in. A code request answers before the server checks the address, so the response time does not tell either.
- Ktrlr Cloud counts sign-in code requests and wrong code tries per address and email, so someone else cannot use up your code requests or burn your code with wrong guesses. Each address gets 3 codes an hour and 10 checks per 10 minutes for one email, and 5 wrong tries at a code. One email gets at most 10 codes an hour and 50 checks per 10 minutes, and a code goes after 25 wrong tries in all.
- A Ktrlr Cloud HTML document's frame address stops working as soon as its owner signs out or revokes the token that opened it, instead of serving the private page for up to 12 hours. Frame addresses no longer show in the server's trace log.
- Opening Settings at a section while Settings is already open (`ktrlr do app.settings`, a toast's link, the Look shortcut) goes to that section instead of closing Settings.
- The chat composer's +, model and permission controls sit on the send button's bottom edge.

### Improvements

- Each plugin has its own page in Settings, listed under All plugins: its switch, inputs, inboxes and Drive, jobs, and version and source, for one machine at a time with a picker of the machines that have it. All plugins lists each plugin once with where it is on and its problems, and opens its page.
- All plugins in Settings starts with Needs you: plugin and collection problems, sources that wait for trust and plugins and jobs that arrived by sync, each with its machine and one action. Below it, Installed has one row per plugin with a dot per machine, then Jobs by machine and Sources.
- Settings' page list has a Filter row: type to keep the pages whose title or plugin id matches, Esc to clear. Each plugin's entry counts its problems and what waits for you, and the Plugins heading sums them. The list starts wider, for longer plugin names.
- Settings' page list is regrouped: App (Setup, Look, Keyboard, Alerts), Machines (Machines, and Config, now called Paths), Core features (Features, Drive), System (Updates, Privacy) and Plugins last.

## [0.1.166] - 2026-12-08

### Features

- Settings > Alerts has a Toasts group: how many toasts show at once, how long they stay, and how old a notification can be and still pop up.
- Mermaid diagrams in Ktrlr Cloud open full page: click a diagram, press Enter on it or use its expand button. There a drag pans, the wheel, a pinch or the buttons zoom, `0` fits it to the window, and Escape closes it. Inline, a wide diagram keeps a readable size and pans with a drag instead of shrinking to a sliver.
- HTML documents in Ktrlr Cloud read as part of the page, as an artifact does: no frame or border, the page's own background out to the reader's edges, and as tall as the page, so the window scrolls it with no scrollbar of its own. Comment cards stand level with their highlights, and a click on a card scrolls the window to its highlight. A new push keeps your place.

### Fixes

- Tasks inside an epic or a parent task show in work order: a task blocked by a sibling comes after it, the rest oldest first. A plan made as one tree no longer shows its phases and steps in id order.

## [0.1.165] - 2026-12-08

### Features

- The Drive send dialogs suggest the likely agent first and pick it: the session the document is open beside, then sessions of the document's own project, each with its reason.
- At most three toasts show at once, with a "+N more" row that opens the notifications list. Toasts leave on their own after 8 seconds, or 16 for ones that need you, and a pointer on one holds it. Notifications that arrive late, after a reconnect or from another machine, go to the list without a toast. `notifications.toasts` in settings.json sets the numbers.

### Fixes

- Icons in a plugin's mods draw again. A plugin mod's `mods/<name>/...` asset paths, and its own view icon, now read from the plugin's folder.
- A workflow copied into a plugin no longer delivers its script items a second time when it takes over from the original. The copy finds the items the original made, and an item that ends leaves the inbox whichever of the two delivered it.

### Improvements

- Ktrlr Cloud uses the whole window: the document list and the comments stand at its edges and the document takes the rest, with its text kept at a reading width. The comments column shows only once a document has comments; start one with Comment in the document's header, next to Share, or select text as before.

## [0.1.164] - 2026-12-08

### Features

- Comment on text in Ktrlr Cloud HTML documents. Select text in a shared HTML page and press Comment (or `c`), as in a Markdown document: the thread's highlight is drawn in the page, a click on it opens the thread, and a click on the thread scrolls the page to it. Threads follow their text through a push, and go to Outdated when it is gone. `ktrl cloud pull_comments` brings them back with their lines like any other thread.
- Ktrlr Cloud shows HTML documents. The reader runs a pushed HTML page in a sandboxed frame from a second domain (`usercontent_url` in `cloud.json`), so its scripts work but cannot read your cookies or storage, reach the app, or use the network. A push reloads the frame, for the owner and for readers of a share link.

## [0.1.163] - 2026-12-08

### Features

- Roll an installed plugin back or forward from Settings > Plugins. Version on its row lists the source's tagged versions, newest first, with a check on the installed one. Picking another moves the plugin to it and pins it there, and asks first when that would stop its live chats.
- Answer Ktrlr Cloud threads in the Drive reader. Each thread's card has Reply and Resolve (Reopen once resolved). Reply opens a text box in the card: Enter types a new line, Cmd+Enter (Ctrl+Enter off macOS) posts it under your account. Each open thread's quoted text is highlighted in the reader, as your own comments are, and a click on a card scrolls to its quote. The cards follow the document's order, with comments on the whole document last. Works for documents on this computer or a linked machine.
- Settings > Plugins sets a plugin's inputs and inbox keys. Under each collection, Inputs lists every input on every machine with its value or default: Edit types a new value, a switch flips a yes/no input, and Use default drops the machine's own value. A secret input opens a dialog with a masked field that stores, replaces or removes it on that machine and never shows the value. Inboxes and Drive folders lists what each key points at on each machine and why one does not work, and an inbox key can point at another inbox of that machine, or a new one, from its picker.
- Settings > Plugins shows installed plugins. Each installed plugin sits under Installed with its source and the version it is pinned at, plus Update and Remove buttons. Remove asks first, and Update asks first when it would stop the plugin's live chats. A source with installs waiting for trust shows under Waiting for trust with what each plugin adds (workspaces and their agent, workflows and their node types, schedules, MCP servers, mods, skills, commands, and the plugins it needs), plus Trust and install and Dismiss buttons, for this computer or a linked machine.
- Plugins say what they need. `requires` in `plugin.yaml` takes a ktrlr version range (`ktrlr: ">=0.2.0"`) and the plugins it needs (`plugins: [feed@hay-kot]`). A plugin that needs a newer ktrlr does not load, and install and update refuse it before anything changes. A needed plugin the machine lacks shows as a problem on the plugin's row, with the `ktrl plugin install` command when the entry names its source, and the trust prompt lists what the plugin needs.
- Move a workflow into a plugin. Move to plugin... and Copy to plugin... in a workflow's or workspace's menu pick the plugin, and `ktrl plugin move workflow <id> --to <plugin>` puts the file in the plugin's `workflows/`, turns each inbox id into a key the plugin declares and binds to the same inbox, and moves its items, read marks, runs and switch with it, so nothing is delivered twice. `ktrl plugin copy` writes the same file and keeps the original; the copy starts switched off. `ktrl plugin move workspace <key> --to <plugin>` moves a workspace with its chats, schedules, memories and Drive folder, and `ktrl plugin copy workspace` copies its own files. Try it: `ktrl plugin move workflow wf-jb04e5vn --to homelab`
- Plugin secrets reach the plugin. Its commands and the chats in its workspaces get each stored secret as `KTRLR_INPUT_<KEY>`. ktrlr refuses to write a stored value anywhere: a workflow or workspace edit that holds one is refused, a workspace whose files would hold one starts no chat, and a prompt that holds one (from a workflow, a schedule or a fetched item) starts nothing. The refusal names the secret, never its value.
- [CLI only] Push Drive documents to Ktrlr Cloud. `ktrl cloud login --url <server>` takes a push token from stdin and keeps it in a file only your user can read. `ktrl cloud push <project> <path>` sends a Markdown or HTML document, from this computer or a linked machine: the hub reads it there and sends it, so the other machine needs no token. The server keeps one copy per machine, project and path, and a document you did not change is not sent again. `ktrl cloud status` shows the account and what you pushed. Try it: `ktrl cloud push box/drive/shared notes.md`
- Ktrlr Cloud reads your pushed documents. Signed in, you see them listed by machine and project, and the link `ktrl cloud push` prints opens the document in a reader styled like the ktrlr site, in dark or light. It renders GitHub alerts, task lists, `<details>` blocks, highlighted code with a copy button, mermaid diagrams, the `ktrlr-tree`, `ktrlr-calls` and `ktrlr-forge` fences, and front matter as a properties panel. Wikilinks and relative links open the other documents from the same project. Other raw HTML shows as text. On a phone the list and the reader take turns.
- Share a Ktrlr Cloud document with a link. Share in the reader's header makes a read link that anyone can open without signing in, with an expiry of never, 1 day, 7 days or 30 days. Copy puts the link on the clipboard, and you can change the expiry or revoke the link there. The shared page shows the document and your display name, never your email, machine or project. A revoked or expired link, and a link of an account that lost access, shows the same "does not open" page as a link that never existed.
- [CLI only] Share a Drive document from ktrl. `ktrl cloud share <project> <path>` pushes the document if Ktrlr Cloud lacks it and prints its read link, from this computer or a linked machine. `--expires 1d`, `7d` or `30d` sets an expiry, and sharing again keeps the link. `ktrl cloud unshare <project> <path>` revokes it, and `ktrl cloud shares` lists your live links. Try it: `ktrl cloud share box/drive/shared notes.md --expires 7d`
- Copy share link in Drive. A Markdown or HTML document's menu, in the tree and in the reader's top bar, has Copy share link: it pushes the document to Ktrlr Cloud if needed and puts its read link on the clipboard, for a document on this computer or a linked machine. It needs `ktrl cloud login` first, and a toast says why when it fails.
- Comment on Ktrlr Cloud documents. Select text in a Markdown document and press Comment, or comment on the whole document from the rail beside it. Anyone signed in can comment through a share link; a reader who is not signed in sees the comments and a Sign in link that brings them back. Threads line up with their highlighted text, take replies, and resolve, and a comment's author can edit or delete it. Comments made through an API token show the token's name as an agent badge. When you push a new version, threads follow their text; a thread whose text is gone moves to Outdated and comes back if the text returns. New comments, resolves and pushes show up on every open page without a reload.
- [CLI only] Ktrlr Cloud comments come back to ktrlr. `ktrl cloud pull_comments` copies the threads people wrote on your shared documents to the document's machine, so `ktrl drive comments` lists them next to your own comments, with the author, the quoted lines and whether the thread is resolved. `ktrl cloud reply` answers a thread and `ktrl cloud resolve` resolves or reopens it, for documents on this computer or a linked machine. An agent's reply shows its session name as the badge in the web. ktrlr pulls new comments every 5 minutes (`cloud.pull_minutes` in `daemon.json`), and with `cloud.inbox` set to an inbox id, comments by other people post an item there that links to the document. Try it: `ktrl cloud reply box/drive/shared notes.md th-1a2b "Done"`
- Search Ktrlr Cloud. Press ⌘K (Ctrl K off a Mac), `/`, or Search in the top bar, and type: your documents that match by title, path or text show up as you type, best match first, with the matched words highlighted and a few words of text around them. Arrow keys pick a result and Enter opens it. Above the document list, Recent shows your latest pushes and Shared links shows the documents with a live link and when each link expires.
- Run Ktrlr Cloud on your own server. A container image holds the `ktrlr-cloud` server with its web app and its own third-party notices, and `deploy/cloud` has a compose example with Caddy for TLS on the app domain and a second domain for shared HTML. The new Deploy Ktrlr Cloud page in the docs walks through the setup, settings, backups and a local trial. The image is not published yet: build it with `just cloud-image`.
- The Drive reader shows Ktrlr Cloud threads. Threads people wrote on a document's shared copy show in the comment column under a Ktrlr Cloud label, after your draft: who wrote each comment, an agent's session name as its badge, the lines and the quoted text. A resolved thread stays in place, faded. The column opens for a document that has only cloud threads.
- The Ktrlr workspace now comes from the built-in `ktrlr` plugin as `ktrlr:ktrlr`, along with the `ktrlr` and `ktrlr-mcp-only` skill packages, so every machine gets this version's copy instead of one seeded into your workspace folder. Deleting it on a machine lists it under `built_in.removed` in that machine's `plugins.json`, and it stays gone until you take the entry out. A workspace folder an older version seeded keeps its own Ktrlr workspace and its chats, and the built-in one starts removed there.
- Plugins can hold workspaces. A folder `workspaces/<name>/` with an `agent-workspace.yaml` in a plugin shows up as the workspace `<plugin>:<name>`, and a plugin listed by `path` whose folder has an `agent-workspace.yaml` at its top is one workspace `<plugin>:<plugin>`. Switching the plugin off on a machine hides its workspaces there. Workflows can start chats in them (`workspace: orchestration:orchestration`), and each gets its own Drive folder.
- `ktrl plugin add <path>` lists a folder from anywhere as a plugin and `ktrl plugin new <name>` makes an empty one in your collection; both switch the plugin on for that machine. Add existing folder in the workspace form now does `plugin add`, and `ktrl workspace add` is gone.
- Each machine picks which workflows and schedules it runs. Two Macs that share an iCloud workspace folder no longer race for a schedule through owner files: every workflow and schedule has a switch per machine, and it runs only where it is on. A workflow or schedule you make on a machine runs there; one that arrives by sync or a hand edit starts off and says it is new. Settings > Plugins lists each plugin's jobs with a switch per machine and where each one runs, and the workspace editor's Run here and Stop here flip the switch. Your current setup carries over at the first start: each schedule stays on the Mac that owned it, and `agent_workspaces.schedules` in `daemon.json` becomes switches. Try it: `ktrl plugin job list`, `ktrl plugin job set schedule:home#daily --on false`
- Plugins can hold workflows. Each file in a plugin's `workflows/` folder loads as the workflow `<plugin>:<name>` and starts off on each machine until you switch it on. A file that doesn't load shows as a problem on its plugin, and nothing is written into the plugin's folder. A slow command in one plugin's workflow no longer holds back another plugin's cron. Try it: `ktrl workflow list`, `ktrl plugin job set workflow:lab:sweep --on true`
- `external-workspaces.yml` is replaced by plugins. On first start each folder it lists becomes a plugin named after its folder (two `gtm` folders become `ktrlr-gtm` and `recipinned-gtm`), and its chats, schedule state, tags and memories move with it. A command override in `agent_workspaces.external` moves to `overrides` in `plugins.json`. The daemon copies the files and databases it changes into `migrations/` in its data folder first, then deletes the old file. Scripts that use the old `local/workspace/<folder path>` id keep working: it names the moved workspace, though lists show the new id.
- Plugin workflows carry no inbox ids or paths. A plugin's `plugin.yaml` declares its inboxes, Drive folders and inputs, and each machine binds them on its own: an inbox key takes over your inbox with the same title in the same folder, so its items and read marks stay, or makes a new one. A workflow delivers with `inbox: $inbox.alerts`, and its commands start in the plugin's folder with `KTRLR_PLUGIN_PATH`, `KTRLR_PLUGIN_STATE`, `KTRLR_INBOX_<KEY>`, `KTRLR_DRIVE_<KEY>` and `KTRLR_INPUT_<KEY>` set, so a script is `"$KTRLR_PLUGIN_PATH/scripts/items.sh"`. `ktrl plugin binding list` shows what each key points at on every machine, and `ktrl plugin binding set` picks another inbox or a new one. `ktrl plugin input list` and `ktrl plugin input set` read and set a machine's input values. Chats in a plugin's workspaces get the same env plus `KTRLR_WORKSPACE_PATH`, and a plugin's chat node names its workspace as `$workspace.<name>` and fills `{{inputs.<key>}}` and `{{inbox.<key>}}` in its prompt. A secret never goes into a prompt. A plugin's cron node can take its schedule from an input (`schedule: $inputs.when`), so each machine picks its own time. Try it: `ktrl plugin input set homelab gitea_repo me/infra --machine box`
- Plugins can hold mods. Each folder in a plugin's `mods/` loads as the mod `<plugin>:<name>` while the plugin is on for this computer, and switching the plugin off unloads it. Its data lives in `data/<plugin>--<name>`. A mod in your `scratch` plugin keeps its bare name and replaces a shipped mod of the same name. A broken `mod.json`, or a mod folder with no `main.js` or `link.js`, shows as a problem on its plugin and the plugin's other mods still load. Plugins can hold layouts too: a plugin's `layouts/<name>.json` is the layout `<plugin>:<name>`, and one with a `page` object is a page. A symlink in `~/.config/ktrlr/mods` or `layouts` that points into an enabled plugin goes away, and the mod's data, the layouts that show it and the layout's clicks move to the plugin's name. Try it: `ktrl plugin mod_roots`
- Plugins and workspaces define MCP servers. A plugin lists servers under `mcps:` in its `plugin.yaml`, and a workspace can define its own under `mcp_servers:` in `agent-workspace.yaml`. A workspace loads its own, its plugin's or another plugin's (`mcps: [solidcraft, homelab:grafana]`), and Claude's, Codex's and pi's config files all list them. Secrets and paths go in as `${KTRLR_INPUT_<KEY>}` and `${KTRLR_WORKSPACE_PATH}`, so no token or machine path lands in a workspace folder. A broken server shows as a problem on its plugin and on the workspaces that load it, and other plugins' workspaces stay clean.
- Plugins hold skills. A plugin's `skills/<name>/SKILL.md` files and the packages of its `skills.yml` install into its workspaces by name, and any workspace can take another plugin's skill or package as `<plugin>:<name>` (`skills: [solidcraft, feed:agent-feed]`), so a shared skill no longer needs a symlink or a copy in each workspace. When two plugins bring a skill of the same name, the workspace's own plugin wins, and otherwise the workspace says which two clash. A broken `skills.yml` shows as a problem on its plugin and on the workspaces that use it.
- Plugins put their commands on PATH. List them in `plugin.yaml` (`bin: [bin/ktrl-feed]`), and the plugin's workflow commands, the chats in its workspaces and the chats of workspaces that use one of its skills run them by name, so no install script or `~/.local/bin` link is needed. Only the listed files go on PATH, and a listed file that is missing or not executable shows as a problem on the plugin.
- [CLI only] Install a plugin from a git repository or a folder. `ktrl plugin install <plugin>@<source>[:<version>]` fetches only that plugin's folder, at its `<plugin>-v<version>` tag, as a read-only copy on one machine, and switches it on there. Its workspaces run in their own folder under `plugin-state`, so updates never touch your chats. A machine installs nothing from a source until you trust it there: the install shows what the plugin adds (workspaces, workflows, schedules, MCP servers, mods, skills) and waits for `ktrl plugin source trust`. `ktrl plugin update` moves to the newest tag or, with `--version`, any version (that is how to roll back), `pin`, `remove`, `catalog` and `versions` round it out. An agent asks you to run install, update and trust. Try it: `ktrl plugin install lab@github.com/acme/plugins --machine box`

### Fixes

- A reply or resolve from the app, or from `ktrl cloud` in your own shell, now shows on Ktrlr Cloud as yours. It used to carry the hub token's name as an agent badge. An agent session still replies under its own name. The server needs this release too.

- Settings > Plugins shows each plugin's folder under its name, and the built-in ktrlr plugin names its real folder (`built-in/ktrlr` in the data home) instead of `daemon`.
- An empty or deleted `plugins.json` no longer switches every plugin and job back to its default. An editor that saves in place empties the file for a moment, and the daemon could read it then. Now an empty file is a bad edit: the last good switches stay and `plugins.error` says why. A file you delete also keeps the last good switches until you write it again, and a switch you flip in the app or with `ktrl` meanwhile writes them back along with your change; write `{}` to reset them.

## [0.1.162] - 2026-12-08

### Features

- Plugins, part one. A machine loads plugin collections (`plugins.collections` in `daemon.json`; without it the daemon makes a default one with a `scratch` plugin). A bad index entry, a missing or unreadable folder, a broken `plugin.yaml` or a duplicate id shows as a problem on that plugin, and the others keep loading. A plugin that shows up later in a collection starts disabled, and `plugins.json` holds each machine's switches. The `scratch` plugin holds your workflows and the schedules of your workspace root: disabling it on a machine stops them there (chats that already run finish), and `workflow list` and `schedule list` say why. A workflow or schedule that fails shows as a problem on its plugin. Settings > Plugins lists every collection and plugin on each machine, with its problems and a switch per machine. Or try `ktrl plugin list`, `ktrl plugin disable scratch`, `ktrl plugin collection list`
- [CLI only] Plugin secrets. A plugin declares a token as an input with `type: secret` in its `plugin.yaml`, and each machine keeps the value to itself, in a file only your user can read on macOS and Linux. `ktrl plugin secret set` reads it from stdin, so it never shows on a command line; `ktrl plugin secret list` shows which keys have a value, never the values. Plugins get the values as env in a later step. Try it: `echo "$TOKEN" | ktrl plugin secret set homelab grafana_token`

### Improvements

- Every page tab keeps its own panes. Code, Chats, Inbox, Workflows and your other views each show what you last opened in them, with its tabs, splits and focus, and switching tabs swaps the panes along with the sidebar. A new tab opens the first item of its own sidebar instead of the session the other tab showed. What each tab shows survives a restart.

## [0.1.161] - 2026-12-08

### Features

- [CLI only] `ktrl piece rename workflow|workspace <from> <to>` changes a workflow's id or a workspace's folder name and takes everything with it: inbox items and read marks, tags, schedule state, chats, memories and the workspace's Drive documents. It backs up the databases first. It refuses while the workflow has live sessions, or while the workspace has chats you could still resume, and names them. Try it: `ktrl piece rename workflow wf-old wf-new`

### Improvements

- Sessions and Chats read more calmly. A repo or workspace is a quiet muted label, without a letter tile or count, and each group keeps its space above it. Sessions sit a little in from their group's label, and a session's colour square moves to the end of its row. Group colours and the group Color row are gone.

## [0.1.160] - 2026-12-08

### Improvements

- Your own messages in the conversation view render Markdown like the agent's answers: lists, inline code, code blocks with their header, links and tables. Line breaks you type stay, and a short message keeps a short bubble.

## [0.1.159] - 2026-12-08

### Improvements

- Sessions and Chats line up in two columns instead of boxes: each repo or workspace group has its letter tile and each session its colour square in the same slot, so every group and session name starts on one edge. Group names are one colour, and each group gets a little room above it.
- Group colours are back: right-click a repo or workspace group, or use its ⋮, for a Color row. A picked colour fills the group's letter tile; every other tile stays neutral. `group.color` sets it from a command.
- Drive's Memories row is the first row of the tree and scrolls with it, with a lightbulb instead of a bookmark, so it no longer looks like a pinned folder holding the documents under it.
- One broken piece no longer takes others down with it. A bad entry in `external-workspaces.yml` or a workspace root that can't be read shows as a problem on its rows, and the other workspaces stay listed. A slow `exec` source no longer holds back the other workflows, so a `cron` with `missed: skip` fires on time. A crash in one workflow source or schedule shows as its error, and the rest keep running. A workflow's `.error` file is now kept in the data home instead of next to the workflow. A shipped mod that can't be updated is reported, and the other mods still update.

### Fixes

- A session's terminals and panes sit one level under its name again, with or without a colour square, instead of under the square.
- A stopped session's Start button sits evenly beside + and ⋮, without a gap.

## [0.1.158] - 2026-12-08

### Features

- [CLI only] An agent can post an item to an inbox with `ktrl inbox item post <inbox> <title>`, with an optional url, Markdown body and key. Posting again with the same key updates that item instead of adding another. Try it: `ktrl inbox item post <inbox> "Swept old sessions" --key weekly-sweep`

### Improvements

- The conversation composer is one box with its controls inside: the `+`, the model and mode chips, and a send button with an up arrow. A quiet line under it shows the repo or workspace, the machine, the branch, the changes, the subagents and the folder. It replaces the side card, so the conversation takes the pane's full width.
- Repo and workspace groups in the sidebar no longer take a colour: the Color row of a group's menu and `group.color` are gone. A group's name is the size of the session names, in bold, and a session's colour square is back left of its name, with its slot kept so every name starts on the same edge.

## [0.1.157] - 2026-12-08

### Features

- A workflow can start a code session: a `session` node clones a remote built from each new message, with an optional agent, prompt, tags and task to assign, at most `max_live` at a time (default 3).
- A workflow can start a chat: a `chat` node starts an unattended chat in an agent workspace for each new message, at most `max_live` at a time (default 1). With a `cron` source it runs a workspace prompt on a schedule from a workflow.

### Improvements

- Each repo in Sessions and each workspace in Chats is its own rounded box, with its name larger and bolder and no count or letter mark. A colour picked for a group tints its name, and a session's colour square moves to the end of its row, so every session name starts on the same edge.

## [0.1.156] - 2026-12-08

### Features

- A workflow can start from a schedule: a `cron` node emits one message per due time of a five-field cron expression, with `missed: skip` to drop a time the daemon slept through. Wired to a deliver node, the inbox holds the newest due time.

### Fixes

- A claude conversation waiting on a Stop hook keeps it: a new effort is refused until the hook answers, and switching to the terminal view asks first, since either ends the hook before it can wake the agent. (Experimental.)

## [0.1.155] - 2026-12-08

### Fixes

- A codex conversation loads its earlier turns page by page, as current codex expects, and an older codex that refuses the newer resume options keeps its conversation instead of starting a new one. (Experimental.)

## [0.1.154] - 2026-12-08

### Fixes

- [CLI only] `session.read` on a codex conversation shows its earlier turns before anyone opens the conversation view, instead of only what the daemon saw since it started. (Experimental.) Try it: `ktrl session read <session>`

## [0.1.153] - 2026-12-08

### Features

- The Memories page has a filter over its list: by scope, kind, status, author (agent or person), tag, machine, approved or private, and words in the title.
- A memory whose cited quote left its file shows Stale on the Memories page (`is:stale` finds them), and Edit takes its cites so a person can fix it. `ktrl memory list`, `search` and `show` report `stale` too, checked against the repository's main folder on the memory's machine.
- The conversation view's feed has a scroll bar, the same as other scrolling panes: it follows the feed while text streams in and when you jump to the latest, and dragging it scrolls. (Experimental.)

### Fixes

- [CLI only] `session.read` on a session in the conversation view answers the conversation's last lines and the agent's status, not "no terminal", so an orchestrator can follow what the agent does. (Experimental.) Try it: `ktrl session read <session>`
- A claude chat in the conversation view shows when a Stop hook wakes it: the hook's feedback shows as an event and the chat reads working until that turn ends, as it does in the terminal. (Experimental.)

## [0.1.152] - 2026-12-08

### Features

- The Memories page shows a memory's score and feedback under its body, and a person can mark it Accurate or Wrong with an optional note.
- The conversation view has a side card: the session's machine, Open in editor, the branch, Changes +N -N (opens the diff view) and the conversation's subagents with their status. It resizes from its edge, and the header's card button hides it. `file.edit` with a session and no path opens its checkout. (Experimental.)
- The Memories page lists a memory's changes under History, and Restore before this undoes a change and every later one.
- Move or copy on the Memories page moves a memory to another scope on its machine, or copies it to another machine with a link back to the original.

## [0.1.151] - 2026-12-07

### Features

- Comment on a whole element of an HTML document in Drive: turn on the crosshair in the reader's top bar and click an image, a table or any element. Links don't open while it is on, and Esc turns it off. `c` now comments on a selection in an HTML page too.
- New memory on the Memories page adds a memory where it applies: the shown project's scope, or any other Drive project's (a repository, a workspace, a machine's global scope, or your own, which can be private), on that project's machine.
- The conversation view's composer completes as you type: `@` lists the session's files and folders (changed ones first), and `/` lists the agent's own commands and skills with their descriptions, for claude, codex and pi. (Experimental.)

## [0.1.150] - 2026-12-07

### Features

- The Memories page gives a person the controls agents have: edit a memory in place, approve it as verified, retire or restore it, and delete it after a confirm.
- A person can approve a memory as verified, in the Memories page or with `ktrl memory approve <id>` (`--remove` takes it back). Agents cannot approve. An approved memory shows Verified everywhere it is listed and `approved` in lists, search, recall and show, and recall ranks it above unapproved ones.

## [0.1.149] - 2026-12-07

### Features

- The conversation view's composer attaches files and images: a + button opens the file picker, and you can drop files on the conversation or paste them with Cmd+V. They show as chips with a thumbnail for images, and go to the agent through its own CLI, also on another machine. Files up to 8 MiB each; they are deleted with their session. (Experimental.)
- Comment on an HTML document in the Drive reader: select text on the page and click Comment, as in a Markdown document. The page marks each comment, the column follows the marks, and a comment whose text left the page shows as Outdated. macOS only, where HTML renders as a page.


## [0.1.148] - 2026-12-07

### Features

- Drag a session or chat in the sidebar to reorder it within its repository or workspace. The order is kept on the group's machine, so every window shows it. Terminals under a chat drag too, as they do under a session.

### Fixes

- The conversation view's model chip works before you send the first message: the agent starts when the view opens, so its models are there at once. While the chip can't open yet, its tooltip says why. (Experimental.)

### Improvements

- The zzz on a stopped session or chat is quieter: a smaller, thinner mark in a fainter tone.
- Edits in the conversation view show their changed lines as the diff view draws them, with syntax colours and context, for every file a Codex change touches, and a code session's edits link to its diff view.
- The conversation view's composer is a single line that grows as you write, with a send button inside it and the hint, model and mode under it. The space under the last message scrolls with the conversation. (Experimental.)

## [0.1.147] - 2026-12-07

### Features

- [CLI only] Comment on an HTML document in Drive: `ktrl drive comment` takes `--quote` with the text as the page renders it and `--selector` for its element, and the agent's feedback names both, with the source lines when the source has the quote. Try it: `ktrl drive comment <project> plans/page.html "Say per seat" --quote "Pro plan" --selector "#pricing"`

### Improvements

- Code blocks in conversations, Drive and Markdown bodies have a header with the language, Copy and, when a line runs past the block, Wrap. Long lines scroll sideways instead of wrapping.
- Code in conversations, Drive and diffs tells more apart: storage words, tags, attributes, escapes, operators and punctuation get their own colours, and a theme can set each one (`syntax_*` in `colors`).
- [CLI only] `ktrl mcp --tools core` now serves the pin, notification and tag tools, so a client without coding agents can pin, notify and tag. Try it: `ktrl mcp --tools core`

## [0.1.146] - 2026-12-07

### Features

- The conversation view shows the agent's model and effort in a chip in the composer and lets you change them, for claude, codex and pi. They carry over when you switch to the terminal and back. (Experimental.)

### Fixes

- A session's or chat's Tasks pane keeps its own search and its list or board choice through a restart or an update. It used to come back with the session's default search.

### Improvements

- A mod's view kind can use an icon file from its own folder, or any shared ui icon. A name that matches nothing shows the plain page icon, and `ktrlr check` warns about it.

## [0.1.145] - 2026-12-07

### Features

- Settings > Config lists every file, folder, binary and database ktrlr uses, for this computer or any connected machine: the app, ktrl and herdr-core binaries with versions, the config files and folders, each database with its size, the socket and logs, and the Drive root. A missing file shows Missing. Each row copies its path, and on this computer reveals it in Finder. `ktrl daemon paths` answers the same.

## [0.1.144] - 2026-12-07

### Features

- Stopped sessions and chats sort to the bottom of their repo or workspace group, below the running ones, and show a dim zzz at the right end of their row.
- Pick a colour for a repo group in Sessions or a workspace group in Chats: right-click the group, or use its ⋮, for a Color row. The colour stays with the repo or workspace on its machine, and `group.color` sets it from a command. A group with no colour shows a neutral letter mark instead of one picked from its name.
- Drop files or folders from Finder onto a Drive folder, or paste copied files with Cmd+V, to copy them into Drive. They go to the project's machine, so a remote project takes them too, and a taken name gets a number instead of failing.
- Drag a document or folder in Drive's tree onto a folder, or onto the Files heading, to move it there. The toast that follows has Undo.
- The conversation view keeps the agent's permission mode when you switch to it or back to the terminal, including a mode you picked with Shift+Tab in the terminal. A chip in the composer shows the mode and lets you change it, and Shift+Tab in the composer steps through the everyday modes. Bypass and full access show in the warning colour. (Experimental.)

## [0.1.143] - 2026-12-07

### Features

- A session's Color menu offers 14 colours in two rows: red, orange, yellow, lime, green, teal, cyan, sky, blue, indigo, violet, magenta, pink and slate. Each theme has a dark and a light shade of each. Colours picked before still show.
- Repo groups in the Sessions section and workspace groups in Chats lead with a letter mark in the group's colour, the name in full brightness (a repo's owner dimmed) and a count. Each group's colour comes from its name until you pick one.

### Fixes

- Stopping the chat you are looking at keeps it on screen, with its Start and Delete buttons. The window used to move to the next session in the list, often another chat of the same workspace, and the next close or delete then stopped that chat instead.
- [CLI only] `ktrl events --topic memories` works. The daemon sent that topic, but the CLI refused the name. Try it: `ktrl events --topic memories`

## [0.1.142] - 2026-12-07

### Fixes

- A session in the Conversation view keeps its agent's icon, name and status in its sidebar row and its tab, as it has in the terminal, instead of "Conversation" with a speech-bubble icon.
- A side panel's resize edge no longer lights up or starts a drag through Settings or another dialog or popup on top of it.

### Improvements

- A focused pane's border is a softer amber. Themes can set it with the `pane_focus` token.

## [0.1.141] - 2026-12-07

### Features

- Tool runs in the Conversation view are calmer. A run line has no rule under it and starts where the reply text starts, and its cards and their contents share one indent. While a run works, its line says what it did so far and the status line below names the current step. A failed call tones the line red at the same size, with no badge. File paths read relative to the session's folder, and the full path shows on hover. The feed ends with more room above the status line and composer.

### Fixes

- Folded inbox folders stay folded in the Inbox view, and an empty folder shows there. The view's own `kind:inbox` filter opened every folder and hid empty ones, as a search does.

## [0.1.140] - 2026-12-07

### Features

- Drag an inbox or a folder in the Inbox section to reorder it, or drop it into a folder, and the daemon keeps the order. `ktrl inbox update` and `ktrl inbox folder update` take `--before`.
- The Conversation view answers an agent's questions in place. Claude's AskUserQuestion and codex's request_user_input show as a card with the question, its options (one or several), an Other field and Answer or Skip. Once answered, the card becomes one line with the answer. `ktrl conversation answer` takes `--answers` for the same thing.
- An interrupted turn in the Conversation view ends with a centred "Interrupted" divider.
- Subagents in the Conversation view stay in their run: the run line reads "Waiting on 2 subagents" while they work, and each subagent is a card whose own steps and final report show when you open it, instead of being mixed into the main conversation.
- Spacing in the Conversation view is the same everywhere. Your messages have the same space above and below them, and the last message sits the same distance from the composer.

## [0.1.139] - 2026-12-07

### Features

- Settings groups its pages under headings: General (Setup, Look, Keyboard), Features (Features, Drive), Machines, Notifications (Alerts) and System (Updates, Privacy). Up and Down walk every page across the groups.
- Inbox folders with something inside show a chevron and fold. A click on the row, or Left and Right with the keyboard, closes and opens it, and each machine remembers which folders are closed.
- A `<details>` block in Markdown draws closed with a triangle beside its summary, as on GitHub, and a click opens it. Renovate's release notes in inbox items fold away this way.
- Inbox folders nest. A folder's menu has New folder inside... and Move to folder..., and the Inbox section indents each folder's inboxes and folders under it. Deleting a folder moves what it held up one level instead of out of every folder. `ktrl inbox folder create|update` take a parent.
- The Conversation view folds each run of tool calls and thinking into one dim line ("Worked for 20s", or what it did), with a spinner and the live step while it runs. Opened, each call is a card with an icon and a plain header: a shell command shows its description, then the command and its output in terminal blocks with copy buttons; an edit shows a small diff; a todo list shows as a checklist. Hover an answer to copy its Markdown or plain text.

## [0.1.138] - 2026-12-07

### Features

- Sent reviews leave Drive's comment column and image boxes once they are sent. They stay in the database, and the clock next to Send or the Sent reviews switch at the column's foot shows them again, read-only. Clear draft at the column's foot discards the whole unsent draft after a confirm, and keeps it as a dismissed review (`ktrl drive discard_comments`).
- The Conversation view reads in a centred column, like the Drive reader. Settings > Look > Conversation sets its width (`conversation.width`, default 760). Your messages use the same text size as the agent's answers, and each of your messages starts with more space above it, so turns are easy to tell apart.
- In the Conversation view, Enter sends and Shift+Enter starts a new line. End or Cmd+Down in an empty composer jumps to the latest message.

## [0.1.137] - 2026-12-07

### Features

- The Conversation view shows images: a pasted screenshot, an image file you named, and an image a tool read or returned appear as thumbnails with their file name, and a click opens one full size. An image that is gone shows "Image not available" with its path on hover.
- Markdown draws GitHub alerts (`> [!NOTE]`, `[!TIP]`, `[!IMPORTANT]`, `[!WARNING]`, `[!CAUTION]`) as GitHub does, with the kind's icon and colour, also when the text follows the marker on the same line as in renovate's PR bodies. Inline `<kbd>` and `<code>` draw as code. This applies to inbox items, Drive, memories and the conversation.

### Fixes

- Messages the agent's harness writes no longer show as your own messages in the Conversation view. A background task's end, Stop hook feedback, a compaction summary, a message from another session and a `!` command are one dim line that opens to the raw text, and a failed task is marked red. Text you pasted folds to one "Pasted text" line in your message.
- A Markdown table no longer breaks its widest header word onto a second line when the cell padding falls between device pixels.

## [0.1.136] - 2026-12-07

### Fixes

- Switching to a Code tab whose sidebar shows only the Inbox section puts the keyboard in the inbox list instead of the terminal beside it. The list moves with the arrow keys and opens an inbox with Enter.

## [0.1.135] - 2026-12-07

### Features

- The Conversation view shows the agent at work: a line under the transcript names what it does now ("Thinking", "Running bun test", "Writing login.ts") with the turn's elapsed time and a Stop action, and the header counts the turn too. The view follows new output while you are at the end; scroll up and it stays put, with a round button that jumps back to the latest and a dot for messages that arrived meanwhile.

### Fixes

- The Conversation view streams more of claude's turn: a thought shows while claude thinks, and a tool row opens as soon as claude starts writing the call, naming its file or command before the input is complete. The last words of a burst of text no longer wait for the next record, and an answer settles for every client when the turn ends.
- Sidebar section lists no longer have extra room above and below their rows.
- On Settings > Alerts, toggles and pickers sit at the card's right edge, as they do on Features.

### Improvements

- The Code sidebar has one Sidebar sections button, at the top. The inbox swap button is gone; the inbox panel is still on cmd-shift-i and in the palette, and the Sections menu shows and hides the Inbox and Workflows sections.
- The workspace editor's MCP servers and skill packages use the same card rows as Settings > Features, with the switch at the card's right edge.

## [0.1.134] - 2026-12-07

### Fixes

- Switching between Code views that show an inbox or a workflow gives that view the keyboard. Before, the keyboard stayed with the window, or with the view the last page showed.

## [0.1.133] - 2026-12-07

### Features

- Drive has a Personal project on each machine. Its Memories row lists your own memories, shared and private, from every scope and machine (`ktrl memory list --mine`). Memories about you that belong to no repository go in your `user/<name>` scope: `ktrl memory add --scope user` files one there. Until daemon.json names you, a line under the Memories row asks for your name.
- Each view sets its own Markdown text size: inbox items, memories, conversations and task descriptions read at their own size, apart from Drive documents. Inbox items and memories now read at 13 and conversations at 14, smaller than Drive's 15. Settings > Look > Markdown text size steps each one with a sample line, or set `markdown` in settings.json.

### Fixes

- The Conversation view's header is tidier: Interrupt and Terminal View are icon buttons with tooltips, Esc in the composer interrupts a working turn, and the pane's drag grip sits in line with the header row instead of above it. Inbox, Workflow and Workspace panes get the same grip fix.

## [0.1.132] - 2026-12-07

### Improvements

- `action.list`, `action.run`, `memory.recall`, `terminal.hc` and `task.list` are agent ops now, because they take a session or a repository: `ktrl mcp --tools core` no longer serves them.

### Features

- Inbox items hand work to agents. Start session (`s`, the item's ⋮ or its detail pane) opens New Session prefilled from the item: its repository, a pull request's head branch, a name from its title and a prompt with its title, link and a summary. The session remembers the item, and the item's detail lists the sessions started from it. Send to session (`shift-s`) types the item into a running session or chat you pick, on any machine.

### Fixes

- A workspace chat in the Conversation view goes back to its terminal again: the switch no longer fails with "no workspace local/workspace/local/workspace/...", and the resumed terminal keeps the workspace command's flags.

### Improvements

- A long conversation in the Conversation view no longer slows the window: the pane lays out only the messages in view, and it draws again only when its own conversation changes.

## [0.1.131] - 2026-12-07

### Features

- [CLI only] `ktrl session create --branch <name>` starts a session on an existing branch of the remote, such as a pull request's head, in a full clone or a worktree. The checkout tracks `origin/<name>`, the branch wins over a rule's `branch_template`, and a retried create keeps it. Try it: `ktrl session create --help`

### Fixes

- Sending to a chat shown in the Conversation view works again: Drive's Send, the diff review's Send and `ktrl session send` deliver the text as a conversation message instead of failing with "no terminal".
- Terminal View works again on a session shown in the Conversation view: the app no longer refuses it with "This session's agent has no conversation view". When an agent cannot use the Conversation view, the message names the session and its agent and says which agents work, and the pane menu does not offer it.

## [0.1.130] - 2026-12-07

### Features

- The experimental conversation view opens in the same pane: right-click the pane that shows a session's agent and choose Conversation View, and Terminal View switches back. The separate Conversation tab and its Open in terminal button are gone.

### Fixes

- The conversation pane's Terminal View button always works now. When the agent still looks busy, the app asks before it switches back and stops the turn, so a stuck conversation can no longer trap the pane.

### Improvements

- `ktrl file list <path> [--machine box]` lists a folder of any machine (`file.list`). The Files panel lists folders through it, and falls back to its own shell listing where no daemon runs, such as Windows.
- The Workflows tab's descriptions panel hides so the graph takes the whole width: use the panel button in the tab's header, B, or "Show or hide workflow descriptions" in the palette (`workflow.panel`). Every workflow tab shares the choice, and it is kept across restarts.

## [0.1.129] - 2026-12-07

### Features

- A saved view picks the icon its page tabs show, so an Inbox or Chats view of the Code page no longer shows the Code icon. Choose it from Icon… in the tab's right-click menu or its view switcher, or with `view.icon {id, icon}`. It is saved with the view in settings.json; Default puts the page's own icon back.

### Improvements

- The Tasks list no longer draws vertical guide lines under an open epic. Rows keep their indent and fold chevrons.

## [0.1.128] - 2026-12-07

### Fixes

- An image comment's selected region, and the box being drawn, no longer fill with blue over the image. They show an outline with a faint tint, so the image under them stays visible. The selected region takes the amber edge of its highlighted card.

### Improvements

- The sidebar's Sections menu groups its sections under headings: Pinned on top, then Work, Planning, Automation and Files. Workflows has its own icon instead of the Sessions branch.
- A session's right-click menu no longer lists Open diff. The + menu's Diff view, the status bar's branch and the palette still open it.

## [0.1.127] - 2026-12-07

### Features

- The experimental conversation view works for pi sessions too. It runs `pi --mode rpc` on the session's pi conversation, loads the earlier turns from pi's session file, and moves back to the terminal with `pi --session-id`. pi runs its tools without asking, so there is nothing to allow.

### Improvements

- Settings' section list resizes from its edge, as every side panel does; a double-click on the edge sets it back. Mods get the same resize edge from `ktrlr-ui` (`SideWidth`).

## [0.1.126] - 2026-12-07

### Features

- Drive documents and folders take tags (`ktrl tag edit drive local/drive/<project>/<path>`, or Edit tags... in a Drive row's menu). Tagged items show their tag mark in the Drive tree, and Code's new Drive section lists those the filter lets through, so a project page on `tag:project/<name>` lists that project's documents. Tags follow a Drive move and go when the file goes. The Drive section comes with the Drive feature, hidden until you show it from the Sections menu.
- The experimental conversation view works for codex coding sessions too. It runs `codex app-server` on the session's thread, shows command and file-change approvals with Allow and Decline, and moves back to the terminal with `codex resume`.

### Fixes

- A pinned terminal of a session now follows its session on a filtered Code page, so a project page (`tag:project/<name>`) no longer shows the pinned terminals of other projects' sessions.

## [0.1.125] - 2026-12-07

### Features

- The inbox search takes `tag:`, and its Filter dropdown lists tags. An item matches the tags of its inbox, that inbox's folder and its repository, so `tag:project/<name>` finds a project's pull requests once its repo is tagged.

### Improvements

- Settings opens larger and grows with the window (up to 1180 by 860), keeps one size as you switch pages, and centers each page so wide windows stay readable. Overlays take `minWidth`, `maxWidth`, `minHeight` and `maxHeight` to hold a share of the window in bounds.
- The diff's Overview reads like a pull request: the branch's commit messages as its description, then the reviews and comments, with the counts, reviewers and Walk in a facts column beside it that resizes from its edge. It no longer repeats the file list the rail shows.

## [0.1.124] - 2026-12-07

### Features

- Runs take tags (`ktrl tag edit run <id>`, or Edit tags... on a run in Code's new Runs section). A run also counts its session's tags, so a project page on `tag:project/<name>` lists the runs of that project's sessions. The Runs section comes with the Runs feature, hidden until you show it from the Sections menu, and follows the filter (`kind:run`, `status:failed`, `tag:`).
- Experimental conversation view for claude sessions (Settings > Features > Conversation view, off by default). A session's agent shows as messages, tool calls you open, and Allow and Decline buttons on a tool that asks, with a box to write in. The agent stays the claude CLI and keeps its conversation when you move it back to its terminal (`conversation.open`, `conversation.switch`, `ktrl conversation ...`).

### Fixes

- A `memories.db` from an earlier build no longer stops the app's live updates. Memories alone fail, with a message to delete the file.

### Improvements

- The Tasks and Diff search fields keep a short placeholder that a narrow pane no longer cuts off; the Tasks filter syntax shows when you hover the field.
- Inbox items show a pull request's state in the same words as everywhere else ("Open", "Merged"), not the raw lowercase word.
- The Hive import is gone: `ktrl hive inventory`, `ktrl hive import` and the welcome's "Bring your Hive setup" step. A setup brought in earlier stays as it is.

## [0.1.123] - 2026-12-07

### Features

- `actions.yml` actions with `targets: [session]` show in a session row's menu, and `targets: [statusbar]` as buttons on the session status bar. They run on the session's machine, in its folder, with the session in `KTRLR_SESSION_*` variables. `ktrl action run <id> --session <id>` does the same from the shell.

### Fixes

- Opening a memory in Drive by the id `ktrl memory list` shows now marks its row in the Memories list.

## [0.1.122] - 2026-12-07

### Features

- An inbox item's ⋮ menu lists the actions of `actions.yml` for its kind (on its row under the pointer and in its header). An action with inputs, or one that starts a session, opens a dialog for them and for the machine first; the others run at once. A start the daemon refuses shows a toast.

- Drive has a Memories row at the top of a project's tree. It opens a read-only page that lists the memories for that project (its repository, workspace or global) and shows the selected one beside the list. Memories from a machine that is offline show faded, from the last copy kept.
- [Backend only] Experimental: the daemon can run a session's claude agent as a structured conversation (messages, tool calls and approvals) and switch it back to the terminal on the same conversation. The app view comes next. Try it: `ktrl ops | grep conversation`

## [0.1.121] - 2026-12-07

### Features

- Mods can import shared helpers from `ktrlr-ui`: inline rename, tab drag-to-reorder, shortcut labels, layout-node lookup and the sidebar width helpers. The shipped mods use it instead of their own copies, and the types are in `ktrlr-ui.d.ts` in the config folder.

## [0.1.120] - 2026-12-07

### Features

- [CLI only] `actions.yml` in the config folder defines shell and launch-session actions for inbox items. `ktrl action list` shows them, and `ktrl action run <id> --item <machine>/<item id>` runs one as a run, on the machine you name or on this one, even for an item that sits on another machine. A session started this way keeps its item as `source_item`. The item menu in the app comes next. Try it: `ktrl action list --help`
- [CLI only] `ktrl memory recall` reads a chain of scopes, narrowest first: a session's repo, the `project/<name>` tags that repo carries, then global; a chat's workspace, then global. It no longer needs a repo, and `--scope` adds a scope. Try it: `ktrl memory recall`

### Improvements

- The Code sidebar's sessions, chats, terminals, agents and other sections are back to the earlier look, with connector lines and a small gap between rows. Drive and other file trees keep their indent guides.
- The session tab bar names a tab the same way the sheet tab bar does: a tab named after its agent follows the agent's live title, and a title with a `@` or the agent's key is ignored.

### Fixes

- Dragging on an image in Drive draws the box where the pointer goes and opens the composer for it. It drew a thin bar at the image's top instead. A click on the image now also gives Drive the keyboard, so Cmd+V right after it pastes a screenshot into the folder.

## [0.1.119] - 2026-12-07

### Features

- [CLI only] A memory has one `--scope` instead of `--project` and `--repo`: `repo/owner/name`, `workspace/<key>`, `project/<name>` or `global`. `ktrl memory list --scope 'repo/*'` takes a whole kind, and `--path` globs go with a `repo/` scope only. A `memories.db` written by an earlier build is refused: delete it. Try it: `ktrl memory list --scope 'repo/*'`
- Chat workspaces and their schedules take tags (Edit... on a workspace row in Chats, `ktrl tag edit workspace|schedule`). A workspace's tags count for its chats on a Code page, so a project page on `tag:project/<name>` lists the chats of a tagged workspace. With the Chats feature, Code has a Schedules section (hidden until shown from the Sections menu) that follows the filter too (`kind:schedule`, a schedule's own tags or its workspace's); a click opens the workspace's settings, and Edit... renames a schedule and edits its tags.

### Improvements

- The old `spaces`, `agents`, `tabs`, `pane`, `workspace-chrome`, `workspace-status` and `confirm` mods no longer ship. Their replacements have shipped for a while. An unedited copy is removed on start, and an edited copy stays in `mods/` as a personal mod.

## [0.1.118] - 2026-12-07

### Features

- Drive opens images and takes comments on regions of them. Drag a box on a screenshot to comment on that part; each region shows as a numbered box beside its card. Send gives the agent the image with every region outlined and numbered, a crop of each region and your notes, and `ktrl drive comments` lists each region in the image's own pixels with its crop. Paste a screenshot (Cmd+V) into Drive to add it to the open folder. Try it: copy a screenshot, paste it in Drive, then drag a box on it.

## [0.1.117] - 2026-12-07

### Features

- Chats have a Tasks view again, for an orchestrator chat's backlog: the + menu and `session.tasks` open it in a chat, showing the tasks assigned to that chat (`session:<id>` in the tasks search), on any machine. A task typed into it is made on the chat's machine and assigned to the chat.
- [CLI only] Private memories: `ktrl memory add --visibility private` keeps a memory out of other users' lists, searches, recalls and graphs, on every machine. It is a preference, not a lock: `--include-private` shows them, and anyone can read a memory by id. The user is set per daemon with `ktrl user set <name>` (`user` in daemon.json) and defaults to the OS login name, so two people who share a login name can tell their memories apart. Try it: `ktrl user show`
- [CLI only] `ktrl memory list` still lists an offline machine's memories, from the last copy this daemon kept, marked `stale` with the time they were true. Memory events now carry the whole list row. Try it: `ktrl memory list`
- The welcome's first step asks for your name on each machine (your login name until you change it), so memories you and your agents write carry it.

## [0.1.116] - 2026-12-07

### Features

- Clicking a workflow notification's toast opens the item's link (its `url`). A summary of several items opens nothing.
- A workflow and each of its nodes take a Markdown `description:` for what they are for. The workflow tab shows it beside the graph, with the selected node's settings and problems.
- Open in editor on a workflow tab, or in a workflow's row menu, opens its YAML file in your editor (settings.json `editor`), on the machine that holds it. The tab follows each save, and a file that stops parsing keeps the last graph under its error.

### Improvements

- The workflow tab no longer edits nodes, wires or fields: you and your agents change a workflow by editing its file, so every node type works without its own form.

## [0.1.115] - 2026-12-07

### Features

- [CLI only] `ktrl memory graph` walks the links between memories across machines, with tasks, pull requests and other linked records as end points, and `ktrl memory copy <id> --to <machine>` copies a memory to another machine with a link back to the original. Try it: `ktrl memory graph --help`
- [CLI only] `ktrl tag edit repo owner/repo --add x` tags a repository on its machine, and `ktrl memory list --tag x` then lists that repository's memories too. `ktrl tag edit memory <id>` and `tag set` tag a memory, and `tag list` counts repositories and memories. Try it: `ktrl tag list`
- Code's sidebar has a Tasks section when the Tasks feature is on: the tasks still to do, in progress first, under their machines. It follows the Code tab's filter like the other sections (`kind:task`, `tag:`, `machine:`, `repo:` on the task's repo, title words), so a project page on `tag:project/<name>` lists that project's tasks too. A click opens the task on the Tasks page, and its menu has Edit... for the title and tags. Show it from the Sections menu (right-click a section header).

### Fixes

- Chats use one icon everywhere: the Chats page tab, the palette and the sidebar's Chats section now draw the same two-bubble icon as the New chat dialog and the Edit dialog, instead of a single bubble.

### Improvements

- Drive's project picker sits at the top of the file tree, as wide as the tree and lined up with its search box, and the tree's edge runs up through the header. The show/hide files button sits just right of that edge. The picker follows the tree as you resize it and folds away with it.
- Sidebar rows in Code share one shape: every session, terminal and group row has the same height and inset, with no gap above it, and the indent guides run unbroken from a session down through its terminals.

## [0.1.114] - 2026-12-07

### Features

- [CLI only] Repository memories: `ktrl memory add`, `list`, `search`, `show`, `edit`, `retire`, `restore`, `feedback`, `revisions` and `delete` keep short lessons about a repository, scoped to paths, with links to tasks, reviews, sessions and Drive documents. People and agents use the same commands, every change keeps a revision you can undo, and a memory that looks like it holds a secret is refused. `ktrl memory recall` ranks a repository's memories against the files a session's branch changed and flags a memory whose cited code is gone. Each memory lives on one machine; list and search show every machine. Try it: `ktrl memory list`
- Arrow keys work in the Tasks list, the Runs list and the Drive file tree. In Tasks and Drive the arrows, Home, End and Page keys move a marker, Enter opens the task or file, and Left and Right fold and unfold. In Runs the keys move the selected run.
- A mod's view kind can open only in code sessions (`"where": ["code"]`) or only in chats (`"where": ["chats"]`). `sessions` still means both. The Tasks view now opens only in code sessions, as chats already refused `session.tasks`.

### Improvements

- Every menu has the same row height now, including the session, item, section, page and new menus that come from mods, and those menus fit their content instead of a fixed height.

### Improvements

- The Code sidebar's rows sit flush with indent guides running through sessions and terminals, as in Drive.

## [0.1.113] - 2026-12-07

### Features

- Menus in Tasks, Drive, Runs and Diff work from the keyboard: arrow keys move, Enter picks, Esc closes, and a letter jumps to the next item that starts with it.

### Fixes

- The diff's Send with a note dialog shows Cancel at the left and Send across the rest of the footer, like every other form dialog, instead of two small buttons packed at the left.
- A Drive row with its menu open keeps its hover look instead of showing the keyboard cursor's mark.

### Improvements

- Preview in a workflow tab runs your unsaved edits too, so you can try a change before you save it. The results stay while the canvas holds the edits they ran.

## [0.1.112] - 2026-12-07

### Features

- You can comment on a whole file in a diff, as on GitHub: each file header has a comment button and a ⋮ menu (also on a right-click), and `shift-c` comments on the file at the top. The thread shows above the file's first hunk, and Send gives the agent the comment with its path. Binary, deleted and renamed files take one too.

## [0.1.111] - 2026-12-07

### Features

- `cmd-shift-i` (`ctrl-shift-i` off macOS) goes to the inbox from any page: the Code page, its Inbox panel and the selected inbox's tab.
- A workflow's notify node shows its notification only in the app you used last, on whichever machine that is, instead of on every machine.
- Review summaries, agent comments, replies and draft comments in the diff render Hive's `hive-tree`, `hive-forge` and `hive-calls` fences, `mermaid` diagrams and highlighted code, as task comments do.
- A mod's `TextView.markdown`, What's New included, renders like task comments: highlighted code with a copy button, `mermaid` diagrams and Hive's `hive-tree`, `hive-forge` and `hive-calls` fences.

### Improvements

- An inbox item's description reads like a Drive document, with the Drive reader's text size, spacing and code look from Settings > Drive.
- An inbox item's detail opens with a header after Hive's: source, kind and repo on one line with Open in browser, Copy link and Archive, then the title, the author and age, and one line with the state, CI, review, size and branch. List rows put the age beside the title and the state under it, and show the same three buttons under the pointer or on the row the keys selected.

### Fixes

- A workspace editor tab shows one header row, the workspace's name and path, instead of a second "Workspace" row above it whose icon and title did not line up.

## [0.1.110] - 2026-12-07

### Features

- An inbox item's description reads like a Drive document: the reader's font, size, spacing, code chips, tables and highlighted code, with Hive's fences and `mermaid` diagrams in full. Settings > Drive sets its text size and spacing too.
- A task's description and comments render Hive's `hive-tree`, `hive-forge` and `hive-calls` fences and `mermaid` diagrams as Drive does, with highlighted code and a copy button on code blocks. A long file tree starts with its folders folded, and PR and issue cards take one row each.
- An inbox item's detail pane shows where the item came from, and for a GitHub pull request who reviews it and how each review stands, and every check with its state; a check with a link opens it. `p` hides the detail pane so the list takes the whole tab. Try it: select a pull request in an inbox tab, then press `p`.
- A notify node's notification shows only in the app you used most recently, on any machine, and the history of every connected app still lists it. A notification more than 10 minutes old when an app gets it, for example after a reconnect, no longer plays a sound or opens a toast.

### Fixes

- Welcome's Next no longer stays greyed out after the ktrl daemon connects: the window now redraws when the daemon's state changes. While Next waits on steps 1 to 3, the words beside it say why ("Waiting for the ktrl daemon (starting)...", the error when it did not start, or "Saving...").
- `ktrl drive path` works in a plain checkout outside any session, as `ktrl drive init` does: the project is the owner/repo of the checkout's origin remote. Before, it failed with "drive.path needs a session".

## [0.1.109] - 2026-12-07

### Features

- Workflows have a `notify` node: wire a source or script to it and each new item raises a notification, with `title` and `body` templates, a level and a cooldown. Its first poll only records what is there, so adding one to a busy workflow stays quiet, and more than three at once become one summary.

### Fixes

- Views that open with the window before the daemon answers load once it does, instead of keeping an error or an empty list until you reopen them: the workspace editor, the Inbox and Workflows panels and their tabs, the Runs list and a run, a diff pane's branch picker, Drive comments and a task's comments.

## [0.1.108] - 2026-12-07

### Improvements

- The app and the Drive reader are set in Inter, as Hive is, and medium, semibold and bold text now draws at its weight instead of regular. Terminals and code keep their monospace font, and a `ui_font` in settings.json or a layout still wins.
- The workspace editor is laid out in sections: Workspace, Tools (MCP servers and skill packages), Instructions and Schedules, each with its title and a short description on the left. In a narrow pane the title moves above its fields.
- On/off settings are switches instead of checkboxes: the workspace editor's MCP servers, skill packages and a schedule's Disabled, Diff's Hide viewed and the New Session pin. Settings, Notifications and the welcome window share the same switch. Tab reaches a switch and Space or Enter flips it.

### Fixes

- A workflow exec source reads JSON lines (one object per line, as `jq -c` prints) as well as one JSON array, and a timeout stops every process the command started, not only the shell.

## [0.1.107] - 2026-12-07

### Features

- [CLI only] `ktrl drive init` links a checkout to its Drive project folder as `.hive`, as `hive drive init` did, so skills that write to `.hive/` work without the hive binary. A second run changes nothing, a link that points elsewhere is replaced only with `--force`, and a real folder in its place is never touched. `ktrl hive import` turns a rule's `hive drive init` into `ktrl drive init`. Try it: `ktrl drive init` in a session's terminal.
- [CLI only] `ktrl drive path` prints the folder of the session's Drive project on the session's machine and makes it when missing, for `$(ktrl drive path)`. Try it: `ktrl drive path --json`.

### Improvements

- An `exec` source may print JSON lines (one object per line) as well as a JSON array.

### Fixes

- An `exec` source that runs past its timeout stops with every process its command started, on macOS and Linux. Before, only the shell stopped, and a process it started could keep running after the poll failed.

## [0.1.106] - 2026-12-07

### Features

- Workflows take tags. Edit... on a workflow row has a Tags field like the other rows, a tagged row shows the tag mark, and the tags join the suggestions in every Edit dialog.

### Improvements

- The Inbox and Workflows sections follow a Code page's filter (`tag:`, `machine:`, title words, and `kind:workflow` next to `kind:inbox`), so a page on `tag:project/<name>` lists that project's workflows and inboxes with its sessions.
- An error in Tasks, the Inbox list or Diff shows in a strip under the list, with the whole error on hover, instead of a line that pushes the list down. Drive and Diff say "Couldn't load" the same way as Runs, and an empty Tasks list or Diff shows the same centred note as other empty panes.

## [0.1.105] - 2026-12-07

### Fixes

- Errors in Settings, the welcome window, Add machine and the sidebar's machine rows show in red. They showed in amber, the colour for something that waits on you.
- Pinned and Sessions say "Loading…" until the daemon sends them. Before, Pinned showed a blank strip and Sessions said "No sessions yet." while they loaded.

### Improvements

- Inbox, folder and workflow rows have one Edit... entry that opens the same name and tags dialog as sessions, terminals and tasks, in place of separate Rename and Edit tags entries.
- A selected task in the Tasks list shows the same way as a selected run, inbox item or session: a bar on its left edge and accent text, instead of a filled row.
- Mods get three more corner radius steps in `shell().radius`: `controlSm` (5) for a 20 px control, `control` (7) for a 28 px control and `dialog` (12) for a dialog. The shipped mods use them.

## [0.1.104] - 2026-12-06

### Improvements

- Inboxes, folders and workflows have one Edit... entry in their menu, which opens the same Edit dialog as sessions, terminals and tasks: an inbox's or a folder's name and tags change together, and a workflow's name (workflow tags come later). The separate Rename and Edit tags entries are gone.
- Drive documents read larger and brighter: 15 pt text in full-strength ink, 1.6 line spacing, a shorter line and more room between paragraphs, after comparing Hive, Tailwind's prose and GitHub. Inline code is a tinted chip in its own ink, so it stands out in both light and dark themes. Settings > Drive sets the text size, line spacing, paragraph spacing and line length, and a change shows at once in open documents. Try it: `drive.reader.text_size` in settings.json.
- The + in a workflow's or an inbox's tab bar makes a new workflow or inbox instead of a terminal. Right-click + for the other kinds of tab, such as a terminal.
- The shipped mods and the settings, welcome, palette and What's New windows use the same text sizes as the rest of the app.
- A workflow's script nodes read `node.workflow` instead of `node.sheet`, as the word sheet leaves the app.

## [0.1.103] - 2026-12-06

### Features

- Wikilinks (`[[name]]` and `[[name|label]]`) and relative links in Drive documents are links now: a click opens the target document in the same Drive view, and a link that points at nothing shows muted with a wavy underline and a "No doc named ..." tooltip.

### Improvements

- Text sizes, corner radii and fades follow one scale across the app, so the same kind of text, control or faded row looks the same in every view. Mods lose the `micro` and `label` text sizes from `shell().text`.

## [0.1.102] - 2026-12-06

### Features

- Create, rename, move and delete inboxes and folders from the Inbox section, and rename workflows from the Workflows section. New inbox and New folder ask which machine when you have more than one. Deleting an inbox that a workflow still delivers to asks again before it goes.
- In the workflow editor, a deliver node's inbox is a searchable list of the inboxes on the workflow's machine, with New inbox... at the end.
- [UI coming] Drive tells where a document's wikilinks and relative links point, so the reader can open them and mark broken ones. Try it: `ktrl drive resolve --project <project> --from <path> --name <wikilink>`

## [0.1.101] - 2026-12-06

### Fixes

- A dialog that deletes or ends something, such as deleting or recycling a session or closing a space, shows a red Delete button instead of a warm one.
- A selected agent in the Agents section shows in the focus colour, and its duration no longer truncates when the pin button appears on hover.
- The Runs page says when the run list failed to load instead of "No runs yet".

### Improvements

- Statuses look the same everywhere: an agent in error shows its mark on remote rows too, a finished agent uses the accent and blocked is amber in every view, a running run is green, and a closed pull request chip is red like its icon. A toast for an agent that needs you is amber, and a real error is red.
- Mods can read the app's status colours and its text, radius and spacing scales, so they match the built-in views.

## [0.1.100] - 2026-12-06

### Features

- [UI coming] Rename a workflow without losing what you wrote in its file: only its `name:` line changes, comments included. Try it: `ktrl workflow rename <workflow> "<title>"`

### Fixes

- A diff pane opened before the daemon was up shows its agent comments, summary and Send count once the daemon answers, instead of staying empty until a review changed.
- The first comment walk in a diff pane, and other jumps to far rows, show the right rows instead of rows far above them.

## [0.1.99] - 2026-12-06

### Features

- Workflows are separate from inboxes. A workflow holds the sources and scripts and delivers items to any inbox, and an inbox is a destination of its own that several workflows can feed. Workflows have their own sidebar section, where you can open, create, refresh and delete them, and the flow view is now the workflow view.
- [CLI only] Create, rename, move and delete inboxes and folders without a workflow. Deleting an inbox that a workflow still feeds needs `--force`, and deleting a workflow keeps the items it delivered. Try it: `ktrl inbox create <title>`

### Fixes

- Scrolling with the pointer in the margins beside a Drive document scrolls the document, as a browser page does.
- A Drive document's text runs to the bottom edge of the pane instead of stopping above an empty band.

### Improvements

- Drive documents are easier to read: body text in a softer ink with headings brighter, more line height, smaller headings, tighter code blocks, and tables drawn as rules between rows, after Hive's reader. The default `drive.reader.line_spacing` is 1.65.

- On its first start, the daemon migrates your existing inbox sheets to workflows and inboxes, and keeps your items, folders, tags and read marks. The old sheet file stays beside it as `<name>.yaml.migrated`. Try it: `ktrl workflow migrate --dry-run`

## [0.1.98] - 2026-12-06

### Improvements

- The session picker in the Drive Send comments and Send to agent dialogs lines up its machine and status columns, highlights the whole row, and ends the list on a full row. It hides the machine label when every session is on one machine.

## [0.1.97] - 2026-12-06

### Fixes

- The app applies a settings, keys, programs or features edit even when two writes come within one clock tick, as an agent that writes settings twice in a row can do.
- A workspace whose shared skills folder is a file fails to open with an error on Windows, as on macOS and Linux, instead of opening without its shared skills.

### Improvements

- The Drive tree, the diff file tree and the Inbox section draw thin indent guides with one indent step per level, and the Inbox section shows the machine as a label instead of a tree level.

## [0.1.96] - 2026-12-06

### Features

- The bell in the page bar counts only the notifications your settings let through, and Settings > Alerts > Unread count (`notifications.badge` in settings.json) hides the count and keeps the bell.

### Fixes

- The inbox filter field takes clicks and typing again.
- Sidebar menus open with no row highlighted, so the first row no longer looks chosen, and the Inbox section shows its own icon.
- A side panel's resize edge draws once instead of looking doubled while hovered or dragged.

### Improvements

- Drive's Send comments and Send to agent dialogs are easier to scan: taller rows, status chips in one column at the right edge, a selection that spans the list, more space between Code and Chats, and a list that ends on a whole row. The machine shows only when sessions are on more than one machine, the "agent is working" note sits under the list instead of leaving a gap, and every Drive dialog's main button fills its footer, as in the other dialogs.
- An inbox tab drops its header row: the filter row is the top row, with Refresh as an icon next to Sort.

## [0.1.95] - 2026-12-06

### Fixes

- You can type a space in the Code sidebar filter again, so a second term such as `kind:chat kind:inbox` works. The Tasks and Inbox search fields keep a typed space too.
- An inbox tab's filter takes clicks and typing again. The tab drops its header row (the inbox's name, item count and Refresh button): the filter row sits at the top, with Refresh beside Sort, and `r` still refreshes.
- Row separators in the inbox list stop at the list's edge, and the drag line of every resizable side panel (the inbox and runs lists, Drive's tree and comments, the diff file tree, the task detail, the flow drawer) shows over the panel's rows instead of under them.
- The sidebar sections menu opens with no row highlighted, so no section looks chosen, and the Inbox row shows its inbox icon instead of an empty square. The same holds for the other sidebar menus (machines, a session, an agent): the highlight shows only once you press an arrow key.

### Improvements

- The file trees in Drive and the diff view, and the Inbox section, draw a thin indent guide for each level, as Zed's project panel does, so nesting reads at a glance. All three share one row: the same indent step and icon column.
- The Inbox section has less indentation: the machine ("This computer") is a label over its tree, the sheet starts at the left edge and its inboxes sit one step in.
- Session pull request status now uses one batched GitHub lookup per poll instead of one request per session, and it pauses with the inbox sources on a rate limit. A failed or paused lookup keeps the pull request a session already shows. A branch whose pull request goes from a fork into its parent repository no longer shows that pull request.

## [0.1.94] - 2026-12-06

### Features

- Settings > Alerts > Unread count turns off the count on the notifications bell and keeps the bell (`notifications.badge` in settings.json).

### Improvements

- The bell's count now counts only unread notifications that your notification settings let through, so events, kinds and tags you muted no longer push it up. Sessions and agents set to Always still count.

- The guide your agents read explains how GitHub inbox sources share requests, how dropped items are looked up, and what a rate-limit pause looks like, and the command reference now lists `flow.open`.

## [0.1.93] - 2026-12-06

### Fixes

- A GitHub inbox source keeps its results when GitHub answers with a partial error, such as a pull request hidden behind SAML single sign-on, instead of showing an error and ingesting nothing.
- In the inbox flow view, a script card's output ports follow its outputs field as you type, before Save. Wires to an output that no longer exists show in red with a note, and Esc from a drawer field gives the keyboard back to the canvas, so Delete removes a selected wire.

### Improvements

- GitHub inbox sources share one client: equal searches across sheets and previews ask GitHub once, and items that sources drop are looked up together in one request.
- GitHub inbox sources pause when GitHub rate-limits them, and before the hourly budget that gh in your terminals also uses runs out. The source status shows when the pause ends.

## [0.1.92] - 2026-12-06

### Features

- Inbox items show a pull request, issue or generic icon tinted by state, and the detail pane renders the item's description as Markdown.

### Fixes

- An inbox opens in its own space instead of as a tab inside the active session, and each Code view comes back to the inbox or session it showed.
- An unreachable machine no longer prints its error in the Inbox list and moves the rows: it shows in a connection strip, as in Drive.

### Improvements

- Inbox and folder rows have icons, the inbox list width is shared across tabs, and flow cards draw one outline with the node kind as a dot.

## [0.1.91] - 2026-12-06

### Features

- In the inbox flow view, click a node to edit its fields (query, script, title) in a drawer, and Preview a saved sheet to see each node's count, logs, errors and sample items.
- Inbox sheets can poll an `exec` source: a shell command on the sheet's machine that prints a JSON array of items. An item the command stops printing is resolved and archived.

### Fixes

- The Drive reader's Comment button stays opaque under the pointer and sits beside your selection instead of on top of it, on the side the drag ended.

## [0.1.90] - 2026-12-06

### Features

- The inbox flow view edits a sheet: drag nodes to move them, drag from an output port to an input port to add a wire, select a wire and press Delete to remove it, then Save. If the file changes while you have unsaved edits, the view keeps your edits and tells you, and Save writes them.

### Fixes

- The Drive reader's Comment button stays solid under the pointer instead of turning see-through. It and the comment composer now open beside your selection, below where it ends or above it after an upward drag, so they no longer cover the text you selected.

## [0.1.89] - 2026-12-06

### Features

- A click on a sheet heading in the Inbox panel opens the sheet as a read-only flow graph, showing how its sources, scripts and inboxes connect. You can pan and zoom it.
- [CLI only] Inbox sheets read and write as a graph of nodes and wires as well as text, with a catalog of node types, for a graph editor to come. Try it: `ktrl inbox sheet get <sheet>`

## [0.1.88] - 2026-12-06

### Features

- [CLI only] Inbox sheets can route items through JavaScript script nodes, to filter, split and change items: for example, one inbox per repository from one search. Preview a sheet or an unsaved edit on the last polled items without changing anything, and write a sheet only after it checks in full. Try it: `ktrl inbox preview <sheet>`

### Fixes

- A drag that starts in a text block but off its letters now selects text, so the Drive reader shows its Comment button for it.

### Improvements

- The Drive comment composer floats beside your selection and can be dragged. Comment cards are compact, show their lines and one line of the quote, and a click on a card scrolls the reader to its text.
- A stopped daemon lets go of its file watches and wakes its git and pull request pollers at once, instead of after their next sleep.

## [0.1.87] - 2026-12-06

### Features

- [CLI only] Run any herdr-core hc command against a session's terminal, on the machine where the session lives, with hc's own output and exit code. Try it: `ktrl hc --session <session> read`

### Improvements

- Drive comments: a drag selection that ends past the text or over the comments column now shows the Comment button. The composer floats beside the selection and can be dragged by its header. Cards show the lines and one line of the quote, and a click on a card scrolls the reader to that text. Cards have a lighter look, as in Hive.

## [0.1.86] - 2026-12-06

### Features

- The inbox view works from the keyboard (j and k to move, plus keys to open, mark seen, search, sort and refresh) and has a search box for author, repo, kind, state and unread. The sort button cycles newest, oldest and unread first, and the tab keeps its search and sort.
- The Inbox panel follows the Code tab's filter, including `kind:inbox`, and inboxes and folders take tags from their right-click menu.
- A code block's Copy button shows a check for a moment after a click, in the Drive reader and in diff comments.

### Improvements

- The Diff pane is simpler. An Overview row above the file tree (or r) opens a page with the files, every open review and comment, and your drafts. A click on a comment starts the walk on it. Summarize and the comment on the whole change are gone: use the agent's own review skills and the Send note instead.
- The Drive view has one header row with the project picker, and machine errors show in a strip under the tree instead of moving it.

## [0.1.85] - 2026-12-06

### Features

- Diff comments are threads: the agent's comment, your replies and the agent's answers, in time order, with a reply box on every thread. An agent answers with `ktrl review reply`, which opens the thread again and marks the session as having a new review.
- In the Drive reader, a Comment button appears at the end of any text you select. New comments and edits open in place in the comments column, and Esc cancels. Feedback on the whole document goes in the Send dialog's note.
- [UI coming] Inboxes and inbox folders take tags, with the same tag commands as sessions and terminals. Try it: `ktrl tag edit inbox <machine>/<sheet>/<node> --add urgent`

### Fixes

- A draft reply shows under its comment card.

### Improvements

- Every page has a 1 px line under the page bar.

## [0.1.84] - 2026-12-06

### Features

- The inbox view shows each item's activity, newest first, and an Archived group with Merged, Closed and Archived badges. Archive or unarchive an item with its button or the e key.

### Improvements

- `ktrl session send` and `ktrl terminal send` now pass herdr-core's own send options through unchanged. `--if` takes idle or working only, and `--if done`, `--if ready` and `--if-input-empty` are gone: herdr-core already waits while a person has an unsent draft and refuses a blocked program without `--force`. Update scripts and agent prompts that use the removed options.
- Every side panel resizes from its edge, including the Drive comments column, the task detail, and the Runs and Inbox lists. A kept task detail width resets once.
- A line under the page bar separates it from the filter row, the tab row and each page's toolbar, on Code, Tasks, Drive and Runs.
- Commenting on a Drive document starts from the text: select some and a Comment button shows at the end of the selection. Edit on a comment edits it in place, with Save and Cancel. The comment count pill and the whole-document Comment button are gone; general feedback goes in the Send dialog's note, and Send now looks like the diff view's.
- The Drive view has one header row: the files toggle, the project picker and the document. Its search field looks like the Code sidebar's filter, and a machine that can't be reached shows in a strip under the tree, with the error on hover, instead of moving the tree.

## [0.1.83] - 2026-12-06

### Features

- Inbox items keep a history of what happened to them: state changes, label changes, merges and closes. A merged or closed item archives itself, and a reopened one comes back. Items archived over 90 days ago are removed. You can archive an item by hand, and it stays archived through new activity until its state changes.
- The Send comments dialog in the Drive reader takes an optional note, sent first as general feedback.

### Fixes

- The Drive reader's Comment button keeps your text selection, so the comment lands on the text you selected and not on the whole document.
- Deleting a Drive comment works.
- After you send a diff review, the window shows the agent's terminal, also for a session on another machine.

### Improvements

- Your own diff comments and replies render Markdown, and commentable diff rows tint under the pointer.
- Drive comment cards look like Hive's review cards, with a numbered badge and the comment's lines.
- Saved views in the + menu line up with the page names, and their query moves to the tooltip.

## [0.1.82] - 2026-12-06

### Features

- The Diff pane's Overview has a Summarize button: the session's own agent reads the branch and writes a summary of the change, with no extra model call. The Overview shows when a summary is outdated, and Refresh summary writes a new one.
- Send a Drive document's comments to an agent from the reader with Send or Cmd-Enter. Agents on any machine can take them, because the text carries each quote.

### Fixes

- A page of your own with a pane area keeps the session or chat it shows when you come back to it, also after a restart.
- The title bar's top-right slot no longer shows a drag edge between two mods.

### Improvements

- The session status bar is now the one place to open the diff: the Diff button is gone from every tab row, and the Main layout gets the status bar under its panes.

## [0.1.81] - 2026-12-06

### Features

- Comment on Drive documents in the reader: select text, press c or click Comment, and save with Cmd-Enter. Comments show in a column beside the text, comments whose text is gone collect under Outdated, and a chip in the top bar counts them and folds the column.
- An experimental Inbox shows the GitHub searches from your inbox sheets in a Code sidebar section and in an inbox view, grouped by machine. Turn it on in Settings > Features.

### Improvements

- Every machine now runs its own inbox, with its own sheets and its own gh login, and lists merge all machines. The daemon.json key inbox.home is gone: remove it from daemon.json if you set it.

## [0.1.80] - 2026-12-06

### Features

- Releases now include the Linux app for x86_64 and aarch64, so install.sh and the updater can install and update it on Linux.
- [UI coming] Comment on Drive documents and send the comments to an agent, also when the document and the agent are on different machines. Comments follow a document when it moves. Try it: `ktrl drive comments <project> <path>`
- Click the branch or the +N/-M line counts in the session status bar to open the session's diff.

### Fixes

- install.sh no longer picks the bare ktrl daemon instead of the Linux app from latest.json.

### Improvements

- The Diff pane's file tree can be resized and folded like the Drive tree, and every diff pane keeps the same width.

## [0.1.79] - 2026-12-06

### Fixes

- A click in a diff comment, reply or edit box now focuses it, so you can type right away.
- Selecting lines in the Diff pane always starts a comment. An open box with text is saved as a draft first, so nothing is lost and nothing is sent early.
- A double-click on the page bar zooms the window once, instead of zooming and then going back.

### Improvements

- The Diff pane's file tree uses the same file and folder icons and row heights as the Drive tree. A viewed file shows its check in place of the icon.

## [0.1.78] - 2026-12-06

### Features

- [UI coming] An inbox on one home machine collects GitHub searches you define in workflow sheets (YAML files in the inbox folder of the config home), polls them on their interval and keeps what you have seen. Try it: `ktrl inbox list`

## [0.1.77] - 2026-12-06

### Features

- Markdown documents in the Drive reader show their relative images, also for documents on another machine. Images in a Drive project must stay inside that project.
- A page opened from a ktrlr://file link shows the images and other files beside it, also on a remote machine.
- A file opened from a ktrlr://file link reads itself again when the file changes on its machine, so an agent's edits show while you read.
- On Linux, a ktrlr:// link clicked in a browser or an approval opens in Ktrlr, as it does on macOS.

## [0.1.76] - 2026-12-06

### Features

- Comment in the Diff pane: drag over line numbers to comment on rows, comment on a file or the whole change, and reply under an agent's comments. Send delivers them all to the session's agent, with an optional note or to another agent or chat on the same machine. When a send fails, a toast offers Copy comments.
- Open a diff file in your editor from the Edit button on its header, or Cmd-click a line number (Ctrl-click on Linux and Windows) to open it at that line.
- Open a text file on any machine from a link: ktrlr://file/<machine>/<absolute path> opens it in the Drive reader, from a browser, a terminal or an approval. Agents can read the same files with `ktrl file read <path> --machine <name>`.

### Fixes

- The agent input check no longer mistakes Claude Code's dim prompt suggestion or Codex's placeholder for typed text, so sends with --if-input-empty go through to an idle agent. Codex's "Context 98% left" is read too.
- A control call marked as a person's is refused when the app was not started for person calls, instead of running without its confirm.

## [0.1.75] - 2026-12-06

### Features

- [CLI only] Move a task and everything under it to another parent, keeping its id, comments and blockers. Try it: `ktrl task update <id> --parent-id <new parent>`

### Fixes

- overlay.close and a dialog cancel from the control socket now close any dialog the window shows, by its id or the name that `ktrlr status` lists.
- The Settings alert kinds fit on one line, and the Runs filter row fits the sidebar width.

## [0.1.74] - 2026-12-06

### Features

- The Diff pane shows agent reviews: each open comment is a card under the lines it is about, an Overview (r) lists the open reviews, and a walk (w) steps through the comments with n and p, d to dismiss and Esc to stop. Comments whose lines changed since show as outdated.
- A session row shows a dot when an agent left a new review you have not seen.
- [UI coming] Write your own comments on a session's diff, reply to an agent's comments, and send them all to the agent in one message. Try it: `ktrl review comment <session> --kind review --text "split this up"`
- file.edit gives Helix its line as file:line. Set `editor_line` in settings.json to "plus" or "colon" when a wrapper script hides which editor runs.

### Improvements

- Bars, sidebars and rows line up across pages: the session status bar matches the sidebar footer, the Runs bars use the shell height, Drive and Runs open at the Code sidebar width, and Drive tree rows match the Code tree.
- Empty panes share one empty state, and sidebar hints fit on one line.
- The bell popup search field looks like the other search fields.
- Settings buttons are outlined, the off toggle is visible, and the Alerts page lines up its controls and no longer cuts off its last caption.

## [0.1.73] - 2026-12-06

### Features

- Open a file of a session's diff at a line in your editor, also for a session on another machine. By default a pane beside the diff runs $VISUAL or $EDITOR on the session's machine. Set `editor` in settings.json to "zed" or "code" to open there instead, over ssh for a remote session.

### Improvements

- Delete and remove confirms use the danger color, so they look different from Save and Rename.
- The palette's group headings and the Drive properties labels use sentence case.
- Every menu marks the keyboard row the same way, and the page menu works with the arrow keys and Enter.

## [0.1.72] - 2026-12-06

### Features

- The Diff pane marks files as viewed: check a file's header or press v, and it folds and the next unviewed file comes up. Hide viewed (Shift-V) takes viewed files out of the rail and the stream. Marks belong to the session, so other windows see them, and a mark stops counting when the file changes again.

### Fixes

- On Linux, the app installs to its own folder, so an update or a second install.sh no longer touches your databases or herdr-core.
- In hive light, selected rows use a darker amber that is easy to read, and dialogs use one amber for buttons and focus rings.
- Light themes dim the page less under dialogs and panels, show panel rims, unchecked boxes, dialog tiles and row hover, and use one surface for dialogs. The working green in hive light is dark enough to read on white.
- The New session dialog says "New chat" in Chats mode and keeps the same height when you switch modes.
- The Settings nav marks the open section like the other trees do.
- "Needs you" toasts stand out from "finished" toasts with a bar on the left edge and a tint.
- The tasks board shrinks beside the detail panel instead of being covered by it.
- Welcome and What's New use the warm primary button, and their disabled text is readable.

## [0.1.71] - 2026-12-06

### Features

- The Diff pane can show the old and new sides in two columns (press s) and search the whole diff (press /, or Cmd-F on macOS), with the current match highlighted.
- Drive has a Shared project for documents that belong to no repo, and one project per agent workspace. The project picker groups them as Repos, Workspaces and Shared.
- [UI coming] Agents can leave reviews of a session's branch diff as line comments for you to read and act on. Reviews are kept as history, even after the session is deleted. Try it: `ktrl review state <session>`

### Fixes

- The Diff pane lists files in the same order as its file rail.
- The Linux app builds again.

## [0.1.70] - 2026-12-06

### Features

- The Drive pane has a search field that finds documents in the current project by the words in them. Up and Down pick a hit, Enter opens it, and the document opens scrolled to the first match with each query word highlighted.

### Fixes

- A schedule's Run now, Pause, Resume or Take over whose reply got lost can be retried safely: the machine answers with the first result instead of a conflict.

## [0.1.69] - 2026-12-06

### Features

- Welcome step 6 checks your setup on this computer and on each connected machine, with a one-click fix where one exists, then starts your first session (or a terminal when there is no repo folder yet).
- Open the Diff pane from a Diff button in the tab rows and the Code page, from "Open diff" in a session's menu, or from the palette.
- A localhost link in a terminal on another machine now opens that machine's port: the app forwards it over ssh and opens the link on this computer.
- A folder dropped on a terminal of another machine is copied to that machine. A second drop of the same folder lands beside the first instead of merging into it.
- [CLI only] Search Drive documents by the words in them, on every machine at once or in one project. Try it: `ktrl drive search "release notes"`

### Fixes

- Port forwards no longer leave an ssh process behind when the daemon stops.

### Improvements

- The hive dark theme uses the amber accent for selections, and info toasts use it for their dot.

## [0.1.68] - 2026-12-06

### Features

- A new Diff pane shows everything a session changed in one stream, as Hive's Changes view does. Open it from the + menu. It has a file rail as a tree or a flat list, folding, syntax colors and line numbers. You can pick what it compares (branch, uncommitted, staged, unstaged, last commit or a commit), open the unchanged lines around a hunk, and move with keys you can rebind in keys.json.
- After an update, the app offers to update linked machines that run an older ktrl, one machine at a time or all at once. "Don't ask again" or a Settings toggle turns the prompt off.
- Drive documents have Send to agent: pick a running session or chat, and the agent gets told to read the document. Agents on another machine than the document show but cannot be picked.
- Welcome step 5 imports a Hive setup on the machine you pick: repo folders, agents and rules by default, Drive root, agent workspaces and look if you tick them.
- [CLI only] Forward a port of another machine to this computer, so a dev server there opens in your browser here. Try it: `ktrl port forward <machine> 3000`

### Fixes

- A chat or session set to "Notify me: always" now alerts even when your global notification filters leave it out.
- An untouched keys.json from v0.1.54 or later now picks up new default shortcuts on upgrade.
- A workspace create, save, add or delete whose reply got lost can now be retried safely: the editor's button says Retry, and the machine answers with the first result instead of "the folder exists" or "not found".

### Improvements

- Task session chips show the session name and the live agent state (working, needs you, done or idle), and a click shows the session.
- The bell and the mod buttons in the page bar now share one counted button, so their badges line up. The notifications popup remembers its tab and Unread switch, and a second click on a page-bar button closes its popup.

## [0.1.67] - 2026-12-06

### Improvements

- [UI coming] The daemon now marks each machine that `machine.update` would bring to its version: a machine with no ktrl, one on another protocol generation, or one connected with another ktrl version. Offline machines are not marked until they connect. Try it: `ktrl machine list`

## [0.1.66] - 2026-12-06

### Features
- Copy a Drive Markdown document, or save it as a file on this computer, with its front matter, from More actions in the reader. It works for documents on other machines too. Drive is off by default: turn it on in features.json.
- [Backend only] Read a session's changes on its own machine against its branch, uncommitted, staged or unstaged work, the last commit or any commit, as files and hunks with line numbers. Try it: `ktrl diff changes <session> --base uncommitted`.

### Fixes
- `ktrl session send` no longer fails with "no reply from core" while another send to core is waiting.

## [0.1.65] - 2026-12-06

### Features
- Quick-add a task from the keyboard: press N in the tasks view and type a title with `repo:owner/name` and `tag:a,b` anywhere in it. Without a repo, the task takes its parent's.
- Move a Drive document or folder to another folder of its project with Move to... in its menu. Drive dialogs dim the whole window, like the other dialogs. Drive is off by default: turn it on in features.json.

### Fixes
- Marking a new chat folder as trusted for Claude Code no longer drops a change that a running Claude made to its config at the same moment.

## [0.1.64] - 2026-12-06

### Features
- Drive rows have a menu, from a right click, a hover button or the reader's More actions: New folder, Rename, Delete, Copy path and Reveal. An action that cannot run stays in the menu, faded, with the reason.
- The workspace editor adds, edits and removes schedules, so you no longer edit agent-workspace.yaml by hand.
- Archive finished tasks instead of deleting them: archived items leave the lists but stay in the store, and restore brings them back. The tasks view finds them with `is:archived`, and `ktrl task archive <id>` archives from the CLI.
- The task menu opens from board cards and from the task detail.
- [CLI only] Create an epic with its ordered children, refs and blockers in one call, all of it or none. Try it: `ktrl task create --input <file>`.

### Fixes
- A new workspace's first Claude chat, and a scheduled chat, no longer wait behind Claude Code's "trust this folder" question.

## [0.1.63] - 2026-12-06

### Features
- The welcome's third step picks the folders that hold your repositories on the chosen machine, with repo counts, and checks a typed path on that machine.
- [CLI only] A task that an agent creates from its session files under the session's repo, on any machine, unless it names another. Try it: `ktrl task create "title"` from a session.

### Improvements
- An open Drive document follows a move or rename in every pane, and its tab closes when the file is deleted, also from a shell or an agent.
- The hive dark theme takes Hive's amber accent, as hive-light does.

### Fixes
- The Drive sidebar is one surface, with machine notices inside its list.

## [0.1.62] - 2026-12-06

### Features
- A status bar under each session's panes shows its machine, branch, lines added and removed, uncommitted and unpushed work, the pull request with its checks and a copy link, and the session's tags. It replaces the mark in the pane header.
- Pick one custom notification sound in Settings > Alerts, with Preview and Reset. ktrlr keeps a copy, so the sound stays if the original file moves.
- The welcome's second step wires ktrl's tools and skills into each agent you picked, and says which agents can take which.

## [0.1.61] - 2026-12-06

### Features
- The welcome starts with your agents: it lists the ones found on the chosen machine, and you pick which to use, their permission level and the default. A second run keeps the profiles you already have.
- [CLI only] Make folders, and move, rename and delete Drive documents, on any machine. Try it: `ktrl drive mkdir <project> <path>`, then `ktrl drive move <project> <path> <to>`.

### Improvements
- The notifications popup groups repeats of one alert into one row with a count, shows each agent's icon and machine, and lets you dismiss any alert. Its unread count matches the bell's badge.
- Bars, tabs and sidebar sections share one spacing.

### Fixes
- A new terminal starts on the machine the sidebar picker names, not always on this computer.

## [0.1.60] - 2026-12-06

### Features
- Pane headers show the session's checkout state and pull request: changed files, ahead and behind, and the PR number with a checks dot. Click the number to open the pull request.
- Notification settings: desktop mode, Dock bounce, which events and kinds, do not disturb, quiet hours and muted tags. A session or agent can be set to Default, Always or Mute. Muting stops alerts but keeps the history.
- [CLI only] Import chosen parts of a Hive setup into a machine's ktrlr config: repo folders, agents, rules, the Drive root and agent workspaces. What you already have stays, and a second import changes nothing. Try it: `ktrl hive inventory`, then `ktrl hive import`.

### Fixes
- A Drive pane reopened after an update loads its files instead of showing Loading forever, reloads after the daemon reconnects, and shows an error with Retry when a load fails.

## [0.1.59] - 2026-12-06

### Features
- A bell in the page bar opens your notification history: rows grouped by day, filters with counts, search, an unread toggle and Mark all read. A click goes to the terminal or session on its machine.
- Mermaid diagrams in Drive open full screen.
- [CLI only] See what a machine's Hive setup can bring over before you import it: repo folders, agents, rules, Drive, agent workspaces and the look. Try it: `ktrl hive inventory --machine <name>`.

### Improvements
- Edit and confirm dialogs share one dialog look.

### Fixes
- `ktrl daemon stop` no longer times out when a linked machine starts a new daemon right after the old one stops.

## [0.1.58] - 2026-12-06

### Features
- Mermaid diagram cards in Drive zoom and pan. Drive is off by default: turn it on in features.json.
- ktrlr has a Discord server: the README, the site and the last page of the welcome link to it.

### Improvements
- Agent alerts come from one history in the daemon, for every terminal on every machine, also when no pane shows the agent. An alert for the agent you are looking at only plays its sound.
- The + page menu groups page kinds under Work, Docs, Activity and Mods.

## [0.1.57] - 2026-12-06

### Features
- Mermaid diagrams in Drive documents show as cards that fit the column. A diagram with an error shows Mermaid's message and marks the line in its source. Drive is off by default: turn it on in features.json.
- [Backend only] The daemon keeps a history of notifications for every machine's sessions, terminals and tasks, with read and unread state that survives a restart. Try it: `ktrl notify --title "hello"`, then `ktrl notification list --unread`.

## [0.1.56] - 2026-12-06

### Features
- Settings opens on a new Setup section that checks this computer and each connected machine, with a button for each fix a check names.
- A session whose clone failed can take a corrected remote from its Edit dialog, then Retry clones the new one.
- Drive draws Mermaid diagrams in documents, on every platform. Drive is off by default: turn it on in features.json.

- [Backend only] Each session reports its uncommitted file count, how far its branch is ahead of or behind its upstream, and its open pull request on GitHub, Gitea or Forgejo with state and checks, read on the session's own machine. Try it: `ktrl session show <session>`, then look for `git` and `pr`.

- When daemon.json has an error, the app shows one toast that opens Setup. The daemon keeps the last good config meanwhile.

### Improvements
- Each machine keeps at most 5 idle recycled clones of a repository and deletes the oldest above that. Set `max_idle_clones` in daemon.json to change the cap.
- Adding or updating a machine removes the older copies of ktrl it replaced, so they no longer pile up on the machine.

### Fixes
- A setting that a command just wrote is never undone by a config reload that started before it.
- Opening the command palette no longer gives every session a colour. Colours assigned that way are cleared.

## [0.1.55] - 2026-12-06

### Features
- A scope bar at the top of the Code sidebar holds the tab's filter, and its play and stop buttons start or stop every session and chat the filter lists, after a confirm that names them.
- [CLI only] Give session agents the ktrl tools and ktrlr skills when they start, per agent program and per machine, without touching your own agent config. Try it: `ktrl agent wire claude --mcp true --skills true`.
- [CLI only] Check whether a machine's ktrlr pieces work: daemon, herdr-core, agents, their wiring, ktrl on PATH, repo folders and Drive. Try it: `ktrl doctor`, which checks every machine, or `ktrl setup check --machine <name>`.
- [CLI only] Find and set the folders that hold your repositories on any machine. Try it: `ktrl repo folder suggest`, then `ktrl repo folder set ~/code`.

### Fixes
- Each page tab keeps its own sidebar folds, cursor, scroll and focus.
- The Drive sidebar's Files tree sits in the same recessed well as Recent.

## [0.1.54] - 2026-12-06

### Features
- Tag sessions, chats, terminals and tasks on any machine, and list every machine's tags with counts: `ktrl tag edit session <id> --add review`, then `ktrl tag list`.
- On Linux and Windows, a Drive HTML document has an Open in browser action. The browser gets a copy of the page without the files beside it. Drive is off by default: turn it on in features.json.

- [CLI only] Each machine's daemon finds which agents it has and saves your agent choices and permission level. Try it: `ktrl agent detect claude codex`, then `ktrl agent set claude --level auto`.
- The Code filter narrows chats, terminals and pinned items as well as sessions: `tag:` and name words match every kind, and `kind:chat` is new.
- One Edit dialog sets the name and tags of a session, chat, terminal or task, from Edit... in the pane or task menu.

### Improvements
- Dialogs and popups can show any view, and close on Escape unless they hold a terminal.

### Fixes
- Editing a workspace whose chat is stopped no longer opens the editor in another chat's tabs.
- Chats can be deleted from the app: the Delete dialog says a chat has no checkout and that its workspace folder stays.
- Updating a machine starts its new daemon, so the machine no longer shows as incompatible right after an update.

## [0.1.53] - 2026-12-06

### Improvements
- Drive's rendered HTML pages behave like the rest of the window on macOS: a click focuses their pane, dividers drag across them, and a page reloads when its document changes.
- Scrolling a sidebar with many sessions is smooth.

### Fixes
- Drive and Runs show their own icons in the page menu instead of a blank square.

## [0.1.52] - 2026-12-06

### Features
- On macOS, Drive shows HTML documents as rendered pages, from any machine. Pages run in a sandbox: links to other documents in the project open in the pane, and web links open in your browser. Drive is off by default: turn it on in features.json.
- [CLI only] Ids in `ktrl` replies name their machine, this one's as `local/<id>`, and every command takes either form. Try it: `ktrl session list`, then pass a `local/` id to `ktrl session show`.

### Improvements
- While ktrlr is in the background, every agent sends a desktop notification when it finishes or needs you, and a blocked agent bounces the Dock once. Toasts wait for you to come back instead of timing out.
- Sidebar session rows drop the branch name and show their start time only on hover.

### Fixes
- An agent that stops or crashes mid-turn alerts as stopped.
- Clicks on embedded native views work under hover-only controls.

## [0.1.51] - 2026-12-06

### Fixes
- Settings uses the active theme's own colours for its page, section list and cards, and its selection keeps one colour in light and dark.
- Info toasts have a blue dot, so they no longer look like blocked toasts in light themes.
- Empty-section hints in the sidebar sit where the section's first row would be.

## [0.1.50] - 2026-12-05

### Features
- An agent can open a Drive document beside its session, on any machine. It opens as a background tab with a dot until you look at it. Drive is off by default: turn it on in features.json. Try it: `ktrl drive show <path> --session <id>`.

### Improvements
- Agent toasts name the session, say what it is working on or waiting for, and show the repo, the agent and, for another machine, its name. A blocked agent's toast has an amber bar.

### Fixes
- A diff of a whole file never follows a link to a file outside its repository.
- A commit on another machine can be retried safely, and a slow commit hook no longer looks like a lost reply.

## [0.1.49] - 2026-12-05

### Features
- [CLI only] Send to a session only when its agent's input box is empty, so a script never types into your draft. A box with text, or a screen with no box, refuses the send and types nothing. Try it: `ktrl session send <session> "text" --if-input-empty`.

### Fixes
- Each sidebar section's header band is lighter than the list under it in every theme, not only the Hive themes.
- Repository rows show on one line.

## [0.1.48] - 2026-12-05

### Features
- [Backend only] Each agent session reports what its input box holds, so a script can tell whether you have a draft there before it types. Only an empty box is certain for now. Try it: `ktrl session read <session>`, then look for `input`.

### Improvements
- The Drive tree has Recent and Files sections, with file-type icons. Drive is off by default: turn it on in features.json.

## [0.1.47] - 2026-12-05

### Improvements
- The Drive reader reads like a document: text in a centered column, the scrollbar at the pane's edge, and the title and properties scroll away with the text. Drive is off by default: turn it on in features.json.
- Code blocks in Drive drop their header bar and offer a copy button on hover.
- Every sidebar section uses the same row shape as Pinned: square, full-width rows with a gap between them, a quiet left bar for the shown row, and tooltips that stay inside the sidebar.

## [0.1.46] - 2026-12-05

### Features
- [CLI only] Clean up old finished work in bulk, on any machine: recycled sessions and done or cancelled tasks older than a week by default. Sessions with work at risk are skipped and listed. Try it: `ktrl session prune --older-than 7d`, or `ktrl task prune`.

### Fixes
- Waiting on sessions with `ktrl session wait`, or sending with `--wait`, works past a minute. A wait also ends at once with the machine's name when a watched session's machine goes offline.
- An agent that opens the Code page shows the Code tab you have open instead of adding another one.
- Unnamed terminal tabs take the same name as their sidebar row instead of "shell".

## [0.1.45] - 2026-12-05

### Features
- [CLI only] Store small JSON records under a namespace and key, on any machine, and write only if a record is still at the version you read. Try it: `ktrl kv set <ns> <key> '<json>' --version 0`, then `ktrl kv list <ns>`.
- [CLI only] Wait until sessions on any machine reach a status such as done or blocked, instead of polling. Waits longer than a minute end early for now. Try it: `ktrl session wait <session> --until done --timeout 50`.
- [CLI only] Send to a session only when its agent is ready or done, judged by the status you see. Try it: `ktrl session send <session> "text" --if ready`.
- [Backend only] Each session's agent reports how much of its context it has used, read from its status line. Try it: `ktrl session list`, then look for `context`.

### Improvements
- Code highlighting in Drive and in mod editors covers TypeScript, TSX, TOML and Dockerfiles.

### Fixes
- A send that its readiness check refuses reports a conflict instead of an internal error.

## [0.1.44] - 2026-12-05

### Features
- Start a chat from a workspace row's + in Code, or from the palette with "New chat in <workspace>". Workspaces on another machine say which one.

### Improvements
- Chats live in Code now: Pinned, the Chats section and the workspace editor. The separate Chats page is gone, and a saved Chats tab becomes your Code tab.

## [0.1.43] - 2026-12-05

### Features
- Drive shows code in color, in code blocks inside documents and in code files, which open read-only with line numbers and folds. Drive is off by default: turn it on in features.json.
- If you reach ktrlr's terminals from the Herdr phone app, done and pinned stay in step between the phone and the desktop.

### Improvements
- Sidebar sections in Code are easier to tell apart: each header is a band, with its rows in a recessed well, in Hive's colors. Selection and hover change color instead of filling the row.
- Terminal rows show useful names instead of all reading "shell": a rename, else the running program, else the folder. Rows that still match show their parent path or machine.

## [0.1.42] - 2026-12-05

### Features
- The workspace editor opens as a tab from a workspace's row in Code. Each schedule shows the machine that runs it, and Run here moves it to this machine.
- [CLI only] See a folder's changed files and one file's diff, and commit, on any machine, with git running on that machine. Try it: `ktrl repo status <path> --machine <name>`.

### Fixes
- Terminals that other tools start in a session's space count as that session's terminals, in the sidebar and in `ktrl session show`.
- The Agents list includes agents of sessions and chats that have no pane open in this window.
- View panes such as Tasks and Drive have rows under their session in the tree, and the tab on screen can be dragged.

## [0.1.41] - 2026-12-05

### Features
- Code sidebar sections can size themselves to their rows, up to 40% of the sidebar, then scroll. Turn it on with Auto height in a section's menu; dragging a section's edge makes it manual again.
- The Drive reader shows file trees, call trees and pull request or issue cards in documents agents write. A card opens its link. Drive is off by default: turn it on in features.json.

### Improvements
- Spaces group by repo using the repo, branch and ahead/behind that the folder's own machine reports, so spaces on other machines group correctly, one group per machine.
- The default Code layout orders its sections Pinned, Agents, Terminals, Sessions, Spaces, then Chats, collapsed. Saved Code layouts take the new order once.

### Fixes
- An auto-height sidebar section keeps all its rows after a mod redraws it.

## [0.1.40] - 2026-12-05

### Features
- The Code tree shows an age badge, such as 9d, on sessions that are a week old or more, so old checkouts are easy to spot. Set the threshold with `session_age_days` in settings.json, or 0 to turn it off.
- What's New shows release notes as sections, with a badge on items that have no UI yet.
- Drive documents show their front matter as a small table above the text, and `drive.reader` in settings.json sets the text size, line spacing and width, applied at once. Drive is off by default: turn it on in features.json.
- [CLI only] The repo and branch of a folder are read by the machine that has the folder, ready for grouping the sidebar by repo. Try it: `ktrl repo info <path> --machine <name>`.

### Fixes
- Drive says when there are no projects yet instead of loading forever.

## [0.1.39] - 2026-12-05

### Features
- A Drive page, and a Drive view for any pane, show the plans, research and notes agents save to Drive on all your machines, and refresh when documents change. Drive is off by default: turn it on in features.json. HTML documents do not show yet.
- The Code sidebar ends with a Chats section grouped by workspace. It shows running and recent chats and folds older ones into one row. Clicking a stopped chat resumes it, and chats a schedule started carry a clock badge.
- The Ktrlr workspace chat can walk you through reaching your terminals and agents from a phone or another computer: a private network, ssh keys and keeping the computer awake.

### Fixes
- The key names in the help for sending keys to a terminal match what it accepts, such as `ctrl+c` and `esc`.

## [0.1.38] - 2026-12-05

### Features
- Scope a Code tab to one machine from the machine picker at the bottom of the Code sidebar. The sidebar shows only that machine, new sessions, terminals, chats and launchers start there, and each tab remembers its scope.
- [Backend only] The daemon announces when documents under your Drive folder change, on this machine and on linked ones, ready for the Drive view. A linked machine on an older ktrl shows as Incompatible until it updates. Try it: `ktrl events --topic drive`, then edit a document under your Drive folder.

### Improvements
- A terminal labeled `ktrlr.keep=0` closes when its program ends instead of turning into a shell, so tools that watch it see the program end.

### Fixes
- A Drive folder that cannot be watched, such as a missing folder on Linux, no longer keeps one CPU core busy and no longer blocks a later change to the Drive folder setting.

## [0.1.37] - 2026-12-05

### Features
- The Code sidebar has a Pinned section at the top with your pinned chats, sessions and terminals from every machine. Rows from another machine show its name, and you can drag rows to reorder them.
- Saved views for Code and Tasks: name a search in settings.json and open it from the + menu as its own tab. A saved Code view can also choose which sidebar sections it shows.
- Switch a tab's saved view in place, then save or revert your changes. A dot shows when the tab differs from its saved view.
- A launcher can list the machines it runs on.

### Fixes
- A launcher such as lazygit on a session from another machine runs on that machine. If the program is missing there, one notice names the program and the machine.
- Adding a machine no longer fails right after a good install, works for a machine that core already knows, and keeps the name you gave it.

### Improvements
- The Agents list in Code shows only agents that are waiting on you, and hides when none are.
- Each Tasks tab keeps its search and its board or list view across restarts.

## [0.1.36] - 2026-12-05

### Features
- Edit session (Edit chat for chats) is one dialog for the name and tags, with tag chips and suggestions.
- [CLI only] Pin any terminal or session, on any machine, in the order you choose. A pin stays while its machine is offline and goes when its terminal or session is deleted. Try it: `ktrl pin add session <id>`, then `ktrl pin list`.

### Fixes
- Sessions on a machine you added can open from ktrlr. Adding a machine now puts it in ktrlr's core session, and `ktrl machine update` repairs machines added before.
- Installing ktrl on a machine also links hc and herdr-core beside it, so sessions there can start terminals.
- Chats no longer offer Recycle or other actions they do not support. Closing a chat's space stops it, and Start brings it back.
- Long option text in the Approvals popover wraps inside its row.

## [0.1.35] - 2026-12-05

### Fixes
- Recycling a session no longer flashes a dialog. The dialog opens only when the session has work at risk.
- Page tabs no longer disappear when their page kind is briefly unavailable, for example during an upgrade. They come back in place with their name and filter.
- Menus show a session's Notify me, color and pin changes right away instead of the old state.
- The Runs filter row fits a narrow pane, and its session filter shows the session's name.

### Improvements
- Runs has one home: the Runs page. Sessions no longer open their own Runs pane, and the Runs page can still filter to one session.

## [0.1.34] - 2026-12-05

### Features
- Each schedule runs on one machine, even when several machines share a workspaces folder. A schedule you add belongs to the machine you added it on, and `ktrl schedule own` moves it to another.
- The workspace editor has a Schedules section with each schedule's cron, next and last run, and state. You can pause, resume or run a schedule from there.
- Adding a Linux machine (x86_64 or arm64) from a Mac installs ktrl on it. Releases now include Linux builds of ktrl, shortly after the Mac release is published.

### Fixes
- Linking a Linux machine works. Before, the connection timed out.
- Adding a machine whose SSH host key is unknown, or whose login is refused, tells you which one it is and how to fix it.

## [0.1.33] - 2026-12-05

### Features
- Machines you add with `hc machine add --via`, such as a fly machine or WSL, now link from ktrlr with no hand-written override in daemon.json.
- Chats you show in Code sit in their own Chats group at the top of the Code tree, in every sort order.
- The new-chat dialog and the workspace editor show each agent's own icon, such as Claude, Codex or Pi.
- Mods can give a chip a color tone. The Approvals mod shows Recommended in green.

### Fixes
- Switching between the Code and Chats pages no longer shows Code's terminal on Chats, and a workspace form opened on Chats stays there.
- A failed ktrl install on another machine removes its partial file, or tells you where it was left. Two installs to the same machine no longer collide.
- The Approvals pill updates its count as soon as you answer a request, and checks for new requests every 3 seconds instead of every 20.
- Clicking an approval toast opens the Approvals list from its pill, or near the top of the window when the pill is hidden, instead of clipped at the bottom edge.
- Old key bindings for the removed picker open the go-to palette instead of an error, and an error that repeats shows one toast instead of a stack.

### Improvements
- The Approvals pill matches the size and shape of the page bar's buttons.

## [0.1.32] - 2026-12-05

### Features
- A built-in Ktrlr agent workspace comes with ktrlr. A chat started there has the ktrl tools and skills that know how ktrlr is configured, so it can help you set things up.
- Adding a machine installs ktrl on it through herdr-core, so machines that core reaches with --via work too. A machine of the same OS and CPU as yours gets your copy; other platforms still need ktrl installed by hand until releases include their builds.
- A session's + button now starts things: its agent, a terminal, and the session's own Tasks and Runs. Right-click or the more button configures the session. Tasks and Runs opened from a session show only that session's work.

### Improvements
- The Sessions search hides behind a search icon in the Sessions header. Click it, or press / or Cmd+F in the list, to search. Esc clears the search and closes the field.
- Badges, chips, labels, buttons and code blocks look the same across every view and mod, and code blocks are easier to read.
- The New, Open and Remove worktree items are gone from the space menu. A ktrlr session is already its own checkout.

### Fixes
- Renaming a page tab from its menu puts the cursor in the name field. Before, the name you typed went to the terminal.

## [0.1.31] - 2026-12-05

- fix: let the daemon lock test wait for a forked child to drop the lock
- fix: open the session risk dialog only when its answer needs one
- fix: pass the machine id to run_spec for the setup terminal
- chore: regenerate third-party notices for the daemon's jiff dependency
- fix: end the hostile test relay without python interpreter shutdown
- feat: name the caller's machine in KTRLR_SESSION
- feat: move the daemon.json machine entry when machine.rename runs
- fix: let the hostile relay stop a delay when the test calls behave()
- feat: run agent workspace schedules in the daemon
- feat: run per-repo setup commands in a setup terminal before the agent
- chore: cap cargo build jobs and priority in just recipes
- feat: let a mod run long programs and read their output as it comes
- feat: apply per-repo rules for agents, branches, copies and terminals

## [0.1.30] - 2026-12-05

- fix: start the daemon.json watch off the daemon open path
- feat: let a running mod add command palette rows
- chore: regenerate third-party notices for the daemon's sha2 dependency
- feat: tell a mod view pane which space, session and checkout it opened in
- fix: start the agent workspace watch off the daemon open path
- feat: add the Approvals mod, the first Hive applet rebuilt for ktrlr
- feat: add a status slot to the page bar that mods fill from mod.json
- chore: regenerate command docs
- feat: let an agent end its own session with a session token
- feat: run mod programs with the person's shell environment
- feat: give mods modDir() and openPath(), and document copy and open_url
- feat: give mod exec stdin and env, here and on other machines
- chore: regenerate command docs
- feat: edit, create and delete agent workspaces in a workspace view
- feat: add op_id idempotency keys, hostile-machine harness and Retry

## [0.1.29] - 2026-12-05

- fix: start a folder watch without the registry lock
- feat: create, update, delete and add agent workspaces in the daemon

## [0.1.28] - 2026-12-05

- feat: show agent chats on a chats page with a new-chat dialog

## [0.1.27] - 2026-12-05

- fix: count only a script's CPU time against its interpreter budget
- fix: keep daemon child output from hanging on an inherited pipe

## [0.1.26] - 2026-12-05

- feat: dim an offline machine's runs on the Runs page
- feat: pick the machine for a new session in the new-session dialog
- feat: start agent chats in workspaces as sessions of kind chat

## [0.1.25] - 2026-12-05

- feat: route run and repo ops to every machine

## [0.1.24] - 2026-12-05

- fix: refresh third-party notices for the daemon's workspaces dependency
- fix: stop machine.list from waiting behind a stalled core machine list
- feat: serve agent workspaces from the daemon on every machine
- feat: show tasks from every machine in the tasks view
- fix: refresh third-party notices for the workspaces crate
- fix: refresh third-party notices for the ktrl dev-dependency
- feat: read and write hive's version 6 agent workspaces
- feat: route task ops to the machine that owns the task

## [0.1.23] - 2026-12-05

- fix: set offline on the sort menu's group headings
- fix: name a launcher's missing cwd instead of the shell
- feat: show sessions from every machine in the tree, dimmed when offline
- feat: sort the sessions section by priority, repository, machine or tag
- feat: list back and forward in the macos window menu
- feat: go back and forward through tasks and sessions a page showed
- feat: keep agent pins in the daemon, not as a core label
- feat: let a mod register a view kind that opens as a pane

## [0.1.22] - 2026-12-05

- feat: route session ops to the machine that owns them
- fix: do not select a terminal cell on a click with a small drift
- feat: start a new session on the code tab's machine and repo
- feat: keep sidebar clicks and the shown session per code tab
- feat: run Settings > Machines and machine-add on the daemon's machine ops

## [0.1.21] - 2026-12-05

- feat: give the code tab filter the tasks query field and filter menu
- fix: say session or terminal where the ui said space

## [0.1.20] - 2026-12-05

- feat: fold go to into the command palette with hive's scope tabs
- feat: link remote machine daemons and add ktrl machine ops
- fix: update picker and palette script tests for session names
- feat: open several Code tabs, each with its own sidebar filter
- feat: add a Runs page that lists every run with filters and its log
- feat: give the command palette hive's row look
- feat: go to lists sessions by name, repo and branch, and tabs by label

## [0.1.19] - 2026-12-05

- feat: resize the task detail panel and reset dividers on double-click
- feat: rename page tabs in place, and keep the first letter in view
- feat: show create runs on session rows and open a run's log in a tab
- fix: start every terminal in a session's space through session.open
- feat: add first-class session tags

## [0.1.18] - 2026-12-05

- fix: regenerate the op catalog lock after two schema changes crossed
- feat: drag a tab into another tab's split, and a pane out to a tab
- feat: stop a session when its last terminal ends and open terminals in it
- fix: stop a section drag from latching the divider above it
- feat: store the machine on every session and task record
- fix: sort the sessions tree by name, A-Z and natural, within repos A-Z

## [0.1.17] - 2026-12-05

- fix: count task.delete in the MCP round-trip test
- fix: count task.delete in the MCP tools test
- test: list task.delete as pending a two-machine test
- feat: name the machine on every daemon event and snapshot
- fix: keep the first letter of a label in view while renaming it
- feat: assign, unassign and delete tasks from the task menu
- test: add a second test daemon for multi-machine tests in CI

## [0.1.16] - 2026-12-05

- fix: give debug builds a larger JS budget so mod tests pass under load
- fix: open a session row's + in that session when it has no terminals
- fix: gate the split chooser and menus on sessions, and drop launchers
- fix: give view panes the pane header and right-click menus
- feat: open lifecycle dialogs at once and remove sessions optimistically

## [0.1.15] - 2026-12-05

- docs: add Hive's remote-machine patterns and checks to the multi-machine skill
- fix: stop taking a record without a machine as local in the app
- fix: give session rows Hive's hover + and ⋮, and keep the X off the branch
- feat: make the tasks query text the only place filters show
- fix: list the chosen machine's agents in the new-session dialog

## [0.1.14] - 2026-12-05

- test: check the multi-machine rule in the gate, and add its skill
- feat: create one or many sessions with one session.create
- feat: open, move and close page tabs, with Code as the only default
- build: add just trim and drop incremental data for vendored crates
- feat: ask what goes in a split from the pane header's split icons

## [0.1.13] - 2026-12-05

- fix: give terminal and session records the machine they run on
- fix: let Enter take the risk dialog's primary action
- feat: show creating and failed sessions, fix dialog button order
- feat: create sessions as async runs and record recycle as a run
- feat: stop, start, recycle and delete sessions from the app
- fix: rename a label in place, as in Hive, with no input box
- docs: add How we build ktrlr to AGENTS.md
- feat: fold sidebar sections to their header

## [0.1.12] - 2026-12-05

- fix: lift the whole tree row in a drag and hide status under the X
- feat: stop, start, delete sessions and check risk before recycle
- feat: open tasks as a pane in a split or a tab
- fix: restore session_views.rs dropped by da2acb5
- fix: clear a session's color only from the No color swatch
- feat: two-level tasks filter and sidebar sections that move

## [0.1.11] - 2026-12-05

- feat: drag terminals to reorder them in the sidebar
- feat: rename and close terminals the same way in the tree and the tabs

## [0.1.10] - 2026-12-05

- fix: hang button menus from their button instead of the pointer
- feat: record daemon background work as runs with steps and live logs
- fix: let people remove a session's color
- fix: show a created session's space when it arrives, not before
- fix: show the session tree's cursor only for keyboard focus

## [0.1.9] - 2026-12-05

- fix: list only daemon sessions in Sessions, other spaces' terminals in Terminals
- fix: make the enabled primary button full accent and disabled neutral
- fix: give each launcher one popup that its key hides and shows

## [0.1.8] - 2026-12-05

- feat: start sessions as git worktrees off one shared clone per repo
- fix: keep the keyboard in a select's search and give its rows room
- fix: resolve THIRD-PARTY-NOTICES conflicts when the release rebases
- fix: close the task detail panel with X, Esc, a second click and tasks.detail
- fix: match Hive's session tree indent, guides and group headings
- fix: drop the folder and branch from the terminal pane header
- feat: notify the desktop when a chosen agent or session needs you

## [0.1.7] - 2026-12-05

- feat: start a terminal from + in the plain terminals space
- feat: open TUI launchers such as lazygit in a popup terminal
- test: keep the Agents panel on the Code page
- feat: mark a session with a color in the tree and its tabs

## [0.1.6] - 2026-12-05

- feat: show and hide sidebar sections from a Sections menu
- feat: dev instances stop with their parent, and just dev-stop
- feat: release a tested commit of main with just release <version> <sha>
- docs: point the ui-design skill at the shared dialog and form widgets
- feat: open the new-session dialog with cmd-n, the palette and the sidebar
- feat: add a new-session dialog built from shared form widgets
- feat: add session.update to rename a session and change its props

## [0.1.5] - 2026-12-05

- build: keep only line tables in dev and test builds
- docs: add a ui-design skill with Hayden's UI rules
- fix: mark the selected session row with a left bar, not a full fill
- feat: give every drag surface the same drag color
- feat: list plain terminals in a Terminals sidebar section
- fix: lock the height of the page bar and the terminals tab row
- feat: open views such as Tasks as tabs inside a coding session
- fix: send a new tab with no space open to a plain terminals space
- feat: track repos in daemon.json and list them with repo.list
- docs: add the multi-machine rule to AGENTS.md
- feat: remove herdr's feedback feature
- fix: keep the page bar's sidebar button in place on pages without a sidebar
- feat: make the task comment box a multi-line text area
- fix: list only installed agents in the new tab menu and drop Goose

## [0.1.4] - 2026-12-05

- feat: resize a page's sidebar and move it to the other side
- fix: group sessions by origin so clones of one remote share a band
- feat: let tasks.open pick the list or board and set the search query

## [0.1.3] - 2026-12-05

- feat: bring the tasks view to Hive's standard with list, board and search
- fix: update the palette and Settings script tests for pages
- fix: regenerate third-party notices in the release commit
- feat: show the ktrl daemon's sessions in the sidebar tree
- feat: drag tabs to reorder them, with keys to move them too
- chore: regenerate third-party notices after the session ops
- feat: serve coding sessions and terminal ops from the ktrl daemon
- feat: page tabs open from +, more than once, and close
- chore: regenerate third-party notices after the sessions crate
- chore: regenerate third-party notices after the v0.1.2 bump
- feat: hide layouts from people: open on a page, pick pages not layouts
- feat: add the sessions crate with Hive's session records and git work
- feat: add a native tasks view that the tasks feature registers

## [0.1.2] - 2026-12-05

- fix: label a session tab Claude, not Claude Code
- feat: add pages: top tabs that are whole layouts with their own sidebar
- feat: shorten the + menu and call Claude Code "Claude"
- feat: give the Hive dark theme quieter neutral colors
- fix: put the spare terminal height below the last row
- feat: show coding sessions as a tree in the sidebar
- feat: start the ktrl daemon from the app and ship ktrl with it
- fix: serialize the op catalog with sorted keys
- fix: stop the windows update hint from naming herdr's installer
- feat: typed session calls and a label-keyed status watch in core-client

## [0.1.1] - 2026-12-05

- docs: describe update commands without herdr's core feed
- fix: keep CHANGELOG.md on the release version
- docs: teach agents ktrl in the app guide and build ktrl static in CI
- docs: publish the ktrl protocol and lock the op catalog
- refactor: move the herdr-core client into crates/core-client
- feat: serve the ktrl op catalog as MCP tools with ktrl mcp
- feat: add the ktrl binary with daemon auto-start and task commands
- feat: load and watch daemon.json for the ktrl daemon log level

## [0.1.0] - 2026-12-04

- The first ktrlr release.
