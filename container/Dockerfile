# ── triple-c-agent ─────────────────────────────────────────────────────────
# The in-container agent the AWS host reaches the container through
# (docs/superpowers/specs/2026-11-13-triple-c-agent-protocol.md). A static
# musl binary, so it needs nothing from the image below.
#
# The stage runs on the *build* machine's platform and cross-compiles for the
# target: CI builds amd64 and arm64 together, and compiling Rust for arm64
# under QEMU is many times slower. BuildKit predefines BUILDPLATFORM and
# TARGETARCH; the app's local build (the classic builder) passes them itself
# (docker/image.rs, `local_build_args`), because there an empty `--platform=`
# fails the build. Pure-Rust dependencies only, so rust-lld links aarch64
# with no C cross toolchain (see container/triple-c-agent/README.md).
ARG BUILDPLATFORM
FROM --platform=$BUILDPLATFORM rust:1.98-slim-bookworm AS agent-build
ARG TARGETARCH
RUN rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
WORKDIR /src
COPY triple-c-agent/Cargo.toml triple-c-agent/Cargo.lock ./
COPY triple-c-agent/src ./src
RUN case "$TARGETARCH" in \
        amd64) target=x86_64-unknown-linux-musl ;; \
        arm64) target=aarch64-unknown-linux-musl ;; \
        *) echo "triple-c-agent: unsupported TARGETARCH '$TARGETARCH'" >&2; exit 1 ;; \
    esac \
    && CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld \
       cargo build --release --locked --target "$target" \
    && install -D -m 0755 "target/$target/release/triple-c-agent" /out/triple-c-agent

# ── Base: Ubuntu 26.04 LTS (resolute), for post-quantum key exchange ─────────
# 24.04 shipped OpenSSH 9.6 and OpenSSL 3.0.13: SSH's only PQ hybrid was
# sntrup761x25519, and TLS had no ML-KEM at all, so git/curl/pip over HTTPS and
# git over SSH to a server that requires ML-KEM could not connect. Measured on
# 2026-12-08, 26.04.1 ships OpenSSH 10.2p1 (mlkem768x25519-sha256, its default
# KEX) and OpenSSL 3.5.5 (X25519MLKEM768 and friends as TLS groups), which
# curl 8.18, git 2.53 and Python's ssl module all link against.
FROM ubuntu:26.04

# ── Provenance labels ────────────────────────────────────────────────────────
# Without these the base image carries no labels at all, and
# `sweep_orphaned_snapshots` (app/src-tauri/src/docker/container.rs) filters on
# `dangling=true` **and** `triple-c.managed=true` — so a superseded base image,
# left untagged when a newer build claims `triple-c-sandbox:latest`, could never
# match and was never collected. ~11.9 GB of stranded base images was measured
# on one developer's daemon this way.
#
# `triple-c.managed=true` is what makes them sweepable. Note that Docker merges
# an image's labels into the containers created from it and `docker commit`
# copies a container's labels onto the image, so this value also arrives on
# every container and every snapshot — which is harmless, because
# `create_container` writes the same key explicitly anyway.
#
# `triple-c.base=true` marks *this* image specifically, so a base image can be
# told apart from a project snapshot without parsing repository names.
LABEL triple-c.managed=true
LABEL triple-c.base=true

# Multi-arch: builds for linux/amd64 and linux/arm64 (Apple Silicon)
# Avoid interactive prompts during package install
ENV DEBIAN_FRONTEND=noninteractive

# ── System packages ──────────────────────────────────────────────────────────
# The shell retry loop handles transient mirror-sync failures where
# archive.ubuntu.com returns stale Packages.gz files with mismatched hashes
# during hourly resyncs. Clearing /var/lib/apt/lists/* between attempts
# forces a fresh fetch.
#
# `apt-get upgrade` is what picks up security fixes for packages the
# `ubuntu:26.04` image already ships. `install` below never touches those, so
# without it a fix that lands in resolute-security between two refreshes of the
# base tag stays out of this image until the next refresh. Packages the later
# layers install come straight from the archive, so this one upgrade is enough.
#
# CI builds with `cache-from: type=gha`, so this layer (and everything after
# it) only re-runs when its cache key changes: the base digest, this layer's
# text, or `APT_REFRESH`. CI sets that to the ISO week (`2026-W45`) and also
# rebuilds weekly on a schedule, so a security fix published after the last
# commit is in the image within a week. An ARG only changes the key of a RUN
# that uses it, hence the `echo`. Local builds leave it empty.
#
# Scanned on 2026-11-02, the published image of 2026-10-16 carried
# libbrotli1 1.1.0-2build2 (CVE-2026-111497, HIGH) and zlib1g 1.3.dfsg-3.1ubuntu2.2
# (CVE-2026-85091), both with fixed versions in the archive, and pnpm's bundled
# undici 6.29.0 (three HIGH CVEs, fixed in the pnpm 12.16.1 a rebuild installs).
ARG APT_REFRESH=
RUN echo "apt refresh: ${APT_REFRESH:-unset}" \
    && for i in 1 2 3 4 5; do \
        apt-get -o Acquire::Retries=3 update && break; \
        echo "apt-get update failed (attempt $i), retrying in 10s..."; \
        rm -rf /var/lib/apt/lists/*; \
        sleep 10; \
    done \
    && apt-get -o Acquire::Retries=3 upgrade -y \
    && apt-get install -y --no-install-recommends --allow-remove-essential \
       coreutils-from-gnu coreutils-from-uutils- \
    && apt-get install -y --no-install-recommends \
    git \
    curl \
    wget \
    openssh-client \
    gcc \
    g++ \
    make \
    dpkg-dev \
    libc6-dev \
    libcrypt-dev \
    ripgrep \
    jq \
    sudo \
    ca-certificates \
    libnss3-tools \
    gnupg \
    locales \
    unzip \
    pkg-config \
    libssl-dev \
    cron \
    bubblewrap \
    socat \
    iproute2 \
    wireguard-tools \
    iptables \
    && rm -rf /var/lib/apt/lists/*

# `coreutils-from-gnu` above puts GNU coreutils back at /usr/bin. 26.04 defaults
# to uutils (the Rust rewrite, 0.10 at release), and the app and these scripts
# hand coreutils GNU-specific argv: `timeout -k` for the WIP push
# (commands/stop_guard.rs), `stat` formats for the file tree, `sort`/`date`
# flags in the shims. uutils aims for compatibility but is not there yet, and
# a near-miss there fails quietly rather than at build time. Revisit once
# uutils is the tested default upstream.
#
# It is its own `apt-get install`, with the uutils provider named for removal
# (the trailing `-`) and `--allow-remove-essential`: both providers satisfy the
# Essential `coreutils` Pre-Depends, and in one transaction with the list below
# apt keeps the installed one selected and fails with "two conflicting
# assignments". /usr/bin/timeout then resolves to GNU's (`gnutimeout`).
#
# `build-essential` is spelled out (gcc, g++, make, dpkg-dev, libc6-dev,
# libcrypt-dev) instead of installed: on 26.04 it Depends on
# `coreutils-from-uutils` by name, so installing it quietly swaps uutils back
# in. The same holds at runtime: `sudo apt install build-essential` inside a
# container returns it to uutils.

# `libnss3-tools` above provides `certutil`. Chrome/Chromium read neither
# /etc/ssl/certs nor $SSL_CERT_FILE — they have their own NSS database at
# ~/.pki/nssdb — so without it the browser-view pane cannot be made to trust a
# corporate CA, no matter what the system trust store says. entrypoint.sh
# degrades to a warning if it is ever missing.

# `iproute2`, `wireguard-tools` and `iptables` above are what the VPN support
# toggle (`vpn_support_enabled`) grants capability *for*. That toggle hands a
# project CAP_NET_ADMIN and /dev/net/tun; without `ip` there is then no way to
# add a route, and without `wg` no way to build the tunnel those two exist to
# serve — a capability with nothing able to use it.
#
# They are baked rather than left to a runtime `apt-get install` for the same
# reason as the Playwright libraries below: the writable layer is re-paid after
# every Reset and lost on base-image migration. A hand-installed `wg` therefore
# works right up until an upgrade, then disappears and takes the tunnel with it
# — silently, since a VPN that fails to come up looks exactly like one that was
# never started.
#
# (Sizes measured on the 24.04 base, before the move to 26.04.)
# Measured against the *current base image*, since a bare ubuntu:24.04 also
# pulls libelf1t64 and netbase, which this base already has, and so over-reports
# by ~258 kB: **+12 packages, 7,203 kB on amd64**. The same set on arm64 is
# ~14.4 MB — the package list is identical on both arches, the binaries are
# simply larger (measured as 14.7 MB on arm64 ubuntu:24.04, less that 258 kB).
#
# ## Why `iptables`, and not `nftables`
#
# `wireguard-tools` declares `Recommends: nftables | iptables`, which the
# `--no-install-recommends` above strips. That is not cosmetic: `wg-quick`'s
# `add_default()` runs whenever a config has `AllowedIPs = 0.0.0.0/0` — i.e.
# every stock full-tunnel config every provider hands out — and it shells out to
# a firewall backend with no `type -p` guard. Measured with neither installed:
#
#     [#] iptables-restore -n
#     /usr/bin/wg-quick: line 32: iptables-restore: command not found
#     wg-quick EXIT=127
#
# `nftables` looks like the better pick — wg-quick prefers it, it is first in
# that Recommends, it is half the size — and it is the wrong one. wg-quick picks
# nft *unconditionally* when present (`if type -p nft`, line 241), so installing
# it makes the iptables path unreachable; and its nft ruleset needs three
# expression families where the iptables path needs one. Isolating them on a
# WSL2 host, the two connmark rules install fine and this is what fails:
#
#     nft add rule ... fib saddr type != local drop
#     Error: Could not process rule: No such file or directory
#                                   ^^^^^^^^^^^^^^  needs nft_fib_ipv4
#
# The choice therefore turns on which kernel symbol each path needs, and the two
# are not equally safe to bet on. `xt_CONNMARK` (iptables) was present in every
# kernel config examined — LinuxKit's for both arches, and WSL2's from 6.6.
# `nft_fib_ipv4` (nftables) was absent from the LinuxKit config read here, and a
# later review argued Docker Desktop has since enabled it and no longer builds
# from that config at all. That may well be true; it could not be settled from a
# Linux host, and it is the point: nftables' viability varies by Docker Desktop
# version in a way nobody here can pin down, while iptables' requirement did not
# vary anywhere it was checked.
#
# So `iptables` is chosen for being robust to that uncertainty rather than for
# beating nftables on any particular host. If nft_fib_ipv4 is present, wg-quick
# never reaches the iptables path and this costs 1.6 MB and nothing else; if it
# is absent, this is the difference between a working full tunnel and none.
#
# The residual gap is WSL2 before 6.6, which has neither symbol. Nothing
# installable in the container changes that — but `wsl --update` does, and moves
# the host to a far newer kernel. Add the routes with `ip route` in the meantime;
# that needs no firewall backend on any platform.
#
# ## What this still does not fix
#
# `wireguard-tools` only *Suggests* `openresolv | resolvconf`, so neither is
# installed, and every provider's stock config carries a `DNS =` line. That
# fails in `set_dns()`, *before* the firewall step, so it takes split tunnels
# down too:
#
#     [#] resolvconf -a wg0 -m 0 -x
#     /usr/bin/wg-quick: line 32: resolvconf: command not found
#
# Deliberately not fixed here: `openresolv` has no installation candidate on
# noble or resolute, and `resolvconf` resolves only by pulling in systemd-resolved — a
# resolver daemon and systemd units, into a container with no systemd. Strip the
# `DNS =` line and set the resolver another way. Documented in HOW-TO-USE.md.

# Remove default ubuntu user to free UID 1000 for host-user remapping
RUN if id ubuntu >/dev/null 2>&1; then userdel -r ubuntu 2>/dev/null || userdel ubuntu; fi \
    && if getent group ubuntu >/dev/null 2>&1; then groupdel ubuntu 2>/dev/null || true; fi

# Set UTF-8 locale
RUN locale-gen en_US.UTF-8
ENV LANG=en_US.UTF-8
ENV LC_ALL=en_US.UTF-8

# ── GitHub CLI ───────────────────────────────────────────────────────────────
RUN curl -fsSL https://cli.github.com/packages/githubcli-archive-keyring.gpg \
    | dd of=/usr/share/keyrings/githubcli-archive-keyring.gpg \
    && chmod go+r /usr/share/keyrings/githubcli-archive-keyring.gpg \
    && echo "deb [arch=$(dpkg --print-architecture) signed-by=/usr/share/keyrings/githubcli-archive-keyring.gpg] https://cli.github.com/packages stable main" \
    > /etc/apt/sources.list.d/github-cli.list \
    && for i in 1 2 3 4 5; do \
        apt-get -o Acquire::Retries=3 update && break; \
        echo "apt-get update failed (attempt $i), retrying in 10s..."; \
        rm -rf /var/lib/apt/lists/*; \
        sleep 10; \
    done \
    && apt-get install -y gh \
    && rm -rf /var/lib/apt/lists/*

# ── Node.js LTS (22.x) + pnpm ───────────────────────────────────────────────
# Configure NodeSource repo manually (not via their setup_22.x script, which
# runs an internal apt-get update without retries and silently falls through
# to Ubuntu's default nodejs 18 — missing npm — on mirror-sync failures).
RUN curl -fsSL https://deb.nodesource.com/gpgkey/nodesource-repo.gpg.key \
    | gpg --dearmor -o /usr/share/keyrings/nodesource.gpg \
    && chmod a+r /usr/share/keyrings/nodesource.gpg \
    && echo "deb [signed-by=/usr/share/keyrings/nodesource.gpg] https://deb.nodesource.com/node_22.x nodistro main" \
    > /etc/apt/sources.list.d/nodesource.list \
    && for i in 1 2 3 4 5; do \
        apt-get -o Acquire::Retries=3 update && break; \
        echo "apt-get update failed (attempt $i), retrying in 10s..."; \
        rm -rf /var/lib/apt/lists/*; \
        sleep 10; \
    done \
    && apt-get install -y nodejs \
    && rm -rf /var/lib/apt/lists/* \
    && npm install -g pnpm

# ── Browser runtime libraries (Chromium / Google Chrome) ────────────────────
# Chromium links against a set of shared libraries Ubuntu's base image does not
# ship — libnss3, libgbm1, libatk*, libasound2t64, libcups2t64, libpango,
# libdrm2 and friends. Without them `playwright install chromium` downloads a
# browser that then dies at launch with "Host system is missing dependencies:
# libnss3.so", which reads like a Playwright bug and is not one. Installing
# google-chrome-stable used to look like the fix only because apt pulled these
# in as *its* dependencies.
#
# ## Why baked, and why only the libraries
#
# A runtime `apt-get install` lands in the container's writable layer: it is
# re-paid after every project Reset, and it is *lost* on base-image migration,
# which replays apt from a manifest against the new base. The browsers
# themselves live in ~/.cache/ms-playwright, inside the home volume, and survive
# both — so the runtime approach converges on the worst state, a 400 MB browser
# present with its libraries gone. Baking the libraries and leaving the browsers
# out puts each half where it already persists.
#
# Browser binaries are deliberately NOT baked: they are large, they are
# version-coupled to whatever Playwright the user installs, and the home volume
# already keeps them.
#
# ## Why `install-deps` rather than a hand-written apt list
#
# Playwright names its own dependencies, so the list cannot silently rot. That
# matters more than usual on Ubuntu 24.04, whose 64-bit-time_t transition
# renamed a swathe of these packages (libasound2 → libasound2t64, libatk1.0-0 →
# libatk1.0-0t64, libglib2.0-0 → libglib2.0-0t64, …); a hardcoded list drifts
# into "E: Unable to locate package" build failures, and a list that predates a
# new Chromium dependency drifts into exactly the launch failure this layer
# exists to prevent.
#
# Verified on a real `--platform linux/arm64` build of this file, not assumed:
# it resolves and installs there too (99 packages on both arches), and the
# --dry-run assertion below passes. Worth checking rather than assuming:
# Playwright looks its dependency list up under `<distro><version>-<arch>`, so
# arm64 is a separate lookup that could have missed.
#
# ## What it costs
#
# Measured on the 24.04 base with this layer applied on top of an otherwise
# identical image (linux/amd64, playwright 1.62.1): **+99 packages, +334 MiB unpacked, +119 MiB
# compressed** — the image goes 2950 → 3284 MiB unpacked, 759 → 878 MiB
# compressed. (`docker history` calls the layer 361 MB, i.e. 344 MiB; the
# difference is tar metadata `du` doesn't count.)
#
# Where it goes, by dpkg Installed-Size:
#   ~213 MiB  libllvm20 + mesa-libgallium + libicu74. Not optional and not
#             avoidable by trimming the list: libgbm1, which Chromium genuinely
#             needs, Depends on mesa-libgallium, which Depends on libllvm20.
#   ~94 MiB   Playwright's `tools` group — xvfb and the CJK/emoji fonts. Kept:
#             the base image ships no fonts at all, so without them every page
#             this feature exists to display renders as tofu, and xvfb is what
#             lets a *headed* browser run in here.
#   the rest  Chromium's own library closure.
#
# An explicit apt list of just `chromium`'s dependencies measures 247 MiB
# installed against install-deps' 341 MiB, so hand-maintaining one would save
# ~94 MiB. Not worth owning the drift; if you disagree, derive the list from
# `install-deps --dry-run chromium` and pin the Playwright version you took it
# from in a comment here.
#
# The retry loop is for the same transient mirror-sync failures the other apt
# layers guard against; install-deps runs its own un-retried `apt-get update`
# internally. `npx --yes` is what makes it non-interactive, and the version it
# resolved is printed so a build log says which Playwright named this set.
#
# Placed immediately after Node (npx is its only prerequisite) and well above
# the shim COPYs, so editing a shim at the bottom of this file does not re-run a
# multi-hundred-megabyte apt install.
#
# `--dry-run` afterwards is the build-time assertion, and it is not decoration:
# on a platform Playwright's table does not cover, `install-deps` prints a
# warning and returns having installed **nothing, with exit status 0**. Without
# this check that failure mode would ship an image whose build log looked clean.
# `--dry-run` exits non-zero if any required package is still missing, and its
# output is also checked for Playwright's unsupported-platform messages, in case
# a dry run on a platform missing from its table exits 0 the same way. That is
# the risk with each new base: Playwright only learned `ubuntu26.04-*` in a
# release later than the one this layer was first written against.
RUN npx --yes playwright@latest --version \
    && ok=0 \
    && for i in 1 2 3 4 5; do \
        if npx --yes playwright@latest install-deps chromium; then ok=1; break; fi; \
        echo "install-deps failed (attempt $i), retrying in 10s..."; \
        rm -rf /var/lib/apt/lists/*; \
        sleep 10; \
    done \
    && [ "$ok" = 1 ] \
    && dry=$(npx --yes playwright@latest install-deps --dry-run chromium 2>&1) \
    && printf '%s\n' "$dry" \
    && if printf '%s' "$dry" | grep -qiE 'Cannot install dependencies|not officially supported'; then \
           echo "playwright install-deps does not support this base image" >&2; exit 1; \
       fi \
    && rm -rf /var/lib/apt/lists/* /root/.npm

# ── Python 3 + pip + uv + ruff (and tmux) ───────────────────────────────────
# `tmux` rides this layer, the last apt layer and the cheapest to change: it
# keeps AWS workspaces' terminals alive while the app is closed (one tmux
# server per tab, app/src-tauri/src/host/persistent.rs, config
# /etc/triple-c/tmux.conf below). Unused on Docker projects. +3 packages
# (tmux, libevent-core, libutempter0), ~1.5 MB installed.
ARG APT_REFRESH=
RUN echo "apt refresh: ${APT_REFRESH:-unset}" \
    && for i in 1 2 3 4 5; do \
        apt-get -o Acquire::Retries=3 update && break; \
        echo "apt-get update failed (attempt $i), retrying in 10s..."; \
        rm -rf /var/lib/apt/lists/*; \
        sleep 10; \
    done \
    && apt-get install -y --no-install-recommends \
    python3 \
    python3-pip \
    python3-venv \
    tmux \
    && rm -rf /var/lib/apt/lists/*

# ── Docker CLI (not daemon) ─────────────────────────────────────────────────
RUN install -m 0755 -d /etc/apt/keyrings \
    && curl -fsSL https://download.docker.com/linux/ubuntu/gpg \
    | gpg --dearmor -o /etc/apt/keyrings/docker.gpg \
    && chmod a+r /etc/apt/keyrings/docker.gpg \
    && echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/docker.gpg] https://download.docker.com/linux/ubuntu $(. /etc/os-release && echo "$VERSION_CODENAME") stable" \
    > /etc/apt/sources.list.d/docker.list \
    && for i in 1 2 3 4 5; do \
        apt-get -o Acquire::Retries=3 update && break; \
        echo "apt-get update failed (attempt $i), retrying in 10s..."; \
        rm -rf /var/lib/apt/lists/*; \
        sleep 10; \
    done \
    && apt-get install -y docker-ce-cli \
    && rm -rf /var/lib/apt/lists/*

# Build-time assertion, after the last apt layer: GNU coreutils survived every
# install above. Anything that Depends on `coreutils-from-uutils` (as 26.04's
# `build-essential` does) swaps the provider back without an error, and the
# first sign would otherwise be a GNU-only flag failing in a user's container.
RUN timeout --version | head -n1 | grep -q 'GNU coreutils' \
    || { echo "coreutils is not GNU: $(timeout --version | head -n1)" >&2; exit 1; }

# ── AWS CLI v2 ───────────────────────────────────────────────────────────────
RUN ARCH=$(uname -m) && \
    curl "https://awscli.amazonaws.com/awscli-exe-linux-${ARCH}.zip" -o "awscliv2.zip" && \
    unzip -q awscliv2.zip && \
    ./aws/install && \
    rm -rf awscliv2.zip aws

# ── Non-root user with passwordless sudo ─────────────────────────────────────
RUN useradd -m -s /bin/bash -u 1000 claude \
    && echo "claude ALL=(ALL) NOPASSWD:ALL" > /etc/sudoers.d/claude \
    && chmod 0440 /etc/sudoers.d/claude

# ── Mount points (created as root, owned by claude) ──────────────────────────
RUN mkdir -p /workspace && chown claude:claude /workspace

# ── Rust (installed as claude user) ──────────────────────────────────────────
USER claude
WORKDIR /home/claude

RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
ENV PATH="/home/claude/.cargo/bin:${PATH}"

# Install uv and ruff for claude user
RUN curl -LsSf https://astral.sh/uv/install.sh | sh \
    && curl -LsSf https://astral.sh/ruff/install.sh | sh
ENV PATH="/home/claude/.local/bin:/home/claude/.cargo/bin:${PATH}"

# ── Claude Code ──────────────────────────────────────────────────────────────
RUN curl -fsSL https://claude.ai/install.sh | bash
ENV PATH="/home/claude/.claude/bin:${PATH}"

RUN mkdir -p /home/claude/.claude /home/claude/.ssh

WORKDIR /workspace

# ── Switch back to root for entrypoint (handles UID/GID remapping) ─────────
USER root

# ── OSC 52 clipboard support ─────────────────────────────────────────────
# Provides xclip/xsel/pbcopy shims that emit OSC 52 escape sequences,
# allowing programs inside the container to copy to the host clipboard.
COPY osc52-clipboard /usr/local/bin/osc52-clipboard
RUN chmod +x /usr/local/bin/osc52-clipboard \
    && ln -sf /usr/local/bin/osc52-clipboard /usr/local/bin/xclip \
    && ln -sf /usr/local/bin/osc52-clipboard /usr/local/bin/xsel \
    && ln -sf /usr/local/bin/osc52-clipboard /usr/local/bin/pbcopy

# ── Audio capture shim (voice mode) ────────────────────────────────────────
# Provides fake rec/arecord that read PCM from a FIFO instead of a real mic,
# allowing Claude Code voice mode to work inside the container.
COPY audio-shim /usr/local/bin/audio-shim
RUN chmod +x /usr/local/bin/audio-shim \
    && ln -sf /usr/local/bin/audio-shim /usr/local/bin/rec \
    && ln -sf /usr/local/bin/audio-shim /usr/local/bin/arecord

# ── URL relay shim (host browser) ───────────────────────────────────────────
# Container-side stand-in for a browser. Emits an OSC 7777 escape sequence that
# Triple-C's terminal front-end intercepts and turns into a host-browser open.
# Installed under every name a CLI conventionally consults, plus $BROWSER.
#
# What Ubuntu's base actually ships (verified on 24.04, not assumed):
#   sensible-browser  PRESENT  (/usr/bin/sensible-browser, from sensible-utils)
#   xdg-open          absent   (xdg-utils is not installed)
#   www-browser       absent   (no update-alternatives entry)
#   x-www-browser     absent   (no update-alternatives entry)
#   gnome-open / gvfs-open / kde-open / open   absent
#
# So the three names that need real handling, not just a symlink:
#   * sensible-browser is a dpkg-owned file. A /usr/local/bin symlink would
#     only shadow it for PATH lookups, leaving absolute-path callers on the
#     stock script — so it is dpkg-diverted and replaced. (The stock script
#     does defer to $BROWSER, but only when $BROWSER is set; diverting makes
#     the behaviour unconditional and survives package upgrades.)
#   * www-browser / x-www-browser are update-alternatives names, so they are
#     registered as alternatives rather than hand-symlinked. This matters:
#     sensible-browser probes /usr/bin/x-www-browser by absolute path, which
#     only exists if something registered the alternative. `--set` pins them
#     to manual mode so a later `apt install firefox` cannot steal them and
#     point the container at a browser it has no display to run.
#   * xdg-open is diverted pre-emptively so that if someone later installs
#     xdg-utils inside the container, dpkg unpacks to xdg-open.distrib and
#     our relay keeps /usr/bin/xdg-open.
COPY triple-c-open /usr/local/bin/triple-c-open
RUN chmod +x /usr/local/bin/triple-c-open \
    && for name in xdg-open sensible-browser gnome-open gvfs-open kde-open open; do \
           ln -sf /usr/local/bin/triple-c-open "/usr/local/bin/$name"; \
       done \
    && dpkg-divert --local --rename --divert /usr/bin/sensible-browser.distrib \
           --add /usr/bin/sensible-browser \
    && ln -sf /usr/local/bin/triple-c-open /usr/bin/sensible-browser \
    && dpkg-divert --local --rename --divert /usr/bin/xdg-open.distrib \
           --add /usr/bin/xdg-open \
    && ln -sf /usr/local/bin/triple-c-open /usr/bin/xdg-open \
    && update-alternatives --install /usr/bin/x-www-browser x-www-browser \
           /usr/local/bin/triple-c-open 200 \
    && update-alternatives --set x-www-browser /usr/local/bin/triple-c-open \
    && update-alternatives --install /usr/bin/www-browser www-browser \
           /usr/local/bin/triple-c-open 200 \
    && update-alternatives --set www-browser /usr/local/bin/triple-c-open

# $BROWSER must be an image-level ENV, not just an entrypoint export: terminal
# sessions are separate `docker exec`s, which inherit the container's config
# env and see nothing the entrypoint exported into its own process. The
# entrypoint additionally forwards it into the cron environment file.
ENV BROWSER=/usr/local/bin/triple-c-open

COPY triple-c-sso-refresh /usr/local/bin/triple-c-sso-refresh
RUN chmod +x /usr/local/bin/triple-c-sso-refresh

COPY mission-control /opt/mission-control

# Skills that ship with a Triple-C feature rather than with Mission Control.
# entrypoint.sh installs them into ~/.claude/skills/ when the feature that owns
# them is enabled, and removes them when it is not — a skill telling an agent to
# build a tunnel in a container that no longer has CAP_NET_ADMIN is worse than
# no skill at all. Staged in /opt because ~/.claude is a volume mount: an image
# copy underneath it would be masked from the project's first start onward.
COPY skills /opt/triple-c-skills
# `find`, not a `*/*.sh` glob: the glob fails the build the day a skill ships
# without a script, which is a legitimate thing for a skill to do.
RUN find /opt/triple-c-skills -name '*.sh' -exec chmod +x {} +

# The entrypoint's shared functions (CA install, SSH merge, git credential
# helper, clone), sourced by it and by triple-c-apply-connect. Root-owned and
# not writable by the user: both run as root.
COPY entrypoint-lib.sh /usr/local/lib/triple-c/entrypoint-lib.sh
RUN chmod 755 /usr/local/lib/triple-c && chmod 644 /usr/local/lib/triple-c/entrypoint-lib.sh
COPY entrypoint.sh /usr/local/bin/entrypoint.sh
RUN chmod +x /usr/local/bin/entrypoint.sh
COPY triple-c-scheduler /usr/local/bin/triple-c-scheduler
RUN chmod +x /usr/local/bin/triple-c-scheduler
# Lives in /usr/local/bin rather than under /home/claude on purpose: the home
# directory is the mount point of the project's home volume, so an image copy
# of it is masked after the project's first start and can never be updated
# again. /usr/local/bin rides the snapshot and is replaced on migration, which
# is what lets a fix to this script reach an existing project at all.
COPY triple-c-playwright-heal /usr/local/bin/triple-c-playwright-heal
RUN chmod +x /usr/local/bin/triple-c-playwright-heal
COPY triple-c-task-runner /usr/local/bin/triple-c-task-runner
RUN chmod +x /usr/local/bin/triple-c-task-runner
# AWS workspaces only (entrypoint.sh, TRIPLEC_HOST=aws): the WIP push run on
# stop, the idle auto-stop / lifetime-cap watcher, the start-up status
# (clone + setup script) the app polls and the copy-at-connect apply the app
# runs (as root) after each connect. Inert in a Docker container.
COPY triple-c-wip-push /usr/local/bin/triple-c-wip-push
COPY triple-c-idle-watch /usr/local/bin/triple-c-idle-watch
COPY triple-c-workspace-status /usr/local/bin/triple-c-workspace-status
COPY triple-c-apply-connect /usr/local/bin/triple-c-apply-connect
RUN chmod 755 /usr/local/bin/triple-c-wip-push /usr/local/bin/triple-c-idle-watch \
    /usr/local/bin/triple-c-workspace-status /usr/local/bin/triple-c-apply-connect
# The tmux config every persistent AWS terminal runs with (`tmux -f`). Outside
# /home/claude, which is seed-only, so an image update reaches it; the app
# probes for it and runs terminals the old way without it.
COPY triple-c-tmux.conf /etc/triple-c/tmux.conf
RUN chmod 755 /etc/triple-c && chmod 644 /etc/triple-c/tmux.conf
# Root-owned in /usr/local/bin: entrypoint.sh starts it as root (only when a
# token is configured), and it rides the snapshot and migration like the other
# shims here.
COPY --from=agent-build /out/triple-c-agent /usr/local/bin/triple-c-agent

ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
