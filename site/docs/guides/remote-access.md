---
title: Remote access
description: Reach ktrlr's terminals and agents from a phone or another computer over ssh, through herdr-core's session ktrlr.
---

# Remote access

ktrlr's terminals and agents run in herdr-core on the computer the app runs on, so any ssh client can reach them: a phone, a laptop, another desk. You attach to a terminal, watch an agent or answer it, and the window at home shows the same terminal.

This page is about reaching your own computer from elsewhere. To work on another computer or a server from ktrlr, add it as a machine instead (see [Machines](machines.md)).

## Set up the computer

1. Put the computer and the client on one private network, such as Tailscale or another VPN, and connect by the computer's name there (Tailscale's MagicDNS name). Do not open ssh to the internet for this.
2. Turn on ssh. On macOS, turn on **System Settings > General > Sharing > Remote Login**. On Linux, run `sshd`.
3. Use key auth. Add the client's whole public key line (`ssh-ed25519 AAAA... name`) to `~/.ssh/authorized_keys` on the computer, not the `SHA256:...` fingerprint an app shows.
4. Keep the computer awake: a sleeping computer drops every ssh link. On macOS, turn on "Prevent automatic sleeping when the display is off" in the Energy settings, or run `caffeinate -s` while you are away.

On a phone, Blink (with mosh, for a link that survives sleep and network changes) and Termius work.

## Attach to a terminal

ktrlr's terminals live in herdr-core's session `ktrlr`. A plain `hc`, and stock Herdr clients, use the session `default`, which is empty here. So set `HC_SESSION` first. Over ssh, on the computer:

```sh
HC_SESSION=ktrlr hc ls
HC_SESSION=ktrlr hc
HC_SESSION=ktrlr hc attach t7
HC_SESSION=ktrlr hc attach --observe t7
```

`hc ls` lists the terminals, plain `hc` opens a picker, and `hc attach` takes one over until you press <kbd>Ctrl</kbd>+<kbd>\\</kbd> to detach. `--observe` only watches: it never types or resizes. Typing into an agent's terminal drives that agent, as at the desk.

The picker and `hc ls` name each terminal by its `WHERE` label:

```text
t1g  zsh  login-limit / claude  running
t1h  zsh  login-limit / shell   running
t1n  zsh  login-store           running
t2   zsh  api / 1               running
```

A session's terminal is named after the session as the sidebar shows it (`login-store`), with its own name after a slash when the session has more than one terminal (`login-limit / shell`), and with its repo or workspace after a dot when two sessions share a name (`review · acme/web`). Any other terminal is `<space> / <tab>`.

## Clients that cannot set the session

Some clients, such as the Herdr phone app, run `hc` over ssh with no way to pass `HC_SESSION`. Set it for every ssh command in a file your shell always reads.

For zsh, in `~/.zshenv`:

```sh
[[ -n $SSH_CONNECTION && -z $HC_SESSION ]] && export HC_SESSION=ktrlr
```

zsh reads `~/.zshenv` for every shell, also the one `ssh host hc ...` starts. A login-only file (`~/.zprofile`, `~/.zlogin`) is never read for a command over ssh.

For bash, put this near the top of `~/.bashrc`, before any line that returns early for a non-interactive shell:

```sh
if [ -n "$SSH_CONNECTION" ] && [ -z "$HC_SESSION" ]; then export HC_SESSION=ktrlr; fi
```

The `-z` check keeps a session the client set itself.

## Troubleshoot

- An empty list means the wrong session. Check `echo $HC_SESSION` over ssh.
- `hc: command not found` over ssh means `PATH` is set only in a login file. Add `hc`'s folder (`~/.local/share/ktrlr/bin`) to `PATH` in `~/.zshenv` or `~/.bashrc` too.

To check both at once, from the client, with your computer's name in place of `<host>`:

```sh
ssh <host> 'which hc; hc --version; echo $HC_SESSION'
```

## Ask an agent

The `ktrlr-remote-access` skill has these steps for agents, so you can ask an agent in a session or in the Ktrlr workspace to set this up and check it.

## Related

- [Terminals and panes](terminals.md)
- [Machines](machines.md)
- [Set up with an agent](../start/setup-with-an-agent.md)
