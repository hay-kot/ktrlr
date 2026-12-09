# fseventsd watchdog

A LaunchDaemon that restarts `fseventsd` once its memory passes a limit (4096 MB by default). It checks every 5 minutes.

## Why

`fseventsd` keeps a little memory for every file created on the volume and never frees it: about 0.3-0.8 KB per file, measured on macOS 26.6. ktrlr builds (`target/` in every checkout) and test temp folders create hundreds of thousands of files an hour, so on a busy dev Mac it reached 15-24 GB within four days. It is a macOS bug, which Apple has acknowledged ([forum thread 849819](https://developer.apple.com/forums/thread/849819), FB25090184). ktrlr's file watchers don't cause it. The research is in Drive at `research/2026-12-09-fseventsd.md`.

A bloated `fseventsd` also delivers file events late or not at all. Tests that wait on FSEvents fail, and a new watch takes seconds to start.

Restarting it is the only way to get the memory back. launchd starts it again at once. Programs that watch files get a history reset and may rescan once. Spotlight and Time Machine handle that on their own.

## Install

```sh
sudo scripts/dev/fseventsd-watchdog/install.sh          # limit 4096 MB
sudo scripts/dev/fseventsd-watchdog/install.sh 8192     # another limit
```

The script copies `watchdog.sh` to `/usr/local/libexec/ktrlr/fseventsd-watchdog.sh` (owned by root) and the plist to `/Library/LaunchDaemons/dev.ktrlr.fseventsd-watchdog.plist`, then loads the job. The job runs as root, so it runs that root-owned copy, never the file in a checkout that any process of yours could edit. To change the limit, or to pick up an edited `watchdog.sh`, run the install again.

It logs only when it restarts `fseventsd`, to `/var/log/ktrlr-fseventsd-watchdog.log`.

## Remove

```sh
sudo scripts/dev/fseventsd-watchdog/uninstall.sh
```

## What it does

`watchdog.sh` reads the memory of `fseventsd` from `top`'s MEM column (resident plus compressed, the number Activity Monitor shows) and from `ps`'s RSS, and takes the larger. Past `FSEVENTSD_LIMIT_MB` it runs `killall fseventsd`. That is the only thing it changes, and it uses no network.

`scripts/fseventsd-watchdog.test.ts` tests the limit logic with fake `pgrep`, `top`, `ps` and `killall`, so it needs no root.
