//! What caching an attachment actually costs in memory (#915).
//!
//! Installs a counting global allocator; its own process so it can't perturb the suite.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Bytes allocated since the last reset, and the peak live total.
///
/// `live` saturates: a buffer allocated before a reset may be freed after it.
static ALLOCATED: AtomicUsize = AtomicUsize::new(0);
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            ALLOCATED.fetch_add(layout.size(), Ordering::Relaxed);
            let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size().min(LIVE.load(Ordering::Relaxed)), Ordering::Relaxed);
        unsafe { System.dealloc(p, layout) }
    }

    unsafe fn realloc(&self, p: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let np = unsafe { System.realloc(p, layout, new_size) };
        if !np.is_null() && new_size > layout.size() {
            let grew = new_size - layout.size();
            ALLOCATED.fetch_add(grew, Ordering::Relaxed);
            let live = LIVE.fetch_add(grew, Ordering::Relaxed) + grew;
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        np
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn reset() {
    ALLOCATED.store(0, Ordering::Relaxed);
    PEAK.store(LIVE.load(Ordering::Relaxed), Ordering::Relaxed);
}

/// Bytes newly allocated since [`reset`].
fn allocated() -> usize {
    ALLOCATED.load(Ordering::Relaxed)
}

/// The counters are process-wide: one test at a time, or each counts the others' allocations.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

const MIB: usize = 1024 * 1024;
const PAYLOAD: usize = 16 * MIB;

fn db_key() -> Vec<u8> {
    vec![9u8; 32]
}

/// Writing a cache file costs one chunk of memory, whatever the file's size (#915, #2164).
#[test]
fn sealing_a_cache_file_allocates_one_chunk_not_the_payload() {
    let _serial = serial();
    let plaintext = vec![7u8; PAYLOAD];
    let mut sink = std::io::sink();
    reset();
    let written = pollis_core::commands::r2::cache_seal(&plaintext, &db_key(), b"info", &mut sink)
        .expect("seal");
    let allocated = allocated();
    assert_eq!(written, pollis_core::commands::r2::cache_file_len(PAYLOAD as u64));
    assert!(
        allocated < MIB,
        "cache_seal allocated {allocated} bytes for a {PAYLOAD}-byte payload; it should seal a \
         chunk at a time, not build the file in memory"
    );
}

/// Serving a 1 MiB range of a large cached file reads the chunks it covers, not the file.
#[test]
fn reading_a_range_allocates_the_range_not_the_file() {
    let _serial = serial();
    use pollis_core::commands::r2::{open_cache_file, CacheReader};
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("big.mp4.enc");
    let big = 64 * MIB;
    {
        let plaintext = vec![3u8; big];
        let mut f = std::fs::File::create(&path).expect("create");
        pollis_core::commands::r2::cache_seal(&plaintext, &db_key(), b"info", &mut f).expect("seal");
    }
    reset();
    let mut reader = open_cache_file(&path, &db_key(), b"info").expect("open");
    let (start, end) = (big as u64 / 2 + 1000, big as u64 / 2 + 1000 + MIB as u64 - 1);
    let mut served = 0usize;
    for i in CacheReader::<std::fs::File>::chunk_of(start)..=CacheReader::<std::fs::File>::chunk_of(end) {
        // A fresh buffer per chunk, as `serve_media` hands each one to the response body.
        let mut buf = Vec::new();
        reader.read_chunk(i, &mut buf).expect("chunk");
        served += buf.len();
    }
    let allocated = allocated();
    assert!(served >= MIB);
    assert!(
        allocated < 2 * MIB,
        "reading a 1 MiB range of a {big}-byte file allocated {allocated} bytes; it should cost \
         the range plus a chunk"
    );
}

/// A first view opens the downloaded object in the buffer it arrived in: no second full-size
/// buffer for the plaintext (#2164).
#[test]
fn opening_a_shared_object_allocates_no_second_copy() {
    let _serial = serial();
    use pollis_core::commands::shared_files::{open, seal, sha256};
    let plaintext = vec![5u8; PAYLOAD];
    let h = sha256(&plaintext);
    let (id, ciphertext) = seal(&plaintext, &h);
    drop(plaintext);
    reset();
    let opened = open(&id, ciphertext, &h).expect("open");
    let allocated = allocated();
    assert_eq!(opened.len(), PAYLOAD);
    assert!(
        allocated < PAYLOAD / 4,
        "open allocated {allocated} bytes for a {PAYLOAD}-byte object; it should decrypt in the \
         downloaded buffer"
    );
}

/// Round trip, so the memory assertions above are not measuring broken crypto.
#[test]
fn the_cache_file_round_trips_and_keeps_its_layout() {
    let _serial = serial();
    let key = db_key();
    let plaintext: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    let encrypted = pollis_core::commands::r2::cache_encrypt(&plaintext, &key, b"info").expect("encrypt");
    assert_eq!(
        encrypted.len() as u64,
        pollis_core::commands::r2::cache_file_len(plaintext.len() as u64),
        "layout: header, then each chunk with its tag"
    );
    assert_eq!(&encrypted[..4], b"PMC2");
    let decrypted = pollis_core::commands::r2::cache_decrypt(&encrypted, &key, b"info").expect("decrypt");
    assert_eq!(decrypted, plaintext);
    // Per-file key derivation stops one cached object being served as another.
    assert!(pollis_core::commands::r2::cache_decrypt(&encrypted, &key, b"other").is_err());
}
