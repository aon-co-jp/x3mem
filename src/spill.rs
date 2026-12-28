//! Layer streaming for a model that is bigger than free memory: a hybrid of the designs found in the research
//! (ideas re-implemented in Rust, no code copied):
//!  * ssd-llm (Apple): stream layers from SSD, prefetch the next layer while the current one computes, keep hot layers pinned.
//!  * llama.cpp / oxide-rs: memory-map the file, hint `SEQUENTIAL` + `WILLNEED`.
//!  * Windows: `PrefetchVirtualMemory` (through `MemFile::prefetch`).
//! The decision logic (`Planner`) is pure and testable on any OS; `Streamer` applies it to a `MemFile`.
#![allow(dead_code)]
use crate::memfiles::{Access, MemFile};
use std::{collections::VecDeque, ops::Range};

/// What to do after layer `current` has just started computing.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Actions {
    /// Layers to start loading now (nearest first).
    pub prefetch: Vec<usize>,
    /// Layers whose pages can be dropped from memory (least recently used first), never a pinned one.
    pub release: Vec<usize>,
}

pub struct Planner {
    sizes: Vec<u64>,
    pinned: Vec<bool>,
    /// Memory the streamed (non-pinned) layers may occupy, in bytes.
    budget: u64,
    /// Layers currently resident, oldest first (LRU).
    resident: VecDeque<usize>,
    /// How many layers ahead to prefetch at most.
    lookahead: usize,
}

impl Planner {
    pub fn new(sizes: Vec<u64>, pinned: &[usize], budget: u64, lookahead: usize) -> Self {
        let mut p = vec![false; sizes.len()];
        for &i in pinned {
            if i < p.len() {
                p[i] = true;
            }
        }
        Self { sizes, pinned: p, budget, resident: VecDeque::new(), lookahead }
    }

    fn resident_bytes(&self) -> u64 {
        self.resident.iter().filter(|&&i| !self.pinned[i]).map(|&i| self.sizes[i]).sum()
    }

    /// Plan for layer `current` (layers are used in order 0..n, then wrap to 0 for the next token).
    pub fn step(&mut self, current: usize) -> Actions {
        let n = self.sizes.len();
        let mut act = Actions::default();
        if n == 0 || current >= n {
            return act;
        }
        self.touch(current);
        // prefetch ahead while the budget allows (the current layer is already counted)
        for k in 1..=self.lookahead.min(n - 1) {
            let l = (current + k) % n;
            if self.resident.contains(&l) {
                continue;
            }
            if !self.pinned[l] && self.resident_bytes() + self.sizes[l] > self.budget {
                break;
            }
            self.resident.push_back(l);
            act.prefetch.push(l);
        }
        // release least-recently-used unpinned layers (never the current or an upcoming prefetched one) while over budget
        let mut keep: Vec<usize> = (0..=self.lookahead).map(|k| (current + k) % n).collect();
        keep.sort_unstable();
        while self.resident_bytes() > self.budget {
            match self.resident.iter().position(|i| !self.pinned[*i] && keep.binary_search(i).is_err()) {
                Some(pos) => {
                    let l = self.resident.remove(pos).unwrap();
                    act.release.push(l);
                }
                None => break,
            }
        }
        act
    }

    fn touch(&mut self, l: usize) {
        if let Some(pos) = self.resident.iter().position(|&i| i == l) {
            self.resident.remove(pos);
        }
        self.resident.push_back(l);
    }

    pub fn resident_layers(&self) -> Vec<usize> {
        self.resident.iter().copied().collect()
    }
}

/// Applies a `Planner` to a mapped model file whose layers are byte ranges.
pub struct Streamer {
    file: MemFile,
    ranges: Vec<Range<usize>>,
    planner: Planner,
}

impl Streamer {
    pub fn new(file: MemFile, ranges: Vec<Range<usize>>, pinned: &[usize], budget: u64, lookahead: usize) -> Self {
        file.advise(Access::Sequential);
        let sizes = ranges.iter().map(|r| (r.end - r.start) as u64).collect();
        Self { file, ranges, planner: Planner::new(sizes, pinned, budget, lookahead) }
    }

    /// Call when layer `current` starts computing; returns its bytes.
    pub fn layer(&mut self, current: usize) -> &[u8] {
        let act = self.planner.step(current);
        for l in act.prefetch {
            let r = &self.ranges[l];
            self.file.prefetch(r.start, r.end - r.start);
        }
        for l in act.release {
            let r = &self.ranges[l];
            self.file.release(r.start, r.end - r.start);
        }
        let r = &self.ranges[current];
        &self.file.as_slice()[r.clone()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const G: u64 = 1 << 30;

    #[test]
    fn prefetches_next_layers_in_order() {
        let mut p = Planner::new(vec![G; 8], &[], 4 * G, 2);
        let a = p.step(0);
        assert_eq!(a.prefetch, vec![1, 2]);
        assert!(a.release.is_empty());
    }

    #[test]
    fn never_exceeds_the_budget_and_never_drops_what_is_needed_next() {
        let mut p = Planner::new(vec![G; 10], &[], 3 * G, 2);
        for l in 0..10 {
            let a = p.step(l);
            let res = p.resident_layers();
            assert!(res.len() as u64 * G <= 3 * G, "layer {l}: {res:?}");
            assert!(res.contains(&l), "current layer must stay");
            for x in &a.release {
                assert!(*x != l && *x != (l + 1) % 10 && *x != (l + 2) % 10);
            }
        }
    }

    #[test]
    fn pinned_layers_are_never_released_and_do_not_use_the_budget() {
        // layer 0 (embeddings) pinned and huge
        let mut sizes = vec![G; 6];
        sizes[0] = 10 * G;
        let mut p = Planner::new(sizes, &[0], 2 * G, 1);
        for _ in 0..3 {
            for l in 0..6 {
                let a = p.step(l);
                assert!(!a.release.contains(&0));
            }
        }
        assert!(p.resident_layers().contains(&0));
    }

    #[test]
    fn wraps_around_for_the_next_token() {
        let mut p = Planner::new(vec![G; 4], &[], 4 * G, 1);
        let a = p.step(3);
        assert_eq!(a.prefetch, vec![0]);
    }

    #[test]
    fn streamer_returns_the_right_bytes_and_runs_the_hints() {
        use std::io::Write;
        let path = std::env::temp_dir().join(format!("x3mem-spill-{}", std::process::id()));
        let data: Vec<u8> = (0..40_000).map(|i| (i % 253) as u8).collect();
        std::fs::File::create(&path).unwrap().write_all(&data).unwrap();
        let ranges = vec![0..10_000, 10_000..20_000, 20_000..30_000, 30_000..40_000];
        let mut s = Streamer::new(MemFile::open(&path).unwrap(), ranges.clone(), &[0], 15_000, 1);
        for round in 0..2 {
            for (i, r) in ranges.iter().enumerate() {
                assert_eq!(s.layer(i), &data[r.clone()], "round {round} layer {i}");
            }
        }
        let _ = std::fs::remove_file(path);
    }
}
