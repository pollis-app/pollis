//! End-to-end gate for the desktop auto-update (#2315): the real `tauri-plugin-updater` on a
//! mock Tauri app, fed a local update manifest and checked against a local binaries
//! transparency log built by the real log builder.
//!
//! A good update installs; a tampered file, a release missing from the log, an unreachable
//! log and a downgraded version are all refused, and nothing is installed.
//!
//! The installed-app swap is asserted on macOS (where the updater replaces an `.app`, which a
//! test can stage in a temp dir). Every refusal runs on every platform: they all happen before
//! the install step.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use blake2::{Blake2b512, Digest as _};
use ed25519_dalek::{Signer as _, SigningKey as EdKey};
use ml_dsa::Keypair as _;
use sha2::Sha256;
use tauri_plugin_updater::{Update, UpdaterExt};

use pollis_core::commands::transparency::{
    update_log_platform, verify_update_artifact_at, PinnedKey,
};
use pollis_lib::commands::verified_update::download_verify_install;
use verifiable_log_builder::binaries::{BinaryRecord, Layer, Toolchain};
use verifiable_log_serve::DevServer;

const RUNNING: &str = "1.0.0";
const LOG_TS: u64 = 1_790_000_000_000;

// ── minisign, as `tauri signer sign` writes it ──────────────────────────────

/// A minisign key pair, built from a fixed seed so the test is deterministic.
struct Minisign {
    key: EdKey,
    key_id: [u8; 8],
}

impl Minisign {
    fn new(seed: u8) -> Self {
        Minisign {
            key: EdKey::from_bytes(&[seed; 32]),
            key_id: [seed, 1, 2, 3, 4, 5, 6, 7],
        }
    }

    /// The updater `pubkey` config value: base64 of the minisign public key file.
    fn pubkey_config(&self) -> String {
        let mut bin = b"Ed".to_vec();
        bin.extend_from_slice(&self.key_id);
        bin.extend_from_slice(self.key.verifying_key().as_bytes());
        let file = format!(
            "untrusted comment: minisign public key\n{}\n",
            b64(&bin)
        );
        b64(file.as_bytes())
    }

    /// A manifest `signature`: base64 of the prehashed minisign signature file, with the
    /// trusted comment the Tauri CLI writes (`version:` only when `version` is given).
    fn sign(&self, data: &[u8], file: &str, version: Option<&str>) -> String {
        let prehash = Blake2b512::digest(data);
        let sig = self.key.sign(&prehash).to_bytes();
        let mut trusted = format!("timestamp:1790000000\tfile:{file}");
        if let Some(v) = version {
            trusted.push_str(&format!("\tversion:{v}"));
        }
        let mut global = sig.to_vec();
        global.extend_from_slice(trusted.as_bytes());
        let global_sig = self.key.sign(&global).to_bytes();

        let mut bin1 = b"ED".to_vec();
        bin1.extend_from_slice(&self.key_id);
        bin1.extend_from_slice(&sig);
        let file = format!(
            "untrusted comment: signature from tauri secret key\n{}\ntrusted comment: {trusted}\n{}\n",
            b64(&bin1),
            b64(&global_sig)
        );
        b64(file.as_bytes())
    }
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

// ── release artifacts ───────────────────────────────────────────────────────

/// The updater artifact of a release: on macOS a `.app.tar.gz` (what the updater unpacks
/// over the installed `.app`), elsewhere opaque bytes (never installed by this test).
fn updater_artifact(marker: &str) -> Vec<u8> {
    if cfg!(target_os = "macos") {
        let mut tar = tar::Builder::new(Vec::new());
        let body = marker.as_bytes();
        let mut header = tar::Header::new_gnu();
        header.set_size(body.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, "Pollis.app/Contents/MacOS/pollis", body)
            .unwrap();
        let raw = tar.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut gz, &raw).unwrap();
        gz.finish().unwrap()
    } else {
        format!("pollis update payload: {marker}").into_bytes()
    }
}

fn toolchain() -> Toolchain {
    Toolchain {
        rustc: "1.96.0".to_string(),
        node: "20.20.2".to_string(),
        pnpm: "10.25.0".to_string(),
        runner_image: "macos26@20261201".to_string(),
        source_date_epoch: 1_790_000_000,
    }
}

fn record(tag: &str, bundle: &str, layer: Layer, payload: &str, artifact: &str) -> BinaryRecord {
    BinaryRecord {
        release_tag: tag.to_string(),
        commit: "f".repeat(40),
        platform: update_log_platform().to_string(),
        arch: "aarch64".to_string(),
        bundle: bundle.to_string(),
        artifact_name: format!("pollis-{tag}.{bundle}"),
        layer,
        payload_sha256: payload.to_string(),
        artifact_sha256: artifact.to_string(),
        toolchain: toolchain(),
        provenance_uri: format!("cdn.pollis.com/releases/{tag}/x.intoto.jsonl"),
    }
}

/// The leaves `scripts/attest-binaries.sh` writes for one release's updater artifact: a
/// payload leaf, then the updater bundle as a `signed` leaf bound to it (the macOS `app`
/// shape; on Linux/Windows the shipped file is itself a payload or signed leaf).
fn release_leaves(tag: &str, updater_sha: &str) -> Vec<BinaryRecord> {
    let payload = sha256_hex(format!("payload of {tag}").as_bytes());
    vec![
        record(tag, "dmg", Layer::Payload, &payload, &payload),
        record(tag, "app", Layer::Signed, &payload, updater_sha),
    ]
}

// ── the two origins: the CDN and the log ────────────────────────────────────

struct Log {
    _dir: tempfile::TempDir,
    server: DevServer,
    pins: &'static [PinnedKey],
}

/// Build and serve a binaries tree holding `records`, signed by a test ML-DSA key that is
/// pinned the same way the shipped key is.
fn serve_log(records: &[BinaryRecord]) -> Log {
    let key = verifiable_log::SigningKey::from_seed(&[42u8; 32].into());
    let bundle = verifiable_log_builder::build_binaries_bundle(records, &key, LOG_TS).unwrap();
    let bundle: verifiable_log_serve::bundle::Bundle =
        serde_json::from_slice(&serde_json::to_vec(&bundle).unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    verifiable_log_serve::layout::generate_binaries(&bundle, dir.path()).unwrap();
    let public_hex = hex::encode(key.verifying_key().encode());
    // The auditor crate pins too; this is how a log you run yourself is trusted there.
    verifiable_log_serve::pinned::trust_hex_for_dev(&public_hex);
    let pins: &'static [PinnedKey] = Box::leak(Box::new([PinnedKey {
        key_id: "test",
        public_key: Box::leak(public_hex.into_boxed_str()),
        not_after: None,
    }]));
    let server = DevServer::spawn(dir.path().to_path_buf(), 0).unwrap();
    Log { _dir: dir, server, pins }
}

struct Cdn {
    _dir: tempfile::TempDir,
    server: DevServer,
}

/// Serve `update.json` announcing `announced` for every desktop target, pointing at
/// `artifact` with `signature`.
fn serve_cdn(announced: &str, artifact: &[u8], signature: &str) -> Cdn {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Pollis.app.tar.gz"), artifact).unwrap();
    let server = DevServer::spawn(dir.path().to_path_buf(), 0).unwrap();
    let url = format!("{}/Pollis.app.tar.gz", server.base_url());
    let entry = serde_json::json!({ "url": url, "signature": signature });
    let mut platforms = serde_json::Map::new();
    for target in [
        "darwin-aarch64",
        "darwin-x86_64",
        "linux-x86_64",
        "linux-aarch64",
        "windows-x86_64",
        "windows-aarch64",
    ] {
        platforms.insert(target.to_string(), entry.clone());
    }
    let manifest = serde_json::json!({
        "version": announced,
        "pub_date": "2026-12-03T00:00:00Z",
        "platforms": platforms,
    });
    std::fs::write(
        dir.path().join("update.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    Cdn { _dir: dir, server }
}

// ── the app ─────────────────────────────────────────────────────────────────

/// The shipped updater config (`src-tauri/tauri.conf.json`), pointed at the local CDN and
/// the test signing key. Everything else, including `requireSignedVersion`, is as shipped.
fn updater_config(cdn: &Cdn, minisign: &Minisign) -> serde_json::Value {
    let shipped: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tauri.conf.json"))
            .unwrap(),
    )
    .unwrap();
    let mut updater = shipped["plugins"]["updater"].clone();
    assert_eq!(
        updater["requireSignedVersion"],
        serde_json::Value::Bool(true),
        "the shipped updater config must bind the announced version to the signature"
    );
    updater["endpoints"] = serde_json::json!([format!("{}/update.json", cdn.server.base_url())]);
    updater["pubkey"] = serde_json::Value::String(minisign.pubkey_config());
    updater["dangerousInsecureTransportProtocol"] = serde_json::Value::Bool(true);
    updater
}

/// A staged install of the running version, for the updater to replace.
struct Installed {
    _dir: tempfile::TempDir,
    exe: PathBuf,
}

impl Installed {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("Pollis.app/Contents/MacOS/pollis");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "running build 1.0.0").unwrap();
        Installed { _dir: dir, exe }
    }

    fn contents(&self) -> String {
        std::fs::read_to_string(&self.exe).unwrap()
    }
}

/// Check for an update the way `check_for_update` does, on a mock app.
async fn check(cdn: &Cdn, minisign: &Minisign, installed: &Installed) -> Option<Update> {
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context
        .config_mut()
        .plugins
        .0
        .insert("updater".to_string(), updater_config(cdn, minisign));
    context.package_info_mut().version = RUNNING.parse().unwrap();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .build(context)
        .unwrap();
    let mut builder = app.updater_builder();
    if cfg!(target_os = "macos") {
        builder = builder.executable_path(&installed.exe);
    }
    builder.build().unwrap().check().await.unwrap()
}

/// Download, check the signature and the log at `log_base`, and install.
async fn install(update: &Update, log_base: &str, pins: &'static [PinnedKey]) -> Result<(), String> {
    let base = log_base.to_string();
    download_verify_install(
        update,
        |version, digest| async move {
            verify_update_artifact_at(None, &base, pins, update_log_platform(), &version, &digest)
                .await
        },
        |_| {},
    )
    .await
}

// ── the cases ───────────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread")]
async fn a_signed_and_logged_update_installs() {
    let minisign = Minisign::new(7);
    let artifact = updater_artifact("new build 1.1.0");
    let log = serve_log(&release_leaves("v1.1.0", &sha256_hex(&artifact)));
    let cdn = serve_cdn("1.1.0", &artifact, &minisign.sign(&artifact, "Pollis.app.tar.gz", Some("1.1.0")));
    let installed = Installed::new();

    let update = check(&cdn, &minisign, &installed).await.expect("1.1.0 is an update");
    assert_eq!(update.version, "1.1.0");

    let installed_result = install(&update, &log.server.base_url(), log.pins).await;
    if cfg!(target_os = "macos") {
        installed_result.expect("a signed, version-bound, logged update must install");
        assert_eq!(installed.contents(), "new build 1.1.0", "the new build replaced the app");
    } else {
        // Off macOS the staged path is not a real install, so the install step itself may
        // fail; what matters is that both checks passed and it got that far.
        if let Err(e) = installed_result {
            assert!(e.starts_with("installing the update failed"), "checks must pass: {e}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tampered_file_is_refused() {
    let minisign = Minisign::new(7);
    let genuine = updater_artifact("new build 1.1.0");
    let log = serve_log(&release_leaves("v1.1.0", &sha256_hex(&genuine)));
    let signature = minisign.sign(&genuine, "Pollis.app.tar.gz", Some("1.1.0"));
    let tampered = updater_artifact("new build 1.1.0, modified");
    let cdn = serve_cdn("1.1.0", &tampered, &signature);
    let installed = Installed::new();

    let update = check(&cdn, &minisign, &installed).await.unwrap();
    let err = install(&update, &log.server.base_url(), log.pins).await.unwrap_err();
    assert!(err.contains("signature"), "{err}");
    assert_eq!(installed.contents(), "running build 1.0.0");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_signed_file_missing_from_the_log_is_refused() {
    // Validly minisign-signed for its version, but not what the log published for the
    // release: what a stolen Ed25519 key alone could produce.
    let minisign = Minisign::new(7);
    let logged = updater_artifact("new build 1.1.0");
    let log = serve_log(&release_leaves("v1.1.0", &sha256_hex(&logged)));
    let rogue = updater_artifact("rogue build 1.1.0");
    let cdn = serve_cdn("1.1.0", &rogue, &minisign.sign(&rogue, "Pollis.app.tar.gz", Some("1.1.0")));
    let installed = Installed::new();

    let update = check(&cdn, &minisign, &installed).await.unwrap();
    let err = install(&update, &log.server.base_url(), log.pins).await.unwrap_err();
    assert!(err.contains("not a file the transparency log lists"), "{err}");
    assert_eq!(installed.contents(), "running build 1.0.0");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_release_absent_from_the_log_is_refused() {
    let minisign = Minisign::new(7);
    let artifact = updater_artifact("new build 1.1.0");
    // The log holds only the previous release.
    let log = serve_log(&release_leaves("v1.0.0", &sha256_hex(b"old")));
    let cdn = serve_cdn("1.1.0", &artifact, &minisign.sign(&artifact, "Pollis.app.tar.gz", Some("1.1.0")));
    let installed = Installed::new();

    let update = check(&cdn, &minisign, &installed).await.unwrap();
    let err = install(&update, &log.server.base_url(), log.pins).await.unwrap_err();
    assert!(err.contains("not in the binaries transparency log"), "{err}");
    assert_eq!(installed.contents(), "running build 1.0.0");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreachable_log_refuses_the_install() {
    let minisign = Minisign::new(7);
    let artifact = updater_artifact("new build 1.1.0");
    let log = serve_log(&release_leaves("v1.1.0", &sha256_hex(&artifact)));
    let cdn = serve_cdn("1.1.0", &artifact, &minisign.sign(&artifact, "Pollis.app.tar.gz", Some("1.1.0")));
    let installed = Installed::new();

    let update = check(&cdn, &minisign, &installed).await.unwrap();
    // Nothing listens here (the CDN serves no `/v1/binaries`): fail closed.
    let err = install(&update, &cdn.server.base_url(), log.pins).await.unwrap_err();
    assert!(err.contains("could not be checked against the transparency log"), "{err}");
    assert_eq!(installed.contents(), "running build 1.0.0");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_log_signed_by_an_unpinned_key_is_refused() {
    let minisign = Minisign::new(7);
    let artifact = updater_artifact("new build 1.1.0");
    let log = serve_log(&release_leaves("v1.1.0", &sha256_hex(&artifact)));
    let cdn = serve_cdn("1.1.0", &artifact, &minisign.sign(&artifact, "Pollis.app.tar.gz", Some("1.1.0")));
    let installed = Installed::new();
    let other = verifiable_log::SigningKey::from_seed(&[43u8; 32].into());
    let wrong_pins: &'static [PinnedKey] = Box::leak(Box::new([PinnedKey {
        key_id: "other",
        public_key: Box::leak(hex::encode(other.verifying_key().encode()).into_boxed_str()),
        not_after: None,
    }]));

    let update = check(&cdn, &minisign, &installed).await.unwrap();
    let err = install(&update, &log.server.base_url(), wrong_pins).await.unwrap_err();
    assert!(err.contains("refusing to trust"), "{err}");
    assert_eq!(installed.contents(), "running build 1.0.0");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_release_announced_as_newer_is_refused() {
    // The manifest says 1.2.0 but serves the genuine, logged, signed 0.9.0 build.
    let minisign = Minisign::new(7);
    let old = updater_artifact("old build 0.9.0");
    let mut leaves = release_leaves("v0.9.0", &sha256_hex(&old));
    leaves.extend(release_leaves("v1.2.0", &sha256_hex(&updater_artifact("new build 1.2.0"))));
    let log = serve_log(&leaves);
    let cdn = serve_cdn("1.2.0", &old, &minisign.sign(&old, "Pollis.app.tar.gz", Some("0.9.0")));
    let installed = Installed::new();

    let update = check(&cdn, &minisign, &installed).await.unwrap();
    let err = install(&update, &log.server.base_url(), log.pins).await.unwrap_err();
    assert!(err.contains("0.9.0"), "the signed version must be named: {err}");
    assert_eq!(installed.contents(), "running build 1.0.0");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_signature_without_a_version_is_refused() {
    // Signed before the CLI recorded the version: cannot prove which release it is.
    let minisign = Minisign::new(7);
    let artifact = updater_artifact("new build 1.1.0");
    let log = serve_log(&release_leaves("v1.1.0", &sha256_hex(&artifact)));
    let cdn = serve_cdn("1.1.0", &artifact, &minisign.sign(&artifact, "Pollis.app.tar.gz", None));
    let installed = Installed::new();

    let update = check(&cdn, &minisign, &installed).await.unwrap();
    let err = install(&update, &log.server.base_url(), log.pins).await.unwrap_err();
    assert!(err.contains("signature"), "{err}");
    assert_eq!(installed.contents(), "running build 1.0.0");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lower_version_is_not_offered() {
    let minisign = Minisign::new(7);
    let old = updater_artifact("old build 0.9.0");
    let cdn = serve_cdn("0.9.0", &old, &minisign.sign(&old, "Pollis.app.tar.gz", Some("0.9.0")));
    let installed = Installed::new();

    assert!(
        check(&cdn, &minisign, &installed).await.is_none(),
        "a manifest announcing an older version offers no update"
    );
}
