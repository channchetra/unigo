// Sequential warm keep-alive + cold-connection latency benchmark for UniGo
// and public short-link services. Uses only Node core modules.
//
// Usage:
//   node benchmarks/setup.mjs        # creates local /bench link
//   node benchmarks/latency.mjs
//
// Override the targets with TARGETS='[{"name":"My link","url":"https://…"}]'
// (n = sample count, headers = optional request headers).
// Note: public short links used by default were created for https://example.com/
// on 2026-12-18 and may expire; recreate your own for fresh comparisons.
import http from "node:http";
import https from "node:https";
import fs from "node:fs";

const UA =
  "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const BASE_HEADERS = {
  "User-Agent": UA,
  Accept: "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
  "Accept-Language": "en-US,en;q=0.9",
};
const BASE = process.env.BASE_URL || "http://localhost:3000";

const DEFAULT_TARGETS = [
  { name: "UniGo local (tracked redirect)", url: `${BASE}/bench`, n: 100, kind: "redirect" },
  { name: "UniGo local (no-track redirect)", url: `${BASE}/bench`, n: 100, kind: "redirect", headers: { "unigo-no-track": "1" } },
  { name: "TinyURL", url: "https://tinyurl.com/yqp7ct", n: 60, kind: "redirect" },
  { name: "is.gd", url: "https://is.gd/AG3Hwv", n: 60, kind: "redirect" },
  { name: "spoo.me", url: "https://spoo.me/a1nTBl", n: 60, kind: "redirect" },
  { name: "clck.ru", url: "https://clck.ru/9Z93u", n: 60, kind: "redirect" },
  { name: "Dub website dub.co (reference, not a redirect)", url: "https://dub.co/", n: 20, kind: "page" },
];
const targets = process.env.TARGETS ? JSON.parse(process.env.TARGETS) : DEFAULT_TARGETS;
const OUT = process.env.OUT || new URL("./results/public-latency.json", import.meta.url).pathname;

function getLib(u) { return u.protocol === "https:" ? https : http; }

function oneRequest(url, { agent, headers = {} }) {
  return new Promise((resolve, reject) => {
    const lib = getLib(url);
    const t0 = performance.now();
    const marks = { t0 };
    let socketSeen = false;
    const req = lib.request(url, { method: "GET", agent, headers: { ...BASE_HEADERS, ...headers } }, (res) => {
      marks.ttfb = performance.now();
      const status = res.statusCode;
      const location = res.headers.location || "";
      res.resume();
      res.on("end", () => {
        marks.end = performance.now();
        resolve({
          status,
          location,
          connect_ms: marks.connect !== undefined ? marks.connect - t0 : 0,
          tls_ms: marks.secure !== undefined ? marks.secure - t0 : 0,
          ttfb_ms: marks.ttfb - t0,
          total_ms: marks.end - t0,
        });
      });
    });
    req.on("socket", (socket) => {
      if (!socketSeen && socket.connecting) {
        socketSeen = true;
        socket.once("connect", () => { marks.connect = performance.now(); });
        if (url.protocol === "https:") socket.once("secureConnect", () => { marks.secure = performance.now(); });
      } else if (!socketSeen) {
        socketSeen = true;
        marks.connect = t0; // reused keep-alive socket
        if (url.protocol === "https:") marks.secure = t0;
      }
    });
    req.on("error", reject);
    req.setTimeout(20000, () => req.destroy(new Error("timeout")));
    req.end();
  });
}

function stats(values) {
  const s = [...values].sort((a, b) => a - b);
  const pick = (q) => s[Math.min(s.length - 1, Math.max(0, Math.ceil(q * s.length) - 1))];
  const mean = s.reduce((a, b) => a + b, 0) / s.length;
  return {
    min: +s[0].toFixed(2),
    p50: +pick(0.5).toFixed(2),
    p95: +pick(0.95).toFixed(2),
    p99: +pick(0.99).toFixed(2),
    max: +s[s.length - 1].toFixed(2),
    mean: +mean.toFixed(2),
  };
}

const results = [];
for (const t of targets) {
  const url = new URL(t.url);
  const cold = [];
  for (let i = 0; i < 5; i++) cold.push(await oneRequest(url, { agent: false, headers: t.headers }));
  const lib = getLib(url);
  const agent = new lib.Agent({ keepAlive: true, maxSockets: 1, maxFreeSockets: 1, keepAliveMsecs: 30000 });
  for (let i = 0; i < 5; i++) await oneRequest(url, { agent, headers: t.headers });
  const warm = [];
  for (let i = 0; i < t.n; i++) warm.push(await oneRequest(url, { agent, headers: t.headers }));
  agent.destroy();

  const warmTtfb = stats(warm.map((r) => r.ttfb_ms));
  const warmTotal = stats(warm.map((r) => r.total_ms));
  const coldConnect = stats(cold.map((r) => r.connect_ms || 0));
  const coldTls = stats(cold.map((r) => r.tls_ms || 0));
  const coldTtfb = stats(cold.map((r) => r.ttfb_ms));
  const coldTotal = stats(cold.map((r) => r.total_ms));
  const row = {
    name: t.name,
    url: t.url,
    kind: t.kind || "redirect",
    n: t.n,
    statuses: [...new Set(warm.map((r) => r.status))],
    okStatuses: warm.every((r) => r.status >= 200 && r.status < 400),
    locations: [...new Set(warm.map((r) => r.location).filter(Boolean))].slice(0, 2),
    warm_ttfb_ms: warmTtfb,
    warm_total_ms: warmTotal,
    sequential_rate_rps: +(1000 / warmTotal.mean).toFixed(1),
    cold: { connect_ms: coldConnect, tls_ms: coldTls, ttfb_ms: coldTtfb, total_ms: coldTotal },
    // Rough estimate: warm p50 TTFB minus one TCP RTT (cold connect time).
    est_processing_ms: Math.max(0, +(warmTtfb.p50 - coldConnect.p50).toFixed(2)),
  };
  results.push(row);
  console.log(
    `${t.name}: warm p50=${warmTtfb.p50} p95=${warmTtfb.p95} p99=${warmTtfb.p99} ms | cold connect=${coldConnect.p50} tls=${coldTls.p50} ttfb=${coldTtfb.p50} ms | status=${row.statuses.join("/")}`
  );
}

fs.writeFileSync(OUT, JSON.stringify(results, null, 2));
console.log("saved", OUT);
