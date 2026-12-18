use std::process::ExitCode;
use std::time::Instant;

use sha2::{Digest, Sha256};
use v4stream::{FileRangeSource, IndexedArchive};

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

fn kind_name(code: i32) -> &'static str {
    match code {
        1 => "INDEPENDENT",
        2 => "FOUNDER_KEYFRAME",
        3 => "DELTA_1HOP",
        4 => "FAST_ZSTD",
        5 => "STREAM_OPTIMIZED",
        _ => "UNKNOWN",
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: worm_block_bench <archive.v4z> <frame_idx1,frame_idx2,...> [--batch]");
        return ExitCode::FAILURE;
    }

    let archive_path = &args[1];
    let batch_mode = args.iter().any(|a| a == "--batch");
    let frame_indices: Vec<u32> = match args[2]
        .split(',')
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<u32>())
        .collect()
    {
        Ok(v) => v,
        Err(e) => {
            eprintln!("invalid frame list: {e}");
            return ExitCode::FAILURE;
        }
    };

    let t_open = Instant::now();
    let src = match FileRangeSource::open(archive_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("open failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    let archive = match IndexedArchive::open(src) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("footer open failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    let open_ms = t_open.elapsed().as_secs_f64() * 1000.0;

    let mut frame_reports = Vec::with_capacity(frame_indices.len());
    let total_t0 = Instant::now();

    if batch_mode {
        let decoded_all = match archive.extract_frames(&frame_indices) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("batch extract failed: {e}");
                return ExitCode::FAILURE;
            }
        };
        let batch_ms = total_t0.elapsed().as_secs_f64() * 1000.0;
        for (&idx, bytes) in frame_indices.iter().zip(decoded_all.iter()) {
            let entry = &archive.footer().frames[idx as usize];
            let sha = hex_encode(&Sha256::digest(bytes));
            frame_reports.push(serde_json::json!({
                "frame_index": idx,
                "kind": kind_name(entry.kind),
                "has_founder": entry.has_founder,
                "founder_frame_index": entry.founder_frame_index,
                "fasta_continuation": entry.fasta_continuation,
                "compressed_bytes": entry.compressed_bytes,
                "original_bytes": entry.original_bytes,
                "dna_bases": entry.dna_bases,
                "decoded_bytes": bytes.len(),
                "sha256": sha,
            }));
        }
        let total_decoded: u64 = frame_reports
            .iter()
            .filter_map(|r| r["decoded_bytes"].as_u64())
            .sum();
        let throughput = (total_decoded as f64 / (1024.0 * 1024.0)) / (batch_ms / 1000.0).max(1e-9);
        let report = serde_json::json!({
            "mode": "batch",
            "open_footer_ms": open_ms,
            "total_decode_ms": batch_ms,
            "total_decoded_bytes": total_decoded,
            "aggregate_throughput_mb_s": throughput,
            "blocks": frame_reports,
        });
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
        return ExitCode::SUCCESS;
    }

    for &idx in &frame_indices {
        let entry = &archive.footer().frames[idx as usize];
        let t0 = Instant::now();
        let bytes = match archive.extract_frame(idx) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("extract_frame({idx}) failed: {e}");
                return ExitCode::FAILURE;
            }
        };
        let decode_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let mb_s = (bytes.len() as f64 / (1024.0 * 1024.0)) / (decode_ms / 1000.0).max(1e-9);
        let sha = hex_encode(&Sha256::digest(&bytes));
        frame_reports.push(serde_json::json!({
            "frame_index": idx,
            "kind": kind_name(entry.kind),
            "has_founder": entry.has_founder,
            "founder_frame_index": entry.founder_frame_index,
            "fasta_continuation": entry.fasta_continuation,
            "compressed_bytes": entry.compressed_bytes,
            "original_bytes": entry.original_bytes,
            "dna_bases": entry.dna_bases,
            "decoded_bytes": bytes.len(),
            "decode_ms": decode_ms,
            "throughput_mb_s": mb_s,
            "sha256": sha,
        }));
    }
    let total_ms = total_t0.elapsed().as_secs_f64() * 1000.0;
    let total_decoded: u64 = frame_reports
        .iter()
        .filter_map(|r| r["decoded_bytes"].as_u64())
        .sum();
    let throughput = (total_decoded as f64 / (1024.0 * 1024.0)) / (total_ms / 1000.0).max(1e-9);

    let report = serde_json::json!({
        "mode": "individual",
        "open_footer_ms": open_ms,
        "total_decode_ms": total_ms,
        "total_decoded_bytes": total_decoded,
        "aggregate_throughput_mb_s": throughput,
        "blocks": frame_reports,
    });
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
    ExitCode::SUCCESS
}
