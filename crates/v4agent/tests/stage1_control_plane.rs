use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use v4agent::{
    current_unix_ms, validate_ticket, AcpRouter, AgentErrorCode, ControlLimits, ControlPlane,
    McpServer,
};
use v4proto::agent::v1::{QueryRequest, SliceManifest, SlicePayloadFormat};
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

fn write_sample_archive(path: &PathBuf, records: usize, salt: &str) {
    let mut fasta = Vec::new();
    let motif = b"ACGTACGTACGTACGTACGTACGTACGTACGT";
    for i in 0..records {
        let gene = if i % 2 == 0 { "TP53" } else { "BRCA1" };
        let header = format!(">SAMPLE_{salt}_{:03} [gene={gene}] [cohort=ACVC]\n", i);
        fasta.extend_from_slice(header.as_bytes());
        for rep in 0..8 {
            fasta.extend_from_slice(motif);
            if rep == 3 && salt == "B" {
                fasta.extend_from_slice(b"TTTTGGGG");
            }
        }
        fasta.push(b'\n');
    }
    let mut archive = Vec::new();
    let opts = CompressOptions {
        fastq: false,
        fast_mode: false,
        profile: CompressionProfile::MaxCompression,
        threads: 2,
        frame_size_bytes: 1024,
        keyframe_interval: 3,
        cdc: false,
    };
    compress_stream(fasta.as_slice(), &mut archive, &opts).expect("compress sample");
    fs::write(path, &archive).expect("write sample archive");
}

fn assert_no_raw_dna(json_text: &str) {
    assert!(!json_text.contains("ACGTACGTACGTACGT"));
    assert!(!json_text.contains("TTTTGGGG"));
}

#[test]
fn mcp_stage1_tools_and_zero_raw_dna() {
    let tmp = TempDirGuard::new("v4agent_stage1_mcp");
    let path_a = tmp.path.join("a.v4z");
    let path_b = tmp.path.join("b.v4z");
    write_sample_archive(&path_a, 12, "A");
    write_sample_archive(&path_b, 14, "B");

    let server = McpServer::new(ControlPlane::new(ControlLimits::default()));

    let init_resp: Value = serde_json::from_str(
        &server
            .handle_line(&json!({"jsonrpc":"2.0","id":1,"method":"initialize"}).to_string())
            .expect("init resp"),
    )
    .expect("json");
    assert_eq!(init_resp["result"]["serverInfo"]["name"], "v4agent");

    let list_resp: Value = serde_json::from_str(
        &server
            .handle_line(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}).to_string())
            .expect("list resp"),
    )
    .expect("json");
    let tools = list_resp["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 8);

    let inspect_raw = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "inspect",
                    "arguments": { "archiveUri": path_a.to_string_lossy() }
                }
            })
            .to_string(),
        )
        .expect("inspect resp");
    assert_no_raw_dna(&inspect_raw);
    let inspect_val: Value = serde_json::from_str(&inspect_raw).expect("json");
    assert_eq!(inspect_val["result"]["isError"], false);

    let search_raw = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "search_headers",
                    "arguments": {
                        "archiveUri": path_a.to_string_lossy(),
                        "tagFilters": [{"key": "gene", "value": "TP53"}]
                    }
                }
            })
            .to_string(),
        )
        .expect("search resp");
    assert_no_raw_dna(&search_raw);
    let search_val: Value = serde_json::from_str(&search_raw).expect("json");
    let search_text = search_val["result"]["content"][0]["text"]
        .as_str()
        .expect("search text");
    let search_body: Value = serde_json::from_str(search_text).expect("search json");
    assert_eq!(search_body["matchedCount"], 6);

    let diff_raw = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "ontological_diff",
                    "arguments": {
                        "archiveA": path_a.to_string_lossy(),
                        "archiveB": path_b.to_string_lossy()
                    }
                }
            })
            .to_string(),
        )
        .expect("diff resp");
    assert_no_raw_dna(&diff_raw);
    let diff_val: Value = serde_json::from_str(&diff_raw).expect("json");
    let diff_text = diff_val["result"]["content"][0]["text"]
        .as_str()
        .expect("diff text");
    let diff_body: Value = serde_json::from_str(diff_text).expect("diff json");
    assert!(diff_body["totalBasesDelta"].as_i64().unwrap() > 0);
}

#[test]
fn acp_handoff_ticket_determinism_and_typed_errors() {
    let tmp = TempDirGuard::new("v4agent_stage1_acp");
    let path_a = tmp.path.join("a.v4z");
    write_sample_archive(&path_a, 12, "A");

    let control = ControlPlane::new(ControlLimits {
        max_records: 4,
        max_decoded_bytes: 64 * 1024,
        max_response_bytes: 512 * 1024,
        ticket_ttl_ms: 60_000,
        archive_roots: Vec::new(),
    });

    let req = QueryRequest {
        archive_uri: path_a.to_string_lossy().to_string(),
        accessions: Vec::new(),
        tag_filters: vec![v4proto::agent::v1::TagFilter {
            key: "gene".to_string(),
            value: "BRCA1".to_string(),
        }],
        max_records: 0,
        max_decoded_bytes: 0,
        preferred_format: SlicePayloadFormat::DecodedFasta as i32,
        include_ontology_diff: true,
        frame_indices: Vec::new(),
        regions: Vec::new(),
    };

    let fixed_now = 1_700_000_000_000u64;
    let m1 = control.issue_slice_ticket(&req, fixed_now).expect("manifest 1");
    let m2 = control.issue_slice_ticket(&req, fixed_now).expect("manifest 2");
    assert_eq!(m1, m2);
    assert!(m1.truncated_by_budget);
    assert_eq!(m1.matched_record_count, 4);

    let ticket = m1.slice_ticket.as_ref().expect("ticket present");
    assert_eq!(ticket.archive_sha256.len(), 32);
    assert_eq!(ticket.ticket_digest_sha256.len(), 32);
    assert!(!ticket.frame_ranges.is_empty());
    assert!(validate_ticket(ticket, fixed_now + 1000).is_ok());

    let expired_err = validate_ticket(ticket, fixed_now + 60_001).unwrap_err();
    assert_eq!(expired_err.code, AgentErrorCode::ErrTicketExpired);

    let mut tampered = ticket.clone();
    tampered.estimated_decoded_bytes += 1;
    let invalid_err = validate_ticket(&tampered, fixed_now + 1000).unwrap_err();
    assert_eq!(invalid_err.code, AgentErrorCode::ErrTicketInvalid);

    let router = AcpRouter::new(control);
    let acp_out = router.dispatch(
        &json!({
            "requestId": "acp-1",
            "action": "issue_slice_ticket",
            "arguments": {
                "archiveUri": path_a.to_string_lossy(),
                "tagFilters": [{"key": "gene", "value": "TP53"}]
            }
        })
        .to_string(),
        fixed_now,
    );
    assert_no_raw_dna(&acp_out);
    let acp_val: Value = serde_json::from_str(&acp_out).expect("acp json");
    assert_eq!(acp_val["status"], "ok");
    assert_eq!(acp_val["stage"], 1);
    let manifest_roundtrip: SliceManifest =
        serde_json::from_value(acp_val["payload"].clone()).expect("protojson manifest");
    assert!(manifest_roundtrip.slice_ticket.is_some());

    let missing_out = router.dispatch(
        &json!({
            "requestId": "acp-2",
            "action": "inspect",
            "arguments": { "archiveUri": "/nonexistent/missing.v4z" }
        })
        .to_string(),
        fixed_now,
    );
    let missing_val: Value = serde_json::from_str(&missing_out).expect("missing json");
    assert_eq!(missing_val["status"], "error");
    assert_eq!(missing_val["error"]["code"], "ERR_ARCHIVE_NOT_FOUND");
}

#[test]
fn mcp_stdio_binary_subprocess_end_to_end() {
    let tmp = TempDirGuard::new("v4agent_mcp_stdio_subproc");
    let path_a = tmp.path.join("a.v4z");
    let path_b = tmp.path.join("b.v4z");
    write_sample_archive(&path_a, 10, "A");
    write_sample_archive(&path_b, 12, "B");

    let mut child = Command::new(env!("CARGO_BIN_EXE_v4agent"))
        .arg("mcp-stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn v4agent mcp-stdio");

    let mut stdin = child.stdin.take().expect("child stdin");
    let requests = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "inspect",
                "arguments": { "archiveUri": path_a.to_string_lossy() }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "search_headers",
                "arguments": {
                    "archiveUri": path_a.to_string_lossy(),
                    "tagFilters": [{"key": "gene", "value": "TP53"}]
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "ontological_diff",
                "arguments": {
                    "archiveA": path_a.to_string_lossy(),
                    "archiveB": path_b.to_string_lossy()
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "issue_slice_ticket",
                "arguments": {
                    "archiveUri": path_a.to_string_lossy(),
                    "tagFilters": [{"key": "gene", "value": "TP53"}],
                    "preferredFormat": "DECODED_FASTA",
                    "includeOntologyDiff": true
                }
            }
        }),
    ];
    for req in &requests {
        writeln!(stdin, "{req}").expect("write jsonrpc line");
    }
    stdin.flush().expect("flush stdin");
    drop(stdin);

    let stdout = child.stdout.take().expect("child stdout");
    let lines: Vec<String> = BufReader::new(stdout)
        .lines()
        .collect::<Result<Vec<_>, _>>()
        .expect("read stdout lines");
    let status = child.wait().expect("wait v4agent mcp-stdio");
    assert!(status.success());
    assert_eq!(lines.len(), 6);

    for (idx, line) in lines.iter().enumerate() {
        assert_no_raw_dna(line);
        let val: Value = serde_json::from_str(line).expect("parse response line");
        assert_eq!(val["id"], (idx + 1) as i64);
        assert!(val.get("error").is_none());
    }

    let search_txt = serde_json::from_str::<Value>(&lines[3]).unwrap()["result"]["content"][0]
        ["text"]
        .as_str()
        .unwrap()
        .to_string();
    let search_json: Value = serde_json::from_str(&search_txt).unwrap();
    assert_eq!(search_json["matchedCount"], 5);

    let manifest_txt = serde_json::from_str::<Value>(&lines[5]).unwrap()["result"]["content"][0]
        ["text"]
        .as_str()
        .unwrap()
        .to_string();
    let manifest: SliceManifest = serde_json::from_str(&manifest_txt).unwrap();
    let ticket = manifest.slice_ticket.expect("ticket issued via mcp-stdio");
    assert!(validate_ticket(&ticket, current_unix_ms()).is_ok());
}

#[test]
fn frame_indices_ticket_closure_and_error_handling() {
    let tmp = TempDirGuard::new("v4agent_frame_ticket");
    let path_a = tmp.path.join("a.v4z");
    let path_b = tmp.path.join("b.v4z");

    let mut fasta_a = Vec::new();
    let mut fasta_b = Vec::new();
    for i in 0..16usize {
        let hdr = format!(">CHR1_SEG_{:02}\n", i);
        fasta_a.extend_from_slice(hdr.as_bytes());
        fasta_b.extend_from_slice(hdr.as_bytes());
        let mut seq = vec![b'A'; 1024];
        for (j, b) in seq.iter_mut().enumerate() {
            *b = b"ACGT"[(i * 7 + j * 3) % 4];
        }
        fasta_a.extend_from_slice(&seq);
        if i == 5 {
            seq[200] = if seq[200] == b'A' { b'G' } else { b'A' };
        }
        fasta_b.extend_from_slice(&seq);
        fasta_a.push(b'\n');
        fasta_b.push(b'\n');
    }
    let opts = CompressOptions {
        fastq: false,
        fast_mode: false,
        profile: CompressionProfile::MaxCompression,
        threads: 2,
        frame_size_bytes: 2048,
        keyframe_interval: 4,
        cdc: true,
    };
    let mut arc_a = Vec::new();
    let mut arc_b = Vec::new();
    compress_stream(fasta_a.as_slice(), &mut arc_a, &opts).expect("compress a");
    compress_stream(fasta_b.as_slice(), &mut arc_b, &opts).expect("compress b");
    fs::write(&path_a, &arc_a).expect("write a");
    fs::write(&path_b, &arc_b).expect("write b");

    let server = McpServer::new(ControlPlane::new(ControlLimits::default()));
    let diff_raw = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "diff_archives",
                    "arguments": {
                        "archiveA": path_a.to_string_lossy(),
                        "archiveB": path_b.to_string_lossy()
                    }
                }
            })
            .to_string(),
        )
        .expect("diff");
    let diff_text = serde_json::from_str::<Value>(&diff_raw).unwrap()["result"]["content"][0]
        ["text"]
        .as_str()
        .unwrap()
        .to_string();
    let diff_json: Value = serde_json::from_str(&diff_text).unwrap();
    let div_frames: Vec<u32> = diff_json["divergentFrameIndicesA"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_u64().unwrap() as u32)
        .collect();
    assert!(!div_frames.is_empty());

    let ticket_raw = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "issue_slice_ticket",
                    "arguments": {
                        "archiveUri": path_a.to_string_lossy(),
                        "frameIndices": div_frames
                    }
                }
            })
            .to_string(),
        )
        .expect("ticket");
    let ticket_text = serde_json::from_str::<Value>(&ticket_raw).unwrap()["result"]["content"][0]
        ["text"]
        .as_str()
        .unwrap()
        .to_string();
    let manifest: SliceManifest = serde_json::from_str(&ticket_text).unwrap();
    let ticket = manifest.slice_ticket.expect("frame ticket");
    assert_eq!(ticket.target_frame_indices, div_frames);
    assert!(ticket.record_indices.is_empty());
    assert!(!ticket.frame_ranges.is_empty());
    assert!(validate_ticket(&ticket, current_unix_ms()).is_ok());

    let bad_raw = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "issue_slice_ticket",
                    "arguments": {
                        "archiveUri": path_a.to_string_lossy(),
                        "frameIndices": [999999]
                    }
                }
            })
            .to_string(),
        )
        .expect("bad ticket");
    let bad_val: Value = serde_json::from_str(&bad_raw).unwrap();
    assert_eq!(bad_val["error"]["data"]["errorCode"], "ERR_INVALID_PARAMS");
}

#[test]
fn mcp_summarize_divergent_edits_compact_and_bounded() {
    let tmp = TempDirGuard::new("v4agent_edits_mcp");
    let path_a = tmp.path.join("a.v4z");
    let path_b = tmp.path.join("b.v4z");

    let mut seq_a = Vec::with_capacity(40_000);
    for i in 0..40_000usize {
        seq_a.push(b"ACGT"[(i * 7 + (i / 11) * 3) % 4]);
    }
    let mut seq_b = seq_a.clone();
    seq_b[15_000] = match seq_b[15_000] {
        b'A' => b'G',
        _ => b'A',
    };

    let mut fa = Vec::new();
    let mut fb = Vec::new();
    fa.extend_from_slice(b">chr1\n");
    fb.extend_from_slice(b">chr1\n");
    for r in seq_a.chunks(80) {
        fa.extend_from_slice(r);
        fa.push(b'\n');
    }
    for r in seq_b.chunks(80) {
        fb.extend_from_slice(r);
        fb.push(b'\n');
    }
    let opts = CompressOptions {
        frame_size_bytes: 8 * 1024,
        keyframe_interval: 1,
        cdc: true,
        ..Default::default()
    };
    let mut arc_a = Vec::new();
    let mut arc_b = Vec::new();
    compress_stream(fa.as_slice(), &mut arc_a, &opts).expect("comp a");
    compress_stream(fb.as_slice(), &mut arc_b, &opts).expect("comp b");
    fs::write(&path_a, &arc_a).expect("write a");
    fs::write(&path_b, &arc_b).expect("write b");

    let server = McpServer::new(ControlPlane::new(ControlLimits::default()));
    let resp = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "summarize_divergent_edits",
                    "arguments": {
                        "archiveA": path_a.to_string_lossy(),
                        "archiveB": path_b.to_string_lossy()
                    }
                }
            })
            .to_string(),
        )
        .expect("resp");
    let txt = serde_json::from_str::<Value>(&resp).unwrap()["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    let body: Value = serde_json::from_str(&txt).unwrap();
    assert!(body["blocksAnalyzed"].as_u64().unwrap() >= 1);
    assert_eq!(body["totalSubstitutions"], 1);
    assert_eq!(body["structuralBlocksSkipped"], 0);
}

#[test]
fn mcp_discovery_resources_prompts_and_cohort_diff() {
    let tmp = TempDirGuard::new("v4agent_cohort_mcp");
    let path_a = tmp.path.join("a.v4z");
    let path_b = tmp.path.join("b.v4z");
    let path_c = tmp.path.join("c.v4z");
    write_sample_archive(&path_a, 8, "A");
    write_sample_archive(&path_b, 8, "A");
    write_sample_archive(&path_c, 10, "B");

    let limits = ControlLimits {
        archive_roots: vec![tmp.path.clone()],
        ..ControlLimits::default()
    };
    let server = McpServer::new(ControlPlane::new(limits));

    let init_resp: Value = serde_json::from_str(
        &server
            .handle_line(&json!({"jsonrpc":"2.0","id":1,"method":"initialize"}).to_string())
            .unwrap(),
    )
    .unwrap();
    assert!(init_resp["result"]["capabilities"].get("resources").is_some());
    assert!(init_resp["result"]["capabilities"].get("prompts").is_some());

    let res_list: Value = serde_json::from_str(
        &server
            .handle_line(&json!({"jsonrpc":"2.0","id":2,"method":"resources/list"}).to_string())
            .unwrap(),
    )
    .unwrap();
    let resources = res_list["result"]["resources"].as_array().unwrap();
    assert_eq!(resources.len(), 3);
    assert_eq!(resources[0]["uri"], "v4z://a.v4z");

    let res_read: Value = serde_json::from_str(
        &server
            .handle_line(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "resources/read",
                    "params": { "uri": "v4z://a.v4z" }
                })
                .to_string(),
            )
            .unwrap(),
    )
    .unwrap();
    let txt = res_read["result"]["contents"][0]["text"].as_str().unwrap();
    assert_no_raw_dna(txt);
    let inspect_json: Value = serde_json::from_str(txt).unwrap();
    assert_eq!(inspect_json["recordCount"], 8);

    let traversal: Value = serde_json::from_str(
        &server
            .handle_line(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 4,
                    "method": "resources/read",
                    "params": { "uri": "v4z://../../etc/passwd" }
                })
                .to_string(),
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(traversal["error"]["data"]["errorCode"], "ERR_INVALID_PARAMS");

    let prompts_list: Value = serde_json::from_str(
        &server
            .handle_line(&json!({"jsonrpc":"2.0","id":5,"method":"prompts/list"}).to_string())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(prompts_list["result"]["prompts"].as_array().unwrap().len(), 3);

    let prompt_get: Value = serde_json::from_str(
        &server
            .handle_line(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 6,
                    "method": "prompts/get",
                    "params": {
                        "name": "compare_assemblies",
                        "arguments": { "archiveA": "a.v4z", "archiveB": "c.v4z" }
                    }
                })
                .to_string(),
            )
            .unwrap(),
    )
    .unwrap();
    assert!(prompt_get["result"]["messages"][0]["content"]["text"]
        .as_str()
        .unwrap()
        .contains("diff_archives"));

    let list_raw = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": { "name": "list_archives", "arguments": {} }
            })
            .to_string(),
        )
        .unwrap();
    let list_txt = serde_json::from_str::<Value>(&list_raw).unwrap()["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    let list_body: Value = serde_json::from_str(&list_txt).unwrap();
    assert_eq!(list_body["count"], 3);

    let cohort_raw = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 8,
                "method": "tools/call",
                "params": {
                    "name": "diff_cohort",
                    "arguments": {
                        "archives": [
                            path_a.to_string_lossy(),
                            path_b.to_string_lossy(),
                            path_c.to_string_lossy()
                        ]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
    assert_no_raw_dna(&cohort_raw);
    let cohort_txt = serde_json::from_str::<Value>(&cohort_raw).unwrap()["result"]["content"][0]
        ["text"]
        .as_str()
        .unwrap()
        .to_string();
    let cohort_body: Value = serde_json::from_str(&cohort_txt).unwrap();
    assert_eq!(cohort_body["archiveCount"], 3);
    assert_eq!(cohort_body["pairwise"].as_array().unwrap().len(), 3);
}
