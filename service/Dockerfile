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
# Generate from the same locked workspace and toolchain as the served WASM.
WORKDIR /src
COPY scripts/release-licenses.toml scripts/
COPY scripts/release-notices/trunk-LICENSE-MIT scripts/release-notices/
COPY infra/studio-notices.py infra/
RUN rustup component add rust-docs \
    && bash scripts/ci-tool.sh cargo-about /usr/local/bin \
    && python3 infra/studio-notices.py /out/studio/THIRD-PARTY-NOTICES \
    && cd /out/studio \
    && find THIRD-PARTY-NOTICES -type f -exec sha256sum {} + > /tmp/web-notices.sha256

# Export the actual Trunk output to the Azure pack step, not the toolchain.
FROM scratch AS studio-export
COPY --from=web /out/studio/ /

FROM web AS packaged
COPY .azure-studio/enterprise-auth/ /out/studio/enterprise-auth/
COPY .azure-studio/THIRD-PARTY-NOTICES/msal.json /out/studio/THIRD-PARTY-NOTICES/msal.json
# Pin the complete module, redirect, upstream distribution and MIT license set.
RUN cd /out/studio && test -s THIRD-PARTY-NOTICES/msal.json \
    && sha256sum --strict --quiet -c /tmp/web-notices.sha256 \
    && chmod -R a+rX enterprise-auth THIRD-PARTY-NOTICES \
    && test "$(find enterprise-auth -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum | sha256sum)" \
        = '32602f379fb0f417e5508781c9edffbeb81f6eb2ca79aa00f2e22a6268efe5fe  -'

FROM debian:bookworm-slim@sha256:311f7a192fd9a92b165a86b32fa3aae9005b11849bfb1db2d4fd784559ee464f
WORKDIR /app
COPY --from=source /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=service /out/vellum-service /usr/local/bin/vellum-service
COPY --from=packaged /out/studio /app/studio
COPY LICENSE /app/LICENSE
COPY --chmod=0755 infra/service-entrypoint.sh /usr/local/bin/vellum-entrypoint
USER 65532:65532
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/vellum-entrypoint"]
