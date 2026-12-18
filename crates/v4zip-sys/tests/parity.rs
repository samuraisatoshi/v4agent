use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn build_synthetic_fasta(target_bytes: usize) -> Vec<u8> {
    let motif = "ACGTacgtTTGCAACCGGTTAAACCCGGGTTTNNNRY";
    let mut out = Vec::with_capacity(target_bytes + 512);
    let mut idx = 0usize;
    while out.len() < target_bytes {
        let header = format!(">seq_{:04} [gene=SYNTH_{:02}] [organism=Test]\n", idx, idx % 7);
        out.extend_from_slice(header.as_bytes());
        for line in 0..8 {
            let mut row = String::with_capacity(80);
            for c in 0..64 {
                let b = motif.as_bytes()[(idx * 5 + line * 3 + c) % motif.len()] as char;
                row.push(b);
            }
            out.push(if line % 2 == 0 { b'\n' } else { b'\r' });
            if line % 2 == 1 {
                out.extend_from_slice(row.as_bytes());
                out.push(b'\r');
                out.push(b'\n');
            } else {
                let insert_at = out.len() - 1;
                out.splice(insert_at..insert_at, row.bytes());
            }
        }
        idx += 1;
    }
    out
}

fn build_synthetic_fastq(target_bytes: usize) -> Vec<u8> {
    let bases = b"ACGTACGTACGTACGTACGTACGTACGTACGTNNNNACGT";
    let quals = b"IIIIIIIIIIIIIIIIIHHHHHHHHGGGGGGGFFFFEEEE";
    let mut out = Vec::with_capacity(target_bytes + 512);
    let mut idx = 0usize;
    while out.len() < target_bytes {
        let header = format!("@INST1:10:FC1:1:1101:{}:{} 1:N:0:ATCACG\n", 1000 + idx, 2000 + (idx % 97));
        out.extend_from_slice(header.as_bytes());
        let mut seq = Vec::with_capacity(120);
        let mut qual = Vec::with_capacity(120);
        for k in 0..120 {
            let pos = (idx * 7 + k) % bases.len();
            seq.push(bases[pos]);
            qual.push(quals[pos]);
        }
        out.extend_from_slice(&seq);
        out.push(b'\n');
        out.extend_from_slice(b"+\n");
        out.extend_from_slice(&qual);
        out.push(b'\n');
        idx += 1;
    }
    out
}

fn locate_v4zip_bin() -> PathBuf {
    if let Ok(explicit) = std::env::var("V4ZIP_BIN") {
        let p = PathBuf::from(explicit);
        assert!(p.exists(), "V4ZIP_BIN does not exist: {}", p.display());
        return p;
    }
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let p = manifest_dir.join("../../../v4zip/build/v4zip");
    p.canonicalize()
        .unwrap_or_else(|e| panic!("failed to locate v4zip binary at {}: {}", p.display(), e))
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock error")
            .as_nanos();
        let path = std::env::temp_dir().join(format!("{}_{}_{}", prefix, std::process::id(), nanos));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn fasta_in_memory_round_trip() {
    let input = build_synthetic_fasta(16 * 1024);
    let frame = v4zip_sys::compress_frame(&input, false, false, false).expect("compress fasta");
    let header = v4zip_sys::inspect_frame_header(&frame[..v4zip_sys::MAX_ARCHIVE_HEADER_BYTES])
        .expect("inspect fasta header");
    assert_eq!(header.version, 5);
    assert!(!header.fastq);
    assert!(!header.fasta_continuation);
    assert_eq!(header.original_bytes as usize, input.len());
    assert_eq!(header.compressed_frame_bytes as usize, frame.len());

    let onto = v4zip_sys::extract_frame_ontology(&frame).expect("extract ontology");
    assert_eq!(onto.version, 5);
    assert!(!onto.fastq);
    assert_eq!(onto.original_bytes as usize, input.len());
    assert!(onto.dna_bases > 0);

    let restored = v4zip_sys::decompress_frame(&frame, input.len()).expect("decompress fasta");
    assert_eq!(restored, input);
}

#[test]
fn fasta_continuation_frame_round_trip() {
    let cont = b"ACGTACGTACGTACGTACGT\nacgtacgtNNNNacgtacgt\n".to_vec();
    let frame = v4zip_sys::compress_frame(&cont, false, true, false).expect("compress continuation");
    let header = v4zip_sys::inspect_frame_header(&frame).expect("inspect continuation header");
    assert_eq!(header.version, 5);
    assert!(!header.fastq);
    assert!(header.fasta_continuation);
    assert_eq!(header.original_bytes as usize, cont.len());

    let restored = v4zip_sys::decompress_frame(&frame, cont.len()).expect("decompress continuation");
    assert_eq!(restored, cont);
}

#[test]
fn fastq_in_memory_round_trip() {
    let input = build_synthetic_fastq(16 * 1024);
    let frame = v4zip_sys::compress_frame(&input, true, false, false).expect("compress fastq");
    let header = v4zip_sys::inspect_frame_header(&frame).expect("inspect fastq header");
    assert_eq!(header.version, 5);
    assert!(header.fastq);
    assert!(!header.fasta_continuation);
    assert_eq!(header.original_bytes as usize, input.len());
    assert_eq!(header.compressed_frame_bytes as usize, frame.len());

    let restored = v4zip_sys::decompress_frame(&frame, input.len()).expect("decompress fastq");
    assert_eq!(restored, input);
}

#[test]
fn parity_against_v4zip_3_2_0_binary() {
    let bin = locate_v4zip_bin();
    let ver_out = Command::new(&bin)
        .arg("--version")
        .output()
        .expect("run v4zip --version");
    assert!(ver_out.status.success());
    let ver_str = String::from_utf8_lossy(&ver_out.stdout);
    assert!(ver_str.contains("3.2.0"), "unexpected v4zip version: {}", ver_str);

    let tmp = TempDirGuard::new("v4zip_sys_parity");

    for (label, fastq, data) in [
        ("fasta", false, build_synthetic_fasta(32 * 1024)),
        ("fastq", true, build_synthetic_fastq(32 * 1024)),
    ] {
        let in_path = tmp.path.join(format!("{}.in", label));
        let cli_v4z = tmp.path.join(format!("{}_cli.v4z", label));
        let ffi_v4z = tmp.path.join(format!("{}_ffi.v4z", label));
        let cli_dec_out = tmp.path.join(format!("{}_cli_dec.out", label));

        fs::write(&in_path, &data).expect("write test input");

        let mut compress_cmd = Command::new(&bin);
        if fastq {
            compress_cmd.arg("fastq");
        }
        compress_cmd
            .arg("compress")
            .arg(&in_path)
            .arg(&cli_v4z)
            .arg("--non-interactive");
        let comp_status = compress_cmd.output().expect("run v4zip compress");
        assert!(
            comp_status.status.success(),
            "v4zip compress failed for {}: {}",
            label,
            String::from_utf8_lossy(&comp_status.stderr)
        );

        let cli_compressed = fs::read(&cli_v4z).expect("read cli compressed");
        let ffi_compressed =
            v4zip_sys::compress_frame(&data, fastq, false, false).expect("ffi compress_frame");

        assert_eq!(
            ffi_compressed, cli_compressed,
            "compressed frame mismatch against v4zip 3.2.0 for {}",
            label
        );

        fs::write(&ffi_v4z, &ffi_compressed).expect("write ffi compressed");

        let mut decompress_cmd = Command::new(&bin);
        if fastq {
            decompress_cmd.arg("fastq");
        }
        decompress_cmd
            .arg("decompress")
            .arg(&ffi_v4z)
            .arg(&cli_dec_out)
            .arg("--non-interactive");
        let dec_status = decompress_cmd.output().expect("run v4zip decompress");
        assert!(
            dec_status.status.success(),
            "v4zip decompress failed for {}: {}",
            label,
            String::from_utf8_lossy(&dec_status.stderr)
        );

        let cli_restored = fs::read(&cli_dec_out).expect("read cli restored");
        assert_eq!(cli_restored, data, "cli restore byte mismatch for {}", label);

        let ffi_restored_frame =
            v4zip_sys::decompress_frame(&cli_compressed, data.len()).expect("ffi decompress_frame");
        assert_eq!(ffi_restored_frame, data, "ffi frame restore mismatch for {}", label);

        let ffi_restored_archive =
            v4zip_sys::decompress_archive(&cli_compressed, data.len()).expect("ffi decompress_archive");
        assert_eq!(ffi_restored_archive, data, "ffi archive restore mismatch for {}", label);
    }
}

#[test]
fn error_handling_invalid_inputs() {
    assert!(v4zip_sys::inspect_frame_header(b"NOT_V4ZIP_DATA").is_err());
    assert!(v4zip_sys::inspect_frame_header(b"V4ZIPNEW\x05\x00\x00\x00").is_err());
    assert!(v4zip_sys::decompress_frame(b"INVALID", 1024).is_err());

    let input = b">seq1\nACGTACGT\n";
    let mut frame = v4zip_sys::compress_frame(input, false, false, false).expect("compress");
    assert!(v4zip_sys::decompress_frame(&frame, input.len() - 1).is_err());

    let last = frame.len() - 1;
    frame[last] ^= 0xFF;
    assert!(v4zip_sys::decompress_frame(&frame, input.len()).is_err());
}

#[test]
fn one_hop_founder_and_multi_deltas() {
    let founder_data = build_synthetic_fasta(16 * 1024);
    let delta_1 = build_synthetic_fasta(12 * 1024);
    let mut delta_2 = build_synthetic_fasta(14 * 1024);
    delta_2.extend_from_slice(b">extra_delta_2\nGGGGCCCCAAAATTTTACGTACGT\n");

    let (encoder, founder_frame) =
        v4zip_sys::FounderEncoder::new(&founder_data, false).expect("create founder");
    let frame_1 = encoder
        .compress_delta(&delta_1, false, false)
        .expect("compress delta 1");
    let frame_2 = encoder
        .compress_delta(&delta_2, false, false)
        .expect("compress delta 2");

    let out_founder =
        v4zip_sys::decompress_frame(&founder_frame, founder_data.len()).expect("decode founder");
    assert_eq!(out_founder, founder_data);

    let out_1 = v4zip_sys::decompress_frame_with_founder(&founder_frame, &frame_1, delta_1.len())
        .expect("decode delta 1 with founder");
    assert_eq!(out_1, delta_1);

    let out_2 = v4zip_sys::decompress_frame_with_founder(&founder_frame, &frame_2, delta_2.len())
        .expect("decode delta 2 with founder");
    assert_eq!(out_2, delta_2);

    let (decoded_founder, df_out) =
        v4zip_sys::DecodedFounder::decode(&founder_frame, founder_data.len())
            .expect("decode founder cache");
    assert_eq!(df_out, founder_data);
    assert_eq!(
        decoded_founder
            .decompress_delta(&frame_1, delta_1.len())
            .expect("cached delta 1"),
        delta_1
    );
    assert_eq!(
        decoded_founder
            .decompress_delta(&frame_2, delta_2.len())
            .expect("cached delta 2"),
        delta_2
    );
}

#[test]
fn native_stream_optimized_profile_and_cached_founder() {
    let founder_data = build_synthetic_fasta(20 * 1024);
    let delta_data = build_synthetic_fasta(16 * 1024);

    let indep = v4zip_sys::compress_frame_with_profile(
        &founder_data,
        false,
        false,
        false,
        v4zip_sys::CompressionProfile::StreamOptimized,
    )
    .expect("compress stream opt indep");
    let hdr = v4zip_sys::inspect_frame_header(&indep).expect("inspect stream opt");
    assert_eq!(hdr.version, 5);
    assert_eq!(hdr.profile, v4zip_sys::CompressionProfile::StreamOptimized);
    let onto = v4zip_sys::extract_frame_ontology(&indep).expect("extract stream opt onto");
    assert_eq!(onto.dna_strategy, 6);
    assert_eq!(
        v4zip_sys::decompress_frame(&indep, founder_data.len()).expect("decode stream opt indep"),
        founder_data
    );

    let (enc, f_frame) = v4zip_sys::FounderEncoder::new_with_profile(
        &founder_data,
        false,
        v4zip_sys::CompressionProfile::StreamOptimized,
    )
    .expect("stream opt founder");
    let d_frame = enc
        .compress_delta(&delta_data, false, false)
        .expect("stream opt delta");
    let (df, df_out) =
        v4zip_sys::DecodedFounder::decode(&f_frame, founder_data.len()).expect("decode founder");
    assert_eq!(df_out, founder_data);
    assert_eq!(
        df.decompress_delta(&d_frame, delta_data.len()).expect("decode cached delta"),
        delta_data
    );

    let fq = build_synthetic_fastq(16 * 1024);
    let fq_frame = v4zip_sys::compress_frame_with_profile(
        &fq,
        true,
        false,
        false,
        v4zip_sys::CompressionProfile::StreamOptimized,
    )
    .expect("stream opt fastq");
    let fq_hdr = v4zip_sys::inspect_frame_header(&fq_frame).expect("inspect fastq");
    assert!(fq_hdr.fastq);
    assert_eq!(fq_hdr.profile, v4zip_sys::CompressionProfile::StreamOptimized);
    assert_eq!(
        v4zip_sys::decompress_frame(&fq_frame, fq.len()).expect("decode stream opt fastq"),
        fq
    );
}
