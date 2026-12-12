# Build from the repository root. Use linux/amd64 base manifest digests, not moving tags.
FROM rust:1.97.1-bookworm@sha256:408fe88047cef61a2087653b0c5255fa51c0f2d6d94ddedd7a2562a9b91a46f6 AS source
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/

FROM source AS service
COPY service/Cargo.toml service/Cargo.lock service/
COPY service/src/ service/src/
COPY service/migrations/ service/migrations/
RUN cargo build --locked --release --jobs 2 --manifest-path service/Cargo.toml --bin vellum-service \
    && install -D -m 0755 service/target/release/vellum-service /out/vellum-service

FROM source AS web
COPY scripts/ci-tool.sh scripts/ci-tool.sh
COPY LICENSE ./
COPY examples/ examples/
RUN rustup target add wasm32-unknown-unknown \
    && bash scripts/ci-tool.sh trunk /usr/local/bin
WORKDIR /src/crates/web
RUN CARGO_BUILD_JOBS=2 trunk build --release --locked --public-url ./ --dist /out/studio \
    && cp /src/LICENSE /out/studio/

FROM debian:bookworm-slim@sha256:311f7a192fd9a92b165a86b32fa3aae9005b11849bfb1db2d4fd784559ee464f
WORKDIR /app
COPY --from=source /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=service /out/vellum-service /usr/local/bin/vellum-service
COPY --from=web /out/studio /app/studio
COPY LICENSE /app/LICENSE
COPY --chmod=0755 infra/service-entrypoint.sh /usr/local/bin/vellum-entrypoint
USER 65532:65532
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/vellum-entrypoint"]
