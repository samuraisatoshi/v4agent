use std::collections::{BinaryHeap, HashSet};

pub const SKETCH_K: usize = 31;
pub const SKETCH_SIZE: usize = 256;

const KMER_MASK: u64 = (1u64 << (SKETCH_K * 2)) - 1;
const RC_SHIFT: u32 = ((SKETCH_K - 1) * 2) as u32;

const fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

#[inline]
fn encode_base(b: u8) -> Option<u64> {
    match b {
        b'A' | b'a' => Some(0),
        b'C' | b'c' => Some(1),
        b'G' | b'g' => Some(2),
        b'T' | b't' => Some(3),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct KmerSketcher {
    fwd: u64,
    rc: u64,
    valid_len: usize,
    max_size: usize,
    heap: BinaryHeap<u64>,
    seen: HashSet<u64>,
}

impl Default for KmerSketcher {
    fn default() -> Self {
        Self::new(SKETCH_SIZE)
    }
}

impl KmerSketcher {
    pub fn new(max_size: usize) -> Self {
        Self {
            fwd: 0,
            rc: 0,
            valid_len: 0,
            max_size,
            heap: BinaryHeap::with_capacity(max_size + 1),
            seen: HashSet::with_capacity(max_size + 1),
        }
    }

    pub fn update_seq(&mut self, bytes: &[u8]) {
        if self.max_size == 0 {
            return;
        }
        for &b in bytes {
            if b == b'\n' || b == b'\r' {
                continue;
            }
            let Some(code) = encode_base(b) else {
                self.fwd = 0;
                self.rc = 0;
                self.valid_len = 0;
                continue;
            };
            self.fwd = ((self.fwd << 2) | code) & KMER_MASK;
            self.rc = (self.rc >> 2) | ((3 - code) << RC_SHIFT);
            if self.valid_len < SKETCH_K {
                self.valid_len += 1;
            }
            if self.valid_len == SKETCH_K {
                let canon = self.fwd.min(self.rc);
                let h = splitmix64(canon);
                if self.heap.len() == self.max_size {
                    if let Some(&top) = self.heap.peek() {
                        if h >= top {
                            continue;
                        }
                    }
                }
                if self.seen.insert(h) {
                    self.heap.push(h);
                    if self.heap.len() > self.max_size {
                        if let Some(removed) = self.heap.pop() {
                            self.seen.remove(&removed);
                        }
                    }
                }
            }
        }
    }

    pub fn finalize(self) -> Vec<u64> {
        let mut out: Vec<u64> = self.heap.into_vec();
        out.sort_unstable();
        out
    }
}

pub fn sketch_sequence(bytes: &[u8]) -> Vec<u64> {
    let mut s = KmerSketcher::default();
    s.update_seq(bytes);
    s.finalize()
}

pub fn jaccard_similarity(a: &[u64], b: &[u64]) -> Option<f64> {
    if a.is_empty() || b.is_empty() {
        return None;
    }
    let k = a.len().min(b.len());
    let mut i = 0usize;
    let mut j = 0usize;
    let mut seen_union = 0usize;
    let mut shared = 0usize;
    let mut last: Option<u64> = None;

    while seen_union < k && (i < a.len() || j < b.len()) {
        let (val, in_both) = match (a.get(i), b.get(j)) {
            (Some(&va), Some(&vb)) if va == vb => {
                i += 1;
                j += 1;
                (va, true)
            }
            (Some(&va), Some(&vb)) if va < vb => {
                i += 1;
                (va, false)
            }
            (Some(_), Some(&vb)) => {
                j += 1;
                (vb, false)
            }
            (Some(&va), None) => {
                i += 1;
                (va, false)
            }
            (None, Some(&vb)) => {
                j += 1;
                (vb, false)
            }
            (None, None) => break,
        };
        if last == Some(val) {
            continue;
        }
        last = Some(val);
        seen_union += 1;
        if in_both {
            shared += 1;
        }
    }
    if seen_union == 0 {
        return None;
    }
    Some(shared as f64 / seen_union as f64)
}

pub fn mash_ani_pct(jaccard: f64, k: usize) -> f64 {
    if jaccard <= 0.0 || k == 0 {
        return 0.0;
    }
    if jaccard >= 1.0 {
        return 100.0;
    }
    let d = -((2.0 * jaccard) / (1.0 + jaccard)).ln() / (k as f64);
    ((1.0 - d).clamp(0.0, 1.0)) * 100.0
}

pub fn merge_sketches(sketches: &[&[u64]], max_size: usize) -> Vec<u64> {
    if max_size == 0 || sketches.is_empty() {
        return Vec::new();
    }
    let mut heap: BinaryHeap<u64> = BinaryHeap::with_capacity(max_size + 1);
    let mut seen: HashSet<u64> = HashSet::with_capacity(max_size + 1);
    for sk in sketches {
        for &h in *sk {
            if heap.len() == max_size {
                if let Some(&top) = heap.peek() {
                    if h >= top {
                        break;
                    }
                }
            }
            if seen.insert(h) {
                heap.push(h);
                if heap.len() > max_size {
                    if let Some(removed) = heap.pop() {
                        seen.remove(&removed);
                    }
                }
            }
        }
    }
    let mut out = heap.into_vec();
    out.sort_unstable();
    out
}
