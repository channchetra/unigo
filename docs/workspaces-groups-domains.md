# Workspaces, groups & domains

UniGo's access model is built around four concepts: **users**, **workspaces**,
**groups** and **domains**. Every feature is free and unlimited — there are no
plans, seats or usage caps.

```
User ──┬── owns / belongs to ──▶ Workspace A ── has ──▶ Links, Analytics, API keys, Webhooks
       │                              ▲
       ├── member of ──▶ Group ──grant──┘  (role applied to all grantees)
       │                    │
       │                    └──grant──▶ Workspace B
       │
       └── owns / belongs to ──▶ Workspace C
                                    ▲
Domain (go.brand-a.com) ────────────┘  each domain belongs to exactly one workspace
```

- **User** — one UniGo account (name, email, password, optional avatar).
- **Workspace** — an isolated container for links, custom domains, analytics,
  events, customers/conversions, tags, folders, UTM templates, API keys and
  webhooks. Workspace URLs are `/{workspace-slug}/...`.
- **Group** — a named list of UniGo users owned by one user. Granting a group
  access to workspaces shares those workspaces with every group member at once.
- **Domain** — the default deployment domain or a verified custom domain owned
  by exactly one workspace. Traffic is routed to that workspace by `Host`.

---

## Multi-workspace by user

- Every user can **create unlimited workspaces** (workspace switcher → *Create
  workspace*, or the account sidebar).
- A user can own some workspaces, be a direct member/admin of others, and have
  access to further workspaces through groups. All of them appear in the
  workspace switcher and under **Account settings → Your workspaces**.
- The first workspace created for a user (at registration) becomes their
  default workspace, used when navigating to `/`.
- Workspace slugs are global, case-insensitive and unique; reserved dashboard
  words (e.g. `login`, `register`, `account`, `api`, `assets`, `health`,
  `invites`, `workspaces`) cannot be used. Changing a workspace slug changes
  dashboard URLs but never breaks short links.
- Deleting a workspace permanently removes its links, clicks, domains, tags,
  folders, API keys, webhooks and invites. Only the **owner** can delete it, and
  they must type the workspace slug to confirm.

## Roles & permissions

A membership is either **direct** (created at workspace creation, by invite
acceptance, or by an explicit role change) or **group-granted** (created
automatically because a group the user belongs to was granted access).

| Capability | Owner | Admin | Member |
| --- | :---: | :---: | :---: |
| View links, analytics, events, customers, domains, members, API keys & webhooks | ✅ | ✅ | ✅ |
| Create, edit, archive, delete links; QR codes; CSV import/export | ✅ | ✅ | ✅ |
| Export analytics/events CSV; per-link analytics | ✅ | ✅ | ✅ |
| Manage tags, folders and UTM templates | ✅ | ✅ | ✅ |
| Manage custom domains (add, verify, primary, error redirects, delete) | ✅ | ✅ | ❌ |
| Edit workspace name, slug, logo | ✅ | ✅ | ❌ |
| Create/revoke invite links | ✅ | ✅ | ❌ |
| Invite an **admin** | ✅ | ❌ | ❌ |
| Remove members (admins can only remove members) | ✅ | ✅ | ❌ |
| Grant a group (own groups only) as **member** | ✅ | ✅ | ❌ |
| Grant a group as **admin** | ✅ | ❌ | ❌ |
| Revoke a group grant | ✅ | group owner only | ❌ |
| Change a member's role | ✅ | ❌ | ❌ |
| Create/delete API keys; create/edit/delete/test webhooks | ✅ | ✅ | ❌ |
| Delete the workspace | ✅ | ❌ | ❌ |
| Create/manage personal groups (Account → Groups) | ✅ (as user) | ✅ (as user) | ✅ (as user) |

Notes:

- A user's ability to manage a group is independent of workspace roles: groups
  live under **Account → Groups** and only their owner (the user who created
  them) can edit members, rename or delete them.
- On the Members page, members see the member list; owners see role selects;
  managers see invite/group controls. API endpoints enforce the same rules and
  return `403` with a clear message.

### Invites

- Invite links are shareable URLs (`/invites/<code>`) valid for 7 days; no email
  service is required. An optional email address is just a label.
- Opening an invite while signed out asks the visitor to log in or register,
  then returns them to the invite. Accepting adds them as a direct member with
  the invite's role (existing memberships are left untouched).
- Invites can be revoked at any time from **Settings → Members & groups**; the
  invite URL then returns 404.
- When public registration is disabled (`UNIGO_DISABLE_SIGNUPS=1`), a pending
  invite link is the only way for a new person to create an account: the invite
  redirects to login, which offers **Create an account to accept**, and
  `/register?next=/invites/<code>` is allowed only while the invite is pending
  and unexpired. Once accepted (or expired/revoked), that invite no longer
  opens registration.

---

## Groups

Groups let you manage access for several people at once across multiple
workspaces.

### Creating & managing groups

1. Go to **Account → Groups** (avatar menu → Account settings → Groups, or the
   account sidebar) and click **New group**.
2. Give the group a name (1–60 characters, unique per owner) and an optional
   description.
3. Add members by entering the email of an **existing UniGo user**. If the
   person doesn't have an account yet, invite them to a workspace first (or have
   them register when signups are enabled).
4. Remove members at any time with **Remove**.

### Granting a workspace to a group

1. Open the workspace → **Settings → Members & groups** (owner or admin).
2. Under **Group access**, pick one of the groups you own, choose the role
   (`Member`, or `Admin` if you are the workspace owner), and click **Grant
   group access**.
3. The **Group access** list shows every group granted to the workspace, its
   role, member count and owning user.
4. To revoke, click **Revoke** (allowed for the workspace owner or the group's
   owner).

### Lifecycle rules (reconciliation)

- **Grant** adds every current member of the group to the workspace with the
  granted role, unless they are already a member. Existing direct members keep
  their current role.
- **Adding a user to a group later** grants them access to every workspace the
  group has been granted, again only where they aren't already a member (a
  direct role is never overwritten).
- **Removing a user from a group** revokes the memberships that came *only*
  from that group. If the user belongs to another group that is also granted to
  the same workspace, their membership is kept (falling back to that group's
  role).
- **Revoking a group grant** or **deleting a group** applies the same
  reconciliation: group-derived memberships are revoked or switched to another
  granted group, and direct memberships are untouched. Deleting a group never
  deletes workspaces, links or user accounts.
- **Changing a group member's role** on the Members page (owner only) converts
  that membership into a direct membership, so later group changes won't
  overwrite or revoke it.
- **Removing a group-derived member** directly from the Members page is
  refused with an explanatory message; remove them from the group or revoke the
  group grant instead.
- Members who joined through a group show a group badge and *"via group …"* on
  the Members page.

### Example

- Ada owns workspaces **Acme** and **Personal**, and creates the group
  **Contractors**.
- Ada grants **Contractors** the `member` role on both workspaces.
- Ada adds Bob (an existing UniGo user) to **Contractors** → Bob can open both
  **Acme** and **Personal** links pages.
- Ada changes Bob's role in **Acme** to `admin` → Bob becomes a direct admin of
  **Acme**. Ada removes Bob from **Contractors** → Bob keeps access to **Acme**
  (direct) and loses access to **Personal** (group-only).
- Ada re-adds Bob to **Contractors** → access to **Personal** is restored.
- Ada deletes **Contractors** → **Personal** access is revoked; Bob remains an
  admin of **Acme**.

---

## Domains

Each workspace owns its own set of custom domains; a domain can belong to only
one workspace across the whole UniGo instance.

- **Default domain** — from `UNIGO_DEFAULT_DOMAIN` (e.g. `links.example.com`).
  Every workspace uses it for links on that host; each workspace has its own
  namespace of keys. The default domain can be selected as a workspace's
  primary domain if no custom domain is preferred.
- **Custom domains** — add under **Workspace → Domains**. Domain names are
  normalized to lowercase and must be a hostname with at least one dot (no
  scheme, path, port or IP address). Adding a domain already used by another
  workspace is rejected.
- **Verification** — create a TXT record at `_unigo.<domain>` with
  `unigo-verify=<token>` and click **Verify** (real DNS lookup). Set
  `UNIGO_AUTO_VERIFY_DOMAINS=1` to skip verification for internal/private
  deployments.
- **Primary domain** — the domain pre-selected in the link builder for the
  workspace. **Default primary** resets it to `UNIGO_DEFAULT_DOMAIN`.
- **Editing & renaming** - managers can edit any custom domain (verified or
  pending) from **Edit**: change the hostname or the custom *not found* /
  *expired* redirect URLs. Renaming moves all links on that domain to the new
  hostname, updates the workspace primary domain if it pointed at the old name,
  and requires DNS verification again (unless `UNIGO_AUTO_VERIFY_DOMAINS=1`);
  links on the old hostname stop resolving.
- **Per-domain error handling** - configure custom *not found* and *expired*
  redirect URLs; otherwise UniGo shows its branded error pages.
- **Deletion** — a domain with existing links cannot be deleted until those
  links are moved or deleted.
- **Routing** — DNS for each custom domain must point at the UniGo server (or
  the reverse proxy / Dokploy, which forwards the `Host` header). Requests on a
  verified custom domain are handled by the redirector for the owning workspace;
  `/assets/*`, favicons and `/health` still work there, while dashboard pages
  stay on the default domain.
- **Link uniqueness** — keys are unique per `(domain, key)`; the same key can
  exist on different domains or workspaces, and each custom domain maps to
  exactly one workspace.

### Domain-based workspace selection

Because routing is by `Host` header, a domain effectively selects its
workspace for incoming redirects:

1. `go.brand-a.com/widget` → looks up key `widget` on domain `go.brand-a.com` →
   served by the workspace that owns `go.brand-a.com`.
2. `links.example.com/widget` → looks up key `widget` on the default domain.
   Keys are unique per domain across the whole instance, so on the default
   domain a key belongs to exactly one link in one workspace.
3. `go.brand-b.com/widget` → routed to the workspace owning `go.brand-b.com`,
   completely independent of brand A.

---

## Quick recipes

| Goal | Steps |
| --- | --- |
| Separate brands/clients | Create one workspace per brand; connect each brand's short domain in **Domains**. |
| Team access | Invite teammates directly from **Settings → Members & groups**, or create a group and grant it to several workspaces. |
| Private instance | Create your account, then set `UNIGO_DISABLE_SIGNUPS=1`; use invite links to onboard teammates. |
| Agency handoff | Create a group per client team; grant only the relevant workspace(s); removing a person from the group revokes their access everywhere it was granted. |
| Move a member between workspaces | Ask them to leave or remove them from the group/workspace; access changes are reconciled automatically. |
