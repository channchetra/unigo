#!/usr/bin/env node
/**
 * First-admin bootstrap + invite-only registration test for a fresh UniGo
 * instance started with UNIGO_DISABLE_SIGNUPS=1 and an empty database.
 *
 * Usage:
 *   docker compose down -v
 *   UNIGO_DISABLE_SIGNUPS=1 docker compose up -d
 *   node tests/signups-disabled.mjs
 *
 * Verifies:
 *   - With zero users, the first administrator can still register even though
 *     UNIGO_DISABLE_SIGNUPS=1 (landing + /register expose first-run setup).
 *   - Immediately after the first account exists, public sign-up is closed.
 *   - The first admin can log in normally.
 *   - A pending workspace invite lets the invited person create an account
 *     through the invite flow while signups are closed; expired/invalid/used
 *     invite paths do not open registration.
 *   - With EXPECT_FRONTEND_DISABLED=1 (and UNIGO_DISABLE_FRONTEND=1), `/`
 *     redirects anonymous visitors to `/login` and signed-in users to dashboard.
 */
const BASE = (process.env.BASE_URL || "http://localhost:3000").replace(/\/$/, "");
const S = (process.env.E2E_SUFFIX || Date.now().toString(36)).toLowerCase();
const password = "bootstrap-pass-123";

let passed = 0, failed = 0;
const failures = [];
async function test(name, fn) {
  try { await fn(); passed++; console.log(`  \x1b[32m✓\x1b[0m ${name}`); }
  catch (e) { failed++; failures.push({ name, error: e }); console.log(`  \x1b[31m✗\x1b[0m ${name}\n      ${String(e.stack || e).split("\n").slice(0, 3).join("\n      ")}`); }
}
function assert(c, m) { if (!c) throw new Error(m || "assertion failed"); }
function eq(a, b, m) { if (a !== b) throw new Error(`${m || "values differ"}: got ${JSON.stringify(a)}, want ${JSON.stringify(b)}`); }
function includes(h, n, m) { if (!String(h).includes(n)) throw new Error(`${m || "expected output to include"}: ${n}`); }
function notIncludes(h, n, m) { if (String(h).includes(n)) throw new Error(`${m || "expected output NOT to include"}: ${n}`); }
function match(s, re) { const m = String(s).match(re); if (!m) throw new Error(`no regex match: ${re}`); return m; }
function decodeHtml(s) {
  return String(s).replace(/&#x2f;/g, "/").replace(/&#x27;/g, "'").replace(/&quot;/g, '"').replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&amp;/g, "&");
}

class Client {
  constructor() { this.cookies = new Map(); }
  store(res) {
    const list = typeof res.headers.getSetCookie === "function" ? res.headers.getSetCookie() : [];
    for (const raw of list) {
      const [pair, ...attrs] = raw.split(";");
      const i = pair.indexOf("=");
      if (i < 0) continue;
      const k = pair.slice(0, i).trim(), v = pair.slice(i + 1).trim();
      const maxAge = attrs.map(a => a.trim().toLowerCase()).find(a => a.startsWith("max-age="));
      if ((maxAge && parseInt(maxAge.split("=")[1], 10) <= 0) || v === "") this.cookies.delete(k);
      else this.cookies.set(k, v);
    }
  }
  async req(method, path, opts = {}) {
    const h = { ...(opts.headers || {}) };
    const ck = [...this.cookies].map(([k, v]) => `${k}=${v}`).join("; ");
    if (ck) h.Cookie = ck;
    let body;
    if (opts.form) {
      body = opts.form instanceof URLSearchParams ? opts.form.toString() : new URLSearchParams(opts.form).toString();
      h["Content-Type"] = "application/x-www-form-urlencoded";
    }
    const res = await fetch(BASE + path, { method, headers: h, body, redirect: "manual" });
    this.store(res);
    return res;
  }
  get(p, o = {}) { return this.req("GET", p, o); }
  post(p, o = {}) { return this.req("POST", p, o); }
}
const text = (r) => r.text();
const loc = (r) => r.headers.get("location") || "";
const HX = { "HX-Request": "true" };

const anon = new Client();
const admin = new Client();
const adminEmail = `admin+${S}@example.com`;
const bobEmail = `bob+${S}@example.com`;
let ws = "";
let inviteCode = "";

console.log(`\n\x1b[1mSignups-disabled bootstrap & invite-only registration (suffix ${S})\x1b[0m`);

await test("landing page and /register stay open for the first administrator on an empty instance", async () => {
  const landing = await text(await anon.get("/"));
  includes(landing, 'href="/register"', "sign-up link exposed for bootstrap");
  includes(landing, "Sign up");
  const reg = await anon.get("/register");
  eq(reg.status, 200);
  const html = decodeHtml(await text(reg));
  includes(html, "Create the first administrator account");
  includes(html, "First-run setup");
  includes(html, 'name="email"');
  notIncludes(html, "Signups are disabled");
});

await test("first admin registration succeeds even with UNIGO_DISABLE_SIGNUPS=1", async () => {
  const res = await admin.post("/register", {
    form: { name: "First Admin", email: adminEmail, password, workspace_name: `Admin WS ${S}`, next: "" },
  });
  eq(res.status, 303, `register status (${await text(res).catch(() => "")})`);
  ws = loc(res).replace(/^\//, "").replace(/\/links$/, "");
  assert(ws.startsWith("admin-ws-"), `workspace slug: ${ws}`);
  assert(admin.cookies.has("unigo_session"), "session cookie set");
  eq((await admin.get(`/${ws}/links`)).status, 200);
});

await test("public sign-up is closed immediately after the first account exists", async () => {
  const landingRes = await anon.get("/");
  if (process.env.EXPECT_FRONTEND_DISABLED === "1") {
    eq(landingRes.status, 303);
    eq(loc(landingRes), "/login", "frontend disabled redirects / to /login");
  } else {
    const landing = await text(landingRes);
    notIncludes(landing, 'href="/register"');
    includes(landing, "Log in");
  }
  const reg = await anon.get("/register");
  eq(reg.status, 200);
  includes(await text(reg), "Signups are disabled");
  const post = await anon.post("/register", {
    form: { name: "Sneaky", email: `sneaky+${S}@example.com`, password, workspace_name: "Sneaky WS", next: "" },
  });
  eq(post.status, 200);
  includes(await text(post), "Signups are disabled");
  const login = await text(await anon.get("/login"));
  includes(login, "New accounts are disabled");
});

await test("first admin can log out and log back in", async () => {
  if (process.env.EXPECT_FRONTEND_DISABLED === "1") {
    const home = await admin.get("/");
    eq(home.status, 303);
    eq(loc(home), `/${ws}/links`, "frontend disabled sends signed-in users to dashboard");
  }
  const out = await admin.post("/logout");
  eq(out.status, 303);
  const c = new Client();
  const login = await c.post("/login", { form: { email: adminEmail, password, next: "" } });
  eq(login.status, 303);
  eq(loc(login), `/${ws}/links`);
  eq((await c.get(`/${ws}/links`)).status, 200);
  // Reuse `admin` for authenticated actions by logging it back in too.
  const back = await admin.post("/login", { form: { email: adminEmail, password, next: "" } });
  eq(back.status, 303);
});

await test("invite links still let a new invited person create an account while signups are closed", async () => {
  const inv = await admin.post(`/${ws}/settings/members/invite`, { form: { email: bobEmail, role: "member" }, headers: HX });
  eq(inv.status, 200);
  const page = await text(await admin.get(`/${ws}/settings/members`));
  inviteCode = match(page, /\/invites\/([A-Za-z0-9_-]{20,})/).at(1);

  // Anonymous invite visit redirects to login with next=/invites/<code>.
  const bob = new Client();
  const open = await bob.get(`/invites/${inviteCode}`);
  eq(open.status, 303);
  const loginLoc = loc(open);
  assert(loginLoc.startsWith("/login?next="), `login redirect: ${loginLoc}`);
  assert(decodeURIComponent(loginLoc).includes(`/invites/${inviteCode}`), "next preserved");

  // Login page exposes a sign-up link bound to the invite.
  const loginPage = decodeHtml(await text(await bob.get(loginLoc)));
  includes(loginPage, "Create an account to accept");
  includes(loginPage, `/register?next=/invites/${inviteCode}`);

  // Register page allows invite-bound registration and shows the invite notice.
  const regPage = decodeHtml(await text(await bob.get(`/register?next=/invites/${inviteCode}`)));
  includes(regPage, "pending workspace invite");
  notIncludes(regPage, "Signups are disabled");

  const reg = await bob.post("/register", {
    form: { name: "Bob Invited", email: bobEmail, password, workspace_name: "Bob WS", next: `/invites/${inviteCode}` },
  });
  eq(reg.status, 303);
  eq(loc(reg), `/invites/${inviteCode}`);
  const accept = await bob.get(`/invites/${inviteCode}`);
  eq(accept.status, 303);
  eq(loc(accept), `/${ws}/links`);
  eq((await bob.get(`/${ws}/links`)).status, 200);
  const members = await text(await admin.get(`/${ws}/settings/members`));
  includes(members, "Bob Invited");
});

await test("used or unknown invite paths do not reopen registration", async () => {
  const c = new Client();
  const used = await c.post("/register", {
    form: { name: "Late User", email: `late+${S}@example.com`, password, workspace_name: "Late WS", next: `/invites/${inviteCode}` },
  });
  eq(used.status, 200);
  includes(await text(used), "Signups are disabled");
  const bogus = await c.post("/register", {
    form: { name: "Bogus", email: `bogus+${S}@example.com`, password, workspace_name: "Bogus WS", next: "/invites/doesnotexist1234567890" },
  });
  eq(bogus.status, 200);
  includes(await text(bogus), "Signups are disabled");
  const regPage = await text(await c.get("/register?next=/invites/doesnotexist1234567890"));
  includes(regPage, "Signups are disabled");
  const loginPage = await text(await c.get("/login?next=/invites/doesnotexist1234567890"));
  includes(loginPage, "New accounts are disabled");
});

console.log(`\n────────────────────────────────────────────────────────────`);
console.log(`\x1b[1mSignups-disabled summary:\x1b[0m ${passed} passed, ${failed} failed`);
if (failed) {
  console.log("\nFailures:");
  for (const f of failures) console.log(` - ${f.name}: ${f.error.message}`);
  process.exit(1);
}
