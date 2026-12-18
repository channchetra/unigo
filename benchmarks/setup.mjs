// Create a benchmark account + short link on the local UniGo stack.
const BASE = (process.env.BASE_URL || "http://localhost:3000").replace(/\/$/, "");
const suffix = Date.now().toString(36);
const email = `bench+${suffix}@example.com`;
const password = "bench-pass-123";

class C {
  constructor() { this.cookies = new Map(); }
  header() { return [...this.cookies].map(([k, v]) => `${k}=${v}`).join("; "); }
  store(res) {
    for (const raw of res.headers.getSetCookie()) {
      const [pair, ...attrs] = raw.split(";");
      const i = pair.indexOf("=");
      const name = pair.slice(0, i).trim(), val = pair.slice(i + 1).trim();
      const maxAge = attrs.map(a => a.trim().toLowerCase()).find(a => a.startsWith("max-age="));
      if ((maxAge && parseInt(maxAge.split("=")[1], 10) <= 0) || val === "") this.cookies.delete(name);
      else this.cookies.set(name, val);
    }
  }
  async req(method, path, opts = {}) {
    const h = { ...(opts.headers || {}) };
    const ck = this.header(); if (ck) h.Cookie = ck;
    let body = opts.body;
    if (opts.form) {
      body = new URLSearchParams(opts.form).toString();
      h["Content-Type"] = "application/x-www-form-urlencoded";
    }
    const res = await fetch(BASE + path, { method, headers: h, body, redirect: "manual" });
    this.store(res);
    return res;
  }
}

const c = new C();
const reg = await c.req("POST", "/register", {
  form: { name: "Benchmark User", email, password, workspace_name: "Bench WS", next: "" },
});
if (reg.status !== 303) throw new Error(`register failed ${reg.status}: ${(await reg.text()).slice(0, 300)}`);
const ws = (reg.headers.get("location") || "").replace(/^\//, "").replace(/\/links$/, "");
console.log("workspace:", ws, "email:", email);

for (const key of ["bench", "bench2"]) {
  const res = await c.req("POST", `/${ws}/links`, {
    form: { url: `https://example.com/${key}`, domain: "localhost:3000", key, title: `Bench ${key}`, mode: "create" },
    headers: { "HX-Request": "true" },
  });
  console.log("create", key, "status", res.status, "hx-refresh", res.headers.get("hx-refresh"));
}

for (const headers of [{}, { "unigo-no-track": "1" }]) {
  const r = await fetch(BASE + "/bench", { headers, redirect: "manual" });
  console.log("redirect check", JSON.stringify(headers), r.status, r.headers.get("location"));
}

import fs from "node:fs";
fs.writeFileSync(new URL("./bench-state.json", import.meta.url), JSON.stringify({ ws, email, password, base: BASE }, null, 2));
console.log("state saved");
