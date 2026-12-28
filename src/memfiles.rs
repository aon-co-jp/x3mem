#![allow(dead_code)]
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
        Self::open_with(path, None)
    }

    /// Like `open`, with the access pattern known up front. On Windows this is the only place the hint can be given
    /// (`FILE_FLAG_SEQUENTIAL_SCAN` / `FILE_FLAG_RANDOM_ACCESS`); on Unix it also calls `advise`.
    pub fn open_with(path: &Path, access: Option<Access>) -> io::Result<Self> {
        let f = open_file(path, access)?;
        // SAFETY: read-only map; the file must not be truncated by someone else while mapped.
        let map = unsafe { Mmap::map(&f)? };
        let m = Self { map };
        if let Some(a) = access {
            m.advise(a);
        }
        Ok(m)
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
    /// Tell the OS how the file will be read after opening (Unix: `madvise`). On Windows a mapping cannot be re-hinted;
    /// use `open_with` instead. Other platforms: a no-op.
    pub fn advise(&self, a: Access) {
        #[cfg(unix)]
        {
            let _ = self.map.advise(match a {
                Access::Sequential => memmap2::Advice::Sequential,
                Access::Random => memmap2::Advice::Random,
            });
        }
        // Windows: the hint can only be given when the file is opened (`open_with`); nothing to do here.
        let _ = a;
    }
    /// Tell the OS the pages of `[start, start+len)` are no longer needed so it may drop them (Unix `madvise(DONTNEED)`;
    /// a read-only file map just re-reads them later). Windows has no equivalent for a file map: a no-op there.
    pub fn release(&self, start: usize, len: usize) -> bool {
        #[cfg(unix)]
        {
            let end = (start + len).min(self.map.len());
            if start < end {
                // SAFETY: read-only file-backed map; discarded pages are re-read from the file.
                return unsafe { self.map.unchecked_advise_range(memmap2::UncheckedAdvice::DontNeed, start, end - start).is_ok() };
            }
        }
        let _ = (start, len);
        false
    }

    /// Ask the OS to start loading `[start, start+len)` now, before it is needed. Unix (Linux, macOS, BSD): `madvise(WILLNEED)`.
    /// Windows 8+: `PrefetchVirtualMemory`, which issues large concurrent reads. Returns whether the request was accepted
    /// (it is only a hint, so `false` is not an error).
    pub fn prefetch(&self, start: usize, len: usize) -> bool {
        let end = (start + len).min(self.map.len());
        if start >= end {
            return false;
        }
        #[cfg(unix)]
        {
            return self.map.advise_range(memmap2::Advice::WillNeed, start, end - start).is_ok();
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::{
                Memory::{PrefetchVirtualMemory, WIN32_MEMORY_RANGE_ENTRY},
                Threading::GetCurrentProcess,
            };
            let entry = WIN32_MEMORY_RANGE_ENTRY { VirtualAddress: self.map[start..].as_ptr() as *mut _, NumberOfBytes: end - start };
            // SAFETY: the range lies inside this mapping; flags 0 as documented.
            return unsafe { PrefetchVirtualMemory(GetCurrentProcess(), 1, &entry, 0) != 0 };
        }
        #[allow(unreachable_code)]
        false
    }
}

/// The OS page size in bytes (mappings and GPU no-copy buffers must start on a page boundary).
pub fn page_size() -> usize {
    #[cfg(unix)]
    {
        let n = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        if n > 0 { n as usize } else { 4096 }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
        let mut si: SYSTEM_INFO = unsafe { std::mem::zeroed() };
        unsafe { GetSystemInfo(&mut si) };
        si.dwPageSize as usize
    }
    #[cfg(not(any(unix, windows)))]
    {
        4096
    }
}

/// Round `[offset, offset+len)` outward to whole pages: returns `(aligned_offset, aligned_len)`. Use it before
/// `open_range`, and for unified-memory GPUs (Apple Silicon Metal no-copy buffers, integrated GPUs) that need
/// page-aligned memory: the GPU then reads the very same pages the file is mapped into.
pub fn align_range(offset: u64, len: usize, page: usize) -> (u64, usize) {
    let page = page.max(1) as u64;
    let start = offset / page * page;
    let end = (offset + len as u64).div_ceil(page) * page;
    (start, (end - start) as usize)
}


/// Open a file for mapping. On Windows the access pattern is passed as a file flag.
fn open_file(path: &Path, access: Option<Access>) -> io::Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_RANDOM_ACCESS: u32 = 0x1000_0000;
        const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;
        let flag = match access {
            Some(Access::Sequential) => FILE_FLAG_SEQUENTIAL_SCAN,
            Some(Access::Random) => FILE_FLAG_RANDOM_ACCESS,
            None => 0,
        };
        std::fs::OpenOptions::new().read(true).custom_flags(flag).open(path)
    }
    #[cfg(not(windows))]
    {
        let _ = access;
        File::open(path)
    }
}

// ---- The rest of Nim's memfiles API ----

/// Nim's `FileMode` for `memfiles.open`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// `fmRead`: read-only; the file must exist.
    Read,
    /// `fmReadWrite`: read/write; the file must exist.
    ReadWrite,
    /// `fmReadWriteExisting` is `ReadWrite`; `fmWrite`/`fmReadWrite` with `newFileSize`: create or truncate to a size.
    CreateWithSize(u64),
}

/// A read/write mapping (Nim: `MemFile` opened with `fmReadWrite`).
pub struct MemFileMut {
    file: File,
    map: memmap2::MmapMut,
}

impl MemFileMut {
    /// Nim: `memfiles.open(path, mode, newFileSize = ...)`.
    pub fn open(path: &Path, mode: Mode) -> io::Result<Self> {
        let file = match mode {
            Mode::CreateWithSize(n) => {
                let f = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(path)?;
                f.set_len(n)?;
                f
            }
            Mode::ReadWrite => std::fs::OpenOptions::new().read(true).write(true).open(path)?,
            Mode::Read => return Err(io::Error::new(io::ErrorKind::InvalidInput, "use MemFile::open for read-only")),
        };
        // SAFETY: the caller owns the file for the life of the map; another process truncating it is undefined.
        let map = unsafe { memmap2::MmapMut::map_mut(&file)? };
        Ok(Self { file, map })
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
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.map
    }
    /// Nim: `flush`. Write dirty pages back to the file.
    pub fn flush(&self) -> io::Result<()> {
        self.map.flush()
    }
    /// Nim: `resize`. Change the file size and remap.
    pub fn resize(&mut self, new_size: u64) -> io::Result<()> {
        self.map.flush()?;
        self.file.set_len(new_size)?;
        // SAFETY: as in `open`.
        self.map = unsafe { memmap2::MmapMut::map_mut(&self.file)? };
        Ok(())
    }
}

/// Nim: `memSlices` / `lines`. Split a mapped text into lines on `\n`, dropping a trailing `\r` (and no empty last line).
pub fn lines(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = data;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let (line, next) = match rest.iter().position(|&b| b == b'\n') {
            Some(i) => (&rest[..i], &rest[i + 1..]),
            None => (rest, &rest[rest.len()..]),
        };
        rest = next;
        Some(line.strip_suffix(b"\r").unwrap_or(line))
    })
}

/// Nim: `memfiles.open(..., mappedSize, offset)`: map only `[offset, offset+len)`; `offset` must be a multiple of the page size.
pub fn open_range(path: &Path, offset: u64, len: usize) -> io::Result<Mmap> {
    let f = File::open(path)?;
    // SAFETY: read-only map of a range.
    unsafe { memmap2::MmapOptions::new().offset(offset).len(len).map(&f) }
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
    fn create_write_flush_resize_roundtrip() {
        let p = std::env::temp_dir().join(format!("x3mem-memfile-rw-{}", std::process::id()));
        let mut m = MemFileMut::open(&p, Mode::CreateWithSize(8)).unwrap();
        m.as_mut_slice().copy_from_slice(b"abcdefgh");
        m.flush().unwrap();
        m.resize(12).unwrap();
        m.as_mut_slice()[8..].copy_from_slice(b"WXYZ");
        m.flush().unwrap();
        drop(m);
        assert_eq!(std::fs::read(&p).unwrap(), b"abcdefghWXYZ");
        let m2 = MemFileMut::open(&p, Mode::ReadWrite).unwrap();
        assert_eq!(m2.len(), 12);
        assert!(MemFileMut::open(&p, Mode::Read).is_err());
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn lines_split_like_nim() {
        let v: Vec<&[u8]> = lines(b"a\r\nbb\n\nccc").collect();
        assert_eq!(v, vec![&b"a"[..], b"bb", b"", b"ccc"]);
        assert_eq!(lines(b"x\n").count(), 1);
        assert_eq!(lines(b"").count(), 0);
    }

    #[test]
    fn range_maps_only_that_part() {
        let p = temp("range", 20_000);
        let r = open_range(&p, 4096, 100).unwrap();
        assert_eq!(&r[..], &std::fs::read(&p).unwrap()[4096..4196]);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn prefetch_accepts_a_range_and_rejects_an_empty_one() {
        let p = temp("pf", 1 << 20);
        let mf = MemFile::open(&p).unwrap();
        assert!(!mf.prefetch(mf.len(), 10));
        // a hint: true on Linux/macOS/Windows 8+, never a panic
        let _ = mf.prefetch(0, mf.len());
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
