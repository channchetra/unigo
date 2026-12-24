# UniGo — Short links, supercharged

**UniGo** is a modern, free and self-hosted link attribution platform: branded short links, real-time click analytics, QR codes, geo/device targeting, link controls (password, expiry, click limits), conversion tracking, a REST API and signed webhooks — with **multi-workspace access by user, group and domain**.

> **Free forever, no vendor lock-in.** Every feature is included for every workspace: no pricing tiers, no plan limits, no seat caps and no paid add-ons. Your data lives in libSQL (SQLite-compatible) on your own server and can be exported at any time.

The UX/UI is modelled on [Dub](https://github.com/dubinc/dub) (`dub.link`), while the redirector, password-gated links, expiry rules and rate limiting draw from [Cut](https://github.com/MendyLanda/cut). Unlike both, UniGo runs as **one lightweight Rust binary** with **no external services required**:

- **Rust + Axum** backend, server-rendered with **MiniJinja** templates
- **HTMX** for interactivity (search/filter, modals, CRUD flows, live updates) — no Node.js build step
- **libSQL** ([Turso](https://github.com/tursodatabase/libsql)) for storage — embedded local file by default, or remote `sqld`/Turso for HA, plus optional embedded replicas
- **Valkey** instead of Redis for caching, rate limiting, click dedup and the click ingestion queue — optional, with a transparent in-process fallback
- **Country GeoIP from [ipverse/geo-ip-blocks](https://github.com/ipverse/geo-ip-blocks)** - compiled into a compact in-memory index at build time and refreshed automatically every midnight UTC (or manually from Settings → Maintenance); no MaxMind account or external lookup service
- Hand-built CSS design system inspired by Dub (Inter + Satoshi, light & dark mode, responsive)
- **Production-ready, built locally & published to Docker Hub**: hardened `docker-compose.prod.yml`, Dokploy stack, and HA reference stack (Caddy + 2× UniGo + `sqld` + Valkey) pull the published `sovichetra/unigo:latest` image; local build/publish scripts push updates — no GitHub CI required.

## Documentation

| Guide | Contents |
| --- | --- |
| [Architecture](docs/architecture.md) | Full system design: components, libSQL storage modes, request flows, HA topology & failover, security model, performance, schema, test matrix, limits |
| [Production deployment](docs/deployment.md) | Docker Compose production stack (published Docker Hub image), reverse proxy/TLS (Caddy, Nginx), **Dokploy**, **HA deployment**, **non-Docker binary + systemd**, backups/restore, upgrades, troubleshooting |
| [Configuration & operations](docs/configuration.md) | Every environment variable, libSQL modes, Valkey behaviour, GeoIP, key rules, import limits, backups, CLI, webhooks, health checks |
| [Workspaces, groups & domains](docs/workspaces-groups-domains.md) | Multi-workspace model, roles & permission matrix, invites, user groups and access reconciliation, custom domains and Host routing |
| [Dokploy deployment files](deploy/dokploy/README.md) | Compose stack pulling the published image, environment, domains, custom domains and troubleshooting |
| [HA reference stack](deploy/ha/README.md) | Caddy load balancer + 2× UniGo + shared `sqld` + Valkey, failover check and production notes |
| [Speed benchmarks](docs/benchmarks.md) | Measured redirect latency & throughput vs public shorteners, UniGo load-test tables, Dub Vercel-checkpoint caveat, scripts in `benchmarks/` |

---

## Features

### Short links
- Create links on the default domain or any custom domain with custom backhalves (multi-segment keys like `docs/start` are supported) or generated keys following a configurable **random key rule**
- **Random key rules** (Settings → General): length range like `4-12`, fixed length like `8`, or patterns like `xxxx-yyyy-zzzz-aaaa`, `zzzz-zzzz`, `xxxx-####` or mixed blocks like `xx##-x##x` (every letter, e.g. `x` or `z`, is full-random letter-or-digit; `#` is a random digit 2–9) — applied to the builder shuffle button, blank builder/API creation, and imports without keys
- Rich link builder modal: destination autofill (title/description/OG image fetched from the page), tags, folders, comments, link preview & live QR preview
- **Splash screen designer** per workspace (Settings → General → Splash screen): enable globally, custom title/subtitle/button, countdown, background/accent colors, logos, background image and live preview; each link can inherit, force-on or force-off its splash screen
- **QR code designer**: gradient/foreground/background colors, transparent background, square/rounded/dotted modules, square/rounded/circle finder styles, custom finder color, error-correction level, quiet-zone margin and SVG/PNG downloads in 256–2048 px sizes
- **UTM parameters** with reusable templates, plus **`ref`**
- **Geo targeting** (country → destination) and **device targeting** (iOS / Android)
- **Social previews** (custom OG title/description/image/video) and a bot **proxy page**, plus optional **iframe cloaking**
- **Password protection** (Argon2 hashed, rate-limited unlock attempts, cookie-based unlock)
- **Expiration** (UTC date, optional expired redirect URL) and **exact click limits** enforced atomically in libSQL
- Archive / restore, duplicate, delete, CSV export
- **Batch import** from pasted CSV, **CSV/Excel upload** (`.csv`, `.xlsx`, `.xls`, `.xlsb`, `.ods`) or a **Google Sheets link** (shared "Anyone with the link" or published to web); up to 5000 rows / 8 MB per batch, zip-bomb guarded, SSRF-safe allowlist
- Search, filter (domain, tag, folder, archived) and sort with HTMX-powered live updates
- Compact 2-line link list (title or short link key, with destination target below) with inline copy, open, QR preview/download actions and a 14-day click sparkline

### Analytics
- Country/region/city/device/browser data with country resolved from client IPs via ipverse blocks
- Dashboard with **clicks over time** (canvas-free SVG area chart drawn by ~150 lines of vanilla JS), delta vs previous period, unique visitors, QR scans, conversions & revenue
- Ten breakdown cards: Top Links, Destinations, Referrers, Countries, Regions, Cities, Devices, Browsers, OS, Trigger (link vs QR)
- Filters: link, domain, tag, folder, country, city, region, device, browser, OS, referrer, trigger, custom date range, plus presets (24h, 7d, 30d, 90d, 1y, all)
- **Events** table with every click/QR scan (location, device, browser/OS, referrer, time) and filters + pagination
- **Customers** page with attributed leads, sales, revenue and customer info
- Per-link analytics page (`/{workspace}/links/{domain}/{key}`)
- CSV exports for both analytics timeseries and events

### Link delivery (redirector)
- `GET /{key}` (default domain) or any host on a custom domain → `302` with `Location`
- Merges link UTM parameters and incoming query params (incoming wins), passes everything through except internal params
- Appends `unigo_id=<click_id>` for attribution (or `client_reference_id=unigo_id_…` when `unigo_client_reference_id=1`), unless `unigo-no-track` header/param is present
- Bot detection (user agents, HEAD requests, `?bot`) — bots are redirected but not counted; bots can receive the custom OG proxy page
- `?qr=1` marks scans as QR triggers (QR codes generated by UniGo include it)
- EU-friendly: raw IPs are not stored for EU countries; only a hashed identity is kept
- Click handling pipeline: atomic counter update in libSQL → rich click event pushed to a **Valkey list** → background flusher batch-inserts into libSQL (falls back to direct insert when Valkey is unavailable)
- **Country geolocation from ipverse/geo-ip-blocks** (compiled binary index, in-memory binary search); proxy country headers are only a fallback when an IP isn't covered. Refreshes automatically every midnight UTC (hour configurable) and can be updated manually from Settings → Maintenance
- Optional unique-click window (`UNIGO_CLICK_DEDUP_SECS`) using Valkey `SET NX EX`, mirroring Dub's IP+UA dedup

### Domains
- Default domain provided by the deployment (`UNIGO_DEFAULT_DOMAIN`)
- Add, edit and rename custom domains (renaming moves links and requires verification again) with DNS instructions (CNAME/A + TXT `_unigo.<domain>` verification via real DNS lookups with hickory-resolver), per-domain error redirects and primary-domain selection
- Set primary domain, configure custom 404 and expired redirect URLs, remove domains (blocked while links exist)
- Each workspace owns its own custom domains (a domain belongs to exactly one workspace); all custom-domain traffic is routed by the `Host` header to that workspace's redirector while the dashboard stays on the default host

### Multi-workspace by user, group & domain
- **User**: every user can own and belong to unlimited workspaces, with a workspace switcher, create-workspace modal, default workspace and per-user account settings
- **Group**: create groups under **Account → Groups**, add existing UniGo users by email, then grant a group access to one or many workspaces with a role. Adding someone to the group grants access to every granted workspace; removing them (or revoking/deleting the group) revokes group-only access automatically, without touching direct members
- **Domain**: each workspace connects its own custom domains and routes traffic to the owning workspace via `Host`
- **Members & roles** (owner / admin / member) with shareable invite links (7-day expiry, no email service needed), role changes, removal, and clear group-derived badges
- **Free edition**: no plans, pricing, billing or usage limits — the sidebar shows a simple usage overview and every workspace has all features

### Library & developer tools
- **Tags** with 11 colours, **Folders**, **UTM Templates** (unlimited)
- **REST API** + **random-key endpoint** (`/links/random-key`) that generates unique keys from the workspace rule; a complete **API Reference** is built into the dashboard under Settings → API Reference (all endpoints, scopes, fields, response shapes and copy-ready examples)
- **API Keys** with scopes (`links.read`, `links.write`, `domains.read`, `domains.write`, `analytics.read`), expiry and SHA-256 hashed storage
- **Webhooks** for `link.created`, `link.updated`, `link.deleted`, `link.clicked`, `lead.created`, `sale.created` with HMAC-SHA256 signatures (`X-Unigo-Signature: sha256=…`), delivery logs and auto-disable after repeated failures
- **Full database backups to S3-compatible storage** (AWS S3, Cloudflare R2, MinIO, Backblaze B2): consistent snapshots for local/embedded-replica libSQL, SigV4 upload, daily schedule and manual **Back up now** in Settings → Maintenance
- Account settings: profile, password change (signs out other sessions), groups, workspaces, theme

### Conversion tracking
- Toggle **Conversion tracking** per link to append the click ID
- `GET/POST /api/track/lead` and `/api/track/sale` (CORS-enabled) attribute conversions to the originating link, update counters, emit webhooks and show them on the Customers page and in analytics
- Example:
  ```bash
  curl -X POST "https://unigo.example.com/api/track/lead?click_id=YOUR_CLICK_ID"
  curl -X POST https://unigo.example.com/api/track/sale \
    -H "Content-Type: application/json" \
    -d '{"click_id":"YOUR_CLICK_ID","amount":4900,"currency":"USD","customer_email":"buyer@example.com"}'
  ```

### REST API (v1)

Full documentation is also available inside the dashboard at **Settings → API Reference** (`/{workspace}/settings/api`), including authentication, scopes, every request field, response shapes and copy-ready examples.
Bearer token authentication (`Authorization: Bearer unigo_…`), scoped per key:

| Method | Endpoint | Scope | Description |
| --- | --- | --- | --- |
| GET | `/api/v1/links` | `links.read` | List links (`search`, `page`, `perPage`, `domain`, `archived`, `sort`); `X-Total-Count` header |
| POST | `/api/v1/links` | `links.write` | Create a link |
| GET | `/api/v1/links/{id}` | `links.read` | Retrieve a link |
| PATCH | `/api/v1/links/{id}` | `links.write` | Partially update a link |
| DELETE | `/api/v1/links/{id}` | `links.write` | Delete a link |
| GET | `/api/v1/folders` | `links.read` | List workspace folders (`id`, `name`, description, `linkCount`) |
| GET | `/api/v1/domains` | `domains.read` | List custom domains |
| POST | `/api/v1/domains` | `domains.write` | Add a custom domain (returns DNS records) |
| GET | `/api/v1/analytics` | `analytics.read` | Clicks, unique visitors, QR scans, conversions, timeseries & breakdowns |

**What the REST API covers:** `/api/v1/links` supports list/filter/get/create/update/delete with every link-builder field (`url`, `domain`, `key`, `title`, `description`, `image`, `video`, `expiredUrl`, `ios`, `android`, `geo`, UTM fields, `ref`, `comments`, `folderId` or `folder` by name, `tags` by name, `proxy`, `rewrite`, `trackConversion`, `doIndex`, `maxClicks`, `expiresAt`, `password`; `null` clears optional values). The API key selects the workspace — `/api/v1/*` has no workspace parameter; create one API key per workspace in **Settings → API Keys**. When `key` is omitted/empty on create, a unique key is generated following the workspace's **Random link key rule** (Settings → General), or a per-request `keyRule` override (same syntax: `4-12`, `8`, `xxxx-####`). `/api/v1/folders` lists folders for `folderId`/`folder` assignment; `/api/v1/domains` lists/adds domains; `/api/v1/analytics` returns aggregated analytics.

**Not exposed via REST v1 (dashboard only for now):** domain verification, editing/renaming, setting primary and deleting domains; link archive/restore and duplicate; folder creation/edit/delete and tag/UTM template management; bulk CSV/Excel/Google Sheets import and CSV exports; event/customer row lists; webhooks, API-key creation/revocation, members/invites/groups, workspaces and account settings. Those stay session-protected on purpose (workspace API keys are scoped for link/domain/analytics automation).

```bash
curl -X POST https://unigo.example.com/api/v1/links \
  -H "Authorization: Bearer unigo_…" \
  -H "Content-Type: application/json" \
  -d '{
    "url": "https://example.com/spring-sale",
    "key": "spring",
    "title": "Spring sale",
    "tags": ["campaign"],
    "trackConversion": true,
    "utm_source": "newsletter",
    "geo": { "DE": "https://example.com/de" },
    "ios": "https://apps.apple.com/app"
  }'
```

Workspace, folder and generated key:
```bash
# API key chooses the workspace; omit key to generate one (workspace rule, or keyRule override).
# `folder` resolves an existing folder by name in this workspace (or use folderId).
curl -X POST https://unigo.example.com/api/v1/links \
  -H "Authorization: Bearer unigo_." \
  -H "Content-Type: application/json" \
  -d '{ "url": "https://example.com/campaign", "folder": "Campaigns", "keyRule": "xx-####" }'
```

Additional public endpoints:
- `GET /api/qr/{link_id}` - SVG/PNG QR code designer (`color`, `color2` gradient, `bg` or `bg=transparent`, `shape`, `eye`, `eyeColor`, `ecc`, `margin`, `size`, `format`, `download`). Link the QR modal to your own colours and styles.
- `GET /api/metatags?url=…` — metadata fetcher used by the link builder (session required)
- `GET /health` — JSON health/status (database + cache backend)

---

## Quick start

### Run locally

```bash
cargo run --release
# open http://localhost:3000 and create the first account
```

Data is stored in `./data/unigo.db` (embedded libSQL). No Valkey and no external database are needed to get started. To include the ipverse GeoIP dataset locally, run `sh scripts/fetch-geoip.sh` after building (it writes `./data/geoip/ipverse.bin`, loaded automatically).

### With Valkey

```bash
# any Valkey/Redis-compatible server, e.g.
docker run -d --name valkey -p 6379:6379 valkey/valkey:8-alpine

UNIGO_VALKEY_URL=valkey://127.0.0.1:6379 cargo run --release
```

The variable `UNIGO_VALKEY_URL` (or `VALKEY_URL`) accepts the `valkey://`, `valkeys://`, `redis://` and `rediss://` URL schemes. If Valkey is unreachable, UniGo logs a warning and falls back to in-process equivalents automatically (and reconnects in the background).

### Docker Compose (recommended: app + Valkey)

```bash
cp .env.example .env    # set UNIGO_DEFAULT_DOMAIN / UNIGO_BASE_URL for production
docker compose up -d --build
```

Everything runs with Compose: `unigo` (the app, serving `:3000`) and `valkey` on the private Compose network. The libSQL database lives in the `unigo-data` volume (owned by the non-root `unigo` user) and Valkey persistence in `valkey-data`; the ipverse GeoIP index is baked into the image. Both services have health checks and `restart: unless-stopped`. To run without Valkey, remove the `UNIGO_VALKEY_URL` and `valkey` service from the compose file. Useful commands: `docker compose ps`, `docker compose logs -f unigo`, `docker compose up -d --build`, `docker compose down` (add `-v` to wipe data).

### Production deployment (Docker & Dokploy)

- **Docker (production, published image)**: `docker-compose.prod.yml` pulls `sovichetra/unigo:latest` from Docker Hub (set `UNIGO_IMAGE` to pin a version tag such as `sovichetra/unigo:0.1.0` or use your own registry); the image bakes the pinned ipverse GeoIP index and runs it read-only as non-root with dropped capabilities, log rotation, health checks and a private memory-capped Valkey:

  ```bash
  cp .env.example .env    # set UNIGO_DEFAULT_DOMAIN, UNIGO_BASE_URL, UNIGO_APP_SECRET
  docker compose -f docker-compose.prod.yml pull
  docker compose -f docker-compose.prod.yml up -d
  ```

- **Dokploy**: `deploy/dokploy/` is a Compose stack that pulls `sovichetra/unigo:latest` from Docker Hub (no server-side build or CI needed). See [deploy/dokploy/README.md](deploy/dokploy/README.md) or the [production guide](docs/deployment.md#3-dokploy-deployment).
- **High availability**: `deploy/ha/` runs Caddy (round-robin + active health checks + retries) in front of 2 stateless UniGo instances using the published image and sharing a remote libSQL server (`sqld`, or point at Turso Cloud) and Valkey. See [deploy/ha/README.md](deploy/ha/README.md) and [docs/architecture.md § HA](docs/architecture.md#7-high-availability-ha-architecture).
- **Without Docker (binary + systemd)**: run the single binary as a hardened systemd service (`deploy/systemd/unigo.service` + `unigo.env.example`) behind Caddy/Nginx for TLS — no Docker, Node.js or external database needed. See [docs/deployment.md § 7](docs/deployment.md#7-non-docker-deployment-binary--systemd).
- **Local build & publish helpers**: `scripts/build-image.sh` (build `unigo:prod`), `scripts/publish-image.sh` (optional multi-arch build + push to your own registry from your machine), `scripts/fetch-geoip.sh` (compile ipverse blocks; `GEOIP_REF=<commit>` to refresh; publish with `IMAGE=sovichetra/unigo:latest scripts/publish-image.sh`).

All images are built locally and pushed from a developer machine — there is no GitHub Actions workflow. Full production instructions — reverse proxy/TLS (Caddy & Nginx), backups, upgrades, hardening checklist and troubleshooting — are in [docs/deployment.md](docs/deployment.md).

### Single binary

`cargo build --release` produces `target/release/unigo` with all templates, CSS, JS, fonts and icons embedded. Copy it to any Linux/macOS/Windows host with a writable data directory (and optionally a compiled `ipverse.bin` GeoIP index). For a production Linux server without Docker, follow the step-by-step [non-Docker deployment guide](docs/deployment.md#7-non-docker-deployment-binary--systemd) and use the ready-made unit/env template in `deploy/systemd/`.

---

## Configuration

| Variable | Default | Description |
| --- | --- | --- |
| `PORT` | `3000` | HTTP port |
| `BIND_ADDR` | `0.0.0.0` | Bind address |
| `UNIGO_DATA_DIR` | `./data` | Directory for the default libSQL file (`unigo.db`) and optional local GeoIP index |
| `UNIGO_DEFAULT_DOMAIN` | `localhost:3000` | Default short domain (`host[:port]`) |
| `UNIGO_BASE_URL` | derived from request | Public dashboard base URL (e.g. `https://links.example.com`) |
| `UNIGO_DATABASE_URL` | empty (local file) | libSQL target: empty/file = embedded `/data/unigo.db`; `http(s)://` or `libsql://` = remote `sqld`/Turso for HA |
| `UNIGO_DATABASE_AUTH_TOKEN` | empty | Auth token for remote libSQL / Turso |
| `UNIGO_DATABASE_REPLICA_PATH` | unset | Optional embedded replica path when using a remote URL (single-instance local reads; not for round-robin HA) |
| `UNIGO_DATABASE_SYNC_SECS` | `30` | Embedded replica sync interval in seconds |
| `UNIGO_VALKEY_URL` | unset | Valkey/Redis URL; enables caching, rate-limit sharing, click queue & dedup |
| `UNIGO_APP_SECRET` | generated & stored in DB | Secret for signing cookies/identity hashes (same value on all HA instances) |
| `UNIGO_GEOIP_FILE` | image path | Compiled ipverse GeoIP block index (`/usr/share/unigo/geoip/ipverse.bin` in Docker) |
| `UNIGO_GEOIP_AUTO_UPDATE` | `1` | Nightly ipverse GeoIP refresh (live reload; stored in `<data>/geoip/ipverse.bin`); manual update in Settings → Maintenance |
| `UNIGO_GEOIP_UPDATE_HOUR_UTC` | `0` | Hour (0–23 UTC) for the nightly GeoIP refresh |
| `UNIGO_S3_BUCKET` | unset | Enable full database backups to S3-compatible storage (with access key/secret) |
| `UNIGO_S3_REGION` / `UNIGO_S3_ENDPOINT` | `us-east-1` / AWS | S3 region and optional custom endpoint (R2/MinIO/B2) |
| `UNIGO_S3_ACCESS_KEY_ID` / `UNIGO_S3_SECRET_ACCESS_KEY` | unset | S3 credentials (fallback to AWS env names); optional `UNIGO_S3_SESSION_TOKEN` |
| `UNIGO_S3_PREFIX` / `UNIGO_S3_PATH_STYLE` | `unigo-backups` / `1` | Object prefix and path-style addressing toggle |
| `UNIGO_BACKUP_AUTO` / `UNIGO_BACKUP_HOUR_UTC` | `1` / `1` | Daily automatic S3 backup switch and UTC hour |
| `UNIGO_GOOGLE_SHEETS_BASE` | `https://docs.google.com` | Override only for a Sheets egress proxy/tests; sheet URLs stay restricted to `docs.google.com` |
| `UNIGO_AUTO_VERIFY_DOMAINS` | `0` | Skip DNS TXT verification for added domains |
| `UNIGO_DISABLE_SIGNUPS` | `0` | Close public registration: hides sign-up UI/links, blocks `POST /register`. First-run bootstrap: an empty instance still allows creating the first admin. Pending invite links still allow invited users to register; existing users log in normally |
| `UNIGO_DISABLE_FRONTEND` | `0` | When signups are closed, `1` redirects `/` to `/login` (or dashboard when signed in) instead of showing the marketing site |
| `UNIGO_CLICK_DEDUP_SECS` | `0` | Unique-click window in seconds (0 = count every click) |
| `UNIGO_LINK_CACHE_SECS` | `300` | Link cache TTL (Valkey / in-process) |
| `RUST_LOG` | `unigo=info` | Tracing filter |

**Geolocation**: country comes from the client IP using the bundled ipverse/geo-ip-blocks index (built from the pinned commit at image build time; override `GEOIP_REF` or point `UNIGO_GEOIP_FILE` at a compiled `ipverse.bin`). Only IPs not covered by any block fall back to proxy country headers (`CF-IPCountry`, `X-Vercel-IP-Country`, `X-Country-Code`, `X-Geo-Country`). Region/city/continent come from proxy headers when present (`X-Vercel-IP-City`, `CF-IPCity`, `CF-Region`, …). Your proxy must overwrite `X-Forwarded-For`/`CF-Connecting-IP` with the real client IP. See [docs/configuration.md](docs/configuration.md#geoip-ipversego-ip-blocks).

### Reverse proxy notes

- Forward `Host` / `X-Forwarded-Host` and `X-Forwarded-Proto: https` so cookies get the `Secure` flag, generated short URLs use `https`, and custom domains resolve. Overwrite `X-Forwarded-For` with the real client IP for GeoIP and rate limits.
- Point custom domains at the same UniGo instance/load balancer (CNAME/A record). UniGo decides between dashboard and redirector by checking whether the `Host` matches a workspace's custom domain.

---

## Custom domains

1. **Domains → Add domain** (or `POST /api/v1/domains`), enter e.g. `go.example.com`.
2. Create **one** routing record for the domain itself (never both A/AAAA and CNAME at the same name): a `CNAME` for `go.example.com` → your dashboard host (e.g. `links.example.com`), or an `A`/`AAAA` (or `ALIAS`/flattened CNAME) to your proxy IP for apex/root domains, where CNAME is not allowed.
3. Create a `TXT` record at `_unigo.go.example.com` with value `unigo-verify=<token>`. This separate name does not conflict with the CNAME/A record on `go.example.com`.
4. Click **Verify** (real DNS lookup). For local testing set `UNIGO_AUTO_VERIFY_DOMAINS=1`.
5. Optionally set it as the workspace's primary domain and configure custom not-found/expired redirects.

Once DNS points at UniGo, any path on that host is treated as a short link key (except `/assets/*` and favicons). Missing links show a branded UniGo 404 or redirect to your configured URL.

---

## Conversion tracking

1. Enable **Conversion tracking** on a link (builder toggle or API `"trackConversion": true`).
2. Clicks redirect with `?unigo_id=<click_id>` appended to the destination URL.
3. Your app/checkout reports conversions:
   - `GET|POST /api/track/lead?click_id=…` (optional `customer_name`, `customer_email`, `customer_id`)
   - `GET|POST /api/track/sale` with JSON (or form/query): `click_id`, `amount` (in cents), `currency`, customer fields.
4. UniGo attributes the event to the original click/link, increments link counters, triggers `lead.created` / `sale.created` webhooks, and shows it on **Customers** and in analytics.

Both endpoints return permissive CORS headers so they can be called from browser pixels as well.

---

## Webhooks

Create webhooks under **Settings → Webhooks** (admins/owners). Requests are `POST`ed JSON:

```json
{
  "id": "whd_…",
  "event": "link.created",
  "createdAt": 1797589000000,
  "data": { "…": "event specific payload" }
}
```

Headers: `X-Unigo-Event`, `X-Unigo-Delivery`, `X-Unigo-Signature: sha256=<hex hmac-sha256(secret, raw body)>`, `User-Agent: UniGo-Webhooks/1.0`.

Verify in Node.js:

```js
const crypto = require("crypto");
const expected = "sha256=" + crypto.createHmac("sha256", secret).update(rawBody).digest("hex");
const valid = crypto.timingSafeEqual(Buffer.from(expected), Buffer.from(req.headers["x-unigo-signature"]));
```

Deliveries time out after 8s; the last deliveries (status, duration, error) are shown in the UI. A webhook is disabled automatically after 15 consecutive failures and re-enabled when edited. Use **Send test** to fire a `test` event. Cron/webhook fans-out are fire-and-forget so redirects never wait on receivers.

---

## Architecture

```
src/
  main.rs          CLI entry (serve / reset-password / --version), startup
  config.rs        Environment configuration
  dbapi.rs         Synchronous SQL facade over the async libSQL SDK (worker thread, tx, values/rows)
  db.rs            libSQL open/init, schema + migrations, usage queries, meta helpers
  geoip.rs         ipverse/geo-ip-blocks parser, binary index builder/loader, country lookup
  models.rs        Domain structs shared by handlers, templates & API
  auth.rs          Argon2 passwords, sessions, cookies, flash messages
  kv.rs            Valkey client + in-process fallback + reconnect loop
  ratelimit.rs     Layered fixed-window limits (login, register, unlock, invites)
  geo.rs           IP extraction, UA parsing (woothee + overrides), bot detection, GeoIP merge
  util.rs          IDs, key rules, hashing, URL/key validation, date/number formatting
  templates.rs     MiniJinja environment, filters, embedded static assets
  countries.rs     ISO-3166 alpha-2 → name table
  services/
    click.rs       Click events, Valkey queue flusher, conversion recording
    importer.rs    CSV / Excel (.xlsx/.xls/.xlsb/.ods) / Google Sheets import + zip-bomb guard
    webhooks.rs    Signed webhook delivery + logs + test event
    qr.rs          SVG/PNG QR rendering
    metatags.rs    HTML metadata extraction for the link builder
    dns.rs         TXT verification via hickory-resolver
  web/
    mod.rs         Router, AppState, embedded asset/health handlers
    common.rs      Extractors, rendering helpers, workspace permissions
    public.rs      Landing page, login/register, invites
    links.rs       Links list/builder CRUD, CSV import/export, cache helpers
    redirect.rs    Custom-domain middleware, redirector, password/proxy/cloak pages
    analytics.rs   Analytics, events, customers, link detail, CSV exports
    domains.rs     Domains CRUD & verification
    taxonomy.rs    Tags, folders, UTM templates
    members.rs     Members & invite links
    groups.rs      User groups, workspace group grants & access reconciliation
    settings.rs    Workspace settings, API keys, webhooks
    account.rs     Account profile & password
    workspaces.rs  Workspace creation & switcher modal
    api.rs         REST API v1, QR, metatags, conversion tracking endpoints
templates/         MiniJinja templates (layouts, pages, modals, partials, icons)
static/            CSS design system, app.js, htmx.min.js, embedded fonts, favicon
scripts/           fetch-geoip.sh, build-image.sh, publish-image.sh (local build & publish)
deploy/dokploy/    Dokploy stack pulling the published image
deploy/systemd/    Hardened systemd unit + env example for non-Docker servers
deploy/ha/         HA reference stack (Caddy LB + 2× UniGo + sqld + Valkey)
docs/              Architecture, deployment, configuration, workspace/group/domain guides
```

### Request lifecycle highlights

- **Custom-domain middleware** checks `Host` against the `domains` table before routing; custom-domain requests go straight to the redirector for the owning workspace, dashboard requests continue to the Axum router.
- **Workspace membership** is resolved through `workspace_members` (direct memberships and memberships granted through a user group keep their provenance in `via_group_id`). Group changes are reconciled in a single libSQL transaction so adding/removing group members grants or revokes workspace access across every workspace the group is granted, while direct roles stay untouched.
- **Redirector** (`web/redirect.rs`) is a single unified handler: cache lookup → expiry/limit checks → password gate → bot/proxy handling → optional dedup → atomic click consume → target selection (iOS/Android/geo) → UTM & query merge → click event enqueue → `302` (or cloaked iframe/proxy page).
- **Click pipeline**: Valkey `RPUSH unigo:clicks` on redirect; a background task `LPOP`s batches of 500 every 600ms and inserts them into `clicks` in one libSQL transaction. Without Valkey, events are inserted directly.
- **Cache**: links are cached as JSON under `unigo:link:{domain}:{key}` and invalidated on create/update/delete. Workspace rate limits use `rl:*` keys; dedup uses `unigo:dedup:*`.

### What was learned from Dub & Cut

From **Dub** (design & platform scope):
- Theme tokens (bg/border/content scales, light & dark), Inter + Satoshi typography, two-column sidebar shell (icon rail + rounded panel), link cards with favicons, tags and click sparklines, large link-builder modal with preview/QR column, analytics cards with coloured bar lists and chart-first layout, `noindex` defaults, click ID attribution, query param passthrough, `unigo-no-track`, bot proxy pages, UTM builder, API keys + webhooks, conversion tracking, workspace/member model and a workspace usage card (UniGo drops Dub's paid plans — everything is free).

From **Cut** (redirector discipline):
- Minimal dependency-minded self-hosting, password-gated links with per-IP/link layered fixed-window rate limits (same tier shape: minute/hour/day), expiry + exact click caps, owner-friendly admin patterns, clean status pages for expired/limited/missing links, honest not-found pages.

UniGo re-implements these ideas in Rust with HTMX, libSQL (embedded or remote for HA) and optional Valkey, keeping the footprint minimal — no third-party analytics, auth, mail, billing or CI services. See [docs/architecture.md](docs/architecture.md) for the full design, including the HA topology and failover behaviour.

---

## Development

```bash
cargo check          # fast type-check
cargo test           # 21 unit tests (URL/key rules, redirect merging, targeting, metatags, KV fallback, importer, GeoIP, QR designer, S3 signing)
cargo build --release
RUST_LOG=unigo=debug cargo run
```

### End-to-end tests

With the Docker Compose stack running:

```bash
node tests/e2e.mjs
```

The suite has **92 checks** covering registration/login/sessions, API keys & scopes, REST CRUD, redirector behaviour (UTM/query merging, attribution, no-track, bots, geo/device targeting, cloaking, OG proxy), password/expiry/click-limit controls, Valkey click pipeline, analytics/events/conversions, **GeoIP from ipverse blocks** (including overriding proxy country headers and fallback), QR codes, metadata fetching, custom domains via Host routing, tags/folders/UTM templates, builder form flows, **random key rules** (range/pattern across builder, random-key API, API creation and import), CSV export/import, **CSV file upload, `.xlsx` upload and Google Sheets import** (allowlist validation + mock server flow), the free edition (no pricing/billing routes, no tag limits), members/invites/roles, **groups & multi-workspace access**, workspaces, signed webhooks (HMAC), account settings, password change and logout.

A separate suite, `tests/signups-disabled.mjs`, verifies first-admin bootstrap (registering the first admin with `UNIGO_DISABLE_SIGNUPS=1` on an empty database), that public signup closes right after, and that pending workspace invites still allow invite-only registration. See [docs/deployment.md](docs/deployment.md#lock-down-registration-and-first-admin-bootstrap).

The main suite runs against all storage modes — local libSQL, remote `sqld`, embedded replica and the 2-instance HA stack — using unique suffixes per run. Environment options: `E2E_DB_MODE=local|remote|replica`; `E2E_PROXY_SANITIZES_XFF=1` when behind the HA Caddy proxy; `E2E_SHEETS_MOCK=1` (with the app started with `UNIGO_GOOGLE_SHEETS_BASE=http://host.docker.internal:18999`) to exercise the full Google Sheets flow against a local mock server; `WEBHOOK_BIND=0.0.0.0` on Linux hosts where containers reach the host through the Docker bridge.

Requirements: Rust 1.85+ (edition 2024; built with 1.99). No Node.js toolchain is required.

### CLI

```bash
unigo                                            # start server (reads env vars)
unigo reset-password <email> <new-password>      # change a password & sign out sessions (uses configured libSQL)
unigo geoip-build <country-dir> <out-file>       # compile ipverse country/* files into ipverse.bin
unigo --version
```

### Reset a forgotten password

```bash
UNIGO_DATA_DIR=./data ./target/release/unigo reset-password ada@example.com "a-new-password"
```

---

## Security notes

- Passwords: Argon2id (user & link passwords), never stored in plaintext.
- Sessions: 32-byte random tokens, only SHA-256 hashes stored in libSQL; `HttpOnly`, `SameSite=Lax`, `Secure` when HTTPS is detected.
- CSRF: state-changing dashboard/API-token forms rely on `SameSite=Lax` cookies; the JSON API uses bearer tokens.
- Workspace isolation: every workspace-scoped handler checks membership (`require_ws`) and manager/owner permissions; group grants are validated so managers can only grant groups they own, only owners can grant admin roles, and only the workspace owner or the group owner can revoke a grant.
- Deployment hardening: production Compose/Dokploy/HA stacks run the app read-only as uid `10001` with all capabilities dropped, `no-new-privileges`, health checks, log rotation; Valkey and `sqld` stay on private networks. The image bakes the pinned ipverse GeoIP dataset (no runtime download).
- Import security: Google Sheets imports are restricted to `docs.google.com/spreadsheets/…` paths (CSV-only fetch, SSRF-safe), uploads are size/row limited and parsed in memory, and zipped workbooks are checked for zip-bomb expansion before parsing.
- HA security: all instances share one `UNIGO_APP_SECRET`; the LB must overwrite `X-Forwarded-For` (the reference Caddy config does) so GeoIP/rate limits can't be spoofed.
- Rate limits: login (10/min, 30/hour, 120/day per IP), registration (5/min, 20/hour, 60/day), link unlock (10/min, 30/hour, 100/day per IP+link), invites (20/min, 100/hour) — enforced with Valkey counters (shared across instances) or in-process fallback.
- API keys & webhook secrets: keys stored hashed; webhooks signed with HMAC-SHA256.
- Click limits are enforced with a single conditional `UPDATE`, so concurrent requests cannot exceed the cap.
- Open-redirect protection: `next` redirects only allow relative, same-site paths.
- SSRF note: the metadata fetcher requests URLs entered by signed-in users to autofill link previews (like any link-preview feature). Run UniGo in a trusted environment or restrict outbound traffic if that matters to you.

---

## Credits & licenses

- Design inspiration: [Dub](https://github.com/dubinc/dub) (AGPL-3.0) and [Cut](https://github.com/MendyLanda/cut) (MIT). UniGo is an independent reimplementation; no code from those repositories is bundled.
- Fonts embedded in `static/fonts`: **Satoshi** (Fontshare / Indian Type Foundry) and **Inter** (Rasmus Andersson) under the SIL Open Font License 1.1.
- [HTMX](https://htmx.org) 2.0.8 (BSD 2-Clause) is bundled in `static/js/htmx.min.js`.
- Icons are inline Lucide-style SVG paths written for this project.
- Storage: [libSQL](https://github.com/tursodatabase/libsql) (MIT). GeoIP data: [ipverse/geo-ip-blocks](https://github.com/ipverse/geo-ip-blocks). Spreadsheet parsing: [calamine](https://github.com/tafia/calamine) (MIT).
- UniGo is released under the MIT License (see `LICENSE`).
