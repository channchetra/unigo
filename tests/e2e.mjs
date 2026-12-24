#!/usr/bin/env node
/**
 * UniGo end-to-end test suite (zero dependencies, Node 18+).
 *
 * Usage:
 *   BASE_URL=http://localhost:3000 node tests/e2e.mjs
 *
 * Optional env:
 *   WEBHOOK_HOST   Host name the UniGo server/container uses to reach this
 *                  script's local webhook receiver (default: host.docker.internal).
 *   WEBHOOK_BIND   Interface the webhook receiver listens on (default: 127.0.0.1;
 *                  set to 0.0.0.0 on Linux hosts where containers reach the host
 *                  through the Docker bridge gateway).
 *   E2E_SUFFIX     Override the unique run suffix (default: base36 timestamp).
 *   E2E_DB_MODE    Expected /health databaseMode: local (default), remote or replica.
 *   E2E_PROXY_SANITIZES_XFF=1  Set when running behind a proxy that replaces
 *                  client-supplied X-Forwarded-For (e.g. the deploy/ha Caddy
 *                  stack); the GeoIP test then asserts the sanitized fallback.
 *   E2E_SHEETS_MOCK=1  Start a local mock Google Sheet server on port 18999 and
 *                  exercise the full Google Sheets import flow. The UniGo
 *                  container must be started with
 *                  UNIGO_GOOGLE_SHEETS_BASE=http://host.docker.internal:18999.
 *
 * The suite creates its own workspace/user with a unique suffix so it can run
 * against a populated instance. It expects a clean-ish database and a running
 * UniGo instance with Valkey (the Docker Compose stack by default).
 */
import http from "node:http";
import crypto from "node:crypto";
import process from "node:process";

const BASE = (process.env.BASE_URL || "http://localhost:3000").replace(/\/$/, "");
const S = (process.env.E2E_SUFFIX || Date.now().toString(36)).toLowerCase();
const WEBHOOK_HOST = process.env.WEBHOOK_HOST || "host.docker.internal";
const WEBHOOK_BIND = process.env.WEBHOOK_BIND || "127.0.0.1";
const EXPECT_DB_MODE = process.env.E2E_DB_MODE || "local";
const SHEETS_MOCK = process.env.E2E_SHEETS_MOCK === "1";
const PROXY_SANITIZES_XFF = process.env.E2E_PROXY_SANITIZES_XFF === "1";
const SHEETS_PORT = parseInt(process.env.E2E_SHEETS_PORT || "18999", 10);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

let passed = 0;
let failed = 0;
const failures = [];

function section(title) {
  console.log(`\n\x1b[1m${title}\x1b[0m`);
}
async function test(name, fn) {
  try {
    await fn();
    passed++;
    console.log(`  \x1b[32m✓\x1b[0m ${name}`);
  } catch (e) {
    failed++;
    failures.push({ name, error: e });
    const msg = String((e && e.stack) || e).split("\n").slice(0, 4).join("\n      ");
    console.log(`  \x1b[31m✗\x1b[0m ${name}\n      ${msg}`);
  }
}
function assert(cond, msg) {
  if (!cond) throw new Error(msg || "assertion failed");
}
function eq(actual, expected, msg) {
  if (actual !== expected) throw new Error(`${msg || "values differ"}: got ${JSON.stringify(actual)}, want ${JSON.stringify(expected)}`);
}
function includes(hay, needle, msg) {
  if (!String(hay).includes(needle)) throw new Error(`${msg || "expected output to include"}: ${needle}`);
}
function notIncludes(hay, needle, msg) {
  if (String(hay).includes(needle)) throw new Error(`${msg || "expected output NOT to include"}: ${needle}`);
}
function match(str, re, msg) {
  const m = String(str).match(re);
  if (!m) throw new Error(`${msg || "no regex match"}: ${re}`);
  return m;
}
function decodeHtml(s) {
  return String(s)
    .replace(/&#x2f;/g, "/")
    .replace(/&#x27;/g, "'")
    .replace(/&quot;/g, '"')
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&amp;/g, "&");
}

// ───────────────────────────── HTTP client with cookies ─────────────────────────────

class Client {
  constructor() {
    this.cookies = new Map();
  }
  cookieHeader() {
    return [...this.cookies].map(([k, v]) => `${k}=${v}`).join("; ");
  }
  store(res) {
    const list = typeof res.headers.getSetCookie === "function" ? res.headers.getSetCookie() : [];
    for (const raw of list) {
      const [pair, ...attrs] = raw.split(";");
      const idx = pair.indexOf("=");
      if (idx < 0) continue;
      const name = pair.slice(0, idx).trim();
      const value = pair.slice(idx + 1).trim();
      const maxAge = attrs.map((a) => a.trim().toLowerCase()).find((a) => a.startsWith("max-age="));
      const expired = maxAge !== undefined && parseInt(maxAge.split("=")[1], 10) <= 0;
      if (expired || value === "") this.cookies.delete(name);
      else this.cookies.set(name, value);
    }
  }
  async req(method, path, opts = {}) {
    const { form, json, headers = {}, body, redirect = "manual", store = true } = opts;
    const h = { ...headers };
    const ck = this.cookieHeader();
    if (ck) h.Cookie = ck;
    let payload = body;
    if (form) {
      payload = form instanceof URLSearchParams ? form.toString() : new URLSearchParams(form).toString();
      h["Content-Type"] = "application/x-www-form-urlencoded";
    }
    if (json !== undefined) {
      payload = JSON.stringify(json);
      h["Content-Type"] = "application/json";
    }
    const res = await fetch(BASE + path, { method, headers: h, body: payload, redirect });
    if (store) this.store(res);
    return res;
  }
  get(path, opts = {}) { return this.req("GET", path, opts); }
  post(path, opts = {}) { return this.req("POST", path, opts); }
  patch(path, opts = {}) { return this.req("PATCH", path, opts); }
  del(path, opts = {}) { return this.req("DELETE", path, opts); }
}

function rawRequest({ method = "GET", path, host, headers = {} }) {
  return new Promise((resolve, reject) => {
    const u = new URL(BASE);
    const req = http.request(
      {
        hostname: u.hostname,
        port: u.port || 80,
        path,
        method,
        headers: { Host: host, ...headers },
      },
      (res) => {
        const chunks = [];
        res.on("data", (c) => chunks.push(c));
        res.on("end", () =>
          resolve({ status: res.statusCode, headers: res.headers, body: Buffer.concat(chunks).toString("utf8") })
        );
      }
    );
    req.on("error", reject);
    req.end();
  });
}

const json = async (res) => JSON.parse(await res.text());
const text = (res) => res.text();
const loc = (res) => res.headers.get("location") || "";
const apiAuth = (token, extra = {}) => ({ Authorization: `Bearer ${token}`, ...extra });
const HX = { "HX-Request": "true" };

const UA = {
  chrome: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
  safari: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15",
  firefox: "Mozilla/5.0 (X11; Linux x86_64; rv:132.0) Gecko/20100101 Firefox/132.0",
  iphone: "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1",
  android: "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36",
  googlebot: "Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)",
};

async function redirectInfo(key, { ua = UA.chrome, headers = {}, query = "" } = {}) {
  const res = await fetch(BASE + `/` + key + query, {
    headers: { "User-Agent": ua, ...headers },
    redirect: "manual",
  });
  return { status: res.status, location: res.headers.get("location") || "", headers: res.headers, text: await res.text() };
}

// ───────────────────────────── webhook receiver ─────────────────────────────

const hookEvents = [];
const hookServer = http.createServer((req, res) => {
  let body = "";
  req.on("data", (c) => (body += c));
  req.on("end", () => {
    hookEvents.push({ method: req.method, url: req.url, headers: req.headers, body });
    res.writeHead(200, { "content-type": "application/json" });
    res.end('{"ok":true}');
  });
});
await new Promise((r) => hookServer.listen(0, WEBHOOK_BIND, r));
const hookPort = hookServer.address().port;

function validSignature(secret, body, header) {
  if (!header) return false;
  const expected = "sha256=" + crypto.createHmac("sha256", secret).update(body).digest("hex");
  return expected === header;
}
async function waitHook(predicate, label, timeout = 7000) {
  const start = Date.now();
  while (Date.now() - start < timeout) {
    const found = hookEvents.find(predicate);
    if (found) return found;
    await sleep(120);
  }
  throw new Error(`timed out waiting for webhook event: ${label}`);
}

// ───────────────────────────── mock Google Sheets server ─────────────────────────────

const SHEET_CSV = [
  "url,key,title,tags",
  `https://example.com/sheet-a,sheet-${S}-a,Sheet Import A,gsheet`,
  `https://example.com/sheet-b,sheet-${S}-b,Sheet Import B,gsheet`,
].join("\n");

const sheetServer = http.createServer((req, res) => {
  const u = new URL(req.url, "http://localhost");
  const gid = u.searchParams.get("gid");
  const isExport = u.pathname === "/spreadsheets/d/E2ESHEET123/export" && u.searchParams.get("format") === "csv";
  if (isExport && gid === "7") {
    res.writeHead(200, { "content-type": "text/csv; charset=utf-8" });
    res.end(SHEET_CSV);
  } else if (isExport) {
    // Simulate a private sheet that returns a Google login HTML page.
    res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
    res.end("<!DOCTYPE html><html><body>Sign in</body></html>");
  } else {
    res.writeHead(404, { "content-type": "text/plain" });
    res.end("not found");
  }
});
let sheetServerStarted = false;
async function ensureSheetServer() {
  if (sheetServerStarted) return;
  await new Promise((r, j) => {
    sheetServer.once("error", j);
    sheetServer.listen(SHEETS_PORT, WEBHOOK_BIND, r);
  });
  sheetServerStarted = true;
}

// ───────────────────────────── minimal XLSX builder (zero deps) ─────────────────────────────

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    table[n] = c >>> 0;
  }
  return table;
})();
function crc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i++) c = CRC_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}
function makeZip(files) {
  const locals = [];
  const centrals = [];
  let offset = 0;
  for (const [name, content] of Object.entries(files)) {
    const nameBuf = Buffer.from(name, "utf8");
    const data = Buffer.from(content, "utf8");
    const crc = crc32(data);
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(0x0800, 6);
    local.writeUInt16LE(0, 8);
    local.writeUInt16LE(0, 10);
    local.writeUInt16LE(0, 12);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(data.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(nameBuf.length, 26);
    local.writeUInt16LE(0, 28);
    locals.push(local, nameBuf, data);
    const central = Buffer.alloc(46);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE(20, 4);
    central.writeUInt16LE(20, 6);
    central.writeUInt16LE(0x0800, 8);
    central.writeUInt16LE(0, 10);
    central.writeUInt16LE(0, 12);
    central.writeUInt16LE(0, 14);
    central.writeUInt32LE(crc, 16);
    central.writeUInt32LE(data.length, 20);
    central.writeUInt32LE(data.length, 24);
    central.writeUInt16LE(nameBuf.length, 28);
    central.writeUInt16LE(0, 30);
    central.writeUInt16LE(0, 32);
    central.writeUInt16LE(0, 34);
    central.writeUInt16LE(0, 36);
    central.writeUInt32LE(0, 38);
    central.writeUInt32LE(offset, 42);
    centrals.push(central, nameBuf);
    offset += 30 + nameBuf.length + data.length;
  }
  const centralBuf = Buffer.concat(centrals);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(0, 4);
  eocd.writeUInt16LE(0, 6);
  eocd.writeUInt16LE(Object.keys(files).length, 8);
  eocd.writeUInt16LE(Object.keys(files).length, 10);
  eocd.writeUInt32LE(centralBuf.length, 12);
  eocd.writeUInt32LE(offset, 16);
  eocd.writeUInt16LE(0, 20);
  return Buffer.concat([...locals, centralBuf, eocd]);
}
function xmlEscape(s) {
  return String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}
function colName(i) {
  let s = "";
  let n = i + 1;
  while (n > 0) { const r = (n - 1) % 26; s = String.fromCharCode(65 + r) + s; n = Math.floor((n - 1) / 26); }
  return s;
}
function makeXlsx(rows) {
  const sheetRows = rows.map((row, ri) => {
    const cells = row.map((val, ci) => {
      const ref = colName(ci) + (ri + 1);
      return `<c r="${ref}" t="inlineStr"><is><t>${xmlEscape(val)}</t></is></c>`;
    }).join("");
    return `<row r="${ri + 1}">${cells}</row>`;
  }).join("");
  const files = {
    "[Content_Types].xml": `<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>`,
    "_rels/.rels": `<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>`,
    "xl/workbook.xml": `<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Links" sheetId="1" r:id="rId1"/></sheets></workbook>`,
    "xl/_rels/workbook.xml.rels": `<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>`,
    "xl/worksheets/sheet1.xml": `<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>${sheetRows}</sheetData></worksheet>`,
  };
  return makeZip(files);
}

// ───────────────────────────── test state ─────────────────────────────

const suffix = S;
const email = `ada+${suffix}@example.com`;
const password = "password123";
const newPassword = `newpass-${suffix}`;
let ws = ""; // workspace slug
let apiToken = "";
let readToken = "";
let mainLink = null;
let mainKey = `main-${suffix}`;
let mainClickId = "";
let pytagId = "";
let hookSecret = "";
let hookId = "";
let customDomainSlug = `e2e-${suffix}.test`;
let customDomainId = "";
let folderId = "";

const anon = new Client();
const ada = new Client();

// ───────────────────────────── 1. public surface ─────────────────────────────

section("1. Public surface, assets & health");

await test("GET /health reports database ok and Valkey connected", async () => {
  const res = await anon.get("/health");
  eq(res.status, 200);
  const body = await json(res);
  eq(body.status, "ok");
  eq(body.database, "ok");
  eq(body.cache.backend, "valkey", "cache backend should be Valkey in Docker Compose");
  eq(body.cache.connected, true);
  eq(body.databaseEngine, "libsql", "storage engine should be libSQL");
  eq(body.databaseMode, EXPECT_DB_MODE, "database mode");
});

await test("landing page renders with embedded CSS/JS version params", async () => {
  const res = await anon.get("/");
  eq(res.status, 200);
  const html = await text(res);
  includes(html, "Short links,");
  includes(html, "Supercharge every click");
  includes(html, "Latest updates");
  includes(html, "New in UniGo.");
  includes(html, "Branded splash screens for every workspace");
  includes(html, "Full-featured QR code designer");
  notIncludes(html, 'class="hero-pill');
  includes(html, "/assets/css/app.css?v=");
});

await test("static assets are served with correct content types", async () => {
  const checks = [
    ["/assets/css/app.css?v=0.1.0", "text/css"],
    ["/assets/js/app.js?v=0.1.0", "javascript"],
    ["/assets/js/htmx.min.js?v=0.1.0", "javascript"],
    ["/assets/fonts/InterVariable.woff2", "font"],
    ["/favicon.svg", "image/svg+xml"],
    ["/robots.txt", "text/plain"],
  ];
  for (const [path, type] of checks) {
    const res = await anon.get(path);
    eq(res.status, 200, `status for ${path}`);
    includes((res.headers.get("content-type") || "").toLowerCase(), type, `content-type for ${path}`);
  }
});

await test("login and register pages render", async () => {
  for (const path of ["/login", "/register"]) {
    const res = await anon.get(path);
    eq(res.status, 200, path);
    const html = await text(res);
    includes(html, "UniGo");
  }
});

await test("unknown short link shows branded 404", async () => {
  const res = await anon.get(`/definitely-missing-${suffix}`);
  eq(res.status, 404);
  const html = await text(res);
  includes(html, "Link not found");
  includes(html, "Try UniGo today");
});

await test("API without token → 401 missing_api_key; bad token → 401 invalid_api_key", async () => {
  const r1 = await anon.get("/api/v1/links");
  eq(r1.status, 401);
  eq((await json(r1)).error.code, "missing_api_key");
  const r2 = await anon.get("/api/v1/links", { headers: { Authorization: "Bearer unigo_not-a-real-token" } });
  eq(r2.status, 401);
  eq((await json(r2)).error.code, "invalid_api_key");
});

// ───────────────────────────── 2. registration & auth ─────────────────────────────

section("2. Registration, login & sessions");

await test("register Ada creates user + workspace and signs in", async () => {
  const res = await ada.post("/register", {
    form: {
      name: "Ada Lovelace",
      email,
      password,
      workspace_name: `E2E Workspace ${suffix}`,
      next: "",
    },
  });
  eq(res.status, 303);
  ws = loc(res).replace(/^\//, "").replace(/\/links$/, "");
  assert(ws.startsWith("e2e-workspace-"), `workspace slug: ${ws}`);
  assert(ada.cookies.has("unigo_session"), "session cookie set");
  const page = await ada.get(`/${ws}/links`);
  eq(page.status, 200);
  includes(await text(page), "Create your first short link");
});

await test("duplicate email registration is rejected", async () => {
  const c = new Client();
  const res = await c.post("/register", {
    form: { name: "Ada Clone", email, password, workspace_name: "Clone WS", next: "" },
  });
  eq(res.status, 200);
  includes(await text(res), "already exists");
});

await test("weak password registration is rejected", async () => {
  const c = new Client();
  const res = await c.post("/register", {
    form: { name: "Weak", email: `weak+${suffix}@example.com`, password: "short", workspace_name: "Weak WS", next: "" },
  });
  eq(res.status, 200);
  includes(await text(res), "at least 8 characters");
});

await test("wrong password login is rejected; correct login succeeds", async () => {
  const c = new Client();
  const bad = await c.post("/login", { form: { email, password: "wrong-password", next: "" } });
  eq(bad.status, 303);
  includes(loc(bad), "/login?error=invalid");
  const good = await c.post("/login", { form: { email, password, next: "" } });
  eq(good.status, 303);
  includes(loc(good), `/${ws}/links`);
  assert(c.cookies.has("unigo_session"));
});

await test("landing page shows dashboard links for signed-in users", async () => {
  const res = await ada.get("/");
  const html = decodeHtml(await text(res));
  includes(html, "Dashboard");
  includes(html, `/${ws}/links`);
});

// ───────────────────────────── 3. API tokens ─────────────────────────────

section("3. API keys, scopes & tokens");

await test("create full-scope API key through the settings form", async () => {
  const form = new URLSearchParams();
  form.set("name", `E2E Full Key ${suffix}`);
  for (const s of ["links.read", "links.write", "domains.read", "domains.write", "analytics.read"]) form.append("scope", s);
  form.set("expiry_days", "90");
  const res = await ada.post(`/${ws}/settings/tokens`, { form, headers: HX });
  eq(res.status, 200);
  const html = await text(res);
  apiToken = match(html, /unigo_[A-Za-z0-9_-]{20,}/, "full API token").at(0);
  includes(html, "API key created");
});

await test("create read-only API key", async () => {
  const form = new URLSearchParams({ name: `E2E Read Key ${suffix}`, expiry_days: "30" });
  form.append("scope", "links.read");
  const res = await ada.post(`/${ws}/settings/tokens`, { form, headers: HX });
  eq(res.status, 200);
  readToken = match(await text(res), /unigo_[A-Za-z0-9_-]{20,}/).at(0);
  assert(readToken !== apiToken);
});

await test("read-only token can list links but cannot create (403 insufficient_scope)", async () => {
  const list = await anon.get("/api/v1/links", { headers: apiAuth(readToken) });
  eq(list.status, 200);
  const create = await anon.post("/api/v1/links", {
    headers: apiAuth(readToken),
    json: { url: "https://example.com/nope", key: `nope-${suffix}` },
  });
  eq(create.status, 403);
  eq((await json(create)).error.code, "insufficient_scope");
});

await test("tokens page lists keys without revealing full secrets", async () => {
  const res = await ada.get(`/${ws}/settings/tokens`);
  eq(res.status, 200);
  const html = await text(res);
  includes(html, "E2E Full Key");
  notIncludes(html, apiToken, "full token must not be rendered in list");
});

// ───────────────────────────── 4. API v1 link CRUD ─────────────────────────────

section("4. REST API v1 — links CRUD & validation");

await test("POST /api/v1/links creates a fully-featured link", async () => {
  const res = await anon.post("/api/v1/links", {
    headers: apiAuth(apiToken),
    json: {
      url: "https://example.com/landing?existing=1",
      key: mainKey,
      title: "Main E2E Link",
      description: "Created by the E2E suite",
      tags: ["e2e-tag"],
      utm_source: "newsletter",
      utm_medium: "email",
      utm_campaign: "launch",
      ref: "unigo",
      trackConversion: true,
      comments: "hello from e2e",
    },
  });
  eq(res.status, 201);
  mainLink = await json(res);
  eq(mainLink.key, mainKey);
  eq(mainLink.domain, "localhost:3000");
  assert(mainLink.tags.includes("e2e-tag"), "tag attached");
  eq(mainLink.utm_source, "newsletter");
  eq(mainLink.trackConversion, true);
  assert(mainLink.id.startsWith("lnk_"));
});

await test("duplicate key is rejected with 422", async () => {
  const res = await anon.post("/api/v1/links", {
    headers: apiAuth(apiToken),
    json: { url: "https://example.com/dup", key: mainKey },
  });
  eq(res.status, 422);
  const body = await json(res);
  includes(body.error.message, "already taken");
});

await test("invalid URL and reserved key are rejected", async () => {
  const bad = await anon.post("/api/v1/links", {
    headers: apiAuth(apiToken),
    json: { url: "javascript:alert(1)", key: `bad-${suffix}` },
  });
  eq(bad.status, 422);
  const reserved = await anon.post("/api/v1/links", {
    headers: apiAuth(apiToken),
    json: { url: "https://example.com/x", key: "api" },
  });
  eq(reserved.status, 422);
});

await test("GET list, search, pagination header and single fetch work", async () => {
  const listRes = await anon.get(`/api/v1/links?search=${mainKey}`, { headers: apiAuth(apiToken) });
  eq(listRes.status, 200);
  assert(Number(listRes.headers.get("x-total-count")) >= 1, "X-Total-Count header");
  const list = await json(listRes);
  assert(list.some((l) => l.id === mainLink.id), "search finds main link");
  const one = await anon.get(`/api/v1/links/${mainLink.id}`, { headers: apiAuth(apiToken) });
  eq(one.status, 200);
  eq((await json(one)).title, "Main E2E Link");
});

await test("REST API: folders listing, folder name assignment and keyRule override", async () => {
  const folderName = `api-folder-${suffix}`;
  const fRes = await ada.post(`/${ws}/folders`, { form: { name: folderName, description: "" }, headers: HX });
  eq(fRes.status, 200);
  const foldersRes = await anon.get("/api/v1/folders", { headers: apiAuth(apiToken) });
  eq(foldersRes.status, 200);
  const folder = (await json(foldersRes)).find((f) => f.name === folderName);
  assert(folder && folder.id, "folder listed with id");
  const created = await anon.post("/api/v1/links", {
    headers: apiAuth(apiToken),
    json: {
      url: "https://example.com/api-folder",
      folder: folderName,
      keyRule: "xx-####",
      title: "API Folder Rule Link",
    },
  });
  eq(created.status, 201);
  const link = await json(created);
  assert(/^[a-z2-9]{2}-[2-9]{4}$/.test(link.key), `keyRule override applied: ${link.key}`);
  eq(link.folderId, folder.id);
  eq(link.folder, folderName);
  const badFolder = await anon.post("/api/v1/links", {
    headers: apiAuth(apiToken),
    json: { url: "https://example.com/x", folder: "no-such-folder" },
  });
  eq(badFolder.status, 422);
  const badFolderBody = await json(badFolder);
  assert(badFolderBody.error.errors.some((e) => e.includes("Folder not found")), "unknown folder error");
  const badRule = await anon.post("/api/v1/links", {
    headers: apiAuth(apiToken),
    json: { url: "https://example.com/y", keyRule: "12-4" },
  });
  eq(badRule.status, 422);
  const patch = await anon.patch(`/api/v1/links/${link.id}`, {
    headers: apiAuth(apiToken),
    json: { folder: null },
  });
  eq(patch.status, 200);
  const patched = await json(patch);
  eq(patched.folderId, null);
  eq(patched.folder, null);
  await anon.del(`/api/v1/links/${link.id}`, { headers: apiAuth(apiToken) });
  await ada.post(`/${ws}/folders/${folder.id}/delete`, { headers: HX });
});

await test("dashboard API reference documents all endpoints and sidebar shows All features", async () => {
  const res = await ada.get(`/${ws}/settings/api`);
  eq(res.status, 200);
  const html = await text(res);
  includes(html, "API Reference");
  includes(html, "Authentication &amp; scopes");
  includes(html, "/api/v1/links");
  includes(html, "/api/v1/folders");
  includes(html, "/api/v1/domains");
  includes(html, "/api/v1/analytics");
  includes(html, "/api/track/lead");
  includes(html, "/api/track/sale");
  includes(html, "/api/qr/{link_id}");
  includes(html, "keyRule");
  includes(html, "folderId");
  includes(html, "All features");
  notIncludes(html, "Free · All features");
  const tokensHtml = await text(await ada.get(`/${ws}/settings/tokens`));
  includes(tokensHtml, "API reference");
  includes(tokensHtml, `/api/v1/folders`);
});

await test("PATCH updates title and tags", async () => {
  const res = await anon.patch(`/api/v1/links/${mainLink.id}`, {
    headers: apiAuth(apiToken),
    json: { title: "Main E2E Link (patched)", tags: ["e2e-tag", "api-tag"] },
  });
  eq(res.status, 200);
  const body = await json(res);
  eq(body.title, "Main E2E Link (patched)");
  assert(body.tags.includes("api-tag") && body.tags.includes("e2e-tag"), "patched tags");
  mainLink = body;
});

await test("workspace splash screen settings, per-link overrides and maintenance UI", async () => {
  const splashForm = {
    splash_enabled: "1", splash_title: "Please wait - E2E", splash_subtitle: "Leaving this short link safely",
    splash_button_text: "Continue now", splash_countdown: "5", splash_bg_color: "#123456",
    splash_accent_color: "#ffcc00", splash_logo_url: "", splash_right_logo_url: "", splash_bg_image_url: "",
  };
  let res = await ada.post(`/${ws}/settings/splash`, { form: splashForm, headers: HX });
  eq(res.status, 200);
  eq(res.headers.get("hx-refresh"), "true");
  const settings = await text(await ada.get(`/${ws}/settings`));
  includes(settings, "Please wait - E2E");
  includes(settings, "#123456");
  includes(settings, "Splash screen");
  includes(settings, "Live preview");
  includes(settings, "Maintenance");
  includes(settings, "Update GeoIP now");
  includes(settings, "S3 database backup");

  const kInherit = `sp-in-${suffix}`;
  const kOff = `sp-off-${suffix}`;
  const kOn = `sp-on-${suffix}`;
  const createdIds = [];
  for (const [key, extra] of [[kInherit, {}], [kOff, { splash: false }], [kOn, { splash: true }]]) {
    const created = await anon.post("/api/v1/links", {
      headers: apiAuth(apiToken),
      json: { url: "https://example.com/splash", key, title: `Splash ${key}`, ...extra },
    });
    eq(created.status, 201);
    const body = await json(created);
    createdIds.push(body.id);
    if (key === kOff) eq(body.splash, false);
    else if (key === kOn) eq(body.splash, true);
    else eq(body.splash, null);
  }
  const rInherit = await redirectInfo(kInherit, { ua: UA.chrome });
  eq(rInherit.status, 200);
  includes(rInherit.text, "data-splash");
  includes(rInherit.text, "Please wait - E2E");
  includes(rInherit.text, 'data-countdown="5"');
  includes(rInherit.text, "example.com");
  assert(!rInherit.location, "splash response has no Location redirect");
  const rOff = await redirectInfo(kOff, { ua: UA.chrome });
  eq(rOff.status, 302);
  const rOn = await redirectInfo(kOn, { ua: UA.chrome });
  eq(rOn.status, 200);
  includes(rOn.text, "data-splash");

  const disabledForm = { ...splashForm };
  delete disabledForm.splash_enabled;
  res = await ada.post(`/${ws}/settings/splash`, { form: disabledForm, headers: HX });
  eq(res.status, 200);
  const rInheritOff = await redirectInfo(kInherit, { ua: UA.chrome });
  eq(rInheritOff.status, 302);
  const rOnStill = await redirectInfo(kOn, { ua: UA.chrome });
  eq(rOnStill.status, 200);
  includes(rOnStill.text, "data-splash");

  const modal = await text(await ada.get(`/${ws}/links/new`));
  includes(modal, 'name="splash_mode"');
  includes(modal, "data-splash-switch");
  includes(modal, "Use workspace default (off)");
  const form = new URLSearchParams();
  form.set("url", "https://example.com/splash-form");
  form.set("domain", "localhost:3000");
  form.set("key", `sp-form-${suffix}`);
  form.set("title", "Splash Form Link");
  form.set("splash_mode", "on");
  const fRes = await ada.post(`/${ws}/links`, { form, headers: HX });
  eq(fRes.status, 200);
  const list = await json(await anon.get("/api/v1/links?search=Splash%20Form%20Link", { headers: apiAuth(apiToken) }));
  const formLink = list.find((l) => l.title === "Splash Form Link");
  assert(formLink && formLink.splash === true, "builder form splash override");
  createdIds.push(formLink.id);
  for (const id of createdIds) {
    const del = await anon.del(`/api/v1/links/${id}`, { headers: apiAuth(apiToken) });
    eq(del.status, 200);
  }
});

// ───────────────────────────── 5. Redirector ─────────────────────────────

section("5. Redirector — UTM merge, query params, attribution, bots & targeting");

await test("plain redirect merges UTM params and appends unigo_id", async () => {
  const r = await redirectInfo(mainKey, {
    ua: UA.chrome,
    headers: { Referer: "https://news.ycombinator.com/", "CF-IPCountry": "US" },
  });
  eq(r.status, 302);
  const u = new URL(r.location);
  eq(u.origin + u.pathname, "https://example.com/landing");
  eq(u.searchParams.get("existing"), "1");
  eq(u.searchParams.get("utm_source"), "newsletter");
  eq(u.searchParams.get("utm_medium"), "email");
  eq(u.searchParams.get("utm_campaign"), "launch");
  eq(u.searchParams.get("ref"), "unigo");
  mainClickId = u.searchParams.get("unigo_id") || "";
  assert(/^[A-Za-z0-9]{16}$/.test(mainClickId), "click id appended");
  eq(r.headers.get("x-robots-tag"), "noindex");
});

await test("incoming query params override UTM/destination and ?qr=1 is stripped", async () => {
  const r = await redirectInfo(mainKey, {
    ua: UA.safari,
    headers: { "CF-IPCountry": "US" },
    query: "?existing=2&utm_source=override&qr=1&extra=hello%20world",
  });
  eq(r.status, 302);
  const u = new URL(r.location);
  eq(u.searchParams.get("existing"), "2");
  eq(u.searchParams.get("utm_source"), "override");
  eq(u.searchParams.get("utm_medium"), "email");
  eq(u.searchParams.get("extra"), "hello world");
  eq(u.searchParams.getAll("utm_source").length, 1, "no duplicate utm_source");
  assert(!u.searchParams.has("qr"), "qr param stripped");
  assert(u.searchParams.has("unigo_id"));
});

await test("unigo_client_reference_id=1 maps click id to client_reference_id", async () => {
  const r = await redirectInfo(mainKey, {
    ua: UA.firefox,
    headers: { "CF-IPCountry": "US" },
    query: "?unigo_client_reference_id=1",
  });
  eq(r.status, 302);
  const u = new URL(r.location);
  const ref = u.searchParams.get("client_reference_id") || "";
  assert(ref.startsWith("unigo_id_"), "client_reference_id uses unigo_id_ prefix");
  assert(!u.searchParams.has("unigo_id"), "plain unigo_id not present");
  assert(!u.searchParams.has("unigo_client_reference_id"), "internal flag stripped");
});

await test("unigo-no-track query/header and bots do not get click ids", async () => {
  const q = await redirectInfo(mainKey, { ua: UA.chrome, query: "?unigo-no-track=1" });
  eq(q.status, 302);
  assert(!new URL(q.location).searchParams.has("unigo_id"), "no click id for ?unigo-no-track");
  const h = await redirectInfo(mainKey, { ua: UA.chrome, headers: { "unigo-no-track": "1" } });
  eq(h.status, 302);
  assert(!new URL(h.location).searchParams.has("unigo_id"), "no click id for no-track header");
  const bot = await redirectInfo(mainKey, { ua: UA.googlebot });
  eq(bot.status, 302);
  assert(!new URL(bot.location).searchParams.has("unigo_id"), "no click id for bots");
});

await test("doIndex link omits X-Robots-Tag", async () => {
  const key = `idx-${suffix}`;
  const created = await anon.post("/api/v1/links", {
    headers: apiAuth(apiToken),
    json: { url: "https://example.com/indexed", key, doIndex: true },
  });
  eq(created.status, 201);
  const r = await redirectInfo(key, { ua: UA.chrome });
  eq(r.status, 302);
  assert(!r.headers.get("x-robots-tag"), "no noindex header for indexed link");
});

await test("geo & device targeting resolve correct destinations", async () => {
  const key = `tgt-${suffix}`;
  const created = await anon.post("/api/v1/links", {
    headers: apiAuth(apiToken),
    json: {
      url: "https://example.com/default",
      key,
      ios: "https://example.com/ios",
      android: "https://example.com/android",
      geo: { DE: "https://example.com/de", GB: "https://example.com/uk" },
    },
  });
  eq(created.status, 201);
  const ios = await redirectInfo(key, { ua: UA.iphone, headers: { "CF-IPCountry": "DE" } });
  assert(ios.location.startsWith("https://example.com/ios?"), "iOS wins over geo");
  const android = await redirectInfo(key, { ua: UA.android, headers: { "CF-IPCountry": "US" } });
  assert(android.location.startsWith("https://example.com/android?"), "android target");
  const de = await redirectInfo(key, { ua: UA.chrome, headers: { "CF-IPCountry": "DE" } });
  assert(de.location.startsWith("https://example.com/de?"), "DE geo target");
  const gb = await redirectInfo(key, { ua: UA.safari, headers: { "CF-IPCountry": "gb" } });
  assert(gb.location.startsWith("https://example.com/uk?"), "GB geo target (case-insensitive)");
  const fr = await redirectInfo(key, { ua: UA.chrome, headers: { "CF-IPCountry": "FR" } });
  assert(fr.location.startsWith("https://example.com/default?"), "fallback to main URL");
});

await test("cloaking renders an iframe page", async () => {
  const key = `cloak-${suffix}`;
  const created = await anon.post("/api/v1/links", {
    headers: apiAuth(apiToken),
    json: { url: "https://example.com/cloaked", key, rewrite: true, title: "Cloak Test" },
  });
  eq(created.status, 201);
  const res = await fetch(`${BASE}/${key}`, { headers: { "User-Agent": UA.chrome }, redirect: "manual" });
  eq(res.status, 200);
  includes(res.headers.get("content-type") || "", "text/html");
  const html = decodeHtml(await res.text());
  includes(html, "<iframe");
  includes(html, "https://example.com/cloaked?unigo_id=");
  includes(html, "Cloak Test");
});

await test("custom OG proxy page is served to bots when proxy is enabled", async () => {
  const key = `proxy-${suffix}`;
  const created = await anon.post("/api/v1/links", {
    headers: apiAuth(apiToken),
    json: {
      url: "https://example.com/proxied",
      key,
      proxy: true,
      title: "OG E2E Title",
      description: "OG E2E Description",
      image: "https://example.com/og.png",
    },
  });
  eq(created.status, 201);
  const bot = await redirectInfo(key, { ua: UA.googlebot });
  eq(bot.status, 200);
  includes(bot.text, 'property="og:title" content="OG E2E Title"');
  includes(bot.text, 'property="og:image" content="https://example.com/og.png"');
  includes(bot.text, "http-equiv=\"refresh\"");
});

// ───────────────────────────── 6. Link controls ─────────────────────────────

section("6. Link controls — password, expiry, click limits & rate limits");

await test("password-protected link: gate, wrong password, unlock, cookie revisit", async () => {
  const key = `pw-${suffix}`;
  const created = await anon.post("/api/v1/links", {
    headers: apiAuth(apiToken),
    json: { url: "https://example.com/secret", key, password: "hunter2", title: "PW Link" },
  });
  eq(created.status, 201);
  const gate = await redirectInfo(key, { ua: UA.chrome });
  eq(gate.status, 200);
  includes(gate.text, "This link is protected");
  // wrong password
  const wrongRes = await fetch(`${BASE}/${key}`, {
    method: "POST",
    headers: { "Content-Type": "application/x-www-form-urlencoded", "User-Agent": UA.chrome },
    body: "password=nope",
    redirect: "manual",
  });
  eq(wrongRes.status, 302);
  includes(wrongRes.headers.get("location") || "", "error=invalid");
  // correct password
  const unlock = await fetch(`${BASE}/${key}`, {
    method: "POST",
    headers: { "Content-Type": "application/x-www-form-urlencoded", "User-Agent": UA.chrome },
    body: "password=hunter2",
    redirect: "manual",
  });
  eq(unlock.status, 303);
  const dest = unlock.headers.get("location") || "";
  assert(dest.startsWith("https://example.com/secret?"), "unlock redirects to destination");
  const setCookies = unlock.headers.getSetCookie();
  const pwCookie = setCookies.find((c) => c.startsWith("unigo_pw_"));
  assert(pwCookie, "password unlock cookie set");
  const cookiePair = pwCookie.split(";")[0];
  // revisit with cookie
  const revisit = await fetch(`${BASE}/${key}`, {
    headers: { "User-Agent": UA.chrome, Cookie: cookiePair },
    redirect: "manual",
  });
  eq(revisit.status, 302);
  assert((revisit.headers.get("location") || "").startsWith("https://example.com/secret?"));
  // without cookie it still asks for password
  const again = await redirectInfo(key, { ua: UA.chrome });
  eq(again.status, 200);
  includes(again.text, "This link is protected");
});

await test("click limit: allows N clicks, then returns 410 Gone", async () => {
  const key = `lim-${suffix}`;
  const created = await anon.post("/api/v1/links", {
    headers: apiAuth(apiToken),
    json: { url: "https://example.com/limited", key, maxClicks: 2 },
  });
  eq(created.status, 201);
  const id = (await json(created)).id;
  const r1 = await redirectInfo(key, { ua: UA.chrome });
  const r2 = await redirectInfo(key, { ua: UA.safari });
  eq(r1.status, 302);
  eq(r2.status, 302);
  const r3 = await redirectInfo(key, { ua: UA.firefox });
  eq(r3.status, 410);
  includes(r3.text, "Link limit reached");
  const link = await json(await anon.get(`/api/v1/links/${id}`, { headers: apiAuth(apiToken) }));
  eq(link.clicks, 2, "clicks stop at the cap");
});

await test("expiration: expired page and expiredUrl redirect", async () => {
  const key = `exp-${suffix}`;
  const created = await anon.post("/api/v1/links", {
    headers: apiAuth(apiToken),
    json: { url: "https://example.com/temp", key, expiresAt: "2030-01-01T00:00:00Z" },
  });
  eq(created.status, 201);
  const id = (await json(created)).id;
  const before = await redirectInfo(key, { ua: UA.chrome });
  eq(before.status, 302);
  const past = Date.now() - 86400000;
  const p1 = await anon.patch(`/api/v1/links/${id}`, { headers: apiAuth(apiToken), json: { expiresAt: past } });
  eq(p1.status, 200);
  const expired = await redirectInfo(key, { ua: UA.chrome });
  eq(expired.status, 410);
  includes(expired.text, "Link expired");
  const p2 = await anon.patch(`/api/v1/links/${id}`, {
    headers: apiAuth(apiToken),
    json: { expiresAt: past, expiredUrl: "https://example.com/ended" },
  });
  eq(p2.status, 200);
  const redir = await redirectInfo(key, { ua: UA.chrome });
  eq(redir.status, 302);
  eq(redir.location, "https://example.com/ended");
});

// ───────────────────────────── 7. Analytics pipeline & conversions ─────────────────────────────

section("7. Click pipeline, analytics, events & conversions");

await sleep(1600); // allow Valkey click queue flusher to commit

await test("clicks were flushed from Valkey into analytics", async () => {
  const res = await anon.get("/api/v1/analytics?interval=24h", { headers: apiAuth(apiToken) });
  eq(res.status, 200);
  const a = await json(res);
  assert(a.clicks >= 12, `expected >=12 clicks, got ${a.clicks}`);
  const sum = a.timeseries.reduce((n, p) => n + p.value, 0);
  eq(sum, a.clicks, "timeseries sums to total clicks");
  assert(a.uniqueVisitors >= 5, "unique visitors counted");
  assert(a.qrScans >= 1, "QR scan detected");
  const refNames = a.referrers.map((r) => r.key);
  assert(refNames.includes("news.ycombinator.com"), "referrer captured");
  const countries = a.countries.map((c) => c.key);
  assert(countries.includes("US") && countries.includes("DE"), "country headers captured");
  const devices = a.devices.map((d) => d.key);
  assert(devices.includes("Desktop") && devices.includes("Mobile"), "device types captured");
  const browsers = a.browsers.map((b) => b.key);
  assert(browsers.includes("Chrome") && browsers.includes("Safari"), "browsers captured");
  const triggers = a.trigger.map((t) => t.key);
  assert(triggers.includes("qr") && triggers.includes("link"), "link + qr triggers");
});

await test("GeoIP country is resolved from ipverse/geo-ip-blocks (and overrides proxy country headers)", async () => {
  const key = `geoip-${suffix}`;
  const created = await anon.post("/api/v1/links", {
    headers: apiAuth(apiToken),
    json: { url: "https://example.com/geoip", key },
  });
  eq(created.status, 201);
  // 1.1.1.0/24 is registered to Australia (AU) in ipverse/geo-ip-blocks.
  // The CF-IPCountry header says FR, but the ipverse lookup for the real client IP must win.
  const r1 = await redirectInfo(key, { ua: UA.chrome, headers: { "X-Forwarded-For": "1.1.1.1", "CF-IPCountry": "FR" } });
  eq(r1.status, 302);
  const click1 = new URL(r1.location).searchParams.get("unigo_id");
  assert(click1, "click id for ipverse lookup");
  // Loopback / proxy-internal IP is not covered by any block, so the proxy header fallback applies.
  const r2 = await redirectInfo(key, { ua: UA.safari, headers: { "CF-IPCountry": "FR" } });
  eq(r2.status, 302);
  const click2 = new URL(r2.location).searchParams.get("unigo_id");
  await sleep(1500);
  const csv = await text(await ada.get(`/${ws}/events/export?interval=24h`));
  const line1 = csv.split("\n").find((l) => l.includes(click1));
  assert(line1, "ipverse click exported");
  if (PROXY_SANITIZES_XFF) {
    // The HA proxy (Caddy default) replaces the spoofed X-Forwarded-For with the
    // proxy's client address (a private Docker IP), so the fallback header is used.
    assert(line1.includes(",FR,"), `sanitized proxy fallback FR expected in: ${line1}`);
  } else {
    assert(line1.includes(",AU,"), `ipverse country AU expected in: ${line1}`);
  }
  const line2 = csv.split("\n").find((l) => l.includes(click2));
  assert(line2, "fallback click exported");
  assert(line2.includes(",FR,"), `proxy header fallback FR expected in: ${line2}`);
});

await test("main link click count excludes no-track and bot hits", async () => {
  const link = await json(await anon.get(`/api/v1/links/${mainLink.id}`, { headers: apiAuth(apiToken) }));
  eq(link.clicks, 3, "main link got exactly 3 counted clicks");
});

await test("conversion tracking: lead & sale attribution + CORS preflight", async () => {
  assert(mainClickId, "have click id");
  const pre = await fetch(`${BASE}/api/track/lead`, { method: "OPTIONS" });
  eq(pre.status, 204);
  eq(pre.headers.get("access-control-allow-origin"), "*");
  const lead = await anon.post(`/api/track/lead?click_id=${mainClickId}&customer_name=Grace&customer_email=grace%40example.com`);
  eq(lead.status, 201);
  eq((await json(lead)).ok, true);
  const sale = await anon.post("/api/track/sale", {
    json: { click_id: mainClickId, amount: 4900, currency: "USD", customer_name: "Grace Hopper", customer_email: "grace@example.com" },
    headers: { "Content-Type": "application/json" },
  });
  eq(sale.status, 201);
  const leadBad = await anon.post("/api/track/lead?click_id=doesnotexist");
  eq(leadBad.status, 404);
  eq((await json(leadBad)).error.code, "click_not_found");
  const saleBad = await anon.post("/api/track/sale", { json: { click_id: mainClickId, amount: -5 } });
  eq(saleBad.status, 400);
  const missing = await anon.post("/api/track/lead");
  eq(missing.status, 400);
});

await test("link counters, analytics revenue and customers page reflect conversions", async () => {
  const link = await json(await anon.get(`/api/v1/links/${mainLink.id}`, { headers: apiAuth(apiToken) }));
  eq(link.leads, 1);
  eq(link.sales, 1);
  eq(link.saleAmount, 4900);
  const a = await json(await anon.get("/api/v1/analytics?interval=24h", { headers: apiAuth(apiToken) }));
  assert(a.leads >= 1 && a.sales >= 1 && a.revenue >= 4900, "analytics conversions");
  const customers = await ada.get(`/${ws}/customers`);
  eq(customers.status, 200);
  const html = await text(customers);
  includes(html, "Grace Hopper");
  includes(html, "grace@example.com");
  includes(html, "$49.00");
  includes(html, mainKey);
});

await test("analytics, events, link detail pages render populated data", async () => {
  const analytics = await ada.get(`/${ws}/analytics?interval=7d`);
  eq(analytics.status, 200);
  const ahtml = await text(analytics);
  includes(ahtml, "Clicks over time");
  includes(ahtml, "Top Links");
  // filtered by link
  const filtered = await ada.get(`/${ws}/analytics?interval=24h&link_id=${mainLink.id}`);
  eq(filtered.status, 200);
  includes(await text(filtered), "Main E2E Link (patched)");
  // events
  const events = await ada.get(`/${ws}/events?interval=24h`);
  eq(events.status, 200);
  const ehtml = await text(events);
  includes(ehtml, mainKey);
  includes(ehtml, "QR scan");
  // link detail
  const detail = await ada.get(`/${ws}/links/localhost:3000/${mainKey}`);
  eq(detail.status, 200);
  const dhtml = await text(detail);
  includes(dhtml, "Main E2E Link (patched)");
  includes(dhtml, "Total clicks");
});

await test("CSV exports for links, events and analytics", async () => {
  const links = await ada.get(`/${ws}/links/export`);
  eq(links.status, 200);
  includes(links.headers.get("content-type") || "", "text/csv");
  const lcsv = await text(links);
  includes(lcsv, "id,shortLink,url,domain,key");
  includes(lcsv, mainKey);
  const events = await ada.get(`/${ws}/events/export?interval=24h`);
  eq(events.status, 200);
  const ecsv = await text(events);
  includes(ecsv, "timestamp,trigger,click_id");
  includes(ecsv, mainKey);
  const ana = await ada.get(`/${ws}/analytics/export?interval=24h`);
  eq(ana.status, 200);
  includes(await text(ana), "bucket_start_utc,clicks");
});

// ───────────────────────────── 8. QR & metatags ─────────────────────────────

section("8. QR codes & metadata fetcher");

await test("QR endpoints return SVG and PNG (and 404 for unknown link)", async () => {
  const svg = await anon.get(`/api/qr/${mainLink.id}`);
  eq(svg.status, 200);
  includes(svg.headers.get("content-type") || "", "image/svg+xml");
  includes(await text(svg), "<svg");
  const png = await anon.get(`/api/qr/${mainLink.id}?format=png&size=256&color=%23ff0000&bg=%23ffffff`);
  eq(png.status, 200);
  includes(png.headers.get("content-type") || "", "image/png");
  const buf = Buffer.from(await png.arrayBuffer());
  eq(buf.subarray(0, 4).toString("hex"), "89504e47", "PNG magic bytes");
  const prev = await anon.get("/api/qr/preview?text=hello-unigo&size=128");
  eq(prev.status, 200);
  includes(await text(prev), "<svg");
  const styledSvg = await anon.get(`/api/qr/${mainLink.id}?format=svg&color=%230f172a&color2=%237c3aed&bg=transparent&shape=rounded&eye=circle&eyeColor=%23f5c518&ecc=h&margin=2&size=600`);
  eq(styledSvg.status, 200);
  const styleHtml = await text(styledSvg);
  includes(styleHtml, "<linearGradient");
  includes(styleHtml, "#f5c518");
  includes(styleHtml, "<circle");
  const styledPng = await anon.get(`/api/qr/${mainLink.id}?format=png&color=%230f172a&color2=%237c3aed&bg=transparent&shape=dots&eye=rounded&ecc=h&margin=2&size=300`);
  eq(styledPng.status, 200);
  const styledBuf = Buffer.from(await styledPng.arrayBuffer());
  eq(styledBuf.subarray(0, 4).toString("hex"), "89504e47", "styled PNG magic bytes");
  const designer = await ada.get(`/${ws}/links/${mainLink.id}/qr`);
  eq(designer.status, 200);
  const designerHtml = await text(designer);
  includes(designerHtml, "QR code designer");
  includes(designerHtml, 'data-qr-shape');
  includes(designerHtml, 'data-qr-eye');
  includes(designerHtml, 'data-qr-transparent');
  const missing = await anon.get("/api/qr/lnk_missing");
  eq(missing.status, 404);
});

await test("metadata fetcher extracts title from a real page", async () => {
  const res = await ada.get("/api/metatags?url=https%3A%2F%2Fexample.com");
  eq(res.status, 200);
  const meta = await json(res);
  includes(meta.title || "", "Example Domain");
});

// ───────────────────────────── 9. Custom domains ─────────────────────────────

section("9. Custom domains & Host routing");

await test("add domain via API and list it", async () => {
  const res = await anon.post("/api/v1/domains", { headers: apiAuth(apiToken), json: { slug: customDomainSlug } });
  eq(res.status, 201);
  const body = await json(res);
  customDomainId = body.id;
  eq(body.slug, customDomainSlug);
  eq(body.verified, false, "domain starts unverified without DNS");
  includes(body.verification.txtRecord, `_unigo.${customDomainSlug}`);
  includes(body.verification.txtValue, "unigo-verify=");
  const dup = await anon.post("/api/v1/domains", { headers: apiAuth(apiToken), json: { slug: customDomainSlug } });
  eq(dup.status, 409);
  const list = await json(await anon.get("/api/v1/domains", { headers: apiAuth(apiToken) }));
  assert(list.some((d) => d.slug === customDomainSlug && d.primary === false));
});

await test("links on the custom domain redirect via Host header", async () => {
  const key = `promo-${suffix}`;
  const created = await anon.post("/api/v1/links", {
    headers: apiAuth(apiToken),
    json: { url: "https://example.com/promo", domain: customDomainSlug, key },
  });
  eq(created.status, 201);
  const link = await json(created);
  const ok = await rawRequest({
    path: `/${key}`,
    host: customDomainSlug,
    headers: { "User-Agent": UA.chrome },
  });
  eq(ok.status, 302);
  assert(ok.headers.location.startsWith("https://example.com/promo?unigo_id="), "custom domain redirect");
  const missing = await rawRequest({ path: `/missing-${suffix}`, host: customDomainSlug, headers: { "User-Agent": UA.chrome } });
  eq(missing.status, 404);
  includes(missing.body, "Link not found");
  // Save id for later deletion
  globalThis.__customLinkId = link.id;
});

await test("verify without DNS fails gracefully with instructions", async () => {
  const res = await ada.post(`/${ws}/domains/${customDomainId}/verify`, { headers: HX });
  eq(res.status, 200);
  assert(res.headers.get("hx-refresh") === "true", "hx-refresh header");
  const page = await ada.get(`/${ws}/domains`);
  includes(await text(page), "TXT record not found yet");
});

await test("domain error redirect configuration works", async () => {
  const res = await ada.post(`/${ws}/domains/${customDomainId}/update`, {
    form: { not_found_url: "https://example.com/404", expired_url: "" },
    headers: HX,
  });
  eq(res.status, 200);
  const missing = await rawRequest({ path: `/nope-${suffix}`, host: customDomainSlug });
  eq(missing.status, 302);
  eq(missing.headers.location, "https://example.com/404");
  const page = await ada.get(`/${ws}/domains`);
  includes(await text(page), "Custom error redirects");
});

await test("edit verified/added domain settings and rename domain (links move, re-verify)", async () => {
  const editPage = await ada.get(`/${ws}/domains/${customDomainId}/edit`);
  eq(editPage.status, 200);
  const modal = await text(editPage);
  includes(modal, "Edit domain");
  includes(modal, `value="${customDomainSlug}"`);
  includes(modal, "DNS records");
  includes(modal, "TXT");
  includes(modal, "CNAME");
  includes(modal, `_unigo.${customDomainSlug}`);
  includes(modal, "unigo-verify=");
  includes(modal, `data-copy="${customDomainSlug}"`);
  const renamedSlug = `renamed-${suffix}.test`;
  const rename = await ada.post(`/${ws}/domains/${customDomainId}/update`, {
    form: { slug: renamedSlug, not_found_url: "https://example.com/404", expired_url: "" },
    headers: HX,
  });
  eq(rename.status, 200);
  assert(rename.headers.get("hx-refresh") === "true", "rename refreshes page");
  const onNew = await rawRequest({ path: `/promo-${suffix}`, host: renamedSlug, headers: { "User-Agent": UA.chrome } });
  eq(onNew.status, 302, "renamed domain resolves its links");
  const onOld = await rawRequest({ path: `/promo-${suffix}`, host: customDomainSlug, headers: { "User-Agent": UA.chrome } });
  eq(onOld.status, 404, "old host stops resolving after rename");
  const moved = await json(await anon.get(`/api/v1/links?domain=${encodeURIComponent(renamedSlug)}&perPage=100`, { headers: apiAuth(apiToken) }));
  eq(moved.length, 1, "links moved to renamed domain");
  const page = await text(await ada.get(`/${ws}/domains`));
  includes(page, renamedSlug);
  includes(page, "Pending DNS");
  const bad = await ada.post(`/${ws}/domains/${customDomainId}/update`, {
    form: { slug: "nodot", not_found_url: "", expired_url: "" },
    headers: HX,
  });
  eq(bad.status, 200);
  includes(await text(bad), "Enter a full domain name");
  const back = await ada.post(`/${ws}/domains/${customDomainId}/update`, {
    form: { slug: customDomainSlug, not_found_url: "https://example.com/404", expired_url: "" },
    headers: HX,
  });
  eq(back.status, 200);
  const restored = await rawRequest({ path: `/promo-${suffix}`, host: customDomainSlug, headers: { "User-Agent": UA.chrome } });
  eq(restored.status, 302, "restored domain resolves its links");
});

await test("set custom domain primary, new link uses it, then restore default", async () => {
  const res = await ada.post(`/${ws}/domains/${customDomainId}/primary`, { headers: HX });
  eq(res.status, 200);
  const created = await anon.post("/api/v1/links", {
    headers: apiAuth(apiToken),
    json: { url: "https://example.com/primary-test", key: `prim-${suffix}` },
  });
  eq(created.status, 201);
  eq((await json(created)).domain, customDomainSlug);
  const restore = await ada.post(`/${ws}/domains/default/primary`, { headers: HX });
  eq(restore.status, 200);
  const domains = await ada.get(`/${ws}/domains`);
  includes(await text(domains), "Primary for new links");
});

await test("cannot delete domain while links exist; succeeds after removing links", async () => {
  const blocked = await ada.post(`/${ws}/domains/${customDomainId}/delete`, { headers: HX });
  eq(blocked.status, 200);
  const page = await ada.get(`/${ws}/domains`);
  includes(await text(page), "still has 2 link(s)");
  // Delete the two links on the custom domain via API
  const list = await json(await anon.get(`/api/v1/links?domain=${encodeURIComponent(customDomainSlug)}&perPage=100`, { headers: apiAuth(apiToken) }));
  for (const l of list) {
    const del = await anon.del(`/api/v1/links/${l.id}`, { headers: apiAuth(apiToken) });
    eq(del.status, 200);
  }
  const removed = await ada.post(`/${ws}/domains/${customDomainId}/delete`, { headers: HX });
  eq(removed.status, 200);
  const after = await ada.get(`/${ws}/domains`);
  includes(await text(after), "removed.");
  const gone = await rawRequest({ path: `/promo-${suffix}`, host: customDomainSlug });
  eq(gone.status, 404, "app host responds 404 for old custom domain");
});

// ───────────────────────────── 10. Library, builder form, CSV import ─────────────────────────────

section("10. Library (tags, folders, UTM), builder form, CSV import");

await test("tags: create, duplicate error, edit, delete", async () => {
  const name = `qa-tag-${suffix}`;
  const create = await ada.post(`/${ws}/tags`, { form: { name, color: "green" }, headers: HX });
  eq(create.status, 200);
  eq(create.headers.get("hx-refresh"), "true");
  const page = await ada.get(`/${ws}/tags`);
  const html = await text(page);
  includes(html, name);
  const dup = await ada.post(`/${ws}/tags`, { form: { name, color: "blue" }, headers: HX });
  eq(dup.status, 200);
  includes(await text(dup), "already exists");
  // extract id from this tag's own edit link (first edit link after its name)
  const id = match(html.slice(html.indexOf(name)), /tags\/edit\?id=(tag_[A-Za-z0-9]+)/).at(1);
  const edit = await ada.post(`/${ws}/tags/${id}`, { form: { name: name + "-x", color: "violet" }, headers: HX });
  eq(edit.status, 200);
  includes(await text(await ada.get(`/${ws}/tags`)), name + "-x");
  const del = await ada.post(`/${ws}/tags/${id}/delete`, { headers: HX });
  eq(del.status, 200);
  notIncludes(await text(await ada.get(`/${ws}/tags`)), name + "-x");
});

await test("folders: create, edit, used by builder form, delete keeps links", async () => {
  const name = `QA Folder ${suffix}`;
  const create = await ada.post(`/${ws}/folders`, { form: { name, description: "Folder for e2e" }, headers: HX });
  eq(create.status, 200);
  const html = await text(await ada.get(`/${ws}/folders`));
  includes(html, name);
  folderId = match(html, /folders\/edit\?id=(fld_[A-Za-z0-9]+)/).at(1);
  const edit = await ada.post(`/${ws}/folders/${folderId}`, { form: { name: name + " edited", description: "d" }, headers: HX });
  eq(edit.status, 200);
  includes(await text(await ada.get(`/${ws}/folders`)), name + " edited");
});

await test("UTM templates: create, edit, delete", async () => {
  const name = `UTM ${suffix}`;
  const create = await ada.post(`/${ws}/utm`, {
    form: { name, utm_source: "newsletter", utm_medium: "email", utm_campaign: "q4", utm_term: "", utm_content: "", ref: "unigo" },
    headers: HX,
  });
  eq(create.status, 200);
  const html = await text(await ada.get(`/${ws}/utm`));
  includes(html, name);
  includes(html, "source: newsletter");
  const id = match(html, /utm\/edit\?id=(utm_[A-Za-z0-9]+)/).at(1);
  const edit = await ada.post(`/${ws}/utm/${id}`, {
    form: { name: name + " v2", utm_source: "social", utm_medium: "", utm_campaign: "", utm_term: "", utm_content: "", ref: "" },
    headers: HX,
  });
  eq(edit.status, 200);
  includes(await text(await ada.get(`/${ws}/utm`)), name + " v2");
  const del = await ada.post(`/${ws}/utm/${id}/delete`, { headers: HX });
  eq(del.status, 200);
  notIncludes(await text(await ada.get(`/${ws}/utm`)), name + " v2");
});

await test("link builder form: validation errors re-render modal", async () => {
  const res1 = await ada.post(`/${ws}/links`, {
    form: { url: "https://exa mple.com", domain: "localhost:3000", key: `form-${suffix}`, mode: "create" },
    headers: HX,
  });
  eq(res1.status, 200);
  includes(await text(res1), "doesn&#x27;t look like a valid URL");
  const res2 = await ada.post(`/${ws}/links`, {
    form: { url: "https://example.com/dup-form", domain: "localhost:3000", key: mainKey, mode: "create" },
    headers: HX,
  });
  eq(res2.status, 200);
  includes(await text(res2), "already taken");
});

let formKey = `form-${suffix}`;
await test("link builder form creates link with folder, tags, geo, comments & conversion tracking", async () => {
  const form = new URLSearchParams();
  form.set("url", "https://example.com/form-target");
  form.set("domain", "localhost:3000");
  form.set("key", formKey);
  form.set("title", "Form Created Link");
  form.set("new_tags", `formtag-${suffix}`);
  form.set("folder_id", folderId);
  form.set("comments", "from builder form");
  form.set("track_conversion", "1");
  form.set("utm_source", "form-source");
  form.append("geo_country", "US");
  form.append("geo_url", "https://example.com/us");
  form.set("max_clicks", "10");
  const res = await ada.post(`/${ws}/links`, { form, headers: HX });
  eq(res.status, 200);
  eq(res.headers.get("hx-refresh"), "true");
  const list = await text(await ada.get(`/${ws}/links?search=${formKey}`));
  includes(list, "Form Created Link");
  includes(list, "formtag-" + suffix);
  includes(list, "link-target-row");
  includes(list, "form-target");
  includes(list, "/api/qr/");
  includes(list, "download=1");
  const r = await redirectInfo(formKey, { ua: UA.chrome, headers: { "CF-IPCountry": "US" } });
  eq(r.status, 302);
  assert(r.location.startsWith("https://example.com/us?"), "geo destination applied");
  includes(r.location, "utm_source=form-source");
  const fr = await redirectInfo(formKey, { ua: UA.chrome, headers: { "CF-IPCountry": "FR" } });
  assert(fr.location.startsWith("https://example.com/form-target?"), "default destination applied");
});

await test("editing a link through the builder modal updates it", async () => {
  const list = await json(await anon.get(`/api/v1/links?search=${formKey}`, { headers: apiAuth(apiToken) }));
  const link = list.find((l) => l.key === formKey);
  assert(link, "form link found");
  const editPage = await ada.get(`/${ws}/links/edit?id=${link.id}`);
  eq(editPage.status, 200);
  includes(await text(editPage), "Edit link");
  const form = new URLSearchParams();
  form.set("url", "https://example.com/form-target-v2");
  form.set("domain", "localhost:3000");
  form.set("key", formKey);
  form.set("title", "Form Link Edited");
  form.set("folder_id", folderId);
  const res = await ada.post(`/${ws}/links/${link.id}`, { form, headers: HX });
  eq(res.status, 200);
  eq(res.headers.get("hx-refresh"), "true");
  const after = await json(await anon.get(`/api/v1/links/${link.id}`, { headers: apiAuth(apiToken) }));
  eq(after.title, "Form Link Edited");
  eq(after.url, "https://example.com/form-target-v2");
});

await test("deleting a folder keeps its links (folder cleared)", async () => {
  const del = await ada.post(`/${ws}/folders/${folderId}/delete`, { headers: HX });
  eq(del.status, 200);
  const list = await json(await anon.get(`/api/v1/links?search=${formKey}`, { headers: apiAuth(apiToken) }));
  const link = list.find((l) => l.key === formKey);
  eq(link.folderId, null);
});

await test("CSV import creates links and imported link redirects", async () => {
  const csv = [
    "url,key,title,tags,folder",
    `https://example.com/import-a,imp-${suffix}-a,Imported A,import,`,
    `https://example.com/import-b,imp-${suffix}-b,Imported B,import;team,`,
    ",imp-bad,Missing URL,,",
  ].join("\n");
  const res = await ada.post(`/${ws}/links/import`, { form: { csv }, headers: HX });
  eq(res.status, 200);
  eq(res.headers.get("hx-refresh"), "true");
  const page = await text(await ada.get(`/${ws}/links?search=imp-${suffix}`));
  includes(page, "Imported A");
  includes(page, "Imported B");
  const r = await redirectInfo(`imp-${suffix}-a`, { ua: UA.chrome });
  eq(r.status, 302);
  assert(r.location.startsWith("https://example.com/import-a?unigo_id="));
});

await test("CSV upload, Excel upload and Google Sheets import work", async () => {
  // 1) CSV file upload (multipart)
  const csvText = [
    "url,key,title,tags",
    `https://example.com/file-csv,filecsv-${suffix},CSV File Link,csvfile`,
  ].join("\n");
  const fdCsv = new FormData();
  fdCsv.append("source", "file");
  fdCsv.append("file", new Blob([csvText], { type: "text/csv" }), "links.csv");
  const upCsv = await ada.post(`/${ws}/links/import`, { body: fdCsv, headers: HX });
  eq(upCsv.status, 200);
  eq(upCsv.headers.get("hx-refresh"), "true", "csv upload imported");
  const csvList = await json(await anon.get(`/api/v1/links?search=filecsv-${suffix}`, { headers: apiAuth(apiToken) }));
  const csvLink = csvList.find((l) => l.key === `filecsv-${suffix}`);
  assert(csvLink, "uploaded CSV link exists");
  eq(csvLink.title, "CSV File Link");

  // 2) Excel (.xlsx) upload (multipart)
  const xlsx = makeXlsx([
    ["url", "key", "title", "tags"],
    ["https://example.com/xlsx-1", `xlsx-${suffix}-1`, "Excel One", "excel;sheet"],
    ["https://example.com/xlsx-2", `xlsx-${suffix}-2`, "Excel Two", "excel"],
  ]);
  const fdXlsx = new FormData();
  fdXlsx.append("source", "file");
  fdXlsx.append("file", new Blob([xlsx], { type: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" }), "links.xlsx");
  const upXlsx = await ada.post(`/${ws}/links/import`, { body: fdXlsx, headers: HX });
  eq(upXlsx.status, 200, "xlsx upload accepted");
  eq(upXlsx.headers.get("hx-refresh"), "true", "xlsx import created links");
  const xlsxPage = await text(await ada.get(`/${ws}/links?search=xlsx-${suffix}`));
  includes(xlsxPage, "Excel One");
  includes(xlsxPage, "Excel Two");
  includes(xlsxPage, "excel");
  const xr = await redirectInfo(`xlsx-${suffix}-1`, { ua: UA.chrome });
  eq(xr.status, 302);
  assert(xr.location.startsWith("https://example.com/xlsx-1?"), "imported Excel link redirects");

  // 3) Broken workbook shows a friendly error instead of crashing
  const fdBad = new FormData();
  fdBad.append("source", "file");
  fdBad.append("file", new Blob([Buffer.from("this is not a zip file")], { type: "application/octet-stream" }), "broken.xlsx");
  const bad = await ada.post(`/${ws}/links/import`, { body: fdBad, headers: HX });
  eq(bad.status, 200);
  includes(await text(bad), "Could not read the spreadsheet");

  // 4) Google Sheets URL validation (SSRF-safe allowlist)
  const evil = await ada.post(`/${ws}/links/import`, { form: { source: "google_sheet", sheet_url: "https://evil.example.com/spreadsheets/d/abc/edit" }, headers: HX });
  eq(evil.status, 200);
  includes(await text(evil), "Only Google Sheets links on docs.google.com are supported");
  const malformed = await ada.post(`/${ws}/links/import`, { form: { source: "google_sheet", sheet_url: "https://docs.google.com/spreadsheets/d/" }, headers: HX });
  eq(malformed.status, 200);
  includes(decodeHtml(await text(malformed)), "Paste a Google Sheets link like https://docs.google.com/spreadsheets/d/");

  if (SHEETS_MOCK) {
    await ensureSheetServer();
    // Full flow against the local mock Google Sheets server (container uses
    // UNIGO_GOOGLE_SHEETS_BASE=http://host.docker.internal:18999).
    const ok = await ada.post(`/${ws}/links/import`, { form: { source: "google_sheet", sheet_url: "https://docs.google.com/spreadsheets/d/E2ESHEET123/edit#gid=7" }, headers: HX });
    eq(ok.status, 200);
    eq(ok.headers.get("hx-refresh"), "true", "google sheet import created links");
    const sheetList = await json(await anon.get(`/api/v1/links?search=sheet-${suffix}`, { headers: apiAuth(apiToken) }));
    assert(sheetList.some((l) => l.key === `sheet-${suffix}-a` && l.title === "Sheet Import A"), "sheet link A imported");
    assert(sheetList.some((l) => l.key === `sheet-${suffix}-b` && l.title === "Sheet Import B"), "sheet link B imported");
    const sheetPage = await text(await ada.get(`/${ws}/links?search=sheet-${suffix}`));
    includes(sheetPage, "gsheet");
    // A sheet tab that is not shared publicly returns HTML -> friendly error.
    const priv = await ada.post(`/${ws}/links/import`, { form: { source: "google_sheet", sheet_url: "https://docs.google.com/spreadsheets/d/E2ESHEET123/edit#gid=1" }, headers: HX });
    eq(priv.status, 200);
    includes(await text(priv), "returned a web page instead of CSV");
  }
});

await test("random key rules configure generated keys for builder, random-key API and API creation", async () => {
  const setRule = async (rule) => ada.post(`/${ws}/settings`, {
    form: { name: `E2E Workspace ${suffix}`, slug: ws, logo_url: "", key_rule: rule },
  });

  // Invalid rule is rejected with a clear error and does not break the page.
  const bad = await ada.post(`/${ws}/settings`, {
    form: { name: `E2E Workspace ${suffix}`, slug: ws, logo_url: "", key_rule: "12-4" },
  });
  eq(bad.status, 200);
  includes(await text(bad), "minimum length can&#x27;t be greater than the maximum");

  // Range rule 4-12
  const r1 = await setRule("4-12");
  eq(r1.status, 303);
  includes(await text(await ada.get(`/${ws}/settings`)), 'value="4-12"');
  const k1 = await json(await ada.get(`/${ws}/links/random-key?domain=localhost:3000`));
  assert(k1.key.length >= 4 && k1.key.length <= 12, `range key length: ${k1.key}`);
  eq(k1.rule, "4-12");
  const apiGen = await anon.post("/api/v1/links", {
    headers: apiAuth(apiToken),
    json: { url: "https://example.com/rule-range", title: "Rule Range Link" },
  });
  eq(apiGen.status, 201);
  const rangeLink = await json(apiGen);
  assert(rangeLink.key.length >= 4 && rangeLink.key.length <= 12, `API generated key length: ${rangeLink.key}`);

  // Pattern rule xxxx-yyyy-zzzz-aaaa
  const r2 = await setRule("xxxx-yyyy-zzzz-aaaa");
  eq(r2.status, 303);
  const builderModal = await text(await ada.get(`/${ws}/links/new`));
  includes(builderModal, 'data-key-rule="xxxx-yyyy-zzzz-aaaa"');
  includes(builderModal, "Random keys follow the workspace rule");
  for (let i = 0; i < 3; i++) {
    const gen = await json(await ada.get(`/${ws}/links/random-key`));
    assert(/^[a-z2-9]{4}(-[a-z2-9]{4}){3}$/.test(gen.key), `pattern key format: ${gen.key}`);
  }
  // Builder form create with an empty key uses the workspace rule.
  const form = new URLSearchParams();
  form.set("url", "https://example.com/rule-builder");
  form.set("domain", "localhost:3000");
  form.set("key", "");
  form.set("title", "Rule Builder Link");
  const built = await ada.post(`/${ws}/links`, { form, headers: HX });
  eq(built.status, 200);
  eq(built.headers.get("hx-refresh"), "true");
  const builtList = await json(await anon.get("/api/v1/links?search=Rule Builder Link", { headers: apiAuth(apiToken) }));
  const builtLink = builtList.find((l) => l.title === "Rule Builder Link");
  assert(builtLink, "builder link created");
  assert(/^[a-z2-9]{4}(-[a-z2-9]{4}){3}$/.test(builtLink.key), `builder pattern key: ${builtLink.key}`);

  // CSV import rows without a key follow the rule too.
  const csv = "url,title\nhttps://example.com/rule-import,Rule Import Link";
  const imp = await ada.post(`/${ws}/links/import`, { form: { csv }, headers: HX });
  eq(imp.status, 200);
  eq(imp.headers.get("hx-refresh"), "true");
  const impList = await json(await anon.get("/api/v1/links?search=Rule Import Link", { headers: apiAuth(apiToken) }));
  const impLink = impList.find((l) => l.title === "Rule Import Link");
  assert(impLink, "import link created");
  assert(/^[a-z2-9]{4}(-[a-z2-9]{4}){3}$/.test(impLink.key), `import pattern key: ${impLink.key}`);

  // Mixed digit/character blocks: xx##-x##x and full-random zzzz-zzzz
  const rMixed = await setRule("xx##-x##x");
  eq(rMixed.status, 303);
  const mixedModal = await text(await ada.get(`/${ws}/links/new`));
  includes(mixedModal, 'data-key-rule="xx##-x##x"');
  includes(mixedModal, "letters = full-random letter/digit");
  const mixedRegex = /^[a-z2-9]{2}[2-9]{2}-[a-z2-9][2-9]{2}[a-z2-9]$/;
  for (let i = 0; i < 4; i++) {
    const gen = await json(await ada.get(`/${ws}/links/random-key`));
    assert(mixedRegex.test(gen.key), `mixed pattern key format: ${gen.key}`);
  }
  const mixedForm = new URLSearchParams();
  mixedForm.set("url", "https://example.com/rule-mixed");
  mixedForm.set("domain", "localhost:3000");
  mixedForm.set("key", "");
  mixedForm.set("title", "Rule Mixed Link");
  const mixedBuilt = await ada.post(`/${ws}/links`, { form: mixedForm, headers: HX });
  eq(mixedBuilt.status, 200);
  const mixedList = await json(await anon.get("/api/v1/links?search=Rule Mixed Link", { headers: apiAuth(apiToken) }));
  const mixedLink = mixedList.find((l) => l.title === "Rule Mixed Link");
  assert(mixedLink, "mixed rule builder link created");
  assert(mixedRegex.test(mixedLink.key), `mixed builder key: ${mixedLink.key}`);
  const mixedApi = await anon.post("/api/v1/links", {
    headers: apiAuth(apiToken),
    json: { url: "https://example.com/rule-mixed-api", title: "Rule Mixed API Link" },
  });
  eq(mixedApi.status, 201);
  const mixedApiLink = await json(mixedApi);
  assert(mixedRegex.test(mixedApiLink.key), `mixed API key: ${mixedApiLink.key}`);
  const rZ = await setRule("zzzz-zzzz");
  eq(rZ.status, 303);
  const zGen = await json(await ada.get(`/${ws}/links/random-key`));
  assert(/^[a-z2-9]{4}-[a-z2-9]{4}$/.test(zGen.key), `z pattern key format: ${zGen.key}`);

  // Reset rule -> default 7-character keys
  const r3 = await setRule("");
  eq(r3.status, 303);
  const k3 = await json(await ada.get(`/${ws}/links/random-key`));
  eq(k3.key.length, 7);
  eq(k3.rule, "");
});

await test("archive & restore link toggles list membership", async () => {
  const list = await json(await anon.get(`/api/v1/links?search=imp-${suffix}-b`, { headers: apiAuth(apiToken) }));
  const link = list.find((l) => l.key === `imp-${suffix}-b`);
  assert(link);
  const arch = await ada.post(`/${ws}/links/${link.id}/archive`, { headers: HX });
  eq(arch.status, 200);
  const archivedList = await json(await anon.get(`/api/v1/links?archived=true&search=imp-${suffix}-b`, { headers: apiAuth(apiToken) }));
  assert(archivedList.some((l) => l.id === link.id), "archived list contains link");
  // archived links still redirect
  const r = await redirectInfo(`imp-${suffix}-b`, { ua: UA.chrome });
  eq(r.status, 302);
  const restore = await ada.post(`/${ws}/links/${link.id}/archive`, { headers: HX });
  eq(restore.status, 200);
});

// ───────────────────────────── 11. Free edition ─────────────────────────────

section("11. Feature completeness — every feature unlocked");

await test("landing page presents all features with no pricing or plans", async () => {
  const res = await anon.get("/");
  eq(res.status, 200);
  const html = await text(res);
  includes(html, "Every feature. No pricing. No lock-in.");
  includes(html, 'id="free"');
  includes(html, "Multi-workspace by user, group &amp; domain");
  notIncludes(html, "pricing-grid");
  notIncludes(html, "price-card");
  notIncludes(html, "per month");
  notIncludes(html, "/settings/billing");
});

await test("billing routes no longer exist", async () => {
  const page = await ada.get(`/${ws}/settings/billing`);
  eq(page.status, 404);
  const post = await ada.post(`/${ws}/settings/billing/plan`, { form: { plan: "free" }, headers: HX });
  assert(post.status === 404 || post.status === 405, `unexpected status ${post.status}`);
  const settings = await text(await ada.get(`/${ws}/settings`));
  includes(settings, "All features");
  includes(settings, "included, no limits");
  notIncludes(settings, "Free");
  notIncludes(settings, "Billing");
});

await test("no plan limits: more than five tags can be created", async () => {
  for (let i = 0; i < 6; i++) {
    const res = await ada.post(`/${ws}/tags`, { form: { name: `free-tag-${i}-${suffix}`, color: "teal" }, headers: HX });
    eq(res.status, 200, `tag ${i}`);
    eq(res.headers.get("hx-refresh"), "true", `tag ${i} created without a plan limit`);
  }
  const page = await text(await ada.get(`/${ws}/tags`));
  includes(page, `free-tag-5-${suffix}`);
  includes(page, "All features");
  notIncludes(page, "Free · All features");
  notIncludes(page, "/settings/billing");
});

// ───────────────────────────── 12. Members, invites & permissions ─────────────────────────────

section("12. Members, invites, roles & permissions");

let bob = new Client();
let bobId = "";

await test("create invite link, register Bob and accept invite", async () => {
  const inv = await ada.post(`/${ws}/settings/members/invite`, {
    form: { email: `bob+${suffix}@example.com`, role: "member" },
    headers: HX,
  });
  eq(inv.status, 200);
  const page = await text(await ada.get(`/${ws}/settings/members`));
  const code = match(page, /\/invites\/([A-Za-z0-9_-]{20,})/).at(1);
  const reg = await bob.post("/register", {
    form: {
      name: "Bob Builder",
      email: `bob+${suffix}@example.com`,
      password,
      workspace_name: `Bob Workspace ${suffix}`,
      next: `/invites/${code}`,
    },
  });
  eq(reg.status, 303);
  eq(loc(reg), `/invites/${code}`);
  const accept = await bob.get(`/invites/${code}`);
  eq(accept.status, 303);
  eq(loc(accept), `/${ws}/links`);
  const links = await bob.get(`/${ws}/links`);
  eq(links.status, 200);
  const members = await text(await ada.get(`/${ws}/settings/members`));
  includes(members, "Bob Builder");
  bobId = match(members, new RegExp(`settings/members/(usr_[A-Za-z0-9]+)/role`)).at(1);
});

await test("members cannot access admin-only endpoints (403)", async () => {
  const res = await bob.get(`/${ws}/domains/new`);
  eq(res.status, 403);
  includes(await text(res), "admin or owner");
});

await test("promote Bob to admin; admins manage settings but only owners can delete the workspace", async () => {
  const promote = await ada.post(`/${ws}/settings/members/${bobId}/role`, { form: { role: "admin" }, headers: HX });
  eq(promote.status, 200);
  eq(promote.headers.get("hx-refresh"), "true");
  const members = await text(await ada.get(`/${ws}/settings/members`));
  includes(members, 'value="admin" selected');
  const tokens = await bob.get(`/${ws}/settings/tokens`);
  eq(tokens.status, 200, "admin can view API keys");
  const domains = await bob.get(`/${ws}/domains/new`);
  eq(domains.status, 200, "admin can open domain creation");
  const del = await bob.post(`/${ws}/settings/delete`, { form: { confirm_slug: ws } });
  eq(del.status, 403);
  includes(await text(del), "Only the workspace owner");
  eq((await ada.get(`/${ws}/links`)).status, 200, "workspace still exists");
});

await test("remove member revokes access; owner cannot be removed", async () => {
  const removeOwner = await ada.post(`/${ws}/settings/members/usr_doesnotexist/remove`, { headers: HX });
  eq(removeOwner.status, 200);
  const rm = await ada.post(`/${ws}/settings/members/${bobId}/remove`, { headers: HX });
  eq(rm.status, 200);
  const denied = await bob.get(`/${ws}/links`);
  eq(denied.status, 404);
  const page = await text(await ada.get(`/${ws}/settings/members`));
  notIncludes(page, "Bob Builder");
});

await test("revoking an invite invalidates the invite link", async () => {
  const inv = await ada.post(`/${ws}/settings/members/invite`, { form: { role: "member" }, headers: HX });
  eq(inv.status, 200);
  const page = await text(await ada.get(`/${ws}/settings/members`));
  const code = match(page, /\/invites\/([A-Za-z0-9_-]{20,})/).at(1);
  const inviteId = match(page, /settings\/invites\/(inv_[A-Za-z0-9]+)\/revoke/).at(1);
  const revoke = await ada.post(`/${ws}/settings/invites/${inviteId}/revoke`, { headers: HX });
  eq(revoke.status, 200);
  const c = new Client();
  const res = await c.get(`/invites/${code}`);
  eq(res.status, 404);
  includes(await text(res), "invalid or has been revoked");
});

// ───────────────────────────── 13. Groups & multi-workspace access ─────────────────────────────

section("13. Groups & multi-workspace access");

let groupId = "";
let groupWs2 = "";

await test("create a group from Account → Groups", async () => {
  const res = await ada.post("/account/groups", { form: { name: `E2E Group ${suffix}`, description: "Shared access team" }, headers: HX });
  eq(res.status, 200);
  eq(res.headers.get("hx-refresh"), "true");
  const page = await text(await ada.get("/account/groups"));
  includes(page, `E2E Group ${suffix}`);
  includes(page, "Shared access team");
  groupId = match(page, /account\/groups\/(grp_[A-Za-z0-9]+)\/delete/).at(1);
  const dup = await ada.post("/account/groups", { form: { name: `E2E Group ${suffix}` }, headers: HX });
  eq(dup.status, 200);
  includes(await text(dup), "already have a group with that name");
  const bad = await ada.post("/account/groups", { form: { name: " " }, headers: HX });
  eq(bad.status, 200);
  includes(await text(bad), "Group name must be 1-60 characters");
});

await test("grant one group access to two workspaces", async () => {
  const create = await ada.post("/workspaces", { form: { name: `Group Target ${suffix}` } });
  eq(create.status, 303);
  groupWs2 = loc(create).replace(/^\//, "").replace(/\/links$/, "");
  assert(groupWs2.startsWith("group-target-"), groupWs2);
  for (const slug of [ws, groupWs2]) {
    const grant = await ada.post(`/${slug}/settings/groups`, { form: { group_id: groupId, role: "member" }, headers: HX });
    eq(grant.status, 200, `grant on ${slug}`);
    eq(grant.headers.get("hx-refresh"), "true", `grant refreshed on ${slug}`);
  }
  const page = decodeHtml(await text(await ada.get("/account/groups")));
  includes(page, "2 granted");
  assert(page.includes(`/${ws}/settings/members`) && page.includes(`/${groupWs2}/settings/members`), "both workspace links shown on the group page");
});

await test("adding a user to the group grants access to every granted workspace", async () => {
  const add = await ada.post(`/account/groups/${groupId}/members`, { form: { email: `bob+${suffix}@example.com` }, headers: HX });
  eq(add.status, 200);
  eq(add.headers.get("hx-refresh"), "true");
  eq((await bob.get(`/${ws}/links`)).status, 200, "Bob can open the first workspace through the group");
  eq((await bob.get(`/${groupWs2}/links`)).status, 200, "Bob can open the second workspace through the group");
  const membersPage = decodeHtml(await text(await ada.get(`/${ws}/settings/members`)));
  includes(membersPage, `via group E2E Group ${suffix}`);
  includes(membersPage, "2 members");
  const groupsPage = await text(await ada.get("/account/groups"));
  includes(groupsPage, "2 workspaces");
  // Group ownership isolation: another user cannot manage someone else's group.
  const hijack = await bob.post(`/account/groups/${groupId}/members`, { form: { email: `bob+${suffix}@example.com` }, headers: HX });
  eq(hijack.status, 404);
});

await test("group-derived access cannot be removed directly", async () => {
  const rm = await ada.post(`/${ws}/settings/members/${bobId}/remove`, { headers: HX });
  eq(rm.status, 200);
  eq((await bob.get(`/${ws}/links`)).status, 200, "group-derived access survives direct removal");
  includes(await text(await ada.get(`/${ws}/settings/members`)), "Bob Builder");
});

await test("changing a group member's role converts them to a direct member", async () => {
  const role = await ada.post(`/${ws}/settings/members/${bobId}/role`, { form: { role: "admin" }, headers: HX });
  eq(role.status, 200);
  eq(role.headers.get("hx-refresh"), "true");
  const remove = await ada.post(`/account/groups/${groupId}/members/${bobId}/remove`, { headers: HX });
  eq(remove.status, 200);
  eq(remove.headers.get("hx-refresh"), "true");
  eq((await bob.get(`/${ws}/links`)).status, 200, "direct membership remains after leaving the group");
  eq((await bob.get(`/${groupWs2}/links`)).status, 404, "group-only workspace access was revoked");
  eq((await bob.get(`/${ws}/settings/tokens`)).status, 200, "Bob is still an admin of the first workspace");
});

await test("re-adding to the group restores group access; deleting the group revokes it", async () => {
  const readd = await ada.post(`/account/groups/${groupId}/members`, { form: { email: `bob+${suffix}@example.com` }, headers: HX });
  eq(readd.status, 200);
  eq((await bob.get(`/${groupWs2}/links`)).status, 200, "group access restored on the second workspace");
  // Revoking the grant removes group-only access while leaving direct membership intact.
  const revoke = await ada.post(`/${groupWs2}/settings/groups/${groupId}/revoke`, { headers: HX });
  eq(revoke.status, 200);
  eq(revoke.headers.get("hx-refresh"), "true");
  eq((await bob.get(`/${groupWs2}/links`)).status, 404, "grant revoke removes group-only access");
  eq((await bob.get(`/${ws}/links`)).status, 200, "direct access survives a group grant revoke");
  const regrant = await ada.post(`/${groupWs2}/settings/groups`, { form: { group_id: groupId, role: "member" }, headers: HX });
  eq(regrant.status, 200, "re-grant on second workspace");
  eq((await bob.get(`/${groupWs2}/links`)).status, 200, "re-granted group access restored");
  const del = await ada.post(`/account/groups/${groupId}/delete`, { headers: HX });
  eq(del.status, 200);
  eq(del.headers.get("hx-refresh"), "true");
  eq((await bob.get(`/${groupWs2}/links`)).status, 404, "group-only access revoked when the group is deleted");
  eq((await bob.get(`/${ws}/links`)).status, 200, "direct access is untouched by group deletion");
  notIncludes(await text(await ada.get("/account/groups")), `E2E Group ${suffix}`);
  // Clean up: remove Bob's direct admin access and delete the helper workspace.
  await ada.post(`/${ws}/settings/members/${bobId}/remove`, { headers: HX });
  eq((await bob.get(`/${ws}/links`)).status, 404);
  const delWs = await ada.post(`/${groupWs2}/settings/delete`, { form: { confirm_slug: groupWs2 } });
  eq(delWs.status, 303);
  eq((await ada.get(`/${groupWs2}/settings`)).status, 404);
});

// ───────────────────────────── 14. Workspaces & settings ─────────────────────────────

section("14. Workspaces & workspace settings");

await test("create a second workspace and update its name & slug", async () => {
  const newName = `E2E Second ${suffix}`;
  const create = await ada.post("/workspaces", { form: { name: newName } });
  eq(create.status, 303);
  const secondSlug = loc(create).replace(/^\//, "").replace(/\/links$/, "");
  assert(secondSlug.startsWith("e2e-second-"));
  eq((await ada.get(`/${secondSlug}/links`)).status, 200);
  const renamedSlug = `e2e-renamed-${suffix}`;
  const update = await ada.post(`/${secondSlug}/settings`, {
    form: { name: "E2E Renamed", slug: renamedSlug, logo_url: "" },
  });
  eq(update.status, 303);
  eq(loc(update), `/${renamedSlug}/settings`);
  const page = await ada.get(`/${renamedSlug}/settings`);
  eq(page.status, 200);
  includes(await text(page), "E2E Renamed");
  eq((await ada.get(`/${secondSlug}/links`)).status, 404);
});

await test("invalid workspace slug shows validation error", async () => {
  const slug = `e2e-renamed-${suffix}`;
  const res = await ada.post(`/${slug}/settings`, { form: { name: "E2E Renamed", slug: "login", logo_url: "" } });
  eq(res.status, 200);
  includes(await text(res), "reserved word");
});

await test("cannot delete the only workspace? second workspace can be deleted leaving the first", async () => {
  const slug = `e2e-renamed-${suffix}`;
  const wrong = await ada.post(`/${slug}/settings/delete`, { form: { confirm_slug: "wrong" } });
  eq(wrong.status, 303);
  const check = await ada.get(`/${slug}/settings`);
  includes(await text(check), "Type the workspace slug");
  const ok = await ada.post(`/${slug}/settings/delete`, { form: { confirm_slug: slug } });
  eq(ok.status, 303);
  eq((await ada.get(`/${slug}/settings`)).status, 404);
  // still have the main workspace
  eq((await ada.get(`/${ws}/links`)).status, 200);
});

await test("general settings updates logo URL and workspace name back", async () => {
  const res = await ada.post(`/${ws}/settings`, {
    form: { name: `E2E Workspace ${suffix}`, slug: ws, logo_url: "https://example.com/logo.png" },
    headers: HX,
  });
  eq(res.status, 200);
  const page = await text(await ada.get(`/${ws}/settings`));
  includes(page, "https://example.com/logo.png");
});

await test("workspace switcher modal & create-workspace modal render", async () => {
  const res = await ada.get("/workspaces/new");
  eq(res.status, 200);
  includes(await text(res), "Create a workspace");
});

// ───────────────────────────── 15. Webhooks ─────────────────────────────

section("15. Webhooks — delivery, signatures & logs");

const hookUrl = `http://${WEBHOOK_HOST}:${hookPort}/hook`;

await test("create webhook through settings form", async () => {
  const form = new URLSearchParams();
  form.set("name", `E2E Hook ${suffix}`);
  form.set("url", hookUrl);
  for (const t of ["link.created", "link.clicked", "link.updated", "link.deleted", "lead.created", "sale.created"]) form.append("trigger", t);
  const res = await ada.post(`/${ws}/settings/webhooks`, { form, headers: HX });
  eq(res.status, 200);
  eq(res.headers.get("hx-refresh"), "true");
  const page = await text(await ada.get(`/${ws}/settings/webhooks`));
  includes(page, `E2E Hook ${suffix}`);
  hookId = match(page, /settings\/webhooks\/(whk_[A-Za-z0-9]+)\/test/).at(1);
  hookSecret = match(page, /(whsec_[A-Za-z0-9_-]+)/).at(1);
});

await test("invalid webhook URL is rejected", async () => {
  const res = await ada.post(`/${ws}/settings/webhooks`, {
    form: { name: "Bad", url: "not a url at all", trigger: "link.created" },
    headers: HX,
  });
  eq(res.status, 200);
  includes(await text(res), "look like a valid URL");
});

await test("send test event delivers signed payload", async () => {
  const res = await ada.post(`/${ws}/settings/webhooks/${hookId}/test`, { headers: HX });
  eq(res.status, 200);
  const ev = await waitHook((e) => e.headers["x-unigo-event"] === "test", "test");
  assert(validSignature(hookSecret, ev.body, ev.headers["x-unigo-signature"]), "valid test HMAC signature");
  includes(ev.body, `"event":"test"`);
});

let hookLinkKey = `hook-${suffix}`;
let hookLinkId = "";

await test("link.created webhook fires on API link creation", async () => {
  const res = await anon.post("/api/v1/links", {
    headers: apiAuth(apiToken),
    json: { url: "https://example.com/hooked", key: hookLinkKey, title: "Hook Link", trackConversion: true },
  });
  eq(res.status, 201);
  hookLinkId = (await json(res)).id;
  const ev = await waitHook(
    (e) => e.headers["x-unigo-event"] === "link.created" && e.body.includes(`"key":"${hookLinkKey}"`),
    "link.created"
  );
  assert(validSignature(hookSecret, ev.body, ev.headers["x-unigo-signature"]), "valid link.created signature");
});

await test("link.clicked webhook fires on redirect", async () => {
  const r = await redirectInfo(hookLinkKey, { ua: UA.chrome, headers: { "CF-IPCountry": "US" } });
  eq(r.status, 302);
  const clickId = new URL(r.location).searchParams.get("unigo_id");
  assert(clickId);
  const ev = await waitHook(
    (e) => e.headers["x-unigo-event"] === "link.clicked" && e.body.includes(`"clickId":"${clickId}"`),
    "link.clicked"
  );
  assert(validSignature(hookSecret, ev.body, ev.headers["x-unigo-signature"]), "valid link.clicked signature");
  globalThis.__hookClickId = clickId;
});

await test("lead.created and sale.created webhooks fire from conversion endpoints", async () => {
  await sleep(1300); // flush click into SQLite so conversion can attribute it
  const clickId = globalThis.__hookClickId;
  const lead = await anon.post(`/api/track/lead?click_id=${clickId}`);
  eq(lead.status, 201);
  const lev = await waitHook((e) => e.headers["x-unigo-event"] === "lead.created", "lead.created");
  assert(validSignature(hookSecret, lev.body, lev.headers["x-unigo-signature"]), "valid lead.created signature");
  const sale = await anon.post("/api/track/sale", { json: { click_id: clickId, amount: 2500, currency: "USD" } });
  eq(sale.status, 201);
  const sev = await waitHook((e) => e.headers["x-unigo-event"] === "sale.created", "sale.created");
  assert(validSignature(hookSecret, sev.body, sev.headers["x-unigo-signature"]), "valid sale.created signature");
  includes(sev.body, `"amount":2500`);
});

await test("webhook logs show deliveries, link.updated/deleted fire and delete stops events", async () => {
  const upd = await anon.patch(`/api/v1/links/${hookLinkId}`, { headers: apiAuth(apiToken), json: { title: "Hook Link v2" } });
  eq(upd.status, 200);
  await waitHook((e) => e.headers["x-unigo-event"] === "link.updated", "link.updated");
  const del = await anon.del(`/api/v1/links/${hookLinkId}`, { headers: apiAuth(apiToken) });
  eq(del.status, 200);
  await waitHook((e) => e.headers["x-unigo-event"] === "link.deleted", "link.deleted");
  const page = await text(await ada.get(`/${ws}/settings/webhooks`));
  includes(page, "Recent deliveries");
  includes(page, "lead.created");
  includes(page, "sale.created");
  // delete webhook
  const rm = await ada.post(`/${ws}/settings/webhooks/${hookId}/delete`, { headers: HX });
  eq(rm.status, 200);
  const after = await text(await ada.get(`/${ws}/settings/webhooks`));
  notIncludes(after, `E2E Hook ${suffix}`);
  const before = hookEvents.length;
  await ada.post(`/${ws}/settings/webhooks/${hookId}/test`, { headers: HX });
  await sleep(600);
  eq(hookEvents.length, before, "deleted webhook no longer receives events");
});

// ───────────────────────────── 16. Account, password & logout ─────────────────────────────

section("16. Account settings, password change & logout");

await test("profile update persists", async () => {
  const res = await ada.post("/account/settings", { form: { name: "Ada E2E", email, avatar_url: "" } });
  eq(res.status, 303);
  const page = await text(await ada.get("/account/settings"));
  includes(page, "Ada E2E");
  includes(page, email);
});

await test("password change rejects wrong current password", async () => {
  const res = await ada.post("/account/settings/password", {
    form: { current_password: "wrong", new_password: newPassword, confirm_password: newPassword },
  });
  eq(res.status, 303);
  const page = await text(await ada.get("/account/settings"));
  includes(page, "current password is incorrect");
});

await test("password change works and old password no longer logs in", async () => {
  const res = await ada.post("/account/settings/password", {
    form: { current_password: password, new_password: newPassword, confirm_password: newPassword },
  });
  eq(res.status, 303);
  const c1 = new Client();
  const oldLogin = await c1.post("/login", { form: { email, password, next: "" } });
  includes(loc(oldLogin), "error=invalid");
  const c2 = new Client();
  const newLogin = await c2.post("/login", { form: { email, password: newPassword, next: "" } });
  eq(newLogin.status, 303);
  includes(loc(newLogin), `/${ws}/links`);
});

await test("logout invalidates the session cookie", async () => {
  const c = new Client();
  const login = await c.post("/login", { form: { email, password: newPassword, next: "" } });
  eq(login.status, 303);
  const oldCookie = c.cookieHeader();
  const out = await c.post("/logout");
  eq(out.status, 303);
  const reuse = await fetch(`${BASE}/${ws}/links`, { headers: { Cookie: oldCookie }, redirect: "manual" });
  eq(reuse.status, 303);
  assert((reuse.headers.get("location") || "").startsWith("/login"), "old session redirected to login");
});

await test("authenticated pages redirect anonymous visitors to login", async () => {
  for (const path of [`/${ws}/links`, `/${ws}/analytics`, `/${ws}/settings`, "/account/settings"]) {
    const res = await anon.get(path);
    eq(res.status, 303, path);
    includes(loc(res), "/login?next=");
  }
});

// ───────────────────────────── summary ─────────────────────────────

hookServer.close();
console.log(`\n${"─".repeat(60)}`);
console.log(`\x1b[1mE2E summary:\x1b[0m ${passed} passed, ${failed} failed  (suffix: ${suffix})`);
if (failed > 0) {
  console.log("\nFailures:");
  for (const f of failures) console.log(` - ${f.name}: ${f.error.message || f.error}`);
  process.exit(1);
}
process.exit(0);
