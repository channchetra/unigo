# Dokploy deployment files

Everything needed to deploy UniGo on [Dokploy](https://dokploy.com) with a
one-click-style template or as a regular Compose service.

- `docker-compose.yml` — the production stack: `unigo` (published image
  `ghcr.io/channchetra/unigo:latest`, built by
  [`.github/workflows/docker-publish.yml`](../../.github/workflows/docker-publish.yml))
  plus a private, persistent **Valkey** instance.
- `template.toml` — Dokploy template config. Generates the domain (`${domain}`)
  and a strong `UNIGO_APP_SECRET` (`${password:48}`), sets `UNIGO_BASE_URL` and
  `UNIGO_DEFAULT_DOMAIN`, and routes the domain to the `unigo` service on port
  `3000`.
- `unigo.svg` — logo for the Dokploy template catalog.
- `meta.entry.json` — entry to add to the catalog's root `meta.json` when
  submitting to [`Dokploy/templates`](https://github.com/Dokploy/templates) as
  `blueprints/unigo/`.

## Deploy with Dokploy (manual, from this repository)

1. In Dokploy create a **Compose** service and choose **Git** as the provider,
   pointing at `https://github.com/channchetra/unigo`. Set the compose path to
   `deploy/dokploy/docker-compose.yml`.
2. Under **Environment**, add:

   ```env
   UNIGO_BASE_URL=https://links.example.com
   UNIGO_DEFAULT_DOMAIN=links.example.com
   UNIGO_APP_SECRET=<output of: openssl rand -hex 32>
   UNIGO_DISABLE_SIGNUPS=0
   ```

   The domain in `UNIGO_BASE_URL` / `UNIGO_DEFAULT_DOMAIN` must match the domain
   you map in step 3.
3. Under **Domains**, add `links.example.com` pointing to service `unigo`,
   port `3000`, with HTTPS enabled. Dokploy's Traefik terminates TLS and proxies
   to the container, forwarding `Host`, `X-Forwarded-Proto` and
   `X-Forwarded-For`.
4. Click **Deploy**. Check the logs for `UniGo listening on 0.0.0.0:3000` and open
   `https://links.example.com/health` — it should return `"status":"ok"` and
   `"backend":"valkey"`.
5. Open the site and create your owner account. If you want a private
   instance, set `UNIGO_DISABLE_SIGNUPS=1` in Dokploy's environment panel and
   redeploy; existing users can still log in and invite links keep working.

## Deploy from the Dokploy template catalog

If you maintain a Dokploy instance with external templates, copy this folder to
`blueprints/unigo/` in a fork of `Dokploy/templates`, merge
`meta.entry.json` into the root `meta.json`, and deploy **UniGo** from the
dashboard. `template.toml` automatically:

- creates the main domain and maps it to `unigo:3000`;
- generates a 48-character `UNIGO_APP_SECRET`;
- sets `UNIGO_BASE_URL=https://<domain>` and `UNIGO_DEFAULT_DOMAIN=<domain>`.

## Custom short-link domains

A custom short domain (e.g. `go.brand.com`) needs two steps:

1. **DNS**: point `go.brand.com` (CNAME/A/ALIAS) at the same Dokploy server that
   runs UniGo.
2. **Dokploy + UniGo**: add `go.brand.com` as an additional domain on the same
   Compose service mapped to `unigo` port `3000` (HTTPS), then add and verify
   the domain in the workspace's **Domains** page. Because Traefik forwards the
   original `Host` header, UniGo routes every request on `go.brand.com` to the
   workspace that owns that domain.

The dashboard itself stays on the main domain; custom domains only serve short
links (and 404/expired redirect pages).

## Data, volumes and backups

- `unigo-data` → `/data` (SQLite database `unigo.db`; the volume is prefixed
  with the Dokploy project name, e.g. `<project>_unigo-data`).
- `valkey-data` → `/data` for Valkey (AOF click queue & cache).
- Both volumes survive redeploys. Back up `unigo-data` regularly — see
  [docs/deployment.md](../../docs/deployment.md#5-backups--restore) for commands.
- The `unigo` container runs read-only (uid `10001`) with only `/data` and
  `/tmp` writable.

## Updating

Push to `main` (or a `v*.*.*` tag) rebuilds the multi-arch image on GHCR. In
Dokploy press **Redeploy** (enable *Pull latest image* / **Update** in the
service) to roll out the new version. Pin a release by changing the image tag
in `docker-compose.yml` (`ghcr.io/channchetra/unigo:0.1.0`) if you prefer
controlled upgrades.

## Troubleshooting

| Symptom | Fix |
| --- | --- |
| `502 Bad Gateway` after deploy | Check `docker compose logs unigo`; make sure the domain is mapped to service `unigo` port `3000` and the container is healthy (`curl /health` inside the network). |
| Login cookies not sticking / links use `http://` | Ensure the domain has HTTPS enabled and `UNIGO_BASE_URL=https://<domain>`. |
| `pull access denied` for the image | Set registry credentials for `ghcr.io` in Dokploy, or change the compose service to build from this repository (replace `image:` with `build: { context: ../.., dockerfile: Dockerfile }` when using a Git source). |
| Custom domain shows the UniGo landing page | The domain is not added/verified in the workspace yet, or another workspace owns it. Traefik still needs a domain entry for it pointing at `unigo:3000`. |
| `cache.backend` shows `memory` in `/health` | Valkey is not reachable; check `docker compose logs valkey` and that `UNIGO_VALKEY_URL=valkey://valkey:6379` is set. UniGo keeps working with the in-process fallback. |

For everything else — reverse-proxy examples, backups, upgrading, scaling and
plain Docker — read the full [deployment guide](../../docs/deployment.md).
