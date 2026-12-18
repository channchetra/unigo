// Measure UniGo first-hit (cache-cold: DB lookup + cache fill + click tracking)
// vs second-hit (cache-warm) latency for freshly created links.
import http from "node:http";
import fs from "node:fs";

const state = JSON.parse(fs.readFileSync(new URL("./bench-state.json", import.meta.url), "utf8"));
const BASE = "http://localhost:3000";
let cookie = "";

function req(method, path, { headers = {}, form } = {}) {
  return new Promise((resolve, reject) => {
    const h = { ...headers };
    if (cookie) h.Cookie = cookie;
    let body = null;
    if (form) { body = new URLSearchParams(form).toString(); h["Content-Type"] = "application/x-www-form-urlencoded"; h["Content-Length"] = Buffer.byteLength(body); }
    const t0 = performance.now();
    const r = http.request(BASE + path, { method, headers: h, agent: keepAlive }, (res) => {
      if (res.headers["set-cookie"]) {
        const parts = (Array.isArray(res.headers["set-cookie"]) ? res.headers["set-cookie"] : [res.headers["set-cookie"]]).map(c => c.split(";")[0]);
        for (const p of parts) { if (p.startsWith("unigo_session=")) cookie = p; }
      }
      const ttfb = performance.now() - t0;
      res.resume();
      res.on("end", () => resolve({ status: res.statusCode, ttfb, location: res.headers.location || "" }));
    });
    r.on("error", reject);
    if (body) r.write(body);
    r.end();
  });
}

const keepAlive = new http.Agent({ keepAlive: true, maxSockets: 1 });
const login = await req("POST", "/login", { form: { email: state.email, password: state.password, next: "" } });
if (login.status !== 303) throw new Error("login failed " + login.status);

// Warm the connection with unrelated requests
await req("GET", "/health");
await req("GET", "/health");

const cold = [], warm = [];
const ts = Date.now().toString(36);
for (let i = 0; i < 12; i++) {
  const key = `cold-${ts}-${i}`;
  const c = await req("POST", `/${state.ws}/links`, { form: { url: `https://example.com/${key}`, domain: "localhost:3000", key, title: `Cold ${i}`, mode: "create" }, headers: { "HX-Request": "true" } });
  if (c.status !== 200) throw new Error("create failed " + c.status);
  const first = await req("GET", `/${key}`);
  if (first.status !== 302) throw new Error("first hit " + first.status);
  const second = await req("GET", `/${key}`);
  if (second.status !== 302) throw new Error("second hit " + second.status);
  cold.push(first.ttfb);
  warm.push(second.ttfb);
}
keepAlive.destroy();
const stats = (a) => { const s = [...a].sort((x, y) => x - y); const p = q => s[Math.min(s.length - 1, Math.ceil(q * s.length) - 1)]; return { n: s.length, min: +s[0].toFixed(2), p50: +p(0.5).toFixed(2), p95: +p(0.95).toFixed(2), max: +s[s.length - 1].toFixed(2), mean: +(s.reduce((x, y) => x + y, 0) / s.length).toFixed(2) }; };
const out = { cache_cold_ttfb_ms: stats(cold), cache_warm_ttfb_ms: stats(warm) };
console.log(JSON.stringify(out, null, 2));
const OUT = process.env.OUT || new URL("./results/unigo-cache-cold-vs-warm.json", import.meta.url).pathname;
fs.writeFileSync(OUT, JSON.stringify(out, null, 2));

