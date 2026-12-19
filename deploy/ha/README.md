# High-availability (HA) reference stack

This folder contains a production-shaped HA topology you can run locally or on
one or more servers:

```
                      Caddy :80 / :443  (TLS, round-robin, health checks, retries)
                                 │
                 ┌───────────────┴────────────────┐
                 ▼                                ▼
        unigo-1 (stateless)               unigo-2 (stateless)
                 │                                │
                 ├────────────┬───────────────────┤
                 ▼            ▼                   ▼
        sqld (libSQL)    valkey (cache,      shared UNIGO_APP_SECRET
        shared primary   rate limits,       + baked-in ipverse GeoIP index
        /data volume     click queue)
```

- **UniGo instances are stateless**: sessions, links, analytics, invites and
  API keys live in the shared libSQL database; caches, shared rate limits, click
  dedup and the click queue live in Valkey. Any instance can serve any request.
- **Caddy** load-balances round-robin with active `/health` checks and retries
  failed requests on another upstream (`lb_try_duration`, `fail_duration`,
  `max_fails`). Stopping one UniGo container mid-traffic produces no failed
  requests.
- **sqld** is the shared libSQL server (`ghcr.io/tursodatabase/libsql-server`),
  reachable only on the Compose network. For a managed HA data tier, point
  `UNIGO_DATABASE_URL` at Turso Cloud instead and remove the `sqld` service.
- **Valkey** is private to the network with AOF persistence and a 256 MB
  `noeviction` cap.

## Run it locally

```bash
# from the repository root
export UNIGO_APP_SECRET="$(openssl rand -hex 32)"
export UNIGO_BASE_URL="http://localhost:3000"
export UNIGO_DEFAULT_DOMAIN="localhost:3000"
docker compose -f deploy/ha/docker-compose.yml pull
docker compose -f deploy/ha/docker-compose.yml up -d
```

Then check `http://localhost:3000/health`:

```json
{
  "status": "ok",
  "database": "ok",
  "databaseEngine": "libsql",
  "databaseMode": "remote",
  "cache": { "backend": "valkey", "configured": true, "connected": true }
}
```

Both UniGo instances pull the published Docker Hub image
`sovichetra/unigo:latest` (override `UNIGO_IMAGE` to pin a version tag such as
`sovichetra/unigo:0.1.0` or use your own registry build); the image includes
the pinned ipverse GeoIP index. Put `.env` values in
[`.env.example`](../../.env.example) or pass them as shown. New images are
built and pushed locally with `scripts/publish-image.sh`.

### Test the full HA stack

```bash
# from the repository root while the HA stack is running on :3000
E2E_DB_MODE=remote E2E_PROXY_SANITIZES_XFF=1 node tests/e2e.mjs
```

`E2E_PROXY_SANITIZES_XFF=1` tells the GeoIP assertion that Caddy replaced the
client-supplied `X-Forwarded-For` (which is the secure default when the proxy is
the edge). `E2E_SHEETS_MOCK=1` can be added if you started the stack with
`UNIGO_GOOGLE_SHEETS_BASE=http://host.docker.internal:18999` (see the main
README) to exercise Google Sheets import against a local mock server.

### Failover check

```bash
docker compose -f deploy/ha/docker-compose.yml stop unigo-1
# every request should still return 200 via unigo-2
for i in 1 2 3 4 5 6; do curl -s -o /dev/null -w "%{http_code} " http://localhost:3000/health; done; echo
docker compose -f deploy/ha/docker-compose.yml start unigo-1
```

## Production notes

- Terminate TLS at Caddy (or put it behind your cloud LB) and set
  `UNIGO_BASE_URL=https://links.example.com`, `UNIGO_DEFAULT_DOMAIN=links.example.com`.
- Every instance **must share the same `UNIGO_APP_SECRET`** (or keep an
  unset secret with a shared database — the first boot stores one in `meta`).
- The LB must forward the original `Host` header for custom short-link domains.
- Default Caddy behaviour overwrites client-supplied `X-Forwarded-For` with the
  real peer address. If you place another trusted proxy in front of Caddy,
  configure `trusted_proxies` explicitly.
- **Database tier**: the reference stack runs one `sqld` primary with a
  persistent volume. For DB-level HA use Turso Cloud (set `UNIGO_DATABASE_URL`
  + `UNIGO_DATABASE_AUTH_TOKEN` and drop `sqld`) or run a replicated `sqld`
  primary/replica topology with failover in front. UniGo needs only an HTTP
  endpoint URL — no code changes.
- **Do not use embedded-replica mode behind a round-robin LB** for multiple
  instances: replicas sync on an interval and cross-instance read-your-writes
  is not immediate. Use remote mode for HA; embedded replica is for
  single-instance low-latency reads (see [docs/architecture.md](../../docs/architecture.md#41-storage-modes)).
- Back up the database: for local `sqld`, back up the `sqld-data` volume (or
  use its admin tools); for Turso use `turso db dump` / point-in-time restore.
  Backups, upgrades and security checklists are in
  [docs/deployment.md](../../docs/deployment.md).
