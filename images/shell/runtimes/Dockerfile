# syntax=docker/dockerfile:1
# Runtimes that let `docker run` start the shell without a Linux process.
# Each target is what goes into /usr/local on the machine with Docker:
#
#   docker build -f images/shell/runtimes/Dockerfile --target wasi -o /usr/local images/shell
#   docker build -f images/shell/runtimes/Dockerfile --target vm -o /usr/local images/shell
#
# ../README.md says how Docker finds them.

FROM rust:1.100-alpine AS source
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY runtimes .

FROM source AS wasi-runtime
RUN cargo build --release --locked --no-default-features --features wasi

FROM scratch AS wasi
COPY --from=wasi-runtime /src/target/release/wasi-runtime /bin/

FROM source AS vm-runtime
RUN cargo build --release --locked --no-default-features --features vm

# The kernel: Unikraft, its loader for Linux programs, and hostio from here.
FROM debian:stable-slim AS kernel
RUN apt-get update && apt-get install -y --no-install-recommends \
      bison ca-certificates flex g++ gawk gcc git libc6-dev libncurses-dev make python3
WORKDIR /src
RUN fetch() { git init -q "$1" && git -C "$1" fetch -q --depth 1 "https://github.com/unikraft/$2" "$3" \
      && git -C "$1" checkout -q FETCH_HEAD; } \
 && fetch unikraft unikraft e5997419a9663a9595edf4aa57d721f37308fc8c \
 && fetch loader app-elfloader 0cd7a2b2c4d5ece85647c0c9903b50426e849420 \
 && fetch libelf lib-libelf c03d4ceb22a2b9e9799238f9c277a14284d313ad
COPY unikernel .
RUN git -C unikraft apply /src/patches/*.patch \
 && set -- -C unikraft A=/src/loader L=/src/libelf:/src/hostio O=/src/build \
 && UK_DEFCONFIG=/src/kernel.config make "$@" defconfig \
 && make "$@" -j "$(nproc)" \
 && cp build/bashkit_qemu-x86_64 /kernel

# QEMU with everything that it loads, since the container has none of it.
FROM alpine:3 AS qemu
RUN apk add --no-cache qemu-system-x86_64 \
 && mkdir -p /machine/lib /machine/firmware \
 && cp /usr/bin/qemu-system-x86_64 /machine/qemu \
 && ldd /machine/qemu | awk '{print $(NF-1)}' | sort -u | xargs -I{} cp -L {} /machine/lib/ \
 && cd /usr/share/qemu \
 && cp bios-256k.bin kvmvapic.bin linuxboot_dma.bin multiboot_dma.bin /machine/firmware/
COPY --from=kernel /kernel /machine/kernel

FROM scratch AS vm
COPY --from=vm-runtime /src/target/release/vm-runtime /bin/
COPY --from=qemu /machine /lib/vm-runtime
