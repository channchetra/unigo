# UniGo benchmarks

Reproducible scripts behind [docs/benchmarks.md](../docs/benchmarks.md).

## 1. Load test (throughput + latency under concurrency)

Requires a running UniGo stack (Docker Compose) and Node 18+:

```bash
npm install --no-save autocannon      # or: npm install -g autocannon
node benchmarks/setup.mjs             # registers a bench user + /bench link on localhost:3000
node benchmarks/load.mjs              # autocannon: tracked / no-track / health, 1→200 connections
```

Results are written to `benchmarks/results/unigo-load.json`.

- **tracked** = normal redirect: Valkey cache hit + atomic click counter UPDATE
  in libSQL + click event pushed to Valkey.
- **no-track** (`unigo-no-track: 1`) = cache hit + `302` only (no DB write, no
  click event) — the pure redirect path.
- **health** = `/health` (DB `SELECT 1` + cache status).

## 2. Sequential warm latency + cold connection (UniGo vs public shorteners)

```bash
node benchmarks/setup.mjs             # if not already done
node benchmarks/latency.mjs
```

The script measures, for every target:

1. **Cold connection** (5 requests, fresh TCP+TLS): TCP connect, TLS handshake,
   TTFB, total.
2. **Warm keep-alive** (N sequential requests over one connection): TTFB
   p50/p95/p99/mean at response headers.

Default targets: local UniGo (`/bench` tracked and no-track), TinyURL, is.gd,
spoo.me, clck.ru, and `dub.co` (reference only, not a redirect — see
[docs/benchmarks.md](../docs/benchmarks.md) for why hosted Dub's short domain
could not be measured from this network). The public short links were created
for `https://example.com/` on 2026-12-18 and may expire; create your own and
pass them via `TARGETS`:

```bash
TARGETS='[{"name":"TinyURL","url":"https://tinyurl.com/…","n":60}]' node benchmarks/latency.mjs
```

Results are written to `benchmarks/results/public-latency.json`.

## 3. Cache-cold vs cache-warm (UniGo)

```bash
node benchmarks/cold-cache.mjs
```

Creates 12 fresh links and measures first-hit (cache miss → libSQL lookup +
cache fill + click tracking) vs second-hit (cache hit) TTFB. Results are written
to `benchmarks/results/unigo-cache-cold-vs-warm.json`.

## Notes

- All measurements include the client machine, Docker Desktop port
  forwarding and the OS network stack. Localhost numbers are not WAN numbers —
  subtract network RTT for hosted services when comparing raw figures.
- Do not run load tests against public shorteners; keep public comparisons
  sequential and low-volume as the script does.
- Always test on your own hardware and region if latency matters for your
  deployment.
