# A BYOC or self-hosted install's zone, DNS, buckets, queues, and WAF (design/DESIGN.md, "Install operations", Tools;
# "Deployment modes"; deploy/install/README.md). Terraform owns these and nothing else: Wrangler creates the scripts
# once, graft-ops creates every later version, the operator CLI owns the Spectrum app and the Actions OIDC issuer's
# configuration rule (http_config_settings), and `graftyard vault init` owns the vault account's bucket.

locals {
  sites = { for s in var.sites : s.script => s }
  first = var.sites[0]
  # As workers/site/deploy.mjs names each site's queue (`graft-m1-site-a` has `graft-m1-prsync-a`).
  queue = { for s in var.sites : s.script => replace(s.script, "-site-", "-prsync-") }
  zone  = cloudflare_zone.install.id
  plan  = data.cloudflare_zone_subscription.install.rate_plan.id
  # Rate limiting rules per plan (https://developers.cloudflare.com/waf/rate-limiting-rules/, Availability).
  rate_rules_max = lookup({ free = 1, pro = 2, business = 5, enterprise = 100 }, local.plan, 0)
  # R2's own rule on every new bucket, kept: a lifecycle resource replaces the bucket's whole rule list.
  abort_multipart = {
    id                                 = "Default Multipart Abort Rule"
    enabled                            = true
    conditions                         = { prefix = "" }
    abort_multipart_uploads_transition = { condition = { type = "Age", max_age = 604800 } }
  }
}

# ---- Zone ----

# A new zone starts on Free. Buy Pro or higher in the dashboard, then apply again: the rate rules check the plan.
resource "cloudflare_zone" "install" {
  account = { id = var.account_id }
  name    = var.zone
  type    = "full"
  lifecycle {
    prevent_destroy = true
  }
}

import {
  for_each = var.zone_id == null ? toset([]) : toset([var.zone_id])
  to       = cloudflare_zone.install
  id       = each.value
}

# The zone's plan, read from its subscription (`GET /zones/{id}/subscription`, `rate_plan.id`).
data "cloudflare_zone_subscription" "install" {
  zone_id = cloudflare_zone.install.id
}

# ---- Buckets ----

# `graftyard sites add` finds each one, checks its `location`, and refuses a misplaced one; it never creates or deletes
# a bucket of a mode install (cli/src/sites.rs, `ensure_bucket`). R2 honors `location` only at a name's first create
# and ignores it inside a jurisdiction (design/DESIGN.md, "Install operations", Placement failures), so a misplaced
# bucket outside a jurisdiction is fixed by a new name, while still empty: set the site's `bucket_suffix` and apply.
resource "cloudflare_r2_bucket" "site" {
  for_each     = local.sites
  account_id   = var.account_id
  name         = each.value.bucket_suffix == null ? "${each.key}-packs" : "${each.key}-packs-${each.value.bucket_suffix}"
  location     = each.value.region
  jurisdiction = each.value.jurisdiction
}

# Actions artifacts expire at 90 days (decisions/DECISIONS.md, "`actions-artifacts`", Retention).
resource "cloudflare_r2_bucket_lifecycle" "site" {
  for_each     = local.sites
  account_id   = var.account_id
  bucket_name  = cloudflare_r2_bucket.site[each.key].name
  jurisdiction = each.value.jurisdiction
  rules = [
    local.abort_multipart,
    {
      id                        = "graftyard-actions-artifacts-90d"
      enabled                   = true
      conditions                = { prefix = "actions/artifacts/" }
      delete_objects_transition = { condition = { type = "Age", max_age = 7776000 } }
    },
  ]
}

resource "cloudflare_r2_bucket" "export" {
  account_id = var.account_id
  name       = var.export_bucket
  location   = local.first.region
}

# Only the batches expire: `export-state` is rewritten only by a round that moved, so an install idle for 7 days would
# otherwise lose its cursors (workers/site/deploy.mjs, `--export-bucket`).
resource "cloudflare_r2_bucket_lifecycle" "export" {
  account_id  = var.account_id
  bucket_name = cloudflare_r2_bucket.export.name
  rules = [
    local.abort_multipart,
    {
      id                        = "expire7"
      enabled                   = true
      conditions                = { prefix = "export/" }
      delete_objects_transition = { condition = { type = "Age", max_age = 604800 } }
    },
  ]
}

# The vendor writes signed bundles here (BYOC) with an R2 token scoped to this bucket; graft-ops reads them.
resource "cloudflare_r2_bucket" "releases" {
  account_id = var.account_id
  name       = var.release_bucket
  location   = local.first.region
}

# ---- Queues ----

resource "cloudflare_queue" "prsync" {
  for_each   = local.queue
  account_id = var.account_id
  queue_name = each.value
}

# ---- DNS ----

# The host and mcp.<host> are graft-front's Workers Custom Domains, which make their DNS records and certificates. They
# need graft-front to exist, so they come on the apply after Wrangler created it; workers/front/deploy.mjs then takes
# no --domain.
resource "cloudflare_workers_custom_domain" "host" {
  for_each   = var.front_script == null ? toset([]) : toset([var.host])
  account_id = var.account_id
  zone_id    = local.zone
  hostname   = each.value
  service    = var.front_script
}

resource "cloudflare_workers_custom_domain" "mcp" {
  for_each   = var.front_script == null || var.mcp_script == null ? toset([]) : toset(["mcp.${var.host}"])
  account_id = var.account_id
  zone_id    = local.zone
  hostname   = each.value
  service    = var.front_script
}

# ACME DNS-01 for a lifeboat host, answered in a validation zone in another account (design/DESIGN.md, Lifeboat).
resource "cloudflare_dns_record" "lifeboat_acme" {
  for_each = var.lifeboat_acme == null ? {} : { acme = var.lifeboat_acme }
  zone_id  = local.zone
  name     = "${each.value.name}.${var.zone}"
  type     = "CNAME"
  content  = each.value.target
  ttl      = 300
  proxied  = false
}

# ---- WAF ----

# The zone's http_ratelimit entrypoint, whole: Terraform owns every rule in it. Counted by IP per data center, the only
# characteristics Free and Pro allow.
resource "cloudflare_ruleset" "rate" {
  zone_id     = local.zone
  name        = "graftyard rate limits"
  description = "Abuse limits at the edge (design/DESIGN.md, Stack, WAF)"
  kind        = "zone"
  phase       = "http_ratelimit"
  rules = [for r in var.rate_rules : {
    ref         = r.ref
    description = r.description
    expression  = format("(http.host eq %q and (%s))", var.host, join(" or ", [for p in r.paths : format("starts_with(http.request.uri.path, %q)", p)]))
    action      = "block"
    ratelimit = {
      characteristics     = ["ip.src", "cf.colo.id"]
      period              = r.period
      requests_per_period = r.requests_per_period
      mitigation_timeout  = r.mitigation_timeout
    }
  }]
  lifecycle {
    precondition {
      condition     = contains(var.plans, local.plan)
      error_message = "The zone is on the ${local.plan} plan; the install needs one of ${join(", ", var.plans)}. Upgrade it in the dashboard, then apply again."
    }
    precondition {
      condition     = length(var.rate_rules) <= local.rate_rules_max
      error_message = "The ${local.plan} plan allows ${local.rate_rules_max} rate limiting rules; var.rate_rules holds ${length(var.rate_rules)}."
    }
  }
}
