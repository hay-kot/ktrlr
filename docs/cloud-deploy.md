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
mise run cloud-image                 # tags ktrlr-cloud:dev
# or, without mise:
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

3. Edit `data/cloud.json`: `public_url` is `https://` plus your `CLOUD_DOMAIN`, `usercontent_url` is `https://` plus your `USERCONTENT_DOMAIN`, `policies` say whose email may sign in (each glob needs an `@`: `*@example.com`, or `*@*` for every address), and `smtp` names your relay. Keep `listen` at `0.0.0.0:8080` and `trusted_proxies` at the compose network (`10.231.0.0/24`), so rate limits count each person's address and not Caddy's. The server refuses an https `public_url` with no `trusted_proxies`; a server with no proxy in front of it sets `"direct": true` instead.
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

`quota` caps what one account keeps, so no account fills the disk for everyone: `{"documents": 2000, "bytes": 536870912}` (2,000 documents and 512 MiB of document text) unless you set it. A push past either answers 413 and stores nothing. To make room, delete documents from the cloud (`ktrl cloud delete`, or Delete from cloud in a document's menu on the web): a delete frees its room at once. Or raise the numbers in `cloud.json`, and the next push goes through.

`timeouts` limits a slow client, in seconds: `{"headers": 30, "request": 60}` unless you set it. A client gets `headers` seconds to send a request's headers, or the server closes the connection. It then gets `request` seconds for the body and the server's answer, or it gets a 408. Live event streams (`.../events`) stay open past both, and sending a large answer does not count. Caddy in the shipped deploy has its own limits; these matter most for a server without a proxy in front.

The server also limits reads, with fixed numbers: 300 a minute per client address over link reads, thread lists, live streams and search, and 60 searches a minute per account. Listings come in pages: `GET /api/v1/documents`, `/api/v1/projects`, `/api/v1/shares` and `.../threads` take `limit` and `after`, and answer a `next` cursor until the last page. `/api/v1/documents` and `/api/v1/search` also take `machine` and `project` to keep to one source.

The image has no shell, so run the server's own commands through compose:

```sh
docker compose exec cloud ktrlr-cloud accounts list
docker compose exec cloud ktrlr-cloud accounts add someone@example.com
# A push token without signing in, for when mail does not work. It prints the secret once.
docker compose exec cloud ktrlr-cloud accounts token create --email you@example.com --name laptop --scope push
# Refuse every request from an account at once and end its sessions; its data stays. enable undoes it.
docker compose exec cloud ktrlr-cloud accounts disable someone@example.com
docker compose exec cloud ktrlr-cloud accounts enable someone@example.com
# Remove an account with its sessions, tokens, documents and links. Its comments on other people's documents stay,
# shown as "someone". There is no undo.
docker compose exec cloud ktrlr-cloud accounts delete someone@example.com --yes
```

Tokens expire after 90 days unless you pass `--expires` (`1d`, `7d`, `30d`, `90d`, `365d` or `never`); the account page picks 90 days too.

## iPhone push

The server can pass the ktrlr iPhone app's notifications on to Apple, so a phone hears that an agent needs you while the app is closed. A hub sends the server a note that only the phone can open. The server adds the visible text "An agent needs you", signs the request with your Apple key and stores nothing. Phones and hubs need no account for this.

It works only for an app signed by your own Apple developer team, because Apple takes a key only for that team's apps. Without the config below, `/push` answers 503 and the rest of the server runs as usual.

1. In your Apple developer account, make a key with the Apple Push Notifications service (Certificates, Identifiers & Profiles > Keys) and download its `.p8` file. Apple lets you download it once. Note the key id and your team id.
2. Put the file in the data folder. The server runs as uid 65532, and only that user needs to read it:

    ```sh
    sudo install -d -o 65532 -g 65532 -m 0700 data/apns
    sudo install -o 65532 -g 65532 -m 0400 AuthKey_ABC123DEFG.p8 data/apns/
    ```

3. Add `push` to `data/cloud.json`. `topic` is the app's bundle id. `key_file` is relative to the data folder. `production` serves App Store and TestFlight builds, and `sandbox` serves development builds. Leave out the one you do not need. One key may serve both when Apple made it for both.

    ```json
    "push": {
      "topic": "app.ktrlr.ios",
      "team_id": "TEAMID1234",
      "production": { "key_id": "ABC123DEFG", "key_file": "apns/AuthKey_ABC123DEFG.p8" },
      "sandbox": { "key_id": "ABC123DEFG", "key_file": "apns/AuthKey_ABC123DEFG.p8" }
    }
    ```

    The edit applies while the server runs. A new or replaced `.p8` file applies with no edit.

4. Check it. A missing or unreadable key file shows as a warning in `docker compose logs cloud` that names the file. Then send to a made-up token, once for each environment you set up:

    ```sh
    url=https://cloud.example.com
    handle=$(curl -s $url/push/register -H 'content-type: application/json' -d "{\"token\":\"$(openssl rand -hex 32)\",\"environment\":\"production\"}")
    curl -i $url/push/send -H 'content-type: application/json' -d "${handle%\}},\"note\":\"dGVzdA==\",\"collapse_id\":\"check\"}"
    ```

    `410` is the good answer: Apple took your key and said it does not know the token. `502` means Apple refused or cannot be reached, and the log gives Apple's reason (`InvalidProviderToken` is a wrong key id, team id or key). `503` means push is not set up for that environment.

Point your hubs at your server with `push.relay` in their `daemon.json`: `https://cloud.example.com/push`.

The server seals each phone's device token into a handle with `push.key`, which it makes in the data folder with mode `0600`. The hub keeps the handle. When `push.key` is lost or replaced, every old handle is refused and each phone has to register again, so keep it in your backup.

The server limits each client address to 30 registrations and 600 sends an hour, and each phone to 120 sends an hour.

## Connect ktrlr

Make a token with scope `push` on the cloud's account page, then on the machine that runs your hub:

```sh
ktrl cloud login --url https://cloud.example.com   # reads the token from stdin
```

`ktrl cloud logout` revokes the token on the server (`DELETE /api/v1/tokens/self`, which any token may call on itself) and deletes the hub's copy. When the server cannot be reached it still deletes the file and says so: revoke the token on the account page then.

The [app guide](../defaults/AGENTS.md) covers `ktrl cloud push`, `share` and the rest.

## Hardening

The server takes care of these itself. Each line says how to check it.

- At every start the data folder becomes `0700` and `cloud.db` with its `-wal` and `-shm` files `0600`, whatever the volume's modes or the umask. The keys `usercontent.key` (frame links), `signin.key` (sign-in code hashes) and `push.key` (phone handles) are made `0600`. Check: `ls -la data`.
- When many share codes are tried and missed, or opened with no pairing, the log warns `many share codes were missed or burned in the last minute` with three counts (`opens`, `misses`, `burns`), once a minute at most. It names no address and no code. Apart from the warning, new codes get four digits from 100 live codes or 50 misses in ten minutes on, and five digits from 500 of either on, until both counts drop.
- `/healthz` answers only `{"ok":true}` or `{"ok":false}` with 503. The reason goes to the log.
- When `public_url` is https, every app answer carries `Strict-Transport-Security: max-age=31536000`. Every app answer carries a `Permissions-Policy` that turns off camera, microphone, location and the like. Check: `curl -sI https://cloud.example.com/ | grep -iE 'strict|permissions'`.
- An https `public_url` with an empty `trusted_proxies` is refused at start, and a live edit that makes it so is refused with its reason in `cloud.error` (behind Caddy every client would share one rate-limit budget). A server with no proxy in front of it sets `"direct": true` instead. At start and after each applied edit, the log warns when `dev_log_mail` is on with an https `public_url` (anyone who reads the log could sign in as anyone).
- A browser session ends 30 days after its last use and 90 days after sign-in at most, used or not. The account page has "Sign out other sessions".
- The app sets two cookies. `__Host-ktrlr_cloud_session` keeps you signed in. `__Host-ktrlr_cloud_known` remembers for 180 days that someone signed in to an account with this browser, and it stays after you sign out. It signs nobody in and does not contain the email address. It gives the browser its own limit on sign-in codes, so strangers who keep asking for codes for your address cannot lock you out. One such browser gets 3 codes an hour, 10 checks per ten minutes and 5 wrong tries at a code. All of them for one address together get 10 codes, 50 checks and 25 wrong tries. When these are spent, the browser counts as one that never signed in. A browser that never signed in can still have to wait while strangers keep asking. Clearing the site's cookies removes both.
- Sign-in codes are stored only as an HMAC under `signin.key`, and a sign-in mail leaves the outbox once it is sent. Codes asked for before an update to this version stop working; ask for a new one.
- Shared Markdown shows only inline `data:image/...` pictures: any other image source would make the viewer's browser send a request with their cookie, so its alt text shows instead. Diagrams get a second sanitize pass, and their CSS stays inside the diagram.

## Back up and update

Everything the server keeps is in `data/`, including `signin.key`, `usercontent.key` and `push.key`: a backup without them still works, but codes and frame links made before it stop working, and iPhones have to register for push again. Stop it for a consistent copy of the database, or copy while it runs and accept the last few writes may be missing:

```sh
docker compose stop cloud && tar czf cloud-backup.tgz data && docker compose start cloud
```

To update, pull the new image and start again: `docker compose pull && docker compose up -d`.

## Try it locally

`compose.local.yaml` runs the same setup on your own machine, over plain HTTP and without domains. It uses `ktrlr-cloud:dev` from `mise run cloud-image`, and `.env.local` names `cloud.localhost` and `content.localhost`:

```sh
cd deploy/cloud
mkdir -p data secrets && touch secrets/smtp_password
printf '{"listen":"0.0.0.0:8080","public_url":"http://cloud.localhost:8088","usercontent_url":"http://content.localhost:8088","dev_log_mail":true,"trusted_proxies":["10.231.0.0/24"],"policies":[{"name":"me","matches":["*@example.com"]}]}\n' > data/cloud.json
docker compose -f compose.yaml -f compose.local.yaml --env-file .env.local up
```

The app is then at `http://cloud.localhost:8088`. The `http://` in `public_url` is what lets the session cookie work without TLS. `dev_log_mail` writes the sign-in codes to the log instead of mailing them; never set it on a real server. On Linux, `chown -R 65532:65532 data` first.
