# F233: the admin console's Access application on graft-m2b

M7-WP13's Access half (`decisions/OPEN-QUESTIONS.md`, F233), run on the `graft-m2b` test install on 2026-12-04 with the lead's GO at $0 (T-01a17bda, after `FRAME.md`, "Operator decision, 2026-12-04" turned Zero Trust on). The account's Zero Trust organization had no Access applications before this run.

## The command

```
graftyard admin access --account <acct> --host graft-m2b-edge.<sub>.workers.dev --email <operator>
```

`cli/src/access.rs` creates one self-hosted application named `Graftyard site admin (<host>)` with these destinations, on the install's host only:

- `<host>/api/graftyard/v1/admin/*`
- `<host>/stafftools`
- `<host>/stafftools/*`. Cloudflare's path wildcard `x/*` does not cover `x` itself, so the console root needs a destination of its own.

It also sets one inline allow policy whose includes are the `--email` addresses, `app_launcher_visible` false, an HTTP-only session cookie and a 24 h session. The command finds the application by name. It keeps one whose shape matches, rewrites one that differs in place, and reads the result back. `--delete` removes it. The control-plane calls run from the operator's CLI, never from a request path.

The first run printed `Created`; a second run printed `Kept`. The read-back listed one application with the three destinations above and one allow policy naming one email, the operator's (the account's only member).

## Check 1: unauthenticated requests stop at Access

Each request below was sent with `curl --path-as-is` and no cookie, to `https://graft-m2b-edge.<sub>.workers.dev`. A 302 goes to `<auth-domain>/cdn-cgi/access/login/<host>`.

| Path | Answer | Who answered |
|---|---|---|
| `/api/graftyard/v1/admin/accounts/m2b` | 302 | Access |
| `/stafftools` | 302 | Access |
| `/stafftools/users` | 302 | Access |
| `/API/graftyard/v1/admin/x` | 302 | Access (case) |
| `/api/graftyard/v1//admin/x` | 302 | Access (double slash) |
| `/api/graftyard/v1/./admin/x` | 302 | Access (dot segment) |
| `/api/graftyard/v1/x/../admin/x` | 302 | Access (dot-dot segment) |
| `/api/graftyard/v1/%61dmin/x` | 302 | Access (percent-encoded letter) |
| `/api/graftyard/v1/admin%2Fx` | 404 | the edge: no such route |
| `/api/graftyard/v1/admin;/x` | 404 | the edge: no such route |
| `/api/graftyard/v1/admin` | 404 | the edge: no such route |
| `/stafftools%2fusers` | 404 | the edge: no such route |
| `/_t/ui/stafftools/users` | 404 | the edge: no stafftools route under `/_t/ui` |
| `/api/v3/meta` | 200 | the edge, outside the application |
| `/api/v3/user` | 401 | the edge, outside the application |

Every variant Access does not normalize into the application reaches a path the edge has no admin route for, so it answers 404 there. Paths outside the application answer as they did before. Before the application existed, the admin paths answered the edge's 401 or 404.

## Checks 2 and 3: not run

A signed-in non-admin should still get the edge's 404, and a site admin should get through. Both checks need an Access session (a `CF_Authorization` cookie) for an address in the policy. The account's only identity provider is Cloudflare's one-time PIN, which mails a code to that address, so the agent cannot sign in. A service token would need a second policy, and the lead's condition is a policy that lists the operator's email only. Behind Access, the edge's own check is unchanged: BF-85 (`tests/m7/results/bf85.md`) recorded a non-admin's 404 and a site admin's 2xx on these routes.

The lead closed F233 on check 1 and BF-85's measurements, since Access only adds a wall in front of the edge's own check. The lead did not add a service-token policy for the check, because that would change the policy under test, and did not ask the operator to sign in, because BF-85 had already measured the edge's half hosted.

## Cost

$0. Access is free under 50 users (`research/cloudflare.md`), and the run made API calls only.
