# syntax=docker/dockerfile:1
# The Ktrlr Cloud server image: one static ktrlr-cloud with its web app embedded, on scratch.
# Build from the repo root: `mise run cloud-image`, or
#   docker build -f deploy/cloud/Dockerfile -t ktrlr-cloud .
# docs/cloud-deploy.md covers running it.

ARG RUST_VERSION=1.95.0
ARG BUN_VERSION=1.4.4

# Debian, not Alpine: @solidjs/compiler ships no musl binary. This stage only makes static files.
FROM oven/bun:${BUN_VERSION}-slim AS web
WORKDIR /src
COPY . .
RUN bun site/sync.mts \
 && cd web/cloud \
 && bun install --frozen-lockfile \
 && bun run build

FROM rust:${RUST_VERSION}-alpine AS server
# Builds share a machine with other work (AGENTS.md, "Builds share one machine").
ARG CARGO_BUILD_JOBS=6
ENV CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS} CARGO_INCREMENTAL=0
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY . .
COPY --from=web /src/web/cloud/dist web/cloud/dist
# On Alpine the host target is musl, which links statically by default; the scratch stage proves it by running.
RUN --mount=type=cache,id=ktrlr-cloud-cargo,target=/usr/local/cargo/registry \
    --mount=type=cache,id=ktrlr-cloud-target,target=/src/target \
    nice -n 10 cargo build --release --locked -p ktrlr-cloud-server \
 && cp target/release/ktrlr-cloud /ktrlr-cloud
# scratch has no shell, so its folders, user and starting config are made here and copied in whole.
RUN mkdir -p /rootfs/etc /rootfs/tmp /rootfs/data /rootfs/usr/share/doc/ktrlr-cloud \
 && chmod 1777 /rootfs/tmp \
 && echo 'ktrlr-cloud:x:65532:65532::/data:/sbin/nologin' > /rootfs/etc/passwd \
 && echo 'ktrlr-cloud:x:65532:' > /rootfs/etc/group \
 && printf '{\n  "listen": "0.0.0.0:8080"\n}\n' > /rootfs/data/cloud.json \
 && chown -R 65532:65532 /rootfs/data \
 && cp LICENSE deploy/cloud/THIRD-PARTY-NOTICES /rootfs/usr/share/doc/ktrlr-cloud/

FROM scratch
ARG VERSION=dev
LABEL org.opencontainers.image.title="ktrlr-cloud" \
      org.opencontainers.image.description="Ktrlr Cloud: share ktrlr Drive documents on the web" \
      org.opencontainers.image.source="https://github.com/hay-kot/ktrlr" \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.opencontainers.image.version="${VERSION}"
COPY --from=server /rootfs/ /
COPY --from=server /ktrlr-cloud /usr/bin/ktrlr-cloud
USER 65532:65532
ENV KTRLR_CLOUD_DATA=/data
# A new named volume starts as a copy of /data, so it gets the cloud.json above that listens on every interface.
# A bind mount starts empty: put a cloud.json with "listen": "0.0.0.0:8080" in it first.
VOLUME /data
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=10s --start-period=5s --retries=3 CMD ["/usr/bin/ktrlr-cloud", "healthcheck"]
ENTRYPOINT ["/usr/bin/ktrlr-cloud"]
CMD ["serve"]
