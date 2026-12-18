use std::cell::RefCell;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

use v4proto::container::v1::SequenceFormat;
use v4stream::{
    compress_paired_fastq, compress_stream, decompress_paired_fastq, ByteRangeSource,
    CompressOptions, HttpRangeSource, IndexedArchive, MemoryRangeSource, StreamError,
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
        threads: 2,
        frame_size_bytes: 4096,
        keyframe_interval: 4,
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
        threads: 2,
        frame_size_bytes: 4096,
        keyframe_interval: 4,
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
