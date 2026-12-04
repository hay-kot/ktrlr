# Contributing

ktrlr is a personal tool, kept in a public repo. It does not take outside pull requests right now. Issues for bugs are welcome.

ktrlr is a fork of [herdr-app](https://github.com/herdrdev/herdr-app). Report bugs that also happen in herdr-app upstream; ktrlr ports their fixes (see [UPSTREAM.md](UPSTREAM.md)).

## Working on ktrlr

[AGENTS.md](AGENTS.md) has the rules for people and agents who change this repo: delivery, build and test, the herdr-core pin, upstream ports and code conventions. In short:

- `mise install`, `git submodule update --init vendor/ghostty`, then `just build` and `just test`.
- Before every push to `main`: `git pull --rebase origin main`, then `just build` and `just test` green, then a fast-forward push.
- Test with a scratch `KTRLR_APP_HOME` and `KTRLR_HC_SESSION`, never against a running app or core.
- When dependencies or bundled assets change, update their licenses and run `just notices`. See [licenses](licenses/README.md).
