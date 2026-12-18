FROM rust:1-slim AS builder

WORKDIR /build

COPY Cargo.toml Cargo.lock ./
COPY build.rs ./
COPY src ./src
COPY static ./static

ARG PORCULA_DEV_REVISION=""
ENV CARGO_BUILD_JOBS=2 \
    CARGO_PROFILE_RELEASE_LTO=thin \
    CARGO_PROFILE_RELEASE_CODEGEN_UNITS=4

RUN PORCULA_DEV_REVISION="$PORCULA_DEV_REVISION" cargo build --release --locked \
    && version="$(./target/release/porcula --version)" \
    && printf '# Versions\n\nApplication: %s\n' "$version" > /build/VERSIONS.md

FROM debian:trixie-slim AS runtime

RUN useradd --system --uid 10001 --create-home porcula \
    && mkdir /books /index \
    && chown porcula:porcula /index

COPY --from=builder /build/target/release/porcula /usr/local/bin/porcula
COPY --from=builder /build/VERSIONS.md /VERSIONS.md

USER porcula
EXPOSE 8083
ENTRYPOINT ["/usr/local/bin/porcula"]
CMD ["--index-dir", "/index", "--books-dir", "/books", "server", "--listen", "0.0.0.0:8083"]
