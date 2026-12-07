//! A `RUSTC_WRAPPER` that makes a Rust App's build independent of the
//! machine it is built on (#2431).
//!
//! Cargo names each crate with a `-C metadata` hash, and rustc derives the
//! crate's identity, its symbol names and the order it emits generic code in
//! from that hash. For a crate built for another target (here
//! `wasm32-wasip2`), cargo leaves the host out of the hash, but it mixes in
//! the hashes of the crate's build script and proc-macro dependencies, and
//! those are built for the host and include its triple. So `serde`,
//! `wit-bindgen`, `pollis-app` and the App itself get different hashes on
//! macOS and Linux, rustc lays out the same code in a different order, and
//! the same source and lockfile gave a different App hash on each.
//!
//! `pollis app build` runs cargo with this binary as `RUSTC_WRAPPER`. For
//! every crate compiled for the target, it replaces cargo's `-C metadata`
//! with a hash of what identifies that crate without the host: its package
//! name and version, crate name and types, target and enabled features.
//! Host builds (build scripts, proc macros) and cargo's own queries
//! (`rustc -vV`, `--print`) pass through unchanged.

use std::path::Path;
use std::process::{Command, ExitCode};

use sha2::{Digest, Sha256};

/// Cargo invokes a wrapper as `<wrapper> <path to rustc> <rustc args…>`.
pub fn is_rustc_invocation(args: &[String]) -> bool {
    args.first()
        .and_then(|first| Path::new(first).file_stem())
        .is_some_and(|stem| stem == "rustc")
}

/// The value of a rustc option given as `--name value` or `--name=value`.
fn values<'a>(args: &'a [String], name: &str) -> Vec<&'a str> {
    let joined = format!("{name}=");
    let mut out = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == name {
            if let Some(value) = iter.next() {
                out.push(value.as_str());
            }
        } else if let Some(value) = arg.strip_prefix(&joined) {
            out.push(value);
        }
    }
    out
}

/// The host-independent `-C metadata` for a crate compiled for a target.
fn metadata(args: &[String], package: &str, version: &str) -> String {
    let mut features: Vec<&str> = values(args, "--cfg")
        .into_iter()
        .filter(|cfg| cfg.starts_with("feature="))
        .collect();
    features.sort_unstable();
    let mut crate_types = values(args, "--crate-type");
    crate_types.sort_unstable();
    let mut hasher = Sha256::new();
    let fields = [
        "pollis-app-dev rustc metadata v1".to_string(),
        package.to_string(),
        version.to_string(),
        values(args, "--crate-name").join(","),
        crate_types.join(","),
        values(args, "--target").join(","),
        values(args, "--edition").join(","),
        features.join(","),
    ];
    for field in fields {
        hasher.update((field.len() as u64).to_le_bytes());
        hasher.update(field.as_bytes());
    }
    let digest = hasher.finalize();
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// `args` with cargo's `-C metadata` replaced, when the crate is compiled for
/// a target and cargo gave it one; unchanged otherwise.
pub fn rewrite(args: &[String], package: Option<&str>, version: Option<&str>) -> Vec<String> {
    let for_target = !values(args, "--target").is_empty();
    let (Some(package), Some(version), true) = (package, version, for_target) else {
        return args.to_vec();
    };
    let ours = format!("metadata={}", metadata(args, package, version));
    let mut out = Vec::with_capacity(args.len());
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "-C" {
            match iter.next() {
                Some(next) if next.starts_with("metadata=") => {
                    out.push(arg.clone());
                    out.push(ours.clone());
                }
                Some(next) => {
                    out.push(arg.clone());
                    out.push(next.clone());
                }
                None => out.push(arg.clone()),
            }
        } else if arg.starts_with("-Cmetadata=") {
            out.push(format!("-C{ours}"));
        } else {
            out.push(arg.clone());
        }
    }
    out
}

/// Run rustc (`args[0]`) with the rest of `args`, rewritten.
pub fn main(args: &[String]) -> ExitCode {
    let (rustc, rest) = args
        .split_first()
        .expect("is_rustc_invocation checked args[0]");
    let package = std::env::var("CARGO_PKG_NAME").ok();
    let version = std::env::var("CARGO_PKG_VERSION").ok();
    let rest = rewrite(rest, package.as_deref(), version.as_deref());
    match Command::new(rustc).args(&rest).status() {
        Ok(status) => match status.code() {
            Some(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
            None => ExitCode::FAILURE,
        },
        Err(e) => {
            eprintln!("pollis-app-dev: running {rustc}: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split(' ').map(String::from).collect()
    }

    const TARGET: &str = "--crate-name serde --edition=2021 src/lib.rs --crate-type lib \
        -C opt-level=s --cfg feature=\"std\" --cfg feature=\"derive\" \
        -C metadata=1683674681ba1c14 -C extra-filename=-aaaa --target wasm32-wasip2";

    #[test]
    fn detects_cargo_invocations() {
        assert!(is_rustc_invocation(&args(
            "/home/u/.rustup/toolchains/1.96.0/bin/rustc -vV"
        )));
        assert!(is_rustc_invocation(&args("rustc -")));
        assert!(!is_rustc_invocation(&args("hash app.wasm pollis-app.json")));
        assert!(!is_rustc_invocation(&[]));
    }

    #[test]
    fn replaces_cargos_metadata_for_target_crates() {
        let out = rewrite(&args(TARGET), Some("serde"), Some("1.0.228"));
        let metadata: Vec<&String> = out.iter().filter(|a| a.starts_with("metadata=")).collect();
        assert_eq!(metadata.len(), 1);
        assert_ne!(metadata[0], "metadata=1683674681ba1c14");
        // Everything else is untouched.
        assert_eq!(out.len(), args(TARGET).len());
        assert!(out.contains(&"extra-filename=-aaaa".to_string()));
    }

    #[test]
    fn the_metadata_ignores_cargos_host_dependent_hash() {
        let linux = rewrite(&args(TARGET), Some("serde"), Some("1.0.228"));
        let macos = rewrite(
            &args(&TARGET.replace("1683674681ba1c14", "5bbf3832090d92e9")),
            Some("serde"),
            Some("1.0.228"),
        );
        assert_eq!(linux, macos);
    }

    /// The `metadata=` value the wrapper gives `line` for serde `version`.
    fn ours(line: &str, version: &str) -> String {
        rewrite(&args(line), Some("serde"), Some(version))
            .into_iter()
            .find(|a| a.starts_with("metadata="))
            .expect("a metadata argument")
    }

    #[test]
    fn feature_order_does_not_matter_but_features_do() {
        let swapped = TARGET
            .replace("feature=\"std\"", "feature=\"x\"")
            .replace("feature=\"derive\"", "feature=\"std\"")
            .replace("feature=\"x\"", "feature=\"derive\"");
        assert_eq!(ours(TARGET, "1.0.228"), ours(&swapped, "1.0.228"));
        let fewer = TARGET.replace(" --cfg feature=\"derive\"", "");
        assert_ne!(ours(TARGET, "1.0.228"), ours(&fewer, "1.0.228"));
    }

    #[test]
    fn different_versions_get_different_metadata() {
        assert_ne!(ours(TARGET, "1.0.228"), ours(TARGET, "1.0.229"));
    }

    #[test]
    fn host_builds_and_queries_pass_through() {
        let host = TARGET.replace(" --target wasm32-wasip2", "");
        assert_eq!(
            rewrite(&args(&host), Some("serde"), Some("1.0.228")),
            args(&host)
        );
        let query = "- --crate-name ___ --print=file-names --target wasm32-wasip2";
        assert_eq!(rewrite(&args(query), None, None), args(query));
    }
}
