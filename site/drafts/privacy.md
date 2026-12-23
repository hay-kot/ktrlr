---
title: Privacy policy
description: What the Ktrlr iPhone app, the desktop app and ktrlr.app store and send, and what they never collect.
---

# Privacy policy

This policy covers the Ktrlr iPhone app, the ktrlr desktop app and this website. The ktrlr author publishes all three.

Last changed: PUBLISH-DATE

## The short version

- The iPhone app collects no data. It has no account, no ads, no analytics and no tracking.
- Your iPhone connects to your own computers over SSH. The ktrlr author does not see that traffic.
- The desktop app sends one anonymous count a day. You can turn it off.
- This website counts page views without cookies.

## The iPhone app

### What stays on your iPhone

- **Your computers.** The app saves the name, address, user name and host key of each computer you add.
- **An SSH key.** The app makes one key. The Secure Enclave of your iPhone holds it, and the key cannot leave the iPhone.
- **The last list of sessions.** The app keeps a copy of the last list it read from your computer: names, folders, branches, states, and the questions and permission requests that wait for you. These can hold commands and file paths. The app shows this list before the connection is up.
- **Your choices.** These are the theme, the text size, folded sections and similar settings.

To delete the list of sessions and a computer's address, open **Settings** and tap **Remove device**. To delete your choices, delete the app. The key can stay in the Keychain of your iPhone after you delete the app, and the app uses it again if you install it again. To end the key's access, delete its line from `~/.ssh/authorized_keys` on your computer.

An iPhone backup can contain the saved computers and your choices. It does not contain a key that works on another device.

### What goes to your computers

The app sends your messages, answers, keystrokes and the files you attach to the computer you connected. It reads conversations and terminal output from that computer. The connection is SSH and is encrypted from your iPhone to your computer.

The programs that run on your computer have their own rules. A coding agent such as Claude Code or Codex can send your message to its maker. Read the privacy policy of each agent you use.

### What the app asks for

- **Camera:** to scan a pairing code. The app does not save the picture.
- **Face ID:** to unlock the app and to sign in to your computer. iOS checks your face. The app only learns the result.
- **Local network:** to reach a computer on the same network.

### Demo

The demo runs inside the app. It uses no network and saves nothing.

### Crash reports

The app has no crash reporter of its own. If you share analytics with app developers in the iOS settings, Apple sends the ktrlr author anonymous crash reports.

## The desktop app

The desktop app sends one `App active` event a day to a Plausible server that the ktrlr author runs. The event has the app's version, operating system, processor type and release channel. It has no install id, user name, path or session content. To turn it off, use the switch in **Settings > Updates**.

[Security and privacy](docs/security.md) lists what the desktop app stores and each connection it makes.

## This website

ktrlr.app counts page views with Plausible, on a server that the ktrlr author runs. It sets no cookies. Plausible uses your internet address to make a hash that changes each day, and it does not store the address.

GitHub Pages hosts the site, so GitHub receives your internet address when you open a page. Pages with a diagram load a script from unpkg.com, and unpkg.com receives your address too.

## Questions

Write to CONTACT-ADDRESS. If you send a mail, the ktrlr author uses your address only to answer you.

When this policy changes, the new text and its date are on this page. The [history of this page](https://github.com/hay-kot/ktrlr/commits/main/site/docs/privacy.md) is public.
