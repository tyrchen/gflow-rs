# Linux verification image for gf: the Rust toolchain (from rust-toolchain.toml), Chromium and
# ffmpeg, run as an unprivileged user so Chrome keeps its sandbox. Used by `make test-linux`.
FROM debian:trixie-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates curl build-essential pkg-config cmake clang git \
        chromium chromium-sandbox ffmpeg fonts-dejavu-core \
    && rm -rf /var/lib/apt/lists/*

RUN useradd --create-home --shell /bin/bash gf
USER gf
ENV PATH=/home/gf/.cargo/bin:$PATH \
    CARGO_TARGET_DIR=/home/gf/target
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --profile minimal --default-toolchain none \
    && mkdir -p /home/gf/target /home/gf/.cargo/registry /home/gf/work
WORKDIR /src
