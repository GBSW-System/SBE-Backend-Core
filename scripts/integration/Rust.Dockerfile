FROM rust:1.100-slim-trixie AS build
RUN apt-get update && apt-get install -y --no-install-recommends protobuf-compiler libprotobuf-dev \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /code/backend-rust
COPY backend-rust/ ./
COPY contract/proto/ ../contract/proto/
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/code/backend-rust/target,sharing=locked \
    touch build.rs src/main.rs \
    && CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo build -j 4 --locked \
    && cp target/debug/sbe-backend /sbe-backend

FROM debian:trixie-slim
COPY --from=build /sbe-backend /usr/local/bin/
USER 10001
CMD ["sbe-backend"]
