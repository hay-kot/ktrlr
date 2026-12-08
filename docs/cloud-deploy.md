# Deploy Ktrlr Cloud

Ktrlr Cloud is the web app that shares Drive documents. It is one server, `ktrlr-cloud`, that you run yourself. This page runs it on a VPS with Docker: the server in its container image, and Caddy in front for TLS. The files are in [`deploy/cloud`](../deploy/cloud/).

## What you need

- A Linux VPS with Docker and the compose plugin, and ports 80 and 443 open.
- Two domains that point at the VPS: one for the app (`cloud.example.com`), and a second, separate registrable domain (`example-usercontent.com`) for shared HTML documents. A subdomain of the app's domain is not enough: the HTML runs someone else's scripts, and they must not share a site with the app's cookies.
- An SMTP relay for the sign-in codes: the server signs people in with codes it emails them.

## The image

The image holds one static `ktrlr-cloud` with the web app built in, on an empty (`scratch`) base. It runs as uid 65532, keeps everything in `/data` (`cloud.json`, `cloud.db` and the uploaded documents), listens on port 8080, and checks itself with `ktrlr-cloud healthcheck`. Its third-party notices are in `/usr/share/doc/ktrlr-cloud/`.

To build it from a checkout instead of pulling it:

```sh
just cloud-image                     # tags ktrlr-cloud:dev
# or, without just:
docker build -f deploy/cloud/Dockerfile -t ktrlr-cloud:dev .
```

Then set `KTRLR_CLOUD_IMAGE=ktrlr-cloud:dev` in `.env` below.

## Set it up

Copy `deploy/cloud` to the VPS, then in that folder:

1. Copy `.env.example` to `.env` and set `CLOUD_DOMAIN` and `USERCONTENT_DOMAIN`.
2. Make the data folder and the starting config. The server runs as uid 65532, so that user owns the folder:

    ```sh
    mkdir data secrets
    cp cloud.example.json data/cloud.json
    sudo chown -R 65532:65532 data
    ```

3. Edit `data/cloud.json`: `public_url` is `https://` plus your `CLOUD_DOMAIN`, `usercontent_url` is `https://` plus your `USERCONTENT_DOMAIN`, `policies` say whose email may sign in (each glob needs an `@`: `*@example.com`, or `*@*` for every address), and `smtp` names your relay. Keep `listen` at `0.0.0.0:8080` and `trusted_proxies` at the compose network (`10.231.0.0/24`), so rate limits count each person's address and not Caddy's.
4. Put the SMTP password in `secrets/smtp_password`, readable by the server:

    ```sh
    printf '%s' 'the-password' > secrets/smtp_password
    sudo chown 65532:65532 secrets/smtp_password && sudo chmod 0400 secrets/smtp_password
    ```

5. Start it:

    ```sh
    docker compose up -d
    docker compose ps          # cloud is "healthy" once /healthz answers
    ```

Open `https://cloud.example.com` and sign in with an email a policy admits.

## HTML documents

An HTML document opens in the reader inside a sandboxed frame from `usercontent_url`. The page runs its own inline scripts and styles, with data: images and fonts, but it has no cookies or storage, cannot reach its parent page, and cannot load anything from the network: no fetches, external scripts, images, fonts or forms. Pages that load a library from a CDN do not work there; inline it before you push. Without `usercontent_url` the reader says HTML documents need it.

A line above the frame says whose page it is and the host it runs on, so a sign-in form inside a page reads as the page's, not the app's. A page may not move its frame to another address: when it tries, the reader closes the frame and says so, and the reader can show the page again.

Comments work on HTML documents as on Markdown: select text in the page and press Comment. The server adds one script to each page it serves, `/bridge.js` from `usercontent_url`, which reports selections and draws the highlights. Text that only the page's scripts write has no place in the document's source, so it takes no comments; comment on the whole document instead.

Readers of a link who are not signed in never see an email or a token's name on a comment. They see the name a person set on their account page, or else `Owner` for the document's owner and `Reader` with a short code for anyone else; an agent's comment carries the badge `agent`. The code stays the same within one document and changes between documents.

## Change settings

The server reloads `data/cloud.json` while it runs: edit the file and the change applies at once. A bad edit keeps the last good settings and writes the reason into `data/cloud.error`. `docker compose logs -f cloud` shows both.

`quota` caps what one account keeps, so no account fills the disk for everyone: `{"documents": 2000, "bytes": 536870912}` (2,000 documents and 512 MiB of document text) unless you set it. A push past either answers 413 and stores nothing; raise the numbers in `cloud.json` and the next push goes through.

The server also limits reads, with fixed numbers: 300 a minute per client address over link reads, thread lists, live streams and search, and 60 searches a minute per account. Listings come in pages: `GET /api/v1/documents`, `/api/v1/shares` and `.../threads` take `limit` and `after`, and answer a `next` cursor until the last page.

The image has no shell, so run the server's own commands through compose:

```sh
docker compose exec cloud ktrlr-cloud accounts list
docker compose exec cloud ktrlr-cloud accounts add someone@example.com
# A push token without signing in, for when mail does not work. It prints the secret once.
docker compose exec cloud ktrlr-cloud accounts token create --email you@example.com --name laptop --scope push
```

Tokens expire after 90 days unless you pass `--expires` (`1d`, `7d`, `30d`, `365d` or `never`); the account page picks 90 days too.

## Connect ktrlr

Make a token with scope `push` on the cloud's account page, then on the machine that runs your hub:

```sh
ktrl cloud login --url https://cloud.example.com   # reads the token from stdin
```

`ktrl cloud logout` revokes the token on the server (`DELETE /api/v1/tokens/self`, which any token may call on itself) and deletes the hub's copy. When the server cannot be reached it still deletes the file and says so: revoke the token on the account page then.

The [app guide](../defaults/AGENTS.md) covers `ktrl cloud push`, `share` and the rest.

## Back up and update

Everything the server keeps is in `data/`. Stop it for a consistent copy of the database, or copy while it runs and accept the last few writes may be missing:

```sh
docker compose stop cloud && tar czf cloud-backup.tgz data && docker compose start cloud
```

To update, pull the new image and start again: `docker compose pull && docker compose up -d`.

## Try it locally

`compose.local.yaml` runs the same setup on your own machine, over plain HTTP and without domains. It uses `ktrlr-cloud:dev` from `just cloud-image`, and `.env.local` names `cloud.localhost` and `content.localhost`:

```sh
cd deploy/cloud
mkdir -p data secrets && touch secrets/smtp_password
printf '{"listen":"0.0.0.0:8080","public_url":"http://cloud.localhost:8088","usercontent_url":"http://content.localhost:8088","dev_log_mail":true,"trusted_proxies":["10.231.0.0/24"],"policies":[{"name":"me","matches":["*@example.com"]}]}\n' > data/cloud.json
docker compose -f compose.yaml -f compose.local.yaml --env-file .env.local up
```

The app is then at `http://cloud.localhost:8088`. The `http://` in `public_url` is what lets the session cookie work without TLS. `dev_log_mail` writes the sign-in codes to the log instead of mailing them; never set it on a real server. On Linux, `chown -R 65532:65532 data` first.
