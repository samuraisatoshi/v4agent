use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use v4agent::acp::AcpRouter;
use v4agent::connect::ConnectServer;
use v4agent::control::{ControlLimits, ControlPlane};
use v4agent::grpc::DataPlaneService;
use v4agent::mcp::McpServer;
use v4stream::{compress_stream, CompressOptions, CompressionProfile};

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let path = std::env::temp_dir().join(format!("{prefix}_{}_{}", std::process::id(), nanos));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn make_dna(seed: u64, len: usize) -> Vec<u8> {
    const BASES: [u8; 4] = *b"ACGT";
    let mut s = seed;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        out.push(BASES[((s >> 33) & 3) as usize]);
    }
    out
}

fn wrap_fasta(records: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, seq) in records {
        out.push(b'>');
        out.extend_from_slice(name.as_bytes());
        out.push(b'\n');
        for line in seq.chunks(60) {
            out.extend_from_slice(line);
            out.push(b'\n');
        }
    }
    out
}

fn write_pair(dir: &TempDirGuard) -> (PathBuf, PathBuf) {
    let chr1_a = make_dna(0x1111, 500_000);
    let chr2 = make_dna(0x2222, 200_000);
    let mut chr1_b = Vec::with_capacity(chr1_a.len() + 1);
    chr1_b.extend_from_slice(&chr1_a[..10_000]);
    chr1_b.push(b'T');
    chr1_b.extend_from_slice(&chr1_a[10_000..]);

    let opts = CompressOptions {
        fastq: false,
        fast_mode: false,
        profile: CompressionProfile::StreamOptimized,
        threads: 2,
        frame_size_bytes: 32 * 1024,
        keyframe_interval: 1,
        cdc: true,
    };
    let mut a_bytes = Vec::new();
    let mut b_bytes = Vec::new();
    compress_stream(
        wrap_fasta(&[("chr1", &chr1_a), ("chr2", &chr2)]).as_slice(),
        &mut a_bytes,
        &opts,
    )
    .expect("compress a");
    compress_stream(
        wrap_fasta(&[("chr1", &chr1_b), ("chr2", &chr2)]).as_slice(),
        &mut b_bytes,
        &opts,
    )
    .expect("compress b");

    let pa = dir.path.join("a.v4z");
    let pb = dir.path.join("b.v4z");
    fs::write(&pa, &a_bytes).expect("write a");
    fs::write(&pb, &b_bytes).expect("write b");
    (pa, pb)
}

#[test]
fn mcp_and_acp_diff_archives_bounded_and_zero_raw_dna() {
    let tmp = TempDirGuard::new("v4agent_diff_mcp");
    let (pa, pb) = write_pair(&tmp);

    let mcp = McpServer::new(ControlPlane::new(ControlLimits::default()));
    let tools_resp: Value = serde_json::from_str(
        &mcp.handle_line(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#)
            .expect("tools/list"),
    )
    .expect("parse tools/list");
    let names: Vec<&str> = tools_resp["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(names.contains(&"diff_archives"));

    let call = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "diff_archives",
            "arguments": {
                "archiveA": pa.to_string_lossy(),
                "archiveB": pb.to_string_lossy(),
                "maxFrameIndices": 2
            }
        }
    })
    .to_string();
    let call_resp: Value = serde_json::from_str(&mcp.handle_line(&call).expect("call")).unwrap();
    let text = call_resp["result"]["content"][0]["text"].as_str().unwrap();
    assert!(!text.contains("ACGTACGTACGTACGT"));
    let payload: Value = serde_json::from_str(text).unwrap();
    assert_eq!(payload["fingerprintMode"], "sequence-sha256");
    assert_eq!(payload["identicalRecords"], 1);
    assert_eq!(payload["changedRecords"], 1);
    assert!(payload["bytesSkippedPctA"].as_f64().unwrap() > 60.0);
    assert!(payload["divergentFrameIndicesA"].as_array().unwrap().len() <= 2);

    let acp = AcpRouter::new(ControlPlane::new(ControlLimits::default()));
    let acp_req = json!({
        "requestId": "acp-diff-1",
        "action": "diff_archives",
        "arguments": {
            "archiveA": pa.to_string_lossy(),
            "archiveB": pb.to_string_lossy()
        }
    })
    .to_string();
    let acp_resp: Value = serde_json::from_str(&acp.dispatch(&acp_req, 1_700_000_000_000)).unwrap();
    assert_eq!(acp_resp["status"], "ok");
    assert_eq!(acp_resp["payload"]["fingerprintMode"], "sequence-sha256");
}

#[tokio::test]
async fn connectrpc_diff_archives_endpoint() {
    let tmp = TempDirGuard::new("v4agent_diff_connect");
    let (pa, pb) = write_pair(&tmp);

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let srv = ConnectServer::new(
        ControlPlane::new(ControlLimits::default()),
        DataPlaneService::default(),
    );
    let handle = tokio::spawn(async move {
        let _ = srv.serve_with_incoming(listener).await;
    });

    let body = json!({
        "archiveA": pa.to_string_lossy(),
        "archiveB": pb.to_string_lossy()
    })
    .to_string();
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    let req = format!(
        "POST /v4proto.agent.v1.ControlPlane/DiffArchives HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(req.as_bytes()).await.expect("write");
    stream.flush().await.expect("flush");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read");
    let hdr_end = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("hdr");
    let hdr = String::from_utf8_lossy(&raw[..hdr_end]);
    assert!(hdr.starts_with("HTTP/1.1 200"));
    let parsed: Value = serde_json::from_slice(&raw[hdr_end + 4..]).expect("json");
    assert_eq!(parsed["fingerprintMode"], "sequence-sha256");
    assert!(parsed["bytesSkippedPctA"].as_f64().unwrap() > 60.0);

    handle.abort();
}

#[test]
fn mcp_initialize_instructions_and_complete_input_schemas() {
    let mcp = McpServer::new(ControlPlane::new(ControlLimits::default()));

    let init_resp: Value = serde_json::from_str(
        &mcp.handle_line(r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#)
            .expect("initialize"),
    )
    .expect("parse initialize");
    let instructions = init_resp["result"]["instructions"]
        .as_str()
        .expect("instructions string");
    assert!(!instructions.is_empty());
    assert!(instructions.contains("archiveUri"));
    assert!(instructions.contains("tagFilters"));

    let list_resp: Value = serde_json::from_str(
        &mcp.handle_line(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#)
            .expect("tools/list"),
    )
    .expect("parse tools/list");
    let tools = list_resp["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 6);

    for tool in tools {
        let name = tool["name"].as_str().unwrap();
        let schema = &tool["inputSchema"];
        assert_eq!(schema["additionalProperties"], json!(false), "{name} additionalProperties");
        let props = schema["properties"].as_object().expect("properties object");
        for (prop_name, prop_def) in props {
            let desc = prop_def["description"].as_str().unwrap_or("");
            assert!(!desc.is_empty(), "{name}.{prop_name} missing description");
        }
        if name == "search_headers" || name == "issue_slice_ticket" {
            let items = &props["tagFilters"]["items"];
            assert_eq!(items["type"], "object");
            assert_eq!(items["additionalProperties"], json!(false));
            assert_eq!(items["required"], json!(["key", "value"]));
            assert_eq!(items["properties"]["key"]["type"], "string");
            assert_eq!(items["properties"]["value"]["type"], "string");
        }
        if name == "issue_slice_ticket" {
            assert_eq!(
                props["preferredFormat"]["enum"],
                json!([
                    "UNSPECIFIED",
                    "COMPRESSED_V4Z_FRAMES",
                    "DECODED_FASTA",
                    "DECODED_FASTQ"
                ])
            );
        }
    }

    let bad_call = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "search_headers",
            "arguments": {
                "archiveUri": "/tmp/missing.v4z",
                "tagFilters": ["gene=TP53"]
            }
        }
    })
    .to_string();
    let bad_resp: Value = serde_json::from_str(&mcp.handle_line(&bad_call).expect("bad call"))
        .expect("parse bad call");
    let err_msg = bad_resp["error"]["message"].as_str().expect("error message");
    assert!(err_msg.contains("\"key\": \"gene\", \"value\": \"TP53\""), "{err_msg}");
}
