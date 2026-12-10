---
title: Ktrlr Cloud
description: Push Drive documents to your own Ktrlr Cloud server, share them as read links, and bring the comments people write on the web back to ktrlr.
---

# Ktrlr Cloud

Ktrlr Cloud is a web app that shows your Drive documents to people who do not run ktrlr, and returns their comments. You run the server yourself: see [Deploy Ktrlr Cloud](../docs/cloud-deploy.md).

Nothing here ran against a live server. One machine, your hub, signs in with a token and does every push. A new push replaces the server's copy.

## Sign in

1. On the cloud's account page, make an API token with scope `push`.
2. On your hub, run this and paste the token on stdin:

```sh
ktrl cloud login --url https://cloud.example.com
```

ktrl keeps the token in `cloud-token` in the config folder and saves the address as `cloud.url` in `daemon.json`. Never put the token on a command line.

- `ktrl cloud status` says whether the hub can push.
- `ktrl cloud logout` revokes the token and removes the file. If the server is not reachable, revoke the token on the account page.

## Push a document

Give the project id from `ktrl drive projects` and the path. Only Markdown and HTML documents push:

```sh
ktrl cloud push local/drive/acme/api plans/rate-limit-bursts.md
```

The answer has the document's `url`. A push of unchanged content is skipped. `--force` sends it anyway.

## Share a read link

In Drive, open the document's menu and pick **Copy share link**. ktrlr pushes the document if needed and copies the link. If it fails, a toast says why.

From a terminal, `--expires` takes `never` (default), `1d`, `7d` or `30d`:

```sh
ktrl cloud share local/drive/acme/api plans/rate-limit-bursts.md --expires 7d
```

Anyone with the link reads the document without signing in. A document has one link. Sharing again resets the expiry.

- `ktrl cloud shares` lists your live links.
- `ktrl cloud unshare <project> <path>` revokes a link. The document stays on the server.

## Read comments from the web

Signed-in people comment on a shared document by selecting text and pressing **Comment**. The hub copies the threads to each document's machine every 5 minutes (`cloud.pull_minutes`). To pull now:

```sh
ktrl cloud pull_comments local/drive/acme/api plans/rate-limit-bursts.md
```

The Drive reader shows them under **Ktrlr Cloud**. See [Comment and annotate](annotate.md#ktrlr-cloud-threads).

`ktrl drive comments` lists each thread with its `cloud.thread` id. An agent answers with `ktrl cloud reply` and `ktrl cloud resolve`. Replace `<thread>` with the id:

```sh
ktrl cloud reply local/drive/acme/api plans/rate-limit-bursts.md <thread> "Done: the burst is 20 now."
```

To get an inbox item for new comments, set `cloud.inbox` in `daemon.json` to an inbox id.

The web app searches with <kbd>Cmd</kbd>+<kbd>K</kbd> (<kbd>Ctrl</kbd>+<kbd>K</kbd> off a Mac) or <kbd>/</kbd>.

## Delete a document from the cloud

```sh
ktrl cloud delete local/drive/acme/api plans/rate-limit-bursts.md
```

Or pick **Delete from cloud...** in the document's menu on the web. The copy goes with its link and threads. There is no undo. The file in Drive stays.

## From an agent or the CLI

| Command | What it does |
| --- | --- |
| `ktrl cloud login --url <address>` | Sign in with a push token from stdin. |
| `ktrl cloud logout` | Revoke the token. |
| `ktrl cloud status` | Can the hub push, and what it pushed. |
| `ktrl cloud push <project> <path>` | Push one document. |
| `ktrl cloud share <project> <path>` | Push if needed, print a read link. |
| `ktrl cloud unshare <project> <path>` | Revoke the link. |
| `ktrl cloud shares` | List live links. |
| `ktrl cloud pull_comments [project] [path]` | Copy web threads home. |
| `ktrl cloud reply <project> <path> <thread> <text>` | Answer a thread. |
| `ktrl cloud resolve <project> <path> <thread>` | Resolve; `--reopen` undoes. |
| `ktrl cloud delete <project> <path>` | Delete the cloud copy. |

The input of each op is in the [protocol reference](../docs/ktrl-protocol.md#cloud).

## Settings and files

`cloud` in the hub's `daemon.json` (applies at once):

| Key | What it does |
| --- | --- |
| `url` | The server: `https://`, or `http://` for localhost only. |
| `token_file` | Token path. Default `cloud-token` in the config folder. |
| `pull_minutes` | Pull interval. Default 5; 0 pulls only on `ktrl cloud pull_comments`. |
| `inbox` | Inbox for comment items, such as `in-3k9x0abq`. Absent: none. |

## Related

- [Deploy Ktrlr Cloud](../docs/cloud-deploy.md)
- [Drive](drive.md)
- [Comment and annotate](annotate.md)
- [Markdown in Drive](drive-markdown.md)
