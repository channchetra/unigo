// UniGo load test using autocannon.
//
// Prerequisites:
//   npm install --no-save autocannon
//   node benchmarks/setup.mjs        # creates a bench user + /bench link
//   node benchmarks/load.mjs
//
// Env: BASE_URL (default http://localhost:3000), LINK_PATH (default /bench),
//      OUT (default benchmarks/results/unigo-load.json)
import autocannon from "autocannon";
import fs from "node:fs";

const BASE = (process.env.BASE_URL || "http://localhost:3000").replace(/\/$/, "");
const LINK_PATH = process.env.LINK_PATH || "/bench";
const OUT = process.env.OUT || new URL("./results/unigo-load.json", import.meta.url).pathname;

// Warm up the link cache + DB connection path.
for (let i = 0; i < 25; i++) {
  const r = await fetch(BASE + LINK_PATH, { redirect: "manual" });
  await r.text();
}

const scenarios = [];
const add = (name, group, path, headers, connections, duration) =>
  scenarios.push({ name, group, path, headers, connections, duration });

for (const c of [1, 10, 50, 100, 200]) {
  add(`tracked c=${c}`, "tracked", LINK_PATH, {}, c, c === 200 ? 8 : 10);
}
for (const c of [1, 10, 50, 100, 200]) {
  add(`no-track c=${c}`, "no-track", LINK_PATH, { "unigo-no-track": "1" }, c, c === 200 ? 8 : 10);
}
add("health c=1", "health", "/health", {}, 1, 8);
add("health c=50", "health", "/health", {}, 50, 8);

const results = [];
for (const s of scenarios) {
  process.stdout.write(`running ${s.name} ... `);
  const r = await autocannon({
    url: BASE + s.path,
    method: "GET",
    connections: s.connections,
    duration: s.duration,
    headers: s.headers,
    pipelining: 1,
  });
  const row = {
    name: s.name,
    group: s.group,
    connections: s.connections,
    duration_s: s.duration,
    rps_avg: Math.round(r.requests.average),
    rps_min: r.requests.min,
    rps_max: r.requests.max,
    total_requests: r.requests.total,
    latency_ms_mean: r.latency.mean,
    latency_ms_p50: r.latency.p50,
    latency_ms_p90: r.latency.p90,
    latency_ms_p97_5: r.latency.p97_5,
    latency_ms_p99: r.latency.p99,
    latency_ms_p99_9: r.latency.p99_9,
    latency_ms_max: r.latency.max,
    non2xx: r.non2xx,
    errors: r.errors,
    timeouts: r.timeouts,
    statuses: r.statusCodeStats || {},
    throughput_kb_s: Math.round((r.throughput.average / 1024) * 10) / 10,
  };
  results.push(row);
  console.log(
    `${row.rps_avg} req/s, p50=${row.latency_ms_p50}ms p99=${row.latency_ms_p99}ms, errors=${row.errors}, statuses=${JSON.stringify(row.statuses)}`
  );
}

fs.writeFileSync(OUT, JSON.stringify(results, null, 2));
console.log("saved", OUT);
