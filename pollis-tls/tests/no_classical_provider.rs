//! Guard (#2310): no workspace crate's `src/` builds a rustls config on the
//! classical-only ring provider, or on whatever the process default happens to
//! be. Every config names `pollis_tls`'s provider, so a new call site cannot
//! quietly drop the hybrid group.

use std::path::{Path, PathBuf};

/// The classical-only providers, and the builders that silently read the
/// process default instead of naming a provider.
const FORBIDDEN: &[&str] = &[
    "ring::default_provider()",
    "aws_lc_rs::default_provider()",
    "ClientConfig::builder()",
    "ServerConfig::builder()",
    "ClientConfig::builder_with_protocol_versions(",
    "ServerConfig::builder_with_protocol_versions(",
];

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn shipped_code_never_uses_the_classical_only_provider() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("workspace root");
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).expect("workspace manifest");
    let members: Vec<&str> = manifest
        .split("members = [")
        .nth(1)
        .and_then(|rest| rest.split(']').next())
        .expect("members list")
        .split(',')
        .map(|m| m.trim().trim_matches('"'))
        .filter(|m| !m.is_empty() && !m.starts_with('#'))
        .collect();
    assert!(members.contains(&"pollis-core"), "parsed members: {members:?}");

    let mut offenders = Vec::new();
    for member in members.iter().filter(|m| **m != "pollis-tls") {
        let mut files = Vec::new();
        rust_files(&root.join(member).join("src"), &mut files);
        for file in files {
            let src = std::fs::read_to_string(&file).unwrap_or_default();
            // ureq falls back to the classical-only provider unless handed a config.
            if src.contains("AgentBuilder::new()") && !src.contains("tls_config(") {
                offenders.push(format!("{}: ureq agent without tls_config", file.strip_prefix(root).unwrap_or(&file).display()));
            }
            for (n, line) in src.lines().enumerate() {
                if line.trim_start().starts_with("//") {
                    continue;
                }
                if FORBIDDEN.iter().any(|f| line.contains(f)) {
                    offenders.push(format!("{}:{}", file.strip_prefix(root).unwrap_or(&file).display(), n + 1));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "build rustls configs with pollis_tls::{{client,server}}_config_builder*() or provider_arc():\n  {}",
        offenders.join("\n  ")
    );
}
