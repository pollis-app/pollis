//! The vendored vectors are the reviewed ones, and the crates they test are
//! the ones that ship.

use sha2::{Digest, Sha256};

#[derive(serde::Deserialize)]
struct Manifest {
    files: Vec<Entry>,
}

#[derive(serde::Deserialize)]
struct Entry {
    file: String,
    sha256: String,
    licence: String,
}

/// Every vendored file matches `vectors/sources.json`, carries a licence, and
/// every file on disk is listed there.
#[test]
fn vendored_vectors_match_their_manifest() {
    let dir = pollis_pq_kat::vectors_dir();
    let manifest: Manifest = pollis_pq_kat::load("sources.json");
    let mut listed = Vec::new();
    for e in &manifest.files {
        let bytes = std::fs::read(dir.join(&e.file)).unwrap_or_else(|err| panic!("{}: {err}", e.file));
        assert_eq!(
            hex::encode(Sha256::digest(&bytes)),
            e.sha256,
            "{} differs from sources.json (rerun vectors/refresh.mjs)",
            e.file
        );
        assert!(["NIST-PD", "Apache-2.0", "BSD-3-Clause"].contains(&e.licence.as_str()), "{}: licence {}", e.file, e.licence);
        listed.push(e.file.clone());
    }
    let mut on_disk = Vec::new();
    for sub in ["acvp", "wycheproof", "xwing"] {
        for e in std::fs::read_dir(dir.join(sub)).expect(sub) {
            let name = e.expect("entry").file_name().into_string().expect("utf-8 name");
            on_disk.push(format!("{sub}/{name}"));
        }
    }
    listed.sort();
    on_disk.sort();
    assert_eq!(listed, on_disk, "sources.json and the vendored files disagree");
}

/// The tests link the primitives through the workspace lockfile, so they test
/// the shipped version only while there is one. A second locked version (a
/// partial bump) fails here until this crate covers both.
#[test]
fn one_locked_version_of_each_primitive() {
    let lock = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../Cargo.lock")).expect("Cargo.lock");
    for name in ["ml-dsa", "ml-kem", "x-wing"] {
        let needle = format!("name = \"{name}\"\n");
        let versions: Vec<&str> = lock
            .split("[[package]]")
            .filter(|p| p.contains(&needle))
            .filter_map(|p| p.lines().find_map(|l| l.strip_prefix("version = \"")?.strip_suffix('"')))
            .collect();
        assert_eq!(versions.len(), 1, "{name}: locked versions {versions:?}");
    }
}
