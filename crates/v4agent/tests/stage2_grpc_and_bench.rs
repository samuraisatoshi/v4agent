use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use prost::Message;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_stream::wrappers::TcpListenerStream;
use tonic::transport::Server;
use tonic::Code;
use v4agent::{
    compute_ticket_digest, current_unix_ms, ConnectServer, ControlLimits, ControlPlane,
    DataPlaneService, V4AgentDataPlaneClient, V4AgentDataPlaneServer,
};
use v4proto::agent::v1::{QueryRequest, SliceChunk, SliceManifest, SlicePayloadFormat, TagFilter};
use v4proto::verify_slice_chunk;
use v4stream::{compress_stream, decompress_stream, CompressOptions, CompressionProfile};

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
        profile: CompressionProfile::MaxCompression,
        threads: 4,
        frame_size_bytes: 128 * 1024,
        keyframe_interval: 4,
        cdc: false,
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
        archive_roots: Vec::new(),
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
        frame_indices: Vec::new(),
        regions: Vec::new(),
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
        frame_indices: Vec::new(),
        regions: Vec::new(),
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

async fn post_connect_http(
    addr: std::net::SocketAddr,
    path: &str,
    content_type: &str,
    body: &[u8],
) -> (u16, String, Vec<u8>) {
    let mut stream = TcpStream::connect(addr).await.expect("connect connectrpc");
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(req.as_bytes()).await.expect("write head");
    stream.write_all(body).await.expect("write body");
    stream.flush().await.expect("flush");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read resp");
    let hdr_end = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("http head end");
    let hdr_str = String::from_utf8_lossy(&raw[..hdr_end]);
    let mut lines = hdr_str.split("\r\n");
    let status_line = lines.next().expect("status line");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("parse status");
    let mut resp_ct = String::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-type") {
                resp_ct = v.trim().to_ascii_lowercase();
            }
        }
    }
    (status, resp_ct, raw[hdr_end + 4..].to_vec())
}

#[tokio::test]
async fn connectrpc_stage1_and_binary_stage2_stream() {
    let tmp = TempDirGuard::new("v4agent_connectrpc");
    let archive_path = tmp.path.join("connect.v4z");
    let (full_fasta, expected_tp53) = generate_fasta(60, 2048);
    let mut archive_bytes = Vec::new();
    let opts = CompressOptions {
        fastq: false,
        fast_mode: false,
        profile: CompressionProfile::MaxCompression,
        threads: 2,
        frame_size_bytes: 16 * 1024,
        keyframe_interval: 4,
        cdc: false,
    };
    compress_stream(full_fasta.as_slice(), &mut archive_bytes, &opts).expect("compress");
    fs::write(&archive_path, &archive_bytes).expect("write");

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let srv = ConnectServer::new(
        ControlPlane::new(ControlLimits {
            max_records: 10_000,
            max_decoded_bytes: 32 * 1024 * 1024,
            max_response_bytes: 4 * 1024 * 1024,
            ticket_ttl_ms: 120_000,
            archive_roots: Vec::new(),
        }),
        DataPlaneService::with_chunk_bytes(4096),
    );
    let handle = tokio::spawn(async move {
        let _ = srv.serve_with_incoming(listener).await;
    });

    let inspect_req = serde_json::json!({
        "archiveUri": archive_path.to_string_lossy()
    })
    .to_string();
    let (st, ct, body) = post_connect_http(
        addr,
        "/v4proto.agent.v1.ControlPlane/Inspect",
        "application/json",
        inspect_req.as_bytes(),
    )
    .await;
    assert_eq!(st, 200);
    assert!(ct.starts_with("application/json"));
    let inspect_json: serde_json::Value = serde_json::from_slice(&body).expect("inspect json");
    assert_eq!(inspect_json["recordCount"], 60);

    let issue_req = serde_json::json!({
        "archiveUri": archive_path.to_string_lossy(),
        "tagFilters": [{"key": "gene", "value": "TP53"}],
        "preferredFormat": SlicePayloadFormat::DecodedFasta as i32,
        "includeOntologyDiff": true
    })
    .to_string();
    let (st, _, body) = post_connect_http(
        addr,
        "/v4proto.agent.v1.ControlPlane/IssueSliceTicket",
        "application/json",
        issue_req.as_bytes(),
    )
    .await;
    assert_eq!(st, 200);
    let manifest: SliceManifest = serde_json::from_slice(&body).expect("decode manifest");
    let ticket = manifest.slice_ticket.expect("ticket");

    let encoded_ticket = ticket.encode_to_vec();
    let mut connect_req = Vec::with_capacity(5 + encoded_ticket.len());
    connect_req.push(0x00u8);
    connect_req.extend_from_slice(&(encoded_ticket.len() as u32).to_be_bytes());
    connect_req.extend_from_slice(&encoded_ticket);

    let (st, ct, framed) = post_connect_http(
        addr,
        "/v4proto.agent.v1.V4AgentDataPlane/StreamSlice",
        "application/connect+proto",
        &connect_req,
    )
    .await;
    assert_eq!(st, 200);
    assert!(ct.starts_with("application/connect+proto"));

    let mut pos = 0usize;
    let mut reassembled = Vec::new();
    let mut saw_eos = false;
    while pos < framed.len() {
        let flags = framed[pos];
        let len = u32::from_be_bytes([
            framed[pos + 1],
            framed[pos + 2],
            framed[pos + 3],
            framed[pos + 4],
        ]) as usize;
        let payload = &framed[pos + 5..pos + 5 + len];
        pos += 5 + len;
        if flags & 0x02 != 0 {
            saw_eos = true;
            assert_eq!(payload, b"{}");
        } else {
            let chunk = SliceChunk::decode(payload).expect("decode chunk");
            verify_slice_chunk(&chunk).expect("verify chunk");
            reassembled.extend_from_slice(&chunk.payload);
        }
    }
    assert!(saw_eos);
    assert_eq!(reassembled, expected_tp53);

    let mut tampered = ticket;
    tampered.estimated_decoded_bytes += 1;
    let t_bytes = tampered.encode_to_vec();
    let mut bad_req = Vec::with_capacity(5 + t_bytes.len());
    bad_req.push(0x00u8);
    bad_req.extend_from_slice(&(t_bytes.len() as u32).to_be_bytes());
    bad_req.extend_from_slice(&t_bytes);
    let (bad_st, _, _) = post_connect_http(
        addr,
        "/v4proto.agent.v1.V4AgentDataPlane/StreamSlice",
        "application/connect+proto",
        &bad_req,
    )
    .await;
    assert_eq!(bad_st, 400);

    handle.abort();
}

async fn http_request(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    content_type: &str,
    body: &[u8],
) -> (u16, String, Vec<u8>) {
    let mut stream = TcpStream::connect(addr).await.expect("connect gateway");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(req.as_bytes()).await.expect("write head");
    if !body.is_empty() {
        stream.write_all(body).await.expect("write body");
    }
    stream.flush().await.expect("flush");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read resp");
    let hdr_end = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("http head end");
    let hdr_str = String::from_utf8_lossy(&raw[..hdr_end]);
    let mut lines = hdr_str.split("\r\n");
    let status_line = lines.next().expect("status line");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("parse status");
    let mut resp_ct = String::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-type") {
                resp_ct = v.trim().to_ascii_lowercase();
            }
        }
    }
    (status, resp_ct, raw[hdr_end + 4..].to_vec())
}

#[tokio::test]
async fn unified_http_gateway_health_mcp_acp_and_stage2_stream() {
    let tmp = TempDirGuard::new("v4agent_unified_gateway");
    let archive_path = tmp.path.join("gateway.v4z");
    let (full_fasta, expected_tp53) = generate_fasta(40, 1024);
    let mut archive_bytes = Vec::new();
    let opts = CompressOptions {
        fastq: false,
        fast_mode: false,
        profile: CompressionProfile::MaxCompression,
        threads: 2,
        frame_size_bytes: 8 * 1024,
        keyframe_interval: 4,
        cdc: false,
    };
    compress_stream(full_fasta.as_slice(), &mut archive_bytes, &opts).expect("compress");
    fs::write(&archive_path, &archive_bytes).expect("write");

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let srv = ConnectServer::new(
        ControlPlane::new(ControlLimits {
            max_records: 10_000,
            max_decoded_bytes: 32 * 1024 * 1024,
            max_response_bytes: 4 * 1024 * 1024,
            ticket_ttl_ms: 120_000,
            archive_roots: Vec::new(),
        }),
        DataPlaneService::with_chunk_bytes(2048),
    );
    let handle = tokio::spawn(async move {
        let _ = srv.serve_with_incoming(listener).await;
    });

    let (st, _, health_body) = http_request(addr, "GET", "/healthz", "application/json", b"").await;
    assert_eq!(st, 200);
    let health_json: serde_json::Value = serde_json::from_slice(&health_body).expect("health json");
    assert_eq!(health_json["status"], "ok");

    let init_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {}
    })
    .to_string();
    let (st, _, init_body) =
        http_request(addr, "POST", "/mcp", "application/json", init_req.as_bytes()).await;
    assert_eq!(st, 200);
    let init_json: serde_json::Value = serde_json::from_slice(&init_body).expect("init json");
    assert_eq!(init_json["result"]["serverInfo"]["name"], "v4agent");

    let acp_req = serde_json::json!({
        "requestId": "acp-http-1",
        "action": "inspect",
        "arguments": {
            "archiveUri": archive_path.to_string_lossy()
        }
    })
    .to_string();
    let (st, _, acp_body) =
        http_request(addr, "POST", "/acp", "application/json", acp_req.as_bytes()).await;
    assert_eq!(st, 200);
    let acp_json: serde_json::Value = serde_json::from_slice(&acp_body).expect("acp json");
    assert_eq!(acp_json["status"], "ok");
    assert_eq!(acp_json["payload"]["recordCount"], 40);

    let mcp_call = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "issue_slice_ticket",
            "arguments": {
                "archiveUri": archive_path.to_string_lossy(),
                "tagFilters": [{"key": "gene", "value": "TP53"}],
                "preferredFormat": "DECODED_FASTA",
                "includeOntologyDiff": true
            }
        }
    })
    .to_string();
    let (st, _, call_body) =
        http_request(addr, "POST", "/mcp", "application/json", mcp_call.as_bytes()).await;
    assert_eq!(st, 200);
    let call_json: serde_json::Value = serde_json::from_slice(&call_body).expect("mcp call json");
    let manifest_str = call_json["result"]["content"][0]["text"]
        .as_str()
        .expect("protojson text");
    let manifest: SliceManifest = serde_json::from_str(manifest_str).expect("manifest");
    let ticket = manifest.slice_ticket.expect("ticket from mcp");

    let encoded_ticket = ticket.encode_to_vec();
    let mut connect_req = Vec::with_capacity(5 + encoded_ticket.len());
    connect_req.push(0x00u8);
    connect_req.extend_from_slice(&(encoded_ticket.len() as u32).to_be_bytes());
    connect_req.extend_from_slice(&encoded_ticket);

    let (st, ct, framed) = post_connect_http(
        addr,
        "/v4proto.agent.v1.V4AgentDataPlane/StreamSlice",
        "application/connect+proto",
        &connect_req,
    )
    .await;
    assert_eq!(st, 200);
    assert!(ct.starts_with("application/connect+proto"));

    let mut pos = 0usize;
    let mut reassembled = Vec::new();
    while pos < framed.len() {
        let flags = framed[pos];
        let len = u32::from_be_bytes([
            framed[pos + 1],
            framed[pos + 2],
            framed[pos + 3],
            framed[pos + 4],
        ]) as usize;
        let payload = &framed[pos + 5..pos + 5 + len];
        pos += 5 + len;
        if flags & 0x02 == 0 {
            let chunk = SliceChunk::decode(payload).expect("decode chunk");
            verify_slice_chunk(&chunk).expect("verify chunk");
            reassembled.extend_from_slice(&chunk.payload);
        }
    }
    assert_eq!(reassembled, expected_tp53);

    handle.abort();
}

#[tokio::test]
async fn stage2_grpc_frame_indices_streaming() {
    let tmp = TempDirGuard::new("v4agent_stage2_frames");
    let archive_path = tmp.path.join("frames.v4z");
    let (full_fasta, _) = generate_fasta(80, 2048);
    let mut archive_bytes = Vec::new();
    let opts = CompressOptions {
        fastq: false,
        fast_mode: false,
        profile: CompressionProfile::MaxCompression,
        threads: 2,
        frame_size_bytes: 16 * 1024,
        keyframe_interval: 4,
        cdc: false,
    };
    compress_stream(full_fasta.as_slice(), &mut archive_bytes, &opts).expect("compress");
    fs::write(&archive_path, &archive_bytes).expect("write");

    let archive = v4stream::IndexedArchive::open(
        v4stream::FileRangeSource::open(&archive_path).expect("open"),
    )
    .expect("index");
    let target_frame = 2u32;
    let expected = archive.extract_frame(target_frame).expect("extract frame");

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

    let control = ControlPlane::new(ControlLimits::default());
    let req = QueryRequest {
        archive_uri: archive_path.to_string_lossy().to_string(),
        accessions: Vec::new(),
        tag_filters: Vec::new(),
        max_records: 0,
        max_decoded_bytes: 0,
        preferred_format: SlicePayloadFormat::DecodedFasta as i32,
        include_ontology_diff: false,
        frame_indices: vec![target_frame],
        regions: Vec::new(),
    };
    let manifest = control
        .issue_slice_ticket(&req, current_unix_ms())
        .expect("ticket");
    let ticket = manifest.slice_ticket.expect("slice ticket");
    assert_eq!(ticket.target_frame_indices, vec![target_frame]);
    assert!(ticket.frame_ranges.iter().any(|r| r.is_founder_frame));

    let mut stream = client
        .stream_slice(ticket)
        .await
        .expect("stream")
        .into_inner();
    let mut got = Vec::new();
    while let Some(chunk) = stream.message().await.expect("chunk") {
        verify_slice_chunk(&chunk).expect("crc");
        got.extend_from_slice(&chunk.payload);
    }
    assert_eq!(got, expected);
    server_handle.abort();
}

#[tokio::test]
async fn stage2_grpc_and_mcp_region_slicing() {
    let tmp = TempDirGuard::new("v4agent_stage2_region");
    let archive_path = tmp.path.join("region.v4z");
    let mut seq = Vec::with_capacity(60_000);
    for i in 0..60_000usize {
        seq.push(b"ACGT"[(i * 7 + i / 13) % 4]);
    }
    let mut fasta = Vec::new();
    fasta.extend_from_slice(b">chr17\n");
    for line in seq.chunks(60) {
        fasta.extend_from_slice(line);
        fasta.push(b'\n');
    }
    let mut archive_bytes = Vec::new();
    let opts = CompressOptions {
        fastq: false,
        fast_mode: false,
        profile: CompressionProfile::MaxCompression,
        threads: 2,
        frame_size_bytes: 8 * 1024,
        keyframe_interval: 4,
        cdc: true,
    };
    compress_stream(fasta.as_slice(), &mut archive_bytes, &opts).expect("compress");
    fs::write(&archive_path, &archive_bytes).expect("write");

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

    let mcp = v4agent::McpServer::new(ControlPlane::new(ControlLimits::default()));
    let resp = mcp
        .handle_line(
            &serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "issue_slice_ticket",
                    "arguments": {
                        "archiveUri": archive_path.to_string_lossy(),
                        "regions": ["chr17:20001-20250"]
                    }
                }
            })
            .to_string(),
        )
        .expect("mcp resp");
    let txt = serde_json::from_str::<serde_json::Value>(&resp).unwrap()["result"]["content"][0]
        ["text"]
        .as_str()
        .unwrap()
        .to_string();
    let manifest: SliceManifest = serde_json::from_str(&txt).unwrap();
    let ticket = manifest.slice_ticket.expect("region ticket");
    assert_eq!(ticket.regions.len(), 1);
    assert!(ticket.frame_ranges.len() < 5);

    let mut client = V4AgentDataPlaneClient::connect(format!("http://{addr}"))
        .await
        .expect("connect");
    let mut stream = client
        .stream_slice(ticket)
        .await
        .expect("stream")
        .into_inner();
    let mut out = Vec::new();
    while let Some(chunk) = stream.message().await.expect("chunk") {
        verify_slice_chunk(&chunk).expect("crc");
        out.extend_from_slice(&chunk.payload);
    }
    let text = String::from_utf8(out).expect("utf8");
    let mut lines = text.lines();
    assert_eq!(lines.next().unwrap(), ">chr17:20001-20250");
    let got_seq: String = lines.collect();
    assert_eq!(got_seq.as_bytes(), &seq[20_000..20_250]);
    server_handle.abort();
}
