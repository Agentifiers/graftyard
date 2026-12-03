# A self-hosted install in one account: three sites and one spare per continent, as `graftyard sites add` and
# `sites add-spare --regions wnam,eeur,oc` will record them. Every name and id here is an example.
account_id     = "00000000000000000000000000000000"
zone           = "acme.example"
host           = "git.acme.example"
export_bucket  = "graft-export"
release_bucket = "graft-releases"
sites = [
  { script = "graft-site-a", region = "enam" },
  { script = "graft-site-b", region = "weur" },
  { script = "graft-site-c", region = "apac" },
  { script = "graft-spare-wnam", region = "wnam" },
  { script = "graft-spare-eeur", region = "eeur" },
  { script = "graft-spare-oc", region = "oc" },
]
# After Wrangler created them (deploy/install/README.md, step 6):
# front_script = "graft-front"
# mcp_script   = "graft-mcp"
