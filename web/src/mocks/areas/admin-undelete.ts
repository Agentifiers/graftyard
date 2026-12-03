import { HttpResponse } from "msw";
import { createOpenApiHttp } from "openapi-msw";
import { ADMIN_BASE, type AdminPaths } from "@/areas/admin/graftyard-admin-api";
import { gate, notFound } from "../http";
import { db as core } from "./core-db";
import {
  accountView,
  deleteAccount,
  findAccount,
  ownerHidden,
  refuse,
  undeleteAccount,
  viewer,
} from "./admin-db";
import {
  auditFor,
  deletedFor,
  findDeleted,
  undeleteRefusal,
  undeleteRepo,
  unlock,
} from "./admin-undelete-db";

// Graftyard's site-admin API for M7-WP13: delete and undelete of accounts within 90 days,
// deleted repositories per owner and their undelete, the SiteAdmin unlock of a private
// repository, and the site-admin audit entries on a repository's chain. Each write has its
// own fault key.

const admin = createOpenApiHttp<AdminPaths>({ baseUrl: ADMIN_BASE });
const DOCS = "https://graftyard.test/docs/admin";

const missingReason = () =>
  HttpResponse.json(
    {
      message: "Validation Failed",
      documentation_url: DOCS,
      status: "422",
      errors: [
        {
          resource: "AdminAction",
          field: "reason",
          code: "missing_field",
          message: "A reason is required.",
        },
      ],
    },
    { status: 422 },
  );

const reasonOf = (body: { reason?: unknown } | null) =>
  typeof body?.reason === "string" ? body.reason.trim() : "";

export const handlers = [
  admin.get("/accounts/{login}", async ({ params, response }) => {
    const fault = await gate("admin-account");
    if (fault) return response.untyped(fault);
    const a = findAccount(params.login);
    return a ? response(200).json(accountView(a)) : response.untyped(notFound());
  }),

  admin.delete("/accounts/{login}", async ({ params, request, response }) => {
    const fault = await gate("admin-account-delete");
    if (fault) return response.untyped(fault);
    const a = findAccount(params.login);
    if (!a) return response.untyped(notFound());
    const reason = reasonOf(await request.json().catch(() => null));
    if (!reason) return response.untyped(missingReason());
    if (a.login === viewer)
      return response.untyped(refuse(403, "You cannot delete your own account."));
    if (a.deleted) return response.untyped(refuse(409, `${a.login} is already deleted.`));
    deleteAccount(a, viewer);
    return response(204).empty();
  }),

  admin.post("/accounts/{login}/undelete", async ({ params, request, response }) => {
    const fault = await gate("admin-account-undelete");
    if (fault) return response.untyped(fault);
    const a = findAccount(params.login);
    if (!a) return response.untyped(notFound());
    const reason = reasonOf(await request.json().catch(() => null));
    if (!reason) return response.untyped(missingReason());
    if (!a.deleted) return response.untyped(refuse(409, `${a.login} is not deleted.`));
    if (Date.parse(a.deleted.retain_until) <= Date.now()) {
      return response.untyped(
        refuse(
          409,
          `The retention window ended on ${a.deleted.retain_until.slice(0, 10)}; the account can no longer be restored`,
        ),
      );
    }
    undeleteAccount(a);
    return response(200).json(accountView(a));
  }),

  admin.get("/owners/{login}/deleted", async ({ params, response }) => {
    const fault = await gate("admin-deleted-repos");
    if (fault) return response.untyped(fault);
    const rows = deletedFor(params.login);
    if (!findAccount(params.login) && rows.length === 0) return response.untyped(notFound());
    return response(200).json(rows);
  }),

  admin.post("/repos/{owner}/{repo}/undelete", async ({ params, request, response }) => {
    const fault = await gate("admin-repo-undelete");
    if (fault) return response.untyped(fault);
    const d = findDeleted(params.owner, params.repo);
    if (!d) return response.untyped(notFound());
    const reason = reasonOf(await request.json().catch(() => null));
    if (!reason) return response.untyped(missingReason());
    const refusal = undeleteRefusal(d);
    if (refusal) return response.untyped(refuse(409, refusal));
    undeleteRepo(d, reason);
    return response(200).json({ full_name: d.record.full_name, id: d.record.id });
  }),

  admin.post("/repos/{owner}/{repo}/unlock", async ({ params, request, response }) => {
    const fault = await gate("admin-repo-unlock");
    if (fault) return response.untyped(fault);
    const r = core.repo(params.owner, params.repo);
    if (!r || ownerHidden(r.owner.login)) return response.untyped(notFound());
    const body = await request.json().catch(() => null);
    const reason = reasonOf(body);
    if (!reason) return response.untyped(missingReason());
    const minutes = Number(body?.minutes);
    if (!Number.isInteger(minutes) || minutes < 1 || minutes > 120) {
      return response.untyped(
        HttpResponse.json(
          {
            message: "Validation Failed",
            documentation_url: DOCS,
            status: "422",
            errors: [
              {
                resource: "AdminAction",
                field: "minutes",
                code: "invalid",
                message: "Unlock for 1 to 120 minutes.",
              },
            ],
          },
          { status: 422 },
        ),
      );
    }
    if (r.visibility !== "private") {
      return response.untyped(
        refuse(
          422,
          `${r.full_name} is ${r.visibility}; only a private repository needs an unlock.`,
        ),
      );
    }
    return response(201).json(unlock(r.full_name, reason, minutes));
  }),

  admin.get("/repos/{owner}/{repo}/audit", async ({ params, response }) => {
    const fault = await gate("admin-repo-audit");
    if (fault) return response.untyped(fault);
    const live = core.repo(params.owner, params.repo);
    if (!live && !findDeleted(params.owner, params.repo)) return response.untyped(notFound());
    return response(200).json(auditFor(`${params.owner}/${params.repo}`));
  }),
];
