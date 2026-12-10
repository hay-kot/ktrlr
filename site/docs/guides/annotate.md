---
title: Comment and annotate
description: Comment on Markdown text, HTML elements and image regions in the Drive reader, then send every comment to an agent on any machine in one message.
---

# Comment and annotate

You review an agent's plan, report or screenshot in Drive the way you review a pull request: select what you mean, write a comment, and send all your comments to an agent at once. Comments work on Markdown documents, HTML documents and images, and the agent gets each comment with the text, element or region it is about.

![A Markdown plan in the Drive reader with two highlighted passages, and the comments column on the right with three numbered draft comments from You, each with its line, its quote, Edit and Delete. The Send button in the top bar counts 3.](../assets/shots/shot-annotate-markdown.webp)

Your comments on a document wait in a draft, kept by the daemon on the document's machine, until you send them. Drive must be on (**Settings > Features > Drive**).

## Comment on Markdown { #annotate-markdown }

To comment on a passage of a Markdown document:

1. In the Drive reader, select the text.
2. Press <kbd>c</kbd>, or click **Comment** beside the selection.
3. Type your comment in the box that opens by the selection. Drag its header to move it out of the way.
4. To save it, press <kbd>Cmd</kbd>+<kbd>Enter</kbd> (<kbd>Ctrl</kbd>+<kbd>Enter</kbd> on Linux and Windows). <kbd>Esc</kbd> cancels.

The commented text gets a highlight, and a card for the comment shows in the comments column at the reader's right edge.

## The comments column

The column lists one card per comment, in document order: who wrote it, its lines, one line of its quote and the comment. Click a card to scroll the reader to its text.

- **Edit** changes a draft comment in place, and **Delete** removes it.
- A comment whose text is no longer in the document is outdated. It moves to the end of the column.
- **Clear draft** at the foot of the column discards every unsent comment, after it asks. The daemon keeps them as a dismissed review.

Code files take no comments; the reader says why.

## Comment on an HTML document { #annotate-html }

An HTML document takes comments on its page as it renders, on macOS where it shows in a web view.

![An HTML load test report in the Drive reader with its per-pod table outlined and the phrase "the edge proxy pins clients by address" highlighted, and two draft comments in the column: one on the whole table, one on that phrase at line 35.](../assets/shots/shot-annotate-html.webp)

To comment on text, select it on the page and press <kbd>c</kbd> or click **Comment**, then write and save as for Markdown.

To comment on a whole element, such as an image, a table or a button:

1. Click the crosshair in the reader's top bar (**Comment on an element**).
2. Move the pointer over the page. ktrlr outlines the element under it.
3. Click the element. The click never follows a link.
4. Write the comment and save it.

<kbd>Esc</kbd> leaves the crosshair mode. The page marks each commented quote, and an element with no text gets an outline. Click a mark to find its card. A comment whose quote the page no longer has shows as **Outdated**.

On Linux and Windows an HTML document shows as source, and comments on its page are not available there.

## Comment on an image { #annotate-image }

To comment on part of a PNG, JPEG, GIF or WebP image:

1. Open the image in Drive.
2. Drag a box over the region you mean.
3. Write your comment in the box that opens under it, and save it.

![A dashboard screenshot in the Drive reader with two numbered boxes: box 1 around a spike of bars and box 2 around the alert threshold label. The comments column shows the two matching cards with each region's size.](../assets/shots/shot-annotate-image.webp)

Each region shows as a numbered box with the number of its card. Click a card or a box to mark it and scroll the image to it. A region is kept in the image's own pixels, so zoom and the reader's width never move it. To pan instead of drawing a box, hold <kbd>Space</kbd> while you drag.

When you send the comments, the agent gets the image with every region outlined and numbered, and a crop of each region, when it runs on the image's machine.

## Send to an agent { #send-to-agent }

To send your draft comments to an agent:

1. Click **Send** in the reader's top bar, or press <kbd>Cmd</kbd>+<kbd>Enter</kbd> in the reader (<kbd>Ctrl</kbd>+<kbd>Enter</kbd> on Linux and Windows). Send counts your draft comments and is faded when there are none.
2. Pick an agent. The list has the running agents of every machine. **Suggested** agents come first: the session whose space the reader is open in, then the sessions and chats of the document's repo or workspace.
3. Optional: write a **Note**, a comment on the document as a whole that goes first.
4. Press <kbd>Cmd</kbd>+<kbd>Enter</kbd>, or <kbd>Enter</kbd> in the list.

ktrlr types the comments into the agent as one `# Document Feedback` message. Each comment carries its quote and lines, its element for an HTML comment, or its region for an image, so an agent on another machine can act on it and read the document with `ktrl drive read`. An agent that waits on a prompt is faded and gets nothing. If the text cannot be typed, a toast offers **Copy comments** and the draft stays.

A sent review leaves the reader: its cards, highlights and boxes go. The daemon keeps it unchanged. To see sent reviews again, read-only, click the clock left of **Send**, or turn on **Sent reviews** at the foot of the column.

## Ktrlr Cloud threads

When you share a document through [Ktrlr Cloud](cloud.md), comments people write on the web come back to the reader. The column shows them after your draft, under a **Ktrlr Cloud** label, with each comment's author and an agent's badge. Each thread has **Reply**, which posts as you, and **Resolve** (**Reopen** once resolved). A resolved thread stays in place, faded. An open thread's quote is highlighted in the reader.

## From an agent or the CLI

Agents and scripts read and write the same draft with `ktrl drive`. Comments need the project id from `ktrl drive projects` and the path in the project.

To add a comment on Markdown text:

```sh
ktrl drive comment local/drive/acme/api plans/rate-limit-bursts.md "Is 10 enough for the mobile app?" --quote "with a burst of 10 and a refill of 2 per second"
```

The quote must be in the document now. Without `--quote` the comment is on the whole document.

To comment on an HTML element, give a CSS selector that matches one element. Add `--quote` with rendered text to comment on text inside it:

```sh
ktrl drive comment local/drive/acme/api reports/load-test.html "Pod 3 needs its own row in the summary." --selector "#per-pod"
```

To comment on an image region, give `x,y,w,h` in the image's own pixels:

```sh
ktrl drive comment local/drive/acme/api reports/orders-dashboard.png "Is this the retry storm?" --region 300,170,180,400
```

To read the comments, with each region's `crop` and the review's `marked` image:

```sh
ktrl drive comments local/drive/acme/api reports/orders-dashboard.png
```

To send the draft to a session's agent on any machine, with an optional note. Replace `<session>` with a session id from `ktrl session list`:

```sh
ktrl drive send_comments local/drive/acme/api plans/rate-limit-bursts.md <session> --note "Answer these before you start step 1."
```

| Command | What it does |
| --- | --- |
| `ktrl drive comment <project> <path> <text>` | Add to the draft. `--id` changes a draft comment's text. |
| `ktrl drive uncomment <project> <path> <comment>` | Delete a draft comment. |
| `ktrl drive comments <project> [path]` | Read the draft and the sent reviews. |
| `ktrl drive send_comments <project> <path> <session>` | Type the draft into an agent and mark it sent. |
| `ktrl drive comments_sent <project> <path> <review>` | Mark the draft sent without typing it. |
| `ktrl drive discard_comments <project> <path>` | Discard the draft, kept as a dismissed review. |

The full input of each op is in the [protocol reference](../docs/ktrl-protocol.md#drive).

## Related

- [Drive](drive.md)
- [Markdown in Drive](drive-markdown.md)
- [Diff and reviews](diff-and-reviews.md): comments on a session's code changes
- [Ktrlr Cloud](cloud.md)
