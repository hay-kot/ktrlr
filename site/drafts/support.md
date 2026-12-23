---
title: Support
description: Get help with the Ktrlr iPhone app and with ktrlr on your computer.
---

# Support

Get help with the Ktrlr iPhone app and with ktrlr on your computer.

## Ask a person

- Write to CONTACT-ADDRESS.
- Ask in the [ktrlr Discord](https://discord.gg/MbjyQj9fGa).
- Report a bug as a [GitHub issue](https://github.com/hay-kot/ktrlr/issues). Issues are public, so leave out host names, keys and other private data.

Tell us the version. In the iPhone app it is in **Settings**, under **About**.

## Start with the iPhone app

The app needs a computer that runs ktrlr. [Install ktrlr](start/install.md) on a Mac or a Linux computer, then [pair the iPhone app](guides/remote-access.md#pair-the-iphone-app).

To look around without a computer, tap **Try the demo** on the first page of the app.

## Fix a connection

- **Could not connect:** check that the computer is on, that its SSH server runs, and that the iPhone can reach it. On a Mac, turn on **System Settings > General > Sharing > Remote Login**.
- **The computer is on your home network:** open the iOS settings, then **Privacy & Security > Local Network**, and turn on Ktrlr.
- **You are away from home:** the iPhone needs a way to your network, such as Tailscale or another VPN.
- **This iPhone's key shows:** the computer does not know the iPhone yet. Tap **Copy key**, add the line to `~/.ssh/authorized_keys` on the computer, then tap **Try again**.
- **Host key changed:** the computer shows another key than before. If you installed the computer again, remove the device in **Settings** and pair it again. If you did not, do not connect.
- **An empty list or an old one:** update ktrlr on the computer and the iPhone app.

## Related

- [Remote access](guides/remote-access.md)
- [Security and privacy](docs/security.md)
- [Privacy policy](privacy.md)
