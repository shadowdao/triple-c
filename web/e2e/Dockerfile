# Where the tests in tests/terminals.rs run: they change the home and
# /workspace of their user. It has what they use of the workspace image, whose
# pull would take a runner minutes. disposable.sh builds it, and puts the two
# files of container/ beside this one.
FROM ubuntu:26.04

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates git openssl procps python3 tmux \
    && rm -rf /var/lib/apt/lists/*

COPY triple-c-tmux.conf /etc/triple-c/tmux.conf
COPY entrypoint-lib.sh /usr/local/lib/triple-c/entrypoint-lib.sh

RUN useradd --create-home --shell /bin/bash claude \
    && install -d -o claude /workspace
USER claude
WORKDIR /tmp
ENV TCW_DISPOSABLE=1
