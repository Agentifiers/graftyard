import createClient from "openapi-fetch";
import { waitForMocks } from "@/api/client";

// Graftyard's own site-admin API under /api/graftyard/v1/admin (build package M7-WP13):
// tombstoned accounts and repositories that a site admin restores within 90 days, the
// SiteAdmin bypass that unlocks a private repository for a while, and the site-admin
// audit entries on a repository's chain. GHES 3.22 has none of these, so the types are
// written here.

export type Tombstone = { deleted_at: string; retain_until: string; deleted_by: string };

export type AdminAccount = {
  id: number;
  login: string;
  kind: "user" | "organization";
  suspended: boolean;
  deleted: Tombstone | null;
};

export type DeletedRepo = {
  id: number;
  name: string;
  full_name: string;
  deleted_at: string;
  retain_until: string;
  deleted_by: string | null;
};

export type Unlock = { until: string; admin: string; reason: string };

export type AuditAction = "unlock" | "bypass" | "undelete";

export type AuditEntry = {
  at: string;
  admin: string;
  action: AuditAction;
  reason: string;
  until?: string;
};

export type AdminError = {
  message: string;
  documentation_url?: string;
  status?: string;
  errors?: { resource: string; field: string; code: string; message?: string }[];
};

// ---- openapi-typescript's shape ----

type Headers = { headers: { [name: string]: unknown } };
type Json<T> = Headers & { content: { "application/json": T } };
type Empty = Headers & { content?: never };
type Body<T> = { content: { "application/json": T } };
type Params<P> = { query?: never; header?: never; path: P; cookie?: never };
type Reason = { reason: string };
type Login = { login: string };
type Repo = { owner: string; repo: string };

export type AdminPaths = {
  "/accounts/{login}": {
    get: {
      parameters: Params<Login>;
      requestBody?: never;
      responses: { 200: Json<AdminAccount>; 404: Json<AdminError> };
    };
    delete: {
      parameters: Params<Login>;
      requestBody: Body<Reason>;
      responses: {
        204: Empty;
        404: Json<AdminError>;
        409: Json<AdminError>;
        422: Json<AdminError>;
      };
    };
  };
  "/accounts/{login}/undelete": {
    post: {
      parameters: Params<Login>;
      requestBody: Body<Reason>;
      responses: {
        200: Json<AdminAccount>;
        404: Json<AdminError>;
        409: Json<AdminError>;
        422: Json<AdminError>;
      };
    };
  };
  "/owners/{login}/deleted": {
    get: {
      parameters: Params<Login>;
      requestBody?: never;
      responses: { 200: Json<DeletedRepo[]>; 404: Json<AdminError> };
    };
  };
  "/repos/{owner}/{repo}/undelete": {
    post: {
      parameters: Params<Repo>;
      requestBody: Body<Reason>;
      responses: {
        200: Json<{ full_name: string; id: number }>;
        404: Json<AdminError>;
        409: Json<AdminError>;
        422: Json<AdminError>;
      };
    };
  };
  "/repos/{owner}/{repo}/unlock": {
    post: {
      parameters: Params<Repo>;
      requestBody: Body<Reason & { minutes: number }>;
      responses: { 201: Json<Unlock>; 404: Json<AdminError>; 422: Json<AdminError> };
    };
  };
  "/repos/{owner}/{repo}/audit": {
    get: {
      parameters: Params<Repo>;
      requestBody?: never;
      responses: { 200: Json<AuditEntry[]>; 404: Json<AdminError> };
    };
  };
};

export const ADMIN_BASE = "/api/graftyard/v1/admin";

export const gyAdmin = createClient<AdminPaths>({ baseUrl: ADMIN_BASE });
gyAdmin.use(waitForMocks);

export const RETENTION_DAYS = 90;
export const DAY_MS = 86_400_000;
