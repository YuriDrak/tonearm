# Tonearm home hub (tonearmd, hub only): a static binary in an empty image.
#
#   docker build -f packaging/docker/Dockerfile -t tonearmd .
#
# See docs/self-hosting.md for running it (host networking recommended).

FROM rust:1.93-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY . .
# Hub only: pure Rust, no audio libraries.
RUN cargo build --release --locked -p tonearmd --no-default-features \
 && strip target/release/tonearmd \
 && mkdir -p /out/data \
 && cp target/release/tonearmd /out/tonearmd

FROM scratch
COPY --from=build /out/tonearmd /tonearmd
# Named volumes take this owner on first use; for a bind mount, chown the
# host directory to 10001:10001.
COPY --from=build --chown=10001:10001 /out/data /data
ENV TONEARMD_DATA_DIR=/data
VOLUME /data
EXPOSE 47130/tcp
USER 10001:10001
ENTRYPOINT ["/tonearmd"]
