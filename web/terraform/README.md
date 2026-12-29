# Terraform provider for the Triple-C web service

Manages teams, limits, shared backends and the rules for them of the [web service](../README.md) with Terraform or OpenTofu. It
uses the service's public API with an API token, and nothing else.

Who may sign in, and who is an admin, stays with the settings of the service. Groups stay with the sign-in
provider, whose own Terraform provider can make them: see [below](#the-groups-too).

It needs **Terraform 1.11 or OpenTofu 1.11** for keys of backends, because older ones cannot keep a value out of the
state. They refuse a configuration with a `key`.

## Install

It is in no registry. Build it with Go (the version in `go.mod`) and put it where Terraform and OpenTofu look:

```sh
cd web/terraform
VERSION=0.1.0
PLATFORM=$(go env GOOS)_$(go env GOARCH)
DIRECTORY=~/.terraform.d/plugins/terraform.local/triple-c/triplec/$VERSION/$PLATFORM
CGO_ENABLED=0 go build -trimpath -ldflags "-X main.version=$VERSION" \
    -o "$DIRECTORY/terraform-provider-triplec_v$VERSION" .
```

`terraform init` then finds it as `terraform.local/triple-c/triplec`. Its hash gets into
`.terraform.lock.hcl`, so everybody who uses the configuration needs the same file, or their platform's hash there too.

## The token

An admin makes it in **Admin > API tokens** with the areas that the configuration needs, each to read and
change: `teams`, `limits`, `backends`, `backend_rules`. The data sources need `teams`, `users` or `platforms` to read. With
`secrets` to read, which tells names and never values, a plan can say that a team still has some. What each
area reaches is in the [service's README](../README.md#api-tokens-for-programs).

```sh
read -rs TRIPLEC_TOKEN && export TRIPLEC_TOKEN    # paste it, and press Enter
```

Keep it there rather than in `token`: what the configuration holds, and the value of an ordinary variable, is
in every saved plan. The provider sends the token to `url` only, follows no redirect, and writes it into no log.
**Do not set `TF_LOG_SDK_PROTO_DATA_DIR`**: with it, HashiCorp's library writes all that the provider is given
into files, also keys of backends, and the token if it is in the configuration.

It works until it ends, and only while the admin who made it signs in to the service now and then. When less than 14
days are left, each plan says so.

## Example

```hcl
terraform {
  required_version = ">= 1.11"
  required_providers {
    triplec = {
      source  = "terraform.local/triple-c/triplec"
      version = "~> 0.1"
    }
  }
}

provider "triplec" {
  url = "https://triple-c.example.com"
  # ca_file = "ca.pem" # for a certificate of your own authority
}

variable "litellm_key" {
  type      = string
  ephemeral = true # in no plan
}

variable "bedrock_key" {
  type      = string # ACCESS_KEY_ID:SECRET_ACCESS_KEY
  ephemeral = true
}

data "triplec_platforms" "all" {}

locals {
  # Sizes by their names, of all platforms at a Proxmox. One at AWS can have a size of the same name, which
  # costs money by the hour: name those apart, with "aws".
  proxmox = [for platform in data.triplec_platforms.all.platforms : platform if platform.kind == "proxmox"]
  sizes   = { for size in flatten(local.proxmox[*].sizes) : size.name => size.id... }
}

# They are always there. With this, a change on the page after the plan is refused rather than replaced.
import {
  to = triplec_default_limits.everybody
  id = "default"
}

resource "triplec_default_limits" "everybody" {
  max_systems    = 1
  max_cores      = 2
  max_memory_mib = 8192
  max_data_gib   = 50
  sizes          = local.sizes["small"]
}

resource "triplec_team" "developers" {
  name          = "Developers"
  oidc_group    = local.developers
  manager_group = local.leads
}

resource "triplec_group_limits" "developers" {
  group          = local.developers
  name           = "Developers"
  max_systems    = 5
  max_cores      = 16
  max_memory_mib = 32768
  max_data_gib   = 400
  max_snapshots  = 3 # of each system; without it the number stays
  # Without sizes: all of them.
}

resource "triplec_backend" "litellm" {
  scope       = "team"
  team_id     = triplec_team.developers.id
  kind        = "compatible"
  name        = "LiteLLM"
  address     = "https://litellm.example.com"
  model       = "large"
  small_model = "small"
  key         = var.litellm_key
  key_version = "1" # another one sends the key again
}

resource "triplec_backend" "bedrock" {
  scope       = "global"
  kind        = "bedrock"
  name        = "Bedrock"
  region      = "us-west-2"
  model       = "us.anthropic.claude-opus-4-8"
  role_arn    = "arn:aws:iam::123456789012:role/bedrock" # the key takes it on
  key         = var.bedrock_key
  key_version = "1"
}

# Nobody opens Claude Code with anything else. Without a rule nobody is limited.
resource "triplec_backend_rule" "everybody" {
  scope        = "everybody"
  backends     = [triplec_backend.bedrock.id, triplec_backend.litellm.id]
  own_backends = false
  own_keys     = false
  claude_login = false
}
```

`local.developers` and `local.leads` are the groups as the sign-in provider sends them. They come from the next
section, or are written out.

### The groups too

**Not tried**: these two are written from the documentation of the providers. Membership can be managed there too.
A new group works for somebody after they sign in to the service again.

Microsoft Entra ID sends the object IDs of groups. The app registration has to send the groups claim, as in the
[service's README](../README.md#microsoft-entra-id):

```hcl
data "azuread_client_config" "current" {}

resource "azuread_group" "triplec" {
  for_each         = toset(["developers", "leads"])
  display_name     = "triple-c-${each.key}"
  owners           = [data.azuread_client_config.current.object_id]
  security_enabled = true
}

locals {
  developers = azuread_group.triplec["developers"].object_id
  leads      = azuread_group.triplec["leads"].object_id
}
```

Authentik sends their names:

```hcl
resource "authentik_group" "triplec" {
  for_each = toset(["developers", "leads"])
  name     = "triple-c-${each.key}"
}

locals {
  developers = authentik_group.triplec["developers"].name
  leads      = authentik_group.triplec["leads"].name
}
```

## What there is

| Resource | Attributes | Import by |
|---|---|---|
| `triplec_team` | `name`, `oidc_group`; optional `manager_group` | ID |
| `triplec_default_limits` | the limits | `default` |
| `triplec_group_limits` | `group`, the limits; optional `name` | the group |
| `triplec_user_limits` | `user_id`, the limits | the user's ID |
| `triplec_backend` | `scope` (`team` or `global`), `kind` (`ollama_cloud`, `ollama`, `compatible` or `bedrock`), `name`, `model`; `team_id` for a team; `address` for `ollama` and `compatible`; `region` for `bedrock`; optional `small_model`, `key` with `key_version`, for `ollama` and `compatible` `mac_address`, and for `bedrock` `role_arn` | ID |
| `triplec_backend_rule` | `scope` (`everybody`, `group` or `user`), `backends`, `own_backends`, `own_keys`, `claude_login`; `group` or `user_id` as the scope says; optional `name` for a group | `everybody`, `group=` with the group, or `user=` with the ID |

The limits are `max_systems`, `max_cores`, `max_memory_mib` and `max_data_gib`, which all have to be there, and `sizes`.
**Without `sizes`, or with `null`, all sizes can be chosen; with `[]` none.** 0 is a limit like any other: nothing.

`max_snapshots`, from 0 to 10, is optional: how many [snapshots](../README.md#snapshots) each system may have. **Without it the
number stays as it is**, also if somebody changes it on the page, and it does not go back to a default if it is taken out
of the configuration. New limits of a group or user begin with
[the number that held before](../README.md#what-each-user-may-have). It needs a service with migration 21 or later, the
first with snapshots; without `max_snapshots`, the provider works with an older one too. There is no resource for a
snapshot: `terraform destroy` would take away somebody's way back.

**`bedrock`** needs a key, as `ACCESS_KEY_ID:SECRET_ACCESS_KEY` of an IAM user, a `role_arn`, or both. What that user and that
role may do, and what it costs whom, is in the
[service's README](../README.md#backends-ollama-litellm-and-amazon-bedrock). It needs a service with migration 22 or later.

**`mac_address`** is the hardware address of the backend's computer, if Triple-C is to
[wake it](../README.md#waking-the-computer-of-a-backend). It needs a service with migration 37 or later. Without it, the
provider works with an older one too.

**`triplec_backend_rule`** says [what people may open Claude Code with](../README.md#only-these-backends): `backends` are the
shared ones that may be used, `[]` for none, and the three others whether people may use backends, keys and a login at Claude
of their own. A key that a team's manager has saved for the team counts as one of their own. A rule for a user takes the place
of all others, also of stricter ones that are made later. The token needs the area `backend_rules`. It decides what Triple-C gives to terminals. It does not stop somebody from signing in to Claude in a shell: for
that, limit the network of the systems. It needs a service with migration 28 or later.

| Data source | What it has | Area |
|---|---|---|
| `triplec_teams` | `teams`: `id`, `name`, `oidc_group`, `manager_group` | `teams` |
| `triplec_users` | `users`: `id`, `label`, `email`, `is_admin`, `groups`, `blocked`. All of that gets into the state | `users` |
| `triplec_platforms` | `platforms`: `id`, `name`, `kind` (`proxmox` or `aws`), `enabled`, `sizes` with `id`, `name`, `cores`, `memory_mib`, `data_gib` | `platforms` |
| `triplec_token` | `name`, `areas`, `ends_at`, `works_until` | none |

## What to know

- **If somebody changes the same thing on the page**, the next plan shows it and the next apply changes it back. If that
  happens between plan and apply, the apply changes nothing there and says so. What was deleted on the page is made again.
- Something that is there already is not taken over, also if it is just the same: import it.
- **The limits for everybody** are always there, so the first apply replaces them. The plan warns and says what they are. If
  somebody changes them between that plan and its apply, they are replaced all the same, and only the apply's warning has
  the values that are lost. To have such a change refused, import them first (`default`). Destroying leaves them as they are.
- **A key** is sent when `key_version` changes, and only then. With another `kind` or `address`, or if the
  `region` goes from AWS to AWS GovCloud or back, it has to be sent again, so change `key_version` too. The service never tells what a key is: after any change of the backend on the page, the
  provider plans to send the key again. After an import it does so once.
- Without `key` and `key_version`, a key that somebody entered on the page stays, and `has_key` says that there is one.
- **Another `scope` or `team_id` replaces a backend.** The new one has another ID, so systems that had chosen the old one
  have to choose again, and a key that was entered on the page is lost.
- **Another `oidc_group` gives the team to other people**, with all its secrets and backends. In the plan that is only
  a changed text.
- A team cannot be deleted while it has secrets, or backends that Terraform does not manage. An apply deletes the backends
  in Terraform first, with their keys, and only then the team. So the plan stops if the team has secrets, names the
  backends that it has, and says what the token may not see. It cannot do so for a team that is **replaced**
  (`-replace`, `taint`), which the provider is not told, nor for a secret that is added after the plan.
- Terraform writes all text in composed Unicode (NFC). A group whose name the sign-in provider sends decomposed is another
  one for the service, so its members do not get what Terraform sets for it.
- The service allows 30 changes a minute for each token. The provider waits for its turn, so 100 new things take some
  minutes. It also waits up to two minutes for a service that restarts, and sends nothing twice that must not be.
- Names of teams, and of backends in one place, are unique. To swap two names, give one of them another name first.

## Development

```sh
go test ./...                          # without a service
./test.sh "$(mktemp -d)"               # with one, and with OpenTofu and Terraform: needs Docker and Rust
```

`test.sh` fetches Go, OpenTofu and Terraform in fixed versions into that directory, which you remove afterwards. Terraform is
under the Business Source License, which allows this use; nothing here contains it.
