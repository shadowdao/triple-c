# Triple-C AWS policies

These are the IAM policies for running Triple-C workspaces on AWS (ECS). Attach them to the IAM
users, groups, roles or SSO permission sets of the people who use Triple-C. The app reports which
tier the signed-in identity has under **Settings → Hosts → Check**.

| File | What it is |
|---|---|
| `policies/workspace-user.json` | The **workspace user** tier, part 1: create, start, stop, connect to and delete **their own** workspaces in an existing environment |
| `policies/workspace-user-tasks.json` | The **workspace user** tier, part 2: register and tag **their own** ECS task definitions, read **their own** secrets, and read Fargate prices for the cost estimate (`workspace-user.json` has no room left) |
| `policies/environment-admin.json` | The **environment admin** tier, part 1: apply and destroy the environment and onboarding modules (`terraform/`) with OpenTofu, and keep their state |
| `policies/environment-admin-network.json` | The **environment admin** tier, part 2: the network those modules create (VPC, subnets, gateways, routes, security groups) |
| `policies/environment-admin-compute.json` | The **environment admin** tier, part 3: per-user EC2 capacity the onboarding module creates (phase 7): capacity providers, launch templates, the launch rules, the instance role passed to EC2, the ECS-optimized AMI parameter |
| `policies/environment-admin-scaling.json` | The **environment admin** tier, part 4: the per-user Auto Scaling groups, instance profiles and the Auto Scaling/ECS service-linked roles |
| `policies/permissions-boundary.json` | The **permissions boundary** every Triple-C role must carry. It is never attached to a person |

The workspace tier is **two** files and the admin tier **four**, because one managed policy
holds only 6,144 characters; every file of a tier is required, and the app's **Copy** lists every
file of a tier. An environment admin attaches all six tier files (both workspace user files and
the four admin files): the admin files add environment management on top of everything a
workspace user can do. Explicit Deny statements in any file apply to anyone
who has it attached.

## Workspace user

**EC2 users need a `triple-c-user` principal tag.** An admin gives each user who gets EC2
capacity a unique tag value of 1 to 32 letters, digits and single hyphens (not starting or ending
with one; `validate_ec2_user_tag` in `tofu_modules.rs`):

- **IAM Identity Center:** Settings → *Attributes for access control* → add key `triple-c-user`
  with a value such as `${path:userName}`, as long as every user's value is valid as above and
  unique (sanitise in the identity source if usernames hold `@`, `.` or `_`, e.g. a dedicated
  user attribute). The permission set's sessions then carry `aws:PrincipalTag/triple-c-user`.
- **IAM users or roles:** tag the user (or the role they assume) `triple-c-user = <value>`.

The same value goes into the user's onboarding (`ec2_user_tag`), which names their cluster.
A user without the tag can't run anything on a per-user EC2 cluster (Fargate is unaffected), and
a user whose tag differs from their onboarding's can't run on the cluster it created.

**Setting up EC2 capacity (admin, once per user).** Phase 7 is opt-in per onboarding. In order:

1. Re-apply the **boundary** (version 2; see "One-time setup: the boundary policy"). Without it
   the instance role's ECS agent calls are denied and no instance registers.
2. Attach all four admin files to whoever onboards (`environment-admin-compute.json` and
   `-scaling.json` are the phase 7 ones; measured sizes under "Attaching the tier policies").
3. Give the user the `triple-c-user` principal tag (above). Before an admin-bundle apply, check
   that **no cluster or Auto Scaling group named `triple-c-<env>--u-<tag>` exists**: the app's own
   pre-apply check refuses a name that belongs to another onboarding (by the resources'
   `triple-c:owner` tag, with the user record as fallback). A bundle run by hand has no such check
   in the module (it would take over a cluster of that name), so the bundle's `README.txt` has an
   "EC2 capacity" step with the three commands; run them right before `tofu apply`.
4. Onboard with `ec2_instance_type` (supported types below), `ec2_max_instances` (1 to 4) and
   `ec2_user_tag` (the same value as the tag). Idle capacity scales to zero (min 0), so the
   first start after about 17 minutes of idleness takes 3.5 to 4 minutes.

**Caveats of `triple-c-user`.** It is the isolation boundary between EC2 users, so treat it as one.

- **Session tags override role tags.** If a role's trust policy lets the caller pass session tags
  (`sts:TagSession`), the caller can set `triple-c-user` to another user's value and run tasks on
  that user's cluster. Trust policies of roles that carry the tag must not allow `sts:TagSession`
  (or must restrict it with `aws:TagKeys` so `triple-c-user` can't be passed).
- **The identity-source attribute must not be user-editable.** For IAM Identity Center the
  attribute behind `triple-c-user` must be one only an admin can change (not a self-service
  profile field); otherwise a user can claim another's value. Likewise no workspace user may be
  able to `iam:TagUser`/`iam:TagRole` the tagged principal.
- **A role shared by several people is one EC2 identity.** The tag belongs to the role, so
  everyone who assumes it has the same cluster and can use each other's instance (and, with
  Docker access, its root). Give each person their own tagged role or permission set.

Every per-user resource is tagged `triple-c:owner = ${aws:userid}`. That value is the `UserId`
printed by `aws sts get-caller-identity`. The policy uses this tag so that a user can only do the
following:

- **Run tasks.** The task definition must be a `triple-c-*` one tagged with the user's own owner
  ID, and the cluster must be a `triple-c-*` one. The new task is tagged with the user's owner ID.
  The user can pass only `triple-c-*` roles tagged with their owner ID, and only to ECS tasks.
  **Per-user EC2 clusters** (phase 7) are `triple-c-<env>--u-<user tag>`, and two Denies in
  `workspace-user-tasks.json` keep everyone else off them: `RunTask`/`StartTask` on a
  `cluster/triple-c-*--u-*` cluster is denied unless it is
  `cluster/triple-c-*--u-${aws:PrincipalTag/triple-c-user}`, and denied outright when the caller
  has no `triple-c-user` principal tag (so a missing tag never falls through, however IAM resolves
  the variable). Environment names and user tags can't contain `--`, so an environment's (Fargate)
  cluster never matches the pattern and one user's pattern never matches another's cluster.
- **Register their own task definitions** (`workspace-user-tasks.json`). `ecs:RegisterTaskDefinition`
  on `triple-c-*` families needs `triple-c:owner = ${aws:userid}` in the request and only the three
  ordinary tag keys. `ecs:TagResource` on a task definition is allowed only at registration
  (`ecs:CreateAction = RegisterTaskDefinition`, same owner and tag-key conditions), so a
  definition can never be retagged. Users **cannot retire** task definitions, not even their own
  (ruling R8): ECS authorizes `ecs:DeregisterTaskDefinition` against `*` only, with no tag
  condition, so allowing it would let any user deregister any revision in the account. Removing a
  project leaves its revisions registered (they hold no secret values and cost nothing, and
  `RunOwnTasks` still needs the owner tag, so nobody else can run them); an admin clears them
  (see "Clearing workspace task definitions"). A task definition that names a task or
  execution role is also authorized with `iam:PassRole` on it, which `PassOwnTaskRoles` already
  covers (owner-tagged `triple-c-*` roles, to ECS tasks only; a unit test checks both roles).
  `RunOwnTasks` still requires the definition's owner tag, so a user can run only definitions they
  registered. The `*` in `task-definition/triple-c-*` matches `family:revision` too.
  - **Residual risk: polluting another owner's family.** The family name carries the owner key,
    which IAM cannot condition on, so any workspace user can register a *revision* into another
    owner's `triple-c-*` family and make it the family's latest. It cannot run or steal anything
    (`RunOwnTasks` needs the owner tag, and the new revision carries the attacker's), and the
    policy cannot close this. The app's mitigation: it always runs the exact `family:revision`
    ARN its own register call returned, and when it looks up an existing revision it accepts
    only one tagged with the caller's own owner ID, never "latest of the family".
- **Read their own secrets.** `secretsmanager:GetSecretValue` on `triple-c/*` secrets tagged with
  their owner ID, so a second machine can read the agent token and attach to a running task
  (`ReadOwnSecrets`). An explicit Deny (`NeverReadEnvironmentSecrets`) refuses it on any secret
  tagged `triple-c:component`, even one that also carries their owner tag. (`NeverTouchEnvironmentSecrets`
  in `workspace-user.json` covers writes; it has no room for another action.) Reading also
  needs `kms:Decrypt` through Secrets Manager on the environment key, which the first file grants.
- **Work with their own tasks.** They can stop them, `ecs execute-command` into them, and open an
  SSM session to them. They can end or resume only sessions they started, and open data channels
  (`ssmmessages:OpenDataChannel`) only on those.
  - `ecs:ExecuteCommand` is authorized against the **cluster** as well as the task, so the policy
    also allows it on `triple-c-*` clusters with no condition. The owner rule is on the task, and
    both must pass.
- **Manage their own secrets.** They can create, update and delete `triple-c/*` secrets tagged with
  their owner ID.
  - A secret must be encrypted with an **environment KMS key**, meaning one tagged
    `triple-c:component`. `CreateSecret` must name the key by its full ARN in `KmsKeyId` (a key
    ID, an alias or no key at all is refused), and the user can use KMS
    (`Encrypt`/`GenerateDataKey`/`Decrypt`) only through Secrets Manager and only with environment
    keys. Secrets Manager needs `kms:Decrypt` as well as `GenerateDataKey` to create or update a
    secret on a customer key.
  - A secret on any other key is refused by an **explicit Deny**: `kms:Encrypt` and
    `kms:GenerateDataKey*` through Secrets Manager on a key without `triple-c:component`. The Deny
    is needed because the AWS-managed `aws/secretsmanager` key, or any customer key whose key
    policy grants account principals directly, needs no identity-policy Allow; without the Deny
    such a `CreateSecret` succeeds. Keeping every user secret on the environment key keeps it
    under the key policy the environment module controls. (The permissions boundary does *not*
    stop a task role decrypting an `aws/secretsmanager` secret: that key's policy grants the
    caller directly.)
  - Every `TagResource` on a secret must carry `triple-c:owner = ${aws:userid}` in the request,
    even when it only adds `triple-c:project`.
  - A secret tagged `triple-c:component` belongs to the environment. A workspace user can never
    tag, untag, overwrite or delete one; an explicit Deny enforces this.
- **Manage their own access points.** They can create and delete EFS access points tagged with
  their owner ID, and create them only on **their own** file system: one tagged
  `triple-c:component` (their onboarding module tags it `user-onboarding`) *and*
  `triple-c:owner = ${aws:userid}`. Each user has their own file system (strict tenancy), so
  another user's file system is refused even though it is Triple-C's. The `TagResource` that a
  tagged `CreateAccessPoint` needs is authorized against the **file system**, not the new access
  point (verified live, phase 5), so `TagOwnAccessPointsAtCreate` names `file-system/*` and is
  confined by `elasticfilesystem:CreateAction = CreateAccessPoint`.
- **What removing a project removes.** Removing a project (or only its AWS resources) stops its
  task and deletes its secret **at once** (`ForceDeleteWithoutRecovery`, ruling R10: the app
  rebuilds it from local data, and a secret left pending deletion would make the next start's
  `CreateSecret` fail). "Also remove the workspace's file-system access point" deletes only the
  **access point** (ruling R9): the files under it (the Claude login, history, SSH keys) stay on
  the user's own EFS file system, which only their own task role can read, until the user is
  offboarded (destroying their onboarding module removes the file system). Starting the same
  project on AWS again creates a new access point onto the same directory. Task definition
  revisions stay registered (R8).
- **Set only the ordinary tag keys.** Every request that tags something may set only
  `triple-c:owner`, `triple-c:project` and `triple-c:environment` (`aws:TagKeys`). This applies to
  `RunTask`, the ECS and EFS tag-on-create calls, `CreateSecret`, and secret `TagResource`. A
  workspace user can never set `triple-c:component`, which marks environment resources and which
  the Denies and phase-4 detection trust.
- **Inspect their own principal, as far as IAM can say so.** `iam:GetRole` and
  `iam:SimulatePrincipalPolicy`, which the app's permission check uses on the caller's own
  principal. An IAM user may inspect only itself (`user/${aws:username}`, with or without a path).
  "My own role" cannot be written: IAM refuses `${aws:PrincipalArn}` as a Resource (verified live,
  "must be in ARN format or \"*\"") and has no role-name variable. So the `InspectOwnPrincipal`
  statement names the roles people actually sign in with:
  - `role/aws-reserved/sso.amazonaws.com/*`, the IAM Identity Center permission-set roles;
  - `role/triple-c-*`.

  A caller on any other role cannot read or simulate its role, so the permission check falls back
  to probes and reports **Insufficient**, naming `iam:GetRole`. If your users sign in through other
  roles, add those roles' ARNs or path prefixes (for example `arn:aws:iam::*:role/engineers/*`)
  to `InspectOwnPrincipal` in both tier policies. Everything matched there can be read and
  simulated by every holder of the policy, so keep it to the sign-in roles.
- **Read Fargate prices** (`workspace-user-tasks.json`, `ReadFargatePrices`). `pricing:GetProducts`
  on `*`: the Price List API has no resource types or condition keys, and prices are public. The
  app asks it (in us-east-1, service `AmazonECS`) for the workspace region's on-demand Fargate
  vCPU, memory and ephemeral-storage rates, caches them for a day and shows an estimated hourly
  cost in the project's Host settings and Overview. Without this permission the estimate reads
  "Estimate unavailable"; nothing else depends on it.
- **Read environment information.** This covers ECS, the `/triple-c/*` SSM parameters (the
  environment records), the secret list, EFS, and the `/triple-c/*` log groups. Listing is not a
  secret; the app filters by owner for display. A workspace user sees only environments that have
  a record: the OpenTofu state bucket is admin-only.

## Environment admin

The admin tier applies (and destroys) the OpenTofu modules in `terraform/` with the admin's own
credentials: the provider calls AWS as the admin, so the policy must allow every call it makes,
and nothing runs with more than the admin holds. It covers:

- the per-account state bucket `triple-c-tfstate-<account>-<region>` (created by the app, tagged
  `triple-c:component=state`, then read and written by OpenTofu's S3 backend, lock files included);
- `triple-c-*` IAM roles, and reading the `triple-c-permissions-boundary` policy;
- ECS clusters (the environment's: Fargate and Fargate Spot; a user's: their own EC2 capacity
  provider) and task definitions;
- the network: VPCs, subnets, an internet gateway, route tables and routes, an Elastic IP and NAT
  gateway, security groups and their rules (`environment-admin-network.json`);
- EFS file systems, mount targets and file-system policies, and KMS keys and aliases;
- `/triple-c/*` log groups and `/triple-c/*` SSM parameters (including each user's compute record
  `/triple-c/users/<env>/<owner key>`);
- per-user EC2 capacity (`environment-admin-compute.json` and `-scaling.json`, phase 7): the
  user's own `triple-c-<env>--u-<user tag>` cluster, capacity provider (`triple-c-*--u-*`), a
  component-tagged launch template and `triple-c-*--u-*` Auto Scaling group (pinned to a template version, no load balancer, supported
  instance types only), the `triple-c-*` instance profile, passing `triple-c-*-instance` roles to
  EC2, reading the ECS-optimized AMI's public SSM parameter, and the Auto Scaling and ECS
  service-linked roles.

**Supported instance types.** Launches and groups are limited to the types the app sizes
(`ec2_instance_spec` in `models/project.rs`, pinned to the policy by a test): `m7i`, `m7g`, `c7i`,
`c7g`, `r7i`, `r7g` in `large` to `4xlarge`, and `t3`, `t4g` in `large` to `2xlarge`. No GPU,
accelerator or metal types. An onboarding with any other type is denied at apply; supporting one
means adding it to that table and to the three lists (`ec2:InstanceType` in the compute file,
`autoscaling:InstanceTypes` twice in the scaling file) together.

**Clearing workspace task definitions.** Removing a project leaves its revisions registered
(family `triple-c-<env>-<owner key>-<project id, 12 chars>`). The admin tier may deregister any
revision (`ecs:DeregisterTaskDefinition` on `*`), so an admin clears an environment's with:

```sh
aws ecs list-task-definitions --family-prefix triple-c-<env>- --query 'taskDefinitionArns[]' --output text \
  | xargs -r -n1 aws ecs deregister-task-definition --task-definition >/dev/null
```

Deregistered revisions become INACTIVE; ECS keeps them until they are deleted with
`ecs:DeleteTaskDefinitions`, which the admin tier does not grant (an account administrator can).
A task still running from a revision keeps running.

Not in the policy: ECR (tasks pull from GHCR). Phase 7's EC2 capacity added custom ECS capacity
providers and passing roles to EC2. The `triple-c-*-instance` name on that PassRole keeps a
user's task and execution roles from being handed to an instance by mistake; it is **not** a
fence against the admin, who can create a bounded role under any `triple-c-*` name. What fences
an instance role is the permissions boundary, as for every Triple-C role.

### What each module resource needs

`app/src-tauri/src/aws/tofu_modules/tests.rs` (`MODULE_CALLS`) maps every resource type, data
source and the S3 backend the modules use to the IAM actions the AWS provider calls to create,
read, tag, update and delete it, and a test evaluates each against the admin files. A live apply
and destroy of every module as a role holding only the admin files (see "Live verification") is
the proof; an action it shows missing is added to the table, the policy, the check table in
`policies.rs` and this list together.

| Resource | Actions (authorized against) |
|---|---|
| `aws_ecs_cluster` | `ecs:CreateCluster`, `TagResource` (at create), `DescribeClusters`, `ListTagsForResource`, `UpdateCluster`, `UntagResource`, `DeleteCluster` (cluster `triple-c-*`) |
| `aws_ecs_cluster_capacity_providers` | `ecs:PutClusterCapacityProviders`, `DescribeClusters` (the cluster; untaggable) |
| `aws_security_group` | `ec2:CreateSecurityGroup` (group: request tag; VPC: any, since EC2 shows the VPC no request tag), `CreateTags` (at create), `RevokeSecurityGroupEgress` (AWS's default rule), `Authorize`/`RevokeSecurityGroupIngress`/`Egress` and `UpdateSecurityGroupRuleDescriptions*` (tagged group; new rules: `security-group-rule/*`), `CreateTags`/`DeleteTags`, `DeleteSecurityGroup` (tagged), `Describe*` |
| `aws_kms_key` | `kms:CreateKey` (request tag), `TagResource`, `DescribeKey`, `GetKeyPolicy`, `GetKeyRotationStatus`, `ListResourceTags`, `EnableKeyRotation`, `PutKeyPolicy`, `UpdateKeyDescription`, `UntagResource`, `ScheduleKeyDeletion` (tagged key) |
| `aws_kms_alias` | `kms:CreateAlias`/`UpdateAlias`/`DeleteAlias` (alias `triple-c-*` and the tagged key; untaggable), `ListAliases` |
| `aws_cloudwatch_log_group` | `logs:CreateLogGroup`, `TagResource`, `PutRetentionPolicy`, `ListTagsForResource`, `UntagResource`, `DeleteRetentionPolicy`, `DeleteLogGroup` (`/triple-c/*`), `DescribeLogGroups` (`*`) |
| `aws_ssm_parameter` | `ssm:PutParameter`, `AddTagsToResource`, `GetParameter`, `ListTagsForResource`, `RemoveTagsFromResource`, `DeleteParameter` (`/triple-c/*`), `DescribeParameters` (`*`) |
| `aws_vpc` | `ec2:CreateVpc` (request tag), `CreateTags` (at create), `ModifyVpcAttribute` (DNS hostnames), `CreateTags`/`DeleteTags`, `DeleteVpc` (tagged), `Describe*` |
| `aws_internet_gateway` | `ec2:CreateInternetGateway`, `CreateTags` (at create), `Attach`/`DetachInternetGateway` (tagged gateway and VPC), `DeleteInternetGateway`, `Describe*` |
| `aws_subnet` | `ec2:CreateSubnet` (subnet: request tag; VPC: tagged), `CreateTags` (at create), `ModifySubnetAttribute`, `DeleteSubnet` (tagged), `Describe*` |
| `aws_route_table` | `ec2:CreateRouteTable` (table: request tag; VPC: tagged), `CreateTags` (at create), `DeleteRouteTable` (tagged), `Describe*` |
| `aws_route` | `ec2:CreateRoute`, `ReplaceRoute`, `DeleteRoute` (the tagged route table; untaggable) |
| `aws_route_table_association` | `ec2:AssociateRouteTable`, `DisassociateRouteTable` (the tagged route table and subnet; untaggable). Never `ReplaceRouteTableAssociation`: it names no subnet when it swaps a VPC's main route table, so it could re-route a VPC that isn't Triple-C's; the modules never change an association's table |
| `aws_eip` | `ec2:AllocateAddress` (request tag), `CreateTags` (at create), `ReleaseAddress` (tagged), `DisassociateAddress` (only the literal `*/*` EC2 names once the NAT gateway holding the association is gone), `Describe*` |
| `aws_nat_gateway` | `ec2:CreateNatGateway` (gateway: request tag; its subnet, address and VPC: tagged), `CreateTags` (at create), `DeleteNatGateway` (tagged), `Describe*` |
| `aws_efs_file_system` | `elasticfilesystem:CreateFileSystem` (`*`, request tag), `TagResource` (at create), `UpdateFileSystem`, `PutLifecycleConfiguration`, `TagResource`/`UntagResource`, `DeleteFileSystem` (tagged), `Describe*`, `ListTagsForResource` |
| `aws_efs_mount_target` | `elasticfilesystem:CreateMountTarget`, `ModifyMountTargetSecurityGroups`, `DeleteMountTarget` (the tagged file system; untaggable), and the interface EFS makes with the caller's permissions: `ec2:CreateNetworkInterface`, `ec2:DeleteNetworkInterface` (only with `aws:CalledViaLast = elasticfilesystem.amazonaws.com`, verified live; in the environment's subnets, which in `existing` mode are the user's own) |
| `aws_efs_file_system_policy` | `elasticfilesystem:PutFileSystemPolicy`, `DeleteFileSystemPolicy` (the tagged file system; untaggable), `DescribeFileSystemPolicy` |
| `aws_iam_role` | `iam:CreateRole` (with the boundary), `TagRole`, `UntagRole`, `GetRole`, `ListRolePolicies`, `ListAttachedRolePolicies`, `ListInstanceProfilesForRole`, `UpdateRole`, `UpdateRoleDescription`, `DeleteRole` (`triple-c-*`) |
| `aws_iam_role_policy` | `iam:PutRolePolicy`, `DeleteRolePolicy` (with the boundary), `GetRolePolicy` (the role; untaggable) |
| data sources | `sts:GetCallerIdentity`, `ec2:DescribeAvailabilityZones`, `ec2:DescribeSubnets`, `ssm:GetParameter` |
| *Phase 7, per-user EC2 (onboarding module, expected; `EC2_COMPUTE_CALLS` until the resources exist)* | |
| `aws_ecs_cluster` (the user's) | as the environment's cluster, on `cluster/triple-c-<env>--u-<user tag>` (the capacity provider, Auto Scaling group and launch template use the same name) |
| `aws_ecs_capacity_provider` | `ecs:CreateCapacityProvider`, `TagResource` (at create), `ListTagsForResource`, `UpdateCapacityProvider`, `UntagResource`, `DeleteCapacityProvider` (`capacity-provider/triple-c-*--u-*`), `DescribeCapacityProviders` (`*`); `iam:CreateServiceLinkedRole` for `ecs.amazonaws.com` (managed scaling runs as ECS's service-linked role) |
| `aws_ecs_cluster_capacity_providers` (the user's) | `ecs:PutClusterCapacityProviders` (the cluster and, expected, the capacity provider) |
| `aws_launch_template` | `ec2:CreateLaunchTemplate` (request tag), `CreateTags` (at create), `CreateLaunchTemplateVersion`, `CreateTags`/`DeleteTags`, `DeleteLaunchTemplate` (tagged), `Describe*`. Never `ModifyLaunchTemplate`: the default version never moves (the module must not set `update_default_version` or `default_version`) |
| `aws_autoscaling_group` | `autoscaling:CreateAutoScalingGroup` (`triple-c-*--u-*`, request tag, `autoscaling:LaunchTemplateVersionSpecified = true`, no `TargetGroupARNs`/`LoadBalancerNames`, `autoscaling:InstanceTypes` supported when present — a template-only create sends none, verified live, so the type is held by the launch check below), `UpdateAutoScalingGroup` (tagged; the same, except that an update which leaves the template alone passes the version check), `SetInstanceProtection`, `CreateOrUpdateTags`/`DeleteTags`, `DeleteAutoScalingGroup` (tagged), `Describe*` (`*`); `iam:CreateServiceLinkedRole` for `autoscaling.amazonaws.com`. Creating a group checks that the caller could launch its template: `ec2:RunInstances` on the tagged launch template; on the instance and its volume only with the component request tag, `ec2:LaunchTemplate` set and (instance) a supported `ec2:InstanceType` (required: a launch whose type IAM doesn't see is denied); on the network interface and subnet with `ec2:LaunchTemplate`; on the security group only the template's own (`ec2:IsLaunchTemplateResource`) component-tagged group; on images only Amazon's, named by the template; `ec2:CreateTags` at `RunInstances`; `iam:PassRole` of the instance role to `ec2.amazonaws.com`. ASG tags are **not** the provider's `default_tags`: the module must set the component tag on the group itself |
| `aws_iam_role` (instance), `aws_iam_role_policy` | as the other per-user roles (bounded), on `triple-c-<env>-<owner key>-instance`, tagged `triple-c:cluster = triple-c-<env>--u-<user tag>` (`iam:TagRole`) |
| `aws_iam_instance_profile` | `iam:CreateInstanceProfile`, `TagInstanceProfile`, `AddRoleToInstanceProfile` (expected to need `iam:PassRole` of the role too), `GetInstanceProfile`, `ListInstanceProfileTags`, `UntagInstanceProfile`, `RemoveRoleFromInstanceProfile`, `DeleteInstanceProfile` (`instance-profile/triple-c-*`) |
| `data.aws_ssm_parameter` (AMI) | `ssm:GetParameter`/`GetParameters` on the public `parameter/aws/service/ecs/optimized-ami/*` |
| `aws_ssm_parameter` (user record) | as the environment record, on `/triple-c/users/<env>/<owner key>` |
| S3 backend | `s3:ListBucket` (the state bucket), `GetObject`/`PutObject`/`DeleteObject` (`triple-c-tfstate-*/*`, the `.tflock` objects included), in the caller's own account |

The app also creates the state bucket: `s3:CreateBucket` with a `triple-c:component` request tag
(and `s3:TagResource`, which a create with tags also needs, under the same conditions), then `PutBucketVersioning`, `PutEncryptionConfiguration`, `PutBucketPublicAccessBlock`,
`PutBucketTagging`, `PutBucketPolicy`, `GetBucket*` and `ListBucket`, all on
`triple-c-tfstate-*` only. No bucket can be deleted.

Every state-bucket statement also requires `s3:ResourceAccount = ${aws:PrincipalAccount}`: the
bucket name is predictable, so another account could create `triple-c-tfstate-<your account>-…`
first and collect (or feed) your state. With the condition, the admin's calls on a bucket owned by
any other account are denied, so the app fails rather than writes state there. (The Service
Authorization Reference lists `s3:ResourceAccount` for `CreateBucket` as well as the bucket and
object actions; Task 8's live run confirms it.)

It is fenced in the following ways.

**Roles are bounded.** The admin can create a `triple-c-*` role, or change its policies, only when
the role carries the `triple-c-permissions-boundary` managed policy as its permissions boundary.

- The boundary is the most a Triple-C role can ever hold:
  - ECR image pulls;
  - writing `/triple-c/*` logs;
  - ECS Exec channels;
  - reading `triple-c/*` secrets;
  - decrypting only through Secrets Manager, and only with environment (component-tagged) keys;
  - mounting and writing only Triple-C (component-tagged) file systems, which are each user's own
    (tagged `user-onboarding` by their onboarding module); the file system's own policy admits
    only its owner's task role, through an access point;
  - `sts:GetCallerIdentity`;
  - invoking Bedrock models;
  - for a user's EC2 instance role (phase 7, E4): the ECS agent's calls
    (`RegisterContainerInstance`, `DeregisterContainerInstance`, `Poll`, `StartTelemetrySession`,
    `Submit*`, `UpdateContainerInstancesState`) only on **the role's own cluster**, the one its
    `triple-c:cluster` tag names (`cluster/${aws:PrincipalTag/triple-c:cluster}` and that
    cluster's container instances; the tag must match `triple-c-*--u-*`, so never the environment's
    shared cluster), `ecs:TagResource` only on
    such a container instance as it registers (`ecs:CreateAction = RegisterContainerInstance`),
    and `ecs:DiscoverPollEndpoint`. A user with Docker access is root on their own instance and
    so holds its role's credentials; the tag keeps them from registering that instance into
    another user's cluster (and so having that user's tasks placed on it). An untagged instance
    role can do nothing with ECS. The admin sets the tag when it creates the role (the admin
    tier already tags `triple-c-*` roles freely, and a workspace user cannot tag roles at all).
    **No Session Manager on the instance** (plan E4 amended in fix round 1): nobody is granted
    host sessions, and ECS Exec into an EC2 task uses the task role, as on Fargate.
- The boundary grants nothing in IAM.
- Explicit Deny statements stop the admin from:
  - removing the boundary from a `triple-c-*` role;
  - setting any other boundary on one;
  - editing or deleting the boundary policy itself.

Without these fences an admin could create a role with any permissions and become an account
administrator.

**Destruction is tag-scoped.** VPCs, subnets, internet gateways, route tables, Elastic IPs, NAT
gateways, security groups, EFS file systems and KMS keys can be created only with a
`triple-c:component` tag (the modules' `default_tags` put it on every create request). They can be
changed or deleted only if they carry that tag. Subnets, route tables and NAT gateways can be
created only *inside* a Triple-C (tagged) VPC, subnet and address, and an internet gateway
attached, a route added or a route table associated only on tagged ones, so the admin cannot
re-route a VPC that isn't Triple-C's. Tagging is allowed only as part of the creating
call (`ec2:CreateAction`, `elasticfilesystem:CreateAction`), or on a resource that is already
Triple-C's. Launch templates (phase 7) are created only with the component tag and versioned,
launched from or deleted only when they carry it; their default version never changes. Auto
Scaling groups must be named `triple-c-*` and also carry it (request tag to create; resource tag
to change, protect, tag or delete, so an existing untagged `triple-c-*` group can't be claimed by
tagging it). A group must name its template's version explicitly: a group on `$Latest` or
`$Default` would launch any later version, whose instance profile nobody checked, as Auto
Scaling's service-linked role. Resources
that cannot carry a tag are authorized through one that does: routes and
route-table associations through the route table (and subnet), mount targets and the file-system
policy through the file system, KMS aliases through the key, role policies through the
(boundary-carrying) role. Clusters, capacity providers, log groups, parameters, roles, instance
profiles and the state bucket are scoped by name (`triple-c-*`, `/triple-c/*`,
`triple-c-tfstate-*`).

**What is not scoped.** The scoping above does not cover every action. These actions apply
account-wide:

- `ecs:RegisterTaskDefinition` and `ecs:DeregisterTaskDefinition` on `*`. The admin can deregister
  *any* task definition revision in the account. `DeregisterTaskDefinition` has no resource type
  (IAM authorizes it against `*`), so it cannot be narrowed.
- `elasticfilesystem:CreateFileSystem` on `*` (no resource type), still only with a
  `triple-c:component` request tag.
- `ec2:CreateSecurityGroup` in **any** VPC, as long as the new group is tagged: an
  `existing`-network environment creates its tasks group and each user's `-efs` group in the
  user's own, untagged VPC. It is the only create that may name an untagged parent. The VPC side
  of the grant has no condition at all: EC2 does not show the VPC the request's tags (a request-tag
  condition there denied every create, verified live), so the group's own side carries the tag
  rule.
- `ec2:DisassociateAddress` on `arn:aws:ec2:*:*:${*}/${*}`, i.e. the literal resource `*/*` and
  nothing else (`${*}` is IAM's escaped `*`). Destroying the NAT gateway's address disassociates
  it first; by then the NAT gateway and its association are gone and EC2 authorizes the call
  against `*/*` (verified live: denied without this, then `InvalidAssociationID.NotFound`, which
  the provider ignores). A **live** association is authorized against its address and interface
  ARNs, which `${*}/${*}` does not match: verified live (2026-12-09) — the environment admin is
  refused `DisassociateAddress` on a live association of an address that is not Triple-C's, while
  the same session may describe it (see "Pre-release checks" below).
- `ec2:AuthorizeSecurityGroupIngress`/`Egress` on `security-group-rule/*`: authorizing names the
  new, untagged rule as well as the group, and the group must still be tagged.
- `ec2:CreateNetworkInterface` and `ec2:DeleteNetworkInterface` on `*`, but only when EFS makes
  the call for the admin (`aws:CalledViaLast = elasticfilesystem.amazonaws.com`): EFS creates and
  deletes a mount target's interface with the caller's EC2 permissions, in any subnet (an
  `existing` environment's are untagged). Verified live: EFS sets `aws:CalledViaLast` for both,
  and mount targets are created and deleted under this statement alone.
- Reads on `*`: `ec2:Describe*`, `elasticfilesystem:Describe*`, the KMS key reads and
  `ListAliases`, `logs:DescribeLogGroups` and `ssm:DescribeParameters`.
- `ec2:RunInstances`, directly as well as through a group: only from a component-tagged launch
  template, the instance and its volume carrying the component tag, a supported instance type,
  Amazon's image and the environment's (tagged) security group, both as the template names them
  (`ec2:IsLaunchTemplateResource`), and only a `triple-c-*-instance` role passed. The network
  interface and **subnet are not tag-checked**: the group supplies the subnets (not the template),
  and an `existing`-network environment's subnets are the user's own, untagged. The modules never
  call `RunInstances` themselves: creating a group checks that the caller could, and the group's
  launches run as Auto Scaling's service-linked role.
- `iam:CreateServiceLinkedRole`, only for `autoscaling.amazonaws.com` and `ecs.amazonaws.com`
  (AWS fixes those roles' policies).
- Reads on `*`: `autoscaling:Describe*`, `ecs:DescribeCapacityProviders`; and the public
  ECS-optimized AMI parameters.
- `s3:PutBucketPolicy` on the state bucket (only a bucket in the admin's own account, enforced by
  `s3:ResourceAccount`): an admin could open that bucket to other accounts. The state holds no
  secrets (the modules create none), but it maps the account's Triple-C resources.

## Environments (OpenTofu)

An environment is deployed with [OpenTofu](https://opentofu.org) from the modules in `terraform/`.
The app runs them itself (it downloads OpenTofu 1.13.9, verified against a pinned SHA-256 before
it is unpacked), and an admin can run the very same files by hand from a bundle.

| Module | Creates | State key |
|---|---|---|
| `terraform/permissions-boundary` | the account's `triple-c-permissions-boundary` policy (an account administrator applies it; the admin tier cannot) | `boundary/terraform.tfstate` |
| `terraform/environment` | what every user shares: ECS cluster (Fargate, Fargate Spot), the tasks security group (no inbound rules), KMS key and alias, log group `/triple-c/<env>`, the network (`network_mode`: `public`, `private-nat`, `existing`) and, last, the record `/triple-c/environments/<env>` (which carries the advisory `max_workspace_hours` lifetime cap, 0 = none, at most 168) | `environments/<env>/terraform.tfstate` |
| `terraform/user-onboard` | one user's task and execution roles (with the boundary) and their own EFS file system, its `-efs` security group, two mount targets and a file-system policy that admits only their task role. With `ec2_instance_type` set (phase 7) also their own EC2 capacity: cluster `triple-c-<env>--u-<user tag>`, one capacity provider, an Auto Scaling group (min 0), a launch template, the instance role and profile, and the record `/triple-c/users/<env>/<owner key>` | `users/<env>/<owner key>/terraform.tfstate` |

**Workspace lifetime cap (advisory).** `max_workspace_hours` (module variable, 0 to 168, default 0 =
no cap) is stored in the environment record and passed to every workspace as
`TRIPLEC_MAX_LIFETIME_MINUTES`; the workspace's idle watcher then pushes work in progress (best
effort, 90 s) and stops the task, which ECS reports as exit code 76. It is **not a security
control**: a workspace user has sudo inside their own task and can switch the watcher off. To
enforce a limit, stop old tasks from outside (for example a scheduled Lambda; not built). Changing
the cap is a module update (template version 2), so environments deployed before it show "Update
available" in the app.

The **owner key** is the first 12 hex characters of `sha256("<region>:<aws:userid>")`; it names
the user's roles, `triple-c-<env>-<owner key>-task` and `-exec` (a `UserId` holds a `:`, which
role names reject). The region is in it because IAM role names are account-wide while
environments are regional: the same user in an environment of the same name in two regions gets
two sets of roles. The module checks the key against `region` and `owner_id`.

Every module pins the AWS provider (`hashicorp/aws` 6.73.0, hashes in `.terraform.lock.hcl`),
sets `region` explicitly, never overrides an endpoint, and tags everything through `default_tags`
(`triple-c:component`, plus the environment, owner and template version). The onboarding module
reads the environment only from its record, never from its state.

**The state bucket** is `triple-c-tfstate-<account>-<region>`, one per account and region. The app
creates it on the first deploy (versioning, SSE-S3, all four public-access blocks, a TLS-only
bucket policy, tagged `triple-c:component=state`; the tag goes on the create itself, which the
admin policy requires). An existing bucket policy is kept: the TLS-only statement is added to it
when missing, never put over an organisation's own statements. Every call carries `expected_bucket_owner`, so a
bucket of that name in another account is refused, never used. Locking is S3-native
(`use_lockfile = true`): a run holds `<state key>.tflock`, and a held lock is what "deploying"
means to every other copy of the app. The app removes a stale lock (older than two hours: an
environment's, or the caller's own onboarding's) with a conditional delete on the lock's ETag, so a lock taken since is never
removed. `tofu destroy` leaves an *empty* state object behind; detection reads an empty state as
no deployment at all.

**How the app runs a deployment.** It writes the module into a work folder
(`<app data>/triple-c/aws/work/<bucket>/<state key>/`) with `backend.hcl` and
`terraform.tfvars.json`, then starts a detached runner (the app binary re-executed with
`--tofu-runner`) that runs `tofu init` and `tofu apply` (or `destroy`) in its own session,
logging to `apply.log`. Closing the app does not stop it; the next start reattaches by following the
log. Cancel interrupts OpenTofu, which stops gracefully and saves its state. Cancel is not
available on Windows yet (a run there goes on to the end). If OpenTofu cannot save the state after
a run it keeps it in `errored.tfstate` in the work folder; the run ends with an error saying so,
nothing else is started for that deployment until it is pushed back, and **Push saved state** on
the row runs `tofu state push errored.tfstate` through the same runner (by hand: `tofu init
-backend-config=backend.hcl`, then `tofu state push errored.tfstate`, from the work folder). OpenTofu's environment
is built from scratch: no inherited `AWS_*`, `TF_*` or `TOFU_*` variables, the connection's profile
name or its keys (in the environment only, never in arguments or files), and the app's own CLI
config, so a `~/.tofurc` cannot redirect provider downloads. The app destroys only an incomplete
deployment (state without a record, or a failed apply), and never while any user's onboarding
state for it remains; a working environment is removed by an admin with `tofu destroy` from a
bundle.

**Onboarding detection.** A user is *Joined* when their task role exists and, where the bucket is
readable, their state holds the module's `onboarding_complete` output, which depends on every
resource the module creates, so a run that failed part-way never writes it. A partial state, a
failed (or errored) run on this machine, or a stale lock reads as *Incomplete*, and Join (an
idempotent re-apply) stays offered to finish it; Follow, Unlock and Push saved state work on the
user's own onboarding as on an environment.

**Admin bundles.** When the signed-in identity cannot deploy (or the admin prefers to), the app
saves a folder with the module, `backend.hcl`, `terraform.tfvars.json` and a `README.txt` holding
the exact commands. By hand, with credentials carrying the admin files (OpenTofu or Terraform 1.10
or later); the permissions-boundary bundle instead needs an account administrator **without** the
admin files attached, since their Deny on the boundary policy applies to anyone holding them:

```sh
cd <bundle folder>
tofu init -backend-config=backend.hcl
tofu apply      # or: tofu destroy
```

Remove every user's onboarding before destroying their environment. With Terraform, first run
`terraform providers lock` for your platforms (the lock file carries OpenTofu's registry hashes).
The bundle's `README.txt` also shows how to create the state bucket by hand if the app never has,
exactly as the app configures it: `create-bucket` with the `triple-c:component=state` tag in its
`--create-bucket-configuration` (the admin policy allows the create only with that tag in the
request, so a later `put-bucket-tagging` would not do; this needs an AWS CLI v2 whose
`create-bucket` accepts `Tags`), then versioning, SSE-S3, the public-access block and the TLS-only
bucket policy.

## Invariants the modules must keep (phase 4)

The policies rely on the following. The modules in `terraform/` establish them (their tests pin
it), and detection should flag any environment that breaks them.

1. **Every `triple-c-*` role carries `triple-c-permissions-boundary`.** The admin tier cannot
   create one without it. A role created some other way, such as by an account administrator or by
   hand, must still have the boundary. Detection should flag a `triple-c-*` role that has no
   boundary.
2. **Every environment-level `triple-c/*` secret carries `triple-c:component`.** A secret with
   neither an owner tag nor a component tag could be claimed by any workspace user.
3. **Every environment KMS key and EFS file system carries `triple-c:component`,** and every
   user's file system also carries `triple-c:owner`. The boundary, the admin tier and the
   workspace user's access-point rule rely on these tags.
4. **User secrets use the environment key.** The app must pass the environment KMS key's ARN as
   `KmsKeyId` when it creates a secret. The workspace policy explicitly denies Secrets Manager
   encryption with any key that lacks `triple-c:component`, including `aws/secretsmanager`.

## One-time setup: the boundary policy

An **account administrator** creates the boundary policy once, before anyone deploys an
environment. The environment-admin tier deliberately cannot do this.

```sh
aws iam create-policy --policy-name triple-c-permissions-boundary \
  --policy-document file://policies/permissions-boundary.json
```

**Phase 7 changed the boundary** (version 2: the instance role's ECS agent, on the cluster its
`triple-c:cluster` tag names). An account administrator re-applies it once (the boundary module from the app, or
`aws iam create-policy-version --policy-arn arn:aws:iam::<account>:policy/triple-c-permissions-boundary
--policy-document file://policies/permissions-boundary.json --set-as-default`) before anyone
onboards with EC2 capacity; Fargate users are unaffected. The module tags the policy
`triple-c:template-version = 2`.

Create the policy **without a path**. The admin policy expects exactly
`arn:aws:iam::<account>:policy/triple-c-permissions-boundary`. The `terraform/permissions-boundary`
module creates the same policy, applied by an account administrator; the admin tier can read it
(`iam:GetPolicy`, which detection uses) but never create or change it.

## Attaching the tier policies

Create each file as a **customer managed policy** and attach it. In the console, go to
**IAM → Policies → Create policy → JSON**, paste the file, and attach the policy to a user, group
or role. Inline policies do not fit: a role's inline policies share 10,240 characters and an
environment admin needs every tier file (23,304 characters in all), and a user's share 2,048. A managed policy
may hold 6,144 characters, not counting whitespace. Measured 2026-11-16 without whitespace, `workspace-user.json` is
6,036 (108 characters of headroom), `workspace-user-tasks.json` 1,827 (including `ReadFargatePrices` and the EC2 cluster Denies),
`environment-admin.json` 5,805 (339), `environment-admin-network.json` 3,340,
`environment-admin-compute.json` 3,326, `environment-admin-scaling.json` 2,970 and
`permissions-boundary.json` 2,661; a unit test (`every_policy_fits_a_managed_policy`)
fails before any file outgrows the limit. A tier that outgrows its files gains another file, which
the app then lists with the others. For IAM Identity Center, add the files as inline policies on the permission set
(the "up to 32,768 characters" limit is unverified) or reference the managed policies.

With the CLI:

```sh
aws iam create-policy --policy-name triple-c-workspace-user \
  --policy-document file://policies/workspace-user.json
aws iam create-policy --policy-name triple-c-workspace-user-tasks \
  --policy-document file://policies/workspace-user-tasks.json
aws iam attach-user-policy --user-name <user> \
  --policy-arn arn:aws:iam::<account>:policy/triple-c-workspace-user
aws iam attach-user-policy --user-name <user> \
  --policy-arn arn:aws:iam::<account>:policy/triple-c-workspace-user-tasks
```

## Known gaps

**Phase 4**

- **Per-user execution roles.** A workspace user can pass only roles tagged with their own owner
  ID, so each user's onboarding module creates their execution role as well as their task role
  (done: `terraform/user-onboard/iam.tf`).
- **The admin's deploy permissions are verified for all three network modes.** A live apply,
  update and destroy of every module as a role holding only the admin files passed (see "Live
  verification"); the `existing` mode (a user's own, untagged VPC and subnets) followed on
  2026-12-09, with a user's onboarding into it — EFS mount targets in the untagged subnets —
  applied from an admin bundle (see "Pre-release checks"). Which
  tag-on-create actions are strictly *needed* was not tested one by one: the listed ones are
  sufficient, and only `s3:TagResource` turned out missing. A trust-policy change on a role
  (`iam:UpdateAssumeRolePolicy`) is never allowed, so a module version that changes a role's trust
  must replace the role.
- **Admin access to user data.** The admin can retag `triple-c-*` roles (`iam:TagRole`). The
  boundary also allows every `triple-c/*` secret and every Triple-C file system. As a result,
  isolating users *from the admin* depends on the onboarding module's per-user policies, not on
  IAM fences.
- **The workspace tier's secret Deny also applies to admins.** If the environment module ever
  manages component-tagged secrets through the admin's credentials, that Deny will block
  `PutSecretValue`/`DeleteSecret` for them.

**Phase 5**

- **No secrets in task definitions or `RunTask` overrides.** Nothing sensitive (the agent token,
  git credentials) may travel in task-definition environment variables or in `RunTask`
  `containerOverrides`: every workspace user can read them through `ecs:Describe*` on `*`. Use
  Secrets Manager (`triple-c/*`) references instead.

**Phase 7 (per-user EC2 capacity): the live run's answers (Task 7, 2026-11-16)**

The unit tests' evaluator is not IAM. What the live run (see "Phase 7: ECS on EC2" below) settled.
Still open for phase 7: an Identity Center attribute as the `triple-c-user` source and a user
without the tag (only a role tag was used live), and creating the Auto Scaling and ECS
service-linked roles as the admin (the test account had both). The other points below were
checked live; each one's mark gives its verdict (✓ as expected, ✗→fixed found wrong and fixed,
— not verified):

- ✓ **Creating an Auto Scaling group checks the caller's launch permissions.** The onboarding's
  group create as the environment admin (only the four admin files) passed with no denial. A group
  pinned to a template version naming `p5.48xlarge` was refused with "You are not authorized to
  use launch template", so the create does run the caller's `ec2:RunInstances` check, with
  `ec2:LaunchTemplate`, `ec2:IsLaunchTemplateResource`, the template's tags and the instance role's
  `iam:PassRole` all as the statements expect.
- ✓ **`iam:AddRoleToInstanceProfile`, `ecs:PutClusterCapacityProviders`,
  `ecs:CreateCapacityProvider`**, the public AMI parameter read, and tags at group create
  (`autoscaling:CreateOrUpdateTags` was not needed separately): all passed in the real apply,
  with no denial. Which context keys each one sent is not visible; the policy is not narrowed further.
- — **Service-linked roles.** The test account already had both. Creating them as the admin is
  still unverified.
- ✓ **The instance role's agent calls**, under the boundary: the instance registered into the user's
  cluster, polled, and ran tasks. ECR pulls through the execution role and logs worked too. So the
  `triple-c:cluster` role tag resolves as `${aws:PrincipalTag/triple-c:cluster}`.
- ✓ **Version pinning.** `$Latest` and `$Default` are denied, and a numeric version is allowed (a
  probe group with min/max 0, created and deleted as the admin).
- ✗→fixed **`autoscaling:InstanceTypes` required on a group create.** A template-only create sends
  **no** `autoscaling:InstanceTypes`, so the `Null: false` denied every group (the first live
  onboarding failed on it). It is dropped. Creating a group runs the caller's own
  `ec2:RunInstances` check on the template, so `ec2:InstanceType` holds the type. A
  `MixedInstancesPolicy` override of an unsupported type is denied by both checks
  (`ForAllValues` on the key once present, and the launch check).
- ✓ **Instance types in templates.** The admin *can* create a template version naming
  `p5.48xlarge` (as expected, no condition key). A group pinned to it is denied by the launch check.
- ✓ **Updating a group to an unsupported template version** runs the same launch check. In a
  probe (a throwaway role whose `ec2:RunInstances` allows only `m7i.large`), a group pinned to an
  `m7i.large` version updated to a `p5.48xlarge` version was refused ("You are not authorized to
  use launch template"). A size-only update (no template) passed.
- ✓ **`aws:PrincipalTag/triple-c-user`** from a **role tag**: the tagged workspace role's session
  ran tasks on its own `--u-<tag>` cluster. `RunTask` on another `--u-<other>` cluster was denied,
  and the app shows the wrong-triple-c-user message. — An Identity Center attribute and an
  untagged user were not tried. The policy's tag test is the same for both, so this is expected
  to hold.
- ✓ **A `triple-c-*` capacity provider over someone else's group** is refused. ECS checks the
  caller's `autoscaling:CreateOrUpdateTags` on the named group ("you do not have
  autoscaling:CreateOrUpdateTags permissions to create tags on the Auto Scaling group"), which the
  admin tier allows only on component-tagged `triple-c-*--u-*` groups.
- **IMDS and Docker access.** EC2 tasks use `bridge` networking (R2), and the template sets IMDSv2
  with a hop limit of 1. Live: from the workspace container, the token `PUT` gets no answer
  (curl times out) and an IMDSv1 `GET` gets 401, so no instance-role credentials. The task role's
  credentials (169.254.170.2) work. The ECS agent's introspection API **is** reachable on the
  bridge gateway (`172.17.0.1:51678`, 200). It returns the cluster, the container instance and
  the instance's tasks, and no credentials. That is accepted: the instance runs only its user's
  tasks (E1). A project with Docker access has the host's socket (group `docker-host`, `docker
  ps` works as `claude`), so its user can start a host-network container and read IMDS (and so the
  instance role). That is accepted too: Docker access is root on the user's own instance, and
  the boundary keeps that role on the user's own cluster.
- **Logs are written per user.** All users' tasks log into the environment's one log group
  `/triple-c/<env>`. The instance role has **no** log rights: the template sets
  `ECS_ENABLE_AWSLOGS_EXECUTIONROLE_OVERRIDE=true`, so the awslogs driver writes with the task's
  execution role (the live run asserts the task's log has lines). The task and execution roles may
  create streams in the group but `PutLogEvents` only into `log-stream:<owner_key>/*`, the prefix
  every awslogs stream of theirs has (`<owner_key>/<project>/<container>/<task id>`), so no
  user's container, instance or host-network container can write into another user's streams.
  Known limit: `logs:CreateLogStream` is authorized against the log group ARN only (the Service
  Authorization Reference lists no log-stream resource type for it), so it cannot be scoped to
  `log-stream:<owner_key>/*`. A user can therefore create a stream under another user's prefix
  but cannot write events to it (`PutLogEvents` is scoped); the worst case is an empty stream.
  This also changed the version-1 (Fargate) task and execution role policies, in place.
- **Orphaned cold-start tasks and clock skew.** A task with ECS Exec off still waiting for an
  instance counts as another start's (the start says so and waits) until it is older than the EC2
  placement wait (10 min) plus `ORPHAN_MARGIN` (10 min); after that a start or the app's startup
  reconcile replaces it as an orphan. Its age is ECS's `createdAt` against the local clock, so a
  local clock running more than 10 minutes fast could replace another machine's start mid cold
  start (that start then reports it was replaced; Start again connects). A slow clock only
  delays the replacement.

**Phase 6**

- **Access-point roots.** A workspace user creates their own access points, only on their own file
  system (strict tenancy: one file system per user, whose policy admits only their task role). An
  access point rooted at `/` therefore reaches only that user's own data. Pinning `RootDirectory`
  and `PosixUser` is still worth doing if file systems are ever shared again.

## Live verification (2026-11-14)

Every point the unit tests' small evaluator could not settle was checked against real IAM in a
disposable account (us-west-2): with the policy simulator, with calls made as throwaway roles that
hold the policies, and with deny probes (a call made as a role with no permissions names the
resource it was authorized against, and creates nothing). The repeatable part is
`app/src-tauri/src/aws/live_tests.rs`:

```sh
cd app/src-tauri
TRIPLEC_AWS_E2E_PROFILE=<admin profile of a disposable account> TRIPLEC_AWS_E2E_REGION=us-west-2 \
  cargo test aws::live_tests -- --ignored --test-threads=1
```

It creates `triple-c-e2e-<id>-*` roles and policies, `triple-c/triple-c-e2e-<id>/*` secrets and
`triple-c-e2e-<id>` KMS keys, all tagged `triple-c-test=phase3`, and deletes them when each test
ends (keys are scheduled for deletion, 7 days). One test creates the real
`triple-c-permissions-boundary` policy if the account has none, and deletes it again.

✓ verified as written · ✗→fixed: the policy changed · — could not verify, and why.

| Point | Result |
|---|---|
| `${aws:PrincipalArn}` as a Resource | ✗→fixed. IAM refuses it ("must be in ARN format or \"*\""), so neither tier policy could be attached at all. Now SSO permission-set roles, `triple-c-*` roles and `user/${aws:username}`, `user/*/${aws:username}` (see the workspace user's own principal) |
| SSO role path | ✓ `iam:GetRole` returns `role/aws-reserved/sso.amazonaws.com/<region>/AWSReservedSSO_…`, and the check simulates that ARN. The SSO admin session checks as Environment admin, Simulated |
| `${aws:PrincipalAccount}` in `iam:PermissionsBoundary` | ✓ `CreateRole` with `triple-c-permissions-boundary` succeeds as the admin tier; without a boundary, or with another one, it is denied |
| Boundary fences | ✓ removing, replacing or editing the boundary is an explicit deny |
| Simulator and context | ✓ the simulator substitutes `${aws:userid}` and `${aws:username}` from context entries. It **does** apply the simulated principal's own permissions boundary (verified); it does not apply session policies. SCPs: not verifiable here |
| Simulator rate limit | ✗→fixed (app). `SimulatePrincipalPolicy` throttles ("Rate exceeded") within a full check; the check now uses adaptive retries and two requests at a time |
| KMS `CreateKey` with tags | ✓ allowed: tag-on-create passes the tag rule on `kms:TagResource`. Untagged `CreateKey`, and `CreateAlias`/`TagResource`/`ScheduleKeyDeletion` on an untagged key, are denied |
| ECS Exec on the cluster | ✗→fixed. `ecs:ExecuteCommand` is authorized against the cluster, then the task. Added `ExecOnTripleCClusters`; with only the cluster allowed, the call is denied on the task, so the owner rule still decides |
| ECS tag keys | ✓ (service reference) `aws:ResourceTag` is supported on tasks, clusters and task definitions. Live: — needs phase 4/5 ECS resources |
| SSM `StartSession` to a task | ✓ authorized against `arn:aws:ecs:<region>:<account>:task/<cluster>/<task-id>`, which `task/triple-c-*/*` matches. The tag condition on a real task: — needs phase 5 |
| SSO session ownership | ✓ (AWS docs) the `aws:ssmmessages:session-id` tag is the starter's `aws:userid` for users and role sessions alike. Live: — needs a session. Added `ssmmessages:OpenDataChannel` on own sessions, which AWS's current examples require |
| EC2 tag-on-create | ✓ `CreateSecurityGroup` (DryRun) is allowed with a `triple-c:component` tag and denied without one or with only other tags. `security-group-rule` resources on `AuthorizeSecurityGroup*`: — needs a security group |
| EFS | ✗→fixed: `CreateFileSystem` has no resource type, so `Resource` is now `*`. ✓ a tagged `CreateFileSystem`/`CreateAccessPoint` authorizes `elasticfilesystem:TagResource` first. `elasticfilesystem:CreateAction`, `CreateAccessPoint` against the file system's tags, `ClientMount`/`ClientWrite`: — need phase 6 file systems |
| Secrets tag-on-create | ✓ `CreateSecret` with tags authorizes `secretsmanager:TagResource` separately (refused without `TagOwnSecrets`), and that statement's `StringEqualsIfExists`/`Null` conditions pass at create |
| `secretsmanager:KmsKeyId` | ✓ carries the request's value: a key ARN passes, a bare key ID, an alias or no key is refused |
| Secrets Manager's KMS calls | ✓ made as the caller with `kms:ViaService`. ✗→fixed: `CreateSecret`/`PutSecretValue` on a customer key also need `kms:Decrypt`, which the policy lacked ("Access to KMS is not allowed"). `PutSecretValue` on an own secret now passes |
| `aws/secretsmanager` key | ✓ denied, and the Deny is what denies it: the same policy without `NeverEncryptSecretsWithOtherKeys` creates the secret |
| Secret ownership | ✓ another owner's or a component-tagged secret cannot be written, deleted or claimed; `triple-c:component` cannot be set. An untagged `triple-c/*` secret *can* be claimed (invariant 3) |
| `aws:TagKeys` | ✓ for `CreateSecret` and secret `TagResource`. `RunTask` (including `aws:ecs:*` and propagated tags), `CreateAccessPoint`, ECS/EFS tag-on-create: — need phase 4/5/6 resources |
| Boundary and key tags | ✓ a role under the boundary decrypts through Secrets Manager with a component-tagged key and is refused with an untagged customer key, so KMS supplies the key's `aws:ResourceTag` |
| `cloudformation:RoleArn` | ✓ (phase 3) present when `RoleARN` is given; the Deny fired. CloudFormation has since left the policies (phase 4, D8), and the Deny with it |
| Task definition / pull-through scoping | ✓ both authorize against `*`; they cannot be narrowed |

Still open for the phases that create the resources: `RunTask`'s tag keys and `iam:PassRole`'s
`iam:ResourceTag` on a real run, the owner tag on a real task for `StopTask`/`ExecuteCommand`/
`StartSession`, session ownership for an SSO-started session, and the EFS and security-group-rule
points above. The simulator does not apply session policies, so the first real create is the final
check. The phase-4 additions (the network, the state bucket, the module table above) are
verified below; the owner-scoped `CreateAccessPoint` waits for phase 6's access points.

### Phase 4: the modules, applied for real (2026-11-14)

```sh
cd app/src-tauri
cargo build    # the runner is the app binary, re-executed with --tofu-runner
TRIPLEC_AWS_E2E_PROFILE=<admin profile of a disposable account> TRIPLEC_AWS_E2E_REGION=us-west-2 \
  cargo test aws::live_tests::environment -- --ignored --test-threads=1
```

`an_environment_admin_can_deploy_join_update_and_remove_an_environment` creates a role holding
**only** the admin files (as `triple-c-e2e-<id>-envadmin*` managed policies) and does everything as
a session of it, passing its keys to OpenTofu as a keys connection does: `ensure_state_bucket` on a
throwaway `triple-c-tfstate-<account>-<region>-<suffix>` bucket (`TRIPLEC_E2E_BUCKET_SUFFIX`, random
by default), deploy a `public` environment through the real detached runner, `scan` (Ready, a valid
record, joinable), self-onboard (Joined, both roles carry the boundary), update (no changes),
destroy the onboarding, then the environment. If the account has no boundary, the account admin
applies the boundary module first and destroys it at the end. `the_private_nat_mode_deploys` does
the same for `private-nat` (about $0.05: one NAT gateway for a few minutes). A guard destroys
whatever is still applied, as the account admin (the boundary only through its module's state, so
a boundary the run did not create is never touched), and deletes the bucket with every version if
the run created it, on failure too; every denied action is printed by name. The test drives the same functions as the
commands (`ensure_tofu`, `materialize`, `child_env`, the runner, `follow`, `scan`, the refusal
checks, the conditional lock delete); the Tauri commands' own bookkeeping (launch slots, the
progress events) is not exercised.

| Point | Result |
|---|---|
| `s3:CreateBucket` with a request tag and `s3:ResourceAccount` | ✓ both conditions are evaluated and pass for the admin's own account. ✗→fixed: a create with tags also authorizes **`s3:TagResource`**, which the policy lacked (added to `CreateTheStateBucket`, same conditions) |
| `ec2:CreateSecurityGroup` in a VPC | ✗→fixed: denied on the VPC resource, which EC2 does not show the request's tags, so `CreateSecurityGroupsInAnyVpc` lost its request-tag condition. The group itself still needs the tag |
| Tag-on-create (ECS, KMS, Logs, SSM, EFS, EC2, IAM) | ✓ every create passed with the listed actions; none was missing. Not tested one by one whether each is strictly needed |
| EFS mount-target interfaces | ✓ EFS sets `aws:CalledViaLast = elasticfilesystem.amazonaws.com`: both mount targets were created and deleted with `MountTargetInterfacesThroughEfs` as the only grant of `ec2:CreateNetworkInterface`/`DeleteNetworkInterface`. Ruling R9's fallback was not needed |
| EFS file-system policy naming a just-created role | ✓ no invalid-principal error in any onboarding apply (two applies, each created in 4 s, right after the role; whether the provider retried internally is not visible without its debug log); no module change. If it ever fails, applying the onboarding again completes it |
| NAT address on destroy | ✗→fixed: the provider disassociates the address before releasing it, after the NAT gateway (and the association) are gone, and EC2 authorizes that call against the literal `*/*`. `DisassociateGoneAddresses` allows exactly `arn:aws:ec2:*:*:${*}/${*}`; CloudTrail shows the retried call reaching `InvalidAssociationID.NotFound` |
| Conditional unlock | ✓ on the versioned state bucket, `DeleteObject` with `If-Match` and a mismatched ETag gets 412 (the app's "lock changed" answer) and leaves the lock; with the current ETag it deletes it. A fresh foreign lock scans as Deploying with its `Who` |
| Update | ✓ re-applying with the network and lifetime cap read back from the record: "0 added, 0 changed, 0 destroyed" |
| After `tofu destroy` | ✗→fixed (app): the state object stays, empty, so a destroyed environment kept scanning as Incomplete (and a removed onboarding as Joined). Detection now reads small state objects (up to 2 KiB, at most 200 per scan) and treats one with no resources as absent; a read that fails counts as a deployment |
| Cleanup | ✓ nothing `triple-c` left in us-west-2 (roles, policies, log groups, clusters, VPCs, subnets, gateways, NAT gateways, addresses, security groups, file systems, parameters, aliases, buckets); five environment KMS keys pending deletion (7 days); the boundary, which the account did not have, deleted again |

The environment-admin role in these tests carries **no permissions boundary**, deliberately: the
boundary is the ceiling for the task and execution roles the modules create, not for admins (it
allows only what a task does, so an admin under it could administer nothing). The test instead
asserts that every role the admin creates carries the boundary.

Both points left open here (the `existing` network mode with a bundle onboarding, and
`DisassociateGoneAddresses` against a live association) were settled on 2026-12-09: see
"Pre-release checks" below.

### Phase 5: a Fargate workspace (2026-11-15)

```sh
TRIPLEC_AWS_E2E_PROFILE=<admin profile> TRIPLEC_AWS_E2E_REGION=us-west-2 scripts/aws-e2e-workspace.sh
```

The script first unsets every `AWS_*` variable of the caller, so only the named profile's
credentials are used; `TRIPLEC_AWS_E2E_CREDENTIALS_FILE` / `TRIPLEC_AWS_E2E_CONFIG_FILE` (default:
the caller's `AWS_SHARED_CREDENTIALS_FILE` / `AWS_CONFIG_FILE`, else `~/.aws`) say where that
profile lives. It builds this checkout's `container/` (`--platform linux/amd64`), creates a throwaway
private ECR repository `triple-c-e2e-sandbox`, pushes, runs the test
(`aws::live_tests::environment::a_fargate_workspace_round_trips`, with `TRIPLEC_E2E_IMAGE` and
`TRIPLEC_E2E_ECR_REPO`) and deletes the repository in an exit trap — always attempted, a
`RepositoryNotFoundException` is fine; Ctrl-C exits 130 and a TERM 143 after the same cleanup. The
test's guard deletes it as well. The test body runs under a 45-minute timeout, every exec under its own.
**Test only:** the onboarding grants the execution role no ECR permissions (the boundary allows
pulls), so the test puts an inline `triple-c-e2e-ecr-pull` policy on it and removes it before the
onboarding is destroyed. The test deploys a `public` environment as the environment admin, onboards
a role that holds **only** the workspace files, and drives `ProjectHost::Aws` as that role through
a profile connection (`role_arn` + `source_profile`): Hybrid, 1 vCPU / 2 GB, one public repo, idle
stop 5 minutes. Its guard stops every task, retires the test's revisions as the account admin, deletes the access points
and the secret and removes the ECR policy; then the fixture destroys the modules.

| Point | Result |
|---|---|
| `RegisterTaskDefinition` on `task-definition/triple-c-*` | ✓ allowed for the workspace user with the owner request tag and the three keys; the revision carries exactly those tags (`TagResource` with `ecs:CreateAction`) |
| `RunTask`: owner tag on the revision, `iam:PassRole` by `iam:ResourceTag` | ✓ allowed on the user's revision with their own roles; on a revision tagged with another owner, denied |
| `DeregisterTaskDefinition` | ✗→decided (R8): ECS authorizes it against `*` only. `task-definition/triple-c-*`, and `*` with `aws:ResourceTag/triple-c:owner`, are both denied; only an unconditional `*` works (probe). The workspace tier no longer has it (`RetireOwnTaskDefinitions` dropped); removing a project leaves its revisions registered for an admin to clear |
| `DeleteTaskDefinitions` | (probe) resource-level: authorized against the revision's ARN with `aws:ResourceTag` (the owner's tag passes, another owner's is denied), but it only deletes INACTIVE revisions, so without deregistration it is useless to a user. Dropped from the workspace tier with it (R8) |
| `CreateAccessPoint`'s `TagResource` | ✗→fixed: authorized against the **file system**, not the access point (probe: `access-point/*` denied; `file-system/*` allowed; `CreateAction`, `aws:RequestTag` and `aws:TagKeys` all present) |
| Bare `TagResource` on the user's own file system | ✓ denied (no `elasticfilesystem:CreateAction`): `TagOwnAccessPointsAtCreate` tags only at access-point creation |
| `GetSecretValue` | ✓ own secret (an attach reads the token back); another owner's `triple-c/*` secret denied |
| EFS access point with the task role (IAM + TLS) | ✓ mounted at `/mnt/triple-c-home` (`127.0.0.1:/ … nfs4`, the TLS tunnel), `claude:claude 700`; `~/.claude`, `~/.claude.json` and `~/.ssh` link into it |
| Times | first start (register, access point, RunTask, pull of ~1.2 GB, agent, tunnel) 94–104 s; ECS `HEALTHY` 135 s after the start began; attach to a running task 2 s; StopTask to `STOPPED` 42 s; restart 86–92 s |
| Attach | ✓ a second start while running reuses the task (one task in the family, same ARN, no RunTask) |
| Restart | ✓ new task, same revision; the `~/.claude` marker survived |
| Repo clone | ✓ the background clone finished (`/run/triple-c-clone/repos`: `Hello-World cloned`) |
| Stop guard and WIP push | ✓ `triple-c-wip-push --dry-run` reports the dirty repo; after StopTask the log shows `entrypoint: stopping (sigterm) — pushing work in progress...` and the push failing for lack of GitHub credentials. No push with real credentials was tried |
| Idle stop (5 min) | ✓ with a terminal held open and the auth bridge's background poll running, the task stopped itself 365 s after the last use (`triple-c-idle-watch: idle for 5 minutes`, `entrypoint: stopping (idle) — work in progress already handled by the idle watcher`); ECS reports `EssentialContainerExited` with exit code 75, which the app classifies as an idle stop (re-run 2026-11-15 after the PR #82 fixes) |
| `~/.claude.json` after Claude Code runs | ✓ still a link (Claude Code started without a login: "Not logged in") |
| Bubblewrap (P9) | ✗ `bwrap --unshare-user` fails: "No permissions to create new namespace" (kernel 6.1, `max_user_namespaces` 16384, no `CAP_SYS_ADMIN` on Fargate). The sandbox stays off on AWS |
| A revision per configuration | turning idle stop on adds a secret key, so the next start registers a new revision (by design) |
| Removal (R8) | ✓ final run: `remove_aws_resources` succeeds; the secret is scheduled for deletion, the access point deleted, the revision left ACTIVE. Since R10 the secret is deleted without a recovery window (the test now asserts it is gone) |
| Logs under the narrowed scope (2026-11-16, after phase 7's review) | ✓ re-run with the task and execution roles' `PutLogEvents` limited to `log-stream:<owner_key>/*` (`CreateLogStream` on the group): passed in 913 s; awslogs wrote both tasks' streams (the test reads and asserts task 1's and task 2's stop lines), cold start 109 s, idle stop exit 75; nothing left but the test secret already pending deletion |
| Cleanup | ✓ nothing `triple-c` left in us-west-2; environment KMS keys pending deletion |

### Phase 6: the cost estimate's price reads (2026-11-16)

`cargo test aws::live_tests::a_ -- --ignored --test-threads=1` (the four permission-check tests
plus `a_workspace_role_reads_fargate_prices_and_a_bare_role_cannot`), us-west-2, all passed.

| Point | Result |
|---|---|
| `pricing:GetProducts` on `*` (`ReadFargatePrices`) | ✓ a role holding only the workspace files reads us-west-2's rates from the us-east-1 endpoint (`AmazonECS`; `TERM_MATCH regionCode`, `TERM_MATCH termType=OnDemand`, `CONTAINS usagetype=Fargate`: eight rows, one page). x86 $0.04048/vCPU-h, $0.004445/GB-h; ARM $0.03238, $0.00356; ephemeral storage $0.000111/GB-h |
| Without the permission | ✓ a role with no policy is denied (`AccessDeniedException` naming `pricing:GetProducts`); the app shows "Estimate unavailable" |
| The permission check | ✓ the simulator allows the new check for the workspace tier and denies it for a role with no policy |

### Phase 6: one workspace with every option (2026-11-16)

```sh
TRIPLEC_E2E_TEST=aws::live_tests::environment::a_phase6_workspace_round_trips \
TRIPLEC_AWS_E2E_PROFILE=<admin profile> TRIPLEC_AWS_E2E_REGION=us-west-2 scripts/aws-e2e-workspace.sh
```

Same fixture as phase 5 (`deploy_for_workspace_user`: environment admin deploys, a role holding
only the workspace files is onboarded and drives the app as a profile connection), with the
environment's `max_workspace_hours = 1`. One project, two task starts, 1 vCPU / 2 GiB x86: EFS
storage, one public repo, a setup script, copy-at-connect (a CA file, a git token and a custom
variable — all dummies), a port mapping 127.0.0.1:<free port> → 8099, the gateway sidecar
(OpenAI-compatible backend, one gateway model, a dummy provider key handed in instead of the
keychain via `aws_host::ensure_started_with`), idle stop off, WIP push off. Passed in 600 s,
spend under $0.05.

| Point | Result |
|---|---|
| Environment module v2 + cap | ✓ the record reads `template_version 2`, `max_workspace_hours 1` (as the workspace user); the secret has `TRIPLEC_MAX_LIFETIME_MINUTES=60`, PID 1's environment has it (root exec, that one line grepped), one `triple-c-idle-watch` runs with idle stop off |
| v1 → v2 Update | not exercised: the fixture applies only the embedded modules (unit-tested: an old record shows "Update available") |
| Lifetime cap firing | not exercised live (60 minutes; Task 4's unit tests) |
| Times | cold start (two access points, register, RunTask, pull of both images, agent, tunnel) 115 s; restart 112 s; copy-at-connect push 3 s; gateway `/health/liveliness` 200 at 126 s after the start began |
| EFS `/workspace` | ✓ `127.0.0.1:/ /workspace nfs4` (TLS tunnel); Hello-World cloned onto it; a marker written in task 1 was there in task 2; the clone reported `exists` the second time; both access point ids kept in the store across the restart |
| Hybrid links under EFS | ✓ `~/.claude` and `~/.claude.json` → `/mnt/triple-c-home/…`; `~/.ssh` is a local directory (R6, copy-at-connect) |
| Setup script | ✓ `sudo apt-get install -y jq` (already in the image: "jq is already the newest version"), `jq --version`, marker on `/workspace`; `aws_workspace_status`'s read (`triple-c-workspace-status` through the tunnel) settled with clone `cloned` + setup `ok` (code 0, log tail); same again on the restart |
| Copy-at-connect | ✓ secret keys listed (values never printed): no `TRIPLEC_FILES`, `GIT_TOKEN`, custom variable or `TRIPLE_C_CUSTOM_ENV`, `TRIPLEC_CREDENTIALS` present; neither dummy value anywhere in the secret; after the push `/usr/local/share/ca-certificates/triple-c-e2e-ca.crt` (`subject=CN = triple-c-e2e-ca`) and a git credential helper are set |
| Port mapping | ✓ `python3 -m http.server 8099 --bind 127.0.0.1` (detached exec); `port_forwards::open_for` → `GET /` on the host's loopback port: `HTTP/1.0 200 OK` |
| Gateway sidecar | ✓ from the workspace: `/health/liveliness` 200; `/v1/models` with the master key 200 listing `e2e-model`, without it 401; claude's login shell has `ANTHROPIC_BASE_URL=http://127.0.0.1:4000` and a token; the sidecar's `TRIPLEC_GATEWAY_*` stay in the secret (R1); a new master key each start |
| Keys in the logs | ✓ after a failed `/v1/chat/completions` (dummy key → OpenAI 401) and the successful calls: the provider key, the master key, the git token and the custom value are in **0** lines of the gateway stream (`<prefix>/gateway/<task-id>`, 107 lines) and of the workspace stream. LiteLLM logs the exception and traceback, not request headers; the provider's own error text (also in the HTTP response) carries the key **masked** by OpenAI (`sk-e2e-p…1249`: first 8 and last 4 characters) |
| Cost estimate | ✓ `fetch_rates` as the workspace user + `estimate`: $0.0495/hour for 1 vCPU / 2 GiB / 21 GiB x86, `efs_billed_separately` |
| Removal with discard | ✓ `remove_aws_resources(…, true)` Ok; both access points gone; the secret deleted |
| Cleanup | ✓ nothing `triple-c` left in us-west-2 (the run's environment KMS key pending deletion). The guard's task-definition retirement had never matched anything (ECS's `familyPrefix` is a whole family name); fixed, and 13 revisions earlier runs had left ACTIVE were deregistered and deleted |

### Phase 7: ECS on EC2 (2026-11-16)

```sh
TRIPLEC_E2E_TEST=aws::live_tests::environment::a_phase7_ec2_workspace_round_trips \
TRIPLEC_AWS_E2E_PROFILE=<admin profile> TRIPLEC_AWS_E2E_REGION=us-west-2 scripts/aws-e2e-workspace.sh
```

Same fixture as phase 5. The account admin applies the current boundary (the account had none,
so it is created and destroyed again). The environment admin role holds all four admin files.
The workspace role carries the role tag `triple-c-user=<tag>`, which an assumed-role session has
as a principal tag. The admin onboards it with `m7i.large`, at most 1 instance, through the app's
own pre-apply step (`prepare_onboarding`: record, choice, name-collision check). The project is
EC2, Hybrid, 1024 CPU units / 4096 MiB reserved, with Docker access, VPN and sandbox mode on, and
no repos. The guard (`ec2_cleanup`, as the account admin) stops the per-user clusters' tasks,
force-deletes their groups (waiting until they are gone), terminates any instance tagged with the
environment, then deletes capacity providers, container instances, clusters (retried while busy),
launch templates, the user record and the instance role and profile. After that the fixture
destroys the modules. `TRIPLEC_E2E_PAUSE_SECS` holds a failed first start for inspection before
the guard runs.

| Point | Result |
|---|---|
| Onboarding with EC2 | ✓ after the `InstanceTypes` fix (the first run's group create was denied, see above). Applied in 93 s: cluster `triple-c-<env>--u-<tag>` ACTIVE with exactly its capacity provider as the default strategy; group min 0, max 1, desired 0, template pinned to version 1, scale-in protection on, tagged with component/environment/owner/version; capacity provider with managed scaling at target 100 and managed termination protection; launch template `m7i.large`, the current ECS-optimized AL2023 AMI, IMDSv2 required, hop limit 1; instance profile holding the instance role; the user record reads `Valid` as the workspace user |
| Collision check | ✓ `DescribeClusters include=TAGS` as the admin tier returns the cluster's `triple-c:owner` tag. A missing name answers `None` for both the cluster (a `failures` entry) and the group. Onboarding another owner with the same `triple-c-user` value is refused: "An ECS cluster named … already belongs to another onboarding" |
| Admin-tier probes | ✓ `$Latest` denied; pinned version allowed and deleted; a `p5.48xlarge` template version created but a group pinned to it denied; a capacity provider over an untagged group denied (see "Phase 7" under Known gaps) |
| **ECS Exec on a cold start** | ✗→fixed (app). ECS turns `enableExecuteCommand` **off** on a RunTask that has to wait for an instance (the task goes PROVISIONING behind the capacity provider). CloudTrail shows `true` in the request and `false` in the answer, and the task keeps it off once placed, so the ExecuteCommandAgent never starts and every cold start timed out ("ECS Exec agent not running yet"). The same RunTask with an instance up and room keeps it `true`, and one that has to wait gets `false` even with an instance up. A cold start now lets that first task bring the instance up. Once the task is placed, the app stops it, waits until it has stopped and runs the task again onto the instance (`rerun_once_placed`). A live task found with ECS Exec off is stopped and replaced |
| Cold start | ✓ 249 s (run 4) and 203 s (run 5) from Start to connected. Run 4: RunTask at +4 s; "Starting an instance" until +186 s (instance launch, ECS registration and placement of the first task, which is then stopped); the second task ready and the tunnel at +248 s |
| Agent tunnel, bridge mode | ✓ the ECS Exec port forward reaches the agent on the container's own loopback (`echo` through the agent as `claude`); the task definition is `bridge`/`EC2` with the `docker-socket` host volume |
| Docker access | ✓ `/var/run/docker.sock` is `root:docker-host 0660`, and `claude` is in `docker-host`; `docker ps` as `claude` lists the workspace and the ECS agent (Docker 25.0.18) |
| VPN | ✓ as root: `ip link add wg0 type wireguard` and `ip tuntap add tun0 mode tun` both work; `/dev/net/tun` is there; `net.ipv4.conf.all.src_valid_mark = 1`; `sudo ip link add … wireguard` works as `claude` |
| E8 bubblewrap | ✗→decided. `bwrap --unshare-user` and `--unshare-all` fail with "No permissions to create new namespace", although the kernel (6.1, AL2023) allows user namespaces (`max_user_namespaces` 30937). Docker's default seccomp profile refuses `unshare` without `CAP_SYS_ADMIN`. The sandbox is kept off on EC2 as on Fargate (`sandbox_allowed`, the Runtime toggle) |
| IMDS / introspection | see "IMDS and Docker access" above: no token (hop limit 1), IMDSv1 401, task-role credentials work, introspection reachable on the bridge gateway (metadata only) |
| Isolation | ✓ `RunTask` on another user's cluster (`triple-c-<env>--u-<other>`, created empty by the admin) as the tagged workspace user is denied, and the app's error is the wrong-triple-c-user one ("This EC2 capacity belongs to a different triple-c-user value than your sign-in's …") |
| Stop | ✓ STOPPED 6 s after `stop_project` |
| Scale-in to zero | ✓ from the group's activity history (run 4). The task STOPPED at 00:55:42Z. At 01:11:08Z managed scaling's low alarm set desired capacity 1 → 0. Scale-in protection first held the instance ("all remaining instances are protected from scale-in"). ECS then removed it from the now-idle instance, which was terminated at 01:11:59–01:12:44Z. That is **about 15.5 minutes to the scale-in decision and 17 minutes until the instance is gone**. The cold start's scale-out is similar: the high alarm fired about 3 minutes after the RunTask, and the instance was running a minute later |
| Second start | ✓ warm, right after stop 1 with the instance still up: 29 s (no instance wait, image cached, ECS Exec on at once). After a scale-in a start is cold again (≈ 3.5–4 min) |
| Removal | ✓ `remove_aws_resources(…, true)` after stop 2: Ok (task, secret, access point) |
| Re-apply without EC2, instance still up | ✓ `prepare_onboarding(…, None)` then the apply as the environment admin, 79 s: "0 added, 0 changed, 9 destroyed". The provider drained the group (the instance was InService, scale-in protected) and deleted it; after the apply no group, no live instance, capacity provider INACTIVE, cluster INACTIVE, launch template gone, instance profile and role gone, the user record Absent (as the workspace user). No denied action |
| Offboard and destroy | ✓ as the environment admin: onboarding destroy (9) and environment destroy (15) with no denied action; the account admin's boundary destroy after |
| Runs and cleanup | Five runs. Run 1: the `InstanceTypes` denial. Run 2: ECS Exec off on the cold start. Run 3: inspection over SSM (Session Manager core attached by hand to the instance role, boundary removed, both undone before the teardown), the ECS Exec diagnosis and the in-task checks. Run 4: everything to the scale-in, which the guard could not finish because the credentials expired. Run 5, `TRIPLEC_E2E_PHASE7_SHORT=1` (life cycle only): passed in 577 s. Run 6 (short, after the review fixes: the rerun's launch through `find_or_run`, exactly one live task after the cold start, `sandbox.enabled = false` in the task's settings): passed in 583 s, with a cold start of 222 s and a warm one of 19 s. Run 7 (short, after the final review's log scoping: no log rights on the instance role, `PutLogEvents` only into `<owner_key>/*` for the task and execution roles): passed in 527 s, cold start 182 s, warm 19 s, and task 1's awslogs stream had its lines (written with the execution role). Every run's guard, or by hand with tofu destroy from the run's work folders once the credentials were renewed, left nothing: the final inventory of us-west-2 has no instance, group, launch template, Triple-C capacity provider, cluster, `triple-c*` role, policy or instance profile, `/triple-c` parameter, log group, ECR repository, file system, secret, task definition, VPC, state bucket or boundary. The environments' KMS keys are pending deletion (7 days). Spend: about 1.5 m7i.large instance-hours plus minutes of EFS and public IPv4, under $0.30 |

### Pre-release checks (2026-12-09)

The points the phase 4–7 runs left open, in the disposable test account (us-west-2, plus
us-east-1 for the bucket), as a role holding only the admin files unless said otherwise. The
account also held a real environment (`triple-c-main`), its state bucket and the boundary; the
tests use their own `…-e2e<random>` state bucket and never write the real one.

```sh
cd app/src-tauri && cargo build
TRIPLEC_AWS_E2E_PROFILE=<admin profile> TRIPLEC_AWS_E2E_REGION=us-west-2 \
  cargo test aws::live_tests::<test> -- --ignored --test-threads=1 --nocapture
```

| Test | Result |
|---|---|
| `environment::the_state_bucket_is_created_with_its_tag_in_us_east_1` | ✓ `ensure_state_bucket` in us-east-1 (no `LocationConstraint`; the component tag on the create) as the environment admin, twice (us-east-1 answers a second create of an owned bucket with success); tagged, versioned; deleted after (27 s) |
| `environment::the_environment_admin_cannot_disassociate_a_live_address` | ✓ an Elastic IP associated with a network interface in a VPC Triple-C didn't make: the environment admin's `DisassociateAddress` is refused (`UnauthorizedOperation`) while the same session's `DescribeAddresses` of it succeeds (the control: the role's policies were live); still associated after |
| `environment::the_existing_network_mode_deploys_and_a_bundle_onboards_into_it` | ✓ an untagged VPC with an internet gateway and two public subnets made by the account admin; `network_mode = existing` deployed (7 added), re-applied with the network read back from the record and the VPC id from the state as the app does (0 added, 0 changed, 0 destroyed), destroyed (7) — the VPC left in place; in between a workspace user onboarded **from an admin bundle**: `write_bundle`'s folder, `tofu init -backend-config=backend.hcl` / `apply` / `destroy` run by hand with the environment admin's keys (9 added incl. the EFS mount targets in the untagged subnets, 9 destroyed), no denied action. 230 s |
| `the_e2e_profile_checks_as_environment_admin` | ✗→fixed: every check reported `ecs:PutClusterCapacityProviders` **Denied**, even for AdministratorAccess, so a real environment admin was summarised as a workspace user. The phase 7 row simulated it against a capacity-provider ARN; IAM authorizes the action only on the cluster and the simulator answers `implicitDeny` for any other resource. The row is gone (the cluster row covers the action); after: all 178 rows allowed, Environment admin, 110 s |
| `concurrent_permission_checks_ride_out_throttling` | four full checks at once. Before: 150–540 s each, no wrong Denied, but in two of them 1–4 rows ran past the 120 s per-simulation limit (adaptive retries and all) and the report was Incomplete. Fixed: failed rows get one more simulation each, one at a time, after the burst; and Settings → Hosts says "admin checks incomplete" when only admin-tier rows failed (it already said "Incomplete" for the workspace tier). After: all four Environment admin, 0 denied, 0 unverified (184–532 s; four at once take about 9 min, so a single check, 110 s, is the normal case) |

Not done: creating the Auto Scaling and ECS service-linked roles as the admin (the account has
both, and deleting account-wide roles to test it was ruled out), and the detached tofu runner on
Windows and macOS (needs those machines). Nothing was left behind: the account's inventory after
the runs matched the one before, apart from the two test environments' ECS clusters, which
ECS lists as INACTIVE for a while after deletion, and their KMS keys, pending deletion (7 days).
