#!/bin/bash
# For the jobs of .gitea/workflows/web.yml: what they build with.
set -euo pipefail
sudo env NEEDRESTART_SUSPEND=1 NEEDRESTART_MODE=l DEBIAN_FRONTEND=noninteractive apt-get update
sudo env NEEDRESTART_SUSPEND=1 NEEDRESTART_MODE=l DEBIAN_FRONTEND=noninteractive apt-get -o DPkg::Lock::Timeout=600 install -y \
  build-essential pkg-config curl jq python3
# The tests make their SSH keys with it. A runner that has it keeps its own.
command -v ssh-keygen >/dev/null 2>&1 ||
  sudo env NEEDRESTART_SUSPEND=1 NEEDRESTART_MODE=l DEBIAN_FRONTEND=noninteractive apt-get -o DPkg::Lock::Timeout=600 install -y openssh-client
if command -v rustup >/dev/null 2>&1; then
  rustup update stable
  rustup default stable
else
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain stable
fi
export PATH="$HOME/.cargo/bin:$PATH"
rustup component add rustfmt clippy
rustc --version
cargo --version
