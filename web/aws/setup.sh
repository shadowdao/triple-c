#!/bin/bash
# Makes in an AWS account what systems on AWS need, in three parts. Run it in AWS
# CloudShell, signed in as an administrator. See README.md.
#
#   setup.sh network --region R
#   setup.sh access  --region R --installation ID --from ADDRESS[,…] | anywhere  [--role NAME]
#   setup.sh budget  --mail ADDRESS[,…] [--amount DOLLARS]
#
# Like this, each only shows what it would do. With --make it shows that and does it;
# what is there already stays. With --list it shows what is there, and with which
# commands a person removes it. It changes only what has its own tag, `triple-c`. The
# one exception is a role that you name: it is given the policy, and nothing else.
set -euo pipefail

SUBNET_RANGES=(10.83.0.0/24 10.83.1.0/24)
USER_NAME=triple-c-web
POLICY_NAME=triple-c-web-systems
BUDGET_NAME=triple-c-web

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=lib.sh
. "$HERE/lib.sh"
# Nothing of these comes from the shell of whoever runs this: what WORK names is deleted.
WORK="" ACCOUNT="" VPC="" GROUP="" FOUND="" NOT_OURS="" SUBNETS=()
usage() {
  sed -n '5,7s/^# *//p' "$0" >&2
  echo "each with --make to do it, or --list to see what is there" >&2
  exit 2
}

[ $# -gt 0 ] || usage
PART=$1
shift
REGION="" INSTALLATION="" FROM="" ROLE="" MAIL="" AMOUNT="" MODE=plan
while [ $# -gt 0 ]; do
  case $1 in
    --make | --list) [ "$MODE" = plan ] || usage; MODE=${1#--}; shift; continue ;;
  esac
  [ $# -ge 2 ] || usage
  case $PART$1 in
    network--region | access--region) REGION=$2 ;;
    access--installation) INSTALLATION=$2 ;;
    access--from) FROM=$2 ;;
    access--role) ROLE=$2 ;;
    budget--mail) MAIL=$2 ;;
    budget--amount) AMOUNT=$2 ;;
    *) usage ;;
  esac
  shift 2
done

# Each part runs twice with --make: first it only shows, then it does the same.
DOING=0 NEW=0
# Shows a step. Whether it is to be done now is the answer.
step() {
  NEW=1
  if [ $DOING = 0 ]; then echo "  + $*"; return 1; fi
  say "$*"
}
there() { [ $DOING = 1 ] || echo "  = $*"; }
unfinished() {
  local code=$?
  [ -z "$WORK" ] || rm -rf -- "$WORK"
  [ $DOING = 0 ] || [ "$code" = 0 ] || {
    echo "setup.sh: not finished. What is there costs nothing. The same command goes on from here;" >&2
    echo "with --list instead of --make you see what is there." >&2
  }
}
trap unfinished EXIT
trap 'exit 130' INT
trap 'exit 143' TERM HUP
run() {
  "$1"
  if [ $NEW = 0 ]; then
    echo "All of that is there; nothing to do."
  elif [ "$MODE" = plan ]; then
    echo "Nothing was made. With --make it is."
  else
    DOING=1
    "$1"
    DOING=0
    echo "Done."
  fi
}

# The network

TAG="Name=tag:triple-c,Values=network"
# IDs with our tag. `one` stops if there are several: which is the right one?
one() {
  local what=$1
  shift
  FOUND=$(words "$@")
  [[ $FOUND != *" "* ]] || die "there are several of $what with our tag: $FOUND. See --list"
}
tags() { echo "ResourceType=$1,Tags=[{Key=triple-c,Value=network},{Key=Name,Value=$2}]"; }
vpcs() {
  FOUND=$(words ec2 describe-vpcs --filters "$TAG" --query 'Vpcs[].VpcId')
  [[ $FOUND != *" "* ]] || die "there is more than one VPC with the tag triple-c=network: $FOUND. Nothing was changed. Remove the tag from those that setup.sh did not make, or see --list"
  [ -z "$FOUND" ] || must_be_our_vpc "$FOUND"
}
groups() {
  one "the security group" ec2 describe-security-groups --filters "$TAG" "Name=vpc-id,Values=$VPC" \
    --query 'SecurityGroups[].GroupId'
}
subnet_in() {
  one "the subnet $1" ec2 describe-subnets --filters "$TAG" "Name=vpc-id,Values=$VPC" \
    "Name=cidr-block,Values=$1" --query 'Subnets[].SubnetId'
}

network() {
  local zones zone i id gateway table said
  zones=$(words ec2 describe-availability-zones --filters Name=state,Values=available \
    Name=zone-type,Values=availability-zone Name=opt-in-status,Values=opt-in-not-required \
    --query 'sort_by(AvailabilityZones, &ZoneName)[].ZoneName')
  read -ra zones <<<"$zones"
  [ ${#zones[@]} -ge 2 ] || die "$REGION has fewer than two zones"

  vpcs
  VPC=$FOUND
  if [ -n "$VPC" ]; then
    there "VPC $VPC"
  elif step "a VPC with the range $VPC_RANGE"; then
    VPC=$(words ec2 create-vpc --cidr-block "$VPC_RANGE" --query Vpc.VpcId \
      --tag-specifications "$(tags vpc "$NETWORK_NAME")")
    call ec2 wait vpc-exists --vpc-ids "$VPC"
  fi

  one "the internet gateway" ec2 describe-internet-gateways --filters "$TAG" \
    --query 'InternetGateways[].InternetGatewayId'
  gateway=$FOUND
  if [ -n "$gateway" ]; then
    there "internet gateway $gateway"
  elif step "an internet gateway"; then
    gateway=$(words ec2 create-internet-gateway --query InternetGateway.InternetGatewayId \
      --tag-specifications "$(tags internet-gateway triple-c-systems)")
    call ec2 wait internet-gateway-exists --internet-gateway-ids "$gateway"
  fi
  said=""
  if [ -n "$gateway" ]; then
    said=$(words ec2 describe-internet-gateways --filters "Name=internet-gateway-id,Values=$gateway" \
      --query 'InternetGateways[].Attachments[].VpcId')
  fi
  if [ -n "$said" ]; then
    [ "$said" = "$VPC" ] || die "the internet gateway $gateway belongs to $said"
  elif step "the gateway attached to that VPC"; then
    call ec2 attach-internet-gateway --internet-gateway-id "$gateway" --vpc-id "$VPC" >/dev/null
  fi

  table=""
  if [ -n "$VPC" ]; then
    one "the route table" ec2 describe-route-tables --filters "$TAG" "Name=vpc-id,Values=$VPC" \
      --query 'RouteTables[].RouteTableId'
    table=$FOUND
  fi
  if [ -n "$table" ]; then
    there "route table $table"
  elif step "a route table"; then
    table=$(words ec2 create-route-table --vpc-id "$VPC" --query RouteTable.RouteTableId \
      --tag-specifications "$(tags route-table triple-c-systems)")
  fi
  said=""
  if [ -n "$table" ]; then
    said=$(words ec2 describe-route-tables --filters "Name=route-table-id,Values=$table" \
      --query "RouteTables[].Routes[?DestinationCidrBlock=='0.0.0.0/0'][].GatewayId")
  fi
  if [ -n "$said" ]; then
    [ "$said" = "$gateway" ] || die "the route table $table sends everything to $said"
  elif step "a route in it from there to the internet"; then
    call ec2 create-route --route-table-id "$table" --destination-cidr-block 0.0.0.0/0 \
      --gateway-id "$gateway" >/dev/null
  fi

  SUBNETS=()
  for i in 0 1; do
    zone=${zones[i]} id=""
    if [ -n "$VPC" ]; then subnet_in "${SUBNET_RANGES[i]}"; id=$FOUND; fi
    if [ -n "$id" ]; then
      there "subnet $id"
    elif step "a subnet ${SUBNET_RANGES[i]} in zone $zone"; then
      id=$(words ec2 create-subnet --vpc-id "$VPC" --cidr-block "${SUBNET_RANGES[i]}" \
        --availability-zone "$zone" --query Subnet.SubnetId \
        --tag-specifications "$(tags subnet "triple-c-systems-$((i + 1))")")
      call ec2 wait subnet-available --subnet-ids "$id"
    fi
    SUBNETS+=("$id")
    said=""
    if [ -n "$id" ] && [ -n "$table" ]; then
      said=$(words ec2 describe-route-tables --filters "Name=association.subnet-id,Values=$id" \
        --query 'RouteTables[].RouteTableId')
    fi
    if [ -n "$said" ]; then
      [ "$said" = "$table" ] || die "the subnet $id has another route table, $said"
    elif step "the route table for that subnet"; then
      call ec2 associate-route-table --route-table-id "$table" --subnet-id "$id" >/dev/null
    fi
  done

  GROUP=""
  if [ -n "$VPC" ]; then groups; GROUP=$FOUND; fi
  if [ -n "$GROUP" ]; then
    said=$(words ec2 describe-security-groups --group-ids "$GROUP" --query 'length(SecurityGroups[0].IpPermissions)')
    [ "$said" = 0 ] || die "somebody gave the security group $GROUP an inbound rule; it has to go"
    there "security group $GROUP, which lets nothing in"
  elif step "a security group that lets nothing in and everything out"; then
    GROUP=$(words ec2 create-security-group --group-name triple-c-systems --vpc-id "$VPC" \
      --description "Systems of Triple-C: nothing comes in" --query GroupId \
      --tag-specifications "$(tags security-group triple-c-systems)")
  fi
  if [ $DOING = 1 ] || [ $NEW = 0 ]; then
    echo "Subnets: ${SUBNETS[*]}"
    echo "Security group: $GROUP"
  fi
}

list_network() {
  local id vpc all gateways said mine="" lines=()
  all=$(words ec2 describe-vpcs --filters "$TAG" --query 'Vpcs[].VpcId')
  gateways=$(call ec2 describe-internet-gateways --filters "$TAG" \
    --query 'InternetGateways[].[InternetGatewayId,Attachments[0].VpcId]')
  for vpc in $all; do
    if ! is_our_vpc "$vpc"; then
      echo "VPC $vpc has our tag, but setup.sh did not make it: $NOT_OURS. Leave it alone."
      continue
    fi
    mine+=" $vpc "
    said=$(words ec2 describe-security-groups --filters "$TAG" "Name=vpc-id,Values=$vpc" --query 'SecurityGroups[].GroupId')
    for id in $said; do lines+=("delete-security-group --group-id $id"); done
    said=$(words ec2 describe-subnets --filters "$TAG" "Name=vpc-id,Values=$vpc" --query 'Subnets[].SubnetId')
    for id in $said; do lines+=("delete-subnet --subnet-id $id"); done
    said=$(words ec2 describe-route-tables --filters "$TAG" "Name=vpc-id,Values=$vpc" --query 'RouteTables[].RouteTableId')
    for id in $said; do lines+=("delete-route-table --route-table-id $id"); done
  done
  while read -r id vpc; do
    [ -n "$id" ] || continue
    if [ "$vpc" != None ]; then
      [[ $mine == *" $vpc "* ]] || continue
      lines+=("detach-internet-gateway --internet-gateway-id $id --vpc-id $vpc")
    fi
    lines+=("delete-internet-gateway --internet-gateway-id $id")
  done <<<"$gateways"
  for id in $mine; do lines+=("delete-vpc --vpc-id $id"); done
  if [ ${#lines[@]} = 0 ]; then
    echo "There is nothing."
    return
  fi
  echo "There is this. To remove it, first delete all systems in it, then in this order:"
  printf "  aws --region $REGION ec2 %s\n" "${lines[@]}"
}

# The access

# Whether something is there. Any other trouble ends the script.
is_there() {
  local said
  if said=$(call "$@" 2>&1 >/dev/null); then return 0; fi
  [[ $said == *"(NoSuchEntity)"* || $said == *"(NotFoundException)"* ]] || die "AWS says: $said"
  return 1
}
# Ends the script unless something has our tags.
is_ours() {
  local what=$1 said
  shift
  said=$(words "$@" --query "Tags[?Key=='triple-c' && Value=='access'].Value")
  [ "$said" = access ] || die "there is $what, but not made by this script; it is left alone"
  said=$(words "$@" --query "Tags[?Key=='triple-c-installation'].Value")
  [ "$said" = "$INSTALLATION" ] || die "$what belongs to another installation, $said"
}

access() {
  local arn="arn:aws:iam::$ACCOUNT:policy/$POLICY_NAME" old said
  local -a mine=("Key=triple-c,Value=access" "Key=triple-c-installation,Value=$INSTALLATION")
  if is_there iam get-policy --policy-arn "$arn"; then
    is_ours "a policy $POLICY_NAME" iam list-policy-tags --policy-arn "$arn"
    old=$(words iam get-policy --policy-arn "$arn" --query Policy.DefaultVersionId)
    aws --region "$REGION" --output json iam get-policy-version --policy-arn "$arn" --version-id "$old" \
      --query PolicyVersion.Document | python3 -I -c "$PRETTY" >"$WORK/old.json"
    python3 -I -c "$PRETTY" <"$WORK/policy.json" >"$WORK/new.json"
    if cmp -s "$WORK/old.json" "$WORK/new.json"; then
      there "policy $POLICY_NAME, as it has to be"
    else
      [ $DOING = 1 ] || diff -U 1 "$WORK/old.json" "$WORK/new.json" | tail -n +3 || true
      if step "another version of the policy $POLICY_NAME, in place of $old"; then
        call iam create-policy-version --policy-arn "$arn" --policy-document "file://$WORK/policy.json" \
          --set-as-default >/dev/null
        # AWS keeps five at most, and nobody needs an old one.
        call iam delete-policy-version --policy-arn "$arn" --version-id "$old" >/dev/null
      fi
    fi
  else
    [ $DOING = 1 ] || cat "$WORK/policy.json"
    if step "a policy $POLICY_NAME with what is above"; then
      call iam create-policy --policy-name "$POLICY_NAME" --policy-document "file://$WORK/policy.json" \
        --description "What Triple-C Web may do for its systems" --tags "${mine[@]}" >/dev/null
      call iam wait policy-exists --policy-arn "$arn"
    fi
  fi

  if [ -n "$ROLE" ]; then
    is_there iam get-role --role-name "$ROLE" || die "there is no role $ROLE"
    said=$(words iam list-attached-role-policies --role-name "$ROLE" --query "AttachedPolicies[?PolicyArn=='$arn'].PolicyArn")
    if [ -n "$said" ]; then
      there "the policy, attached to your role $ROLE"
    elif step "the policy attached to your role $ROLE, which otherwise stays as it is"; then
      call iam attach-role-policy --role-name "$ROLE" --policy-arn "$arn" >/dev/null
    fi
    return
  fi

  said=""
  if is_there iam get-user --user-name "$USER_NAME"; then
    is_ours "a user $USER_NAME" iam list-user-tags --user-name "$USER_NAME"
    there "user $USER_NAME"
    said=$(words iam list-attached-user-policies --user-name "$USER_NAME" --query "AttachedPolicies[?PolicyArn=='$arn'].PolicyArn")
  elif step "a user $USER_NAME, who has no password and no key"; then
    call iam create-user --user-name "$USER_NAME" --tags "${mine[@]}" >/dev/null
    call iam wait user-exists --user-name "$USER_NAME"
  fi
  if [ -n "$said" ]; then
    there "the policy, attached to the user"
  elif step "the policy attached to the user"; then
    call iam attach-user-policy --user-name "$USER_NAME" --policy-arn "$arn" >/dev/null
  fi
}

list_access() {
  local arn="arn:aws:iam::$ACCOUNT:policy/$POLICY_NAME" id said found=0
  if is_there iam get-user --user-name "$USER_NAME"; then
    found=1
    said=$(words iam list-user-tags --user-name "$USER_NAME" --query "Tags[?Key=='triple-c'].Value")
    if [ "$said" = access ]; then
      echo "User $USER_NAME. The service loses its access at once. It goes with:"
      said=$(words iam list-access-keys --user-name "$USER_NAME" --query 'AccessKeyMetadata[].AccessKeyId')
      for id in $said; do echo "  aws iam delete-access-key --user-name $USER_NAME --access-key-id $id"; done
      said=$(words iam list-attached-user-policies --user-name "$USER_NAME" --query 'AttachedPolicies[].PolicyArn')
      for id in $said; do echo "  aws iam detach-user-policy --user-name $USER_NAME --policy-arn $id"; done
      echo "  aws iam delete-user --user-name $USER_NAME"
    else
      echo "A user $USER_NAME, which is not from this script."
    fi
  fi
  if is_there iam get-policy --policy-arn "$arn"; then
    found=1
    said=$(words iam list-policy-tags --policy-arn "$arn" --query "Tags[?Key=='triple-c'].Value")
    if [ "$said" = access ]; then
      echo "Policy $POLICY_NAME. When nobody has it any more, it goes with:"
      said=$(words iam list-entities-for-policy --policy-arn "$arn" --query 'PolicyRoles[].RoleName')
      for id in $said; do echo "  aws iam detach-role-policy --role-name $id --policy-arn $arn"; done
      said=$(words iam list-policy-versions --policy-arn "$arn" --query 'Versions[?!IsDefaultVersion].VersionId')
      for id in $said; do echo "  aws iam delete-policy-version --policy-arn $arn --version-id $id"; done
      echo "  aws iam delete-policy --policy-arn $arn"
    else
      echo "A policy $POLICY_NAME, which is not from this script."
    fi
  fi
  [ $found = 1 ] || echo "There is nothing."
}

PRETTY='import json, sys; print(json.dumps(json.load(sys.stdin), indent=1, sort_keys=True))'

# Fills in policy.json. With addresses, each of its statements holds only from there.
# It is no statement that forbids: that would also concern what else a role may do.
write_policy() {
  python3 -I - "$HERE/policy.json" "$REGION" "$ACCOUNT" "$INSTALLATION" "$GROUP" "$FROM" "${SUBNETS[@]}" <<'PY'
import ipaddress, json, sys
file, region, account, installation, group, source, *subnets = sys.argv[1:]
addresses = []
if source != "anywhere":
    for text in source.split(","):
        try:
            network = ipaddress.ip_network(text)
        except ValueError:
            sys.exit(f"{text} is no address, and no range of them")
        ours = [*map(ipaddress.ip_network, ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "100.64.0.0/10", "fc00::/7"))]
        if any(network.version == one.version and network.overlaps(one) for one in ours):
            sys.exit(f"{text} is not public; AWS sees the address that the service has on the internet")
        addresses.append(str(network))
words = {"REGION": region, "ACCOUNT": account, "INSTALLATION": installation, "GROUP": group}
def fill(value):
    if isinstance(value, dict):
        return {key: fill(one) for key, one in value.items()}
    if isinstance(value, list):
        filled = []
        for one in value:
            if one == "SUBNETS":
                filled += [f"arn:aws:ec2:{region}:{account}:subnet/{subnet}" for subnet in subnets]
            else:
                filled.append(fill(one))
        return filled
    if value in words:
        return words[value]
    return ":".join("/".join(words.get(part, part) for part in piece.split("/")) for piece in value.split(":"))
policy = fill(json.load(open(file)))
if addresses:
    for statement in policy["Statement"]:
        statement.setdefault("Condition", {})["IpAddress"] = {"aws:SourceIp": addresses}
print(json.dumps(policy, indent=2))
PY
}

# The budget

# It counts only what has our tag: the account has other projects too. AWS counts by a
# tag only when that is active for costs, and lets it be made so only after it has met it.
COST_TAG=triple-c
# All values that the scripts and the service give it.
COST_VALUES=system,image,image-build,network,access,budget

budget() {
  local said
  said=$(words ce list-cost-allocation-tags --tag-keys "$COST_TAG" --query 'CostAllocationTags[].Status')
  case $said in
    Active) there "the tag $COST_TAG, by which AWS counts costs" ;;
    Inactive)
      if step "the tag $COST_TAG made active for costs; AWS counts by it from then on, not for before"; then
        said=$(words ce update-cost-allocation-tags-status \
          --cost-allocation-tags-status "TagKey=$COST_TAG,Status=Active" --query 'Errors[].Code')
        [ -z "$said" ] || die "AWS did not make the tag active: $said"
      fi ;;
    "") die "AWS does not know the tag $COST_TAG for costs yet, so there can be no budget for it, and none was made. First make something that has it, with setup.sh network and build-image.sh. Up to 24 hours later AWS knows the tag: then run this again" ;;
    *) die "AWS says about the tag $COST_TAG: $said" ;;
  esac

  if is_there budgets describe-budget --account-id "$ACCOUNT" --budget-name "$BUDGET_NAME"; then
    is_ours_budget
    said=$(words budgets describe-budget --account-id "$ACCOUNT" --budget-name "$BUDGET_NAME" --query 'Budget.BudgetLimit.Amount')
    there "a budget $BUDGET_NAME of $said dollars a month; its amount and mails are changed in the console"
  elif step "a budget $BUDGET_NAME: $AMOUNT dollars a month for what has the tag $COST_TAG and nothing else, with mails to $MAIL at 80 % and 100 %, and when 100 % are to be expected"; then
    python3 -I - "$BUDGET_NAME" "$AMOUNT" "$MAIL" "$WORK" "$COST_TAG" "$COST_VALUES" <<'PY'
import json, sys
name, amount, mail, work, tag, values = sys.argv[1:]
ours = {"Tags": {"Key": "user:" + tag, "Values": values.split(",")}}
# Credits would hide what is used until they are gone.
used = {"Not": {"Dimensions": {"Key": "RECORD_TYPE", "Values": ["Credit", "Refund"]}}}
json.dump({"BudgetName": name, "BudgetType": "COST", "TimeUnit": "MONTHLY",
           "BudgetLimit": {"Amount": amount, "Unit": "USD"},
           "FilterExpression": {"And": [ours, used]}, "Metrics": ["UNBLENDED_COST"]},
          open(work + "/budget.json", "w"))
people = [{"SubscriptionType": "EMAIL", "Address": one} for one in mail.split(",")]
json.dump([{"Notification": {"NotificationType": kind, "ComparisonOperator": "GREATER_THAN",
                             "Threshold": threshold, "ThresholdType": "PERCENTAGE"},
            "Subscribers": people}
           for kind, threshold in (("ACTUAL", 80), ("ACTUAL", 100), ("FORECASTED", 100))],
          open(work + "/mails.json", "w"))
PY
    call budgets create-budget --account-id "$ACCOUNT" --budget "file://$WORK/budget.json" \
      --notifications-with-subscribers "file://$WORK/mails.json" \
      --resource-tags Key=triple-c,Value=budget >/dev/null
  fi
}
budget_tag() {
  words budgets list-tags-for-resource --resource-arn "arn:aws:budgets::$ACCOUNT:budget/$BUDGET_NAME" \
    --query "ResourceTags[?Key=='triple-c'].Value"
}
is_ours_budget() {
  [ "$(budget_tag)" = budget ] || die "there is a budget $BUDGET_NAME, but not made by this script; it is left alone"
}

list_budget() {
  if ! is_there budgets describe-budget --account-id "$ACCOUNT" --budget-name "$BUDGET_NAME"; then
    echo "There is nothing."
  elif is_ours_budget; then
    echo "Budget $BUDGET_NAME. It goes with:"
    echo "  aws budgets delete-budget --account-id $ACCOUNT --budget-name $BUDGET_NAME"
    echo "That AWS counts costs by the tag $COST_TAG costs nothing and can stay."
  fi
}

case $PART in
  network | access)
    is_region "$REGION" || die "say in which region, with --region" ;;
  budget)
    # Budgets and costs have no region of their own; this is where AWS answers for them.
    REGION=us-east-1 ;;
  *) usage ;;
esac
for tool in aws python3 cmp diff; do
  command -v "$tool" >/dev/null || die "$tool is missing"
done
if [ "$MODE" = list ]; then
  show_account
  "list_$PART"
  exit
fi

case $PART in
  network)
    show_account
    run network ;;
  access)
    [[ $INSTALLATION =~ ^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$ ]] \
      || die "say for which installation, with --installation and the ID that the service shows"
    [ -n "$FROM" ] || die "say from which public address the service calls, with --from, or --from anywhere"
    [ -z "$ROLE" ] || [[ $ROLE =~ ^[A-Za-z0-9+=,.@_-]{1,64}$ ]] || die "that is no name of a role"
    show_account
    # What the first part made.
    vpcs
    VPC=$FOUND
    [ -n "$VPC" ] || die "there is no network yet; make it first: setup.sh network --region $REGION"
    SUBNETS=()
    for range in "${SUBNET_RANGES[@]}"; do
      subnet_in "$range"
      [ -n "$FOUND" ] || die "the network is not finished; run: setup.sh network --region $REGION"
      SUBNETS+=("$FOUND")
    done
    groups
    GROUP=$FOUND
    [ -n "$GROUP" ] || die "the network is not finished; run: setup.sh network --region $REGION"
    WORK=$(mktemp -d "${TMPDIR:-/tmp}/triple-c-setup.XXXXXXXX")
    write_policy >"$WORK/policy.json" || die "there is no policy without that"
    run access
    if [ "$MODE" = make ] && [ -z "$ROLE" ]; then
      cat <<TEXT

Left for you, since nobody but you should see the key's secret:
in the console, IAM > Users > $USER_NAME > Security credentials > Create access key >
"Application running outside AWS". The secret is shown once. Enter it in Triple-C at once.
TEXT
    fi ;;
  budget)
    AMOUNT=${AMOUNT:-50}
    [[ $AMOUNT =~ ^[1-9][0-9]{0,6}$ ]] || die "the amount is a number of dollars"
    [[ $MAIL =~ ^[^@,[:space:]]+@[^@,[:space:]]+(,[^@,[:space:]]+@[^@,[:space:]]+){0,9}$ ]] \
      || die "say who gets the mails, with --mail"
    show_account
    WORK=$(mktemp -d "${TMPDIR:-/tmp}/triple-c-setup.XXXXXXXX")
    run budget ;;
esac
