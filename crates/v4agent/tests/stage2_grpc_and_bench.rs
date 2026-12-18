use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::transport::Server;
use tonic::Code;
use v4agent::{
    compute_ticket_digest, current_unix_ms, ControlLimits, ControlPlane, DataPlaneService,
    V4AgentDataPlaneClient, V4AgentDataPlaneServer,
};
use v4proto::agent::v1::{QueryRequest, SlicePayloadFormat, TagFilter};
use v4proto::verify_slice_chunk;
use v4stream::{compress_stream, decompress_stream, CompressOptions};

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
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

fn generate_fasta(records: usize, bases_per_rec: usize) -> (Vec<u8>, Vec<u8>) {
    let motif = b"ACGTACGTACGTTTGCAACCGGTTAAACCCGGGTTTACGT";
    let mut full = Vec::new();
    let mut expected_tp53 = Vec::new();
    for i in 0..records {
        let gene = if i % 2 == 0 { "TP53" } else { "BRCA1" };
        let mut rec = format!(">REC_{:05} [gene={gene}]\n", i).into_bytes();
        for b in 0..bases_per_rec {
            rec.push(motif[(i * 3 + b) % motif.len()]);
        }
        rec.push(b'\n');
        full.extend_from_slice(&rec);
        if gene == "TP53" {
            expected_tp53.extend_from_slice(&rec);
        }
    }
    (full, expected_tp53)
}

#[tokio::test]
async fn stage2_grpc_binary_streaming_and_ticket_security() {
    let tmp = TempDirGuard::new("v4agent_stage2_grpc");
    let archive_path = tmp.path.join("sample.v4z");

    let (full_fasta, expected_tp53) = generate_fasta(400, 8192);
    assert!(full_fasta.len() > 3 * 1024 * 1024);

    let mut archive_bytes = Vec::new();
    let opts = CompressOptions {
        fastq: false,
        fast_mode: false,
        threads: 4,
        frame_size_bytes: 128 * 1024,
        keyframe_interval: 4,
    };
    compress_stream(full_fasta.as_slice(), &mut archive_bytes, &opts).expect("compress");
    fs::write(&archive_path, &archive_bytes).expect("write archive");

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let incoming = TcpListenerStream::new(listener);
    let server_handle = tokio::spawn(async move {
        Server::builder()
            .add_service(V4AgentDataPlaneServer::new(DataPlaneService::default()))
            .serve_with_incoming(incoming)
            .await
            .expect("grpc server");
    });

    let mut client = V4AgentDataPlaneClient::connect(format!("http://{addr}"))
        .await
        .expect("connect");

    let control = ControlPlane::new(ControlLimits {
        max_records: 10_000,
        max_decoded_bytes: 32 * 1024 * 1024,
        max_response_bytes: 4 * 1024 * 1024,
        ticket_ttl_ms: 120_000,
    });

    let req_decoded = QueryRequest {
        archive_uri: archive_path.to_string_lossy().to_string(),
        accessions: Vec::new(),
        tag_filters: vec![TagFilter {
            key: "gene".to_string(),
            value: "TP53".to_string(),
        }],
        max_records: 0,
        max_decoded_bytes: 0,
        preferred_format: SlicePayloadFormat::DecodedFasta as i32,
        include_ontology_diff: true,
    };
    let manifest_dec = control
        .issue_slice_ticket(&req_decoded, current_unix_ms())
        .expect("issue decoded ticket");
    let ticket_dec = manifest_dec.slice_ticket.expect("ticket");

    let mut stream_dec = client
        .stream_slice(ticket_dec.clone())
        .await
        .expect("stream decoded")
        .into_inner();
    let mut reassembled_decoded = Vec::new();
    let mut chunk_count = 0usize;
    let mut saw_final = false;
    while let Some(chunk) = stream_dec.message().await.expect("next chunk") {
        verify_slice_chunk(&chunk).expect("chunk crc32");
        assert_eq!(chunk.sequence_number, chunk_count as u64);
        reassembled_decoded.extend_from_slice(&chunk.payload);
        saw_final = chunk.is_final;
        chunk_count += 1;
    }
    assert!(saw_final);
    assert!(chunk_count > 10);
    assert_eq!(reassembled_decoded, expected_tp53);

    let req_compressed = QueryRequest {
        archive_uri: archive_path.to_string_lossy().to_string(),
        accessions: Vec::new(),
        tag_filters: Vec::new(),
        max_records: 0,
        max_decoded_bytes: 0,
        preferred_format: SlicePayloadFormat::CompressedV4zFrames as i32,
        include_ontology_diff: false,
    };
    let manifest_cmp = control
        .issue_slice_ticket(&req_compressed, current_unix_ms())
        .expect("issue compressed ticket");
    let ticket_cmp = manifest_cmp.slice_ticket.expect("ticket cmp");
    let mut stream_cmp = client
        .stream_slice(ticket_cmp)
        .await
        .expect("stream compressed")
        .into_inner();
    let mut raw_frames = Vec::new();
    while let Some(chunk) = stream_cmp.message().await.expect("next cmp chunk") {
        verify_slice_chunk(&chunk).expect("cmp chunk crc32");
        raw_frames.extend_from_slice(&chunk.payload);
    }
    assert_eq!(raw_frames.len(), manifest_cmp.estimated_compressed_bytes as usize);
    let mut restored_full = Vec::new();
    decompress_stream(raw_frames.as_slice(), &mut restored_full, 4, usize::MAX)
        .expect("decompress streamed frames");
    assert_eq!(restored_full, full_fasta);

    let mut tampered = ticket_dec.clone();
    tampered.estimated_decoded_bytes += 1;
    let err_tampered = client.stream_slice(tampered).await.unwrap_err();
    assert_eq!(err_tampered.code(), Code::InvalidArgument);

    let mut expired = ticket_dec;
    expired.issued_at_unix_ms = 1000;
    expired.expires_at_unix_ms = 2000;
    expired.ticket_digest_sha256 = compute_ticket_digest(&expired);
    let err_expired = client.stream_slice(expired).await.unwrap_err();
    assert_eq!(err_expired.code(), Code::FailedPrecondition);

    server_handle.abort();
}
