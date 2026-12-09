# Contributing

ktrlr is a personal tool, kept in a public repo. It does not take outside pull requests right now. Issues for bugs are welcome.

ktrlr is a fork of [herdr-app](https://github.com/herdrdev/herdr-app). Report bugs that also happen in herdr-app upstream; ktrlr ports their fixes (see [UPSTREAM.md](UPSTREAM.md)).

## Working on ktrlr

[AGENTS.md](AGENTS.md) has the rules for people and agents who change this repo: delivery, build and test, the herdr-core pin, upstream ports and code conventions. In short:

- `mise install`, `git submodule update --init vendor/ghostty`, then `just build` and `just test`.
- Before every push to `main`: `git pull --rebase origin main`, then `just fmt`, `just cargo check -p <crate>` and `just cargo test -p <crate>` for the crates you touched, then a fast-forward push. A gate session runs the full `just build` and `just test` on `main` afterwards; whoever breaks `main` fixes it forward.
- Test with a scratch `KTRLR_APP_HOME` and `KTRLR_HC_SESSION`, never against a running app or core.
- When dependencies or bundled assets change, update their licenses and run `just notices`. See [licenses](licenses/README.md).
