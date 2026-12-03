variable "account_id" {
  description = "The install account: install.toml's `account`."
  type        = string
}

variable "zone" {
  description = "The Cloudflare zone the install's host lives in, such as acme.example."
  type        = string
}

variable "zone_id" {
  description = "An existing zone to adopt instead of creating one. Terraform imports it on the first apply."
  type        = string
  default     = null
}

variable "host" {
  description = "The install's host, install.toml's `zone`, such as git.acme.example. The rate rules match it alone."
  type        = string
}

variable "plans" {
  description = "Zone plans the install accepts. Pro or higher carries HTTPS pushes up to 100 MB (design/DESIGN.md, \"What each mode requires of the customer\")."
  type        = list(string)
  default     = ["pro", "business", "enterprise"]
}

variable "sites" {
  description = <<-EOT
    Every site `graftyard sites add` and `sites add-spare` will record, spares included, in id order. Each gets its
    bucket `<script>-packs` in its region, which `sites add` then finds and checks, and its `PrSync` queue, named as
    workers/site/deploy.mjs names it (`-site-` becomes `-prsync-`). `bucket_suffix` n (1 or 2) names the bucket
    `<script>-packs-<n>` instead, the names `sites add` tries after a misplaced bucket.
  EOT
  type = list(object({
    script        = string
    region        = string
    jurisdiction  = optional(string)
    bucket_suffix = optional(number)
  }))
  validation {
    condition     = alltrue([for s in var.sites : contains(["enam", "wnam", "weur", "eeur", "apac", "oc"], s.region)])
    error_message = "A site's region is enam, wnam, weur, eeur, apac, or oc."
  }
  validation {
    condition     = alltrue([for s in var.sites : s.jurisdiction == null || contains(["eu", "us"], coalesce(s.jurisdiction, "x"))])
    error_message = "A site's jurisdiction is eu or us."
  }
  validation {
    condition     = alltrue([for s in var.sites : s.bucket_suffix == null || contains([1, 2], coalesce(s.bucket_suffix, 0))])
    error_message = "A site's bucket_suffix is 1 or 2."
  }
  validation {
    condition     = length(var.sites) >= 3 && length(distinct([for s in var.sites : s.script])) == length(var.sites)
    error_message = "An install has at least three sites, each with its own script."
  }
}

variable "export_bucket" {
  description = "The change feed's bucket, in the first site's region (workers/site/deploy.mjs --export-bucket)."
  type        = string
}

variable "release_bucket" {
  description = "The bucket graft-ops reads signed releases from (its `RELEASES` binding), in the first site's region."
  type        = string
}

variable "front_script" {
  description = "graft-front, once Wrangler has created it: the host becomes its Workers Custom Domain. Leave null on the first apply."
  type        = string
  default     = null
}

variable "mcp_script" {
  description = "graft-mcp, once created, served at mcp.<host> through graft-front (workers/front/deploy.mjs --mcp)."
  type        = string
  default     = null
}

variable "lifeboat_acme" {
  description = "A lifeboat's `_acme-challenge` CNAME into its validation zone in a separate account, such as {name = \"_acme-challenge.lifeboat\", target = \"lifeboat.validation.example\"}."
  type = object({
    name   = string
    target = string
  })
  default = null
}

variable "rate_rules" {
  description = <<-EOT
    The zone's rate limiting rules (design/DESIGN.md, Stack, WAF). Pro allows 2 rules counted by IP, periods up to 60 s
    and mitigation up to 1 h, matching on host and path (https://developers.cloudflare.com/waf/rate-limiting-rules/).
    `paths` are path prefixes on the install's host. The limits are [guess]: high enough that a device-flow poll, an
    install's `Tokens` precreation, or an office behind one NAT address is never blocked, since a rule that blocks git
    is a bad-config failure (design/DESIGN.md, Failure modes, front door).
  EOT
  type = list(object({
    ref                 = string
    description         = string
    paths               = list(string)
    period              = number
    requests_per_period = number
    mitigation_timeout  = number
  }))
  default = [
    {
      ref                 = "graftyard_release"
      description         = "Signed Release entries and Tokens precreation: the signatures are the credential"
      paths               = ["/api/graftyard/v1/release/"]
      period              = 10
      requests_per_period = 100
      mitigation_timeout  = 60
    },
    {
      ref                 = "graftyard_login"
      description         = "Sign-in, OAuth, and device-flow token exchange"
      paths               = ["/login/"]
      period              = 60
      requests_per_period = 300
      mitigation_timeout  = 60
    },
  ]
}
