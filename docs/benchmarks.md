# Speed benchmarks

Measured redirect latency and throughput of **UniGo** compared with hosted
public short-link services and Dub's infrastructure. All numbers below were
measured on **2026-12-18** from Phnom Penh, Cambodia; raw results and scripts
are in [`benchmarks/`](../benchmarks/).

> **Fairness summary:** UniGo was tested locally (loopback via Docker Desktop,
> ~0 ms network RTT); public services were tested over the internet from
> Cambodia. Raw numbers therefore include WAN latency for hosted services. To
> separate network distance from server work we also report **cold TCP connect**
> (≈ 1 RTT) and a rough **estimated processing** figure
> (`warm p50 TTFB − cold TCP connect`). Every service is compared on the same
> client machine and harness.

---

## TL;DR

| Service | Warm TTFB p50 | Warm TTFB p95 | Warm TTFB p99 | Cold TTFB (new conn.) | Est. processing¹ | Throughput tested |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| **UniGo local — tracked redirect** | **1.50 ms** | 2.51 ms | 3.04 ms | 4.73 ms | **~0.19 ms** | **2,407–2,546 req/s** (c=10–200, 0 errors) |
| **UniGo local — no-track redirect** | **1.08 ms** | 1.96 ms | 3.06 ms | 3.92 ms | **~0 ms** | **6,200–7,063 req/s** (c=10–200, 0 errors) |
| TinyURL | 67.92 ms | 84.81 ms | 92.20 ms | 170.29 ms | ~15.4 ms | n/a (sequential) |
| is.gd | 286.09 ms | 295.10 ms | 437.26 ms | 422.36 ms | ~244 ms | n/a (sequential) |
| spoo.me | 295.97 ms | 329.14 ms | 412.51 ms | 417.85 ms | ~253 ms | n/a (sequential) |
| clck.ru | 271.30 ms | 338.67 ms | 1,054.35 ms | 1,181.36 ms | ~0 ms* | n/a (sequential) |
| Dub (`dub.sh` / `dub.link`) | **not measurable** — Vercel Security Checkpoint (403/429) blocks automated clients from this network | | | | | |
| Dub website `dub.co` (reference only — full HTML page, not a redirect) | 57.53 ms | 71.55 ms | 74.13 ms | 190.88 ms | ~1.5 ms | n/a |

¹ Rough: warm keep-alive p50 TTFB minus cold TCP connect time (≈ 1 RTT).
\* clck.ru: cold connect (~278 ms) is larger than warm p50 due to route/jitter,
so the estimate clamps to 0 — its warm latency is essentially one RTT to Russia.

- UniGo's own processing is **sub-millisecond**; even with an added regional
  RTT (20–50 ms in-region, 50–150 ms inter-region) a self-hosted UniGo near
  your users beats or matches the slowest hosted shorteners, and you control
  the placement.
- Compared with the fastest public service measured (TinyURL, ~68 ms warm /
  ~15 ms estimated processing from Phnom Penh), **UniGo's redirect processing
  is roughly two orders of magnitude faster locally** and it keeps full
  attribution analytics on every tracked click.
- Hosted **Dub could not be fairly measured** from this network: its short
  domains (`dub.sh`, `dub.link`) sit behind a Vercel Security Checkpoint.
  `curl` with a browser User-Agent returned **HTTP 403 Forbidden** on every
  path; default `curl` received **HTTP 429** with `X-Vercel-Mitigation:
  challenge`. A real browser passes the JS challenge and lands on
  `https://dub.co/links?dub_id=…`, so the observed browser time is dominated by
  the challenge page, not Dub's redirect logic. For reference, Dub's Vercel
  edge served `dub.co` (a full Next.js HTML page) with ~57 ms warm TTFB from
  Phnom Penh (HKG edge; TCP connect ~56 ms, TLS ~110 ms, cold TTFB ~191 ms).
  We did not invent a Dub redirect number. To compare directly, run this
  benchmark from a network where Dub's short domain is not challenged, or
  self-host Dub (Next.js + Postgres/MySQL + Redis + Tinybird) and point the
  latency script at your own Dub link.

---

## Test environment

| Item | Value |
| --- | --- |
| CPU | 12th Gen Intel Core i7-12700 (12 cores / 20 threads) |
| RAM | 31.7 GB |
| OS | Windows 11 Pro |
| Runtime | Docker Desktop 29.8.2 (Linux containers) |
| UniGo | `unigo:latest` release build, `docker compose` stack with **Valkey** connected, libSQL local mode |
| Client | Node.js v24.19.0; autocannon 9.0.0 for load; Node `http`/`https` for sequential tests |
| Location | Phnom Penh, Cambodia (AS132599) |
| UniGo target | `GET http://localhost:3000/bench` → `302 https://example.com/bench?unigo_id=…` (link with click tracking; `unigo-no-track: 1` disables tracking for the no-track test) |

### What UniGo does per redirect

- **Tracked redirect** (default): look up link in Valkey cache (or libSQL on
  cache miss) → `UPDATE links SET clicks = clicks + 1 …` in libSQL (single
  serialized worker thread) → push a `ClickEvent` to the Valkey list for batch
  insertion → `302` with merged UTM/query params and `unigo_id`.
- **No-track** (`unigo-no-track: 1`, bots, or `?bot`): cache lookup + `302`, no
  click counter write and no click event.

---

## 1. UniGo load test (autocannon)

Each scenario ran 8–10 seconds after 25 warm-up requests; cache warm (link in
Valkey). **0 errors / 0 timeouts** in every scenario; all redirect responses
were `302` (and `/health` `200`).

### 1.1 Tracked redirect (Valkey cache + libSQL click counter + queue)

| Concurrency | Avg req/s | Mean | p50 | p90 | p97.5 | p99 | Max |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 762 | 0.91 ms | 1 ms | 1 ms | 2 ms | 3 ms | 39 ms |
| 10 | 2,512 | 3.48 ms | 3 ms | 4 ms | 7 ms | 31 ms | 102 ms |
| 50 | 2,546 | 19.13 ms | 16 ms | 23 ms | 74 ms | 94 ms | 138 ms |
| 100 | 2,529 | 39.01 ms | 33 ms | 63 ms | 107 ms | 124 ms | 174 ms |
| 200 | 2,407 | 82.53 ms | 71 ms | 130 ms | 177 ms | 277 ms | 504 ms |

The tracked path plateaus at **~2.5k req/s** (≈ 2.5k click-counter writes/sec)
on a single container with embedded libSQL. The bottleneck is the synchronous
per-click `UPDATE` serialized through the single libSQL worker, not HTTP
handling; latency rises with concurrency while throughput stays flat.

### 1.2 No-track redirect (cache hit + `302` only)

| Concurrency | Avg req/s | Mean | p50 | p90 | p97.5 | p99 | Max |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 1,031 | 0.28 ms | 0 ms | 1 ms | 1 ms | 2 ms | 182 ms |
| 10 | 6,200 | 1.16 ms | 1 ms | 2 ms | 2 ms | 3 ms | 13 ms |
| 50 | **7,063** | 6.58 ms | 6 ms | 9 ms | 11 ms | 13 ms | 45 ms |
| 100 | 7,016 | 13.77 ms | 13 ms | 19 ms | 23 ms | 26 ms | 128 ms |
| 200 | 6,474 | 30.42 ms | 29 ms | 42 ms | 50 ms | 56 ms | 417 ms |

The pure redirect path reaches **~7,000 req/s** at c=50–100 with single-digit
millisecond p50 and **zero errors**, through Docker Desktop port-forwarding on
Windows. On a Linux host this path is typically faster still. (`c=1` is limited
by the single-connection client round-trip, not the server.)

### 1.3 `/health` (DB `SELECT 1` + cache status)

| Concurrency | Avg req/s | p50 | p99 |
| ---: | ---: | ---: | ---: |
| 1 | 911 | 0 ms | 2 ms |
| 50 | 6,916 | 7 ms | 14 ms |

### 1.4 Cache-cold vs cache-warm first hit

For 12 freshly created links (first hit misses Valkey and does a libSQL lookup
+ cache fill + click tracking; second hit is cached):

| Measurement | min | p50 | p95 | mean |
| --- | ---: | ---: | ---: | ---: |
| Cache-cold first hit (keep-alive) | 1.49 ms | **1.86 ms** | 2.25 ms | 1.84 ms |
| Cache-warm second hit | 1.28 ms | **1.56 ms** | 2.37 ms | 1.65 ms |

A cache miss costs only ~0.3 ms extra locally thanks to embedded libSQL.

---

## 2. Sequential warm latency vs public shorteners

Method: 5 cold connections (fresh TCP+TLS) then 5 warm-up + N keep-alive
sequential GETs (no redirect following), measuring time to response headers
(TTFB). Public short links were created for `https://example.com/` via each
service's public tool/API on 2026-12-18.

| Target | Status | Warm p50 | Warm p95 | Warm p99 | Warm mean | Cold TCP connect | Cold TLS | Cold TTFB | Cold total |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| UniGo local (tracked) | 302 | 1.50 ms | 2.51 ms | 3.04 ms | 1.66 ms | 1.31 ms | — | 4.73 ms | 4.87 ms |
| UniGo local (no-track) | 302 | 1.08 ms | 1.96 ms | 3.06 ms | 1.22 ms | 1.18 ms | — | 3.92 ms | 3.98 ms |
| TinyURL | 301 | 67.92 ms | 84.81 ms | 92.20 ms | 69.66 ms | 52.53 ms | 107.70 ms | 170.29 ms | 170.49 ms |
| is.gd | 301 | 286.09 ms | 295.10 ms | 437.26 ms | 290.90 ms | 42.14 ms | 128.56 ms | 422.36 ms | 422.60 ms |
| spoo.me | 302 | 295.97 ms | 329.14 ms | 412.51 ms | 299.72 ms | 43.33 ms | 98.14 ms | 417.85 ms | 418.07 ms |
| clck.ru | 302 | 271.30 ms | 338.67 ms | 1,054.35 ms | 313.43 ms | 277.54 ms | 818.88 ms | 1,181.36 ms | 1,181.97 ms |
| `dub.co` (website reference, 200 HTML) | 200 | 57.53 ms | 71.55 ms | 74.13 ms | 60.18 ms | 56.00 ms | 109.90 ms | 190.88 ms | 425.60 ms |

Notes from the run:

- **v.gd** returned `200 OK` HTML ("v.gd – Shortened URL") rather than a 3xx
  redirect, so it was excluded from redirect comparisons.
- **Dub short domains**: `curl` (browser UA) returned `403 Forbidden` and
  default `curl` `429 Too Many Requests` with `X-Vercel-Mitigation: challenge`
  for `dub.sh/` and `dub.link/` (and candidate paths). A real browser solves
  the Vercel Security Checkpoint and finishes on
  `https://dub.co/links?dub_id=…`. The final page load is fast (~51–60 ms TTFB
  from Phnom Penh to Vercel's HKG edge) but that is the destination dashboard,
  not a measured redirect response, so it is not presented as Dub's redirect
  latency.
- Cold `clck.ru` was slow from Cambodia (TCP connect ~278 ms, TLS ~819 ms,
  first TTFB ~1.18 s); warm requests are ~271 ms p50 with p99 spikes >1 s.
- `is.gd` / `spoo.me` show ~285–300 ms warm TTFB despite ~42 ms TCP connect —
  their backend processing/edge path is slow from this location in repeated
  sampling (curl confirmed the same 0.28–0.31 s warm TTFB after a ~0.57 s cold
  first request).

### Estimated processing overhead

`warm p50 TTFB − cold TCP connect` (rough; cold connect ≈ 1 RTT):

| Target | Warm p50 | − TCP connect (≈ RTT) | ≈ Processing / origin overhead |
| --- | ---: | ---: | ---: |
| UniGo local (tracked) | 1.50 ms | 1.31 ms | **~0.2 ms** |
| UniGo local (no-track) | 1.08 ms | 1.18 ms | **~0 ms** |
| TinyURL | 67.92 ms | 52.53 ms | ~15 ms |
| is.gd | 286.09 ms | 42.14 ms | ~244 ms |
| spoo.me | 295.97 ms | 43.33 ms | ~253 ms |
| clck.ru | 271.30 ms | 277.54 ms | ~0 ms (RTT-dominated; jittery) |
| `dub.co` (website reference) | 57.53 ms | 56.00 ms | ~1.5 ms (edge-cached HTML) |

Interpretation:

- TinyURL and `dub.co` are the fastest hosted endpoints from Phnom Penh: both
  are served from nearby edges (TCP RTT ~52–56 ms, warm TTFB ~58–68 ms).
  TinyURL still appears to spend ~15 ms beyond the RTT; `dub.co`'s cached HTML
  is near-instant at the edge, but Dub's actual redirect endpoint is
  WAF-challenged for automated clients.
- is.gd / spoo.me are slow (~0.29 s warm; ~0.42 s cold) from this vantage point
  even though their edge RTT is ~42 ms.
- clck.ru is dominated by ~270 ms RTT to its infrastructure.
- **UniGo local**: sub-millisecond processing; p50 1.1–1.5 ms and ~7k req/s
  (no-track) / ~2.5k req/s (tracked) on this laptop, with all analytics and
  13 MB GeoIP index included in a 77 MB RSS process.

---

## 3. Footprint & efficiency

| Metric | Value |
| --- | ---: |
| Docker image (`unigo:latest`, includes pinned 13 MB ipverse GeoIP index) | 201 MB |
| UniGo container memory (idle/after tests, includes GeoIP + libSQL + Valkey client) | 76.9 MiB |
| Valkey container memory | 8.1 MiB |
| Click queue backlog after load tests (`LLEN unigo:clicks`) | 0 (flusher drained) |
| Errors/timeouts across all UniGo load scenarios | 0 |

---

## 4. What this means for real deployments

1. **Network dominates for any hosted service.** A short link served from a
   distant region pays at least 1 RTT + TLS handshake (`1.5–2+ RTT`, i.e.
   tens to hundreds of ms) before any redirect logic runs. Self-hosting UniGo
   near your users (or using a CDN/LB in front of HA instances) puts the
   redirect edge close to them; with Valkey cache hits the server work is
   sub-millisecond.
2. **Tracked vs no-track is the UniGo tuning knob.** The synchronous
   click-counter `UPDATE` limits tracked redirects to ~2.5k req/s per
   instance in this test. The pure redirect path is ~7k req/s and scales
   horizontally in the HA topology (stateless UniGo + Caddy LB + shared
   remote libSQL + shared Valkey). If you need >2.5k tracked clicks/sec per
   instance, batch click counters (for example via Valkey and periodic
   flushing) or run more instances with remote libSQL (note: remote writes
   add network RTT, so benchmark your DB region).
3. **Cache misses are cheap.** Even cold hits are only ~0.3 ms slower
   locally, so link creation/updates propagate almost immediately.
4. **Hosted Dub comparison caveat.** Dub's hosted short domain was blocked by
   Vercel's bot checkpoint from Cambodia, so no fair redirect number could be
   measured here. Dub's stack is a Next.js app on Vercel with Redis/Tinybird,
   which has excellent edge presence (as `dub.co`'s ~57 ms warm TTFB shows),
   but it is a much heavier stack to self-host than UniGo's single binary. For
   an apples-to-apples Dub comparison, run `benchmarks/latency.mjs` from a
   network that can reach a Dub short link without a challenge, or self-host
   Dub and compare against your own URL via `TARGETS`.

---

## 5. Reproduce

```bash
# 1) Start UniGo locally (fresh data recommended for clean timings)
cp .env.example .env
docker compose up -d --build

# 2) Install the load generator and create a bench account + /bench link (once per fresh DB)
npm install --no-save autocannon
node benchmarks/setup.mjs

# 3) Throughput/latency under concurrency (writes benchmarks/results/unigo-load.json)
node benchmarks/load.mjs

# 4) Cache-cold vs cache-warm (writes benchmarks/results/unigo-cache-cold-vs-warm.json)
node benchmarks/cold-cache.mjs

# 5) Sequential warm + cold-connection comparison (writes benchmarks/results/public-latency.json)
node benchmarks/latency.mjs
```

Raw data from the run above:

- [`benchmarks/results/unigo-load.json`](../benchmarks/results/unigo-load.json)
- [`benchmarks/results/public-latency.json`](../benchmarks/results/public-latency.json)
- [`benchmarks/results/unigo-cache-cold-vs-warm.json`](../benchmarks/results/unigo-cache-cold-vs-warm.json)

Caveats: results are from one machine/network snapshot (Phnom Penh, Windows
Docker Desktop); public-service latency varies with routing, time of day and
rate limiting; hosted services may throttle repeated automated requests. The
public short links used (`tinyurl.com/yqp7ct`, `is.gd/AG3Hwv`, `spoo.me/a1nTBl`,
`clck.ru/9Z93u`) were created for `https://example.com/` on 2026-12-18 and may
expire — create new links and pass them via `TARGETS` for a fresh run.
