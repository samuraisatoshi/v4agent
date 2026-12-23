use std::io::Write;

use sha2::{Digest, Sha256};
use v4proto::container::v1::{
    FrameEntry, FrameKind, OntologicalDeltaSummary, RecordIndexEntry, SequenceFormat, V4FooterIndex,
};
use v4proto::{canonicalize_footer, encode_footer_with_trailer, read_footer_from_archive};

use crate::engine::CompressOptions;
use crate::error::StreamError;

pub const PAIRED_MAGIC: [u8; 8] = *b"V4ZPAIR1";
pub const PAIRED_HEADER_BYTES: usize = 48;

struct FastqRecord {
    header: Vec<u8>,
    seq: Vec<u8>,
    sep: Vec<u8>,
    qual: Vec<u8>,
    line_ends: [u8; 4],
}

fn split_line_and_ending(raw: &[u8], pos: &mut usize) -> Result<(Vec<u8>, u8), StreamError> {
    if *pos >= raw.len() {
        return Err(StreamError::Format("unexpected end of FASTQ record".to_string()));
    }
    let start = *pos;
    while *pos < raw.len() && raw[*pos] != b'\n' {
        *pos += 1;
    }
    let mut content_end = *pos;
    let mut ending = 0u8;
    if *pos < raw.len() && raw[*pos] == b'\n' {
        if content_end > start && raw[content_end - 1] == b'\r' {
            content_end -= 1;
            ending = 2;
        } else {
            ending = 1;
        }
        *pos += 1;
    }
    Ok((raw[start..content_end].to_vec(), ending))
}

fn parse_fastq_records(raw: &[u8]) -> Result<Vec<FastqRecord>, StreamError> {
    let mut records = Vec::new();
    let mut pos = 0usize;
    while pos < raw.len() {
        let (header, e0) = split_line_and_ending(raw, &mut pos)?;
        if header.first() != Some(&b'@') || header.len() <= 1 {
            return Err(StreamError::Format("invalid FASTQ header in paired input".to_string()));
        }
        let (seq, e1) = split_line_and_ending(raw, &mut pos)?;
        let (sep, e2) = split_line_and_ending(raw, &mut pos)?;
        if sep.first() != Some(&b'+') {
            return Err(StreamError::Format("invalid FASTQ separator in paired input".to_string()));
        }
        let (qual, e3) = split_line_and_ending(raw, &mut pos)?;
        if seq.len() != qual.len() {
            return Err(StreamError::Format(
                "FASTQ sequence and quality lengths differ".to_string(),
            ));
        }
        records.push(FastqRecord {
            header,
            seq,
            sep,
            qual,
            line_ends: [e0, e1, e2, e3],
        });
    }
    Ok(records)
}

fn complement_ascii_base(b: u8) -> u8 {
    match b {
        b'A' => b'T',
        b'C' => b'G',
        b'G' => b'C',
        b'T' => b'A',
        b'a' => b't',
        b'c' => b'g',
        b'g' => b'c',
        b't' => b'a',
        other => other,
    }
}

fn reverse_complement_ascii(seq: &[u8]) -> Vec<u8> {
    seq.iter().rev().map(|&b| complement_ascii_base(b)).collect()
}

fn find_rc_overlap(r1_seq: &[u8], r2_seq: &[u8]) -> Option<(u32, u32)> {
    const MIN_OVERLAP: usize = 12;
    if r1_seq.len() < MIN_OVERLAP || r2_seq.len() < MIN_OVERLAP {
        return None;
    }
    let rc1 = reverse_complement_ascii(r1_seq);
    let max_k = rc1.len().min(r2_seq.len());
    for k in (MIN_OVERLAP..=max_k).rev() {
        let rc_start = rc1.len() - k;
        if rc1[rc_start..] == r2_seq[..k] {
            return Some((rc_start as u32, k as u32));
        }
    }
    if r2_seq.len() >= MIN_OVERLAP && rc1.len() >= r2_seq.len() {
        if let Some(pos) = rc1.windows(r2_seq.len()).position(|w| w == r2_seq) {
            return Some((pos as u32, r2_seq.len() as u32));
        }
    }
    None
}

fn write_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn write_bytes_len_prefixed(buf: &mut Vec<u8>, data: &[u8]) {
    write_u32(buf, data.len() as u32);
    buf.extend_from_slice(data);
}

fn read_u32_cursor(data: &[u8], pos: &mut usize) -> Result<u32, StreamError> {
    if *pos + 4 > data.len() {
        return Err(StreamError::Format("truncated paired payload u32".to_string()));
    }
    let v = u32::from_le_bytes([data[*pos], data[*pos + 1], data[*pos + 2], data[*pos + 3]]);
    *pos += 4;
    Ok(v)
}

fn read_len_prefixed(data: &[u8], pos: &mut usize) -> Result<Vec<u8>, StreamError> {
    let len = read_u32_cursor(data, pos)? as usize;
    if *pos + len > data.len() {
        return Err(StreamError::Format("truncated paired payload slice".to_string()));
    }
    let out = data[*pos..*pos + len].to_vec();
    *pos += len;
    Ok(out)
}

fn emit_line_ending(out: &mut Vec<u8>, code: u8) {
    if code == 2 {
        out.push(b'\r');
        out.push(b'\n');
    } else if code == 1 {
        out.push(b'\n');
    }
}

fn first_accession(header: &[u8]) -> String {
    let s = String::from_utf8_lossy(header);
    s.strip_prefix('@')
        .unwrap_or(&s)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_string()
}

pub fn compress_paired_fastq<W: Write>(
    r1: &[u8],
    r2: &[u8],
    mut writer: W,
    _opts: &CompressOptions,
) -> Result<V4FooterIndex, StreamError> {
    let recs1 = parse_fastq_records(r1)?;
    let recs2 = parse_fastq_records(r2)?;
    if recs1.len() != recs2.len() {
        return Err(StreamError::Format(format!(
            "paired R1 ({}) and R2 ({}) read counts differ",
            recs1.len(),
            recs2.len()
        )));
    }

    let mut raw_payload = Vec::with_capacity((r1.len() + r2.len()) / 2 + 64);
    let mut record_entries = Vec::with_capacity(recs1.len() * 2);
    let mut total_dna_bases = 0u64;
    let mut r1_offset = 0u64;
    let mut r2_offset = 0u64;

    for (pair_idx, (a, b)) in recs1.iter().zip(recs2.iter()).enumerate() {
        let lcp_len = a
            .header
            .iter()
            .zip(b.header.iter())
            .take_while(|(x, y)| x == y)
            .count();

        write_bytes_len_prefixed(&mut raw_payload, &a.header);
        write_bytes_len_prefixed(&mut raw_payload, &a.seq);
        write_bytes_len_prefixed(&mut raw_payload, &a.sep);
        write_bytes_len_prefixed(&mut raw_payload, &a.qual);
        raw_payload.extend_from_slice(&a.line_ends);

        write_u32(&mut raw_payload, lcp_len as u32);
        write_bytes_len_prefixed(&mut raw_payload, &b.header[lcp_len..]);
        if let Some((rc_off, ov_len)) = find_rc_overlap(&a.seq, &b.seq) {
            raw_payload.push(1);
            write_u32(&mut raw_payload, rc_off);
            write_u32(&mut raw_payload, ov_len);
            write_bytes_len_prefixed(&mut raw_payload, &b.seq[ov_len as usize..]);
        } else {
            raw_payload.push(0);
            write_bytes_len_prefixed(&mut raw_payload, &b.seq);
        }
        write_bytes_len_prefixed(&mut raw_payload, &b.sep);
        write_bytes_len_prefixed(&mut raw_payload, &b.qual);
        raw_payload.extend_from_slice(&b.line_ends);

        let a_bytes = (a.header.len()
            + a.seq.len()
            + a.sep.len()
            + a.qual.len()
            + a.line_ends.iter().map(|&e| usize::from(e)).sum::<usize>()) as u64;
        let b_bytes = (b.header.len()
            + b.seq.len()
            + b.sep.len()
            + b.qual.len()
            + b.line_ends.iter().map(|&e| usize::from(e)).sum::<usize>()) as u64;

        record_entries.push(RecordIndexEntry {
            record_index: (pair_idx * 2) as u32,
            accession: first_accession(&a.header),
            header: String::from_utf8_lossy(&a.header).into_owned(),
            first_frame_index: 0,
            frame_span: 1,
            offset_in_first_frame: r1_offset,
            record_bytes: a_bytes,
            base_count: a.seq.len() as u64,
            mate_pair_group: pair_idx as u32,
            mate_role: 1,
            kmer_sketch: Vec::new(),
        });
        record_entries.push(RecordIndexEntry {
            record_index: (pair_idx * 2 + 1) as u32,
            accession: first_accession(&b.header),
            header: String::from_utf8_lossy(&b.header).into_owned(),
            first_frame_index: 0,
            frame_span: 1,
            offset_in_first_frame: r2_offset,
            record_bytes: b_bytes,
            base_count: b.seq.len() as u64,
            mate_pair_group: pair_idx as u32,
            mate_role: 2,
            kmer_sketch: Vec::new(),
        });
        r1_offset += a_bytes;
        r2_offset += b_bytes;
        total_dna_bases += (a.seq.len() + b.seq.len()) as u64;
    }

    let compressed_payload =
        zstd::bulk::compress(&raw_payload, 3).map_err(|e| StreamError::Codec(e.to_string()))?;

    let mut frame = Vec::with_capacity(PAIRED_HEADER_BYTES + compressed_payload.len());
    frame.extend_from_slice(&PAIRED_MAGIC);
    frame.extend_from_slice(&(r1.len() as u64).to_le_bytes());
    frame.extend_from_slice(&(r2.len() as u64).to_le_bytes());
    frame.extend_from_slice(&(recs1.len() as u64).to_le_bytes());
    frame.extend_from_slice(&(compressed_payload.len() as u64).to_le_bytes());
    frame.extend_from_slice(&v4proto::crc32(r1).to_le_bytes());
    frame.extend_from_slice(&v4proto::crc32(r2).to_le_bytes());
    frame.extend_from_slice(&compressed_payload);

    writer.write_all(&frame)?;

    let mut hasher = Sha256::new();
    hasher.update(r1);
    hasher.update(r2);
    let archive_sha256 = hasher.finalize().to_vec();

    let total_orig = (r1.len() + r2.len()) as u64;
    let frame_len = frame.len() as u64;
    let onto = OntologicalDeltaSummary {
        total_bases: total_dna_bases,
        literal_bases: total_dna_bases,
        dna_strategy: 6,
        ..Default::default()
    };

    let mut footer = V4FooterIndex {
        schema_version: 1,
        sequence_format: SequenceFormat::PairedFastq as i32,
        total_original_bytes: total_orig,
        total_compressed_frame_bytes: frame_len,
        total_dna_bases,
        archive_sha256,
        frames: vec![FrameEntry {
            frame_index: 0,
            byte_offset: 0,
            compressed_bytes: frame_len,
            original_bytes: total_orig,
            dna_bases: total_dna_bases,
            original_crc32: v4proto::crc32(&raw_payload),
            frame_version: 5,
            kind: FrameKind::Independent as i32,
            has_founder: false,
            founder_frame_index: 0,
            fasta_continuation: false,
            first_record_index: 0,
            record_count: record_entries.len() as u32,
            ontology: Some(onto.clone()),
            original_sha256: Sha256::digest(&raw_payload).to_vec(),
            sequence_sha256: Sha256::digest(&raw_payload).to_vec(),
        }],
        records: record_entries,
        tag_postings: Vec::new(),
        archive_ontology: Some(onto),
    };
    canonicalize_footer(&mut footer);
    let footer_and_trailer = encode_footer_with_trailer(&footer, frame_len);
    writer.write_all(&footer_and_trailer)?;
    writer.flush()?;

    Ok(footer)
}

pub fn decompress_paired_fastq(archive: &[u8]) -> Result<(Vec<u8>, Vec<u8>), StreamError> {
    if archive.len() < PAIRED_HEADER_BYTES || archive[0..8] != PAIRED_MAGIC {
        return Err(StreamError::Format("invalid V4ZPAIR1 archive".to_string()));
    }
    let (_, footer) = read_footer_from_archive(archive)?;
    if footer.sequence_format != SequenceFormat::PairedFastq as i32 {
        return Err(StreamError::Format("archive is not PairedFastq".to_string()));
    }
    let r1_len = u64::from_le_bytes(archive[8..16].try_into().unwrap()) as usize;
    let r2_len = u64::from_le_bytes(archive[16..24].try_into().unwrap()) as usize;
    let pair_count = u64::from_le_bytes(archive[24..32].try_into().unwrap()) as usize;
    let payload_len = u64::from_le_bytes(archive[32..40].try_into().unwrap()) as usize;
    let r1_crc = u32::from_le_bytes(archive[40..44].try_into().unwrap());
    let r2_crc = u32::from_le_bytes(archive[44..48].try_into().unwrap());

    let frame_end = PAIRED_HEADER_BYTES + payload_len;
    if frame_end > archive.len() {
        return Err(StreamError::Format("truncated V4ZPAIR1 payload".to_string()));
    }
    let max_raw = (r1_len + r2_len).saturating_add(pair_count * 64 + 64);
    let raw_payload = zstd::bulk::decompress(&archive[PAIRED_HEADER_BYTES..frame_end], max_raw)
        .map_err(|e| StreamError::Codec(e.to_string()))?;

    let mut pos = 0usize;
    let mut r1_out = Vec::with_capacity(r1_len);
    let mut r2_out = Vec::with_capacity(r2_len);

    for _ in 0..pair_count {
        let a_hdr = read_len_prefixed(&raw_payload, &mut pos)?;
        let a_seq = read_len_prefixed(&raw_payload, &mut pos)?;
        let a_sep = read_len_prefixed(&raw_payload, &mut pos)?;
        let a_qual = read_len_prefixed(&raw_payload, &mut pos)?;
        if pos + 4 > raw_payload.len() {
            return Err(StreamError::Format("truncated R1 endings".to_string()));
        }
        let a_ends = &raw_payload[pos..pos + 4];
        pos += 4;

        r1_out.extend_from_slice(&a_hdr);
        emit_line_ending(&mut r1_out, a_ends[0]);
        r1_out.extend_from_slice(&a_seq);
        emit_line_ending(&mut r1_out, a_ends[1]);
        r1_out.extend_from_slice(&a_sep);
        emit_line_ending(&mut r1_out, a_ends[2]);
        r1_out.extend_from_slice(&a_qual);
        emit_line_ending(&mut r1_out, a_ends[3]);

        let lcp_len = read_u32_cursor(&raw_payload, &mut pos)? as usize;
        if lcp_len > a_hdr.len() {
            return Err(StreamError::Format("invalid R2 header LCP".to_string()));
        }
        let b_hdr_suffix = read_len_prefixed(&raw_payload, &mut pos)?;
        if pos >= raw_payload.len() {
            return Err(StreamError::Format("truncated R2 overlap mode".to_string()));
        }
        let mode = raw_payload[pos];
        pos += 1;
        let b_seq = if mode == 1 {
            let rc_off = read_u32_cursor(&raw_payload, &mut pos)? as usize;
            let ov_len = read_u32_cursor(&raw_payload, &mut pos)? as usize;
            let tail = read_len_prefixed(&raw_payload, &mut pos)?;
            let rc1 = reverse_complement_ascii(&a_seq);
            if rc_off + ov_len > rc1.len() {
                return Err(StreamError::Format("invalid R2 overlap range".to_string()));
            }
            let mut s = Vec::with_capacity(ov_len + tail.len());
            s.extend_from_slice(&rc1[rc_off..rc_off + ov_len]);
            s.extend_from_slice(&tail);
            s
        } else {
            read_len_prefixed(&raw_payload, &mut pos)?
        };
        let b_sep = read_len_prefixed(&raw_payload, &mut pos)?;
        let b_qual = read_len_prefixed(&raw_payload, &mut pos)?;
        if pos + 4 > raw_payload.len() {
            return Err(StreamError::Format("truncated R2 endings".to_string()));
        }
        let b_ends = &raw_payload[pos..pos + 4];
        pos += 4;

        r2_out.extend_from_slice(&a_hdr[..lcp_len]);
        r2_out.extend_from_slice(&b_hdr_suffix);
        emit_line_ending(&mut r2_out, b_ends[0]);
        r2_out.extend_from_slice(&b_seq);
        emit_line_ending(&mut r2_out, b_ends[1]);
        r2_out.extend_from_slice(&b_sep);
        emit_line_ending(&mut r2_out, b_ends[2]);
        r2_out.extend_from_slice(&b_qual);
        emit_line_ending(&mut r2_out, b_ends[3]);
    }

    if r1_out.len() != r1_len || v4proto::crc32(&r1_out) != r1_crc {
        return Err(StreamError::Codec("paired R1 checksum mismatch".to_string()));
    }
    if r2_out.len() != r2_len || v4proto::crc32(&r2_out) != r2_crc {
        return Err(StreamError::Codec("paired R2 checksum mismatch".to_string()));
    }

    Ok((r1_out, r2_out))
}
