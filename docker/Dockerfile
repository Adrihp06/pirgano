# syntax=docker/dockerfile:1
FROM rust:1-slim-bookworm AS builder
WORKDIR /src
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config && rm -rf /var/lib/apt/lists/*
COPY . .
ARG FEATURES=""
RUN if [ -n "$FEATURES" ]; then \
      cargo build --release --bin krill --features "$FEATURES"; \
    else \
      cargo build --release --bin krill; \
    fi

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=builder /src/target/release/krill /usr/local/bin/krill
EXPOSE 8080
ENV KRILL_CACHE_DIR=/tmp/krill-cache
ENTRYPOINT ["/usr/local/bin/krill"]
CMD ["serve", "--bind", "0.0.0.0:8080"]
