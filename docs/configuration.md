# Configuration & operations reference

UniGo is configured entirely through environment variables. This page lists
every option, the data it stores, and day-two operational tasks.

## Environment variables

| Variable | Default | Description |
| --- | --- | --- |
| `PORT` | `3000` | HTTP port the server listens on. In Compose, `PORT` also selects the published host port for `docker-compose.prod.yml` and `docker-compose.yml`. |
| `BIND_ADDR` | `0.0.0.0` | Network interface to bind. Set `127.0.0.1` when a reverse proxy runs on the same host outside Docker. |
| `UNIGO_DATA_DIR` | `./data` | Directory holding `unigo.db` (SQLite, WAL mode). In Docker it is `/data`. |
| `UNIGO_DEFAULT_DOMAIN` | `localhost:3000` | Host (with optional port) for the default short domain. `https://` / `http://` prefixes and trailing slashes are stripped. Links are stored with the domain they were created on. |
| `UNIGO_BASE_URL` | derived from request | Public dashboard base URL (e.g. `https://links.example.com`). Used for invite links, redirects and absolute URLs. Strongly recommended in production. |
| `UNIGO_VALKEY_URL` (alias `VALKEY_URL`) | unset | Valkey/Redis-compatible URL. Accepted schemes: `valkey://`, `valkeys://`, `redis://`, `rediss://`. Empty/unset → in-process fallback. Credentials may be embedded: `redis://:password@host:6379/0`. |
| `UNIGO_APP_SECRET` | generated & stored in DB | Secret used to sign cookies. If unset, a random secret is generated once and saved in the SQLite `meta` table (so it survives restarts with the same database). |
| `UNIGO_GEOIP_DB` | unset | Path to a MaxMind GeoLite2/GeoIP2 City `.mmdb` file for local geolocation. |
| `UNIGO_AUTO_VERIFY_DOMAINS` | `0` | `1` marks newly added custom domains as verified immediately (skips DNS TXT verification). Useful for private/internal deployments. |
| `UNIGO_DISABLE_SIGNUPS` | `0` | `1` closes public registration: sign-up links/CTAs are hidden, `/register` shows a "Signups are disabled" notice, `POST /register` is rejected. Existing users can still log in and accept workspace invites. |
| `UNIGO_CLICK_DEDUP_SECS` | `0` | Unique-click window in seconds. `0` counts every click; e.g. `3600` counts at most one click per IP+user-agent per link per hour (uses Valkey `SET NX EX` or in-process equivalent). |
| `UNIGO_LINK_CACHE_SECS` | `300` | Link cache TTL for Valkey / in-process cache. Cache entries are invalidated on link create/update/delete. |
| `RUST_LOG` | `unigo=info` | Tracing filter (e.g. `unigo=debug`, `unigo=info,tower_http=info`). |

There are **no plan, seat, link, domain, tag, folder or member limits** — every
feature is included for every workspace.

### Docker Compose variables

`docker-compose.prod.yml` reads the common variables above from `.env` plus:

| Variable | Default | Description |
| --- | --- | --- |
| `UNIGO_IMAGE` | `ghcr.io/channchetra/unigo:latest` | Image to run. Set to a locally built tag (`unigo:prod`) or a pinned release (`ghcr.io/channchetra/unigo:0.1.0`). |
| `UNIGO_BIND_IP` | `0.0.0.0` | Host interface to publish the app port on. Use `127.0.0.1` when only a host-level reverse proxy should reach it. |
| `TZ` | `UTC` | Container timezone. Dates in the UI are rendered in UTC. |

## Valkey behaviour

Valkey is used for four things:

1. **Link cache** — JSON link records under `unigo:link:{domain}:{key}`.
2. **Rate limiting** — fixed-window counters under `rl:*` (login, registration,
   link password unlock, invites).
3. **Click deduplication** — `unigo:dedup:*` keys when `UNIGO_CLICK_DEDUP_SECS > 0`.
4. **Click ingestion queue** — redirects `RPUSH` click events to `unigo:clicks`;
   a background task pops batches of up to 500 every 600 ms and inserts them
   into SQLite in a single transaction.

If `UNIGO_VALKEY_URL` is unset, or Valkey becomes unreachable, every operation
falls back to an in-process implementation (memory cache, local counters,
direct SQLite inserts). UniGo logs a warning, reconnects in the background, and
`/health` reports the current backend:

```json
"cache": { "backend": "valkey", "configured": true, "connected": true }
```

```json
"cache": { "backend": "memory", "configured": false, "connected": false }
```

Valkey configuration used by the bundled Compose service:

```
valkey-server --appendonly yes --maxmemory 256mb --maxmemory-policy noeviction
```

`noeviction` ensures queued click events are never dropped; AOF makes the queue
survive restarts.

## Data directory & volumes

`UNIGO_DATA_DIR` (default `./data`, `/data` in Docker) contains:

| Path | Description |
| --- | --- |
| `unigo.db` | SQLite database in WAL mode: users, sessions, workspaces, members, groups, links, clicks, conversions, domains, tokens, webhooks, tags, folders, UTM templates. |
| `unigo.db-wal`, `unigo.db-shm` | SQLite write-ahead log and shared-memory files while the server is running. |
| `meta` table | Stores the auto-generated `app_secret` when `UNIGO_APP_SECRET` is not provided. |

The Docker image runs as **uid/gid 10001** (`unigo`). Named volumes created by
Compose/Dokploy are initialized with the right ownership automatically. If you
bind-mount a host directory instead, `chown -R 10001:10001` it first.

The container's root filesystem is read-only in production Compose; only
`/data` and `/tmp` are writable.

## Reverse-proxy & geolocation headers

| Header | Purpose |
| --- | --- |
| `Host` (or `X-Forwarded-Host`) | Selects the dashboard vs. custom-domain redirector and builds link URLs when `UNIGO_BASE_URL` is unset. |
| `X-Forwarded-Proto: https` | Marks session/flash cookies `Secure` and generates `https://` URLs. |
| `X-Forwarded-For`, `X-Real-IP`, `CF-Connecting-IP` | Real client IP for rate limiting, click dedup and analytics. |
| `CF-IPCountry`, `X-Vercel-IP-Country`, `X-Country-Code`, `X-Geo-Country` (+ `-Region`, `-City`, `-Continent` variants) | Geographic data when no GeoIP database is configured. |
| `User-Agent`, `Referer` | Device/browser/OS parsing, referrer analytics and bot detection. |

Privacy: raw IP addresses are never shown in analytics; they are hashed for
unique-visitor counting, and raw IPs are not stored for visitors from EU
countries.

## Custom domains — DNS & verification

For each custom domain added to a workspace:

1. Point the domain at UniGo: `CNAME go.example.com → links.example.com` (or an
   `A`/`ALIAS` record for apex domains).
2. Add a TXT record `_unigo.go.example.com` with the value shown in the UI
   (`unigo-verify=<token>`).
3. Click **Verify** in **Domains**, or via the API (`POST /api/v1/domains` then
   verify in the UI). With `UNIGO_AUTO_VERIFY_DOMAINS=1`, newly added domains
   are active immediately.
4. Ensure the reverse proxy / Dokploy forwards `go.example.com` to the UniGo
   container on port 3000 with TLS.

Links are resolved by `Host` header: requests on a verified custom domain go
straight to the redirector for the workspace that owns the domain; the dashboard
remains on the default domain.

## Backups

The database is a single SQLite file. Recommended backup command (online, no
downtime):

```bash
sqlite3 /path/to/volume/unigo.db ".backup '/var/backups/unigo-$(date +%F).db'"
```

If `sqlite3` is not available, stop the `unigo` container, copy `unigo.db` out
of the volume, and start it again. Restore instructions, including the
`chown 10001:10001` step, are in [deployment.md](deployment.md#5-backups--restore).

Keep `UNIGO_APP_SECRET` stable (or rely on the secret stored in the database) so
existing sessions remain valid after restoring a backup.

## CLI

```bash
unigo                                         # start the server
unigo reset-password <email> <new-password>   # change a password, sign out that user's sessions
unigo --version                               # print version
```

Inside Docker:

```bash
docker compose -f docker-compose.prod.yml exec unigo unigo --version
docker compose -f docker-compose.prod.yml exec unigo \
  unigo reset-password ada@example.com "a-strong-new-password"
```

For a non-Docker install, point `UNIGO_DATA_DIR` at the same data directory the
service uses.

## Webhook signing

Webhook deliveries include:

- `X-Unigo-Event` — `test`, `link.created`, `link.updated`, `link.deleted`,
  `link.clicked`, `lead.created`, `sale.created`
- `X-Unigo-Delivery` — delivery id
- `X-Unigo-Signature` — `sha256=<hex HMAC-SHA256(secret, raw_body)>`

Deliveries time out after 8 s; the last deliveries are visible under
**Settings → Webhooks**. A webhook is auto-disabled after 15 consecutive
failures and re-enabled when edited.

## Health & monitoring

`GET /health` returns `200` with `"status":"ok"` when SQLite is reachable, or
`503` with `"status":"degraded"` otherwise. Valkey connectivity is reported in
`cache.connected`; an unreachable Valkey does **not** make the app unhealthy
because the in-process fallback keeps everything working. Monitor `/health`
externally and alert if the HTTP status is not 200.
