output "zone_id" {
  description = "The zone id `graftyard ssh spectrum --zone` and `graftyard oidc bic-rule --zone` take."
  value       = cloudflare_zone.install.id
}

output "name_servers" {
  description = "Point the domain's registrar at these to activate a new zone."
  value       = cloudflare_zone.install.name_servers
}

output "plan" {
  value = local.plan
}

output "buckets" {
  description = "Each site's pack bucket, by script: what `graftyard sites add` finds and records."
  value       = { for k, b in cloudflare_r2_bucket.site : k => { name = b.name, location = upper(local.sites[k].region) } }
}

output "queues" {
  value = { for k, q in cloudflare_queue.prsync : k => q.queue_name }
}
