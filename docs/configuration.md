# Configuration & operations reference

UniGo is configured entirely through environment variables. This page lists
every option, the data it stores, and day-two operational tasks.

## Environment variables

| Variable | Default | Description |
| --- | --- | --- |
| `PORT` | `3000` | HTTP port the server listens on. In Compose, `PORT` also selects the published host port for `docker-compose.prod.yml`, `docker-compose.yml` and `deploy/ha`. |
| `BIND_ADDR` | `0.0.0.0` | Network interface to bind. Set `127.0.0.1` when a reverse proxy runs on the same host outside Docker. |
| `UNIGO_DATA_DIR` | `./data` | Directory holding the default libSQL file (`unigo.db`) and local GeoIP index. In Docker it is `/data`. |
| `UNIGO_DEFAULT_DOMAIN` | `localhost:3000` | Host (with optional port) for the default short domain. `https://` / `http://` prefixes and trailing slashes are stripped. Links are stored with the domain they were created on. |
| `UNIGO_BASE_URL` | derived from request | Public dashboard base URL (e.g. `https://links.example.com`). Used for invite links, redirects and absolute URLs. Strongly recommended in production. |
| `UNIGO_DATABASE_URL` | empty (local file) | libSQL storage target. Empty or a filesystem path (optionally `file:…`) → embedded local database at `${UNIGO_DATA_DIR}/unigo.db` or the given path. `http://`, `https://`, `libsql://`, `ws://`, `wss://` → remote libSQL (`sqld` / Turso). See [architecture.md § Storage modes](architecture.md#41-storage-modes). |
| `UNIGO_DATABASE_AUTH_TOKEN` | empty | Auth token sent to a remote libSQL endpoint (required for Turso / authenticated sqld). |
| `UNIGO_DATABASE_REPLICA_PATH` | unset | When set with a remote `UNIGO_DATABASE_URL`, runs an **embedded replica** at that path: reads are served locally, writes delegate to the remote primary. Intended for single-instance deployments (not round-robin HA; see [architecture.md](architecture.md#41-storage-modes)). |
| `UNIGO_DATABASE_SYNC_SECS` | `30` | Embedded replica sync interval in seconds (`0` = initial sync only). |
| `UNIGO_VALKEY_URL` (alias `VALKEY_URL`) | unset | Valkey/Redis-compatible URL. Accepted schemes: `valkey://`, `valkeys://`, `redis://`, `rediss://`. Empty/unset → in-process fallback. Credentials may be embedded: `redis://:password@host:6379/0`. |
| `UNIGO_APP_SECRET` | generated & stored in DB | Secret used to sign cookies. If unset, a random secret is generated once and saved in the `meta` table (race-safe via `INSERT OR IGNORE`). **Set the same value on every instance in a multi-instance deployment.** |
| `UNIGO_GEOIP_FILE` | image default `/usr/share/unigo/geoip/ipverse.bin` (Docker); `<data_dir>/geoip/ipverse.bin` fallback | Path to a compiled ipverse GeoIP block index. Rebuild with `scripts/fetch-geoip.sh` or `unigo geoip-build`. Runtime updates are stored in `${UNIGO_DATA_DIR}/geoip/ipverse.bin` and take precedence on restart. |
| `UNIGO_GEOIP_AUTO_UPDATE` | `1` | Download and compile the latest ipverse archive automatically every night (UTC) and reload it live. Set `0` to disable scheduled updates. |
| `UNIGO_GEOIP_UPDATE_HOUR_UTC` | `0` | Hour (0–23 UTC) for the nightly GeoIP refresh. Manual updates are always available in Settings → Maintenance. |
| `UNIGO_GEOIP_UPDATE_URL` | ipverse `master.zip` | Override the GeoIP archive URL (internal mirror/tests). |
| `UNIGO_S3_BUCKET` | unset | S3-compatible bucket for full database snapshots. Backups activate when bucket + access key + secret are set. |
| `UNIGO_S3_REGION` | `us-east-1` | S3 signing region. |
| `UNIGO_S3_ENDPOINT` | AWS S3 endpoint | Custom S3 endpoint (Cloudflare R2, MinIO, Backblaze B2). |
| `UNIGO_S3_ACCESS_KEY_ID` / `UNIGO_S3_SECRET_ACCESS_KEY` | unset (fallback to AWS equivalents) | S3 credentials; keep server-side only. `UNIGO_S3_SESSION_TOKEN` is optional. |
| `UNIGO_S3_PREFIX` | `unigo-backups` | Object key prefix for snapshots (`<prefix>/unigo-YYYYMMDD-HHMMSS-xxxx.db`). |
| `UNIGO_S3_PATH_STYLE` | `1` | Use path-style S3 URLs (`endpoint/bucket/key`); required by most R2/MinIO setups. Set `0` for virtual-hosted style. |
| `UNIGO_BACKUP_AUTO` | `1` | Automate daily snapshots when S3 backup is configured. Manual **Back up now** remains available. |
| `UNIGO_BACKUP_HOUR_UTC` | `1` | Hour (0–23 UTC) for the daily S3 backup. |
| `UNIGO_GOOGLE_SHEETS_BASE` | `https://docs.google.com` | Base URL used for Google Sheets CSV exports. Override only for an egress proxy or tests; the user-supplied sheet URL is still restricted to `docs.google.com/spreadsheets/…`. |
| `UNIGO_AUTO_VERIFY_DOMAINS` | `0` | `1` marks newly added custom domains as verified immediately (skips DNS TXT verification). Useful for private/internal deployments. |
| `UNIGO_DISABLE_SIGNUPS` | `0` | `1` closes public registration once an account exists: sign-up links/CTAs are hidden, `/register` shows a "Signups are disabled" notice, `POST /register` is rejected. **First-run bootstrap:** while the `users` table is empty, `/register` still accepts the first administrator account (atomically - only one can be created). **Invite-bound registration:** a valid pending invite link (`/register?next=/invites/<code>`) still lets the invited person create an account while signups are closed; all other registrations stay blocked. Existing users log in normally. |
| `UNIGO_DISABLE_FRONTEND` | `0` | When `UNIGO_DISABLE_SIGNUPS=1` and an account exists, `1` disables the public marketing frontend: `GET /` redirects anonymous visitors to `/login` and signed-in users to their dashboard. Leave `0` to keep rendering the landing page while signups are closed. |
| `UNIGO_CLICK_DEDUP_SECS` | `0` | Unique-click window in seconds. `0` counts every click; e.g. `3600` counts at most one click per IP+user-agent per link per hour (uses Valkey `SET NX EX` or in-process equivalent). |
| `UNIGO_LINK_CACHE_SECS` | `300` | Link cache TTL for Valkey / in-process cache. Cache entries are invalidated on link create/update/delete/import. |
| `RUST_LOG` | `unigo=info` | Tracing filter (e.g. `unigo=debug`, `unigo=info,tower_http=info`). |

There are **no plan, seat, link, domain, tag, folder or member limits** — every
feature is included for every workspace.

### Docker Compose variables

The Compose files read the common variables above from `.env` plus:

| Variable | Default | Description |
| --- | --- | --- |
| `UNIGO_IMAGE` | `sovichetra/unigo:latest` (prod/dokploy/ha) | Docker image pulled by the production stacks. Override to pin a version tag (e.g. `sovichetra/unigo:0.1.0`) or use your own registry image. |
| `UNIGO_BIND_IP` | `0.0.0.0` | Host interface to publish the app port on (`docker-compose.prod.yml`). Use `127.0.0.1` when only a host-level reverse proxy should reach it. |
| `GEOIP_REF` | pinned commit `6858afa5…` | ipverse/geo-ip-blocks commit or tag downloaded during local image builds (`scripts/build-image.sh` / `publish-image.sh`) to compile the GeoIP index. |
| `TZ` | `UTC` | Container timezone. Dates in the UI are rendered in UTC. |

## Storage: libSQL

UniGo stores everything in a libSQL database (SQLite-compatible engine from
Turso):

- **Local (default)**: `UNIGO_DATABASE_URL` empty → `/data/unigo.db` (or
  `${UNIGO_DATA_DIR}/unigo.db`). WAL mode, `synchronous=NORMAL`, foreign keys
  on, 5 s busy timeout. No external services.
- **Remote**: `UNIGO_DATABASE_URL=http://sqld:8080` or
  `libsql://your-db.turso.io` (+ `UNIGO_DATABASE_AUTH_TOKEN`). All UniGo
  instances share this database; this is the mode for multi-instance HA.
- **Embedded replica**: remote URL + `UNIGO_DATABASE_REPLICA_PATH` (and
  `UNIGO_DATABASE_SYNC_SECS`). Local reads, writes delegated to the remote
  primary, periodic sync. Great for a single instance needing low-latency
  reads; behind a round-robin LB it can serve stale data until sync, so use
  remote mode there instead.

All three modes are handled by the same synchronous database facade in
`src/dbapi.rs` (a dedicated `unigo-db` worker thread owning the libSQL
connection). Schema and forward migrations are applied automatically at
startup. See [architecture.md § Data layer](architecture.md#4-data-layer-libsql)
for details.

## Valkey behaviour

Valkey is used for four things:

1. **Link cache** — JSON link records under `unigo:link:{domain}:{key}`.
2. **Rate limiting** — fixed-window counters under `rl:*` (login, registration,
   link password unlock, invites).
3. **Click deduplication** — `unigo:dedup:*` keys when `UNIGO_CLICK_DEDUP_SECS > 0`.
4. **Click ingestion queue** — redirects `RPUSH` click events to `unigo:clicks`;
   a background task pops batches of up to 500 every 600 ms and inserts them
   into libSQL in a single transaction.

If `UNIGO_VALKEY_URL` is unset, or Valkey becomes unreachable, every operation
falls back to an in-process implementation (memory cache, local counters,
direct database inserts). UniGo logs a warning, reconnects in the background, and
`/health` reports the current backend:

```json
"cache": { "backend": "valkey", "configured": true, "connected": true }
```

```json
"cache": { "backend": "memory", "configured": false, "connected": false }
```

Valkey configuration used by the bundled Compose services:

```
valkey-server --appendonly yes --maxmemory 256mb --maxmemory-policy noeviction
```

`noeviction` ensures queued click events are never dropped; AOF makes the queue
survive restarts.

## GeoIP (ipverse/geo-ip-blocks)

- Country-level IP geolocation comes from
  [ipverse/geo-ip-blocks](https://github.com/ipverse/geo-ip-blocks), pinned in
  the Docker build (`GEOIP_REF`) and compiled by `unigo geoip-build` into a
  compact sorted-range index (`ipverse.bin`, magic `UNIGEO01`).
- The image bakes it into `/usr/share/unigo/geoip/ipverse.bin`; the server
  resolves the dataset in this order: `${UNIGO_DATA_DIR}/geoip/ipverse.bin`
  (persisted runtime updates), `UNIGO_GEOIP_FILE`, then the baked image path.
- **Automatic updates**: when `UNIGO_GEOIP_AUTO_UPDATE=1` (default), UniGo
  downloads the latest ipverse archive every night at
  `UNIGO_GEOIP_UPDATE_HOUR_UTC:00` UTC, compiles it into the data directory and
  reloads the in-memory lookup tables without restarting. Manual updates are
  available from **Settings → General → Maintenance → Update GeoIP now**.
- Build/refresh the index locally:

  ```bash
  cargo build --release --locked
  sh scripts/fetch-geoip.sh                                   # -> ./data/geoip/ipverse.bin
  GEOIP_REF=<ipverse-commit-or-tag> sh scripts/fetch-geoip.sh # refresh upstream data
  # or from an extracted ipverse archive:
  ./target/release/unigo geoip-build <ipverse>/country /path/ipverse.bin
  ```

- At request time, country is looked up from the client IP using the index.
  Only when no block matches (private/loopback IP or missing dataset) does
  UniGo fall back to proxy country headers (`CF-IPCountry`,
  `X-Vercel-IP-Country`, `X-Country-Code`, `X-Geo-Country`).
- Region/city/continent are not part of ipverse blocks; they come from reverse
  proxy headers when present (`X-Vercel-IP-City`, `CF-IPCity`, `CF-Region`,
  `X-Vercel-IP-Continent`, etc.).
- Missing/invalid dataset: logs a clear message; app keeps working with header
  fallback.

## Data directory & volumes

`UNIGO_DATA_DIR` (default `./data`, `/data` in Docker) contains:

| Path | Description |
| --- | --- |
| `unigo.db` | libSQL database (SQLite-compatible WAL mode): users, sessions, workspaces, members, groups, links, clicks, conversions, domains, tokens, webhooks, tags, folders, UTM templates. |
| `unigo.db-wal`, `unigo.db-shm` | Write-ahead log and shared-memory files while the server is running. |
| `replica.db` (optional) | Local embedded replica file when `UNIGO_DATABASE_REPLICA_PATH=/data/replica.db`. |
| `geoip/ipverse.bin` (optional) | Local / runtime-updated GeoIP index (used first on startup). |

### S3 database backups

Set `UNIGO_S3_BUCKET`, `UNIGO_S3_ACCESS_KEY_ID` and
`UNIGO_S3_SECRET_ACCESS_KEY` (plus `UNIGO_S3_ENDPOINT` / `UNIGO_S3_REGION` for
R2/MinIO/B2) to enable built-in full backups. For local and embedded-replica
libSQL modes, UniGo creates a consistent full snapshot with `VACUUM INTO` and
uploads it using AWS Signature Version 4. A daily job runs at
`UNIGO_BACKUP_HOUR_UTC:00` UTC (default 01:00), and managers can trigger
**Settings → General → Maintenance → Back up now** at any time. Last backup
timestamp, key, size and errors are recorded in the `meta` table and shown in
Settings. Remote `UNIGO_DATABASE_URL` (`sqld`/Turso) servers need external
server-side backups; the built-in snapshot button reports a clear message in
that mode.

The Docker image runs as **uid/gid 10001** (`unigo`). Named volumes created by
Compose/Dokploy are initialized with the right ownership automatically. If you
bind-mount a host directory instead, `chown -R 10001:10001` it first. The
container's root filesystem is read-only in production Compose; only `/data`
and `/tmp` are writable.

## Reverse-proxy & geolocation headers

| Header | Purpose |
| --- | --- |
| `Host` (or `X-Forwarded-Host`) | Selects the dashboard vs. custom-domain redirector and builds link URLs when `UNIGO_BASE_URL` is unset. Must be forwarded unchanged by LBs and proxies. |
| `X-Forwarded-Proto: https` | Marks session/flash cookies `Secure` and generates `https://` URLs. |
| `X-Forwarded-For`, `X-Real-IP`, `CF-Connecting-IP` | Real client IP for GeoIP, rate limiting, click dedup and analytics. Your proxy must overwrite client-supplied values. |
| `CF-IPCountry`, `X-Vercel-IP-Country`, `X-Country-Code`, `X-Geo-Country` (+ region/city/continent variants) | Fallback country and optional region/city when the IP isn't in ipverse blocks (or no dataset is loaded). |

Privacy: raw IP addresses are never shown in analytics; they are hashed for
unique-visitor counting, and raw IPs are not stored for visitors from EU
countries.

## Key rule reference

Workspace random-key rules (Settings → General) control keys generated by the
builder randomize button, blank builder/API creation, and imports without a
`key`:

| Rule | Meaning |
| --- | --- |
| empty | Default 7-character unambiguous random key |
| `4-12` | Random length between 4 and 12 (inclusive) |
| `8` | Exactly 8 characters |
| `xxxx-yyyy-zzzz-aaaa` | Four groups of 4 full-random lowercase letter-or-digit characters separated by `-` |
| `xxxx-####` | 4 full-random letter-or-digit characters, `-`, 4 random digits (2–9) |
| `xx##-x##x` | Mixed blocks: 2 full-random, 2 digits, `-`, 1 full-random, 2 digits, 1 full-random |
| `zzzz-zzzz` | Two groups of 4 full-random letter-or-digit characters (`z` is full-random) |

Pattern rules: any ASCII letter (`x`, `y`, `z`, ...) = full-random lowercase
letter-or-digit placeholder, `#` = digit placeholder, digits/`-`/`_` = literal.
Numeric rules 1–64; patterns ≤ 120 chars with at least one placeholder and no
leading literal `_`. See
[architecture.md § Random key rules](architecture.md#64-random-key-rules).

## Bulk import limits

- Sources: pasted CSV, CSV/Excel upload (`.csv`, `.xlsx`, `.xls`, `.xlsb`,
  `.ods`), and Google Sheets links (`docs.google.com/spreadsheets/…` only).
- Columns: `url` (required), `key`, `domain`, `title`, `description`, `tags`
  (comma/semicolon separated), `folder` (existing folder name).
- Limits: 12 MB multipart request, 8 MB file/export, 64 MB expanded workbook,
  5000 rows per batch. Uploads are parsed in memory and discarded.
- Google Sheets must be shared "Anyone with the link (Viewer)" or published to
  the web; the sheet `gid` (tab) is honored.

## Custom domains — DNS & verification

For each custom domain added to a workspace:

1. Point the domain at UniGo/proxy using **one** routing record at the domain
   itself (never both A/AAAA and CNAME at the same name):
   - **Subdomain** (e.g. `go.example.com`): `CNAME go.example.com → links.example.com`
     (the CNAME target shown by UniGo is your dashboard hostname; make sure that
     hostname resolves to your proxy IP).
   - **Apex/root** (e.g. `example.com`): CNAME is not allowed at the zone apex;
     use `A`/`AAAA` to your proxy's public IP, or an `ALIAS`/`ANAME`/flattened
     CNAME if your DNS provider supports it.
2. Add a TXT record `_unigo.go.example.com` with the value shown in the UI
   (`unigo-verify=<token>`). This is a separate name, so it does not conflict
   with the CNAME/A record on `go.example.com`.
3. Click **Verify** in **Domains**. With `UNIGO_AUTO_VERIFY_DOMAINS=1`, newly
   added domains are active immediately.
4. Ensure the reverse proxy / Dokploy / HA load balancer forwards
   `go.example.com` to the UniGo service on port 3000 with TLS and the original
   `Host` header.
5. Use **Edit** on any domain (verified or pending) to change its hostname or
   error redirects. Renaming moves its links to the new hostname, updates the
   workspace primary domain if needed, and requires DNS verification again.
   Links on the old hostname stop resolving.

Links are resolved by `Host` header: requests on a verified custom domain go
straight to the redirector for the workspace that owns the domain; the dashboard
remains on the default domain.

## Backups

- **Local libSQL**: single SQLite-compatible file. Online backup with
  `sqlite3 … ".backup 'out.db'"`, or stop the `unigo` container and copy
  `unigo.db` from the volume. Restore instructions (including the
  `chown 10001:10001` step) are in
  [deployment.md § Backups & restore](deployment.md#5-backups--restore).
- **Remote libSQL / Turso**: `turso db dump <db>` (or provider snapshots); for
  self-hosted `sqld`, back up its data volume.
- Keep `UNIGO_APP_SECRET` stable (or rely on the secret stored in the database)
  so existing sessions remain valid after restoring a backup.

## CLI

```bash
unigo                                         # start the server
unigo reset-password <email> <new-password>   # change a password, sign out that user's sessions
unigo geoip-build <country-dir> <out-file>    # compile ipverse country/* files into ipverse.bin
unigo --version                               # print version
```

`reset-password` uses the same configured storage as the server (local file or
remote libSQL via `UNIGO_DATABASE_URL`). Inside Docker:

```bash
docker compose -f docker-compose.prod.yml exec unigo unigo --version
docker compose -f docker-compose.prod.yml exec unigo \
  unigo reset-password ada@example.com "a-strong-new-password"
```

For a non-Docker install, point `UNIGO_DATA_DIR` / `UNIGO_DATABASE_URL` at the
same database the service uses.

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

`GET /health` returns `200` with `"status":"ok"` when the database check
succeeds, or `503` with `"status":"degraded"` otherwise:

```json
{
  "status": "ok",
  "service": "unigo",
  "version": "0.1.0",
  "database": "ok",
  "databaseEngine": "libsql",
  "databaseMode": "local",
  "cache": { "backend": "valkey", "configured": true, "connected": true },
  "uptimeSeconds": 123
}
```

`databaseMode` is `local`, `remote` or `replica`. Valkey connectivity is
reported in `cache.connected`; an unreachable Valkey does **not** make the app
unhealthy because the in-process fallback keeps everything working. Monitor
`/health` externally and alert if the HTTP status is not 200. Load balancers
(see `deploy/ha/Caddyfile`) use `/health` for active health checks.
