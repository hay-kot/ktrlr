---
title: Comment and annotate
description: Comment on Markdown text, HTML elements and image regions in the Drive reader, then send the comments to an agent.
---

# Comment and annotate

Review an agent's plan, report or screenshot in Drive. Write comments on text, elements or image regions, then send them to an agent at once.

![A Markdown plan in the Drive reader with two highlighted passages, and the comments column on the right with three numbered draft comments from You, each with its line, its quote, Edit and Delete. The Send button in the top bar counts 3.](../assets/shots/shot-annotate-markdown.webp)

The daemon on the document's machine keeps your comments in a draft until you send them. Drive must be on (**Settings > Features > Drive**).

## Comment on Markdown { #annotate-markdown }

To comment on a passage of a Markdown document:

1. In the Drive reader, select the text.
2. Press <kbd>c</kbd>, or click **Comment** beside the selection.
3. Type your comment in the box that opens. Drag its header to move it.
4. To save it, press <kbd>Cmd</kbd>+<kbd>Enter</kbd> (<kbd>Ctrl</kbd>+<kbd>Enter</kbd> on Linux and Windows). <kbd>Esc</kbd> cancels.

The text gets a highlight, and a card shows in the comments column at the right edge.

## The comments column

The column lists one card per comment, in document order. Click a card to scroll to its text.

- **Edit** changes a draft comment in place, and **Delete** removes it.
- A comment whose text is no longer in the document is outdated. It moves to the end of the column.
- **Clear draft** at the foot of the column discards every unsent comment, after it asks. The daemon keeps them as a dismissed review.

Code files take no comments. The reader says why.

## Comment on an HTML document { #annotate-html }

On macOS, an HTML document shows in a web view and takes comments on the rendered page.

![An HTML load test report in the Drive reader with its per-pod table outlined and the phrase "the edge proxy pins clients by address" highlighted, and two draft comments in the column: one on the whole table, one on that phrase at line 35.](../assets/shots/shot-annotate-html.webp)

To comment on text, select it and press <kbd>c</kbd> or click **Comment**. Write and save as for Markdown.

To comment on a whole element, such as an image, a table or a button:

1. Click the crosshair in the reader's top bar (**Comment on an element**).
2. Move the pointer over the page. ktrlr outlines the element under it.
3. Click the element. The click never follows a link.
4. Write the comment and save it.

<kbd>Esc</kbd> leaves crosshair mode. Click a mark on the page to find its card. A comment whose quote is gone shows as **Outdated**.

On Linux and Windows, an HTML document shows as source and takes no comments on its page.

## Comment on an image { #annotate-image }

To comment on part of a PNG, JPEG, GIF or WebP image:

1. Open the image in Drive.
2. Drag a box over the region you mean.
3. Write your comment in the box that opens under it, and save it.

![A dashboard screenshot in the Drive reader with two numbered boxes: box 1 around a spike of bars and box 2 around the alert threshold label. The comments column shows the two matching cards with each region's size.](../assets/shots/shot-annotate-image.webp)

Each region is a numbered box that matches its card. Click a card or a box to scroll to it. To pan, hold <kbd>Space</kbd> while you drag.

The agent gets the image with every region outlined and numbered. It also gets a crop of each region, when it runs on the image's machine.

## Send to an agent { #send-to-agent }

To send your draft comments to an agent:

1. Click **Send** in the reader's top bar, or press <kbd>Cmd</kbd>+<kbd>Enter</kbd> (<kbd>Ctrl</kbd>+<kbd>Enter</kbd> on Linux and Windows).
2. Pick an agent from the list of running agents on every machine.

    **Suggested** agents come first: the session whose space the reader is open in, then the sessions and chats of the document's repo or workspace.

3. Optional: write a **Note**. It is a comment on the whole document and goes first.
4. Press <kbd>Cmd</kbd>+<kbd>Enter</kbd>, or <kbd>Enter</kbd> in the list.

**Send** counts your draft comments and is faded when there are none.

ktrlr types the comments into the agent as one `# Document Feedback` message. An agent on another machine can read the document with `ktrl drive read`. An agent that waits on a prompt is faded and gets nothing. If ktrlr cannot type the text, a toast offers **Copy comments** and the draft stays.

A sent review leaves the reader. To see sent reviews again, read-only, click the clock left of **Send**, or turn on **Sent reviews** at the foot of the column.

## Ktrlr Cloud threads

Comments that people write on a document shared through [Ktrlr Cloud](cloud.md) come back to the reader. The column shows them after your draft, under a **Ktrlr Cloud** label. **Reply** posts as you. **Resolve** closes a thread, and **Reopen** opens it again.

## From an agent or the CLI

Agents and scripts use the same draft through `ktrl drive`. You need the project id from `ktrl drive projects` and the path in the project.

To comment on Markdown text:

```sh
ktrl drive comment local/drive/acme/api plans/rate-limit-bursts.md "Is 10 enough for the mobile app?" --quote "with a burst of 10 and a refill of 2 per second"
```

The quote must be in the document. Without `--quote` the comment is on the whole document.

To comment on an HTML element, give a CSS selector that matches one element. To comment on text inside it, add `--quote` with the rendered text:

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

To send the draft to a session's agent on any machine, replace `<session>` with a session id from `ktrl session list`. `--note` is optional:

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
