FROM rust:1-slim AS builder

WORKDIR /build

ARG PORCULA_BUILD_JOBS=2
ARG PORCULA_RELEASE_LTO=thin
ARG PORCULA_RELEASE_CODEGEN_UNITS=4
ENV CARGO_BUILD_JOBS=${PORCULA_BUILD_JOBS} \
    CARGO_PROFILE_RELEASE_LTO=${PORCULA_RELEASE_LTO} \
    CARGO_PROFILE_RELEASE_CODEGEN_UNITS=${PORCULA_RELEASE_CODEGEN_UNITS}

COPY Cargo.toml Cargo.lock ./
COPY build.rs ./
# The placeholder uses no dependencies; retain Cargo's lint for the real build.
RUN cp Cargo.toml /tmp/porcula-Cargo.toml \
    && printf '\n[lints.cargo]\nunused_dependencies = "allow"\n' >> Cargo.toml \
    && mkdir src \
    && printf 'fn main() {}\n' > src/main.rs \
    && cargo build --release --locked \
    && mv /tmp/porcula-Cargo.toml Cargo.toml \
    && rm src/main.rs

COPY src ./src
COPY static ./static

ARG PORCULA_DEV_REVISION=""
# Do not reuse the placeholder binary, even if copied source timestamps are older.
RUN touch src/main.rs \
    && PORCULA_DEV_REVISION="$PORCULA_DEV_REVISION" cargo build --release --locked \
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
