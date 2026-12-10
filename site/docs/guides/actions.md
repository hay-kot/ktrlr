---
title: Actions
description: Add your own commands, new sessions and links to inbox item menus, session menus and the session status bar with actions.yml.
---

# Actions

An action is a command you define once and run from a menu: a shell command, a new session or a web page, run on an inbox item or a session. You list them in `actions.yml` in the config folder, and they show in an inbox item's **⋮** menu, a session row's menu or the session status bar.

## Write actions.yml

Each machine reads its own `actions.yml`, in its config folder (`~/.config/ktrlr`), and runs its own actions there. The daemon applies each save at once. A file it refuses keeps the last good actions and writes the reason to `actions.error`; `ktrl action list` shows it too.

```yaml
# yaml-language-server: $schema=/Users/demo/.local/share/ktrlr/built-in/ktrlr/schemas/actions.schema.json
actions:
  - id: merge
    label: Merge
    type: shell
    applies_to: [pr]
    icon: git-merge
    command: gh pr merge "$KTRLR_ITEM_URL" --squash
  - id: work-on
    label: Work on it
    type: launch-session
    remote: "git@github.com:{{ item.repo }}.git"
    prompt: "Look at {{ item.url }}. {{ inputs.notes }}"
    inputs:
      - {name: notes, label: Notes, type: multiline, placeholder: "What to do"}
  - id: open-repo-web
    label: Open repo on web
    type: open
    targets: [session, statusbar]
    icon: github
    url: "{{ session.pr.url or session.repo.web_url }}"
```

Every action has an `id` (lowercase letters, digits and `-`), a `label` and a `type`. An unknown key, a repeated id or a field of another type, such as `command` on an open action, is an error.

## Action types

| Type | What it does | Fields |
| --- | --- | --- |
| `shell` | Runs a command on the machine that owns the file. | `command` or `args`, `cwd`, `timeout` (default 1m, at most 30m), `env` |
| `launch-session` | Starts a code session. | `remote` or `workspace`, `prompt`, `agent`, `tags` |
| `open` | Opens a web page on the computer you clicked on. | `url` |

### Shell actions

`command` runs with `sh -c` (`cmd /C` on Windows), in your home folder unless `cwd` says otherwise. It is never a template: the item and the inputs reach it as environment variables, so a title such as `$(rm -rf ~)` stays text.

- `KTRLR_ITEM` is the whole item as JSON, and `KTRLR_ITEM_<FIELD>` each top-level value, such as `KTRLR_ITEM_URL`, `KTRLR_ITEM_TITLE` and `KTRLR_ITEM_NUM`.
- `KTRLR_INPUT_<NAME>` is each input.
- A session action gets `KTRLR_SESSION_ID`, `_NAME`, `_PATH`, `_BRANCH`, `_REPO`, `_WEB_URL` and `_MACHINE` instead, and runs in the session's folder.

To run a program with no shell, give `args` instead of `command`. The first element is the program; each element after it is a template and becomes exactly one argument:

```yaml
  - id: note
    label: Save a note
    type: shell
    args: [sh, -c, 'echo "$1: $2"', note, "{{ item.title }}", "{{ inputs.note }}"]
    inputs:
      - {name: note, label: Note, type: text, required: true}
```

A run whose command exits with a code other than 0 fails, and one past its `timeout` stops with all the processes it started.

### Launch-session actions

A launch-session action starts a session from `remote` (a template, such as `"git@github.com:{{ item.repo }}.git"`) or from `workspace` (such as `local/workspace/home`), with an optional `prompt`, `agent` and `tags`. Its dialog asks which machine starts the session, this computer first. The session keeps the item it came from, as Start session does (see [Inbox](inbox.md#start-a-session-from-an-item)).

### Open actions

An open action renders `url` and opens it on your computer, even when the action belongs to another machine. Only an http, https or mailto address opens. Put a value inside a query through `urlencode`:

```yaml
  - id: search
    label: Search the title
    type: open
    url: "https://duckduckgo.com/?q={{ item.title | urlencode }}"
```

## Where actions show

`targets` lists where an action shows. Leave it out for `[item]`.

- `item`: an inbox item's **⋮** menu, on its row and in its detail header. `applies_to` limits it to item kinds such as `pr` and `issue`, in any case. Without `applies_to`, the action applies to every item.
- `session`: a session row's menu (right-click or **⋮**).
- `statusbar`: a button at the right of the session status bar. `statusbar: {label: false}` draws only the icon, with the label as its tooltip.

Session and status bar actions come from the `actions.yml` of the session's machine and run there. The status bar reads the list again every 10 seconds.

`icon` names an icon of the app, such as `github`, `git-merge`, `globe`, `eye`, `bug`, `play`, `terminal` or `server`, or a path to an `.svg` file: absolute, `~/...` or relative to `actions.yml`. The icon draws in one colour, so an svg should use `currentColor`. A name the app does not have refuses the file, and the error lists the names it has. Without `icon`, a shell action draws `terminal`, a launch-session action `play` and an open action `globe`.

## Ask for inputs

`inputs` makes a click open a dialog first. Each input has a `name` (lowercase letters, digits and `_`), a `label` and a `type`:

- `text`: one line.
- `multiline`: several lines.
- `select`: one of `options`. `default` must be one of them.

Each also takes `placeholder`, `required` (default false) and `default`. Templates read an input as `inputs.<name>`, and an empty input is `''`.

## Template values

`remote`, `workspace`, `prompt`, `url` and each element of `args` are templates in Jinja syntax: `{{ item.title }}` prints a value, `{{ a or b }}` falls back, `{% if inputs.notes %}...{% endif %}` branches, and filters such as `urlencode`, `lower` and `join` format. Printing a value that is not there fails the action with an error that names it, so write `{{ item.body or '' }}` for a field some items lack.

| Value | What it holds |
| --- | --- |
| `item` | An item action's item, as its source wrote it: `item.title`, `item.url`, `item.repo`, `item.num`. Null for a session action. |
| `inputs` | The inputs by name. |
| `machine.name` | The name of the machine that runs the action. |
| `session.id`, `session.name`, `session.path`, `session.branch`, `session.machine` | A session action's session. Null for an item action. |
| `session.repo.owner`, `.name`, `.full_name`, `.remote`, `.web_url` | The session's repository, such as `acme`, `api` and `acme/api`. Null without one. |
| `session.pr.number`, `.url`, `.title`, `.state`, `.draft`, `.checks` | The branch's pull request. `state` is `open`, `merged` or `closed`, and `checks` is `passing`, `failing`, `pending` or null. Null without one. |

## Run an action

In the app, pick the action in a menu or click its status bar button. An action with inputs, and every launch-session action, opens a dialog first; the others run at once. A run the daemon refuses shows a toast.

From a terminal, `ktrl action list` shows a machine's actions and the file's error, and `ktrl action run` runs one as a run:

```sh
ktrl action list --kind pr
ktrl action run note --item <item> --inputs '{"note": "flaky test"}'
ktrl action run open-repo-web --session <session>
```

Replace `<item>` with an item id from `ktrl inbox item list`, such as `local/i-fakj4984`, and `<session>` with a session id such as `local/s-1a2b`. Follow a shell run's output with `ktrl run logs <run> --follow`. An open action prints its address and opens nothing. A missing required input, a select value outside its options or an action that does not apply to the item's kind fails before anything runs.

## Settings and files

| Setting or file | What it does |
| --- | --- |
| `actions.yml` in the config folder | The machine's actions. A missing file means no actions. |
| `actions.error` in the config folder | Why the daemon refused the file, while it does. |
| `actions.schema.json` and `template-context.schema.json` in `built-in/ktrlr/schemas/` of the data folder | Every key and every template value, for your editor. |

## Related

- [Inbox](inbox.md)
- [Sessions](sessions.md)
- [Workflows](workflows.md)
- [Write a plugin](write-a-plugin.md#use-the-json-schemas)
