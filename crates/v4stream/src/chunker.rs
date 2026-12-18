use std::io::{BufRead, BufReader, Chain, Cursor, Read};

use flate2::read::MultiGzDecoder;
use sha2::{Digest, Sha256};

use crate::error::StreamError;

#[derive(Debug, Clone)]
pub struct RecordMeta {
    pub record_index: u32,
    pub accession: String,
    pub header: String,
    pub offset_in_frame: u64,
    pub record_bytes: u64,
    pub base_count: u64,
    pub tags: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct RecordChunk {
    pub bytes: Vec<u8>,
    pub records: Vec<RecordMeta>,
    pub total_bases: u64,
}

type ChainedReader<R> = Chain<Cursor<Vec<u8>>, R>;

pub enum TransparentReader<R: Read> {
    Plain(BufReader<ChainedReader<R>>),
    Gzip(BufReader<MultiGzDecoder<ChainedReader<R>>>),
    Zstd(BufReader<zstd::stream::read::Decoder<'static, BufReader<ChainedReader<R>>>>),
}

impl<R: Read> TransparentReader<R> {
    pub fn new(mut inner: R) -> Result<Self, StreamError> {
        let mut head = [0u8; 4];
        let mut read = 0usize;
        while read < 4 {
            let n = inner.read(&mut head[read..])?;
            if n == 0 {
                break;
            }
            read += n;
        }
        let prefix = head[..read].to_vec();
        let chained = Cursor::new(prefix).chain(inner);
        if read >= 2 && head[0] == 0x1f && head[1] == 0x8b {
            Ok(Self::Gzip(BufReader::with_capacity(
                64 * 1024,
                MultiGzDecoder::new(chained),
            )))
        } else if read >= 4 && head == [0x28, 0xb5, 0x2f, 0xfd] {
            let dec = zstd::stream::read::Decoder::new(chained)
                .map_err(|e| StreamError::Codec(e.to_string()))?;
            Ok(Self::Zstd(BufReader::with_capacity(64 * 1024, dec)))
        } else {
            Ok(Self::Plain(BufReader::with_capacity(64 * 1024, chained)))
        }
    }
}

impl<R: Read> Read for TransparentReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(r) => r.read(buf),
            Self::Gzip(r) => r.read(buf),
            Self::Zstd(r) => r.read(buf),
        }
    }
}

impl<R: Read> BufRead for TransparentReader<R> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        match self {
            Self::Plain(r) => r.fill_buf(),
            Self::Gzip(r) => r.fill_buf(),
            Self::Zstd(r) => r.fill_buf(),
        }
    }

    fn consume(&mut self, amt: usize) {
        match self {
            Self::Plain(r) => r.consume(amt),
            Self::Gzip(r) => r.consume(amt),
            Self::Zstd(r) => r.consume(amt),
        }
    }
}

pub(crate) fn line_content(line: &[u8]) -> &[u8] {
    let mut end = line.len();
    if end > 0 && line[end - 1] == b'\n' {
        end -= 1;
    }
    if end > 0 && line[end - 1] == b'\r' {
        end -= 1;
    }
    &line[..end]
}

pub(crate) fn parse_header_metadata(header_line: &[u8]) -> (String, String, Vec<(String, String)>) {
    let content = line_content(header_line);
    let text = String::from_utf8_lossy(content).into_owned();
    let stripped = text
        .strip_prefix('>')
        .or_else(|| text.strip_prefix('@'))
        .unwrap_or(&text)
        .trim_start();
    let accession = stripped
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_string();

    let mut tags = Vec::new();
    let mut rest = text.as_str();
    while let Some(open) = rest.find('[') {
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find(']') else {
            break;
        };
        let inside = &after_open[..close];
        if let Some(eq) = inside.find('=') {
            let key = inside[..eq].trim();
            let val = inside[eq + 1..].trim();
            if !key.is_empty() && !val.is_empty() {
                tags.push((key.to_string(), val.to_string()));
            }
        }
        rest = &after_open[close + 1..];
    }

    (accession, text, tags)
}

pub fn chunk_records<R: Read>(
    reader: R,
    fastq: bool,
    target_frame_bytes: usize,
) -> Result<(Vec<RecordChunk>, Vec<u8>, u64), StreamError> {
    if target_frame_bytes == 0 {
        return Err(StreamError::InvalidArgument(
            "frame_size_bytes must be greater than zero".to_string(),
        ));
    }

    let mut tr = TransparentReader::new(reader)?;
    let mut hasher = Sha256::new();
    let mut total_original_bytes = 0u64;
    let mut chunks: Vec<RecordChunk> = Vec::new();

    let mut cur_bytes: Vec<u8> = Vec::new();
    let mut cur_records: Vec<RecordMeta> = Vec::new();
    let mut cur_bases = 0u64;
    let mut next_record_index = 0u32;

    let flush_chunk = |chunks: &mut Vec<RecordChunk>,
                       cur_bytes: &mut Vec<u8>,
                       cur_records: &mut Vec<RecordMeta>,
                       cur_bases: &mut u64| {
        if !cur_bytes.is_empty() {
            chunks.push(RecordChunk {
                bytes: std::mem::take(cur_bytes),
                records: std::mem::take(cur_records),
                total_bases: *cur_bases,
            });
            *cur_bases = 0;
        }
    };

    if !fastq {
        let mut pending_rec_bytes: Vec<u8> = Vec::new();
        let mut pending_header: Vec<u8> = Vec::new();
        let mut pending_bases = 0u64;

        let commit_fasta_record = |chunks: &mut Vec<RecordChunk>,
                                   cur_bytes: &mut Vec<u8>,
                                   cur_records: &mut Vec<RecordMeta>,
                                   cur_bases: &mut u64,
                                   next_record_index: &mut u32,
                                   rec_bytes: &mut Vec<u8>,
                                   header_bytes: &mut Vec<u8>,
                                   rec_bases: &mut u64| {
            if rec_bytes.is_empty() {
                return;
            }
            if !cur_bytes.is_empty() && cur_bytes.len() + rec_bytes.len() > target_frame_bytes {
                flush_chunk(chunks, cur_bytes, cur_records, cur_bases);
            }
            let (accession, header, tags) = parse_header_metadata(header_bytes);
            let offset_in_frame = cur_bytes.len() as u64;
            let record_len = rec_bytes.len() as u64;
            cur_bytes.extend_from_slice(rec_bytes);
            cur_records.push(RecordMeta {
                record_index: *next_record_index,
                accession,
                header,
                offset_in_frame,
                record_bytes: record_len,
                base_count: *rec_bases,
                tags,
            });
            *cur_bases += *rec_bases;
            *next_record_index += 1;
            rec_bytes.clear();
            header_bytes.clear();
            *rec_bases = 0;
        };

        let mut line = Vec::new();
        loop {
            line.clear();
            let n = tr.read_until(b'\n', &mut line)?;
            if n == 0 {
                break;
            }
            hasher.update(&line);
            total_original_bytes += line.len() as u64;

            if line.first() == Some(&b'>') {
                commit_fasta_record(
                    &mut chunks,
                    &mut cur_bytes,
                    &mut cur_records,
                    &mut cur_bases,
                    &mut next_record_index,
                    &mut pending_rec_bytes,
                    &mut pending_header,
                    &mut pending_bases,
                );
                pending_header.extend_from_slice(&line);
                pending_rec_bytes.extend_from_slice(&line);
            } else {
                if pending_header.is_empty() {
                    return Err(StreamError::Format(
                        "FASTA stream must begin with '>' header".to_string(),
                    ));
                }
                pending_bases += line_content(&line).len() as u64;
                pending_rec_bytes.extend_from_slice(&line);
            }
        }

        commit_fasta_record(
            &mut chunks,
            &mut cur_bytes,
            &mut cur_records,
            &mut cur_bases,
            &mut next_record_index,
            &mut pending_rec_bytes,
            &mut pending_header,
            &mut pending_bases,
        );
    } else {
        let mut h_line = Vec::new();
        let mut s_line = Vec::new();
        let mut p_line = Vec::new();
        let mut q_line = Vec::new();

        loop {
            h_line.clear();
            let nh = tr.read_until(b'\n', &mut h_line)?;
            if nh == 0 {
                break;
            }
            if h_line.first() != Some(&b'@') || line_content(&h_line).len() <= 1 {
                return Err(StreamError::Format("invalid FASTQ header line".to_string()));
            }
            s_line.clear();
            if tr.read_until(b'\n', &mut s_line)? == 0 {
                return Err(StreamError::Format("truncated FASTQ sequence line".to_string()));
            }
            p_line.clear();
            if tr.read_until(b'\n', &mut p_line)? == 0 {
                return Err(StreamError::Format("truncated FASTQ separator line".to_string()));
            }
            if p_line.first() != Some(&b'+') {
                return Err(StreamError::Format("invalid FASTQ separator line".to_string()));
            }
            q_line.clear();
            if tr.read_until(b'\n', &mut q_line)? == 0 {
                return Err(StreamError::Format("truncated FASTQ quality line".to_string()));
            }
            let seq_len = line_content(&s_line).len();
            let qual_len = line_content(&q_line).len();
            if seq_len != qual_len {
                return Err(StreamError::Format(
                    "FASTQ sequence and quality lengths differ".to_string(),
                ));
            }

            let rec_len = h_line.len() + s_line.len() + p_line.len() + q_line.len();
            hasher.update(&h_line);
            hasher.update(&s_line);
            hasher.update(&p_line);
            hasher.update(&q_line);
            total_original_bytes += rec_len as u64;

            if !cur_bytes.is_empty() && cur_bytes.len() + rec_len > target_frame_bytes {
                flush_chunk(&mut chunks, &mut cur_bytes, &mut cur_records, &mut cur_bases);
            }

            let (accession, header, tags) = parse_header_metadata(&h_line);
            let offset_in_frame = cur_bytes.len() as u64;
            cur_bytes.extend_from_slice(&h_line);
            cur_bytes.extend_from_slice(&s_line);
            cur_bytes.extend_from_slice(&p_line);
            cur_bytes.extend_from_slice(&q_line);

            let bases = seq_len as u64;
            cur_records.push(RecordMeta {
                record_index: next_record_index,
                accession,
                header,
                offset_in_frame,
                record_bytes: rec_len as u64,
                base_count: bases,
                tags,
            });
            cur_bases += bases;
            next_record_index += 1;
        }
    }

    flush_chunk(&mut chunks, &mut cur_bytes, &mut cur_records, &mut cur_bases);
    let sha256 = hasher.finalize().to_vec();
    Ok((chunks, sha256, total_original_bytes))
}
