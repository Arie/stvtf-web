# Built with the directory holding both repositories as context (stvtf-web depends on ../stvtf):
#   docker build -f stvtf-web/Dockerfile .
FROM rust:1-trixie AS build
WORKDIR /src
COPY stvtf ./stvtf
COPY stvtf-web ./stvtf-web
WORKDIR /src/stvtf-web
# The crates and target directory are cache mounts, so a deploy recompiles only what changed;
# the binary is copied out because the cache is not part of the image.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/stvtf-web/target \
    cargo build --release --locked && cp target/release/stvtf-web /usr/local/bin/

FROM debian:trixie-slim
# An id no host account has: files in the volumes are nobody's on the host.
RUN groupadd --system --gid 52100 stvtf && \
    useradd --system --uid 52100 --gid 52100 --home /data stvtf && \
    mkdir -p /data && chown stvtf /data
# The relays run as a user of their own. /relay is theirs to write,
# in stv.tf's group so it reaches their socket there.
RUN groupadd --system --gid 52101 stvtf-relay && \
    useradd --system --uid 52101 --gid 52101 --home /relay stvtf-relay && \
    mkdir -p /relay && chown stvtf-relay:stvtf /relay && chmod 2750 /relay
COPY --from=build /usr/local/bin/stvtf-web /usr/local/bin/stvtf-web
COPY stvtf-web/backpack /usr/share/stvtf/backpack
USER stvtf
WORKDIR /data
EXPOSE 8080
# The token key comes from the environment (STVTF_TOKEN_KEY); the map cache lives in /data.
# Its relay process stands by while another serves the socket: bin/relay-swap starts it beside
# the one running.
LABEL tf.stv.relays-stand-by="1"
ENTRYPOINT ["stvtf-web", "--listen", "0.0.0.0:8080", "--cache", "/data/cache", "--backpack", "/usr/share/stvtf/backpack"]
CMD ["--public"]
