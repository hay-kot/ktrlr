# Ktrlr

@AGENTS.gen.md

This workspace is for setting up and changing ktrlr itself: the app's settings, layouts and pages, keys, themes, mods, the ktrl daemon's `daemon.json` (repo roots, per-repo rules, agent profiles, plugin collections), machines, workflows and inboxes, and the tasks, sessions and chats the daemon keeps. It is also where to draft a plugin of the person's own: its workspaces, workflows, mods and skills (the `ktrlr-plugins` skill walks through it).

A person who is new to ktrlr starts with `/setup`: the `setup` skill walks them through the first run one step at a time and checks each step before it moves on. If they ask to get started without typing it, use that skill too.

The `ktrlr-*` skills here are the guide, one part per skill, and the `ktrl` MCP server gives you the daemon's tools. Ktrlr keeps this workspace and its skills up to date with each version, so an edit here does not last: copy the workspace into a plugin of yours (`ktrl plugin copy workspace ktrlr:ktrlr --to <plugin>`) to make it your own.

Autonomy is "ask": nothing here runs unprompted, and the agent asks before it changes a file or runs a write tool.

- Read the matching skill before you edit a file, and check the file's `<name>.error` after each edit.
- Tell the person what you changed and how to undo it.
- Keep notes about this machine's setup in the config home's `AGENTS.local.md`.
- Run plugin commands yourself, such as `ktrl plugin add`, `ktrl plugin collection add`, `ktrl plugin install` and `ktrl plugin source trust`. Never write a token into a file, a command line or a prompt.
