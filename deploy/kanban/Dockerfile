# syntax=docker/dockerfile:1
# The shared kanban server: mage running `mage kanban serve`. Build from the repository root:
#   docker build -f deploy/kanban/Dockerfile -t mage-kanban .

# ---- build ---------------------------------------------------------------------------------
# Debian 12 on both stages, so the C libraries collected below match the runtime image.
FROM rust:1-bookworm AS build

# GPUI's headers (mage is one binary with its window, though the server never opens it), and
# libxml2 + xmlsec1 for SAML signature verification; clang is for bindgen.
RUN apt-get update \
 && apt-get install -y --no-install-recommends pkg-config cmake clang libclang-dev \
      libfontconfig-dev libfreetype-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev \
      libx11-xcb-dev libxcb1-dev \
      libxml2-dev libxmlsec1-dev libxmlsec1-openssl libssl-dev \
 && rm -rf /var/lib/apt/lists/*

WORKDIR /src
COPY . .
# Only what a server needs: hosted services (single sign-on, sync, Jira, agents) and the kanban.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked --bin mage --no-default-features --features cloud,kanban,kanban-saml \
 && cp target/release/mage /mage

# The runtime image has no package manager, so gather the shared libraries the binary loads into
# one directory to copy across. The C runtime itself is left out: distroless provides it.
RUN mkdir -p /runtime/libs /runtime/data \
 && ldd /mage | awk '$3 ~ /^\// { print $3 }' \
    | grep -Ev '/(libc|libm|libdl|libpthread|librt|libresolv|libgcc_s|libstdc\+\+)\.so' \
    | xargs -I{} cp -L {} /runtime/libs/ \
 && /mage --version

# ---- runtime -------------------------------------------------------------------------------
# Distroless: glibc, CA certificates and a non-root user; no shell, no package manager.
FROM gcr.io/distroless/cc-debian12:nonroot

COPY --from=build /runtime/libs/ /usr/local/lib/mage/
COPY --from=build /mage /usr/local/bin/mage
# An empty, writable data directory for the SQLite database and uploads (mount a volume here).
COPY --from=build --chown=nonroot:nonroot /runtime/data /data

ENV LD_LIBRARY_PATH=/usr/local/lib/mage \
    AUTOKAN_BIND=0.0.0.0:3000 \
    AUTOKAN_DATA_DIR=/data \
    MAGE_DATA_DIR=/data/mage \
    HOME=/data
EXPOSE 3000
VOLUME ["/data"]
USER nonroot
HEALTHCHECK --interval=30s --timeout=6s --start-period=20s CMD ["/usr/local/bin/mage", "kanban", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/mage", "kanban"]
CMD ["serve"]
