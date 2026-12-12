FROM debian:bookworm-slim@sha256:311f7a192fd9a92b165a86b32fa3aae9005b11849bfb1db2d4fd784559ee464f
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl jq postgresql-client \
    && rm -rf /var/lib/apt/lists/*
COPY infra/print-fence.sh infra/fence-job-entrypoint.sh /app/
USER 65532:65532
ENTRYPOINT ["/bin/bash", "/app/fence-job-entrypoint.sh"]
