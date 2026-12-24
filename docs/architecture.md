# UniGo architecture

This document describes the full architecture of UniGo: runtime components,
data layer (libSQL), caching and click pipeline, security model, performance
characteristics, and the high-availability (HA) deployment topology.

Related guides:

- [Deployment](deployment.md) — Docker, reverse proxy/TLS, Dokploy, HA stack, backups
- [Configuration & operations](configuration.md) — every environment variable and CLI command
- [Workspaces, groups & domains](workspaces-groups-domains.md) — access model and permissions
- [HA reference stack](../deploy/ha/README.md) — Caddy + 2× UniGo + sqld + Valkey

---

## 1. Design goals

| Goal | How UniGo achieves it |
| --- | --- |
| **Lightweight** | One Rust (Axum) binary with MiniJinja templates, HTMX and embedded static assets. No Node.js runtime, no message broker, no mandatory external services. |
| **Free & no lock-in** | Every feature is included for every workspace; no plans/billing. Data lives in a libSQL database (SQLite-compatible files) with CSV exports and standard libSQL tools for backup/migration. |
| **Fast hot path** | Redirects are served from a Valkey link cache when configured; clicks are counted in one conditional UPDATE in libSQL and pushed to an async queue that batch-inserts events. GeoIP lookups are in-memory binary searches. |
| **Secure by default** | Argon2id passwords, hashed session/API tokens, layered rate limits, strict input validation, SSRF-safe Google Sheets importer, zip-bomb guard for Excel, read-only non-root containers, private Valkey/sqld. |
| **HA-ready** | Application instances are stateless. Point every instance at a shared remote libSQL endpoint (sqld or Turso) and a shared Valkey; put any L7 load balancer in front. |
| **Simple local default** | With no configuration, UniGo runs embedded libSQL in a single file (`/data/unigo.db`) and optional Valkey. |

---

## 2. System context

```
                         ┌──────────────────────────────────────────────┐
  End users / scanners ──▶  Public short-link endpoints                   │
  (custom domains, QR)   │  GET /{key} on default or custom Host        │
                         └──────────────────┬───────────────────────────┘
                                            │
  Dashboard / API users ──▶ HTTPS (TLS at reverse proxy / LB) ──▶ UniGo instance(s)
                                            │
          ┌─────────────────────────────────┼─────────────────────────────────┐
          ▼                                 ▼                                 ▼
   libSQL database                    Valkey (optional)                 Local memory per instance
   • local file /data/unigo.db      • link cache                      • GeoIP range tables (ipverse)
   • remote sqld / Turso (HA)       • rate limit counters             • in-process fallback if Valkey down
   • embedded replica (opt.)        • click dedup keys
                                    • click ingestion queue
                                    • fallback: in-process cache/limits + direct DB click inserts

  Reverse proxy / LB (Caddy, Nginx, Traefik, Dokploy) terminates TLS and
  forwards Host, X-Forwarded-Proto and client IP headers.
```

All features are served by the same UniGo binary. The `Host` header decides
whether a request is a dashboard/API request on the main domain or a redirect
on a workspace's custom domain.

---

## 3. Runtime components

| Component | Location | Role |
| --- | --- | --- |
| HTTP server | `src/web/mod.rs` (Axum 0.8, tower-http compression) | Routes dashboard (HTMX), public pages, REST API v1, QR, conversion tracking, assets, `/health`, redirector fallback. |
| Templates & assets | `src/templates.rs`, `templates/`, `static/` | MiniJinja templates and CSS/JS/fonts/icons embedded into the binary via `rust-embed`; validated at startup. |
| Storage facade | `src/dbapi.rs`, `src/db.rs` | Synchronous database API over the async libSQL SDK, schema + migrations, meta store. |
| Auth & sessions | `src/auth.rs` | Argon2id password hashing, random session tokens (SHA-256 stored), signed flash cookies, cookie flags. |
| Permissions | `src/web/common.rs`, `src/web/groups.rs` | Workspace membership (direct + group grants), owner/admin/member checks, group reconciliation. |
| Redirector | `src/web/redirect.rs` | Unified short-link handler: custom-domain middleware, cache lookup, password gate, expiry/click limit, targeting, UTM merge, bots/cloaking/OG proxy, click enqueue. |
| Click pipeline | `src/services/click.rs` | Valkey queue consumer, batch insert into `clicks`, conversion recording (leads/sales), periodic cleanup. |
| Analytics | `src/web/analytics.rs`, `src/web/api.rs` | Filtered aggregates, time buckets, breakdown cards, events, customers, link detail, CSV exports, REST analytics. |
| Caching & rate limits | `src/kv.rs`, `src/ratelimit.rs` | Valkey client with background reconnect and in-process fallback for cache, counters, dedup, queue. |
| GeoIP | `src/geoip.rs`, `src/geo.rs` | ipverse/geo-ip-blocks compiler/loader/lookup + UA/bot parsing + proxy header fallbacks. |
| Key generation | `src/util.rs`, `src/web/links.rs` | Key rule parser/generator (ranges, exact length, patterns) + collision-safe unique generation. |
| Imports | `src/services/importer.rs` | CSV parser, Excel/ODS workbook parser (calamine), Google Sheets allowlist + CSV fetch. |
| Webhooks | `src/services/webhooks.rs` | HMAC-SHA256 signed deliveries, logs, auto-disable after failures. |
| Other services | `src/services/{qr,metatags,dns}.rs` | QR SVG/PNG rendering, HTML metadata fetch for link previews, DNS TXT verification. |
| CLI | `src/main.rs` | `serve` (default), `reset-password`, `geoip-build`, `--version`. |

### Request pipeline layers

1. **Compression** (`CompressionLayer`) — gzip/brotli for textual responses.
2. **Custom-domain middleware** (`redirect::host_middleware`) — if `Host`
   matches a verified row in `domains`, requests (except `/health`, assets,
   favicons) are routed straight to the redirector for that workspace.
   Otherwise the normal Axum router handles dashboard/API/public pages.
3. **Router** — typed handlers with shared state (`Arc<AppState>`).
4. **Fallback** — unknown paths on the main host are treated as short-link
   keys on the default domain (or return branded 404/error pages).

---

## 4. Data layer: libSQL

UniGo uses **[libSQL](https://github.com/tursodatabase/libsql)** (Turso's
SQLite-compatible database engine) for all persistent state. libSQL keeps the
SQLite file format and SQL dialect while adding remote HTTP access and
embedded replication — so the same code and schema run as a zero-dependency
embedded file or as a shared HA database.

### 4.1 Storage modes

| Mode | Config | How it connects | Reads | Writes | Best for |
| --- | --- | --- | --- | --- | --- |
| **Local** (default) | `UNIGO_DATABASE_URL` empty or a file path | `Builder::new_local("/data/unigo.db")` | Local file (WAL) | Local file | Single instance, simplest self-hosting |
| **Remote** | `UNIGO_DATABASE_URL=http(s)://…` or `libsql://…` (+ `UNIGO_DATABASE_AUTH_TOKEN`) | `Builder::new_remote` — libSQL HTTP/Hrana protocol | Remote primary (or replica endpoint) | Remote primary | **Multi-instance HA**, Turso Cloud, shared sqld |
| **Embedded replica** | remote `UNIGO_DATABASE_URL` + `UNIGO_DATABASE_REPLICA_PATH` (+ `UNIGO_DATABASE_SYNC_SECS`) | `Builder::new_remote_replica` | Local replica file | Delegated to remote primary | Single instance wanting local read latency; see caveat below |

`UNIGO_DATABASE_URL=libsql://db.turso.io` is automatically treated as HTTPS by
the libSQL SDK. A local file path (e.g. `/data/unigo.db` or `file:/data/unigo.db`)
selects local mode; empty defaults to `${UNIGO_DATA_DIR}/unigo.db`.

> **HA consistency note (important):** embedded replicas sync from the primary
> on an interval and only guarantee read-your-writes on the instance that
> performed the write. Behind a round-robin load balancer, two instances can
> briefly see stale data (e.g. a session or link created on the other instance),
> which causes intermittent 401/404 responses until the next sync. **Use remote
> mode for multi-instance deployments**; use embedded replica mode for a single
> instance that wants local reads. Embedding this constraint in the test matrix
> is why `deploy/ha` runs remote mode.

### 4.2 Synchronous facade over the async SDK

The libSQL Rust SDK is async, while UniGo's handlers and services are written
against a compact synchronous SQL API (`execute`, `execute_batch`, `query_row`,
`prepare().query_map()`, `tx()`). `src/dbapi.rs` bridges the two:

```
caller thread (Axum worker / flusher)
   │  Db::with / Db::tx  (op_lock serializes operations)
   │  sends Command { Execute | ExecuteBatch | Query | Begin | Commit | Rollback }
   ▼  via tokio mpsc channel, blocks on a std sync reply channel
unigo-db worker thread  (owns libSQL Database + Connection)
   │  single-threaded Tokio runtime, current_thread
   │  runs libsql async ops with a 30 s timeout; keeps the active Transaction
   │  routes queries/executes through the transaction while one is open
   ▼
libSQL engine (local file / HTTP remote / embedded replica)
```

Design points:

- **One worker, one connection** (per process): statements never interleave
  and transactions are strictly serialized, matching the previous single
  `Mutex<Connection>` semantics without holding locks inside async code.
- **Materialized rows**: results are copied into owned `RawRow` values on the
  worker and mapped on the caller thread, so no libSQL borrows cross threads.
- **`op_lock`**: serializes `Db::with`/`Db::tx` closures per process. The worker
  also enforces transaction state, so a buggy caller can't corrupt a tx.
- **Transactions**: `BEGIN IMMEDIATE` (`transaction_with_behavior(Immediate)`),
  commit on `Ok`, rollback on `Err`.
- **Local pragmas**: WAL journal, `synchronous=NORMAL`, 5 s busy timeout,
  `foreign_keys=ON`, `temp_store=MEMORY`. Remote connections set
  `foreign_keys=ON`.
- **Startup**: schema DDL (`CREATE TABLE IF NOT EXISTS …`) plus lightweight
  forward migrations (`PRAGMA table_info` → `ALTER TABLE` for `via_group_id`,
  `key_rule`) runs on every boot; both local and remote modes are supported.
- **Failure handling**: each operation has a 30 s timeout; if the worker dies,
  callers get an error instead of hanging. `/health` runs `SELECT 1`.
- **App secret**: when `UNIGO_APP_SECRET` is unset, instances call
  `meta_ensure` (`INSERT OR IGNORE` + read-back) so concurrent HA first-boots
  converge on the same generated secret. Setting the env var explicitly is
  still recommended in production.

### 4.3 Schema overview

```
users ──┬─< sessions
        ├─< workspace_members >── workspaces ──┬─< links ──< link_tags >── tags
        ├─< user_groups ──< user_group_members │        │
        │        │                              │        └──< conversions (by click_id/link_id)
        │        └─< workspace_groups >─────────┤
        ├─< workspace_invites                   ├─< domains
        ├─< tokens                              ├─< folders
        └─< ...                                 ├─< utm_templates
                                                ├─< workspace_invites
                                                ├─< tokens
                                                └─< webhooks ──< webhook_deliveries

clicks (append-mostly events, workspace_id / link_id / timestamp indexes)
meta (key/value: generated app_secret)
```

| Table | Purpose | Key columns / constraints |
| --- | --- | --- |
| `meta` | Small key/value store (generated app secret) | `key` PK |
| `users` | Accounts | `email` unique NOCASE, `default_workspace_id` |
| `sessions` | Login sessions | `token_hash` PK, `user_id`, `expires_at` |
| `workspaces` | Tenant container | `slug` unique NOCASE, `primary_domain`, `key_rule` |
| `workspace_members` | Direct + group-derived memberships | PK `(workspace_id, user_id)`, `role`, `via_group_id` |
| `user_groups`, `user_group_members` | User-owned groups and membership | PKs `group_id` / `(group_id, user_id)` |
| `workspace_groups` | Group access grants | PK `(workspace_id, group_id)`, `role` |
| `workspace_invites` | Shareable invite links (7-day default) | `code` unique, `role`, `email`, `expires_at` |
| `domains` | Custom short domains | `slug` unique NOCASE, `verified`, `verification_token`, error redirect URLs |
| `folders`, `tags`, `utm_templates` | Library per workspace | unique `(workspace_id, name)` |
| `links` | Short links + settings + counters | **unique `(domain, key)`**, workspace/created, folder, domain indexes; 30+ columns for URL, OG, targeting, UTM, password hash, expiry, click caps, conversion tracking, counters |
| `link_tags` | Link ↔ tag relation | PK `(link_id, tag_id)` |
| `clicks` | Click / QR events for analytics | `click_id` unique, indexes `(workspace_id, timestamp)`, `(link_id, timestamp)`, `(workspace_id, country)` |
| `conversions` | Leads & sales attributed via click id | `workspace_id`, `link_id`, `click_id`, `event`, `amount` |
| `tokens` | Scoped API keys | `hashed_key` unique, `partial_key`, scopes, expiry |
| `webhooks`, `webhook_deliveries` | Signed webhooks + delivery logs | `secret`, triggers, failure counter, delivery log rows |

All multi-row mutations that must be atomic (registration, invite acceptance,
group grant/revoke/delete reconciliation, link create/update + tags, click
batch flush, conversion recording) run inside `Db::tx`.

---

## 5. Caching, rate limiting & click pipeline

Valkey (Redis-compatible) is optional. When `UNIGO_VALKEY_URL` is configured,
`src/kv.rs` keeps a connection manager with background reconnect; on failures
every operation degrades to an in-process implementation.

| Concern | Valkey usage | In-process fallback |
| --- | --- | --- |
| Link cache | `unigo:link:{domain}:{key}` JSON, TTL `UNIGO_LINK_CACHE_SECS` (default 300 s); invalidated on create/update/delete/archive/import | TTL map in memory |
| Rate limits | `rl:*` fixed-window counters (login, register, link unlock, invites) | Local counters |
| Click dedup | `unigo:dedup:*` with `SET NX EX` when `UNIGO_CLICK_DEDUP_SECS > 0` | Local map |
| Click ingestion queue | `RPUSH unigo:clicks` JSON events; background flusher pops up to 500 every 600 ms and writes them in one SQLite/libSQL transaction | Direct insert into `clicks` |

Click flow for a tracked redirect:

1. Resolve link (cache → database). Apply expiry and click-limit checks.
2. If password-protected, require the unlock cookie (rate-limited Argon2id check).
3. Resolve GeoIP (ipverse blocks) / UA / bot detection; bots are redirected but
   not counted (optionally served the OG proxy page).
4. Optionally deduplicate within `UNIGO_CLICK_DEDUP_SECS`.
5. Atomically consume a click (conditional `UPDATE links SET clicks = clicks + 1 … max_clicks`).
6. Merge query params + UTM parameters, append `unigo_id` (or
   `client_reference_id`), push a `ClickEvent` to Valkey (or insert directly).
7. Return `302` (or cloaked iframe / bot proxy page).

The flusher runs every 600 ms in each instance. `LPOP count` is atomic, so
multiple UniGo instances can share one Valkey queue without duplicating
events. If a batch insert fails, the batch is re-queued (`RPUSH`/`LPUSH` back).
Shutdown flushes remaining queued events.

---

## 6. Key request flows

### 6.1 Redirector (`src/web/redirect.rs`)

- **Host routing**: `host_middleware` looks up the Host in `domains` (verified
  only). Dashboard routes only exist on the main domain; every custom-domain
  path is a short-link key.
- **Targeting**: destination selection checks device (`iOS`/`Android` columns)
  then country rules (`geo` JSON) before the default URL.
- **Controls**: expiry (`expires_at`, `expired_url`), exact click limits
  (`max_clicks`), password gate (Argon2id + cookie), cloaking iframe, OG proxy
  page for social bots, `unigo-no-track` header/param, `?qr=1` trigger.
- **GeoIP**: `extract_ip` trusts `X-Forwarded-For`/`CF-Connecting-IP` etc.
  (configure your proxy to overwrite these). Country comes from the ipverse
  dataset based on that IP; only if no block matches (private/loopback IP) does
  it fall back to CDN country headers. Region/city/continent come from proxy
  headers when present. EU visitors' raw IPs are not stored.
- **Error pages**: branded pages for missing, password, expired and limited
  links; optional per-domain `not_found_url` and `expired_url` redirects.

### 6.2 Dashboard & REST API

- Dashboard pages are server-rendered MiniJinja templates enhanced with HTMX
  partials (search/filter, modals, CRUD, analytics filters). Forms use
  `SameSite=Lax` session cookies; flash messages use signed cookies.
- REST API v1 uses `Authorization: Bearer unigo_…`; only the SHA-256 hash is
  stored. Scopes: `links.read`, `links.write`, `domains.read`, `domains.write`,
  `analytics.read`; keys can expire and are workspace-scoped.
- `/api/v1/links` supports link CRUD with all link-builder fields, including
  `folder` by name, `tags` by name and an optional per-create `keyRule`
  override (otherwise the workspace key rule applies when `key` is omitted);
  `/api/v1/folders` lists workspace folders; `/api/v1/domains` supports listing
  and adding domains; `/api/v1/analytics` exposes aggregated analytics. Domain
  verification/edit/primary/delete, archive/restore, folder/tag/UTM CRUD,
  imports/exports, webhooks/API keys and member/group/workspace settings remain
  session-authenticated dashboard routes (see README API coverage notes). The
  full REST reference is rendered in the dashboard at `/settings/api` (API
  Reference in Settings). QR codes: `/api/qr/{link_id}` (SVG/PNG, colors, size).
- Conversions: `GET|POST /api/track/lead` and `/api/track/sale` (CORS enabled)
  look up the click, update link counters, write `conversions`, and dispatch
  signed webhooks.

### 6.3 Webhooks

`services/webhooks.rs` signs each delivery body with HMAC-SHA256 using the
per-webhook secret (`X-Unigo-Signature: sha256=…`) and sends JSON with
`X-Unigo-Event` and `X-Unigo-Delivery` headers. Deliveries time out after 8 s,
are recorded in `webhook_deliveries` (status, duration, error), and dispatched
in background tasks so redirects never wait on receivers. A webhook is
auto-disabled after 15 consecutive failures and re-enabled when edited.

### 6.4 Random key rules

Random keys can follow a per-workspace rule stored in `workspaces.key_rule`
(editable in **Settings → General**):

| Rule form | Example | Result |
| --- | --- | --- |
| Length range | `4-12` | Random key with a length chosen uniformly from 4–12 |
| Fixed length | `8` | Random key of exactly 8 characters |
| Pattern | `xxxx-yyyy-zzzz-aaaa` | Four groups of 4 full-random letter-or-digit characters separated by `-` |
| Pattern with digits | `xxxx-####` | 4 full-random letter-or-digit characters, `-`, 4 random digits (2–9) |
| Mixed blocks | `xx##-x##x` | 2 full-random, 2 digits, `-`, 1 full-random, 2 digits, 1 full-random |
| Full random with `z` | `zzzz-zzzz` | Any letter (including `z`) is a full-random letter-or-digit placeholder |

Grammar: in pattern mode every ASCII letter is a placeholder for a random
lowercase alphanumeric character (unambiguous alphabet `23456789abcdefghijkmnpqrstuvwxyz`),
`#` is a random digit (2–9), and digits/`-`/`_` are literal. Limits: length
1–64 for numeric rules; patterns ≤ 120 chars, at least one placeholder, no
leading literal `_`.

Where rules apply:

- Link builder initial key, duplicate link, and the randomize (shuffle) button
  — the button calls `GET /{ws}/links/random-key?domain=…` so the server is the
  single source of truth; the JS falls back to a 7-char client key only if the
  request fails.
- REST API `POST /api/v1/links` without `key`.
- CSV/Excel/Google Sheets imports with rows missing `key`.
- Blank keys submitted from the link builder form.

Server-side uniqueness: candidates are validated with `normalize_key`
(reserved words, allowed characters), checked against `(domain, key)` in the
database, and retried (up to 40 rule-based attempts, then 200 default-key
attempts). Database `UNIQUE(domain, key)` is the final guard.

### 6.5 Bulk import pipeline

Sources: pasted CSV, CSV/Excel file upload (`multipart/form-data`), and Google
Sheets links.

```
input ──▶ normalizer ──▶ ParsedRow[] ──▶ per-row validation/create_link ──▶ links + tags
  CSV text/file   parse_csv    (line, url, key, domain, title, description, tags, folder)
  XLSX/XLS/ODS    parse_excel
  Google Sheet    google_sheet_csv_url → fetch CSV → parse_csv
```

- **Columns**: `url` (required; aliases `destination`, `destination_url`,
  `link`), `key`/`slug`/`short`/`alias`, `domain`, `title`, `description`,
  `tags` (`,` or `;` separated), `folder` (existing folder name).
- **Excel**: calamine reads the first worksheet (`.xlsx`, `.xls`, `.xlsb`,
  `.ods`); first non-empty row is the header.
- **Google Sheets**: the user-supplied URL must be an `https://docs.google.com/spreadsheets/…`
  link. The server validates the host/path, extracts the sheet id and `gid`
  (query or `#gid=` fragment), and fetches the CSV export (`export?format=csv`
  for regular sheets, `pub?output=csv` for published-to-web sheets). No
  arbitrary host is ever fetched (SSRF-safe). `UNIGO_GOOGLE_SHEETS_BASE` can
  point the fetch at an egress proxy/mirror; the path and query are still built
  only from the validated Google URL.
- **Limits & safety**: request body ≤ 12 MB (multipart), file/export ≤ 8 MB,
  ≤ 5000 rows per batch, zipped workbooks must expand to ≤ 64 MB with ≤ 512
  parts (zip-bomb guard), HTML responses from a private Google Sheet are
  rejected with a sharing hint. Uploads are parsed in memory and never written
  to disk.
- **Performance**: folder names are resolved once per batch; each valid row
  goes through the standard `create_link` path (validation, key-rule
  generation, tags, transaction, cache invalidation) and errors report the
  source row number. For very large migrations, import in ≤ 5000-row batches.

### 6.6 GeoIP pipeline (ipverse/geo-ip-blocks)

```
ipverse/geo-ip-blocks (build ref or nightly master.zip)
   country/<cc>/<cc>-ipv4.txt, <cc>-ipv6.txt
        │  build time: scripts/fetch-geoip.sh / Docker build stage
        │  `unigo geoip-build <country-dir> <out-file>`
        │  runtime: Settings → Maintenance or nightly scheduler
        │  fetch zip → parse in memory → finish_build()
        ▼
 compressed binary index  UNIGEO01  (sorted ranges, 10 B per IPv4 + 34 B per IPv6 prefix)
        │  baked into image and/or persisted at <data>/geoip/ipverse.bin
        ▼
 start-up: load into Vec<Block4> / Vec<Block6> under RwLock
        ▼
 redirect: IP → binary search (partition_point) → ISO country code
```

- Builds from the live dataset: 253 countries, ~421k IPv4 + ~259k IPv6
  prefixes, ~13 MB index file, ~25–30 MB RAM at runtime.
- Overlapping/adjacent records are trimmed deterministically during
  compilation so binary search is always sound.
- IPv4-mapped IPv6 addresses use the IPv4 table.
- Rebuild to refresh: `GEOIP_REF=<commit> sh scripts/fetch-geoip.sh` or
  `docker build --build-arg GEOIP_REF=<commit>`; runtime updates also fetch the
  latest master archive nightly (or via Settings → Maintenance) and hot-swap it
  under the `RwLock`, persisting to `<UNIGO_DATA_DIR>/geoip/ipverse.bin`.
- No MaxMind license, no external lookup service, no network calls at request
  time.

---

## 7. High-availability (HA) architecture

UniGo's application tier is **stateless** when configured with remote libSQL
and shared Valkey. Each instance only holds caches (Valkey) and the read-only
GeoIP tables in memory.

### 7.1 Topology (recommended for HA)

```
                       DNS / TLS
                          │
                 ┌────────▼─────────┐
                 │  L7 load balancer │  Caddy / Nginx / Traefik / cloud LB
                 │  TLS termination  │  health checks + retries
                 └────────┬─────────┘
              ┌───────────┴────────────┐
              ▼                        ▼
      ┌──────────────┐         ┌──────────────┐
      │   unigo-1    │         │   unigo-2    │   ... N stateless instances
      │  :3000       │         │  :3000       │   same UNIGO_APP_SECRET
      └──┬───┬───┬───┘         └───┬───┬───┬──┘
         │   │   │                 │   │   │
         │   │   └───────────┬─────┘   │   │
         │   │               ▼         │   │
         │   │      ┌────────────────┐ │   │
         │   │      │  libSQL server │ │   │   shared libSQL:
         │   │      │  sqld primary  │ │   │   sessions, links, analytics,
         │   │      │  or Turso Cloud│ │   │   rate-limit-independent state
         │   │      └────────────────┘ │   │
         │   │                         │   │
         │   └────────────┬────────────┘   │
         │                ▼                │
         │      ┌──────────────────┐       │
         │      │  shared Valkey   │◀──────┘
         │      │ cache · limits   │
         │      │ click queue      │
         │      └──────────────────┘
         │
         └─ outbound HTTPS: webhooks, Google Sheets import, DNS verification, metadata fetch
```

### 7.2 Requirements & behaviour in HA

| Concern | HA design |
| --- | --- |
| Database | Every instance uses the same remote `UNIGO_DATABASE_URL` (`http(s)://sqld:8080` or `libsql://…turso.io`) and token. No local DB file needed (optional volume only for embedded replica). |
| Sessions & cookies | Sessions live in the shared database; only the token hash is stored. Flash cookies use `UNIGO_APP_SECRET`, which must be identical on every instance. |
| Link cache | Shared Valkey. Cache invalidation (`DEL unigo:link:{domain}:{key}`) on create/update/delete/import is visible to all instances. |
| Rate limits & dedup | Shared Valkey counters/keys → consistent limits across instances. If Valkey is down, each instance falls back to its own in-memory limits (slightly more permissive overall, never blocks traffic). |
| Click queue | Shared Valkey list; `LPOP count` is atomic so each event is processed once; the flusher is idempotent (`INSERT OR IGNORE` on `click_id`). |
| Click counting | Atomic conditional `UPDATE` on the shared database row, so click caps hold across instances. |
| Webhooks | Dispatched asynchronously by whichever instance handled the request; one delivery per event. |
| Custom domains | L7 LB must pass the original `Host` header (Caddy/Traefik/Nginx do). All custom domains point at the same LB. |
| TLS | Terminated at the LB; it must send `X-Forwarded-Proto: https` and overwrite `X-Forwarded-For` with the real client IP. |
| Static GeoIP data | Each instance loads the same baked-in ipverse index. |
| Outbound fetch | Google Sheets import, metadata fetch, webhooks and DNS verification use each instance's egress; all instances need outbound HTTPS/DNS. |

### 7.3 Failover behaviour

- **UniGo instance crash / rolling deploy**: the LB removes failing instances
  via active health checks (`/health`) and retries idempotent requests on
  another upstream. The reference Caddy config uses `lb_try_duration 5s`,
  `lb_try_interval 200ms`, `fail_duration 15s`, `max_fails 1` and
  `health_interval 3s`, so stopping one of two instances mid-traffic produced
  **0 failed requests** in testing.
- **Valkey down**: instances fall back to in-process cache/rate limits and
  direct click inserts; the application keeps serving. `/health` reports
  `cache.connected=false`, `backend=memory`.
- **Database unreachable**: `/health` returns HTTP 503 (`status=degraded`,
  `database=error`); the LB should stop routing to that instance. Requests
  requiring data fail with clear error pages/API errors; timeouts are bounded
  at 30 s.
- **LB failure**: run two LB replicas / a managed LB (DNS VIP, keepalived,
  cloud LB).
- **Data tier failure**: see 7.4.

### 7.4 Data-tier HA options

libSQL/SQLite has a single writer. Choose the level of DB availability you
need:

1. **Managed libSQL (Turso Cloud)** — point `UNIGO_DATABASE_URL` /
   `UNIGO_DATABASE_AUTH_TOKEN` at a Turso database. Turso handles
   replication/failover and exposes a libSQL endpoint; UniGo instances stay
   completely stateless. Recommended when database HA must be turnkey.
2. **Self-hosted sqld primary + replicas** — `deploy/ha` runs a single
   `sqld` primary with a persistent volume. To remove the primary SPOF, run a
   replicated sqld topology (primary + replica nodes; `sqld` supports gRPC
   replication and read replicas) behind a health-checked DB endpoint, or use
   an orchestrator/failover manager. UniGo needs only the HTTP endpoint URL;
   no code changes are required to switch.
3. **Embedded replica per instance** — local reads with writes delegated to
   the primary. Latency-friendly for single-instance or sticky/session-affine
   setups, but **not** for round-robin multi-instance HA because of replication
   lag (see §4.1). Keep `UNIGO_DATABASE_SYNC_SECS` low (e.g. 5–30 s) if used.

### 7.5 Capacity notes

- Redirects with a warm Valkey link cache perform **zero DB reads**; only a
  fire-and-forget queue push and LB round-trip. Click events are written in
  batches (500/600 ms per instance), so DB write load is dominated by link
  management, sign-ins, conversions, and analytics reads.
- Locally embedded libSQL is fast enough for a large single-node deployment;
  remote HTTP adds one round trip per query in a handler closure, so HA
  deployments benefit most from Valkey caching and read replicas/Turso regions.
- Analytics queries use workspace/time/link indexes and bounded date ranges;
  exports stream CSV responses generated in memory.
- Size the DB tier for write IOPS and the LB/instances for TLS + redirect
  throughput. Run at least two instances across hosts/zones for instance HA.

---

## 8. Security architecture

| Area | Controls |
| --- | --- |
| Passwords | Argon2id (users and password-protected links); never logged/stored in plaintext. |
| Sessions | 32-byte random tokens; only SHA-256 hashes stored; `HttpOnly`, `SameSite=Lax`, `Secure` when HTTPS is detected via `X-Forwarded-Proto`; logout/password change revoke sessions. |
| API keys | Random `unigo_…` tokens stored as SHA-256 hashes with partial display, scopes, optional expiry, workspace-bound. |
| CSRF | Session cookies `SameSite=Lax`; state-changing dashboard actions are POST/HTMX forms (no cross-site form cookies); JSON API uses bearer tokens, not cookies. |
| Signup policy | `UNIGO_DISABLE_SIGNUPS=1` closes public registration once any user exists. First-admin bootstrap is atomic (`INSERT … SELECT … WHERE NOT EXISTS (SELECT 1 FROM users)`), so an empty instance can always create exactly one admin even with the flag set upfront. Invite-bound registration requires a pending, unexpired `/invites/<code>` in `next`; used/expired/unknown codes fall back to "Signups are disabled". |
| Authorization | Every workspace route calls `require_ws` (membership lookup, 404 for non-members); manager/owner checks for domains, settings, invites, API keys, webhooks; owner-only role changes, admin grants, workspace deletion. Group grants validate ownership and role limits. See [workspaces-groups-domains.md](workspaces-groups-domains.md). |
| Rate limiting | Layered fixed-window limits: login (per IP), registration (per IP), link unlock (per IP+link), invites. Valkey counters are shared across HA instances. |
| SQL injection | Every query uses positional parameters (`?1`, `?`) through the dbapi facade; dynamic SQL in analytics only interpolates whitelisted column names. |
| XSS | MiniJinja autoescaping for HTML/attributes; `jsonsafe` filter for inline JSON; no user HTML rendered raw (link titles/descriptions escaped). |
| SSRF | *Google Sheets import*: strict allowlist of `https://docs.google.com/spreadsheets/…`, validated sheet id/gid, CSV-only fetch, size caps, HTML-rejection; no arbitrary URL fetching. *Metadata fetcher*: fetches user-supplied URLs to build link previews (session required) — restrict egress if this matters to your threat model. *Webhooks*: admins configure destinations (expected feature); restrict egress if needed. |
| Upload safety | Multipart body ≤ 12 MB, uploaded file/fetched sheet ≤ 8 MB, ≤ 5000 rows, workbook uncompressed-size/entry-count checks (zip-bomb guard), in-memory parsing, no files written to disk. |
| Redirect safety | Only `http`/`https` destinations; reserved key/route collision checks; open-redirect protection on `next` parameters; atomic click limits. |
| Key rules | Strict grammar validation; generated keys pass `normalize_key`, reserved-word checks, and DB uniqueness; patterns cannot include `/` or arbitrary punctuation. |
| Privacy | Raw IPs are hashed for unique visitors; raw IPs are not stored for EU visitors; `unigo-no-track` excludes tracking; dedicated privacy note in README. |
| Secrets | `UNIGO_APP_SECRET` signs cookies/identity hashes (explicit env recommended for HA). Webhook secrets shown once and stored per workspace; session/API token hashes only. |
| Containers | Runs as non-root uid 10001; production compose uses read-only root filesystem, `tmpfs /tmp`, `cap_drop: ALL`, `no-new-privileges`; Valkey and sqld are internal-only (no published ports); log rotation; health checks. |
| Network | TLS at reverse proxy/LB; Valkey/sqld on private Docker networks; DB auth via token (Turso/JWT or private network for local sqld). |
| Dependencies | Rustls (no OpenSSL), bundled libSQL/SQLite, minimal crate set; `cargo check` warning-free. |

**Proxy trust:** client IP headers are only trustworthy when a proxy you
control overwrites them. The reference Caddy config does this by default
(ignoring spoofed `X-Forwarded-For`); Nginx examples use `$remote_addr` /
`$proxy_add_x_forwarded_for` appropriately. If you run Caddy behind another
trusted proxy, configure `trusted_proxies` explicitly.

---

## 9. Performance engineering

- **Hot path**: cache-first link lookup → single conditional UPDATE → queue push
  → `302`. Click event serialization and queueing happen before the response
  only as a non-blocking Valkey push (or local insert fallback); webhooks and
  conversions are async.
- **Batching**: click flusher batches 500 events per transaction (600 ms
  interval); CSV/Excel/Google imports resolve folders once and stream rows
  through validation.
- **Indexes**: `links(domain, key)` unique; `links(workspace_id, created_at)`;
  `links(workspace_id, folder_id)`; `clicks(workspace_id, timestamp)`,
  `clicks(link_id, timestamp)`, `clicks(workspace_id, country)`; sessions,
  members, groups, domains, invites all indexed on lookup columns.
- **GeoIP**: in-memory sorted range arrays, ~20 comparisons per lookup, zero
  allocations.
- **Templates/assets**: precompiled into the binary, validated at startup;
  immutable font caching, no-cache for HTML/CSS/JS; compression enabled.
- **Database**: WAL mode, `synchronous=NORMAL`, prepared statement cache inside
  libSQL; one serialized connection per instance avoids SQLite lock
  contention. Local mode has microsecond queries; remote mode has HTTP
  round-trips, mitigated by Valkey caching and optional embedded replicas for
  read-heavy single-instance setups.
- **Frontend**: server-rendered HTML + HTMX partial swaps; ~150-line SVG chart
  renderer; no framework bundle.

---

## 10. Observability & operations

- `GET /health` (always exempt from redirector):

  ```json
  {
    "status": "ok",
    "service": "unigo",
    "version": "0.1.0",
    "database": "ok",
    "databaseEngine": "libsql",
    "databaseMode": "remote",
    "cache": { "backend": "valkey", "configured": true, "connected": true },
    "uptimeSeconds": 1234
  }
  ```

  `status` is `degraded` with HTTP 503 only when the database check fails.
  `databaseMode` is `local`, `remote` or `replica`.

- **Logs**: structured `tracing` output (`RUST_LOG`), including storage mode,
  GeoIP dataset load counts, Valkey connection status, and errors.
- **Maintenance**: background cleanup removes expired sessions and webhook
  deliveries older than 30 days every 30 minutes.
- **Backups**: see [deployment.md § Backups & restore](deployment.md#5-backups--restore).
- **CLI**: `unigo reset-password <email> <password>`, `unigo geoip-build`,
  `unigo --version`.

---

## 11. Source layout

```
src/
  main.rs          CLI (serve / reset-password / geoip-build / --version), startup wiring
  config.rs        Environment configuration
  dbapi.rs         Synchronous SQL facade over libSQL (worker thread, commands, values, rows)
  db.rs            Db open/init, schema + migrations, transactions, meta helpers, usage queries
  geoip.rs         ipverse/geo-ip-blocks parser, binary index builder/loader, lookup
  geo.rs           IP extraction, GeoIP merge/fallbacks, UA parser, bot detection
  kv.rs            Valkey client + in-process fallback + reconnect loop
  ratelimit.rs     Layered fixed-window rate limits
  util.rs          IDs, key rules, URL/key validation, hashing, formatting
  models.rs        Domain structs shared by handlers/templates/API
  auth.rs          Argon2id passwords, sessions, cookies, flash
  templates.rs     MiniJinja env, filters, embedded static assets
  countries.rs     ISO country code → name table
  services/
    click.rs       Click events, queue flusher, conversions
    importer.rs    CSV / Excel / Google Sheets import
    webhooks.rs    Signed webhook delivery + logs
    qr.rs          SVG/PNG QR rendering
    metatags.rs    HTML metadata extraction
    dns.rs         TXT verification (hickory-resolver)
  web/
    mod.rs         Router, AppState, health, assets
    common.rs      Extractors, rendering, workspace permissions
    public.rs      Landing, login/register, invites
    links.rs       Links CRUD, builder, key generation, import/export, CSV
    redirect.rs    Custom-domain middleware, redirector, password/proxy/cloak pages
    analytics.rs   Analytics, events, customers, link detail, CSV exports
    domains.rs     Custom domains CRUD + verification
    taxonomy.rs    Tags, folders, UTM templates
    members.rs     Members & invites
    groups.rs      User groups, workspace grants, access reconciliation
    settings.rs    Workspace settings, API keys, webhooks
    account.rs     Profile, password, appearances
    workspaces.rs  Workspace creation
    api.rs         REST API v1, QR, metatags, conversion endpoints
templates/         MiniJinja templates (server-rendered, HTMX partials)
static/            CSS design system, app.js, htmx.min.js, fonts, favicon
scripts/           fetch-geoip.sh, build-image.sh, publish-image.sh (local build & publish)
deploy/
  dokploy/         Dokploy compose stack pulling the published image
  systemd/         Systemd unit + env template for non-Docker servers
  ha/              HA reference stack (Caddy + 2× UniGo + sqld + Valkey)
docs/              architecture, deployment, configuration, workspaces guide
tests/e2e.mjs      Zero-dependency Node E2E suite
```

---

## 12. Test coverage (what is verified)

- **Unit tests (18, `cargo test`)**: URL/key validation, key rules (ranges,
  patterns, invalid rules), redirect URL merging, targeting, metatags, KV
  fallback and URL masking, importer CSV parsing + Google Sheets URL
  conversion/SSRF validation, GeoIP build/load/lookup + overlap handling.
- **End-to-end suite (92 checks, `tests/e2e.mjs`)** run against four storage
  topologies:
  1. Local libSQL embedded file (default single-node stack).
  2. Remote libSQL (`sqld`) direct instance.
  3. Embedded replica (single instance, remote primary).
  4. **HA stack** — 2 UniGo instances behind Caddy + shared sqld + Valkey
     (with failover tested by stopping one instance mid-traffic → 0 errors).
- New coverage includes ipverse GeoIP resolution overriding proxy headers,
  key rules across builder/random-key API/API creation/CSV import, CSV file
  upload, generated `.xlsx` upload, zip-bomb friendly errors, Google Sheets
  URL validation, and the full Google Sheets import flow against a local mock
  server (including private-sheet HTML detection).

---

## 13. Known limits & failure modes

| Area | Limit / behaviour |
| --- | --- |
| libSQL writes | Single writer at the primary; writes serialize. Horizontal read scale requires replicas/Turso; app instances remain stateless. |
| Reference `sqld` | Single primary container in `deploy/ha`; for DB-level HA use Turso Cloud or a replicated sqld topology. |
| Embedded replica | Eventual consistency (sync interval); not recommended behind round-robin multi-instance LB. |
| Click queue | Events are durable in Valkey AOF; if Valkey is lost before flush, unflushed events are lost (clicks counter on links is updated synchronously before enqueue, events may lag). |
| Webhooks | At-most-once per event with 8 s timeout; no automatic retry queue (failures are logged; auto-disable after 15 consecutive failures). Receivers should be idempotent using `X-Unigo-Delivery`. |
| Import | 5000 rows, 8 MB file/fetch, 64 MB expanded zip; one source per request; Google Sheet must be link-shared or published; no OAuth for private sheets. |
| GeoIP | Country-level only from ipverse blocks; city/region depend on proxy headers. Dataset refreshes nightly (or manually) from ipverse at runtime and persists in the data volume. |
| Metadata fetch | Fetches user-provided URLs for previews; restrict network egress if untrusted users can create links. |
| Search | Case-insensitive `LIKE` search; suitable for typical workspace sizes. |

---

## 14. Architecture decisions (summary)

1. **libSQL instead of SQLite-only**: same SQLite compatibility and embedded
   footprint, plus remote HTTP and embedded replicas for HA without rewriting
   the schema or data model. Turso Cloud is a drop-in option.
2. **Synchronous DB facade**: keeps handlers/services deterministic and
   testable while using the async libSQL SDK; one worker thread and serialized
   transactions preserve SQLite's single-writer guarantees.
3. **Valkey optional**: single binary works with zero external services;
   production/HA adds Valkey for shared cache, rate limits, dedup and click
   queueing.
4. **ipverse/geo-ip-blocks instead of MaxMind**: no license/account, daily
   upstream updates, country-level accuracy sufficient for geo targeting and
   analytics, compiled to a compact in-memory index.
5. **Server-authoritative key generation**: one key-rule engine used by builder,
   API and imports; no duplicated logic in JS.
6. **Strict Google Sheets importer**: allowlisted docs.google.com path + CSV
   fetch eliminates SSRF risk while supporting the common "share a sheet"
   workflow without OAuth.
7. **Local builds only (no CI)**: images are built locally from the Dockerfile
   and pushed to Docker Hub (`sovichetra/unigo`, `latest` + version tags) with
   `scripts/publish-image.sh`; production stacks (Docker Compose / Dokploy / HA)
   pull the published image. No GitHub Actions are used.
