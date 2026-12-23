# Builds the connector as one static file. Run this in web/:
#
#   docker build -f connector/Dockerfile --output connector/dist .
#
# It is built natively, because the TLS library needs a C compiler for the
# target. So this makes a program for x86_64, on x86_64, and nothing else yet.

FROM rust:1.98.1-alpine3.23 AS build
# How many crates are compiled at once. Each one can take a lot of memory.
ARG BUILD_JOBS=4
RUN [ "$(uname -m)" = x86_64 ]
WORKDIR /src/connector
COPY mux/Cargo.toml ../mux/
COPY mux/src ../mux/src
# Only the tests use the service, but cargo reads its manifest all the same.
COPY server/Cargo.toml ../server/
COPY connector/Cargo.toml connector/Cargo.lock ./
COPY connector/src ./src
RUN cargo build --release --locked --jobs "$BUILD_JOBS"
# It runs, and it is static: it names no interpreter and no library.
RUN target/release/triple-c-connector --version \
    && ! readelf -lW target/release/triple-c-connector | grep INTERP \
    && ! readelf -dW target/release/triple-c-connector | grep NEEDED

FROM scratch
COPY --from=build /src/connector/target/release/triple-c-connector /
