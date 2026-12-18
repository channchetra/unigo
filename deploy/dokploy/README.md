# Dokploy deployment

This folder contains everything needed to deploy UniGo on
[Dokploy](https://dokploy.com) by building from your Git repository — no
GitHub Actions, no container registry and no external database are required.

- `docker-compose.yml` — `unigo` (built on the Dokploy server from the
  repository's `Dockerfile`) + a private, persistent **Valkey** instance.
  The image build downloads the pinned `ipverse/geo-ip-blocks` dataset and
  compiles the GeoIP index inside the image.
- `unigo.svg` — logo for your Dokploy service list.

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

   Optional variables (libSQL HA, Google Sheets proxy, GeoIP refresh, etc.) are
   documented in [docs/configuration.md](../../docs/configuration.md). Leave
   `UNIGO_DATABASE_URL` unset to use embedded libSQL in the `unigo-data` volume.
3. Under **Domains**, add `links.example.com` pointing to service `unigo`,
   port `3000`, with HTTPS enabled. Dokploy's Traefik terminates TLS and
   forwards `Host`, `X-Forwarded-Proto` and `X-Forwarded-For`.
4. Click **Deploy**. Dokploy builds the image on the server (the first build
   takes a few minutes; the GeoIP dataset is downloaded during the build) and
   starts `unigo` + `valkey`. Follow the build/deploy logs.
5. Check `https://links.example.com/health` — it should return
   `"status":"ok"`, `"databaseEngine":"libsql"`, `"databaseMode":"local"` and
   `"backend":"valkey"`.
6. Open the site and create your owner account. You can set
   `UNIGO_DISABLE_SIGNUPS=1` before or after first login: on an empty database
   `/register` still lets you create the first administrator atomically, then
   public sign-up closes automatically. Pending workspace invite links still
   let invited people create an account through the invite flow.

### Using a prebuilt image instead (built on your machine)

If you prefer not to build on the Dokploy server, build and push the image from
your own machine with your own registry credentials:

```bash
docker login registry.example.com
IMAGE=registry.example.com/team/unigo:0.1.0 scripts/publish-image.sh
```

Then either set `UNIGO_IMAGE=registry.example.com/team/unigo:0.1.0` in Dokploy
(redeploy; the image is used if present, and you can remove the `build:` block
in a fork/override), or paste the compose file into a Dokploy Compose service
with `image:` set to your tag and no `build:` section. To pull a private image,
configure registry credentials in Dokploy.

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

Push your changes to the branch configured in Dokploy and press **Redeploy**;
Dokploy rebuilds from the repository and rolls the container. To pin a
release, tag the image you built locally (`UNIGO_IMAGE=...`) rather than
rebuilding from the branch.

## Troubleshooting

| Symptom | Fix |
| --- | --- |
| Build fails downloading `geo-ip-blocks` | The Docker build needs outbound HTTPS to `github.com`. Check server egress/proxy settings, or pass `GEOIP_REF` / pre-download and mirror the archive. |
| `502 Bad Gateway` after deploy | Check the deploy logs; make sure the domain maps to service `unigo`, port `3000`, and the container is healthy. |
| Login cookies not sticking / links use `http://` | Ensure the domain has HTTPS enabled and `UNIGO_BASE_URL=https://<domain>`. |
| Custom domain shows the UniGo landing page | The domain is not added/verified in a workspace, or it isn't mapped to `unigo:3000` in Dokploy. |
| `cache.backend` shows `memory` in `/health` | Valkey is not reachable; check `valkey` logs. UniGo keeps working with its in-process fallback. |
| `databaseMode` isn't `local` as expected | An `UNIGO_DATABASE_URL` variable is still set in the environment panel. |

For reverse proxy/TLS, backups, upgrades, scaling and security guidance, read
the full [deployment guide](../../docs/deployment.md).
