//! A packaged App (#2383): one executable that is the `pollis-bot` runtime with
//! an App's component and manifest embedded, so a person downloads one file,
//! runs it, and it pairs and runs as that App.
//!
//! The App travels as a payload inside the runtime's own file:
//!
//! ```text
//! … runtime … | zero padding | u32be(len(manifest)) manifest component | u64be(len) | MAGIC | (code signature)
//! ```
//!
//! The footer (`len`, then [`MAGIC`]) ends where the file's code ends: at the
//! start of a Mach-O code signature, else at the end of the file. On Linux and
//! Windows the payload is simply appended; loaders ignore trailing data. On
//! macOS it goes inside the `__LINKEDIT` segment, just before the code
//! signature, so the file stays signable: `package` re-signs it ad hoc (Apple
//! silicon runs nothing unsigned) and a developer can sign it again with their
//! own Developer ID, which keeps the signature's offset. The runtime finds its
//! payload by reading its own executable ([`embedded`]).
//!
//! Nothing here trusts the payload: the App in it runs only under an admin's
//! approval of its exact hash, checked before every job like any other App.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{anyhow, bail, Context, Result};

/// Marks the end of an embedded App.
pub const MAGIC: &[u8; 16] = b"POLLIS-APP-PKG-1";
/// `u64be(len) ‖ MAGIC`.
const FOOTER_LEN: usize = 8 + MAGIC.len();
/// The artifact location of an embedded App's component and manifest.
pub const EMBEDDED_COMPONENT: &str = "embedded:app.wasm";
pub const EMBEDDED_MANIFEST: &str = "embedded:pollis-app.json";

const MH_MAGIC_64: u32 = 0xfeed_facf;
const FAT_MAGIC: u32 = 0xcafe_babe;
const LC_SEGMENT_64: u32 = 0x19;
const LC_CODE_SIGNATURE: u32 = 0x1d;
const MACHO_HEADER_64: usize = 32;
/// Mach-O segments are mapped in pages of this size (arm64; a multiple of x86_64's).
const MACHO_PAGE: u64 = 0x4000;

/// An App embedded in an executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddedApp {
    pub manifest_json: Vec<u8>,
    pub component: Vec<u8>,
}

impl EmbeddedApp {
    /// The App's name, from its manifest.
    pub fn name(&self) -> Result<String> {
        Ok(pollis_app_manifest::Manifest::from_json(&self.manifest_json)?.name)
    }
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

/// The load-command offsets of a thin 64-bit Mach-O this module edits.
struct MachoLayout {
    /// Offset of the `__LINKEDIT` LC_SEGMENT_64 command.
    linkedit_cmd: usize,
    /// Offset of the LC_CODE_SIGNATURE command, if signed.
    signature_cmd: Option<usize>,
}

fn is_macho(b: &[u8]) -> bool {
    u32_at(b, 0) == Some(MH_MAGIC_64)
}

fn is_fat(b: &[u8]) -> bool {
    b.get(0..4).map(|m| u32::from_be_bytes(m.try_into().unwrap())) == Some(FAT_MAGIC)
}

/// Walk a 64-bit Mach-O's load commands (`head` needs only the header and the commands).
fn macho_layout(head: &[u8]) -> Result<MachoLayout> {
    let ncmds = u32_at(head, 16).ok_or_else(|| anyhow!("truncated Mach-O header"))? as usize;
    let mut at = MACHO_HEADER_64;
    let mut linkedit_cmd = None;
    let mut signature_cmd = None;
    for _ in 0..ncmds {
        let cmd = u32_at(head, at).ok_or_else(|| anyhow!("truncated Mach-O load commands"))?;
        let size = u32_at(head, at + 4).ok_or_else(|| anyhow!("truncated Mach-O load commands"))? as usize;
        if size < 8 {
            bail!("malformed Mach-O load command");
        }
        if cmd == LC_SEGMENT_64 && head.get(at + 8..at + 24).is_some_and(|n| n.starts_with(b"__LINKEDIT\0")) {
            linkedit_cmd = Some(at);
        }
        if cmd == LC_CODE_SIGNATURE {
            signature_cmd = Some(at);
        }
        at += size;
    }
    Ok(MachoLayout { linkedit_cmd: linkedit_cmd.ok_or_else(|| anyhow!("no __LINKEDIT segment"))?, signature_cmd })
}

/// Where the code of an executable ends: the start of its Mach-O code
/// signature, else its length.
fn code_end(head: &[u8], len: u64) -> Result<u64> {
    if !is_macho(head) {
        return Ok(len);
    }
    match macho_layout(head)?.signature_cmd {
        Some(sig) => Ok(u32_at(head, sig + 8).ok_or_else(|| anyhow!("truncated LC_CODE_SIGNATURE"))? as u64),
        None => Ok(len),
    }
}

/// The App embedded in `bytes`, if any.
pub fn find(bytes: &[u8]) -> Result<Option<EmbeddedApp>> {
    let end = code_end(bytes, bytes.len() as u64)? as usize;
    payload_at(bytes.get(..end).ok_or_else(|| anyhow!("code signature past the end of the file"))?)
}

fn payload_at(code: &[u8]) -> Result<Option<EmbeddedApp>> {
    if code.len() < FOOTER_LEN || &code[code.len() - MAGIC.len()..] != MAGIC {
        return Ok(None);
    }
    let len_at = code.len() - FOOTER_LEN;
    let len = u64::from_be_bytes(code[len_at..len_at + 8].try_into().unwrap()) as usize;
    let start = len_at.checked_sub(len).ok_or_else(|| anyhow!("the embedded App's length is wrong"))?;
    parse_payload(&code[start..len_at]).map(Some)
}

fn parse_payload(p: &[u8]) -> Result<EmbeddedApp> {
    let mlen = u32::from_be_bytes(p.get(..4).ok_or_else(|| anyhow!("empty embedded App"))?.try_into().unwrap()) as usize;
    let manifest = p.get(4..4 + mlen).ok_or_else(|| anyhow!("the embedded App's manifest is cut short"))?;
    Ok(EmbeddedApp { manifest_json: manifest.to_vec(), component: p[4 + mlen..].to_vec() })
}

/// Read the App embedded in the executable at `path`, reading only its head
/// and its payload.
pub fn read_from(path: &Path) -> Result<Option<EmbeddedApp>> {
    let mut f = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let len = f.metadata()?.len();
    let mut head = vec![0u8; len.min(256 * 1024) as usize];
    f.read_exact(&mut head)?;
    let end = code_end(&head, len)?;
    if end < FOOTER_LEN as u64 || end > len {
        return Ok(None);
    }
    let mut footer = [0u8; FOOTER_LEN];
    f.seek(SeekFrom::Start(end - FOOTER_LEN as u64))?;
    f.read_exact(&mut footer)?;
    if &footer[8..] != MAGIC {
        return Ok(None);
    }
    let plen = u64::from_be_bytes(footer[..8].try_into().unwrap());
    let start = (end - FOOTER_LEN as u64).checked_sub(plen).ok_or_else(|| anyhow!("the embedded App's length is wrong"))?;
    let mut payload = vec![0u8; plen as usize];
    f.seek(SeekFrom::Start(start))?;
    f.read_exact(&mut payload)?;
    parse_payload(&payload).map(Some)
}

/// The App embedded in this process's own executable, read once.
pub fn embedded() -> Option<&'static EmbeddedApp> {
    static APP: OnceLock<Option<EmbeddedApp>> = OnceLock::new();
    APP.get_or_init(|| {
        let exe = std::env::current_exe().ok()?;
        match read_from(&exe) {
            Ok(app) => app,
            Err(e) => {
                crate::log::failure("package", format!("reading the App packaged in {}: {e:#}", exe.display()), "download the App again");
                None
            }
        }
    })
    .as_ref()
}

/// `runtime` with `app` embedded. For a Mach-O the payload goes inside
/// `__LINKEDIT` before the code signature (whose contents are then stale: the
/// caller re-signs, see [`package`]); anything else gets it appended.
pub fn embed(runtime: &[u8], app: &EmbeddedApp) -> Result<Vec<u8>> {
    if is_fat(runtime) {
        bail!("the runtime is a universal (fat) macOS binary. Fix: use the runtime built for one architecture");
    }
    if find(runtime)?.is_some() {
        bail!("this runtime already carries an App. Fix: package from a plain pollis-bot runtime");
    }
    let mlen = u32::try_from(app.manifest_json.len()).map_err(|_| anyhow!("the manifest is too large"))?;
    let mut payload = Vec::with_capacity(4 + app.manifest_json.len() + app.component.len());
    payload.extend_from_slice(&mlen.to_be_bytes());
    payload.extend_from_slice(&app.manifest_json);
    payload.extend_from_slice(&app.component);
    let mut blob = Vec::new();
    // Padded in front so the block stays a multiple of 16 bytes: a Mach-O code
    // signature must start 16-byte aligned, and the footer must end at it.
    let unpadded = payload.len() + FOOTER_LEN;
    blob.resize((16 - unpadded % 16) % 16, 0);
    blob.extend_from_slice(&payload);
    blob.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    blob.extend_from_slice(MAGIC);

    if !is_macho(runtime) {
        let mut out = runtime.to_vec();
        out.extend_from_slice(&blob);
        return Ok(out);
    }
    let layout = macho_layout(runtime)?;
    let le = layout.linkedit_cmd;
    let (fileoff, filesize) = (
        u64_at(runtime, le + 40).ok_or_else(|| anyhow!("truncated __LINKEDIT"))?,
        u64_at(runtime, le + 48).ok_or_else(|| anyhow!("truncated __LINKEDIT"))?,
    );
    if fileoff + filesize != runtime.len() as u64 {
        bail!("__LINKEDIT does not end the file; this runtime cannot be packaged");
    }
    let insert_at = match layout.signature_cmd {
        Some(sig) => u32_at(runtime, sig + 8).unwrap() as usize,
        None => runtime.len(),
    };
    if (insert_at as u64) < fileoff || insert_at % 16 != 0 {
        bail!("unexpected code signature placement; this runtime cannot be packaged");
    }
    let grow = blob.len() as u64;
    let mut out = Vec::with_capacity(runtime.len() + blob.len());
    out.extend_from_slice(&runtime[..insert_at]);
    out.extend_from_slice(&blob);
    out.extend_from_slice(&runtime[insert_at..]);
    let new_filesize = filesize + grow;
    out[le + 48..le + 56].copy_from_slice(&new_filesize.to_le_bytes());
    let vmsize = new_filesize.div_ceil(MACHO_PAGE) * MACHO_PAGE;
    out[le + 32..le + 40].copy_from_slice(&vmsize.max(u64_at(runtime, le + 32).unwrap()).to_le_bytes());
    if let Some(sig) = layout.signature_cmd {
        let dataoff = insert_at as u32 + grow as u32;
        out[sig + 8..sig + 12].copy_from_slice(&dataoff.to_le_bytes());
    }
    Ok(out)
}

/// `pollis-bot package`: write `out`, the runtime at `runtime` with the App
/// embedded, executable, and (a Mach-O) signed ad hoc.
pub fn package(runtime: &Path, app: &EmbeddedApp, out: &Path) -> Result<PathBuf> {
    let bytes = std::fs::read(runtime).with_context(|| format!("reading the runtime {}", runtime.display()))?;
    let packaged = embed(&bytes, app)?;
    let macho = is_macho(&packaged);
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let tmp = out.with_extension("partial");
    std::fs::write(&tmp, &packaged).with_context(|| format!("writing {}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
    }
    if macho {
        sign_ad_hoc(&tmp)?;
    }
    std::fs::rename(&tmp, out).with_context(|| format!("writing {}", out.display()))?;
    // What runs is what was packaged.
    let back = read_from(out)?.ok_or_else(|| anyhow!("{} does not carry the App after packaging", out.display()))?;
    if &back != app {
        bail!("{} carries a different App than was packaged", out.display());
    }
    Ok(out.to_path_buf())
}

#[cfg(target_os = "macos")]
fn sign_ad_hoc(path: &Path) -> Result<()> {
    let status = std::process::Command::new("codesign")
        .args(["--force", "--sign", "-"])
        .arg(path)
        .status()
        .context("running codesign")?;
    if !status.success() {
        bail!("codesign could not sign {}", path.display());
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn sign_ad_hoc(path: &Path) -> Result<()> {
    let _ = std::fs::remove_file(path);
    bail!("a macOS runtime has to be packaged on a Mac (it must be signed there). Fix: run `pollis app package` for macOS on a Mac")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> EmbeddedApp {
        EmbeddedApp { manifest_json: br#"{"name":"neat","version":"0.1.0"}"#.to_vec(), component: b"\0asm component bytes".to_vec() }
    }

    #[test]
    fn an_appended_app_reads_back_and_a_plain_file_has_none() {
        let runtime = b"\x7fELF pretend runtime".to_vec();
        assert_eq!(find(&runtime).unwrap(), None);
        let packaged = embed(&runtime, &app()).unwrap();
        assert!(packaged.starts_with(&runtime));
        assert_eq!(find(&packaged).unwrap(), Some(app()));
        assert!(embed(&packaged, &app()).is_err(), "never two Apps in one file");

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("neat");
        std::fs::write(&path, &packaged).unwrap();
        assert_eq!(read_from(&path).unwrap(), Some(app()));
    }

    /// The real thing on this Mac: this test binary, packaged, still runs,
    /// still verifies as signed, and carries the App.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_packaged_macho_is_signed_runs_and_carries_its_app() {
        let exe = std::env::current_exe().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("packaged");
        package(&exe, &app(), &out).unwrap();
        assert_eq!(read_from(&out).unwrap(), Some(app()));
        let verify = std::process::Command::new("codesign").args(["--verify", "--strict"]).arg(&out).status().unwrap();
        assert!(verify.success(), "codesign --verify fails");
        let run = std::process::Command::new(&out).arg("--list").output().unwrap();
        assert!(run.status.success(), "the packaged binary does not run");
    }
}
