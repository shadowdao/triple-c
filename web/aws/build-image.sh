#!/bin/bash
# Builds the image (AMI) for systems on AWS. Run it in AWS CloudShell, signed in as an
# administrator. See README.md.
#
#   build-image.sh --region R --subnet S --group G --connector FILE           shows what it would do
#   build-image.sh --region R --subnet S --group G --connector FILE --make    does it
#   build-image.sh --region R --list    shows what is there from earlier runs, and how to remove it
#
# It starts one instance, which installs what is needed and turns itself off, and makes
# an image of its disk. At the end, also after a failure or an interruption, it removes
# everything else that it made, and says so if it could not.
set -euo pipefail

# The service looks for this version in the image's description.
DESCRIPTION="Triple-C template version 1"
UBUNTU=/aws/service/canonical/ubuntu/server/26.04/stable/current/amd64/hvm/ebs-gp3/ami-id
CANONICAL=099720109477
TYPE=m7i-flex.large
DISK_GB=20
MINUTE=60

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=lib.sh
. "$HERE/lib.sh"
# Nothing of these comes from the shell of whoever runs this: what WORK names is deleted.
WORK="" ACCOUNT="" FOUND="" NOT_OURS="" VPC="" ROOT=""
usage() {
  echo "usage: build-image.sh --region R --subnet S --group G --connector FILE [--make]" >&2
  echo "       build-image.sh --region R --list" >&2
  exit 2
}

REGION="" SUBNET="" GROUP="" CONNECTOR="" MODE=plan
while [ $# -gt 0 ]; do
  case $1 in
    --region | --subnet | --group | --connector)
      [ $# -ge 2 ] || usage
      case $1 in
        --region) REGION=$2 ;;
        --subnet) SUBNET=$2 ;;
        --group) GROUP=$2 ;;
        --connector) CONNECTOR=$2 ;;
      esac
      shift 2 ;;
    --make | --list) [ "$MODE" = plan ] || usage; MODE=${1#--}; shift ;;
    *) usage ;;
  esac
done
[ -n "$REGION" ] || usage
is_region "$REGION" || die "that is no name of a region"

# Says what is there, and with which command it goes. Nothing is removed here. Only what
# has the tags of a run is ours: a name, or one tag, can be a coincidence or a copy.
list() {
  local images snapshots instances buckets id date name said found=0 at="aws --region $REGION"
  local run="Name=tag-key,Values=triple-c-run"
  images=$(call ec2 describe-images --owners self --filters Name=tag:triple-c,Values=image "$run" \
    --query 'Images[].[ImageId,CreationDate,Name]')
  snapshots=$(call ec2 describe-snapshots --owner-ids self --filters Name=tag:triple-c,Values=image "$run" \
    --query 'Snapshots[].[SnapshotId,StartTime]')
  instances=$(words ec2 describe-instances --filters Name=tag:triple-c,Values=image-build "$run" \
    Name=instance-state-name,Values=pending,running,stopping,stopped \
    --query 'Reservations[].Instances[].InstanceId')
  buckets=$(words s3api list-buckets --query "Buckets[?starts_with(Name, 'triple-c-image-')].Name")
  while read -r id date name; do
    [ -n "$id" ] || continue
    found=1
    echo "image $id, $name, of $date. It goes, with its snapshot, with:"
    echo "  $at ec2 deregister-image --image-id $id --delete-associated-snapshots"
  done <<<"$images"
  # AWS refuses to delete one whose image is still there.
  while read -r id date; do
    [ -n "$id" ] || continue
    found=1
    echo "snapshot $id of $date. It goes with its image, or if that is gone, with:"
    echo "  $at ec2 delete-snapshot --snapshot-id $id"
  done <<<"$snapshots"
  for id in $instances; do
    found=1
    echo "instance $id, of a run that goes on or was cut off. It goes with:"
    echo "  $at ec2 terminate-instances --instance-ids $id"
  done
  for id in $buckets; do
    [[ $id =~ ^triple-c-image-[0-9a-f]{16}$ ]] || continue
    # Made with its tags in one call, so without them it is not from here.
    if said=$(words s3api get-bucket-tagging --bucket "$id" \
      --query "TagSet[?(Key=='triple-c' && Value=='image-build') || (Key=='triple-c-run' && Value=='${id##*-}')].Key | sort(@)" 2>&1); then
      if [ "$said" = "triple-c triple-c-run" ]; then
        found=1
        echo "bucket $id, of a run that goes on or was cut off, in any region. It goes with:"
        echo "  aws s3 rb s3://$id --force"
        continue
      fi
    elif [[ $said != *"(NoSuchTagSet)"* ]]; then
      echo "bucket $id has such a name, but AWS does not say whether it is from here: $said"
      continue
    fi
    echo "bucket $id has such a name, but not the tags of a run. It is not from here; leave it alone."
  done
  [ $found = 1 ] || echo "There is nothing of ours."
}
if [ "$MODE" = list ]; then
  show_account
  list
  exit
fi

if [ -z "$SUBNET" ] || [ -z "$GROUP" ] || [ -z "$CONNECTOR" ]; then usage; fi
[[ $SUBNET =~ ^subnet-[0-9a-f]+$ ]] || die "that is no ID of a subnet"
[[ $GROUP =~ ^sg-[0-9a-f]+$ ]] || die "that is no ID of a security group"
for tool in aws tar sha256sum base64 python3; do
  command -v "$tool" >/dev/null || die "$tool is missing"
done
# shellcheck source=../proxmox/image/files.sh
. "$HERE/../proxmox/image/files.sh" || die "proxmox/image/files.sh is missing"
check_files "$CONNECTOR"
[ -f "$HERE/in-the-instance.sh" ] || die "$HERE/in-the-instance.sh is missing"

show_account
# Only in a network made for systems: other projects have theirs in the same account.
ours="Name=tag:triple-c,Values=network"
VPC=$(words ec2 describe-subnets --filters "Name=subnet-id,Values=$SUBNET" "$ours" --query 'Subnets[].VpcId')
[ -n "$VPC" ] || die "$SUBNET is not a subnet that setup.sh made in this region"
SAID=$(words ec2 describe-security-groups --filters "Name=group-id,Values=$GROUP" "Name=vpc-id,Values=$VPC" "$ours" \
  --query 'SecurityGroups[].[GroupId,length(IpPermissions)]')
must_be_our_vpc "$VPC"
[ -n "$SAID" ] || die "$GROUP is not the security group that setup.sh made beside that subnet"
[ "$SAID" = "$GROUP 0" ] || die "$GROUP lets something in; its inbound rules have to go"

BASE=$(words ssm get-parameter --name "$UBUNTU" --query Parameter.Value)
[[ $BASE =~ ^ami-[0-9a-f]+$ ]] || die "AWS does not say which image Ubuntu 26.04 is"
read -r owner arch state ROOT < <(words ec2 describe-images --image-ids "$BASE" \
  --query 'Images[].[OwnerId,Architecture,State,RootDeviceName]') || true
[ "${owner:-}" = "$CANONICAL" ] || die "$BASE does not belong to Ubuntu's makers"
[ "$arch $state" = "x86_64 available" ] || die "$BASE cannot be used: $arch, $state"
[[ $ROOT =~ ^/dev/[a-z0-9]+$ ]] || die "$BASE does not name its disk"

# Marks everything of this run, and no other.
MARK=$(od -An -N8 -tx8 /dev/urandom | tr -d ' ')
BUCKET=triple-c-image-$MARK
NAME=triple-c-$(date -u +%Y-%m-%d)-$MARK
cat <<PLAN
For about a quarter of an hour, and removed again at the end:
  + a private bucket $BUCKET with one archive, which a link opens for an hour
  + an instance $TYPE from Ubuntu's image $BASE, in $SUBNET with $GROUP,
    with an encrypted disk of $DISK_GB GB and a public address
What stays:
  + an image $NAME, private to this account, and its snapshot
  + if this account never had an encrypted disk in this region, AWS's own key aws/ebs, which costs nothing
Each carries a tag named triple-c.
PLAN
if [ "$MODE" = plan ]; then
  echo "Nothing was made. With --make it is."
  exit
fi

WORK=$(mktemp -d "${TMPDIR:-/tmp}/triple-c-image.XXXXXXXX")
INSTANCE="" IMAGE="" DONE=0 LEFT=0 UNSEEN=0 WAITING=""
TRIED_BUCKET=0 TRIED_INSTANCE=0 TRIED_IMAGE=0

# In the foreground, bash would let a signal wait until it is over.
pause() {
  sleep "$1" &
  WAITING=$!
  wait "$WAITING" || true
  WAITING=""
}
tries() {
  local i
  for i in 1 2 3 4; do
    if "$@"; then return 0; fi
    [ "$i" = 4 ] || pause 5
  done
  return 1
}
left() { LEFT=1; echo "build-image.sh: $*" >&2; }

# What this run made of a kind, if AWS's answer to the creation was lost. A new thing
# is not always seen at once.
find_ours() {
  local i answered=1
  for i in 1 2 3 4 5; do
    if FOUND=$(words "$@" 2>/dev/null); then
      answered=0
      [ -z "$FOUND" ] || return 0
    else
      answered=1
    fi
    [ "$i" = 5 ] || pause 5
  done
  return $answered
}
by_run="Name=tag:triple-c-run,Values=$MARK"
find_instance() {
  find_ours ec2 describe-instances --filters "$by_run" \
    Name=instance-state-name,Values=pending,running,stopping,stopped \
    --query 'Reservations[].Instances[].InstanceId'
}

drop_bucket() {
  local said
  if said=$(call s3api delete-object --bucket "$BUCKET" --key files.tar 2>&1) \
    && said=$(call s3api delete-bucket --bucket "$BUCKET" 2>&1); then
    return 0
  fi
  [[ $said == *NoSuchBucket* ]]
}
drop_instance() { call ec2 terminate-instances --instance-ids "$INSTANCE" >/dev/null 2>&1; }
drop_image() {
  local said
  said=$(call ec2 deregister-image --image-id "$IMAGE" --delete-associated-snapshots 2>&1) \
    || [[ $said == *InvalidAMIID.Unavailable* ]]
}
drop_snapshot() {
  local said
  said=$(call ec2 delete-snapshot --snapshot-id "$1" 2>&1) || [[ $said == *InvalidSnapshot.NotFound* ]]
}

cleanup() {
  local code=$? id at="aws --region $REGION"
  trap '' INT TERM HUP PIPE
  set +e
  [ -z "$WAITING" ] || kill "$WAITING" 2>/dev/null
  rm -rf -- "${WORK:?}"
  [ $DONE = 1 ] || echo "build-image.sh: not finished; removing what this run made" >&2
  # First what costs most.
  if [ $TRIED_INSTANCE = 1 ]; then
    if [ -z "$INSTANCE" ]; then
      if find_instance; then
        INSTANCE=$FOUND
        [ -n "$INSTANCE" ] || UNSEEN=1
      else
        left "AWS did not say whether there is an instance of this run. LOOK YOURSELF, it would cost money:"
        left "  $at ec2 describe-instances --filters $by_run --query 'Reservations[].Instances[].[InstanceId,State.Name]'"
      fi
    fi
    if [ -n "$INSTANCE" ] && ! tries drop_instance; then
      left "instance $INSTANCE IS STILL THERE and costs money. Remove it with:"
      left "  $at ec2 terminate-instances --instance-ids $INSTANCE"
    fi
  fi
  if [ $TRIED_BUCKET = 1 ] && ! tries drop_bucket; then
    left "bucket $BUCKET may still be there. Remove it with:"
    left "  aws s3 rb s3://$BUCKET --force"
  fi
  if [ $TRIED_IMAGE = 1 ] && [ $DONE = 0 ]; then
    if [ -z "$IMAGE" ]; then
      if find_ours ec2 describe-images --owners self --filters "$by_run" --query 'Images[].ImageId'; then
        IMAGE=$FOUND
      else
        left "AWS did not say whether there is an image of this run. Look with:"
        left "  $at ec2 describe-images --owners self --filters $by_run --query 'Images[].ImageId'"
      fi
    fi
    if [ -n "$IMAGE" ]; then
      if ! tries drop_image; then
        left "image $IMAGE is still there. Remove it with:"
        left "  $at ec2 deregister-image --image-id $IMAGE --delete-associated-snapshots"
      fi
      # Its snapshot may not have been its own yet.
      if FOUND=$(words ec2 describe-snapshots --owner-ids self --filters "$by_run" --query 'Snapshots[].SnapshotId' 2>/dev/null); then
        for id in $FOUND; do
          tries drop_snapshot "$id" \
            || left "snapshot $id is still there. Remove it with: $at ec2 delete-snapshot --snapshot-id $id"
        done
      else
        left "AWS did not say whether a snapshot of this run is left. Look with: build-image.sh --region $REGION --list"
      fi
    fi
  fi
  if [ $LEFT = 0 ] && [ $UNSEEN = 1 ]; then
    echo "build-image.sh: AWS shows no instance of this run. It may be late: look again in some minutes with" >&2
    echo "build-image.sh --region $REGION --list" >&2
  elif [ $LEFT = 0 ]; then
    [ $DONE = 1 ] || echo "build-image.sh: nothing of this run is left" >&2
  elif [ "$code" = 0 ]; then
    code=1
  fi
  exit "$code"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM HUP

tags() { echo "Tags=[{Key=triple-c,Value=$1},{Key=triple-c-run,Value=$MARK},{Key=Name,Value=$NAME}]"; }

say "sending our files"
mkdir "$WORK/tar"
copy_files "$CONNECTOR" "$WORK/tar/files"
cp "$KIT/image/install.sh" "$KIT/image/clean.sh" "$WORK/tar/"
tar -C "$WORK/tar" -cf "$WORK/files.tar" files install.sh clean.sh
SUM=$(sha256sum "$WORK/files.tar" | cut -d' ' -f1)
# With its tags in the same call, so that there is never one of which nobody knows whose
# it is. The first region is the one that must not be named.
where="LocationConstraint=$REGION,"
[ "$REGION" != us-east-1 ] || where=""
TRIED_BUCKET=1
call s3api create-bucket --bucket "$BUCKET" --create-bucket-configuration \
  "${where}Tags=[{Key=triple-c,Value=image-build},{Key=triple-c-run,Value=$MARK}]" >/dev/null
# As new buckets are by themselves, unless somebody changes AWS's mind.
call s3api put-public-access-block --bucket "$BUCKET" --public-access-block-configuration \
  BlockPublicAcls=true,IgnorePublicAcls=true,BlockPublicPolicy=true,RestrictPublicBuckets=true >/dev/null
call s3api put-object --bucket "$BUCKET" --key files.tar --body "$WORK/files.tar" >/dev/null
LINK=$(call s3 presign "s3://$BUCKET/files.tar" --expires-in 3600)
[[ $LINK == https://* ]] || die "AWS gave no link to the archive"

# Whatever happens to this script or in there, it is off after an hour. That must not
# wait: cloud-init runs this before systemd starts ordinary services. Nor may it fail.
cat >"$WORK/user-data" <<YAML
#cloud-config
bootcmd:
  - timeout 20 systemd-run --no-block --unit=triple-c-image-end sh -c 'sleep 3600; systemctl poweroff' || true
package_update: true
package_upgrade: true
packages: [docker.io]
write_files:
  - path: /run/triple-c-image/in-the-instance.sh
    encoding: b64
    content: $(base64 -w0 <"$HERE/in-the-instance.sh")
  - path: /run/triple-c-image/link
    permissions: '0600'
    encoding: b64
    content: $(printf %s "$LINK" | base64 -w0)
runcmd:
  - [systemd-run, --no-block, --unit=triple-c-image, bash, /run/triple-c-image/in-the-instance.sh, "$MARK", "$SUM"]
YAML

say "starting the instance"
TRIED_INSTANCE=1
INSTANCE=$(words ec2 run-instances --count 1 --client-token "$MARK" --image-id "$BASE" --instance-type "$TYPE" \
  --instance-initiated-shutdown-behavior stop \
  --metadata-options HttpEndpoint=enabled,HttpTokens=required,HttpPutResponseHopLimit=1 \
  --network-interfaces "DeviceIndex=0,SubnetId=$SUBNET,Groups=$GROUP,AssociatePublicIpAddress=true,DeleteOnTermination=true" \
  --block-device-mappings "DeviceName=$ROOT,Ebs={VolumeSize=$DISK_GB,VolumeType=gp3,Encrypted=true,DeleteOnTermination=true}" \
  --tag-specifications "ResourceType=instance,$(tags image-build)" "ResourceType=volume,$(tags image-build)" \
  "ResourceType=network-interface,$(tags image-build)" \
  --user-data "file://$WORK/user-data" --query 'Instances[].InstanceId')
if ! [[ $INSTANCE =~ ^i-[0-9a-f]+$ ]]; then INSTANCE=""; die "AWS named no instance"; fi

say "$INSTANCE updates Ubuntu and installs our files; this takes some minutes"
# A look that fails now and then is no reason to give up, one that fails for minutes is.
MISSED=0
look() {
  if STATE=$(words "$@" 2>/dev/null) && [ -n "$STATE" ]; then MISSED=0; return; fi
  STATE="" MISSED=$((MISSED + 1))
  [ $MISSED -lt 20 ] || die "AWS does not answer any more"
}
look_at_instance() {
  look ec2 describe-instances --filters "Name=instance-id,Values=$INSTANCE" \
    --query 'Reservations[].Instances[].State.Name'
}
UNTIL=$((SECONDS + 50 * MINUTE)) OFF=0
while true; do
  look_at_instance
  # What the console has now; for one that is off, what AWS kept.
  latest=--latest
  [ "$STATE" != stopped ] || latest=--no-latest
  SAID=$(call ec2 get-console-output $latest --instance-id "$INSTANCE" --query Output 2>/dev/null | tr -d '\r') || SAID=""
  if grep -qx "triple-c-image $MARK ok" <<<"$SAID"; then break; fi
  if grep -qx "triple-c-image $MARK failed" <<<"$SAID"; then
    tail -n 60 <<<"$SAID" | grep -v "^triple-c-image\|^$" >&2 || true
    die "the installation went wrong; the end of what the instance said is above"
  fi
  case $STATE in
    # What it said last may come a little later.
    stopped) OFF=$((OFF + 1)); [ $OFF -lt 20 ] || die "the instance turned itself off and did not say how it went" ;;
    shutting-down | terminated) die "somebody or AWS removed the instance" ;;
  esac
  [ $SECONDS -lt $UNTIL ] || die "the instance did not say in time how it went"
  pause 15
done
UNTIL=$((SECONDS + 10 * MINUTE))
while look_at_instance; [ "$STATE" != stopped ]; do
  [ $SECONDS -lt $UNTIL ] || die "the instance does not turn itself off"
  pause 10
done

say "making the image; this takes some minutes too"
TRIED_IMAGE=1
IMAGE=$(words ec2 create-image --instance-id "$INSTANCE" --name "$NAME" --description "$DESCRIPTION" \
  --tag-specifications "ResourceType=image,$(tags image)" "ResourceType=snapshot,$(tags image)" --query ImageId)
if ! [[ $IMAGE =~ ^ami-[0-9a-f]+$ ]]; then IMAGE=""; die "AWS named no image"; fi
UNTIL=$((SECONDS + 60 * MINUTE))
while true; do
  look ec2 describe-images --owners self --filters "Name=image-id,Values=$IMAGE" --query 'Images[].State'
  case $STATE in
    available) break ;;
    "" | pending) ;;
    *) die "AWS could not make the image ($STATE)" ;;
  esac
  [ $SECONDS -lt $UNTIL ] || die "the image is not ready in time"
  pause 15
done
DONE=1
say "image $IMAGE is ready; that is what the platform's form asks for"
