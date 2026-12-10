---
title: Ktrlr Cloud
description: Push Drive documents to your own Ktrlr Cloud server, share them as read links, and bring the comments people write on the web back to ktrlr.
---

# Ktrlr Cloud

Ktrlr Cloud is a web app that shows your Drive documents to people who do not run ktrlr. You push a Markdown or HTML document from Drive, share a read link, and the comments readers write on the web come back to the Drive reader and to your agents.

Ktrlr Cloud is a server you run yourself: see [Deploy Ktrlr Cloud](../docs/cloud-deploy.md). This page was written from the code, `ktrl cloud --help` and the changelog. The `ktrl cloud` commands were checked against a daemon with no server set; nothing on this page ran against a live server.

## How it fits together

One machine, your hub, signs in to the server with a token and does every push. It reads documents on the machine that holds them, so a document on a linked machine needs no token on that machine. The server keeps one copy per machine, project and path, and a new push replaces it.

## Sign in

1. On the cloud's account page, make an API token with scope `push`.
2. On your hub, run `ktrl cloud login` with the server's address, and paste the token when it asks on stdin:

    ```sh
    ktrl cloud login --url https://cloud.example.com
    ```

ktrl checks the token with the server, then keeps it in `cloud-token` in the config folder, readable only by you, and saves the address as `cloud.url` in `daemon.json`. Never put the token on a command line or in a file of your own.

To check the link, run `ktrl cloud status`. It says whether the hub can push and lists what it pushed.

```sh
ktrl cloud status
```

`ktrl cloud logout` revokes the token on the server and removes the file. When the server cannot be reached it still removes the file, and says to revoke the token on the account page.

## Push a document

To send one document, give its project id from `ktrl drive projects` and its path:

```sh
ktrl cloud push local/drive/acme/api plans/rate-limit-bursts.md
```

The answer has the document's `url` on the server. Only Markdown and HTML documents push. A push of content the server already has is skipped; `--force` sends it anyway.

The web app shows your pushed documents in a tree like Drive's: a project picker, **Shared links**, **Recent** and the project's files. It draws the same Markdown as the Drive reader, including mermaid diagrams, charts and ktrlr's fences. HTML documents run in a sandboxed frame from a second domain, with no network access; the [deploy page](../docs/cloud-deploy.md#html-documents) has the details.

## Share a read link

In Drive, open a Markdown or HTML document's menu, in the tree or as **More actions** in the reader, and pick **Copy share link**. ktrlr pushes the document when the server lacks it, makes its read link, and puts the link on the clipboard. When it fails, for example before `ktrl cloud login`, a toast says why.

From a terminal, `ktrl cloud share` does the same and prints the link. `--expires` takes `never` (the default), `1d`, `7d` or `30d`:

```sh
ktrl cloud share local/drive/acme/api plans/rate-limit-bursts.md --expires 7d
```

Anyone with the link reads the document without signing in. The page shows the document and your display name, never your email, machine or project. A document has one link: sharing it again keeps the link and sets the expiry anew.

- `ktrl cloud shares` lists your live links.
- `ktrl cloud unshare <project> <path>` revokes a link at once. The document stays on the server.

## Read comments from the web

People who are signed in can comment on a shared document, also through a read link: select text and press **Comment**. A reader who is not signed in sees the comments and a **Sign in** link.

The hub copies those threads to each document's machine every 5 minutes (`cloud.pull_minutes`). To pull now:

```sh
ktrl cloud pull_comments local/drive/acme/api plans/rate-limit-bursts.md
```

The Drive reader then shows the threads in the comments column under a **Ktrlr Cloud** label, after your own draft. Click **Reply** to answer as yourself, and **Resolve** when a thread is dealt with (**Reopen** brings it back). See [Comment and annotate](annotate.md#ktrlr-cloud-threads).

Agents see the threads too: `ktrl drive comments` lists each thread as a review with its `cloud.thread` id, and an agent answers with `ktrl cloud reply` and `ktrl cloud resolve`. An agent's reply shows its session name as a badge on the web.

```sh
ktrl cloud reply local/drive/acme/api plans/rate-limit-bursts.md <thread> "Done: the burst is 20 now."
```

Replace `<thread>` with the thread's `cloud.thread` id from `ktrl drive comments`.

To get an inbox item when other people comment, set `cloud.inbox` in `daemon.json` to an inbox id.

## Search your documents

In the web app, press <kbd>Cmd</kbd>+<kbd>K</kbd> (<kbd>Ctrl</kbd>+<kbd>K</kbd> off a Mac) or <kbd>/</kbd>, or click Search in the top bar, and type. Your documents that match by title, path or text show as you type, best match first. **Search documents** above the tree searches only the shown project.

## Delete a document from the cloud

To take a document off the server:

```sh
ktrl cloud delete local/drive/acme/api plans/rate-limit-bursts.md
```

Or pick **Delete from cloud...** in the document's menu on the web. The cloud copy goes with its link, its comment threads and its search entry, and there is no undo on the server. The file in Drive stays, and threads already pulled home stay in `ktrl drive comments`. The next push uploads the document again with a new link.

## From an agent or the CLI

| Command | What it does |
| --- | --- |
| `ktrl cloud login --url <address>` | Sign the hub in with a push token from stdin. |
| `ktrl cloud logout` | Revoke the token and remove it. |
| `ktrl cloud status` | Whether the hub can push, and what it pushed. |
| `ktrl cloud push <project> <path>` | Push one document. |
| `ktrl cloud share <project> <path>` | Push if needed and print a read link. |
| `ktrl cloud unshare <project> <path>` | Revoke the read link. |
| `ktrl cloud shares` | List the account's live links. |
| `ktrl cloud pull_comments [project] [path]` | Copy web comment threads home. |
| `ktrl cloud reply <project> <path> <thread> <text>` | Answer a thread. |
| `ktrl cloud resolve <project> <path> <thread>` | Resolve a thread; `--reopen` opens it again. |
| `ktrl cloud delete <project> <path>` | Delete the cloud copy. |

The full input of each op is in the [protocol reference](../docs/ktrl-protocol.md#cloud).

## Settings and files

`cloud` in the hub's `daemon.json` (the daemon applies an edit at once):

| Key | What it does |
| --- | --- |
| `url` | The server, `https://`, or `http://` for localhost only. `ktrl cloud login` writes it. |
| `token_file` | Where the token lives. Default: `cloud-token` in the config folder. |
| `pull_minutes` | How often the hub pulls comment threads. Default 5; 0 pulls only on `ktrl cloud pull_comments`. |
| `inbox` | The inbox that gets an item when other people comment, such as `in-3k9x0abq`. Absent: none. |

## Related

- [Deploy Ktrlr Cloud](../docs/cloud-deploy.md)
- [Drive](drive.md)
- [Comment and annotate](annotate.md)
- [Markdown in Drive](drive-markdown.md)
