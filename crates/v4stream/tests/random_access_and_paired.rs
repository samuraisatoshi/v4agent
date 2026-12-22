use std::cell::RefCell;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ClientConfig, RootCertStore, ServerConfig, ServerConnection, StreamOwned};
use v4proto::container::v1::SequenceFormat;
use v4stream::{
    compress_paired_fastq, compress_stream, decompress_paired_fastq, ByteRangeSource,
    CompressOptions, CompressionProfile, HttpRangeSource, IndexedArchive, MemoryRangeSource,
    StreamError,
};

struct RecordingSource {
    inner: MemoryRangeSource,
    reads: RefCell<Vec<(u64, u64)>>,
}

impl RecordingSource {
    fn new(data: Vec<u8>) -> Self {
        Self {
            inner: MemoryRangeSource::new(data),
            reads: RefCell::new(Vec::new()),
        }
    }
}

impl ByteRangeSource for RecordingSource {
    fn total_len(&self) -> Result<u64, StreamError> {
        self.inner.total_len()
    }

    fn read_range(&self, offset: u64, len: u64) -> Result<Vec<u8>, StreamError> {
        self.reads.borrow_mut().push((offset, len));
        self.inner.read_range(offset, len)
    }
}

fn make_tagged_fasta(count: usize, bases_per_rec: usize) -> (Vec<u8>, Vec<(String, String, Vec<u8>)>) {
    let genes = ["TP53", "BRCA1", "EGFR", "KRAS", "MYC"];
    let mut full = Vec::new();
    let mut expected = Vec::new();
    let motif = b"ACGTACGTTTGCAACCGGTTAAACCCGGGTTT";
    for i in 0..count {
        let acc = format!("ACC_{:04}", i);
        let gene = genes[i % genes.len()];
        let mut rec = format!(">{acc} [gene={gene}] [panel=ACVC]\n").into_bytes();
        for b in 0..bases_per_rec {
            rec.push(motif[(i * 7 + b) % motif.len()]);
        }
        rec.push(b'\n');
        full.extend_from_slice(&rec);
        expected.push((acc, gene.to_string(), rec));
    }
    (full, expected)
}

#[test]
fn footer_query_without_decompressing_dna() {
    let (fasta, _) = make_tagged_fasta(60, 512);
    let mut archive_bytes = Vec::new();
    let opts = CompressOptions {
        fastq: false,
        fast_mode: false,
        profile: CompressionProfile::MaxCompression,
        threads: 2,
        frame_size_bytes: 4096,
        keyframe_interval: 4,
        cdc: false,
    };
    compress_stream(fasta.as_slice(), &mut archive_bytes, &opts).expect("compress");

    let source = RecordingSource::new(archive_bytes);
    let archive = IndexedArchive::open(source).expect("open indexed");
    assert_eq!(archive.source().reads.borrow().len(), 2);

    let brca1 = archive.query_by_tag("gene", "BRCA1");
    assert_eq!(brca1.len(), 12);
    let acc17 = archive.query_by_accession("ACC_0017");
    assert_eq!(acc17.len(), 1);
    assert_eq!(archive.source().reads.borrow().len(), 2);
}

#[test]
fn http_range_fetches_only_trailer_footer_founder_and_target() {
    let (fasta, expected) = make_tagged_fasta(80, 640);
    let mut archive_bytes = Vec::new();
    let opts = CompressOptions {
        fastq: false,
        fast_mode: false,
        profile: CompressionProfile::MaxCompression,
        threads: 2,
        frame_size_bytes: 4096,
        keyframe_interval: 4,
        cdc: false,
    };
    let footer = compress_stream(fasta.as_slice(), &mut archive_bytes, &opts).expect("compress");
    assert!(footer.frames.len() >= 10);

    let target_rec = footer
        .records
        .iter()
        .find(|r| {
            let f = &footer.frames[r.first_frame_index as usize];
            f.has_founder && f.frame_index == 3
        })
        .expect("record in 1-hop delta frame 3")
        .clone();

    let server_data = Arc::new(archive_bytes);
    let fetched_ranges = Arc::new(Mutex::new(Vec::<(u64, u64)>::new()));
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind http test server");
    let addr = listener.local_addr().expect("local addr");

    let server_data_bg = Arc::clone(&server_data);
    let ranges_bg = Arc::clone(&fetched_ranges);
    let stop_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop_flag);

    let handle = thread::spawn(move || {
        while !stop_bg.load(std::sync::atomic::Ordering::Relaxed) {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut req_line = String::new();
            if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                continue;
            }
            let mut range_hdr = None;
            loop {
                let mut h = String::new();
                if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" || h == "\n" {
                    break;
                }
                if let Some((k, v)) = h.split_once(':') {
                    if k.trim().eq_ignore_ascii_case("range") {
                        range_hdr = Some(v.trim().to_string());
                    }
                }
            }
            if req_line.starts_with("HEAD ") {
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                    server_data_bg.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            } else if req_line.starts_with("GET ") {
                if let Some(raw) = range_hdr {
                    let spec = raw.strip_prefix("bytes=").unwrap();
                    let (a, b) = spec.split_once('-').unwrap();
                    let start: usize = a.parse().unwrap();
                    let end: usize = b.parse().unwrap();
                    let slice = &server_data_bg[start..=end];
                    ranges_bg
                        .lock()
                        .unwrap()
                        .push((start as u64, slice.len() as u64));
                    let resp = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{end}/{}\r\nConnection: close\r\n\r\n",
                        slice.len(),
                        server_data_bg.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.write_all(slice);
                }
            }
        }
    });

    let url = format!("http://{addr}/archive.v4z");
    let http_src = HttpRangeSource::connect(&url).expect("connect http range");
    let archive = IndexedArchive::open(http_src).expect("open http archive");
    let extracted = archive
        .extract_record(target_rec.record_index)
        .expect("extract via http range");
    assert_eq!(extracted, expected[target_rec.record_index as usize].2);

    assert_eq!(archive.source().requests_made(), 4);
    let recorded = fetched_ranges.lock().unwrap().clone();
    assert_eq!(recorded.len(), 4);
    let f_founder = &footer.frames[0];
    let f_target = &footer.frames[3];
    let mut got_frames = vec![recorded[2], recorded[3]];
    got_frames.sort();
    let mut want_frames = vec![
        (f_founder.byte_offset, f_founder.compressed_bytes),
        (f_target.byte_offset, f_target.compressed_bytes),
    ];
    want_frames.sort();
    assert_eq!(got_frames, want_frames);
    assert!(archive.source().bytes_fetched() < server_data.len() as u64);

    stop_flag.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = std::net::TcpStream::connect(addr);
    let _ = handle.join();
}

#[test]
fn paired_end_r1_r2_dedup_overlap_and_lossless() {
    let mut r1 = Vec::new();
    let mut r2 = Vec::new();
    let insert_bases = b"ACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGT";
    let qual_r1 = vec![b'I'; 80];
    let qual_r2 = vec![b'H'; 80];

    for i in 0..50 {
        let h1 = format!("@INST1:10:FC99:1:1101:{}:{} 1:N:0:ATCACG\n", 1000 + i, 2000 + i);
        let h2 = format!("@INST1:10:FC99:1:1101:{}:{} 2:N:0:ATCACG\n", 1000 + i, 2000 + i);

        let mut seq1 = Vec::with_capacity(80);
        for k in 0..80 {
            seq1.push(insert_bases[(i + k) % insert_bases.len()]);
        }
        let overlap_rc: Vec<u8> = seq1[20..]
            .iter()
            .rev()
            .map(|&b| match b {
                b'A' => b'T',
                b'C' => b'G',
                b'G' => b'C',
                b'T' => b'A',
                o => o,
            })
            .collect();
        let mut seq2 = overlap_rc;
        seq2.extend_from_slice(b"GGCCAATTGGCCAATTAAAA");

        r1.extend_from_slice(h1.as_bytes());
        r1.extend_from_slice(&seq1);
        r1.extend_from_slice(b"\n+\n");
        r1.extend_from_slice(&qual_r1);
        r1.push(b'\n');

        r2.extend_from_slice(h2.as_bytes());
        r2.extend_from_slice(&seq2);
        r2.extend_from_slice(b"\n+\n");
        r2.extend_from_slice(&qual_r2);
        r2.push(b'\n');
    }

    let mut paired_archive = Vec::new();
    let footer = compress_paired_fastq(&r1, &r2, &mut paired_archive, &CompressOptions::default())
        .expect("compress paired");
    assert_eq!(footer.sequence_format, SequenceFormat::PairedFastq as i32);
    assert_eq!(footer.records.len(), 100);
    assert_eq!(footer.records[0].mate_pair_group, 0);
    assert_eq!(footer.records[0].mate_role, 1);
    assert_eq!(footer.records[1].mate_pair_group, 0);
    assert_eq!(footer.records[1].mate_role, 2);
    assert!(paired_archive.len() < (r1.len() + r2.len()) / 2);

    let (restored_r1, restored_r2) = decompress_paired_fastq(&paired_archive).expect("decompress paired");
    assert_eq!(restored_r1, r1);
    assert_eq!(restored_r2, r2);
}

#[test]
fn https_range_url_parsing_and_tls_routing() {
    assert_eq!(
        v4stream::http_range::parse_range_url_info("https://example.org/data/sample.v4z")
            .expect("https default port"),
        (true, "example.org:443".to_string(), "/data/sample.v4z".to_string())
    );
    assert_eq!(
        v4stream::http_range::parse_range_url_info("https://[::1]:8443/a.v4z")
            .expect("https ipv6"),
        (true, "[::1]:8443".to_string(), "/a.v4z".to_string())
    );
    assert_eq!(
        v4stream::http_range::parse_range_url_info("http://localhost:9000/b.v4z")
            .expect("http port"),
        (false, "localhost:9000".to_string(), "/b.v4z".to_string())
    );
    assert!(matches!(
        v4stream::http_range::parse_range_url_info("ftp://example.org/a.v4z"),
        Err(StreamError::Http(_))
    ));
    assert!(matches!(
        HttpRangeSource::connect("https://127.0.0.1:1/archive.v4z"),
        Err(StreamError::Io(_))
    ));
}

const TEST_CA_DER: &[u8] = &[
    48, 130, 1, 125, 48, 130, 1, 34, 160, 3, 2, 1, 2, 2, 20, 20, 187, 192, 26, 51, 189, 37, 96, 222,
    151, 245, 153, 134, 52, 222, 87, 43, 130, 244, 230, 48, 10, 6, 8, 42, 134, 72, 206, 61, 4, 3,
    2, 48, 27, 49, 25, 48, 23, 6, 3, 85, 4, 3, 12, 16, 118, 52, 115, 116, 114, 101, 97, 109, 32,
    84, 101, 115, 116, 32, 67, 65, 48, 32, 23, 13, 50, 54, 49, 50, 49, 56, 48, 50, 50, 54, 52, 56,
    90, 24, 15, 50, 49, 48, 48, 49, 49, 50, 48, 48, 50, 50, 54, 52, 56, 90, 48, 27, 49, 25, 48, 23,
    6, 3, 85, 4, 3, 12, 16, 118, 52, 115, 116, 114, 101, 97, 109, 32, 84, 101, 115, 116, 32, 67,
    65, 48, 89, 48, 19, 6, 7, 42, 134, 72, 206, 61, 2, 1, 6, 8, 42, 134, 72, 206, 61, 3, 1, 7, 3,
    66, 0, 4, 24, 60, 242, 186, 235, 61, 180, 135, 91, 88, 253, 40, 171, 74, 175, 209, 143, 88, 50,
    63, 70, 15, 26, 181, 48, 63, 35, 240, 55, 127, 242, 113, 69, 71, 186, 216, 151, 74, 55, 108,
    226, 44, 82, 15, 131, 246, 48, 34, 126, 165, 52, 215, 139, 252, 100, 228, 208, 9, 229, 236,
    119, 85, 177, 47, 163, 66, 48, 64, 48, 29, 6, 3, 85, 29, 14, 4, 22, 4, 20, 128, 132, 57, 216,
    85, 119, 98, 74, 43, 242, 154, 19, 229, 211, 93, 53, 48, 119, 106, 20, 48, 15, 6, 3, 85, 29,
    19, 1, 1, 255, 4, 5, 48, 3, 1, 1, 255, 48, 14, 6, 3, 85, 29, 15, 1, 1, 255, 4, 4, 3, 2, 1, 6,
    48, 10, 6, 8, 42, 134, 72, 206, 61, 4, 3, 2, 3, 73, 0, 48, 70, 2, 33, 0, 234, 28, 107, 174, 29,
    45, 60, 237, 190, 55, 252, 194, 253, 182, 19, 195, 98, 225, 76, 118, 96, 78, 201, 157, 210,
    135, 125, 229, 222, 203, 147, 139, 2, 33, 0, 156, 3, 7, 74, 78, 62, 223, 29, 254, 14, 29, 36,
    218, 217, 110, 109, 147, 68, 97, 11, 49, 67, 140, 31, 1, 224, 76, 54, 63, 90, 136, 160,
];

const TEST_LEAF_DER: &[u8] = &[
    48, 130, 1, 128, 48, 130, 1, 39, 160, 3, 2, 1, 2, 2, 20, 70, 178, 216, 222, 184, 151, 8, 204,
    105, 155, 117, 132, 193, 6, 248, 166, 231, 85, 45, 167, 48, 10, 6, 8, 42, 134, 72, 206, 61, 4,
    3, 2, 48, 27, 49, 25, 48, 23, 6, 3, 85, 4, 3, 12, 16, 118, 52, 115, 116, 114, 101, 97, 109, 32,
    84, 101, 115, 116, 32, 67, 65, 48, 32, 23, 13, 50, 54, 49, 50, 49, 56, 48, 50, 50, 54, 52, 56,
    90, 24, 15, 50, 49, 48, 48, 49, 49, 50, 48, 48, 50, 50, 54, 52, 56, 90, 48, 20, 49, 18, 48, 16,
    6, 3, 85, 4, 3, 12, 9, 108, 111, 99, 97, 108, 104, 111, 115, 116, 48, 89, 48, 19, 6, 7, 42,
    134, 72, 206, 61, 2, 1, 6, 8, 42, 134, 72, 206, 61, 3, 1, 7, 3, 66, 0, 4, 243, 64, 184, 124,
    96, 251, 36, 180, 25, 251, 154, 244, 188, 28, 61, 169, 220, 187, 49, 185, 253, 50, 51, 28, 168,
    109, 86, 87, 155, 140, 233, 242, 143, 183, 202, 38, 52, 207, 116, 190, 236, 188, 75, 82, 244,
    193, 86, 162, 43, 151, 69, 202, 135, 63, 83, 40, 95, 191, 216, 238, 220, 116, 114, 101, 163,
    78, 48, 76, 48, 9, 6, 3, 85, 29, 19, 4, 2, 48, 0, 48, 14, 6, 3, 85, 29, 15, 1, 1, 255, 4, 4,
    3, 2, 7, 128, 48, 19, 6, 3, 85, 29, 37, 4, 12, 48, 10, 6, 8, 43, 6, 1, 5, 5, 7, 3, 1, 48, 26,
    6, 3, 85, 29, 17, 4, 19, 48, 17, 130, 9, 108, 111, 99, 97, 108, 104, 111, 115, 116, 135, 4, 127,
    0, 0, 1, 48, 10, 6, 8, 42, 134, 72, 206, 61, 4, 3, 2, 3, 71, 0, 48, 68, 2, 32, 23, 48, 60, 147,
    26, 239, 248, 248, 189, 30, 125, 210, 91, 176, 248, 91, 255, 96, 123, 8, 48, 204, 222, 169,
    168, 185, 169, 64, 184, 225, 134, 181, 2, 32, 97, 175, 178, 26, 145, 139, 130, 236, 159, 42,
    46, 83, 182, 76, 50, 174, 254, 88, 204, 187, 187, 137, 65, 126, 143, 92, 173, 160, 102, 117,
    80, 13,
];

const TEST_KEY_DER: &[u8] = &[
    48, 129, 135, 2, 1, 0, 48, 19, 6, 7, 42, 134, 72, 206, 61, 2, 1, 6, 8, 42, 134, 72, 206, 61, 3,
    1, 7, 4, 109, 48, 107, 2, 1, 1, 4, 32, 207, 53, 246, 236, 188, 67, 117, 216, 20, 48, 35, 188,
    143, 173, 77, 191, 26, 105, 56, 79, 215, 60, 117, 82, 76, 60, 213, 90, 68, 113, 205, 238, 161,
    68, 3, 66, 0, 4, 243, 64, 184, 124, 96, 251, 36, 180, 25, 251, 154, 244, 188, 28, 61, 169, 220,
    187, 49, 185, 253, 50, 51, 28, 168, 109, 86, 87, 155, 140, 233, 242, 143, 183, 202, 38, 52,
    207, 116, 190, 236, 188, 75, 82, 244, 193, 86, 162, 43, 151, 69, 202, 135, 63, 83, 40, 95, 191,
    216, 238, 220, 116, 114, 101,
];

fn serve_single_http_request<S: Read + Write>(stream: &mut S, archive_data: &[u8], expected_auth: Option<&str>) {
    let mut reader = BufReader::new(stream);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
        return;
    }
    let mut range_hdr = None;
    let mut auth_hdr = None;
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" || h == "\n" {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            let kt = k.trim();
            if kt.eq_ignore_ascii_case("range") {
                range_hdr = Some(v.trim().to_string());
            } else if kt.eq_ignore_ascii_case("authorization") {
                auth_hdr = Some(v.trim().to_string());
            }
        }
    }
    let inner = reader.into_inner();
    if let Some(expected) = expected_auth {
        if auth_hdr.as_deref() != Some(expected) {
            let _ = inner.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            let _ = inner.flush();
            return;
        }
    }
    let path = req_line.split_whitespace().nth(1).unwrap_or("/");
    if path == "/redirect.v4z" {
        let _ = inner.write_all(b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /target.v4z\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let _ = inner.flush();
        return;
    }
    if req_line.starts_with("HEAD ") {
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
            archive_data.len()
        );
        let _ = inner.write_all(resp.as_bytes());
    } else if req_line.starts_with("GET ") {
        if let Some(raw) = range_hdr {
            let spec = raw.strip_prefix("bytes=").unwrap();
            let (a, b) = spec.split_once('-').unwrap();
            let start: usize = a.parse().unwrap();
            let end: usize = b.parse().unwrap();
            let slice = &archive_data[start..=end];
            let resp = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{end}/{}\r\nConnection: close\r\n\r\n",
                slice.len(),
                archive_data.len()
            );
            let _ = inner.write_all(resp.as_bytes());
            let _ = inner.write_all(slice);
        }
    }
    let _ = inner.flush();
}

#[test]
fn http_range_redirect_and_auth_header() {
    let (fasta, expected) = make_tagged_fasta(60, 640);
    let mut archive_bytes = Vec::new();
    let opts = CompressOptions {
        fastq: false,
        fast_mode: false,
        profile: CompressionProfile::MaxCompression,
        threads: 2,
        frame_size_bytes: 4096,
        keyframe_interval: 4,
        cdc: false,
    };
    let footer = compress_stream(fasta.as_slice(), &mut archive_bytes, &opts).expect("compress");
    let target_rec = footer
        .records
        .iter()
        .find(|r| footer.frames[r.first_frame_index as usize].has_founder)
        .expect("1-hop delta record")
        .clone();

    let data = Arc::new(archive_bytes);
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind redirect http");
    let addr = listener.local_addr().expect("addr");
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let data_bg = Arc::clone(&data);
    let stop_bg = Arc::clone(&stop);
    let handle = thread::spawn(move || {
        while !stop_bg.load(std::sync::atomic::Ordering::Relaxed) {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            serve_single_http_request(&mut stream, &data_bg, Some("Bearer v4-test-token"));
        }
    });

    let src = HttpRangeSource::connect_with_headers(
        &format!("http://{addr}/redirect.v4z"),
        vec![("Authorization".to_string(), "Bearer v4-test-token".to_string())],
    )
    .expect("connect via redirect with auth");
    let archive = IndexedArchive::open(src).expect("open redirected archive");
    let got = archive
        .extract_record(target_rec.record_index)
        .expect("extract record");
    assert_eq!(got, expected[target_rec.record_index as usize].2);
    assert_eq!(archive.source().requests_made(), 4);

    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = std::net::TcpStream::connect(addr);
    let _ = handle.join();
}

#[test]
fn https_tls_range_fetches_founder_and_target_end_to_end() {
    let (fasta, expected) = make_tagged_fasta(60, 640);
    let mut archive_bytes = Vec::new();
    let opts = CompressOptions {
        fastq: false,
        fast_mode: false,
        profile: CompressionProfile::MaxCompression,
        threads: 2,
        frame_size_bytes: 4096,
        keyframe_interval: 4,
        cdc: false,
    };
    let footer = compress_stream(fasta.as_slice(), &mut archive_bytes, &opts).expect("compress");
    let target_rec = footer
        .records
        .iter()
        .find(|r| footer.frames[r.first_frame_index as usize].has_founder)
        .expect("1-hop delta record")
        .clone();

    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let ca_cert = CertificateDer::from(TEST_CA_DER.to_vec());
    let leaf_cert = CertificateDer::from(TEST_LEAF_DER.to_vec());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(TEST_KEY_DER.to_vec()));
    let server_cfg = Arc::new(
        ServerConfig::builder_with_provider(Arc::clone(&provider))
            .with_safe_default_protocol_versions()
            .expect("tls versions")
            .with_no_client_auth()
            .with_single_cert(vec![leaf_cert, ca_cert.clone()], key)
            .expect("server cert"),
    );

    let mut roots = RootCertStore::empty();
    roots.add(ca_cert).expect("trust test ca");
    let client_cfg = Arc::new(
        ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("tls versions")
            .with_root_certificates(roots)
            .with_no_client_auth(),
    );

    let data = Arc::new(archive_bytes);
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind tls server");
    let addr = listener.local_addr().expect("addr");
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let data_bg = Arc::clone(&data);
    let stop_bg = Arc::clone(&stop);
    let handle = thread::spawn(move || {
        while !stop_bg.load(std::sync::atomic::Ordering::Relaxed) {
            let Ok((tcp, _)) = listener.accept() else {
                break;
            };
            if stop_bg.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            if let Ok(conn) = ServerConnection::new(Arc::clone(&server_cfg)) {
                let mut tls = StreamOwned::new(conn, tcp);
                serve_single_http_request(&mut tls, &data_bg, Some("Bearer tls-ok"));
            }
        }
    });

    let src = HttpRangeSource::connect_with_tls_config(
        &format!("https://127.0.0.1:{}/archive.v4z", addr.port()),
        vec![("Authorization".to_string(), "Bearer tls-ok".to_string())],
        client_cfg,
    )
    .expect("connect tls range");
    let archive = IndexedArchive::open(src).expect("open tls archive");
    let got = archive
        .extract_record(target_rec.record_index)
        .expect("extract tls record");
    assert_eq!(got, expected[target_rec.record_index as usize].2);
    assert_eq!(archive.source().requests_made(), 4);

    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = std::net::TcpStream::connect(addr);
    let _ = handle.join();
}
