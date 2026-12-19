# Dokploy deployment

This folder contains everything needed to deploy UniGo on
[Dokploy](https://dokploy.com) using the prebuilt `sovichetra/unigo:latest`
image from Docker Hub - no server-side build, GitHub Actions or external
database are required.

- `docker-compose.yml` - `unigo` (published Docker Hub image; override
  `UNIGO_IMAGE` to pin a version tag or use your own registry) + a private,
  persistent **Valkey** instance. The image bakes the pinned
  `ipverse/geo-ip-blocks` dataset and GeoIP index.
- `unigo.svg` - logo for your Dokploy service list.

## Deploy from this repository

1. In Dokploy create a **Compose** service. Choose **Git** as the provider and
   point it at `https://github.com/channchetra/unigo` (branch `main`). Set the
   compose path to `deploy/dokploy/docker-compose.yml`.
2. Open the **Environment** tab and add:

   ```env
   UNIGO_BASE_URL=https://links.example.com
   UNIGO_DEFAULT_DOMAIN=links.example.com
   UNIGO_APP_SECRET=<output of: openssl rand -hex 32>
   UNIGO_DISABLE_SIGNUPS=0
   ```

   Optional variables (libSQL HA, Google Sheets proxy, `UNIGO_IMAGE` version
   pin, etc.) are documented in [docs/configuration.md](../../docs/configuration.md).
   Leave `UNIGO_DATABASE_URL` unset to use embedded libSQL in the `unigo-data`
   volume. Set `UNIGO_IMAGE=sovichetra/unigo:0.1.0` to pin a release instead of
   tracking `:latest`.
3. Under **Domains**, add `links.example.com` pointing to service `unigo`,
   port `3000`, with HTTPS enabled. Dokploy's Traefik terminates TLS and
   forwards `Host`, `X-Forwarded-Proto` and `X-Forwarded-For`.
4. Click **Deploy**. Dokploy pulls `sovichetra/unigo:latest` from Docker Hub
   (no build runs on the server) and starts `unigo` + `valkey`. Follow the
   deploy logs.
5. Check `https://links.example.com/health` — it should return
   `"status":"ok"`, `"databaseEngine":"libsql"`, `"databaseMode":"local"` and
   `"backend":"valkey"`.
6. Open the site and create your owner account. You can set
   `UNIGO_DISABLE_SIGNUPS=1` before or after first login: on an empty database
   `/register` still lets you create the first administrator atomically, then
   public sign-up closes automatically. Pending workspace invite links still
   let invited people create an account through the invite flow.

### Custom images and version pins

The stack defaults to `sovichetra/unigo:latest`. Set `UNIGO_IMAGE` in Dokploy
(for example `sovichetra/unigo:0.1.0`) to pin a release or point at your own
registry image. To ship your own changes, build and push from your machine:

```bash
IMAGE=sovichetra/unigo:latest scripts/publish-image.sh
IMAGE=sovichetra/unigo:0.1.0 scripts/publish-image.sh
```

Then press **Redeploy** in Dokploy to pull the new image. For a private
registry, run `docker login` on the build machine and configure registry
credentials in Dokploy.

## Custom short-link domains

1. **DNS**: point `go.brand.com` (CNAME/A/ALIAS) at the Dokploy server.
2. **Dokploy**: add `go.brand.com` as an additional domain on the same service,
   routed to `unigo` port `3000` with HTTPS.
3. **UniGo**: in the workspace open **Domains → Add domain**, create the shown
   TXT record `_unigo.go.brand.com`, and verify. (For internal deployments you
   can set `UNIGO_AUTO_VERIFY_DOMAINS=1`.)

Traefik forwards the `Host` header, so UniGo routes every custom domain to the
workspace that owns it; the dashboard stays on the main domain.

## Data, volumes and backups

- `unigo-data` → `/data` (libSQL database `unigo.db`; the volume is prefixed
  with the Dokploy project name, e.g. `<project>_unigo-data`). If you enable
  embedded-replica mode, the local replica file also lives here.
- `valkey-data` → `/data` for Valkey (AOF click queue & cache).
- Both volumes survive redeploys. Back up `unigo-data` regularly — see
  [docs/deployment.md](../../docs/deployment.md#5-backups--restore).
- `unigo` runs read-only as uid `10001`; only `/data` and `/tmp` are writable.
- For multi-instance / HA deployments with shared libSQL (`sqld` or Turso),
  see [deploy/ha](../../deploy/ha/README.md) and
  [docs/architecture.md](../../docs/architecture.md).

## Updating

Build and push a new image from your machine (`IMAGE=sovichetra/unigo:latest
scripts/publish-image.sh`), then press **Redeploy** in Dokploy; it pulls the
new image and rolls the container. To pin a release, set `UNIGO_IMAGE` to a
version tag (e.g. `sovichetra/unigo:0.1.0`). Take a database backup first.

## Troubleshooting

| Symptom | Fix |
| --- | --- |
| Image pull fails | Confirm the Dokploy server can reach Docker Hub; if you pinned `UNIGO_IMAGE` to a private registry, add registry credentials in Dokploy. Custom builds (`scripts/publish-image.sh`) need outbound HTTPS to `github.com` to download `geo-ip-blocks` when run locally. |
| `502 Bad Gateway` after deploy | Check the deploy logs; make sure the domain maps to service `unigo`, port `3000`, and the container is healthy. |
| Login cookies not sticking / links use `http://` | Ensure the domain has HTTPS enabled and `UNIGO_BASE_URL=https://<domain>`. |
| Custom domain shows the UniGo landing page | The domain is not added/verified in a workspace, or it isn't mapped to `unigo:3000` in Dokploy. |
| `cache.backend` shows `memory` in `/health` | Valkey is not reachable; check `valkey` logs. UniGo keeps working with its in-process fallback. |
| `databaseMode` isn't `local` as expected | An `UNIGO_DATABASE_URL` variable is still set in the environment panel. |

For reverse proxy/TLS, backups, upgrades, scaling and security guidance, read
the full [deployment guide](../../docs/deployment.md).
