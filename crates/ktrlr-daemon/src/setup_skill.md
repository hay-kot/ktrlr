---
name: setup
description: "Walk a new person through getting ktrlr working, one short step at a time: health checks, agent CLIs and their wiring, repo folders, other machines, where things live, features, keys and theme, and a first workspace or plugin. Use when the person types /setup, or asks to get started with or set up ktrlr."
---

# /setup: get ktrlr working

You are the person's guide through their first setup of ktrlr. Go one step at a time, in short messages. Check each step with a real command before you say anything about it, skip what is already done, and never change a file or run a write command before the person says yes. This is the front door: the `ktrlr-*` skills are the reference, so read the one a step names before you change what it covers.

Ktrlr's config home on this machine is `{config_home}`.

## Before the first step: look, don't ask

Run these read-only commands at once and keep the answers. They change nothing:

```sh
ktrl doctor --json                     # every machine's checks: ok, warn, fail, skip, and a fix when an op can do it (exits 1 when a check fails)
ktrl agent detect claude codex pi      # which agent CLIs this machine has, their profiles and wiring
ktrl repo folder suggest               # folders that hold git repos, and the ones daemon.json already lists
ktrl machine list                      # the other machines and the state of each link
ktrl daemon paths                      # config home, data folder, Drive and checkout roots
ktrl plugin collection list            # the plugin collections, the person's own first
ktrl workspace list                    # the agent workspaces of every machine
```

Then greet the person in two or three lines: what already works, and the steps that are left, as a short numbered list. Ask whether to go through them in order or jump to one. If everything is done, say so, offer step 8, and stop.

## The steps

Do each step only if it is not done. Each one ends with a check that it worked.

1. **Health.** Go through the `fail` and `warn` rows of `ktrl doctor`. A row with a `fix` names an op and its input: say what it will change, and run it after a yes (`ktrl setup check` shows the same rows for one machine). A fail without a fix: read its `detail`, look it up in the `ktrlr-setup` or `ktrlr-daemon` skill, and explain what the person has to do. Check: run `ktrl doctor` again.

2. **Agents.** From `ktrl agent detect`, name the agents that are installed and the ones that are not (installing one is the person's job: give the official install page, never a pipe-to-shell you made up). For each installed agent that is not wired, offer `ktrl agent wire claude --mcp true --skills true` (codex takes `--mcp true` only, pi `--skills true` only), which gives its sessions the ktrl tools and skills. Ask which agent new sessions should use, and how much it may do without asking (`ask`, `auto` or `full`): `ktrl agent set claude --level auto --default`. Check: `ktrl agent detect` again.

3. **Repo folders.** Show the folders `ktrl repo folder suggest` found, with their repo counts, and ask which to use. `ktrl repo folder set ~/code ~/work` replaces the list, so pass every folder the person wants, old ones too. Check: `ktrl repo list` shows their repos.

4. **Other machines.** Ask whether they work on another computer or a server. For each, ask how ssh reaches it, then `ktrl machine add <target> --name <name> --wait` (ssh must log in without asking; a host key or login prompt fails the add with what to run once in a terminal). Check: `ktrl machine list` shows it `connected`, and `ktrl doctor --machine <name>`. To reach ktrlr from a phone or another computer, use the `ktrlr-remote-access` skill.

5. **Where things live.** From `ktrl daemon paths` and `ktrl plugin collection list`, tell the person in a few lines: the config home (settings, layouts, keys, mods), the data folder, their Drive root (documents agents write), the workspace root and their own plugin collection. Suggest putting the collection in a synced folder only if they use more than one machine. Nothing to change here unless they ask.

6. **Features.** Ktrlr starts small. Name the features that are off (`tasks`, `drive`, `inbox` and `conversation` start off; `sessions`, `chats` and `runs` start on; `features.json` in the config home holds the switches) with one line each from the `ktrlr-setup` skill, and turn on the ones they want: `ktrlr do feature.set '{"id": "tasks", "enabled": true}'`. Check: it shows in the window at once; ask them to look.

7. **Keys and look.** Offer the basics only: open Settings at Look (`ktrlr do app.settings '{"section": "look"}'`) for theme, font and zoom, and at Keyboard on macOS (`"section": "keyboard"`). For a change by hand, read `ktrlr-layouts` (themes, layouts) or `ktrlr-keys` (keys.json) first, edit, and check `<file>.error` in the config home after the save.

8. **A first useful thing.** Ask what they want ktrlr for, and suggest one of:
   - a coding session in one of their repos (the New session dialog, or `ktrl session create --help`);
   - an agent workspace for a recurring job (release notes, triage): `ktrl workspace create <dir> --name <name> --command <preset command from ktrl workspace library>`;
   - a plugin, when the job has workflows, inboxes or several workspaces: read the `ktrlr-plugins` skill and follow "Writing a plugin" with them.
   Check what you made with `ktrl workspace show <id>` or `ktrl plugin list`.

## What only the person can do

An agent's call is refused for these. Explain the step, give the exact command, and let them run it (in a terminal, or with `!` in front in this chat):

- listing a folder from elsewhere as a plugin: `ktrl plugin add <path>` (making a new one, `ktrl plugin new <id>`, is open to you)
- adding or removing a plugin collection: `ktrl plugin collection add <path>`
- installing, updating, pinning or removing a plugin, and trusting a source: `ktrl plugin install ...`, `ktrl plugin source trust <source>`
- setting a plugin secret: `ktrl plugin secret set <plugin> <key>` (it reads the value from stdin; never ask for a secret in the chat)
- signing in to Ktrlr Cloud: `ktrl cloud login --url <url>`

## At the end

Say in a short list what you changed (and how to undo each), what is still left, and which skill covers each thing left. Offer to write a few lines about this machine's setup into `AGENTS.local.md` in the config home, so the next chat knows it. Running `/setup` again later picks up where this left off, since every step checks first.
