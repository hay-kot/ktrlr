# Security and privacy

## Mods have your access

A mod is trusted JavaScript running inside Ktrlr. It can run programs with your environment, fetch URLs and read files.
The built-in file API reads and writes any file you can, so it is not a security boundary either.
Mods can also run programs on connected machines.

There is no permission prompt for each program or network request. Read a mod before installing it, and treat it like a shell script you would run yourself.
Layouts can load mods. Check those references too.

## Plugins from git ask for trust first

`ktrl plugin install <plugin>@<source>` fetches a plugin from a git repository (a URL or `github.com/<owner>/<repo>`) or a folder.
A plugin can add workspaces and their commands, workflows with exec and chat nodes, schedules, MCP servers, mods, skills and programs on `PATH`, so it runs with your access just like a mod.

Each machine trusts sources for itself.
The first install from a source that machine does not trust installs nothing: the answer lists what the plugin would add, and the install waits.
It shows under Settings → Plugins with Trust and Dismiss, and `plugin_source.trust` or `plugin_source.dismiss` does the same from `ktrl`.
Trusting it installs the commit the request was read from, not one pushed since.
If the source has other files by now, nothing is trusted or installed, and the request shows what is there now.
A plugin that cannot be installed any more does not hold up the others: it is named as failed and waits until you dismiss it.
`plugin.install` with `trust: true` trusts the source and installs only the plugin it names: other requests of that source keep waiting for an answer of their own.
Trust is recorded once per repository, whichever of the https and ssh URL forms named it.
A `http://` or `git://` source asks for trust on its own, because anyone on the network path can change what it sends.
A plugin with a symlink that leads out of its folder is refused, since the request cannot say what it would add.
After that, later installs and updates from the source run without asking, and the daemon checks installed plugins for updates a minute after it starts and every 6 hours (it only checks; `plugin.update` fetches).

Trust is a prompt, not a lock. Any client of the daemon can call `plugin_source.trust`, including an agent running `ktrl` in one of your sessions.
Untrusting a source drops its waiting installs, but plugins already installed from it stay and keep running.
Installed copies are read-only and go to `plugins` in the data folder unless `plugins.installed` in `daemon.json` says otherwise.

## What stays on disk

The default app home is `~/.config/ktrlr`, including on macOS and Windows (under your user home).
`XDG_CONFIG_HOME` changes the config root. `KTRLR_APP_HOME` selects an app home directly and takes precedence.

This folder holds your settings, keys, layouts, mods, generated agent guide and API types.
It also holds mod data, shared state, window positions, this screen's focus and zoom, update notes and cached media, images pasted into the conversation view (`attachments`), and the Ktrlr Cloud token.
Mods may store sensitive data here. Ktrlr does not encrypt this folder.
The [installed guide's file map](../defaults/AGENTS.md#the-files) explains the files.

Spaces, tabs and splits are stored in each machine's core document, not in the app home.
Terminals and their output belong to [herdr-core](https://github.com/herdrdev/herdr-core).
Removing the app home does not stop the core or erase its data.

The daemon keeps its data in a second folder: `~/.local/share/ktrlr` by default.
`XDG_DATA_HOME` moves its root, `KTRLR_APP_HOME` puts it at `<app home>/data`, and `KTRLR_DATA_HOME` selects it directly and wins.
It holds SQLite databases for sessions and chats (`sessions.db`), tasks (`ktrlr.db`), the inbox, memories, runs, reviews, plugins, Ktrlr Cloud uploads and the Drive search index, plus `daemon.log`.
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

Installed releases check ktrlr's GitHub releases, download an update, and check its SHA-256 checksum against the release manifest before unpacking it.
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

## Push notifications

The iPhone app does not offer notifications yet, so no phone registers today.

The daemon sends nothing until a phone registers with it. The iPhone app registers over ssh (`push.register`) once you turn on notifications in it. To register, the phone sends the push address that Apple gave it to the relay in one HTTPS request, and the relay answers with a sealed handle.

With a registered phone, each new notification that asks you to act makes one HTTPS request to the relay at `push.relay` in `daemon.json` (default `https://cloud.ktrlr.app/push`, `""` turns it off), which passes it to Apple. While you use a desktop app it waits for 2 minutes without input. `ktrl push test` sends one at once. A linked machine's notifications go from your hub, the machine the phone registered with.

The request holds the phone's relay handle, the note, a hash that groups repeats, and a count of what waits for you. The note is sealed with AES-256-GCM under a key that the phone and your daemon share and the relay never gets. It holds the session's name, "Needs you" or the question if you turned that on, the machine's name, and ids. The relay and Apple see its size and when it was sent. The relay also sees the internet address of the daemon and, at registration, of the phone. It writes neither to disk, and counts requests in memory to limit misuse.

The daemon keeps each phone's handle and key in `sessions.db` in the data folder. Turning notifications off in the app deletes them. So does `ktrl push unregister`, until the app next connects. The phone keeps its key in the Keychain, on that phone only.

## Network encryption

The TLS connections Ktrlr makes itself (the daemon's calls to Ktrlr Cloud and the push relay, the Cloud server's connection to its mail relay, and mods' `fetch` and `WebSocket`) use rustls with the aws-lc-rs provider.
They offer the hybrid post-quantum key exchange X25519MLKEM768 first, and X25519, P-256 and P-384 after it, so a server without post-quantum support still connects.
The Cloud deploy's Caddy offers X25519MLKEM768 too.

Some connections are not Ktrlr's to choose.
Update checks, update downloads and the herdr-core download go through the system `curl`, so they use whatever your operating system's TLS offers.
Machine links and port forwards go through your `ssh`, which picks its key exchange from your ssh config (OpenSSH 9.0 and later prefer a post-quantum hybrid).
Certificates and ssh keys are still classical signatures: only the key exchange is post-quantum today.

## Usage data

An installed ktrlr app sends one anonymous count a day, so the ktrlr author knows how many installs are in use. Once per UTC day it posts an `App active` event to the ktrlr.app site on Plausible, self-hosted by the ktrlr author at `https://analytics.hay-kot.dev/api/event`.

The event carries the app's version, operating system, CPU architecture and release channel. Nothing else: no install id, user or host name, paths, repos, sessions, agents or terminal content. Plausible sees the connection's IP address, hashes it with a salt that changes every day, and does not store it. The app remembers the last day it sent in `daily-count.json` in its config folder, so it sends at most once a day; a day it can't reach the server is skipped. Builds from source never send it, and neither does the daemon.

It is on by default. Turn it off with the switch in Settings > Updates, or in `settings.json`:

```json
{ "updates": { "daily_count": false } }
```

For one run, set `DO_NOT_TRACK=1` or `KTRLR_DAILY_COUNT=0`. A run with `CI` set never sends.

The app sends nothing else, and nothing to herdr. Its only contact with herdr is the download of the pinned herdr-core from releases.herdr.dev (on WSL, through core's own `install.sh` from there). The app's update checks read ktrlr's GitHub releases, and mods can make their own network requests.

The website, ktrlr.app, uses Plausible too: a cookieless analytics script, self-hosted by the ktrlr author, that counts page views on the website. Pages with a diagram load the mermaid library from unpkg.com.

[Back to Ktrlr](../README.md)
