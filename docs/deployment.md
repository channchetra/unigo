# Production deployment guide

UniGo ships as a single Rust binary inside a small Docker image. A production
deployment is normally one UniGo container plus an optional (but recommended)
Valkey container on a private Docker network, behind a TLS-terminating reverse
proxy.

```
Internet ──HTTPS──▶ reverse proxy (Traefik / Caddy / Nginx / Dokploy)
                         │  forwards Host, X-Forwarded-For, X-Forwarded-Proto
                         ├──▶ unigo:3000  ──▶ volume unigo-data (/data, SQLite)
                         └──▶ valkey:6379 (internal only, private network)
```

- The dashboard and all custom short-link domains are served by the same
  UniGo container. UniGo decides what to do from the `Host` header.
- SQLite (WAL mode) lives in the `unigo-data` volume; back it up.
- Valkey is optional: if it is missing or unreachable, UniGo falls back to an
  in-process cache, rate limiter and direct SQLite inserts. In production it is
  recommended for shared rate limiting, link caching, click dedup and the click
  ingestion queue.

---

## 1. Docker Compose (production)

The repository contains two Compose files:

| File | Purpose |
| --- | --- |
| `docker-compose.yml` | Local development / quick evaluation. Builds the image from source and starts `unigo` + `valkey`. |
| `docker-compose.prod.yml` | Production stack. Pulls `ghcr.io/channchetra/unigo:latest` (or `UNIGO_IMAGE`), runs read-only with dropped capabilities, log rotation, health checks and a memory-capped Valkey. |

### Steps

```bash
git clone https://github.com/channchetra/unigo.git
cd unigo

cp .env.example .env
```

Edit `.env` for production:

```env
PORT=3000
UNIGO_BIND_IP=127.0.0.1          # only if your reverse proxy runs on the host; omit to publish on all interfaces
UNIGO_DEFAULT_DOMAIN=links.example.com
UNIGO_BASE_URL=https://links.example.com
UNIGO_APP_SECRET=<openssl rand -hex 32>
UNIGO_DISABLE_SIGNUPS=0
RUST_LOG=unigo=info
```

> `UNIGO_DEFAULT_DOMAIN` is the host (with optional port) used for short links
> on the default domain; `UNIGO_BASE_URL` is the public `https://` URL of the
> dashboard (used in invite links, redirects and the UI).

Start the stack:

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
  "cache": { "backend": "valkey", "configured": true, "connected": true },
  "uptimeSeconds": 42
}
```

Prefer building the image yourself instead of pulling from GHCR:

```bash
docker build -t unigo:prod .
UNIGO_IMAGE=unigo:prod docker compose -f docker-compose.prod.yml up -d
```

Or start the stack without Valkey entirely (smallest footprint, in-process
fallback everywhere):

```bash
docker run -d --name unigo --restart unless-stopped \
  -p 3000:3000 \
  -v unigo-data:/data \
  -e UNIGO_DEFAULT_DOMAIN=links.example.com \
  -e UNIGO_BASE_URL=https://links.example.com \
  -e UNIGO_APP_SECRET="$(openssl rand -hex 32)" \
  ghcr.io/channchetra/unigo:latest
```

### Lock down registration

After creating the first (owner) account, close public registration:

```env
UNIGO_DISABLE_SIGNUPS=1
```

```bash
docker compose -f docker-compose.prod.yml up -d
```

This hides all sign-up links and calls-to-action on the landing page, shows a
"Signups are disabled" notice on `/register`, and rejects `POST /register`.
Existing users can still log in, and workspace invite links continue to work —
invited people can sign in or register through the invite flow.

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
- SQLite data files are owned by uid `10001` inside `unigo-data`.

---

## 2. Reverse proxy & TLS

UniGo does not terminate TLS itself. Put Caddy, Nginx, Traefik or a platform
proxy (Dokploy, Coolify) in front. Requirements:

- Forward `Host` unchanged (required to resolve custom short-link domains).
- Send `X-Forwarded-Proto: https` and `X-Forwarded-For` (or `CF-Connecting-IP`).
- Allow request bodies up to ~2 MB for CSV imports (`client_max_body_size`).
- Do not cache `/health` or dashboard responses; short-link redirects (`302`)
  should not be cached by your proxy (UniGo already sends no-store on dashboard
  pages and handles link caching itself).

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

Caddy sets `X-Forwarded-Proto`, `X-Forwarded-For` and preserves `Host`
automatically. For wildcard custom domains use Caddy's DNS challenge module; for
on-demand TLS issue certificates per custom domain after verifying ownership.

### Nginx

```nginx
server {
    listen 443 ssl http2;
    server_name links.example.com go.example.com;

    ssl_certificate     /etc/letsencrypt/live/links.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/links.example.com/privkey.pem;

    client_max_body_size 2m;

    location / {
        proxy_pass http://127.0.0.1:3000;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-Host $host;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Real-IP $remote_addr;
    }
}
```

### Trusted proxy headers for geolocation & rate limits

- UniGo reads the client IP from `CF-Connecting-IP` or the first address in
  `X-Forwarded-For`; make sure your proxy **overwrites** these headers rather
  than appending client-supplied values.
- Without a GeoIP database, country/region/city come from `CF-IPCountry`,
  `X-Vercel-IP-Country`, `X-Country-Code` or `X-Geo-Country` headers (Cloudflare
  sends `CF-IPCountry` automatically). For local geolocation, mount a MaxMind
  GeoLite2/GeoIP2 City database and set `UNIGO_GEOIP_DB=/data/GeoLite2-City.mmdb`.

---

## 3. Dokploy deployment

Dokploy runs UniGo as a Compose service with its own Traefik proxy and
automatic HTTPS certificates. Ready-made files live in
[`deploy/dokploy/`](../deploy/dokploy/):

- `docker-compose.yml` — `unigo` image from GHCR + private `valkey` + volumes.
- `template.toml` — generates the domain and a strong `UNIGO_APP_SECRET`, sets
  `UNIGO_BASE_URL` / `UNIGO_DEFAULT_DOMAIN`, routes the domain to `unigo:3000`.
- `meta.entry.json`, `unigo.svg` — catalog metadata if you submit the template
  to `Dokploy/templates` as `blueprints/unigo/`.
- `README.md` — focused Dokploy instructions and troubleshooting.

### Option A — Compose service from this repository (recommended)

1. Create a new **Compose** service in Dokploy with **Git** provider pointing to
   `https://github.com/channchetra/unigo` (branch `main`), compose path
   `deploy/dokploy/docker-compose.yml`.
2. Add environment variables in Dokploy:

   ```env
   UNIGO_BASE_URL=https://links.example.com
   UNIGO_DEFAULT_DOMAIN=links.example.com
   UNIGO_APP_SECRET=<openssl rand -hex 32>
   UNIGO_DISABLE_SIGNUPS=0
   ```

3. In **Domains**, add `links.example.com` → service `unigo`, port `3000`,
   HTTPS enabled. Traefik obtains the certificate automatically.
4. **Deploy**. Tail logs and verify `https://links.example.com/health`.
5. Register the owner account, then switch `UNIGO_DISABLE_SIGNUPS=1` and
   redeploy if the instance should be invite-only.

### Option B — Dokploy template

If you host a template catalog (or submit a PR to `Dokploy/templates`), place
the files from `deploy/dokploy/` under `blueprints/unigo/`, merge
`meta.entry.json` into `meta.json`, and deploy **UniGo** from the dashboard.
Dokploy prompts for the domain, generates the secret, provisions persistent
volumes and maps the domain. No manual `.env` is needed.

### Custom short domains on Dokploy

1. Point the custom domain's DNS at the same Dokploy server (CNAME/A/ALIAS).
2. In Dokploy, add the domain to the same service, routed to `unigo` port
   `3000` (HTTPS on). This makes Traefik forward that host to UniGo with the
   original `Host` header.
3. In UniGo open **Workspace → Domains → Add domain**, create the shown TXT
   record `_unigo.<domain>` and click **Verify** (or set
   `UNIGO_AUTO_VERIFY_DOMAINS=1` for internal deployments).

### Data & updates on Dokploy

- Volumes: `unigo-data` (SQLite) and `valkey-data` (Valkey AOF), prefixed with
  the project name, persistent across redeploys.
- Updating: push to `main` or a `v*.*.*` tag → the
  [docker-publish workflow](../.github/workflows/docker-publish.yml) publishes
  `ghcr.io/channchetra/unigo:latest` (amd64 + arm64). In Dokploy press
  **Redeploy**. Pin a specific version by editing the image tag in
  `deploy/dokploy/docker-compose.yml` (e.g. `:0.1.0`).
- If your Dokploy registry cannot pull from GHCR without credentials, configure
  registry auth for `ghcr.io`, or change the `unigo` service to build from this
  repository (`build: { context: ../.., dockerfile: Dockerfile }`) instead of
  `image:`.

### Coolify / other Compose platforms

Any platform that can run a Docker Compose stack works the same way: use
`deploy/dokploy/docker-compose.yml` as a starting point, supply the three
`UNIGO_*` variables, map your domain to the `unigo` service on port `3000`, and
leave Valkey private.

---

## 4. Non-Docker deployment (binary + systemd)

```bash
cargo build --release --locked
sudo install -m 0755 target/release/unigo /usr/local/bin/unigo
sudo useradd --system --home-dir /var/lib/unigo --shell /usr/sbin/nologin unigo
sudo install -d -o unigo -g unigo /var/lib/unigo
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
`UNIGO_VALKEY_URL` line.

---

## 5. Backups & restore

Everything that matters is in the **`unigo-data`** volume (`/data/unigo.db`,
plus `-wal`/`-shm` while running). Treat Valkey data as disposable: it holds
the link cache and a short click queue (AOF-persisted so a restart does not lose
queued clicks, but SQLite is the source of truth).

### Backup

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

> On Docker Desktop, volumes can be copied through `docker run` the same way.
> The Compose project name is `unigo` for `docker-compose.prod.yml` (Dokploy
> prefixes volumes with the project name — adjust the volume name).

### Restore

```bash
docker compose -f docker-compose.prod.yml stop unigo
docker run --rm -v unigo_unigo-data:/data -v "$PWD/backups":/backup alpine \
  sh -c 'rm -f /data/unigo.db-wal /data/unigo.db-shm && cp /backup/unigo-2026-12-18.db /data/unigo.db && chown -R 10001:10001 /data'
docker compose -f docker-compose.prod.yml start unigo
```

The `chown 10001:10001` is required because UniGo runs as uid `10001` and must
be able to write to the database.

### Exporting data for migration (no vendor lock-in)

- Links: **Links → Export CSV** (or `GET /api/v1/links`).
- Analytics timeseries & events: CSV export buttons on **Analytics** and
  **Events**.
- Full fidelity move: back up and restore `unigo.db` as above and keep the same
  `UNIGO_APP_SECRET` (or leave it unset so the secret stored in the database is
  reused).

---

## 6. Upgrades & rollbacks

1. Pull the new image and recreate the app container:

   ```bash
   docker compose -f docker-compose.prod.yml pull unigo
   docker compose -f docker-compose.prod.yml up -d
   ```

   On Dokploy, press **Redeploy** (pull latest image).
2. Schema changes are additive and applied automatically on startup (including
   lightweight `ALTER TABLE` migrations for existing databases).
3. Check `https://links.example.com/health` and the logs.
4. **Rollback**: pin the previous release tag in `UNIGO_IMAGE` (e.g.
   `ghcr.io/channchetra/unigo:0.1.0`) and recreate. Restore the database backup
   only if a release explicitly notes an incompatible schema change.

Always take a database backup before upgrading.

---

## 7. Scaling & availability notes

- **One writer**: SQLite is embedded in the UniGo container. Run **one UniGo
  instance** per `unigo-data` volume. Do not point two UniGo containers at the
  same database file over a network share.
- SQLite WAL handles a single host's read/write concurrency well; vertical
  scaling (CPU/RAM) is the simplest path. Link reads are cached in Valkey.
- Valkey rate limits and dedup are only *shared* if instances share Valkey, but
  since SQLite is local, the supported topology is a single UniGo replica.
- For high availability, place a warm standby behind your proxy and restore the
  latest backup on failover (RPO = backup interval).
- `docker-compose.prod.yml` caps Valkey at 256 MB with `noeviction` so queued
  clicks are never evicted under memory pressure. Raise `--maxmemory` if you
  cache very large link catalogs.

---

## 8. Production checklist

- [ ] `UNIGO_BASE_URL` uses `https://` and matches the dashboard host.
- [ ] `UNIGO_DEFAULT_DOMAIN` set to the short-link host.
- [ ] `UNIGO_APP_SECRET` set to a long random value (or database volume is
      preserved so the generated secret persists).
- [ ] TLS terminates at a proxy that forwards `Host`, `X-Forwarded-Proto` and
      client IP headers.
- [ ] `unigo-data` volume is backed up (and restore was tested).
- [ ] After creating your admin account set `UNIGO_DISABLE_SIGNUPS=1` if the
      instance should not accept public registrations.
- [ ] Custom short domains are added in DNS, mapped at the proxy to UniGo, and
      verified in **Domains**.
- [ ] `/health` monitored externally (expect HTTP 200 and `"status":"ok"`).
- [ ] Valkey is not published on a public interface.
- [ ] Firewall allows only 80/443 (and SSH) on the host.
- [ ] Database backup schedule + log rotation configured.

---

## 9. Troubleshooting

| Symptom | Likely cause / fix |
| --- | --- |
| Container exits on start with `Read-only file system` | A bind mount/volumes override removed `/data` writability. Keep `unigo-data:/data` (and `/tmp` tmpfs) and ensure the volume is writable by uid `10001`. |
| `502` from proxy | App not running or wrong port. `docker compose ps`, `docker compose logs unigo`, `curl http://127.0.0.1:3000/health`. |
| Links are generated with `http://` or wrong host | Set `UNIGO_BASE_URL` and `UNIGO_DEFAULT_DOMAIN`; ensure the proxy sends `X-Forwarded-Proto: https` and preserves `Host`. |
| Login succeeds but cookies are not kept | Cookie `Secure` flag requires HTTPS detection (`X-Forwarded-Proto`). |
| Custom domain shows landing page / 404 | DNS not pointing at the server, proxy not configured for the host, or domain not added/verified in the workspace. Check `curl -H 'Host: go.example.com' http://127.0.0.1:3000/your-key`. |
| `/health` shows `cache.backend: memory` | Valkey unreachable. Check `docker compose logs valkey`; app still works via in-process fallback. |
| `database is locked` under heavy load | Another process (backup script, second container) is holding the SQLite file. Don't share the DB file across containers; use online `.backup`. |
| Login rate-limited behind a proxy | Proxy is not forwarding the real client IP; configure `X-Forwarded-For` / `CF-Connecting-IP`. |
| CSV import fails with 413 | Raise proxy body limit (`client_max_body_size 2m` or higher). |
| Forgot admin password | `docker compose -f docker-compose.prod.yml exec unigo unigo reset-password you@example.com "new-strong-password"` (signs out all sessions for that user). |

See [configuration.md](configuration.md) for every environment variable and
[workspaces-groups-domains.md](workspaces-groups-domains.md) for the access
model.
