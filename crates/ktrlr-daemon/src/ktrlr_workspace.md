# Ktrlr

@AGENTS.gen.md

This workspace is for setting up and changing ktrlr itself: the app's settings, layouts and pages, keys, themes, mods, the ktrl daemon's `daemon.json` (repo roots, per-repo rules, agent profiles, agent workspaces), machines, and the tasks, sessions and chats the daemon keeps.

The `ktrlr-*` skills here are the guide, one part per skill, and the `ktrl` MCP server gives you the daemon's tools. Ktrlr keeps the skills up to date with each version; this file is yours to edit.

Autonomy is "ask": nothing here runs unprompted, and the agent asks before it changes a file or runs a write tool.

- Read the matching skill before you edit a file, and check the file's `<name>.error` after each edit.
- Tell the person what you changed and how to undo it.
- Keep notes about this machine's setup in the config home's `AGENTS.local.md`.
