# Production deployment guide

UniGo ships as a single Rust binary inside a small Docker image. A production
deployment is normally one or more stateless UniGo containers, a libSQL
database (embedded by default; remote for HA), an optional-but-recommended
Valkey container on a private Docker network, and a TLS-terminating reverse
proxy.

```
Internet ──HTTPS──▶ reverse proxy / load balancer (Caddy, Nginx, Traefik, Dokploy)
                         │  forwards Host, X-Forwarded-For, X-Forwarded-Proto
                         ├──▶ unigo:3000 ──▶ libSQL (/data/unigo.db local, or remote sqld/Turso)
                         └──▶ valkey:6379 (internal only, private network)
```

- The dashboard and all custom short-link domains are served by the same
  UniGo container(s). UniGo decides what to do from the `Host` header.
- **Images are built locally and published to Docker Hub** from the repository's
  `Dockerfile`; production stacks pull `sovichetra/unigo:latest` (override
  `UNIGO_IMAGE` to pin a version tag like `sovichetra/unigo:0.1.0`). There is no
  GitHub Actions workflow or CI build. The build downloads the pinned
  `ipverse/geo-ip-blocks` dataset and compiles the GeoIP index into the image.
- Embedded libSQL lives in the `unigo-data` volume; back it up.
- Valkey is optional: if it is missing or unreachable, UniGo falls back to an
  in-process cache, rate limiter and direct database inserts. In production it is
  recommended for shared rate limiting, link caching, click dedup and the click
  ingestion queue.

For the full component and data-flow design, see
[architecture.md](architecture.md).

---

## 1. Docker Compose (production)

The repository contains:

| File | Purpose |
| --- | --- |
| `docker-compose.yml` | Local development / evaluation. Builds the image from source and starts `unigo` + `valkey`. |
| `docker-compose.prod.yml` | Single-node production stack. Pulls the published `sovichetra/unigo:latest` image (override `UNIGO_IMAGE`), runs read-only with dropped capabilities, log rotation, health checks and a memory-capped private Valkey. |
| `deploy/ha/docker-compose.yml` | High-availability reference stack: Caddy load balancer + 2× UniGo (published image) + shared `sqld` (libSQL) + Valkey. |
| `deploy/dokploy/docker-compose.yml` | Dokploy stack pulling the published `sovichetra/unigo:latest` image from Docker Hub. |

### Steps

```bash
git clone https://github.com/channchetra/unigo.git
cd unigo

cp .env.example .env
```

Edit `.env` for production:

```env
PORT=3000
# UNIGO_BIND_IP=127.0.0.1         # only if your reverse proxy runs on the host; omit to publish on all interfaces
UNIGO_DEFAULT_DOMAIN=links.example.com
UNIGO_BASE_URL=https://links.example.com
UNIGO_APP_SECRET=<openssl rand -hex 32>
UNIGO_DISABLE_SIGNUPS=0
RUST_LOG=unigo=info
```

> `UNIGO_DEFAULT_DOMAIN` is the host (with optional port) used for short links
> on the default domain; `UNIGO_BASE_URL` is the public `https://` URL of the
> dashboard (used in invite links, redirects and the UI).

Pull and start the stack (the default image is `sovichetra/unigo:latest` from
Docker Hub; set `UNIGO_IMAGE` in `.env` to pin a version tag or use your own
registry):

```bash
docker compose -f docker-compose.prod.yml pull
docker compose -f docker-compose.prod.yml up -d
docker compose -f docker-compose.prod.yml ps
curl -fsS https://links.example.com/health
```

Example `/health` response:

```json
{
  "status": "ok",
  "service": "unigo",
  "version": "0.1.0",
  "database": "ok",
  "databaseEngine": "libsql",
  "databaseMode": "local",
  "cache": { "backend": "valkey", "configured": true, "connected": true },
  "uptimeSeconds": 42
}
```

### Building and publishing images

Images are built locally on a developer machine and pushed to Docker Hub (no CI):

```bash
scripts/build-image.sh                              # single-arch docker build -t unigo:prod .
IMAGE=sovichetra/unigo:latest scripts/publish-image.sh   # multi-arch build + push
IMAGE=sovichetra/unigo:0.1.0 scripts/publish-image.sh    # also push a pinned version tag
GEOIP_REF=<ipverse-commit> IMAGE=sovichetra/unigo:latest scripts/publish-image.sh  # refresh IP blocks
```

To publish to another registry, set `IMAGE=registry.example.com/team/unigo:0.1.0`
and point `UNIGO_IMAGE` at it in `.env` (or the Dokploy/HA environment). The
publish script requires `docker login` (or `docker login <registry>` for a
private registry).

### Storage configuration (libSQL)

By default UniGo runs **libSQL embedded**: a SQLite-compatible file at
`/data/unigo.db` inside the `unigo-data` volume. No external database is
needed.

For a shared/HA database, set in `.env`:

```env
UNIGO_DATABASE_URL=http://sqld:8080        # or libsql://your-db.turso.io / https://…
UNIGO_DATABASE_AUTH_TOKEN=                 # required for Turso / authenticated sqld
```

For a single instance that wants local read latency with a remote primary
(embedded replica), also set:

```env
UNIGO_DATABASE_REPLICA_PATH=/data/replica.db
UNIGO_DATABASE_SYNC_SECS=30
```

> Do not use embedded-replica mode behind a round-robin multi-instance load
> balancer: replicas sync on an interval, so cross-instance read-your-writes is
> not immediate (see [architecture.md § Storage modes](architecture.md#41-storage-modes)).
> Use remote mode for multi-instance HA.

### Start without Valkey (smallest footprint)

Remove the `valkey` service and `UNIGO_VALKEY_URL` from the compose file, or run
the binary/container directly:

```bash
docker pull sovichetra/unigo:latest
docker run -d --name unigo --restart unless-stopped \
  -p 3000:3000 -v unigo-data:/data \
  -e UNIGO_DEFAULT_DOMAIN=links.example.com \
  -e UNIGO_BASE_URL=https://links.example.com \
  -e UNIGO_APP_SECRET="$(openssl rand -hex 32)" \
  sovichetra/unigo:latest
```

Everything (including click ingestion) falls back to in-process/embedded
implementations.

### Lock down registration (and first-admin bootstrap)

Close public registration either **after** creating your owner account or from
the very start:

```env
UNIGO_DISABLE_SIGNUPS=1
```

```bash
docker compose -f docker-compose.prod.yml up -d
```

**No lockout on a fresh instance:** while the database has **zero users**, the
landing page still shows **Sign up** and `/register` shows a first-run banner
("Create the first administrator account"). The first account you create
becomes the instance administrator (with its own workspace); the check is
atomic so two concurrent first registrations cannot both succeed. Immediately
after that first account exists:

- sign-up links and calls-to-action disappear from the landing page;
- `/register` shows "Signups are disabled on this UniGo instance";
- `POST /register` is rejected (including attempts to pass a used, expired or
  unknown invite path).

**Invite-only onboarding still works:** a pending workspace invite link
(`/invites/<code>`) redirects to login, which now offers **Create an account to
accept**; `/register?next=/invites/<code>` is allowed only while that invite is
pending and unexpired. After registering, the person is redirected to the
invite and joins the workspace. All other public signups remain closed.

Existing users can always log in. If you already have an account and forgot the
password, use `unigo reset-password <email> <new-password>` (see
[configuration.md](configuration.md#cli)). If you prefer not to use the web
bootstrap at all, simply register the owner account while
`UNIGO_DISABLE_SIGNUPS=0`, then switch it to `1` and recreate the container.

### What the production stack hardens

- `unigo` runs as non-root **uid 10001** with a **read-only root filesystem**
  (`read_only: true`, `tmpfs: /tmp`), all Linux capabilities dropped and
  `no-new-privileges`.
- Valkey is **not published** on the host and listens only on the private
  Compose network.
- Named volumes (`unigo-data`, `valkey-data`) hold persistent state.
- Health checks on both services; Docker restarts unhealthy/exited containers
  (`restart: unless-stopped`).
- JSON log rotation (10 MB × 3 files per service) prevents unbounded log growth.
- The ipverse GeoIP dataset is baked into the image at build time — no runtime
  download and no MaxMind account/license.

---

## 2. Reverse proxy & TLS

UniGo does not terminate TLS itself. Put Caddy, Nginx, Traefik or a platform
proxy (Dokploy, Coolify, cloud LB) in front. Requirements:

- Forward `Host` unchanged (required to resolve custom short-link domains).
- Send `X-Forwarded-Proto: https`.
- Overwrite `X-Forwarded-For` with the real client IP (do not trust
  client-supplied values). GeoIP country lookup uses that IP with the ipverse
  blocks.
- Allow request bodies up to ~12 MB for Excel import uploads.
- Do not cache `/health` or dashboard responses; short-link redirects (`302`)
  should not be cached by your proxy (UniGo handles link caching itself).
- Add every custom short-link host to the proxy as well (or use a wildcard
  certificate with a DNS challenge) so clients get a valid certificate for it.
  Adding/verifying a domain in UniGo checks DNS ownership and routes the `Host`
  to the right workspace; UniGo itself does not perform ACME/TLS issuance.

### Caddy (automatic HTTPS, including custom short domains)

```caddyfile
{
  email you@example.com
}

links.example.com {
  reverse_proxy 127.0.0.1:3000
}

# Custom short domains — add each host or use a wildcard with a DNS challenge
go.example.com, go.acme.test {
  reverse_proxy 127.0.0.1:3000
}
```

Caddy preserves `Host`, overwrites `X-Forwarded-For` with the peer address and
sets `X-Forwarded-Proto` automatically. If Caddy itself sits behind another
trusted proxy/load balancer, configure `trusted_proxies` explicitly.

### Nginx

```nginx
server {
    listen 443 ssl http2;
    server_name links.example.com go.example.com;

    ssl_certificate     /etc/letsencrypt/live/links.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/links.example.com/privkey.pem;

    client_max_body_size 12m;

    location / {
        proxy_pass http://127.0.0.1:3000;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-Host $host;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header X-Forwarded-For $remote_addr;
        proxy_set_header X-Real-IP $remote_addr;
    }
}
```

(Use `$proxy_add_x_forwarded_for` instead of `$remote_addr` only when Nginx is
behind another trusted proxy.)

### Geolocation details

- Country is resolved from the client IP with the bundled **ipverse** country
  blocks (see [architecture.md § GeoIP](architecture.md#66-geoip-pipeline-ipversego-ip-blocks)).
  Only when the IP is not covered (private/loopback ranges, or a custom image
  built without the dataset) does UniGo fall back to proxy country headers
  (`CF-IPCountry`, `X-Vercel-IP-Country`, `X-Country-Code`, `X-Geo-Country`).
- Region/city/continent are not part of ipverse blocks and come from those
  proxy headers when present (for example `X-Vercel-IP-City`, `CF-IPCity`).
- To refresh IP blocks after upstream updates, rebuild and publish the image
  with a new `GEOIP_REF` commit/tag
  (`GEOIP_REF=... IMAGE=sovichetra/unigo:latest scripts/publish-image.sh`),
  then run `docker compose -f docker-compose.prod.yml pull` and
  `docker compose -f docker-compose.prod.yml up -d`; alternatively mount a
  compiled `ipverse.bin` and set `UNIGO_GEOIP_FILE`.

---

## 3. Dokploy deployment

Dokploy runs UniGo as a Compose service pulling the published
`sovichetra/unigo:latest` image from Docker Hub behind Dokploy's Traefik proxy
with automatic HTTPS. No server-side build, registry setup or CI is required.
Ready-made files live in [`deploy/dokploy/`](../deploy/dokploy/):

- `docker-compose.yml` - `unigo` (published image, override `UNIGO_IMAGE` to
  pin a version) + private Valkey + volumes.
- `README.md` - focused Dokploy steps and troubleshooting.

### Steps

1. In Dokploy create a new **Compose** service with the **Git** provider
   pointing at `https://github.com/channchetra/unigo` (branch `main`), compose
   path `deploy/dokploy/docker-compose.yml`.
2. Add environment variables in Dokploy:

   ```env
   UNIGO_BASE_URL=https://links.example.com
   UNIGO_DEFAULT_DOMAIN=links.example.com
   UNIGO_APP_SECRET=<openssl rand -hex 32>
   UNIGO_DISABLE_SIGNUPS=0
   ```

   Optional: `UNIGO_DATABASE_URL` / `UNIGO_DATABASE_AUTH_TOKEN` for a remote
   libSQL/Turso database, `UNIGO_IMAGE` to pin a version tag or use your own
   registry image, `UNIGO_GOOGLE_SHEETS_BASE` for an egress proxy. See
   [configuration.md](configuration.md).
3. In **Domains**, add `links.example.com` → service `unigo`, port `3000`,
   HTTPS enabled. Traefik obtains the certificate automatically and forwards
   the original `Host`.
4. **Deploy**. Dokploy pulls `sovichetra/unigo:latest` from Docker Hub and starts
   `unigo` + `valkey`; no build runs on the server. Tail the deploy logs.
5. Verify `https://links.example.com/health` and create the owner account. Set
   `UNIGO_DISABLE_SIGNUPS=1` and redeploy if the instance should be invite-only.

### Custom short domains on Dokploy

1. Point the custom domain's DNS at the same Dokploy server (CNAME/A/ALIAS).
2. In Dokploy, add the domain to the same service, routed to `unigo` port
   `3000` (HTTPS on). Traefik forwards that host to UniGo with the original
   `Host` header.
3. In UniGo open **Workspace → Domains → Add domain**, create the shown TXT
   record `_unigo.<domain>` and click **Verify** (or set
   `UNIGO_AUTO_VERIFY_DOMAINS=1` for internal deployments).

### Custom images / pinning a version

The stack defaults to `sovichetra/unigo:latest`. Set `UNIGO_IMAGE` in Dokploy
(e.g. `sovichetra/unigo:0.1.0`) to pin a release. To ship your own changes,
build and push from your machine:

```bash
IMAGE=sovichetra/unigo:latest scripts/publish-image.sh
IMAGE=sovichetra/unigo:0.1.0 scripts/publish-image.sh
```

Then redeploy in Dokploy to pull the new image. For a private registry, add
`docker login` on the build machine and configure registry credentials in
Dokploy.

### Data & updates on Dokploy

- Volumes: `unigo-data` (libSQL; also replica file if enabled) and
  `valkey-data` (Valkey AOF), prefixed with the project name, persistent across
  redeploys.
- Updating: build and push the new image locally (`scripts/publish-image.sh`),
  then press **Redeploy** in Dokploy to pull it and roll the container. Take a
  database backup first.
- For multi-instance HA on Dokploy, deploy the `deploy/ha` stack (or two
  services sharing a remote libSQL/Turso endpoint and Valkey); see
  [architecture.md § HA](architecture.md#7-high-availability-ha-architecture).

### Coolify / other Compose platforms

Any platform that can run a Docker Compose stack works the same way: use
`docker-compose.prod.yml` (or `deploy/ha/docker-compose.yml`), supply the
`UNIGO_*` variables, map your domain to the `unigo` service on port `3000`, and
leave Valkey private. Both stacks pull the published Docker Hub image; override
`UNIGO_IMAGE` to pin a version or use your own build.

---

## 4. High-availability (HA) deployment

When you need more than one UniGo instance (zero-downtime deploys, instance
failure tolerance, horizontal TLS/redirect capacity), run the reference stack
in [`deploy/ha/`](../deploy/ha/):

```
                Caddy (TLS, round-robin, active health checks, retries)
                    │                                  │
              unigo-1 (stateless)              unigo-2 (stateless)
                    └──────────────┬───────────────────┘
                     ┌─────────────┼─────────────┐
                     ▼             ▼             ▼
              sqld / Turso    shared Valkey   same UNIGO_APP_SECRET
              shared libSQL   cache/limits/
                              click queue
```

```bash
# from the repository root
export UNIGO_APP_SECRET="$(openssl rand -hex 32)"
export UNIGO_BASE_URL="https://links.example.com"
export UNIGO_DEFAULT_DOMAIN="links.example.com"
docker compose -f deploy/ha/docker-compose.yml pull
docker compose -f deploy/ha/docker-compose.yml up -d
```

Key points:

- Every UniGo instance uses the same remote `UNIGO_DATABASE_URL` and
  `UNIGO_VALKEY_URL`, and the same `UNIGO_APP_SECRET`. Instances are stateless.
- Caddy (or your L7 LB) must forward `Host` and sanitize `X-Forwarded-For`. The
  reference Caddyfile uses `lb_try_duration 5s` + active `/health` checks so
  stopping one instance mid-traffic causes **0 failed requests**.
- **Database tier:** the reference stack includes a single `sqld` primary
  container with a persistent volume. For DB-level HA, use **Turso Cloud**
  (`UNIGO_DATABASE_URL=libsql://…` + token) or a replicated sqld
  primary/replica topology with failover; UniGo only needs an HTTP endpoint
  URL.
- **Do not** use embedded-replica mode behind a round-robin LB across multiple
  instances — use remote mode (see [architecture.md § 4.1](architecture.md#41-storage-modes)).
- Custom domains simply point DNS at the same LB; TLS is handled at the LB
  (wildcard cert or per-domain).
- Full topology, failover matrix and capacity notes:
  [architecture.md § 7](architecture.md#7-high-availability-ha-architecture)
  and [deploy/ha/README.md](../deploy/ha/README.md).

---

## 5. Backups & restore

### Single-node embedded libSQL (default)

Everything that matters is in the **`unigo-data`** volume (`/data/unigo.db`,
plus `-wal`/`-shm` while running). The libSQL file is SQLite-compatible, so
`sqlite3` tools work for online backups. Treat Valkey data as disposable: it
holds the link cache and a short click queue (AOF-persisted so a restart does
not lose queued clicks, but the database is the source of truth).

Online (no downtime) with `sqlite3` installed on the host:

```bash
# Find the volume's host path (Linux / Docker Desktop: docker inspect)
VOL=$(docker volume inspect unigo_unigo-data -f '{{ .Mountpoint }}')
sqlite3 "$VOL/unigo.db" ".backup '/var/backups/unigo-$(date +%F).db'"
```

Simple offline copy (works everywhere, brief downtime):

```bash
docker compose -f docker-compose.prod.yml stop unigo
docker run --rm -v unigo_unigo-data:/data -v "$PWD/backups":/backup alpine \
  sh -c 'cp /data/unigo.db /backup/unigo-$(date +%F).db'
docker compose -f docker-compose.prod.yml start unigo
```

### HA / remote libSQL

- **Turso Cloud**: use `turso db dump <db> > backup.sql` (or Turso's
  point-in-time restore / replica features).
- **Self-hosted `sqld`**: back up the `sqld` data volume (`/data` in
  `deploy/ha`; stop `sqld` for a consistent file copy, or use `sqld` backup
  tooling). Click/redirect availability pauses while `sqld` is stopped.
- UniGo's embedded replica file (`UNIGO_DATABASE_REPLICA_PATH`) is only a local
  cache of the primary — back up the primary, not the replica.

### Restore

```bash
docker compose -f docker-compose.prod.yml stop unigo
docker run --rm -v unigo_unigo-data:/data -v "$PWD/backups":/backup alpine \
  sh -c 'rm -f /data/unigo.db-wal /data/unigo.db-shm && cp /backup/unigo-2026-12-18.db /data/unigo.db && chown -R 10001:10001 /data'
docker compose -f docker-compose.prod.yml start unigo
```

The `chown 10001:10001` is required because UniGo runs as uid `10001` and must
be able to write to the database. For remote/Turso restores use the database
provider's restore mechanism (or import a SQL dump).

### Exporting data without backups (no vendor lock-in)

- Links: **Links → Export CSV** (or `GET /api/v1/links`).
- Analytics timeseries & events: CSV export buttons on **Analytics** and
  **Events**.
- Full fidelity move: back up and restore the database as above and keep the
  same `UNIGO_APP_SECRET` (or leave it unset so the secret stored in the
  database is reused).

---

## 6. Upgrades & rollbacks

1. Take a database backup.
2. Pull and recreate with the published image:

   ```bash
   docker compose -f docker-compose.prod.yml pull
   docker compose -f docker-compose.prod.yml up -d
   ```

   On Dokploy press **Redeploy** to pull the latest image. For a HA stack run
   `pull` then roll `unigo-1` and `unigo-2` one at a time (the LB routes around
   unhealthy/stopped instances). To publish your own update, build and push
   from your machine first: `IMAGE=sovichetra/unigo:latest scripts/publish-image.sh`.
3. Schema changes are additive and applied automatically on startup (including
   lightweight `PRAGMA table_info` → `ALTER TABLE` migrations for older
   databases).
4. Check `/health` (expect `"databaseEngine":"libsql"`, `"databaseMode"` matching
   your config) and logs.
5. **Rollback**: pin the previous release by setting `UNIGO_IMAGE` to its
   version tag (e.g. `sovichetra/unigo:0.1.0`), then run `pull` and `up -d`, or
   redeploy the previous image tag. Restore the database backup only if a
   release notes an incompatible schema change.

---

## 7. Non-Docker deployment (binary + systemd)

```bash
cargo build --release --locked
# Optional local GeoIP index (otherwise country falls back to proxy headers):
sh scripts/fetch-geoip.sh ./target/release/unigo /var/lib/unigo/geoip/ipverse.bin

sudo install -m 0755 target/release/unigo /usr/local/bin/unigo
sudo useradd --system --home-dir /var/lib/unigo --shell /usr/sbin/nologin unigo
sudo install -d -o unigo -g unigo /var/lib/unigo /var/lib/unigo/geoip
```

`/etc/systemd/system/unigo.service`:

```ini
[Unit]
Description=UniGo link attribution platform
After=network-online.target
Wants=network-online.target

[Service]
User=unigo
Group=unigo
Environment=UNIGO_DATA_DIR=/var/lib/unigo
Environment=UNIGO_GEOIP_FILE=/var/lib/unigo/geoip/ipverse.bin
Environment=UNIGO_DEFAULT_DOMAIN=links.example.com
Environment=UNIGO_BASE_URL=https://links.example.com
Environment=UNIGO_APP_SECRET=replace-with-a-long-random-secret
Environment=UNIGO_VALKEY_URL=valkey://127.0.0.1:6379
Environment=RUST_LOG=unigo=info
ExecStart=/usr/local/bin/unigo
Restart=always
RestartSec=3

[Install]
WantedBy=multi-user.target
```

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now unigo
```

Put Nginx/Caddy in front as shown above. Without Valkey, remove the
`UNIGO_VALKEY_URL` line. To use a remote libSQL/Turso database instead of the
local file, set `UNIGO_DATABASE_URL` (and `UNIGO_DATABASE_AUTH_TOKEN`); the
process user still needs a writable data directory for temp/optional replica
files.

---

## 8. Production checklist

- [ ] `UNIGO_BASE_URL` uses `https://` and matches the dashboard host.
- [ ] `UNIGO_DEFAULT_DOMAIN` set to the short-link host.
- [ ] `UNIGO_APP_SECRET` set to a long random value (and identical on every
      instance in an HA deployment).
- [ ] Storage mode chosen: embedded local libSQL (default), remote libSQL/Turso
      for HA, or embedded replica for single-instance local reads.
- [ ] TLS terminates at a proxy/LB that forwards `Host`, `X-Forwarded-Proto` and
      overwrites client IP headers.
- [ ] Database is backed up (and a restore was tested).
- [ ] After creating your admin account set `UNIGO_DISABLE_SIGNUPS=1` if the
      instance should not accept public registrations.
- [ ] Custom short domains are added in DNS, mapped at the proxy to UniGo, and
      verified in **Domains**.
- [ ] `/health` monitored externally (expect HTTP 200, `"status":"ok"`,
      `"databaseEngine":"libsql"`, expected `"databaseMode"`).
- [ ] Valkey (and sqld, if used) are not published on public interfaces.
- [ ] Firewall allows only 80/443 (and SSH) on the host.
- [ ] GeoIP index is present (`ipverse GeoIP blocks` in logs); rebuild with a
      newer `GEOIP_REF` periodically to refresh country IP blocks.
- [ ] Database backup schedule + log rotation configured.

---

## 9. Troubleshooting

| Symptom | Likely cause / fix |
| --- | --- |
| Container exits on start with `Read-only file system` | A bind mount/volume removed `/data` writability. Keep `unigo-data:/data` (and `/tmp` tmpfs) and ensure the volume is writable by uid `10001`. |
| `502` from proxy | App not running or wrong port. `docker compose ps`, `docker compose logs unigo`, `curl http://127.0.0.1:3000/health`. |
| Links are generated with `http://` or wrong host | Set `UNIGO_BASE_URL` and `UNIGO_DEFAULT_DOMAIN`; ensure the proxy sends `X-Forwarded-Proto: https` and preserves `Host`. |
| Login succeeds but cookies are not kept | Cookie `Secure` flag requires HTTPS detection (`X-Forwarded-Proto`). |
| Login/registration succeeds on one request then 401/404 on the next | In an HA setup with embedded replicas behind a round-robin LB → switch to remote mode (`UNIGO_DATABASE_URL` without `UNIGO_DATABASE_REPLICA_PATH`). |
| `/health` shows `databaseMode: local` when using remote | `UNIGO_DATABASE_URL` not set in the environment; note values must start with `http://`, `https://` or `libsql://`. |
| `/health` shows `database: error` / 503 | Database file not writable, or remote libSQL/sqld unreachable or auth token invalid. Check logs; `Docker logs sqld` for HA. |
| `cache.backend: memory` in `/health` | Valkey unreachable. Check `docker compose logs valkey`; app still works via in-process fallback. |
| Logs say `No ipverse GeoIP dataset found` | Custom binary/non-Docker run without data. Run `scripts/fetch-geoip.sh` or set `UNIGO_GEOIP_FILE`; proxy country headers still work as fallback. |
| GeoIP country seems wrong or stale | Publish a new image with a newer `GEOIP_REF` commit from ipverse/geo-ip-blocks (or refresh the mounted `UNIGO_GEOIP_FILE` index). If behind a proxy, confirm it overwrites `X-Forwarded-For`. |
| Custom domain shows landing page / 404 | DNS not pointing at the server, proxy not configured for the host, or domain not added/verified in the workspace. Check `curl -H 'Host: go.example.com' http://127.0.0.1:3000/your-key`. |
| Google Sheets import says "returned a web page instead of CSV" | In Google Sheets choose **Share → Anyone with the link → Viewer**, or **File → Share → Publish to web**; make sure the link is a `docs.google.com/spreadsheets/…` URL. |
| Excel import says "Could not read the spreadsheet" / expands too large | Upload a valid `.xlsx`/`.xls`/`.xlsb`/`.ods` under 8 MB that expands to ≤ 64 MB with ≤ 5000 rows; export again from your spreadsheet app or split the file. |
| CSV import fails with 413 | Raise proxy body limit (`client_max_body_size 12m` or higher) for the import route. |
| `database is locked` under heavy load | Another process (backup script, second instance on the same local file) is holding the database file. Do not share a local libSQL file between containers; use remote mode (`sqld`/Turso) for multiple instances. |
| Login rate-limited behind a proxy | Proxy is not forwarding the real client IP; configure `X-Forwarded-For` / `CF-Connecting-IP`. |
| Forgot admin password | `docker compose -f docker-compose.prod.yml exec unigo unigo reset-password you@example.com "new-strong-password"` (signs out all sessions for that user). |

See [configuration.md](configuration.md) for every environment variable and
[architecture.md](architecture.md) for internals and HA design.
