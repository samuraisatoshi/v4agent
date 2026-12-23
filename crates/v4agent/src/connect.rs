use std::sync::Arc;

use prost::Message;
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tonic::Code;
use v4proto::agent::v1::{QueryRequest, RegionQuery, SlicePayloadFormat, SliceTicket, TagFilter};
use v4proto::encode_manifest_protojson;
use v4stream::{FileRangeSource, GenomicRegion, HttpRangeSource};

use crate::acp::AcpRouter;
use crate::control::{current_unix_ms, resolve_archive_path, validate_ticket, ControlPlane};
use crate::error::{AgentError, AgentErrorCode};
use crate::grpc::{drive_slice_source, DataPlaneService};
use crate::mcp::McpServer;

const MAX_HTTP_BODY_BYTES: usize = 16 * 1024 * 1024;
const MAX_HTTP_HEADER_BYTES: usize = 64 * 1024;

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct InspectInput {
    archive_uri: String,
}

impl Default for InspectInput {
    fn default() -> Self {
        Self {
            archive_uri: String::new(),
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct SearchHeadersInput {
    archive_uri: String,
    accessions: Vec<String>,
    tag_filters: Vec<TagFilterInput>,
    limit: Option<u32>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct TagFilterInput {
    key: String,
    value: String,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct OntologicalDiffInput {
    archive_a: String,
    archive_b: String,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct DiffArchivesInput {
    archive_a: String,
    archive_b: String,
    strict_bytes: bool,
    max_record_diffs: Option<usize>,
    max_frame_indices: Option<usize>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct SummarizeEditsInput {
    archive_a: String,
    archive_b: String,
    strict_bytes: bool,
    max_blocks: Option<usize>,
    max_events_per_block: Option<usize>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct DiffCohortInput {
    archives: Vec<String>,
    strict_bytes: bool,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct IssueSliceTicketInput {
    archive_uri: String,
    accessions: Vec<String>,
    tag_filters: Vec<TagFilterInput>,
    frame_indices: Vec<u32>,
    regions: Vec<String>,
    max_records: u32,
    max_decoded_bytes: u64,
    preferred_format: i32,
    include_ontology_diff: bool,
}

#[derive(Clone)]
pub struct ConnectServer {
    control: Arc<ControlPlane>,
    data: DataPlaneService,
}

impl ConnectServer {
    pub fn new(control: ControlPlane, data: DataPlaneService) -> Self {
        Self {
            control: Arc::new(control),
            data,
        }
    }

    pub async fn serve_with_incoming(self, listener: TcpListener) -> Result<(), std::io::Error> {
        loop {
            let (socket, _) = listener.accept().await?;
            let srv = self.clone();
            tokio::spawn(async move {
                let _ = srv.handle_connection(socket).await;
            });
        }
    }

    async fn handle_connection(&self, mut socket: TcpStream) -> Result<(), std::io::Error> {
        let mut raw = Vec::with_capacity(4096);
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            if let Some(pos) = find_header_end(&raw) {
                break pos;
            }
            if raw.len() > MAX_HTTP_HEADER_BYTES {
                return write_json_error(
                    &mut socket,
                    400,
                    "invalid_argument",
                    "HTTP headers exceed maximum size",
                )
                .await;
            }
            let n = socket.read(&mut chunk).await?;
            if n == 0 {
                return Ok(());
            }
            raw.extend_from_slice(&chunk[..n]);
        };

        let header_text = String::from_utf8_lossy(&raw[..header_end]).into_owned();
        let mut lines = header_text.split("\r\n");
        let Some(request_line) = lines.next() else {
            return write_json_error(&mut socket, 400, "invalid_argument", "empty HTTP request")
                .await;
        };
        let mut req_parts = request_line.split_whitespace();
        let method = req_parts.next().unwrap_or("");
        let full_target = req_parts.next().unwrap_or("");
        let path = full_target.split('?').next().unwrap_or(full_target);

        let mut content_length = 0usize;
        let mut content_type = String::new();
        for line in lines {
            if let Some((name, val)) = line.split_once(':') {
                if name.trim().eq_ignore_ascii_case("content-length") {
                    content_length = val.trim().parse::<usize>().unwrap_or(usize::MAX);
                } else if name.trim().eq_ignore_ascii_case("content-type") {
                    content_type = val.trim().to_ascii_lowercase();
                }
            }
        }
        if content_length > MAX_HTTP_BODY_BYTES {
            return write_json_error(
                &mut socket,
                400,
                "invalid_argument",
                "request body exceeds limit",
            )
            .await;
        }

        let body_start = header_end + 4;
        let mut body = Vec::with_capacity(content_length);
        if raw.len() > body_start {
            let take = (raw.len() - body_start).min(content_length);
            body.extend_from_slice(&raw[body_start..body_start + take]);
        }
        while body.len() < content_length {
            let need = content_length - body.len();
            let to_read = need.min(chunk.len());
            let n = socket.read(&mut chunk[..to_read]).await?;
            if n == 0 {
                return write_json_error(
                    &mut socket,
                    400,
                    "invalid_argument",
                    "truncated HTTP request body",
                )
                .await;
            }
            body.extend_from_slice(&chunk[..n]);
        }

        if method == "GET" && path == "/healthz" {
            let payload = serde_json::json!({
                "status": "ok",
                "version": env!("CARGO_PKG_VERSION"),
            })
            .to_string();
            return write_http_response(&mut socket, 200, "application/json", payload.as_bytes())
                .await;
        }

        if method != "POST" {
            return write_json_error(
                &mut socket,
                405,
                "unimplemented",
                "ConnectRPC endpoints require POST",
            )
            .await;
        }

        match path {
            "/mcp" => {
                let line = match std::str::from_utf8(&body) {
                    Ok(s) => s,
                    Err(e) => {
                        return write_json_error(
                            &mut socket,
                            400,
                            "invalid_argument",
                            &e.to_string(),
                        )
                        .await;
                    }
                };
                let mcp = McpServer::new((*self.control).clone());
                match mcp.handle_line(line) {
                    Some(resp) => {
                        write_http_response(&mut socket, 200, "application/json", resp.as_bytes())
                            .await
                    }
                    None => write_http_response(&mut socket, 202, "application/json", b"").await,
                }
            }
            "/acp" => {
                let text = match std::str::from_utf8(&body) {
                    Ok(s) => s,
                    Err(e) => {
                        return write_json_error(
                            &mut socket,
                            400,
                            "invalid_argument",
                            &e.to_string(),
                        )
                        .await;
                    }
                };
                let acp = AcpRouter::new((*self.control).clone());
                let resp = acp.dispatch(text, current_unix_ms());
                write_http_response(&mut socket, 200, "application/json", resp.as_bytes()).await
            }
            "/v4proto.agent.v1.ControlPlane/Inspect" => {
                let input: InspectInput = match serde_json::from_slice(&body) {
                    Ok(v) => v,
                    Err(e) => {
                        return write_json_error(
                            &mut socket,
                            400,
                            "invalid_argument",
                            &e.to_string(),
                        )
                        .await;
                    }
                };
                match self.control.inspect(&input.archive_uri) {
                    Ok(report) => {
                        let json = serde_json::to_string(&report).unwrap_or_default();
                        write_http_response(&mut socket, 200, "application/json", json.as_bytes())
                            .await
                    }
                    Err(err) => write_agent_error(&mut socket, err).await,
                }
            }
            "/v4proto.agent.v1.ControlPlane/SearchHeaders" => {
                let input: SearchHeadersInput = match serde_json::from_slice(&body) {
                    Ok(v) => v,
                    Err(e) => {
                        return write_json_error(
                            &mut socket,
                            400,
                            "invalid_argument",
                            &e.to_string(),
                        )
                        .await;
                    }
                };
                let filters: Vec<TagFilter> = input
                    .tag_filters
                    .into_iter()
                    .map(|tf| TagFilter {
                        key: tf.key,
                        value: tf.value,
                    })
                    .collect();
                match self.control.search_headers(
                    &input.archive_uri,
                    &input.accessions,
                    &filters,
                    input.limit,
                ) {
                    Ok(report) => {
                        let json = serde_json::to_string(&report).unwrap_or_default();
                        write_http_response(&mut socket, 200, "application/json", json.as_bytes())
                            .await
                    }
                    Err(err) => write_agent_error(&mut socket, err).await,
                }
            }
            "/v4proto.agent.v1.ControlPlane/OntologicalDiff" => {
                let input: OntologicalDiffInput = match serde_json::from_slice(&body) {
                    Ok(v) => v,
                    Err(e) => {
                        return write_json_error(
                            &mut socket,
                            400,
                            "invalid_argument",
                            &e.to_string(),
                        )
                        .await;
                    }
                };
                match self
                    .control
                    .ontological_diff(&input.archive_a, &input.archive_b)
                {
                    Ok(report) => {
                        let json = serde_json::to_string(&report).unwrap_or_default();
                        write_http_response(&mut socket, 200, "application/json", json.as_bytes())
                            .await
                    }
                    Err(err) => write_agent_error(&mut socket, err).await,
                }
            }
            "/v4proto.agent.v1.ControlPlane/DiffArchives" => {
                let input: DiffArchivesInput = match serde_json::from_slice(&body) {
                    Ok(v) => v,
                    Err(e) => {
                        return write_json_error(
                            &mut socket,
                            400,
                            "invalid_argument",
                            &e.to_string(),
                        )
                        .await;
                    }
                };
                match self.control.diff_archives(
                    &input.archive_a,
                    &input.archive_b,
                    input.strict_bytes,
                    input.max_record_diffs,
                    input.max_frame_indices,
                ) {
                    Ok(report) => {
                        let json = serde_json::to_string(&report).unwrap_or_default();
                        write_http_response(&mut socket, 200, "application/json", json.as_bytes())
                            .await
                    }
                    Err(err) => write_agent_error(&mut socket, err).await,
                }
            }
            "/v4proto.agent.v1.ControlPlane/SummarizeDivergentEdits" => {
                let input: SummarizeEditsInput = match serde_json::from_slice(&body) {
                    Ok(v) => v,
                    Err(e) => {
                        return write_json_error(
                            &mut socket,
                            400,
                            "invalid_argument",
                            &e.to_string(),
                        )
                        .await;
                    }
                };
                match self.control.summarize_divergent_edits(
                    &input.archive_a,
                    &input.archive_b,
                    input.strict_bytes,
                    input.max_blocks,
                    input.max_events_per_block,
                ) {
                    Ok(report) => {
                        let json = serde_json::to_string(&report).unwrap_or_default();
                        write_http_response(&mut socket, 200, "application/json", json.as_bytes())
                            .await
                    }
                    Err(err) => write_agent_error(&mut socket, err).await,
                }
            }
            "/v4proto.agent.v1.ControlPlane/ListArchives" => match self.control.list_archives() {
                Ok(report) => {
                    let json = serde_json::to_string(&report).unwrap_or_default();
                    write_http_response(&mut socket, 200, "application/json", json.as_bytes()).await
                }
                Err(err) => write_agent_error(&mut socket, err).await,
            },
            "/v4proto.agent.v1.ControlPlane/DiffCohort" => {
                let input: DiffCohortInput = match serde_json::from_slice(&body) {
                    Ok(v) => v,
                    Err(e) => {
                        return write_json_error(
                            &mut socket,
                            400,
                            "invalid_argument",
                            &e.to_string(),
                        )
                        .await;
                    }
                };
                match self.control.diff_cohort(&input.archives, input.strict_bytes) {
                    Ok(report) => {
                        let json = serde_json::to_string(&report).unwrap_or_default();
                        write_http_response(&mut socket, 200, "application/json", json.as_bytes())
                            .await
                    }
                    Err(err) => write_agent_error(&mut socket, err).await,
                }
            }
            "/v4proto.agent.v1.ControlPlane/IssueSliceTicket" => {
                let input: IssueSliceTicketInput = match serde_json::from_slice(&body) {
                    Ok(v) => v,
                    Err(e) => {
                        return write_json_error(
                            &mut socket,
                            400,
                            "invalid_argument",
                            &e.to_string(),
                        )
                        .await;
                    }
                };
                let mut regions = Vec::with_capacity(input.regions.len());
                for spec in &input.regions {
                    match GenomicRegion::parse(spec) {
                        Ok(gr) => regions.push(RegionQuery {
                            accession: gr.accession,
                            start_base: gr.start_base,
                            end_base: gr.end_base,
                        }),
                        Err(e) => {
                            return write_json_error(
                                &mut socket,
                                400,
                                "invalid_argument",
                                &e.to_string(),
                            )
                            .await;
                        }
                    }
                }
                let req = QueryRequest {
                    archive_uri: input.archive_uri,
                    accessions: input.accessions,
                    tag_filters: input
                        .tag_filters
                        .into_iter()
                        .map(|tf| TagFilter {
                            key: tf.key,
                            value: tf.value,
                        })
                        .collect(),
                    max_records: input.max_records,
                    max_decoded_bytes: input.max_decoded_bytes,
                    preferred_format: if input.preferred_format == 0 {
                        SlicePayloadFormat::Unspecified as i32
                    } else {
                        input.preferred_format
                    },
                    include_ontology_diff: input.include_ontology_diff,
                    frame_indices: input.frame_indices,
                    regions,
                };
                match self.control.issue_slice_ticket(&req, current_unix_ms()) {
                    Ok(manifest) => match encode_manifest_protojson(&manifest) {
                        Ok(json) => {
                            write_http_response(
                                &mut socket,
                                200,
                                "application/json",
                                json.as_bytes(),
                            )
                            .await
                        }
                        Err(e) => {
                            write_json_error(&mut socket, 500, "internal", &e.to_string()).await
                        }
                    },
                    Err(err) => write_agent_error(&mut socket, err).await,
                }
            }
            "/v4proto.agent.v1.V4AgentDataPlane/StreamSlice" => {
                let ticket = match decode_connect_ticket(&content_type, &body) {
                    Ok(t) => t,
                    Err(msg) => {
                        return write_json_error(&mut socket, 400, "invalid_argument", &msg).await;
                    }
                };
                let now_ms = current_unix_ms();
                if let Err(err) = validate_ticket(&ticket, now_ms) {
                    return write_agent_error(&mut socket, err).await;
                }
                let resolved = match resolve_archive_path(&ticket.archive_uri) {
                    Ok(p) => p,
                    Err(err) => return write_agent_error(&mut socket, err).await,
                };
                let chunk_bytes = self.data.chunk_bytes();
                let res = tokio::task::spawn_blocking(move || {
                    let mut chunks = Vec::new();
                    let status_res = if resolved.starts_with("http://")
                        || resolved.starts_with("https://")
                    {
                        match HttpRangeSource::connect(&resolved) {
                            Ok(src) => drive_slice_source(src, &ticket, chunk_bytes, |c| {
                                chunks.push(c);
                                true
                            }),
                            Err(e) => Err(tonic::Status::unavailable(e.to_string())),
                        }
                    } else {
                        match FileRangeSource::open(&resolved) {
                            Ok(src) => drive_slice_source(src, &ticket, chunk_bytes, |c| {
                                chunks.push(c);
                                true
                            }),
                            Err(e) => Err(tonic::Status::not_found(e.to_string())),
                        }
                    };
                    status_res.map(|()| chunks)
                })
                .await;

                let chunks = match res {
                    Ok(Ok(c)) => c,
                    Ok(Err(status)) => {
                        let (http_code, connect_code) = map_tonic_code(status.code());
                        return write_json_error(
                            &mut socket,
                            http_code,
                            connect_code,
                            status.message(),
                        )
                        .await;
                    }
                    Err(e) => {
                        return write_json_error(&mut socket, 500, "internal", &e.to_string())
                            .await;
                    }
                };

                let mut framed = Vec::new();
                for chunk in chunks {
                    let encoded = chunk.encode_to_vec();
                    let len = encoded.len() as u32;
                    framed.push(0x00u8);
                    framed.extend_from_slice(&len.to_be_bytes());
                    framed.extend_from_slice(&encoded);
                }
                let eos = b"{}";
                framed.push(0x02u8);
                framed.extend_from_slice(&(eos.len() as u32).to_be_bytes());
                framed.extend_from_slice(eos);

                write_http_response(&mut socket, 200, "application/connect+proto", &framed).await
            }
            _ => {
                write_json_error(
                    &mut socket,
                    404,
                    "unimplemented",
                    &format!("unknown procedure path: {path}"),
                )
                .await
            }
        }
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn decode_connect_ticket(content_type: &str, body: &[u8]) -> Result<SliceTicket, String> {
    if content_type.starts_with("application/connect+proto") {
        if body.len() < 5 {
            return Err("truncated ConnectRPC binary envelope".to_string());
        }
        let msg_len = u32::from_be_bytes([body[1], body[2], body[3], body[4]]) as usize;
        if body.len() < 5 + msg_len {
            return Err("truncated ConnectRPC SliceTicket payload".to_string());
        }
        SliceTicket::decode(&body[5..5 + msg_len]).map_err(|e| e.to_string())
    } else if content_type.starts_with("application/json") {
        serde_json::from_slice(body).map_err(|e| e.to_string())
    } else {
        SliceTicket::decode(body).map_err(|e| e.to_string())
    }
}

fn map_tonic_code(code: Code) -> (u16, &'static str) {
    match code {
        Code::InvalidArgument => (400, "invalid_argument"),
        Code::NotFound => (404, "not_found"),
        Code::FailedPrecondition => (412, "failed_precondition"),
        Code::Unavailable => (503, "unavailable"),
        _ => (500, "internal"),
    }
}

async fn write_agent_error(socket: &mut TcpStream, err: AgentError) -> Result<(), std::io::Error> {
    let (status, connect_code) = match err.code {
        AgentErrorCode::ErrArchiveNotFound => (404, "not_found"),
        AgentErrorCode::ErrTicketExpired => (412, "failed_precondition"),
        AgentErrorCode::ErrInvalidParams | AgentErrorCode::ErrTicketInvalid => {
            (400, "invalid_argument")
        }
        AgentErrorCode::ErrBudgetExceeded => (429, "resource_exhausted"),
        AgentErrorCode::ErrInternal => (500, "internal"),
    };
    write_json_error(socket, status, connect_code, &err.message).await
}

async fn write_json_error(
    socket: &mut TcpStream,
    status: u16,
    code: &str,
    message: &str,
) -> Result<(), std::io::Error> {
    let payload = serde_json::json!({
        "code": code,
        "message": message
    })
    .to_string();
    write_http_response(socket, status, "application/json", payload.as_bytes()).await
}

async fn write_http_response(
    socket: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
) -> Result<(), std::io::Error> {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        412 => "Precondition Failed",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    socket.write_all(head.as_bytes()).await?;
    socket.write_all(body).await?;
    socket.flush().await?;
    Ok(())
}
