FROM rust:1-slim AS builder

WORKDIR /build

COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY static ./static

ENV CARGO_BUILD_JOBS=2 \
    CARGO_PROFILE_RELEASE_LTO=thin \
    CARGO_PROFILE_RELEASE_CODEGEN_UNITS=4

RUN cargo build --release --locked

FROM debian:trixie-slim AS runtime

RUN useradd --system --uid 10001 --create-home porcula \
    && mkdir /books /index \
    && chown porcula:porcula /index

COPY --from=builder /build/target/release/porcula /usr/local/bin/porcula

USER porcula
EXPOSE 8083
ENTRYPOINT ["/usr/local/bin/porcula"]
CMD ["--index-dir", "/index", "--books-dir", "/books", "server", "--listen", "0.0.0.0:8083"]
