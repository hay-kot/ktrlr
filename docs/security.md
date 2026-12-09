# Security and privacy

## Mods have your access

A mod is trusted JavaScript running inside Ktrlr. It can run programs with your environment, fetch URLs and read files.
The built-in file API limits writes to the app home, but a mod can run a program to write elsewhere. That is not a security boundary.
Mods can also run programs on connected machines.

There is no permission prompt for each program or network request. Read a mod before installing it, and treat it like a shell script you would run yourself.
Layouts can load mods. Check those references too.

## Plugins from git ask for trust first

`ktrl plugin install <plugin>@<source>` fetches a plugin from a git repository (a URL or `github.com/<owner>/<repo>`) or a folder.
A plugin can add workspaces and their commands, workflows with exec and chat nodes, schedules, MCP servers, mods, skills and programs on `PATH`, so it runs with your access just like a mod.

Each machine trusts sources for itself.
The first install from a source that machine does not trust installs nothing: the answer lists what the plugin would add, and the install waits.
It shows under Settings → Plugins with Trust and Dismiss, and `plugin_source.trust` or `plugin_source.untrust` does the same from `ktrl`.
Trust is recorded once per repository, whichever URL form named it.
After that, later installs and updates from the source run without asking, and the daemon checks installed plugins for updates a minute after it starts and every 6 hours (it only checks; `plugin.update` fetches).

Trust is a prompt, not a lock. Any client of the daemon can call `plugin_source.trust`, including an agent running `ktrl` in one of your sessions.
Untrusting a source drops its waiting installs, but plugins already installed from it stay and keep running.
Installed copies are read-only and go to `plugins` in the data folder unless `plugins.installed` in `daemon.json` says otherwise.

## What stays on disk

The default app home is `~/.config/ktrlr`, including on macOS and Windows (under your user home).
`XDG_CONFIG_HOME` changes the config root. `KTRLR_APP_HOME` selects an app home directly and takes precedence.

This folder holds your settings, keys, layouts, mods, generated agent guide and API types.
It also holds mod data, shared state, window positions, this screen's focus and zoom, update notes and cached media, images pasted into the conversation view (`attachments`), the Ktrlr Cloud token, and telemetry while enabled.
Mods may store sensitive data here. Ktrlr does not encrypt this folder.
The [installed guide's file map](../defaults/AGENTS.md#the-files) explains the files.

Spaces, tabs and splits are stored in each machine's core document, not in the app home.
Terminals and their output belong to [herdr-core](https://github.com/herdrdev/herdr-core).
Removing the app home does not stop the core or erase its data.

The daemon keeps its data in a second folder: `~/.local/share/ktrlr` by default.
`XDG_DATA_HOME` moves its root, `KTRLR_APP_HOME` puts it at `<app home>/data`, and `KTRLR_DATA_HOME` selects it directly and wins.
It holds SQLite databases for sessions and chats (`ktrlr.db`), the inbox, memories, runs, reviews, plugins, Ktrlr Cloud uploads and the Drive search index, plus `daemon.log`.
It also holds repository clones (`repos`), files attached in the conversation view (`attachments`), and installed plugins and their state.
The pinned herdr-core always unpacks to `~/.local/share/ktrlr/core`, wherever the data folder is.
The databases hold prompts, comments, memories and task text in plain form, so the folder is private to you.
At each start the daemon sets it to mode 0700 and the files directly in it to 0600 (on macOS and Linux; Windows keeps a profile's files private by default).
That includes the databases' `-wal` and `-shm` files, backups, `daemon.log` and `machine_id`.
Removing this folder erases that history, and at the default place the unpacked core too, which the app unpacks again on its next start. It does not touch the app home.

The app exposes a local control socket in its home so agents can inspect and drive the window.
Treat access to that home as access to the window and its commands.
Remote connections use SSH through the core.

## Updates and signing

Installed releases check the Ktrlr release service, download an update, and check its SHA-256 checksum against the release manifest before unpacking it.
The app switches to the downloaded version on quit. Source builds do not update themselves.
The core follows the app: each release pins one herdr-core, and the first start after an app update brings the core to that pin.

A checksum from the same service detects a damaged download; it is not an independent signature on the manifest.
The app does not verify a separate cryptographic signature on update manifests.

The release pipeline supports Apple Developer ID signing on macOS when its credentials are configured.
Without them, packages can be unsigned or ad hoc signed.
On macOS the installer and updater verify certificate-signed bundles and preserve their signatures.
Apple notarization is tested separately; it is not required for publishing a release.
Do not assume every download is notarized or signed.

## Ktrlr Cloud

Ktrlr Cloud is optional and off until you sign in.
`ktrl cloud login` checks the token with the server and saves it in `cloud-token` in the app home, mode 0600, or in the file `cloud.token_file` in `daemon.json` names.
The token never goes in `daemon.json`, which only keeps the server's address.
The address must be `https://`, except plain `http://` to this computer.
`ktrl cloud logout` revokes the token on the server and deletes the file, even when the server can't be reached.

Nothing uploads by itself.
`ktrl cloud push` uploads one Markdown or HTML Drive document: its content and title, its project and path, and the machine it came from (this computer's host name for local documents).
`ktrl cloud share` pushes the document and then makes a link that anyone who has it can open without signing in, until it expires or `ktrl cloud unshare` turns it off.
`ktrl cloud delete` removes the server's copy.
While a server is set, the daemon pulls the comment threads of documents it pushed every 5 minutes (`cloud.pull_minutes`; 0 pulls only when asked).
The server is the one at the address you gave; [Deploying Ktrlr Cloud](cloud-deploy.md) covers running your own.

## Telemetry

ktrlr has no telemetry server yet, so no build sends anything. The app still collects a daily report you can inspect, and sends it only when `KTRLR_TELEMETRY_URL` names a server.
Reports include app and core versions, OS and architecture, bucketed usage time and counts, known agent names, built-in layout names, mod counts, app command names, and fixed event counters.
Custom layout names become `custom`; custom mod names are not sent.
Terminal text, prompts, file contents, folder paths and free-text names are not included.

Turn it off in **Settings → Privacy**. That page also lets you inspect the report.
Or set this field in your existing `settings.json`:

```json
{
  "telemetry": false
}
```

Turning it off deletes the local install ID and unsent reports. It cannot recall reports already sent.
For one run, set `DO_NOT_TRACK=1` or `KTRLR_TELEMETRY=0`. CI environments disable collection too.
Ordinary source builds collect locally while enabled but do not send, unless pointed at a test endpoint with `KTRLR_TELEMETRY_URL`.

Telemetry being off does not stop update checks or mod network requests.

[Back to Ktrlr](../README.md)
