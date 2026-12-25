//! The desktop media cache's file format, v2 (#2164).
//!
//! v1 sealed a whole file as one AES-GCM message, so serving any byte of it (a video's first
//! frame, a seek) meant reading and decrypting all of it. v2 seals the file in [`CHUNK`]-sized
//! pieces, so a read opens only the pieces it covers, and each piece is still checked before any
//! of its bytes are used.
//!
//! Layout: a [`HEADER_LEN`]-byte header, `"PMC2" ‖ nonce (12) ‖ chunk size (u32 LE) ‖ plaintext
//! length (u64 LE)`, then each chunk as `ciphertext ‖ 16-byte tag`. Chunk `i` is sealed under the
//! header's nonce with `i` XORed into its first four bytes, and the whole header as associated
//! data, so a truncated, extended, reordered or spliced file, or one whose header was edited,
//! fails its check. An empty file still has one (empty) chunk, so its header is authenticated
//! too. The key is HKDF-SHA256 of the device DB key under a salt of its own
//! (`pollis-media-cache-v2`) with the content hash as `info`, so one file cannot be served as
//! another, and a v1 key never equals a v2 one.
//!
//! The cache is local and disposable, and every unlock empties it, so v1 files do not survive an
//! upgrade. Whatever is not a valid v2 file is a miss: the readers refuse it and the callers
//! evict it and fetch the object again.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use zeroize::Zeroizing;

use super::media_crypto::{Aes256Gcm, TAG_LEN};
use super::stream::chunk_nonce;
use crate::error::{Error, Result};

const MAGIC: &[u8; 4] = b"PMC2";
const HKDF_SALT: &[u8] = b"pollis-media-cache-v2";
const NONCE_LEN: usize = 12;

/// Length of the header.
pub const HEADER_LEN: usize = 4 + NONCE_LEN + 4 + 8;

/// Plaintext bytes per chunk. Small enough that a seek decrypts little, large enough that the
/// tags cost under 0.01% of the file.
pub const CHUNK: usize = 256 * 1024;

fn invalid(what: &str) -> Error {
    Error::Other(anyhow::anyhow!("media cache file is not valid: {what}"))
}

/// The per-file key: HKDF-SHA256(salt `pollis-media-cache-v2`, ikm = DB key, info = content hash).
fn derive_key(db_key: &[u8], info: &[u8]) -> Zeroizing<[u8; 32]> {
    use hkdf::Hkdf;
    use sha2::Sha256;
    let hk = Hkdf::<Sha256>::new(Some(HKDF_SALT), db_key);
    let mut key = Zeroizing::new([0u8; 32]);
    hk.expand(info, key.as_mut())
        .expect("HKDF expand for a 32-byte key cannot fail");
    key
}

/// Chunks in a file of `len` plaintext bytes: at least one, so the header is always authenticated.
fn chunk_count(len: u64) -> u64 {
    len.div_ceil(CHUNK as u64).max(1)
}

/// Plaintext bytes in chunk `i` of a file of `len` bytes.
fn chunk_plain_len(len: u64, i: u64) -> usize {
    (len - (i * CHUNK as u64).min(len)).min(CHUNK as u64) as usize
}

/// The size on disk of a cache file holding `plain_len` bytes.
pub fn cache_file_len(plain_len: u64) -> u64 {
    HEADER_LEN as u64 + plain_len + chunk_count(plain_len) * TAG_LEN as u64
}

fn header(nonce: &[u8; NONCE_LEN], len: u64) -> [u8; HEADER_LEN] {
    let mut h = [0u8; HEADER_LEN];
    h[..4].copy_from_slice(MAGIC);
    h[4..16].copy_from_slice(nonce);
    h[16..20].copy_from_slice(&(CHUNK as u32).to_le_bytes());
    h[20..].copy_from_slice(&len.to_le_bytes());
    h
}

/// Seal `plaintext` as a cache file into `out`, one chunk at a time: memory stays at one chunk
/// whatever the file size. Returns the bytes written.
pub fn cache_seal(plaintext: &[u8], db_key: &[u8], info: &[u8], out: &mut impl Write) -> Result<u64> {
    use rand::RngCore;
    let len = plaintext.len() as u64;
    let n = chunk_count(len);
    if n > u64::from(u32::MAX) {
        return Err(Error::Other(anyhow::anyhow!("media cache file too large")));
    }
    let cipher = Aes256Gcm::new(&derive_key(db_key, info));
    let mut nonce = [0u8; NONCE_LEN];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let hdr = header(&nonce, len);
    let write_err = |e: std::io::Error| Error::Other(anyhow::anyhow!("write media cache: {e}"));
    out.write_all(&hdr).map_err(write_err)?;
    let mut buf = Zeroizing::new(Vec::with_capacity(CHUNK + TAG_LEN));
    for i in 0..n {
        let start = (i * CHUNK as u64) as usize;
        let end = start + chunk_plain_len(len, i);
        buf.clear();
        buf.extend_from_slice(&plaintext[start..end]);
        cipher.seal_tail_with(chunk_nonce(&nonce, i as u32), &hdr, &mut buf, 0)?;
        out.write_all(&buf).map_err(write_err)?;
    }
    Ok(cache_file_len(len))
}

/// [`cache_seal`] into a new buffer.
pub fn cache_encrypt(plaintext: &[u8], db_key: &[u8], info: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(cache_file_len(plaintext.len() as u64) as usize);
    cache_seal(plaintext, db_key, info, &mut out)?;
    Ok(out)
}

/// Decrypt a whole cache file, every chunk checked; for the readers that need all of it.
pub fn cache_decrypt(file_bytes: &[u8], db_key: &[u8], info: &[u8]) -> Result<Vec<u8>> {
    CacheReader::new(std::io::Cursor::new(file_bytes), file_bytes.len() as u64, db_key, info)?.read_all()
}

/// Whether `path` is shaped like a v2 cache file (magic, chunk size, and a size that matches the
/// length its header states). No key needed, so a cache hit can be checked before it is used;
/// the tags are still what the readers trust.
pub fn looks_valid(path: &Path) -> bool {
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let Ok(size) = f.metadata().map(|m| m.len()) else {
        return false;
    };
    let mut hdr = [0u8; HEADER_LEN];
    f.read_exact(&mut hdr).is_ok() && parse_header(&hdr, size).is_ok()
}

/// The nonce and plaintext length of a header, given the file's size.
fn parse_header(hdr: &[u8; HEADER_LEN], file_len: u64) -> Result<([u8; NONCE_LEN], u64)> {
    if &hdr[..4] != MAGIC {
        return Err(invalid("not a v2 file"));
    }
    if u32::from_le_bytes(hdr[16..20].try_into().expect("4 bytes")) as usize != CHUNK {
        return Err(invalid("unexpected chunk size"));
    }
    let len = u64::from_le_bytes(hdr[20..28].try_into().expect("8 bytes"));
    let n = chunk_count(len);
    let expected = (n <= u64::from(u32::MAX))
        .then(|| len.checked_add(HEADER_LEN as u64)?.checked_add(n.checked_mul(TAG_LEN as u64)?))
        .flatten();
    if expected != Some(file_len) {
        return Err(invalid("size does not match its header"));
    }
    Ok((hdr[4..16].try_into().expect("12 bytes"), len))
}

/// A v2 cache file opened for reading by chunk.
pub struct CacheReader<R> {
    src: R,
    cipher: Aes256Gcm,
    header: [u8; HEADER_LEN],
    nonce: [u8; NONCE_LEN],
    len: u64,
}

/// Open the cache file at `path` for content `info`. Checks the header's shape and the file's
/// size; each chunk's tag is checked as it is read.
pub fn open_cache_file(path: &Path, db_key: &[u8], info: &[u8]) -> Result<CacheReader<std::fs::File>> {
    let f = std::fs::File::open(path).map_err(|e| Error::Other(anyhow::anyhow!("open media cache: {e}")))?;
    let size = f
        .metadata()
        .map_err(|e| Error::Other(anyhow::anyhow!("stat media cache: {e}")))?
        .len();
    CacheReader::new(f, size, db_key, info)
}

impl<R: Read + Seek> CacheReader<R> {
    /// Read and check the header of a cache file `src` of `src_len` bytes.
    pub fn new(mut src: R, src_len: u64, db_key: &[u8], info: &[u8]) -> Result<Self> {
        let mut header = [0u8; HEADER_LEN];
        src.read_exact(&mut header).map_err(|_| invalid("too short"))?;
        let (nonce, len) = parse_header(&header, src_len)?;
        Ok(Self { src, cipher: Aes256Gcm::new(&derive_key(db_key, info)), header, nonce, len })
    }

    /// The plaintext length.
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Whether the plaintext is empty.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The number of chunks.
    pub fn chunks(&self) -> u64 {
        chunk_count(self.len)
    }

    /// The chunk holding plaintext byte `offset`.
    pub fn chunk_of(offset: u64) -> u64 {
        offset / CHUNK as u64
    }

    /// The plaintext offset chunk `i` starts at.
    pub fn chunk_start(i: u64) -> u64 {
        i * CHUNK as u64
    }

    /// The whole plaintext, every chunk checked; for the readers that need all of it.
    pub fn read_all(&mut self) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(self.len() as usize);
        let mut chunk = Zeroizing::new(Vec::with_capacity(CHUNK + TAG_LEN));
        for i in 0..self.chunks() {
            self.read_chunk(i, &mut chunk)?;
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }

    /// Read chunk `i` and check its tag; on success `buf` holds its plaintext and nothing else.
    /// On any failure `buf` is wiped and left empty: no byte of a chunk that failed its check
    /// ever leaves here.
    pub fn read_chunk(&mut self, i: u64, buf: &mut Vec<u8>) -> Result<()> {
        buf.clear();
        if i >= self.chunks() {
            return Err(invalid("chunk out of range"));
        }
        let plain = chunk_plain_len(self.len, i);
        let at = HEADER_LEN as u64 + i * (CHUNK + TAG_LEN) as u64;
        buf.resize(plain + TAG_LEN, 0);
        let read = self
            .src
            .seek(SeekFrom::Start(at))
            .and_then(|_| self.src.read_exact(buf))
            .map_err(|e| Error::Other(anyhow::anyhow!("read media cache: {e}")));
        let opened = read.and_then(|()| {
            self.cipher
                .open_in_place_with(chunk_nonce(&self.nonce, i as u32), &self.header, buf)
                .map_err(|()| invalid(&format!("chunk {i} failed its check")))
        });
        match opened {
            Ok(n) => {
                buf.truncate(n);
                Ok(())
            }
            Err(e) => {
                buf.fill(0);
                buf.clear();
                Err(e)
            }
        }
    }
}

/// Write `plaintext` to `target` as a cache file: sealed a chunk at a time into a temporary file
/// beside it, then renamed, so a reader never sees a half-written file. Blocking; returns the
/// bytes written.
pub(crate) fn store_cache_file(target: &Path, plaintext: &[u8], db_key: &[u8], info: &[u8]) -> Result<u64> {
    let mut tmp = target.to_path_buf();
    let ext = target.extension().and_then(|s| s.to_str()).unwrap_or("enc");
    tmp.set_extension(format!("{ext}.tmp"));
    let result = (|| -> Result<u64> {
        let file = crate::private_fs::create_file(&tmp)
            .map_err(|e| Error::Other(anyhow::anyhow!("create cache tmp: {e}")))?;
        let mut out = std::io::BufWriter::with_capacity(1024 * 1024, file);
        let written = cache_seal(plaintext, db_key, info, &mut out)?;
        out.flush()
            .map_err(|e| Error::Other(anyhow::anyhow!("write cache tmp: {e}")))?;
        drop(out);
        std::fs::rename(&tmp, target).map_err(|e| Error::Other(anyhow::anyhow!("rename cache tmp: {e}")))?;
        Ok(written)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const DB_KEY: [u8; 32] = [9u8; 32];
    const INFO: &[u8] = b"some-content-hash";

    fn data(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i % 251) as u8 ^ (i >> 10) as u8).collect()
    }

    fn sizes() -> [usize; 7] {
        [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 3 * CHUNK, 5 * CHUNK + 77]
    }

    fn reader(file: &[u8]) -> Result<CacheReader<std::io::Cursor<&[u8]>>> {
        CacheReader::new(std::io::Cursor::new(file), file.len() as u64, &DB_KEY, INFO)
    }

    #[test]
    fn round_trips_at_every_chunk_boundary() {
        for n in sizes() {
            let pt = data(n);
            let file = cache_encrypt(&pt, &DB_KEY, INFO).unwrap();
            assert_eq!(file.len() as u64, cache_file_len(n as u64), "{n} bytes");
            assert_eq!(&file[..4], MAGIC);
            assert_eq!(cache_decrypt(&file, &DB_KEY, INFO).unwrap(), pt, "{n} bytes");
            let r = reader(&file).unwrap();
            assert_eq!(r.len(), n as u64);
            assert_eq!(r.chunks(), (n as u64).div_ceil(CHUNK as u64).max(1));
        }
    }

    #[test]
    fn each_chunk_reads_alone() {
        let pt = data(5 * CHUNK + 77);
        let file = cache_encrypt(&pt, &DB_KEY, INFO).unwrap();
        let mut r = reader(&file).unwrap();
        let mut buf = Vec::new();
        for i in [4u64, 0, 5, 2] {
            r.read_chunk(i, &mut buf).unwrap();
            let start = CacheReader::<std::io::Cursor<&[u8]>>::chunk_start(i) as usize;
            assert_eq!(&buf[..], &pt[start..(start + CHUNK).min(pt.len())], "chunk {i}");
        }
        assert!(r.read_chunk(6, &mut buf).is_err(), "past the last chunk");
        assert!(buf.is_empty());
    }

    /// Every tampering is refused, and the chunk it touches yields no bytes.
    #[test]
    fn tampered_files_are_refused_and_yield_nothing() {
        let pt = data(3 * CHUNK + 1000);
        let file = cache_encrypt(&pt, &DB_KEY, INFO).unwrap();
        let stride = CHUNK + TAG_LEN;

        // One bit flipped in a chunk: that chunk fails, the others still read.
        let mut flipped = file.clone();
        flipped[HEADER_LEN + stride + 10] ^= 1;
        let mut r = reader(&flipped).unwrap();
        let mut buf = vec![1u8; 8];
        assert!(r.read_chunk(1, &mut buf).is_err());
        assert!(buf.is_empty(), "a failed chunk leaves nothing behind");
        r.read_chunk(0, &mut buf).unwrap();
        r.read_chunk(2, &mut buf).unwrap();
        assert!(cache_decrypt(&flipped, &DB_KEY, INFO).is_err());

        // A tag bit flipped.
        let mut tag = file.clone();
        tag[HEADER_LEN + stride - 1] ^= 1;
        assert!(reader(&tag).unwrap().read_chunk(0, &mut buf).is_err());

        // Two chunks swapped.
        let mut swapped = file.clone();
        let (a, b) = swapped[HEADER_LEN..].split_at_mut(stride);
        a.swap_with_slice(&mut b[..stride]);
        let mut r = reader(&swapped).unwrap();
        assert!(r.read_chunk(0, &mut buf).is_err());
        assert!(r.read_chunk(1, &mut buf).is_err());

        // Truncated at a chunk boundary, or extended: the size no longer matches the header.
        assert!(reader(&file[..HEADER_LEN + 2 * stride]).is_err(), "truncated");
        let mut longer = file.clone();
        longer.extend_from_slice(&[0u8; TAG_LEN + 5]);
        assert!(reader(&longer).is_err(), "extended");

        // The header's length edited and the file cut to match: every chunk fails, since the
        // header is each chunk's associated data.
        let short = 2 * CHUNK as u64;
        let mut edited = file[..HEADER_LEN + 2 * stride].to_vec();
        edited[20..28].copy_from_slice(&short.to_le_bytes());
        let mut r = reader(&edited).unwrap();
        assert!(r.read_chunk(0, &mut buf).is_err());
        assert!(r.read_chunk(1, &mut buf).is_err());

        // The header's nonce edited.
        let mut nonce = file.clone();
        nonce[5] ^= 1;
        assert!(reader(&nonce).unwrap().read_chunk(0, &mut buf).is_err());

        // The wrong DB key, or another file's key.
        let mut r = CacheReader::new(std::io::Cursor::new(&file[..]), file.len() as u64, &[8u8; 32], INFO).unwrap();
        assert!(r.read_chunk(0, &mut buf).is_err(), "wrong DB key");
        assert!(cache_decrypt(&file, &DB_KEY, b"another-hash").is_err(), "another file's key");
    }

    /// An empty file still carries a tag, so its header cannot be forged.
    #[test]
    fn an_empty_file_is_authenticated_too() {
        let file = cache_encrypt(&[], &DB_KEY, INFO).unwrap();
        assert_eq!(file.len(), HEADER_LEN + TAG_LEN);
        assert_eq!(cache_decrypt(&file, &DB_KEY, INFO).unwrap(), Vec::<u8>::new());
        // A longer file cut down to "header + one tag" with its length set to 0.
        let long = cache_encrypt(&data(5000), &DB_KEY, INFO).unwrap();
        let mut forged = long[..HEADER_LEN + TAG_LEN].to_vec();
        forged[20..28].copy_from_slice(&0u64.to_le_bytes());
        assert!(cache_decrypt(&forged, &DB_KEY, INFO).is_err());
    }

    /// A v1 file (`[nonce][ciphertext][tag]`, one AEAD message) is not read as v2.
    #[test]
    fn a_v1_file_is_a_miss() {
        let v1 = {
            let mut f = vec![0x5au8; 12];
            f.extend(data(4096 + 16));
            f
        };
        assert!(reader(&v1).is_err());
        assert!(cache_decrypt(&v1, &DB_KEY, INFO).is_err());
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.png.enc");
        std::fs::write(&p, &v1).unwrap();
        assert!(!looks_valid(&p));
        // Even one that happens to start with the magic fails on size, then on its tags.
        let mut lucky = v1.clone();
        lucky[..4].copy_from_slice(MAGIC);
        assert!(reader(&lucky).is_err());
        std::fs::write(&p, cache_encrypt(&data(10), &DB_KEY, INFO).unwrap()).unwrap();
        assert!(looks_valid(&p));
    }

    #[test]
    fn store_writes_atomically_and_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("h.mp4.enc");
        let pt = data(2 * CHUNK + 3);
        let n = store_cache_file(&target, &pt, &DB_KEY, INFO).unwrap();
        assert_eq!(n, std::fs::metadata(&target).unwrap().len());
        assert!(!dir.path().join("h.mp4.enc.tmp").exists());
        let mut r = open_cache_file(&target, &DB_KEY, INFO).unwrap();
        let mut buf = Vec::new();
        r.read_chunk(2, &mut buf).unwrap();
        assert_eq!(buf, &pt[2 * CHUNK..]);
    }
}
