use std::env;

fn main() {
    println!("cargo:rerun-if-env-changed=PORCULA_DEV_REVISION");

    let base = env::var("CARGO_PKG_VERSION").expect("Cargo package version is required");
    let revision = env::var("PORCULA_DEV_REVISION").unwrap_or_default();
    let version = if revision.is_empty() {
        base
    } else {
        assert!(
            !base.contains(['-', '+']),
            "dev builds require a base version without prerelease or build metadata"
        );
        assert!(
            revision.len() <= 64
                && revision
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'),
            "PORCULA_DEV_REVISION must contain only ASCII letters, digits or hyphens"
        );
        format!("{base}-dev.g{revision}")
    };
    println!("cargo:rustc-env=PORCULA_VERSION={version}");
}
