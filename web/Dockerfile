# The web service's image. Build it from this directory: docker build -t triple-c-web .
# The digests: a tag could be something else tomorrow, for whoever has its registry.

FROM rust:1.98.1-slim-trixie@sha256:4cd829461bd5c4d511c32e269da9cb8929223b666519d8004e35fc8d1d771ab7 AS build
# How many crates are compiled at once. Each one can take a lot of memory.
ARG BUILD_JOBS=4
# The service's own directory, next to the crate it shares with the connector.
WORKDIR /src/server
COPY mux/Cargo.toml ../mux/
COPY mux/src ../mux/src
COPY server/Cargo.toml server/Cargo.lock server/build.rs ./
COPY server/src ./src
COPY server/migrations ./migrations
COPY server/static ./static
# The slim image has the C compiler that the TLS library needs.
RUN cargo build --release --locked --jobs "$BUILD_JOBS"

FROM debian:trixie-20261218-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
# The certificates the sign-in provider's HTTPS is checked against.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/server/target/release/triple-c-web /usr/local/bin/triple-c-web
# A user by number, with no home and nothing it owns: the service writes no
# files, so the container can run read-only.
USER 10001:10001
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --start-interval=2s \
    CMD ["/usr/local/bin/triple-c-web", "--health"]
ENTRYPOINT ["/usr/local/bin/triple-c-web"]
