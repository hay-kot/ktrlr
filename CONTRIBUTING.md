# Contributing

ktrlr is a personal tool, kept in a public repo. It does not take outside pull requests right now. Issues for bugs are welcome.

ktrlr is a fork of [herdr-app](https://github.com/herdrdev/herdr-app). Report bugs that also happen in herdr-app upstream; ktrlr ports their fixes (see [UPSTREAM.md](UPSTREAM.md)).

## Working on ktrlr

[AGENTS.md](AGENTS.md) has the rules for people and agents who change this repo: delivery, build and test, the herdr-core pin, upstream ports and code conventions. In short:

- `mise install`, `git submodule update --init vendor/ghostty`, then `mise run build` and `mise run test`.
- Before every push to `main`: `git pull --rebase origin main`, then `mise run fmt`, `mise run cargo check -p <crate>` and `mise run cargo test -p <crate>` for the crates you touched, then a fast-forward push. A gate session runs the full `mise run build` and `mise run test` on `main` afterwards; whoever breaks `main` fixes it forward.
- Test with a scratch `KTRLR_APP_HOME` and `KTRLR_HC_SESSION`, never against a running app or core.
- When dependencies or bundled assets change, update their licenses and run `mise run notices`. See [licenses](licenses/README.md).
