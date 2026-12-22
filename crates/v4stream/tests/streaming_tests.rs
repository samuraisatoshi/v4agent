use std::fs;
use std::io::Write;
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use flate2::write::GzEncoder;
use flate2::Compression;
use sha2::{Digest, Sha256};
use v4proto::{read_footer_from_archive, validate_one_hop_keyframes};
use v4stream::{
    compress_stream, decompress_stream, CompressOptions, CompressionProfile, IndexedArchive,
    MemoryRangeSource, StreamDecoder, StreamEncoder,
};

fn make_fasta_dataset(records: usize, bases_per_record: usize) -> Vec<u8> {
    let pattern = b"ACGTACGTACGTTTGCAACCGGTTAAACCCGGGTTTACGT";
    let mut out = Vec::with_capacity(records * (bases_per_record + 64));
    for r in 0..records {
        let header = format!(">ACC_{:05} [gene=GENE_{:02}] [panel=ACVC]\n", r, r % 11);
        out.extend_from_slice(header.as_bytes());
        let mut written = 0usize;
        while written < bases_per_record {
            let line_len = (bases_per_record - written).min(80);
            for c in 0..line_len {
                let idx = (r * 3 + written + c) % pattern.len();
                out.push(pattern[idx]);
            }
            out.push(b'\n');
            written += line_len;
        }
    }
    out
}

fn make_fastq_dataset(reads: usize, read_len: usize) -> Vec<u8> {
    let seq_pat = b"ACGTACGTACGTACGTNNNNTTTTCCCCGGGGACGTACGT";
    let qual_pat = b"IIIIIIIIIIIIHHHHGGGGFFFFEEEEDDDDCCCCBBBB";
    let mut out = Vec::with_capacity(reads * (read_len * 2 + 64));
    for r in 0..reads {
        let header = format!("@INST:1:FC1:1:1101:{}:{} [gene=TP53]\n", 1000 + r, r % 97);
        out.extend_from_slice(header.as_bytes());
        for c in 0..read_len {
            out.push(seq_pat[(r + c) % seq_pat.len()]);
        }
        out.extend_from_slice(b"\n+\n");
        for c in 0..read_len {
            out.push(qual_pat[(r + c) % qual_pat.len()]);
        }
        out.push(b'\n');
    }
    out
}

fn sha256_bytes(data: &[u8]) -> Vec<u8> {
    Sha256::digest(data).to_vec()
}

#[test]
fn stdin_gzip_and_stdout_roundtrip() {
    let fasta = make_fasta_dataset(60, 512);
    let mut gz_encoder = GzEncoder::new(Vec::new(), Compression::fast());
    gz_encoder.write_all(&fasta).expect("gz write");
    let gz_bytes = gz_encoder.finish().expect("gz finish");

    let mut archive = Vec::new();
    let opts = CompressOptions {
        fastq: false,
        fast_mode: false,
        profile: CompressionProfile::MaxCompression,
        threads: 2,
        frame_size_bytes: 8 * 1024,
        keyframe_interval: 1,
        cdc: false,
    };
    let footer = compress_stream(gz_bytes.as_slice(), &mut archive, &opts).expect("compress gz");
    assert_eq!(footer.archive_sha256, sha256_bytes(&fasta));
    assert!(footer.frames.len() >= 3);

    let mut restored = Vec::new();
    let dec_sha = decompress_stream(archive.as_slice(), &mut restored, 2, usize::MAX)
        .expect("decompress fasta");
    assert_eq!(restored, fasta);
    assert_eq!(dec_sha, sha256_bytes(&fasta));

    let fastq = make_fastq_dataset(80, 120);
    let mut gz_q = GzEncoder::new(Vec::new(), Compression::fast());
    gz_q.write_all(&fastq).expect("gz fastq");
    let gz_q_bytes = gz_q.finish().expect("gz fastq finish");

    let mut fq_archive = Vec::new();
    let fq_opts = CompressOptions {
        fastq: true,
        fast_mode: false,
        profile: CompressionProfile::MaxCompression,
        threads: 2,
        frame_size_bytes: 8 * 1024,
        keyframe_interval: 1,
        cdc: false,
    };
    let fq_footer =
        compress_stream(gz_q_bytes.as_slice(), &mut fq_archive, &fq_opts).expect("compress fastq");
    assert_eq!(fq_footer.archive_sha256, sha256_bytes(&fastq));

    let mut fq_restored = Vec::new();
    let fq_dec_sha = decompress_stream(fq_archive.as_slice(), &mut fq_restored, 2, usize::MAX)
        .expect("decompress fastq");
    assert_eq!(fq_restored, fastq);
    assert_eq!(fq_dec_sha, sha256_bytes(&fastq));
}

#[test]
fn multithread_rayon_parallel_roundtrip() {
    let fasta = make_fasta_dataset(90, 640);
    for threads in [1usize, 4usize] {
        let mut archive = Vec::new();
        let opts = CompressOptions {
            fastq: false,
            fast_mode: false,
            profile: CompressionProfile::MaxCompression,
            threads,
            frame_size_bytes: 12 * 1024,
            keyframe_interval: 4,
            cdc: false,
        };
        let footer = compress_stream(fasta.as_slice(), &mut archive, &opts).expect("compress");
        assert!(footer.frames.len() >= 5);

        let mut restored = Vec::new();
        let dec_sha = decompress_stream(archive.as_slice(), &mut restored, threads, usize::MAX)
            .expect("decompress");
        assert_eq!(restored, fasta);
        assert_eq!(dec_sha, sha256_bytes(&fasta));
    }
}

#[test]
fn one_hop_keyframe_bounded_decode() {
    let fasta = make_fasta_dataset(120, 720);
    let mut archive = Vec::new();
    let opts = CompressOptions {
        fastq: false,
        fast_mode: false,
        profile: CompressionProfile::MaxCompression,
        threads: 2,
        frame_size_bytes: 8 * 1024,
        keyframe_interval: 4,
        cdc: false,
    };
    let footer = compress_stream(fasta.as_slice(), &mut archive, &opts).expect("compress 1-hop");
    assert!(footer.frames.len() >= 10);
    validate_one_hop_keyframes(&footer).expect("validate 1-hop");

    let (_, parsed_footer) = read_footer_from_archive(&archive).expect("read footer");
    assert_eq!(parsed_footer.frames.len(), footer.frames.len());

    let delta_frame_entry = parsed_footer
        .frames
        .iter()
        .find(|f| f.frame_index == 3)
        .expect("frame 3 exists");
    assert!(delta_frame_entry.has_founder);
    assert_eq!(delta_frame_entry.founder_frame_index, 0);

    let founder_entry = &parsed_footer.frames[0];
    let founder_slice = &archive[founder_entry.byte_offset as usize
        ..(founder_entry.byte_offset + founder_entry.compressed_bytes) as usize];
    let target_slice = &archive[delta_frame_entry.byte_offset as usize
        ..(delta_frame_entry.byte_offset + delta_frame_entry.compressed_bytes) as usize];

    let restored_frame_3 = v4zip_sys::decompress_frame_with_founder(
        founder_slice,
        target_slice,
        delta_frame_entry.original_bytes as usize,
    )
    .expect("bounded 2-frame decode");

    let expected_records: Vec<_> = parsed_footer
        .records
        .iter()
        .filter(|r| r.first_frame_index == 3)
        .collect();
    assert!(!expected_records.is_empty());
    let rec0 = expected_records[0];
    let off = rec0.offset_in_first_frame as usize;
    assert_eq!(restored_frame_3.len(), delta_frame_entry.original_bytes as usize);
    assert!(restored_frame_3[off..].starts_with(rec0.header.as_bytes()));

    let mut full_restored = Vec::new();
    decompress_stream(archive.as_slice(), &mut full_restored, 2, usize::MAX)
        .expect("full 1-hop stream decompress");
    assert_eq!(full_restored, fasta);
}

#[test]
fn fast_mode_throughput_and_sha256_lossless() {
    let data = make_fasta_dataset(8000, 4096);
    let expected_sha = sha256_bytes(&data);

    let mut archive = Vec::new();
    let opts = CompressOptions {
        fastq: false,
        fast_mode: true,
        profile: CompressionProfile::MaxCompression,
        threads: 4,
        frame_size_bytes: 512 * 1024,
        keyframe_interval: 1,
        cdc: false,
    };
    let footer = compress_stream(data.as_slice(), &mut archive, &opts).expect("fast compress");
    assert_eq!(footer.archive_sha256, expected_sha);

    let mut restored = Vec::with_capacity(data.len());
    let start = Instant::now();
    let dec_sha = decompress_stream(archive.as_slice(), &mut restored, 4, usize::MAX)
        .expect("fast decompress");
    let elapsed = start.elapsed().as_secs_f64();
    let throughput_mb_s = (restored.len() as f64 / (1024.0 * 1024.0)) / elapsed.max(1e-9);

    assert_eq!(dec_sha, expected_sha);
    assert_eq!(restored.len(), data.len());
    assert!(restored == data);
    if !cfg!(debug_assertions) {
        assert!(
            throughput_mb_s > 300.0,
            "fast mode decode throughput {throughput_mb_s:.1} MB/s below 300 MB/s"
        );
    }
}

#[test]
fn cli_streaming_inspect_query_and_slice() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("v4stream_cli_test_{}_{}", std::process::id(), nanos));
    fs::create_dir_all(&dir).expect("mkdir");
    let fasta_path = dir.join("input.fa");
    let v4z_path = dir.join("archive.v4z");
    let restored_path = dir.join("restored.fa");
    let slice_path = dir.join("slice.fa");

    let fasta = make_fasta_dataset(24, 512);
    fs::write(&fasta_path, &fasta).expect("write fasta");

    let bin = env!("CARGO_BIN_EXE_v4stream");
    let cmp_out = Command::new(bin)
        .args([
            "compress",
            "--streaming",
            "--frame-size",
            "4096",
            "--keyframe-interval",
            "4",
            "-i",
            fasta_path.to_str().unwrap(),
            "-o",
            v4z_path.to_str().unwrap(),
        ])
        .output()
        .expect("run compress --streaming");
    assert!(
        cmp_out.status.success(),
        "compress failed: {}",
        String::from_utf8_lossy(&cmp_out.stderr)
    );

    let inspect_out = Command::new(bin)
        .args(["inspect", "-i", v4z_path.to_str().unwrap()])
        .output()
        .expect("run inspect");
    assert!(inspect_out.status.success());
    let footer_json: serde_json::Value =
        serde_json::from_slice(&inspect_out.stdout).expect("parse inspect json");
    assert_eq!(footer_json["records"].as_array().map(|a| a.len()), Some(24));

    let query_out = Command::new(bin)
        .args(["query", "-i", v4z_path.to_str().unwrap(), "--tag", "gene=GENE_00"])
        .output()
        .expect("run query");
    assert!(query_out.status.success());
    let hits_json: serde_json::Value =
        serde_json::from_slice(&query_out.stdout).expect("parse query json");
    assert_eq!(hits_json.as_array().map(|a| a.len()), Some(3));

    let slice_out = Command::new(bin)
        .args([
            "slice",
            "-i",
            v4z_path.to_str().unwrap(),
            "--tag",
            "gene=GENE_00",
            "-o",
            slice_path.to_str().unwrap(),
        ])
        .output()
        .expect("run slice");
    assert!(slice_out.status.success());
    let sliced = fs::read_to_string(&slice_path).expect("read slice");
    assert!(sliced.starts_with(">ACC_00000 [gene=GENE_00]"));
    assert_eq!(sliced.matches('>').count(), 3);

    let dec_out = Command::new(bin)
        .args([
            "decompress",
            "--streaming",
            "-i",
            v4z_path.to_str().unwrap(),
            "-o",
            restored_path.to_str().unwrap(),
        ])
        .output()
        .expect("run decompress --streaming");
    assert!(dec_out.status.success());
    let restored = fs::read(&restored_path).expect("read restored");
    assert_eq!(restored, fasta);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn multi_frame_chromosome_continuation_and_block_extract() {
    let fasta = make_fasta_dataset(2, 16_000);
    let expected_sha = sha256_bytes(&fasta);
    let opts = CompressOptions {
        fastq: false,
        fast_mode: false,
        profile: CompressionProfile::MaxCompression,
        threads: 2,
        frame_size_bytes: 4096,
        keyframe_interval: 4,
        cdc: false,
    };

    let mut archive_batch = Vec::new();
    let batch_footer =
        compress_stream(fasta.as_slice(), &mut archive_batch, &opts).expect("batch compress");

    let mut enc = StreamEncoder::new(opts.clone()).expect("stream encoder");
    let mut archive_stream = Vec::new();
    for piece in fasta.chunks(1337) {
        enc.push(piece).expect("push");
        archive_stream.extend_from_slice(&enc.pull());
    }
    archive_stream.extend_from_slice(&enc.finish().expect("finish"));
    let (_, stream_footer) = read_footer_from_archive(&archive_stream).expect("stream footer");

    for (label, archive, footer) in [
        ("batch", &archive_batch, &batch_footer),
        ("stream", &archive_stream, &stream_footer),
    ] {
        assert_eq!(footer.archive_sha256, expected_sha, "{label} sha256");
        assert!(footer.frames.len() >= 8, "{label} frame count");
        assert_eq!(footer.records.len(), 2, "{label} record count");
        assert!(footer.records[0].frame_span >= 4, "{label} chr0 span");
        assert!(footer.records[1].frame_span >= 4, "{label} chr1 span");
        assert!(
            footer.frames.iter().any(|f| f.fasta_continuation && !f.has_founder),
            "{label} must have a continuation founder frame"
        );
        assert!(
            footer.frames.iter().any(|f| f.fasta_continuation && f.has_founder),
            "{label} must have a continuation delta frame"
        );

        let indexed =
            IndexedArchive::open(MemoryRangeSource::new(archive.clone())).expect("open indexed");
        let mut cursor = 0usize;
        for f in &footer.frames {
            let block = indexed
                .extract_frame(f.frame_index)
                .expect("extract single frame");
            let end = cursor + f.original_bytes as usize;
            assert_eq!(block.as_slice(), &fasta[cursor..end], "{label} frame {}", f.frame_index);
            cursor = end;
        }
        assert_eq!(cursor, fasta.len());

        let rec0 = indexed.extract_record(0).expect("extract chr0");
        assert_eq!(rec0.len(), footer.records[0].record_bytes as usize);
        assert_eq!(rec0.as_slice(), &fasta[..rec0.len()]);

        let rec1 = indexed.extract_record(1).expect("extract chr1");
        assert_eq!(rec1.len(), footer.records[1].record_bytes as usize);
        assert_eq!(rec1.as_slice(), &fasta[rec0.len()..]);

        let mut dec = StreamDecoder::new(usize::MAX);
        dec.push(archive);
        let full = dec.pull().expect("stream decode");
        assert!(dec.is_footer_verified(), "{label} footer verified");
        assert_eq!(full, fasta, "{label} full stream decode");

        let mut par_out = Vec::new();
        let par_sha =
            decompress_stream(archive.as_slice(), &mut par_out, 2, usize::MAX).expect("par decode");
        assert_eq!(par_sha, expected_sha, "{label} par sha");
        assert_eq!(par_out, fasta, "{label} par out");
    }
}

#[test]
fn compression_profile_default_and_cli_selection() {
    let default_opts = CompressOptions::default();
    assert_eq!(default_opts.profile(), CompressionProfile::MaxCompression);
    assert!(!default_opts.fast_mode);

    let stream_opts = default_opts
        .clone()
        .with_profile(CompressionProfile::StreamOptimized);
    assert_eq!(stream_opts.profile(), CompressionProfile::StreamOptimized);
    assert!(!stream_opts.fast_mode);
    assert_eq!(
        CompressionProfile::parse("max-compression").unwrap().as_str(),
        "max-compression"
    );
    assert_eq!(
        CompressionProfile::parse("stream-optimized").unwrap().as_str(),
        "stream-optimized"
    );
    assert!(CompressionProfile::parse("invalid").is_err());

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("v4stream_profile_test_{}_{}", std::process::id(), nanos));
    fs::create_dir_all(&dir).expect("mkdir");
    let fasta_path = dir.join("input.fa");
    let def_v4z = dir.join("default.v4z");
    let max_v4z = dir.join("max.v4z");
    let stream_v4z = dir.join("stream.v4z");
    let stream_dec = dir.join("stream.dec.fa");

    let fasta = make_fasta_dataset(16, 512);
    fs::write(&fasta_path, &fasta).expect("write fasta");

    let bin = env!("CARGO_BIN_EXE_v4stream");
    for (extra, out_path) in [
        (vec![], &def_v4z),
        (vec!["--profile", "max-compression"], &max_v4z),
        (vec!["--profile", "stream-optimized"], &stream_v4z),
    ] {
        let mut args = vec![
            "compress",
            "--frame-size",
            "4096",
            "-i",
            fasta_path.to_str().unwrap(),
            "-o",
            out_path.to_str().unwrap(),
        ];
        args.extend(extra);
        let out = Command::new(bin).args(args).output().expect("run compress");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }

    let (_, def_footer) = read_footer_from_archive(&fs::read(&def_v4z).unwrap()).unwrap();
    let (_, max_footer) = read_footer_from_archive(&fs::read(&max_v4z).unwrap()).unwrap();
    let (_, stream_footer) = read_footer_from_archive(&fs::read(&stream_v4z).unwrap()).unwrap();

    assert_eq!(def_footer.frames[0].frame_version, 5);
    assert_eq!(max_footer.frames[0].frame_version, 5);
    assert_eq!(stream_footer.frames[0].frame_version, 5);
    assert_eq!(
        def_footer.frames[0].ontology.as_ref().unwrap().dna_strategy,
        5
    );
    assert_eq!(
        max_footer.frames[0].ontology.as_ref().unwrap().dna_strategy,
        5
    );
    assert_eq!(
        stream_footer.frames[0].ontology.as_ref().unwrap().dna_strategy,
        6
    );
    assert_eq!(fs::read(&def_v4z).unwrap(), fs::read(&max_v4z).unwrap());

    let dec_out = Command::new(bin)
        .args([
            "decompress",
            "-i",
            stream_v4z.to_str().unwrap(),
            "-o",
            stream_dec.to_str().unwrap(),
        ])
        .output()
        .expect("run decompress");
    assert!(dec_out.status.success());
    assert_eq!(fs::read(&stream_dec).unwrap(), fasta);

    let mut mixed = b">chrM [gene=MT]\r\nACGTacgtNNNNRYSW\r\nTTTTggggCCCCaaaa".to_vec();
    mixed.extend_from_slice(b"\n");
    let mut mixed_archive = Vec::new();
    let mixed_footer = compress_stream(
        mixed.as_slice(),
        &mut mixed_archive,
        &CompressOptions {
            fastq: false,
            fast_mode: false,
            profile: CompressionProfile::StreamOptimized,
            threads: 2,
            frame_size_bytes: 36,
            keyframe_interval: 4,
            cdc: false,
        },
    )
    .expect("stream opt mixed fasta");
    assert!(mixed_footer.frames.iter().any(|f| f.fasta_continuation));
    let mut mixed_dec = StreamDecoder::new(usize::MAX);
    mixed_dec.push(&mixed_archive);
    assert_eq!(mixed_dec.pull().unwrap(), mixed);
    assert!(mixed_dec.is_footer_verified());

    let fq = make_fastq_dataset(40, 120);
    let mut fq_stream_enc = StreamEncoder::new(CompressOptions {
        fastq: true,
        fast_mode: false,
        profile: CompressionProfile::StreamOptimized,
        threads: 2,
        frame_size_bytes: 2048,
        keyframe_interval: 4,
        cdc: false,
    })
    .expect("fq stream opt enc");
    let mut fq_arch = Vec::new();
    for piece in fq.chunks(777) {
        fq_stream_enc.push(piece).unwrap();
        fq_arch.extend_from_slice(&fq_stream_enc.pull());
    }
    fq_arch.extend_from_slice(&fq_stream_enc.finish().unwrap());
    let mut fq_restored = Vec::new();
    decompress_stream(fq_arch.as_slice(), &mut fq_restored, 2, usize::MAX).unwrap();
    assert_eq!(fq_restored, fq);

    let bad_out = Command::new(bin)
        .args([
            "compress",
            "--profile",
            "invalid",
            "-i",
            fasta_path.to_str().unwrap(),
            "-o",
            dir.join("bad.v4z").to_str().unwrap(),
        ])
        .output()
        .expect("run invalid profile");
    assert!(!bad_out.status.success());

    let _ = fs::remove_dir_all(&dir);
}
