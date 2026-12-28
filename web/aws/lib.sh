# What build-image.sh and setup.sh share. They set REGION.
# shellcheck shell=bash

export AWS_PAGER=""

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
