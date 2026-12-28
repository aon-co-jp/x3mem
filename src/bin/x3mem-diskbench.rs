//! x3mem-diskbench: measure how fast this disk reads a big file (e.g. a model), buffered vs memory-mapped
//! (the Rust counterpart of Nim's memfiles). Read-only. `x3mem-diskbench FILE`, or `--make MIB FILE` to create a test file.
#[path = "../memfiles.rs"]
mod memfiles;
use std::{io::Write, path::PathBuf};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (make, path) = match a.as_slice() {
        [m, n, p] if m == "--make" => (n.parse::<usize>().ok(), PathBuf::from(p)),
        [p] => (None, PathBuf::from(p)),
        _ => {
            eprintln!("使い方 / usage: x3mem-diskbench FILE   |   x3mem-diskbench --make MIB FILE");
            std::process::exit(2);
        }
    };
    if let Some(mib) = make {
        let mut f = std::fs::File::create(&path).expect("create");
        let chunk: Vec<u8> = (0..(1 << 20)).map(|i| (i % 251) as u8).collect();
        for _ in 0..mib {
            f.write_all(&chunk).expect("write");
        }
        println!("作成 / created: {} ({mib} MiB)", path.display());
    }
    match memfiles::measure(&path) {
        Ok(m) => {
            println!("通常の読み込み / buffered read : {:8.0} MB/s", m.buffered);
            println!("mmap 順番 / mmap sequential    : {:8.0} MB/s", m.mmap_seq);
            println!("mmap ランダム / mmap random 4K : {:8.0} MB/s", m.mmap_random);
            println!("注意 / Note: 2回目以降は OS のキャッシュ(メモリー)の速さです。ディスクの速さを測るには、空きメモリーより大きいファイルで測ってください。\nFrom the second pass the OS cache (RAM) is measured; use a file larger than free RAM to measure the disk.");
        }
        Err(e) => {
            eprintln!("測定できません / cannot measure: {e}");
            std::process::exit(1);
        }
    }
}
