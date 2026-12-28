//! Memory-mapped files, the Rust counterpart of Nim's `std/memfiles`: the file is used like a byte slice and the OS
//! pages it in from the SSD/HDD on demand, with no copy into a user buffer. Pure logic helpers are testable anywhere.
use memmap2::Mmap;
use std::{fs::File, io, path::Path, time::Instant};

pub struct MemFile {
    map: Mmap,
}

impl MemFile {
    /// Map a file read-only (Nim: `memfiles.open(path, mode = fmRead)`).
    pub fn open(path: &Path) -> io::Result<Self> {
        let f = File::open(path)?;
        // SAFETY: read-only map; the file must not be truncated by someone else while mapped.
        let map = unsafe { Mmap::map(&f)? };
        Ok(Self { map })
    }
    pub fn len(&self) -> usize {
        self.map.len()
    }
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
    pub fn as_slice(&self) -> &[u8] {
        &self.map
    }
    /// Tell the OS how the file will be read (Unix only; elsewhere a no-op): sequential read-ahead or random.
    pub fn advise(&self, a: Access) {
        #[cfg(unix)]
        {
            let _ = self.map.advise(match a {
                Access::Sequential => memmap2::Advice::Sequential,
                Access::Random => memmap2::Advice::Random,
            });
        }
        let _ = a;
    }
    /// Ask the OS to start loading `[start, start+len)` now, before it is needed (Unix `WillNeed`; elsewhere a no-op).
    pub fn prefetch(&self, start: usize, len: usize) {
        #[cfg(unix)]
        {
            let end = (start + len).min(self.map.len());
            if start < end {
                let _ = self.map.advise_range(memmap2::Advice::WillNeed, start, end - start);
            }
        }
        let _ = (start, len);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Sequential,
    Random,
}

/// Touch one byte per page so every page is really read from disk (or the OS cache). Returns a checksum so the
/// compiler cannot drop the loop.
pub fn touch_pages(data: &[u8], page: usize) -> u64 {
    let mut s = 0u64;
    let mut i = 0;
    while i < data.len() {
        s = s.wrapping_add(data[i] as u64);
        i += page;
    }
    s
}

/// Pseudo-random page order (xorshift), the same on every run, to measure random access fairly.
pub fn random_pages(n_pages: usize, count: usize, seed: u64) -> Vec<usize> {
    let mut x = seed | 1;
    (0..count)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n_pages.max(1) as u64) as usize
        })
        .collect()
}

pub fn mb_per_s(bytes: u64, secs: f64) -> f64 {
    if secs <= 0.0 { 0.0 } else { bytes as f64 / 1_000_000.0 / secs }
}

/// Measured speeds in MB/s.
pub struct Measured {
    pub buffered: f64,
    pub mmap_seq: f64,
    pub mmap_random: f64,
}

/// Measure reading `path` three ways. Honest caveat: after the first pass the OS cache holds the file, so use a
/// file larger than free RAM (or run once after a reboot) to measure the disk rather than memory.
pub fn measure(path: &Path) -> io::Result<Measured> {
    use std::io::Read;
    let size = std::fs::metadata(path)?.len();
    let t = Instant::now();
    let mut f = File::open(path)?;
    let mut buf = vec![0u8; 8 << 20];
    let mut total = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n as u64;
    }
    let buffered = mb_per_s(total.max(size.min(total)), t.elapsed().as_secs_f64());

    let mf = MemFile::open(path)?;
    mf.advise(Access::Sequential);
    let t = Instant::now();
    let c = touch_pages(mf.as_slice(), 4096);
    std::hint::black_box(c);
    let mmap_seq = mb_per_s(mf.len() as u64, t.elapsed().as_secs_f64());

    mf.advise(Access::Random);
    let pages = mf.len() / 4096;
    let order = random_pages(pages, 20_000.min(pages), 0x9E37_79B9_7F4A_7C15);
    let t = Instant::now();
    let mut s = 0u64;
    for p in &order {
        s = s.wrapping_add(mf.as_slice()[p * 4096] as u64);
    }
    std::hint::black_box(s);
    let mmap_random = mb_per_s(order.len() as u64 * 4096, t.elapsed().as_secs_f64());
    Ok(Measured { buffered, mmap_seq, mmap_random })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp(name: &str, bytes: usize) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("x3mem-memfile-{name}-{}", std::process::id()));
        let mut f = File::create(&p).unwrap();
        f.write_all(&(0..bytes).map(|i| (i % 251) as u8).collect::<Vec<_>>()).unwrap();
        p
    }

    #[test]
    fn mapped_bytes_equal_the_file() {
        let p = temp("eq", 100_000);
        let mf = MemFile::open(&p).unwrap();
        assert_eq!(mf.len(), 100_000);
        assert_eq!(mf.as_slice(), &std::fs::read(&p).unwrap()[..]);
        mf.prefetch(0, 4096);
        mf.advise(Access::Sequential);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn touch_sums_one_byte_per_page() {
        let d: Vec<u8> = (0..10).collect();
        assert_eq!(touch_pages(&d, 4), 0 + 4 + 8);
    }

    #[test]
    fn random_pages_are_deterministic_and_in_range() {
        let a = random_pages(100, 50, 7);
        assert_eq!(a, random_pages(100, 50, 7));
        assert!(a.iter().all(|&p| p < 100));
    }

    #[test]
    fn measure_runs_and_reports_positive_speeds() {
        let p = temp("m", 4 << 20);
        let m = measure(&p).unwrap();
        assert!(m.buffered > 0.0 && m.mmap_seq > 0.0 && m.mmap_random > 0.0);
        let _ = std::fs::remove_file(p);
    }
}
