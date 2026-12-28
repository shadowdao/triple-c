# What build-image.sh and setup.sh share. They set REGION.
# shellcheck shell=bash

export AWS_PAGER=""

# The network for systems, as setup.sh makes it.
VPC_RANGE=10.83.0.0/16
NETWORK_NAME=triple-c-systems

say() { echo "[${SECONDS}s] $*"; }
die() { echo "${0##*/}: $*" >&2; exit 1; }

# One call to AWS. It answers in words with tabs between them.
call() { aws --region "$REGION" --output text "$@"; }

# The same as one line of words, whichever way AWS's program divided them.
words() {
  local text
  text=$(call "$@") || return
  # shellcheck disable=SC2086
  echo $text
}

is_region() { [[ $1 =~ ^[a-z]{2}(-[a-z]+)+-[0-9]$ ]]; }

# What a person has to see before anything else: whose account this is.
show_account() {
  ACCOUNT=$(words sts get-caller-identity --query Account) \
    || die "AWS does not say who you are; are you signed in?"
  [[ $ACCOUNT =~ ^[0-9]{12}$ ]] || die "AWS named no account"
  echo "Account $ACCOUNT, region $REGION"
}

# Whether a VPC with our tag is the one that setup.sh made. A tag alone can be a copy,
# and what is in the VPC of another project must not be touched. If it is not, NOT_OURS
# says why.
is_our_vpc() {
  local said strangers
  NOT_OURS=""
  said=$(words ec2 describe-vpcs --filters "Name=vpc-id,Values=$1" \
    --query "Vpcs[].[CidrBlock, Tags[?Key=='Name'].Value | [0]]") || die "AWS does not describe the VPC $1"
  if [ "$said" != "$VPC_RANGE $NETWORK_NAME" ]; then
    NOT_OURS="its range and name are $said, and not $VPC_RANGE $NETWORK_NAME"
    return 1
  fi
  strangers=$(words ec2 describe-subnets --filters "Name=vpc-id,Values=$1" \
    --query "Subnets[?!(Tags[?Key=='triple-c' && Value=='network'])].SubnetId") || die "AWS does not list the subnets of $1"
  if [ -n "$strangers" ]; then
    NOT_OURS="it has subnets of others: $strangers"
    return 1
  fi
}
must_be_our_vpc() {
  is_our_vpc "$1" || die "the VPC $1 has the tag triple-c=network, but setup.sh did not make it: $NOT_OURS. Nothing was changed. If the tag is a copy, remove it there"
}
