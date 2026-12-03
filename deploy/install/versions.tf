terraform {
  # `import` blocks with `for_each` need 1.7.
  required_version = ">= 1.7"
  required_providers {
    cloudflare = {
      source  = "cloudflare/cloudflare"
      version = "~> 5.29"
    }
  }
}

# The token comes from CLOUDFLARE_API_TOKEN: the customer's own login or a token with Zone edit, DNS edit, Zone WAF
# edit, Workers R2 Storage edit, Queues edit, and Workers Scripts read (for the custom domains). It is never the
# deploy token graft-ops holds, which has exactly Workers Scripts Edit, Containers Edit, and Secrets Store Edit.
provider "cloudflare" {}
