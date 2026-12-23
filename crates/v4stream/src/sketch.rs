use std::collections::{BinaryHeap, HashSet};

use crate::chunker::RecordChunk;

pub const SKETCH_K: usize = 31;
pub const SKETCH_SIZE: usize = 256;
pub const SKETCH_PREFIX_LEN: usize = SKETCH_K - 1;

const KMER_MASK: u64 = (1u64 << (SKETCH_K * 2)) - 1;
const RC_SHIFT: u32 = ((SKETCH_K - 1) * 2) as u32;

const fn build_base_lut() -> [u8; 256] {
    let mut lut = [5u8; 256];
    lut[b'A' as usize] = 0;
    lut[b'a' as usize] = 0;
    lut[b'C' as usize] = 1;
    lut[b'c' as usize] = 1;
    lut[b'G' as usize] = 2;
    lut[b'g' as usize] = 2;
    lut[b'T' as usize] = 3;
    lut[b't' as usize] = 3;
    lut[b'\n' as usize] = 4;
    lut[b'\r' as usize] = 4;
    lut
}

const BASE_LUT: [u8; 256] = build_base_lut();

#[inline(always)]
const fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

#[inline]
pub(crate) fn push_sketch_tail(tail: &mut Vec<u8>, bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    let mut tmp = [0u8; SKETCH_PREFIX_LEN];
    let mut n = 0usize;
    for &b in bytes.iter().rev() {
        if b == b'\n' || b == b'\r' {
            continue;
        }
        tmp[n] = b;
        n += 1;
        if n == SKETCH_PREFIX_LEN {
            break;
        }
    }
    if n == 0 {
        return;
    }
    if n == SKETCH_PREFIX_LEN {
        tail.clear();
        for &b in tmp[..n].iter().rev() {
            tail.push(b);
        }
    } else {
        let keep = SKETCH_PREFIX_LEN.saturating_sub(n);
        if tail.len() > keep {
            let drop_cnt = tail.len() - keep;
            tail.drain(..drop_cnt);
        }
        for &b in tmp[..n].iter().rev() {
            tail.push(b);
        }
    }
}

#[derive(Debug, Clone)]
pub struct KmerSketcher {
    fwd: u64,
    rc: u64,
    valid_len: usize,
    max_size: usize,
    threshold: u64,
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
            threshold: u64::MAX,
            heap: BinaryHeap::with_capacity(max_size + 1),
            seen: HashSet::with_capacity(max_size + 1),
        }
    }

    pub fn update_seq(&mut self, bytes: &[u8]) {
        if self.max_size == 0 {
            return;
        }
        let mut fwd = self.fwd;
        let mut rc = self.rc;
        let mut valid_len = self.valid_len;
        let mut threshold = self.threshold;
        let max_size = self.max_size;

        for &b in bytes {
            let code = BASE_LUT[b as usize];
            if code >= 4 {
                if code == 5 {
                    fwd = 0;
                    rc = 0;
                    valid_len = 0;
                }
                continue;
            }
            let c = u64::from(code);
            fwd = ((fwd << 2) | c) & KMER_MASK;
            rc = (rc >> 2) | ((3 - c) << RC_SHIFT);
            if valid_len < SKETCH_K {
                valid_len += 1;
                if valid_len < SKETCH_K {
                    continue;
                }
            }
            let canon = fwd.min(rc);
            let h = splitmix64(canon);
            if h >= threshold {
                continue;
            }
            if self.seen.insert(h) {
                self.heap.push(h);
                if self.heap.len() > max_size {
                    if let Some(removed) = self.heap.pop() {
                        self.seen.remove(&removed);
                    }
                }
                if self.heap.len() == max_size {
                    if let Some(&top) = self.heap.peek() {
                        threshold = top;
                    }
                }
            }
        }

        self.fwd = fwd;
        self.rc = rc;
        self.valid_len = valid_len;
        self.threshold = threshold;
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

pub fn merge_into_sketch(dst: &mut Vec<u64>, src: &[u64], max_size: usize) {
    if src.is_empty() || max_size == 0 {
        return;
    }
    if dst.is_empty() {
        let take = src.len().min(max_size);
        dst.extend_from_slice(&src[..take]);
        return;
    }
    let mut out = Vec::with_capacity((dst.len() + src.len()).min(max_size));
    let mut i = 0usize;
    let mut j = 0usize;
    while out.len() < max_size && (i < dst.len() || j < src.len()) {
        let val = match (dst.get(i), src.get(j)) {
            (Some(&a), Some(&b)) if a == b => {
                i += 1;
                j += 1;
                a
            }
            (Some(&a), Some(&b)) if a < b => {
                i += 1;
                a
            }
            (Some(_), Some(&b)) => {
                j += 1;
                b
            }
            (Some(&a), None) => {
                i += 1;
                a
            }
            (None, Some(&b)) => {
                j += 1;
                b
            }
            (None, None) => break,
        };
        if out.last() != Some(&val) {
            out.push(val);
        }
    }
    *dst = out;
}

pub(crate) fn sketch_chunk_records(chunk: &RecordChunk, fastq: bool) -> Vec<(u32, Vec<u64>)> {
    let mut out = Vec::new();
    let bytes = &chunk.bytes;
    if !fastq {
        let first_start = chunk
            .fasta_starts
            .first()
            .map(|&(_, off)| off)
            .unwrap_or(bytes.len());
        if chunk.fasta_continuation && first_start > 0 {
            let mut sk = KmerSketcher::default();
            if !chunk.continuation_sketch_prefix.is_empty() {
                sk.update_seq(&chunk.continuation_sketch_prefix);
            }
            sk.update_seq(&bytes[..first_start]);
            let fin = sk.finalize();
            if !fin.is_empty() {
                out.push((chunk.first_record_index, fin));
            }
        }
        for idx in 0..chunk.fasta_starts.len() {
            let (rec_idx, start) = chunk.fasta_starts[idx];
            let end = chunk
                .fasta_starts
                .get(idx + 1)
                .map(|&(_, off)| off)
                .unwrap_or(bytes.len());
            if start >= end {
                continue;
            }
            let slice = &bytes[start..end];
            let seq = if slice.first() == Some(&b'>') {
                match slice.iter().position(|&b| b == b'\n') {
                    Some(nl) => &slice[nl + 1..],
                    None => continue,
                }
            } else {
                slice
            };
            if seq.is_empty() {
                continue;
            }
            let fin = sketch_sequence(seq);
            if !fin.is_empty() {
                out.push((rec_idx, fin));
            }
        }
    } else {
        for rec in &chunk.records {
            if rec.base_count < 512 {
                continue;
            }
            let start = rec.offset_in_frame as usize;
            let end = start.saturating_add(rec.record_bytes as usize).min(bytes.len());
            if start >= end {
                continue;
            }
            let mut lines = bytes[start..end].split(|&b| b == b'\n');
            let _ = lines.next();
            if let Some(seq) = lines.next() {
                let fin = sketch_sequence(seq);
                if !fin.is_empty() {
                    out.push((rec.record_index, fin));
                }
            }
        }
    }
    out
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
    let mut threshold = u64::MAX;
    for sk in sketches {
        for &h in *sk {
            if h >= threshold {
                break;
            }
            if seen.insert(h) {
                heap.push(h);
                if heap.len() > max_size {
                    if let Some(removed) = heap.pop() {
                        seen.remove(&removed);
                    }
                }
                if heap.len() == max_size {
                    if let Some(&top) = heap.peek() {
                        threshold = top;
                    }
                }
            }
        }
    }
    let mut out = heap.into_vec();
    out.sort_unstable();
    out
}
