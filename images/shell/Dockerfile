# syntax=docker/dockerfile:1
# Bashkit as the shell of a container that holds nothing else.
#
#   docker build -f images/shell/Dockerfile -t bashkit-shell .
#   docker build -f images/shell/Dockerfile -t bashkit-shell:wasi --target wasi --platform wasi/wasm .
#
# README.md next to this file has the design and the numbers.

FROM --platform=$BUILDPLATFORM rust:1.100-alpine AS source
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY . .
# What the images hold besides the shell: a place for temporary files and a home
# for user 1000, which is who `id` says the shell is.
RUN mkdir -p /root-fs/bin /root-fs/tmp /root-fs/home/user \
 && chmod 1777 /root-fs/tmp && chown 1000:1000 /root-fs/home/user \
 && ln -s sh /root-fs/bin/bash

# musl because the program must bring its libc along, and glibc cannot be linked
# statically without losing name lookup. No BUILDPLATFORM: each platform builds
# for itself.
FROM rust:1.100-alpine AS native
RUN apk add --no-cache musl-dev
WORKDIR /src
ARG FEATURES=interactive,jq
# aws-lc needs more than cc.
RUN case ",$FEATURES," in *,http,*) apk add --no-cache cmake make perl g++ linux-headers ;; esac
COPY . .
RUN cargo build --locked -p bashkit-sh --profile image --no-default-features --features "$FEATURES" \
 && cp target/image/sh /sh

FROM source AS wasm
RUN rustup target add wasm32-wasip1 \
 && cargo build --locked -p bashkit-sh --profile image --target wasm32-wasip1 \
      --no-default-features --features jq \
 && cp target/wasm32-wasip1/image/sh.wasm /sh.wasm

# The same image without Linux code in it, for a runtime that runs WebAssembly:
# the one in runtimes/ for Docker, or containerd with a wasmtime shim.
FROM scratch AS wasi
COPY --from=source /root-fs/ /
COPY --from=wasm --chmod=755 /sh.wasm /bin/sh
ENV PATH=/bin HOME=/home/user
USER 1000:1000
WORKDIR /home/user
CMD ["/bin/sh"]

FROM scratch AS shell
COPY --from=source /root-fs/ /
COPY --from=native /sh /bin/sh
ENV PATH=/bin HOME=/home/user
USER 1000:1000
WORKDIR /home/user
CMD ["/bin/sh"]
