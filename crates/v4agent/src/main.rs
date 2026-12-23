use std::fs;
use std::io::IsTerminal;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::transport::Server;
use v4agent::{
    current_unix_ms, discover_workbenches, format_doctor_text, plan_and_apply_setup, run_doctor,
    run_setup_tui, ConnectServer, ControlLimits, ControlPlane, DataPlaneService, DoctorOptions,
    McpServer, SetupOptions, V4AgentDataPlaneClient, V4AgentDataPlaneServer, WorkbenchKind,
};
use v4proto::agent::v1::{QueryRequest, SlicePayloadFormat, TagFilter};
use v4proto::{encode_manifest_protojson, verify_slice_chunk};
use v4stream::{compress_stream, decompress_stream, CompressOptions, CompressionProfile};

#[cfg(unix)]
fn peak_rss_mb() -> f64 {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    if rc != 0 {
        return 0.0;
    }
    #[cfg(target_os = "macos")]
    let bytes = usage.ru_maxrss as f64;
    #[cfg(not(target_os = "macos"))]
    let bytes = (usage.ru_maxrss as f64) * 1024.0;
    bytes / (1024.0 * 1024.0)
}

#[cfg(not(unix))]
fn peak_rss_mb() -> f64 {
    0.0
}

fn generate_acvc_fasta(target_bytes: usize) -> Vec<u8> {
    let motif = b"ACGTACGTACGTTTGCAACCGGTTAAACCCGGGTTTACGT";
    let genes = ["TP53", "BRCA1", "EGFR", "KRAS", "MYC", "BRAF", "ALK", "PIK3CA"];
    let mut out = Vec::with_capacity(target_bytes + 4096);
    let mut idx = 0usize;
    while out.len() < target_bytes {
        let gene = genes[idx % genes.len()];
        let hdr = format!(">ACVC_REC_{:06} [gene={gene}] [panel=ACVC_V4]\n", idx);
        out.extend_from_slice(hdr.as_bytes());
        for row in 0..8 {
            for col in 0..80 {
                out.push(motif[(idx * 5 + row * 7 + col) % motif.len()]);
            }
            out.push(b'\n');
        }
        idx += 1;
    }
    out
}

async fn run_benchmark(size_mb: usize, fast_only: bool) -> Result<(), Box<dyn std::error::Error>> {
    let target_bytes = size_mb * 1024 * 1024;
    let fasta = generate_acvc_fasta(target_bytes);
    let raw_bytes = fasta.len();

    let (v5_compressed_bytes, v5_encode_mbs, v5_decode_mbs, bench_archive) = if fast_only {
        (0usize, 0.0f64, 0.0f64, None)
    } else {
        let t0 = Instant::now();
        let mut v5_archive = Vec::new();
        let v5_opts = CompressOptions {
            fastq: false,
            fast_mode: false,
            profile: CompressionProfile::MaxCompression,
            threads: 4,
            frame_size_bytes: 256 * 1024,
            keyframe_interval: 8,
            cdc: false,
        };
        compress_stream(fasta.as_slice(), &mut v5_archive, &v5_opts)?;
        let v5_enc_sec = t0.elapsed().as_secs_f64();

        let t1 = Instant::now();
        let mut v5_restored = Vec::with_capacity(raw_bytes);
        decompress_stream(v5_archive.as_slice(), &mut v5_restored, 4, usize::MAX)?;
        let v5_dec_sec = t1.elapsed().as_secs_f64();
        assert_eq!(v5_restored.len(), raw_bytes);
        drop(v5_restored);

        let mb = raw_bytes as f64 / (1024.0 * 1024.0);
        let len = v5_archive.len();
        (
            len,
            mb / v5_enc_sec.max(1e-9),
            mb / v5_dec_sec.max(1e-9),
            Some(v5_archive),
        )
    };

    let t2 = Instant::now();
    let mut fast_archive = Vec::new();
    let fast_opts = CompressOptions {
        fastq: false,
        fast_mode: true,
        profile: CompressionProfile::MaxCompression,
        threads: 4,
        frame_size_bytes: 512 * 1024,
        keyframe_interval: 1,
        cdc: false,
    };
    compress_stream(fasta.as_slice(), &mut fast_archive, &fast_opts)?;
    let fast_enc_sec = t2.elapsed().as_secs_f64();

    let t3 = Instant::now();
    let mut fast_restored = Vec::with_capacity(raw_bytes);
    decompress_stream(fast_archive.as_slice(), &mut fast_restored, 4, usize::MAX)?;
    let fast_dec_sec = t3.elapsed().as_secs_f64();
    assert_eq!(fast_restored.len(), raw_bytes);
    drop(fast_restored);
    drop(fasta);

    let archive_for_grpc = bench_archive.unwrap_or_else(|| fast_archive.clone());
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let tmp_path = std::env::temp_dir().join(format!("acvc_bench_{}_{}.v4z", std::process::id(), nanos));
    fs::write(&tmp_path, &archive_for_grpc)?;

    let control = ControlPlane::new(ControlLimits {
        max_records: 100_000,
        max_decoded_bytes: 256 * 1024 * 1024,
        max_response_bytes: 16 * 1024 * 1024,
        ticket_ttl_ms: 300_000,
        archive_roots: Vec::new(),
    });
    let req = QueryRequest {
        archive_uri: tmp_path.to_string_lossy().to_string(),
        accessions: Vec::new(),
        tag_filters: vec![TagFilter {
            key: "gene".to_string(),
            value: "TP53".to_string(),
        }],
        max_records: 0,
        max_decoded_bytes: 0,
        preferred_format: SlicePayloadFormat::DecodedFasta as i32,
        include_ontology_diff: true,
        frame_indices: Vec::new(),
        regions: Vec::new(),
    };

    let manifest = control.issue_slice_ticket(&req, current_unix_ms())?;
    let mut compact_manifest = manifest.clone();
    compact_manifest.hits.truncate(3);
    let compact_protojson = encode_manifest_protojson(&compact_manifest)?;

    let raw_tokens_est = raw_bytes / 4;
    let stage1_tokens_est = compact_protojson.len() / 4;
    let token_reduction_pct = 100.0 * (1.0 - (stage1_tokens_est as f64 / raw_tokens_est as f64));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let incoming = TcpListenerStream::new(listener);
    let server_handle = tokio::spawn(async move {
        let _ = Server::builder()
            .add_service(V4AgentDataPlaneServer::new(DataPlaneService::default()))
            .serve_with_incoming(incoming)
            .await;
    });

    let endpoint = format!("http://{addr}");
    let mut client = V4AgentDataPlaneClient::connect(endpoint).await?;
    let ticket = manifest.slice_ticket.clone().unwrap();

    let t4 = Instant::now();
    let mut stream = client.stream_slice(ticket).await?.into_inner();
    let mut streamed_bytes = 0usize;
    let mut chunk_count = 0usize;
    while let Some(chunk) = stream.message().await? {
        verify_slice_chunk(&chunk)?;
        streamed_bytes += chunk.payload.len();
        chunk_count += 1;
    }
    let grpc_sec = t4.elapsed().as_secs_f64();
    server_handle.abort();
    let _ = fs::remove_file(&tmp_path);

    let mb = raw_bytes as f64 / (1024.0 * 1024.0);
    let grpc_mb = streamed_bytes as f64 / (1024.0 * 1024.0);
    let peak_rss = peak_rss_mb();

    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "rawBytes": raw_bytes,
            "rawMegabytes": mb,
            "fastOnly": fast_only,
            "v5CompressedBytes": v5_compressed_bytes,
            "v5EncodeThroughputMBs": v5_encode_mbs,
            "v5DecodeThroughputMBs": v5_decode_mbs,
            "fastCompressedBytes": fast_archive.len(),
            "fastEncodeThroughputMBs": mb / fast_enc_sec.max(1e-9),
            "fastDecodeThroughputMBs": mb / fast_dec_sec.max(1e-9),
            "grpcStreamedBytes": streamed_bytes,
            "grpcChunkCount": chunk_count,
            "grpcStreamThroughputMBs": grpc_mb / grpc_sec.max(1e-9),
            "rawContextTokensEst": raw_tokens_est,
            "stage1ProtoJsonTokensEst": stage1_tokens_est,
            "tokenSavingsPercent": token_reduction_pct,
            "peakRssMB": peak_rss
        }))?
    );
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 2 && args[1] == "mcp-stdio" {
        let mut limits = ControlLimits::default();
        if let Ok(env_dirs) = std::env::var("V4AGENT_ARCHIVE_DIR") {
            for p in std::env::split_paths(&env_dirs) {
                if !p.as_os_str().is_empty() {
                    limits.archive_roots.push(p);
                }
            }
        }
        let mut i = 2usize;
        while i < args.len() {
            if args[i] == "--archive-dir" && i + 1 < args.len() {
                limits.archive_roots.push(PathBuf::from(&args[i + 1]));
                i += 1;
            }
            i += 1;
        }
        let server = McpServer::new(ControlPlane::new(limits));
        if let Err(err) = server.serve_stdio() {
            eprintln!("v4agent error: {err}");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }

    if args.len() >= 2 && args[1] == "grpc" {
        let mut bind = "127.0.0.1:50051".to_string();
        let mut i = 2usize;
        while i < args.len() {
            if args[i] == "--bind" && i + 1 < args.len() {
                bind = args[i + 1].clone();
                i += 1;
            }
            i += 1;
        }
        let addr: SocketAddr = match bind.parse() {
            Ok(a) => a,
            Err(e) => {
                eprintln!("invalid bind address: {e}");
                return ExitCode::FAILURE;
            }
        };
        if let Err(e) = Server::builder()
            .add_service(V4AgentDataPlaneServer::new(DataPlaneService::default()))
            .serve(addr)
            .await
        {
            eprintln!("gRPC server error: {e}");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }

    if args.len() >= 2 && (args[1] == "connect" || args[1] == "serve") {
        let mut bind = "127.0.0.1:8080".to_string();
        let mut limits = ControlLimits::default();
        if let Ok(env_dirs) = std::env::var("V4AGENT_ARCHIVE_DIR") {
            for p in std::env::split_paths(&env_dirs) {
                if !p.as_os_str().is_empty() {
                    limits.archive_roots.push(p);
                }
            }
        }
        let mut i = 2usize;
        while i < args.len() {
            if args[i] == "--bind" && i + 1 < args.len() {
                bind = args[i + 1].clone();
                i += 1;
            } else if args[i] == "--archive-dir" && i + 1 < args.len() {
                limits.archive_roots.push(PathBuf::from(&args[i + 1]));
                i += 1;
            }
            i += 1;
        }
        let listener = match TcpListener::bind(&bind).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!("connect bind error: {e}");
                return ExitCode::FAILURE;
            }
        };
        let srv = ConnectServer::new(
            ControlPlane::new(limits),
            DataPlaneService::default(),
        );
        if let Err(e) = srv.serve_with_incoming(listener).await {
            eprintln!("ConnectRPC server error: {e}");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }

    if args.len() >= 2 && args[1] == "benchmark" {
        let mut size_mb = 32usize;
        let mut fast_only = false;
        let mut i = 2usize;
        while i < args.len() {
            if args[i] == "--size-mb" && i + 1 < args.len() {
                if let Ok(v) = args[i + 1].parse::<usize>() {
                    size_mb = v.max(1);
                }
                i += 1;
            } else if args[i] == "--fast-only" {
                fast_only = true;
            }
            i += 1;
        }
        if let Err(e) = run_benchmark(size_mb, fast_only).await {
            eprintln!("benchmark error: {e}");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }

    if args.len() >= 2 && (args[1] == "--version" || args[1] == "-V") {
        println!(
            "v4agent {} (header={})",
            env!("CARGO_PKG_VERSION"),
            v4stream::max_frame_header_bytes()
        );
        return ExitCode::SUCCESS;
    }

    if args.len() >= 2 && (args[1] == "--help" || args[1] == "-h") {
        println!(
            "v4agent {}\n\nUsage:\n  v4agent setup [--non-interactive] [--dry-run] [--json] [--archive-dir PATH] [--binary PATH] [--workbench LIST]\n  v4agent doctor [--archive-dir PATH] [--json]\n  v4agent mcp-stdio [--archive-dir PATH]\n  v4agent serve [--bind ADDR] [--archive-dir PATH]\n  v4agent grpc [--bind ADDR]\n  v4agent benchmark [--size-mb N] [--fast-only]\n  v4agent --version",
            env!("CARGO_PKG_VERSION")
        );
        return ExitCode::SUCCESS;
    }

    if args.len() >= 2 && args[1] == "setup" {
        let mut non_interactive = false;
        let mut dry_run = false;
        let mut json_out = false;
        let mut archive_dir: Option<PathBuf> = None;
        let mut binary_path = SetupOptions::default_binary_path();
        let mut workbenches: Vec<WorkbenchKind> = Vec::new();
        let mut i = 2usize;
        while i < args.len() {
            match args[i].as_str() {
                "--non-interactive" => non_interactive = true,
                "--dry-run" => dry_run = true,
                "--json" => json_out = true,
                "--archive-dir" if i + 1 < args.len() => {
                    archive_dir = Some(PathBuf::from(&args[i + 1]));
                    i += 1;
                }
                "--binary" if i + 1 < args.len() => {
                    binary_path = PathBuf::from(&args[i + 1]);
                    i += 1;
                }
                "--workbench" if i + 1 < args.len() => {
                    for part in args[i + 1].split(',') {
                        match WorkbenchKind::parse(part) {
                            Some(k) if !workbenches.contains(&k) => workbenches.push(k),
                            Some(_) => {}
                            None => {
                                eprintln!("unknown workbench: {part}");
                                return ExitCode::FAILURE;
                            }
                        }
                    }
                    i += 1;
                }
                other => {
                    eprintln!("unknown setup flag: {other}");
                    return ExitCode::FAILURE;
                }
            }
            i += 1;
        }

        let is_tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
        if !non_interactive && !dry_run && !json_out && is_tty {
            if let Err(err) = run_setup_tui(binary_path, archive_dir) {
                eprintln!("setup error: {err}");
                return ExitCode::FAILURE;
            }
            return ExitCode::SUCCESS;
        }

        if workbenches.is_empty() {
            match discover_workbenches(None) {
                Ok(found) => {
                    workbenches = found
                        .into_iter()
                        .filter(|w| w.detected || w.already_configured)
                        .map(|w| w.kind)
                        .collect();
                }
                Err(err) => {
                    eprintln!("setup error: {err}");
                    return ExitCode::FAILURE;
                }
            }
        }

        let report = match plan_and_apply_setup(&SetupOptions {
            binary_path,
            archive_dir,
            workbenches,
            dry_run,
            home_override: None,
        }) {
            Ok(r) => r,
            Err(err) => {
                eprintln!("setup error: {err}");
                return ExitCode::FAILURE;
            }
        };

        if json_out {
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_string())
            );
        } else {
            let mode = if report.dry_run { "DRY RUN" } else { "APPLIED" };
            println!(
                "v4agent setup [{mode}] {}/{} ({} cores) - {}",
                report.hardware.os,
                report.hardware.arch,
                report.hardware.cpu_cores,
                report.hardware.accelerator
            );
            for ch in &report.changes {
                let verb = if ch.created { "create" } else { "update" };
                println!("  [{verb}] {} -> {}", ch.label, ch.config_path.display());
                if let Some(bak) = &ch.backup_path {
                    println!("    backup: {}", bak.display());
                }
            }
        }
        return ExitCode::SUCCESS;
    }

    if args.len() >= 2 && args[1] == "doctor" {
        let mut archive_dir: Option<PathBuf> = None;
        let mut json_out = false;
        let mut i = 2usize;
        while i < args.len() {
            match args[i].as_str() {
                "--archive-dir" if i + 1 < args.len() => {
                    archive_dir = Some(PathBuf::from(&args[i + 1]));
                    i += 1;
                }
                "--json" => json_out = true,
                other => {
                    eprintln!("unknown doctor flag: {other}");
                    return ExitCode::FAILURE;
                }
            }
            i += 1;
        }
        let report = run_doctor(&DoctorOptions {
            archive_dir,
            home_override: None,
        });
        if json_out {
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_string())
            );
        } else {
            print!("{}", format_doctor_text(&report));
        }
        return if report.ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }

    println!(
        "v4agent {} (header={})",
        env!("CARGO_PKG_VERSION"),
        v4stream::max_frame_header_bytes()
    );
    ExitCode::SUCCESS
}
