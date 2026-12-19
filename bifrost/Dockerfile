FROM rust:1.96-alpine AS builder
RUN apk add --no-cache musl-dev
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src/ src/
RUN cargo build --locked --release --jobs 2

FROM alpine:3.23
COPY --from=builder /build/target/release/bifrost /usr/local/bin/bifrost
ENTRYPOINT ["/usr/local/bin/bifrost"]
CMD ["--home-assistant"]
