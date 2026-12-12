# Hosting: GitHub Pages at ktrlr.app

Status: decided by Hayden, 2026-12-05.

The site deploys to GitHub Pages from `.github/workflows/site.yml` when a release is published. It can also be deployed by hand with workflow_dispatch. Releases only, so the site never shows docs ahead of the shipped app. That matches the repo's rule that Actions runs release builds only.

The workflow builds with the Zensical version in `site/uv.lock` (`uv sync --locked`), so a new Zensical never reaches the site until someone updates the lock. Every action is pinned to a commit, like the other workflows.

The site counts page views with Plausible, self-hosted by Hayden: a cookieless script in `site/overrides/partials/plausible.html`. `docs/security.md` (Usage data) says so, and the app's daily count goes to the same Plausible site. Never call the site free of analytics.

## One-time setup (Hayden)

1. Repository Settings > Pages > Source: GitHub Actions.
2. Settings > Pages > Custom domain: `ktrlr.app`, then Enforce HTTPS once the certificate is issued. A Pages deploy from Actions ignores a CNAME file, so the domain lives only in this setting.
3. DNS for the apex `ktrlr.app`: A records to 185.199.108.153, 185.199.109.153, 185.199.110.153 and 185.199.111.153, and AAAA records to 2606:50c0:8000::153, 2606:50c0:8001::153, 2606:50c0:8002::153 and 2606:50c0:8003::153. Add a `www` CNAME to `hay-kot.github.io` if you want www to redirect.
4. Optional: verify the domain under your GitHub account's Pages settings, so no other repository can claim it.
5. Run the `site` workflow once by hand to deploy before the next release.
