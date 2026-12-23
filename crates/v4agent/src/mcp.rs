use std::io::{self, BufRead, Write};

use serde::Deserialize;
use serde_json::{json, Value};
use v4proto::agent::v1::{QueryRequest, RegionQuery, SlicePayloadFormat, TagFilter};
use v4proto::encode_manifest_protojson;
use v4stream::GenomicRegion;

use crate::control::{current_unix_ms, ControlPlane};
use crate::error::{AgentError, AgentErrorCode};

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    jsonrpc: String,
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InspectArgs {
    archive_uri: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchHeadersArgs {
    archive_uri: String,
    #[serde(default)]
    accessions: Vec<String>,
    #[serde(default)]
    tag_filters: Vec<TagFilterArg>,
    limit: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct TagFilterArg {
    key: String,
    value: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OntologicalDiffArgs {
    archive_a: String,
    archive_b: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiffArchivesArgs {
    archive_a: String,
    archive_b: String,
    #[serde(default)]
    strict_bytes: bool,
    max_record_diffs: Option<usize>,
    max_frame_indices: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SummarizeEditsArgs {
    archive_a: String,
    archive_b: String,
    #[serde(default)]
    strict_bytes: bool,
    max_blocks: Option<usize>,
    max_events_per_block: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiffCohortArgs {
    archives: Vec<String>,
    #[serde(default)]
    strict_bytes: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IssueSliceTicketArgs {
    archive_uri: String,
    #[serde(default)]
    accessions: Vec<String>,
    #[serde(default)]
    tag_filters: Vec<TagFilterArg>,
    #[serde(default)]
    frame_indices: Vec<u32>,
    #[serde(default)]
    regions: Vec<String>,
    #[serde(default)]
    max_records: u32,
    #[serde(default)]
    max_decoded_bytes: u64,
    preferred_format: Option<String>,
    #[serde(default = "default_true")]
    include_ontology_diff: bool,
}

fn default_true() -> bool {
    true
}

fn parse_payload_format(raw: Option<&str>) -> Result<i32, AgentError> {
    match raw {
        None | Some("UNSPECIFIED") => Ok(SlicePayloadFormat::Unspecified as i32),
        Some("COMPRESSED_V4Z_FRAMES") => Ok(SlicePayloadFormat::CompressedV4zFrames as i32),
        Some("DECODED_FASTA") => Ok(SlicePayloadFormat::DecodedFasta as i32),
        Some("DECODED_FASTQ") => Ok(SlicePayloadFormat::DecodedFastq as i32),
        Some(other) => Err(AgentError::new(
            AgentErrorCode::ErrInvalidParams,
            format!("unknown preferredFormat: {other}"),
        )),
    }
}

pub struct McpServer {
    control: ControlPlane,
}

impl McpServer {
    pub fn new(control: ControlPlane) -> Self {
        Self { control }
    }

    pub fn control(&self) -> &ControlPlane {
        &self.control
    }

    pub fn handle_line(&self, line: &str) -> Option<String> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }
        let req: JsonRpcRequest = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(e) => {
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": {
                        "code": -32700,
                        "message": format!("parse error: {e}")
                    }
                });
                return Some(resp.to_string());
            }
        };

        let id = match req.id {
            Some(v) => v,
            None => return None,
        };

        if req.jsonrpc != "2.0" {
            return Some(
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": -32600,
                        "message": "jsonrpc must be 2.0"
                    }
                })
                .to_string(),
            );
        }

        let response = match req.method.as_str() {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {
                        "tools": {},
                        "resources": {},
                        "prompts": {}
                    },
                    "serverInfo": {
                        "name": "v4agent",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "instructions": "Two-stage .v4z gateway: Stage-1 tools inspect only the footer index and never return raw DNA. Use exact camelCase keys: archiveUri (inspect, search_headers, issue_slice_ticket), archiveA and archiveB (ontological_diff, diff_archives), tagFilters as [{\"key\":\"gene\",\"value\":\"TP53\"}], and frameIndices to ticket divergent frames from diff_archives. Archive paths accept local paths, file:// URIs, or http(s):// range URLs."
                }
            }),
            "ping" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {}
            }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "tools": [
                        {
                            "name": "inspect",
                            "description": "Inspect .v4z footer metadata and ontological summary without raw DNA",
                            "inputSchema": {
                                "type": "object",
                                "additionalProperties": false,
                                "required": ["archiveUri"],
                                "properties": {
                                    "archiveUri": {
                                        "type": "string",
                                        "description": "Local path, file:// URI, or http(s):// range URL of the .v4z archive."
                                    }
                                }
                            }
                        },
                        {
                            "name": "search_headers",
                            "description": "Query accessions and bracketed header tags from .v4z footer index",
                            "inputSchema": {
                                "type": "object",
                                "additionalProperties": false,
                                "required": ["archiveUri"],
                                "properties": {
                                    "archiveUri": {
                                        "type": "string",
                                        "description": "Local path, file:// URI, or http(s):// range URL of the .v4z archive."
                                    },
                                    "accessions": {
                                        "type": "array",
                                        "description": "Optional list of exact record accessions to match, e.g. [\"chr17\", \"chrM\"].",
                                        "items": { "type": "string" }
                                    },
                                    "tagFilters": {
                                        "type": "array",
                                        "description": "Optional bracketed header tag filters as key/value objects, e.g. [{\"key\":\"gene\",\"value\":\"TP53\"}].",
                                        "items": {
                                            "type": "object",
                                            "required": ["key", "value"],
                                            "additionalProperties": false,
                                            "properties": {
                                                "key": {
                                                    "type": "string",
                                                    "description": "Bracketed header tag key, e.g. \"gene\"."
                                                },
                                                "value": {
                                                    "type": "string",
                                                    "description": "Exact tag value, e.g. \"TP53\"."
                                                }
                                            }
                                        }
                                    },
                                    "limit": {
                                        "type": "integer",
                                        "minimum": 1,
                                        "description": "Maximum number of matching records to return (capped by server max_records)."
                                    }
                                }
                            }
                        },
                        {
                            "name": "ontological_diff",
                            "description": "Compare Kimura V4 ontological summaries between two .v4z archives",
                            "inputSchema": {
                                "type": "object",
                                "additionalProperties": false,
                                "required": ["archiveA", "archiveB"],
                                "properties": {
                                    "archiveA": {
                                        "type": "string",
                                        "description": "Local path, file:// URI, or http(s):// range URL of baseline archive A."
                                    },
                                    "archiveB": {
                                        "type": "string",
                                        "description": "Local path, file:// URI, or http(s):// range URL of target archive B."
                                    }
                                }
                            }
                        },
                        {
                            "name": "diff_archives",
                            "description": "Compare two .v4z assemblies using footer frame fingerprints without reading DNA frames",
                            "inputSchema": {
                                "type": "object",
                                "additionalProperties": false,
                                "required": ["archiveA", "archiveB"],
                                "properties": {
                                    "archiveA": {
                                        "type": "string",
                                        "description": "Local path, file:// URI, or http(s):// range URL of baseline archive A."
                                    },
                                    "archiveB": {
                                        "type": "string",
                                        "description": "Local path, file:// URI, or http(s):// range URL of target archive B."
                                    },
                                    "strictBytes": {
                                        "type": "boolean",
                                        "description": "If true, compare raw original_sha256 instead of line-wrap-invariant sequence_sha256. Defaults to false."
                                    },
                                    "maxRecordDiffs": {
                                        "type": "integer",
                                        "minimum": 1,
                                        "description": "Maximum number of per-record diff entries returned. Defaults to 256."
                                    },
                                    "maxFrameIndices": {
                                        "type": "integer",
                                        "minimum": 1,
                                        "description": "Maximum number of divergent frame indices returned per list. Defaults to 256."
                                    }
                                }
                            }
                        },
                        {
                            "name": "summarize_divergent_edits",
                            "description": "Decode only divergent frame runs and return bounded SNP/INS/DEL edit summaries",
                            "inputSchema": {
                                "type": "object",
                                "additionalProperties": false,
                                "required": ["archiveA", "archiveB"],
                                "properties": {
                                    "archiveA": {
                                        "type": "string",
                                        "description": "Local path, file:// URI, or http(s):// range URL of baseline archive A."
                                    },
                                    "archiveB": {
                                        "type": "string",
                                        "description": "Local path, file:// URI, or http(s):// range URL of target archive B."
                                    },
                                    "strictBytes": {
                                        "type": "boolean",
                                        "description": "If true, compare raw original_sha256 instead of sequence_sha256. Defaults to false."
                                    },
                                    "maxBlocks": {
                                        "type": "integer",
                                        "minimum": 1,
                                        "description": "Maximum number of divergent blocks to analyze. Defaults to 64."
                                    },
                                    "maxEventsPerBlock": {
                                        "type": "integer",
                                        "minimum": 1,
                                        "description": "Maximum variant events returned per divergent block. Defaults to 64."
                                    }
                                }
                            }
                        },
                        {
                            "name": "issue_slice_ticket",
                            "description": "Issue deterministic Stage-1 ProtoJSON SliceManifest and SHA-256 SliceTicket",
                            "inputSchema": {
                                "type": "object",
                                "additionalProperties": false,
                                "required": ["archiveUri"],
                                "properties": {
                                    "archiveUri": {
                                        "type": "string",
                                        "description": "Local path, file:// URI, or http(s):// range URL of the .v4z archive."
                                    },
                                    "accessions": {
                                        "type": "array",
                                        "description": "Optional list of exact record accessions to extract, e.g. [\"chrM\"].",
                                        "items": { "type": "string" }
                                    },
                                    "tagFilters": {
                                        "type": "array",
                                        "description": "Optional bracketed header tag filters as key/value objects, e.g. [{\"key\":\"gene\",\"value\":\"TP53\"}].",
                                        "items": {
                                            "type": "object",
                                            "required": ["key", "value"],
                                            "additionalProperties": false,
                                            "properties": {
                                                "key": {
                                                    "type": "string",
                                                    "description": "Bracketed header tag key, e.g. \"gene\"."
                                                },
                                                "value": {
                                                    "type": "string",
                                                    "description": "Exact tag value, e.g. \"TP53\"."
                                                }
                                            }
                                        }
                                    },
                                    "frameIndices": {
                                        "type": "array",
                                        "description": "Optional list of exact frame indices to extract, e.g. divergentFrameIndicesA from diff_archives.",
                                        "items": { "type": "integer", "minimum": 0 }
                                    },
                                    "regions": {
                                        "type": "array",
                                        "description": "Optional list of 1-based genomic intervals, e.g. [\"chr17:100-500\"].",
                                        "items": { "type": "string" }
                                    },
                                    "maxRecords": {
                                        "type": "integer",
                                        "minimum": 1,
                                        "description": "Maximum number of records permitted in the Stage-2 slice (capped by server limit)."
                                    },
                                    "maxDecodedBytes": {
                                        "type": "integer",
                                        "minimum": 1,
                                        "description": "Maximum decoded bytes permitted in the Stage-2 slice (capped by server limit)."
                                    },
                                    "preferredFormat": {
                                        "type": "string",
                                        "enum": ["UNSPECIFIED", "COMPRESSED_V4Z_FRAMES", "DECODED_FASTA", "DECODED_FASTQ"],
                                        "description": "Desired Stage-2 payload format. Defaults to UNSPECIFIED (decoded source format)."
                                    },
                                    "includeOntologyDiff": {
                                        "type": "boolean",
                                        "description": "Include Kimura V4 archive ontology summary in the manifest. Defaults to true."
                                    }
                                }
                            }
                        },
                        {
                            "name": "list_archives",
                            "description": "List .v4z archives discovered inside configured archive directories",
                            "inputSchema": {
                                "type": "object",
                                "additionalProperties": false,
                                "properties": {}
                            }
                        },
                        {
                            "name": "diff_cohort",
                            "description": "Compare N archive footers in one pass for core, accessory, singleton, and pairwise similarity metrics",
                            "inputSchema": {
                                "type": "object",
                                "additionalProperties": false,
                                "required": ["archives"],
                                "properties": {
                                    "archives": {
                                        "type": "array",
                                        "minItems": 2,
                                        "description": "List of at least two .v4z archive paths or range URLs.",
                                        "items": { "type": "string" }
                                    },
                                    "strictBytes": {
                                        "type": "boolean",
                                        "description": "If true, compare raw original_sha256 instead of sequence_sha256. Defaults to false."
                                    }
                                }
                            }
                        }
                    ]
                }
            }),
            "resources/list" => match self.control.list_archives() {
                Ok(catalog) => {
                    let resources: Vec<Value> = catalog
                        .archives
                        .into_iter()
                        .map(|entry| {
                            json!({
                                "uri": entry.uri,
                                "name": entry.path,
                                "mimeType": "application/vnd.v4zip.footer+json",
                                "size": entry.file_bytes
                            })
                        })
                        .collect();
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "resources": resources }
                    })
                }
                Err(err) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": err.code.jsonrpc_code(),
                        "message": err.message,
                        "data": { "errorCode": err.code.as_str() }
                    }
                }),
            },
            "resources/read" => {
                let uri = req
                    .params
                    .get("uri")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                match self
                    .control
                    .resolve_resource_uri(uri)
                    .and_then(|p| self.control.inspect(&p.to_string_lossy()))
                    .and_then(|report| {
                        serde_json::to_string(&report)
                            .map_err(|e| AgentError::new(AgentErrorCode::ErrInternal, e.to_string()))
                    }) {
                    Ok(text) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "contents": [{
                                "uri": uri,
                                "mimeType": "application/vnd.v4zip.footer+json",
                                "text": text
                            }]
                        }
                    }),
                    Err(err) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {
                            "code": err.code.jsonrpc_code(),
                            "message": err.message,
                            "data": { "errorCode": err.code.as_str() }
                        }
                    }),
                }
            }
            "prompts/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "prompts": [
                        {
                            "name": "compare_assemblies",
                            "description": "Compare two local .v4z assemblies using footer fingerprints, MinHash ANI, and bounded edit summaries.",
                            "arguments": [
                                { "name": "archiveA", "description": "Baseline .v4z archive path.", "required": true },
                                { "name": "archiveB", "description": "Target .v4z archive path.", "required": true }
                            ]
                        },
                        {
                            "name": "slice_locus",
                            "description": "Inspect headers and issue a minimal Stage-2 ticket for a 1-based genomic interval.",
                            "arguments": [
                                { "name": "archiveUri", "description": "Target .v4z archive path.", "required": true },
                                { "name": "region", "description": "1-based interval such as chr17:1000-2000.", "required": true }
                            ]
                        },
                        {
                            "name": "triage_cohort",
                            "description": "Discover local .v4z archives and compute N-way core/accessory/singleton cohort similarity.",
                            "arguments": []
                        }
                    ]
                }
            }),
            "prompts/get" => {
                let pname = req.params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let pargs = req.params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                let msg_text = match pname {
                    "compare_assemblies" => format!(
                        "Call diff_archives on archiveA={} and archiveB={}. Review skipped bytes, pairingMethod, and estimatedAniPct. Then call summarize_divergent_edits or issue_slice_ticket with divergentFrameIndicesA.",
                        pargs.get("archiveA").and_then(|v| v.as_str()).unwrap_or("<archiveA>"),
                        pargs.get("archiveB").and_then(|v| v.as_str()).unwrap_or("<archiveB>")
                    ),
                    "slice_locus" => format!(
                        "Call inspect on archiveUri={} and then issue_slice_ticket with regions=[\"{}\"] to stream only the intersecting frames via Stage-2.",
                        pargs.get("archiveUri").and_then(|v| v.as_str()).unwrap_or("<archiveUri>"),
                        pargs.get("region").and_then(|v| v.as_str()).unwrap_or("chr1:1-1000")
                    ),
                    "triage_cohort" => "Call list_archives to discover local .v4z files, then pass at least two paths to diff_cohort to identify core, accessory, and singleton frames.".to_string(),
                    other => {
                        return Some(
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": {
                                    "code": -32602,
                                    "message": format!("unknown prompt: {other}")
                                }
                            })
                            .to_string(),
                        );
                    }
                };
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "description": format!("Workflow prompt: {pname}"),
                        "messages": [{
                            "role": "user",
                            "content": { "type": "text", "text": msg_text }
                        }]
                    }
                })
            }
            "tools/call" => match self.dispatch_tool_call(req.params, current_unix_ms()) {
                Ok(text) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": text }],
                        "isError": false
                    }
                }),
                Err(err) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": err.code.jsonrpc_code(),
                        "message": err.message,
                        "data": { "errorCode": err.code.as_str() }
                    }
                }),
            },
            other => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {
                    "code": -32601,
                    "message": format!("method not found: {other}")
                }
            }),
        };

        Some(response.to_string())
    }

    pub fn dispatch_tool_call(&self, params: Value, now_ms: u64) -> Result<String, AgentError> {
        let name = params
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| AgentError::new(AgentErrorCode::ErrInvalidParams, "missing tool name"))?;
        let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));

        match name {
            "inspect" => {
                let parsed: InspectArgs = serde_json::from_value(args).map_err(|e| {
                    AgentError::new(
                        AgentErrorCode::ErrInvalidParams,
                        format!("{e}; expected {{\"archiveUri\": \"...\"}}"),
                    )
                })?;
                let report = self.control.inspect(&parsed.archive_uri)?;
                serde_json::to_string(&report)
                    .map_err(|e| AgentError::new(AgentErrorCode::ErrInternal, e.to_string()))
            }
            "search_headers" => {
                let parsed: SearchHeadersArgs = serde_json::from_value(args).map_err(|e| {
                    AgentError::new(
                        AgentErrorCode::ErrInvalidParams,
                        format!(
                            "{e}; expected {{\"archiveUri\": \"...\", \"tagFilters\": [{{\"key\": \"gene\", \"value\": \"TP53\"}}]}}"
                        ),
                    )
                })?;
                let tfs: Vec<TagFilter> = parsed
                    .tag_filters
                    .into_iter()
                    .map(|t| TagFilter {
                        key: t.key,
                        value: t.value,
                    })
                    .collect();
                let report = self.control.search_headers(
                    &parsed.archive_uri,
                    &parsed.accessions,
                    &tfs,
                    parsed.limit,
                )?;
                serde_json::to_string(&report)
                    .map_err(|e| AgentError::new(AgentErrorCode::ErrInternal, e.to_string()))
            }
            "ontological_diff" => {
                let parsed: OntologicalDiffArgs = serde_json::from_value(args).map_err(|e| {
                    AgentError::new(
                        AgentErrorCode::ErrInvalidParams,
                        format!("{e}; expected {{\"archiveA\": \"...\", \"archiveB\": \"...\"}}"),
                    )
                })?;
                let report = self
                    .control
                    .ontological_diff(&parsed.archive_a, &parsed.archive_b)?;
                serde_json::to_string(&report)
                    .map_err(|e| AgentError::new(AgentErrorCode::ErrInternal, e.to_string()))
            }
            "diff_archives" => {
                let parsed: DiffArchivesArgs = serde_json::from_value(args).map_err(|e| {
                    AgentError::new(
                        AgentErrorCode::ErrInvalidParams,
                        format!("{e}; expected {{\"archiveA\": \"...\", \"archiveB\": \"...\"}}"),
                    )
                })?;
                let report = self.control.diff_archives(
                    &parsed.archive_a,
                    &parsed.archive_b,
                    parsed.strict_bytes,
                    parsed.max_record_diffs,
                    parsed.max_frame_indices,
                )?;
                serde_json::to_string(&report)
                    .map_err(|e| AgentError::new(AgentErrorCode::ErrInternal, e.to_string()))
            }
            "summarize_divergent_edits" => {
                let parsed: SummarizeEditsArgs = serde_json::from_value(args).map_err(|e| {
                    AgentError::new(
                        AgentErrorCode::ErrInvalidParams,
                        format!("{e}; expected {{\"archiveA\": \"...\", \"archiveB\": \"...\"}}"),
                    )
                })?;
                let report = self.control.summarize_divergent_edits(
                    &parsed.archive_a,
                    &parsed.archive_b,
                    parsed.strict_bytes,
                    parsed.max_blocks,
                    parsed.max_events_per_block,
                )?;
                serde_json::to_string(&report)
                    .map_err(|e| AgentError::new(AgentErrorCode::ErrInternal, e.to_string()))
            }
            "issue_slice_ticket" => {
                let parsed: IssueSliceTicketArgs = serde_json::from_value(args).map_err(|e| {
                    AgentError::new(
                        AgentErrorCode::ErrInvalidParams,
                        format!(
                            "{e}; expected {{\"archiveUri\": \"...\", \"accessions\": [\"chrM\"], \"tagFilters\": [{{\"key\": \"gene\", \"value\": \"TP53\"}}]}}"
                        ),
                    )
                })?;
                let mut regions = Vec::with_capacity(parsed.regions.len());
                for spec in &parsed.regions {
                    let gr = GenomicRegion::parse(spec).map_err(|e| {
                        AgentError::new(AgentErrorCode::ErrInvalidParams, e.to_string())
                    })?;
                    regions.push(RegionQuery {
                        accession: gr.accession,
                        start_base: gr.start_base,
                        end_base: gr.end_base,
                    });
                }
                let req = QueryRequest {
                    archive_uri: parsed.archive_uri,
                    accessions: parsed.accessions,
                    tag_filters: parsed
                        .tag_filters
                        .into_iter()
                        .map(|t| TagFilter {
                            key: t.key,
                            value: t.value,
                        })
                        .collect(),
                    max_records: parsed.max_records,
                    max_decoded_bytes: parsed.max_decoded_bytes,
                    preferred_format: parse_payload_format(parsed.preferred_format.as_deref())?,
                    include_ontology_diff: parsed.include_ontology_diff,
                    frame_indices: parsed.frame_indices,
                    regions,
                };
                let manifest = self.control.issue_slice_ticket(&req, now_ms)?;
                encode_manifest_protojson(&manifest)
                    .map_err(|e| AgentError::new(AgentErrorCode::ErrInternal, e.to_string()))
            }
            "list_archives" => {
                let report = self.control.list_archives()?;
                serde_json::to_string(&report)
                    .map_err(|e| AgentError::new(AgentErrorCode::ErrInternal, e.to_string()))
            }
            "diff_cohort" => {
                let parsed: DiffCohortArgs = serde_json::from_value(args).map_err(|e| {
                    AgentError::new(
                        AgentErrorCode::ErrInvalidParams,
                        format!("{e}; expected {{\"archives\": [\"a.v4z\", \"b.v4z\"]}}"),
                    )
                })?;
                let report = self
                    .control
                    .diff_cohort(&parsed.archives, parsed.strict_bytes)?;
                serde_json::to_string(&report)
                    .map_err(|e| AgentError::new(AgentErrorCode::ErrInternal, e.to_string()))
            }
            unknown => Err(AgentError::new(
                AgentErrorCode::ErrInvalidParams,
                format!("unknown tool: {unknown}"),
            )),
        }
    }

    pub fn serve_stdio(&self) -> Result<(), AgentError> {
        let stdin = io::stdin();
        let stdout = io::stdout();
        let mut out_lock = stdout.lock();
        for line_res in stdin.lock().lines() {
            let line = line_res
                .map_err(|e| AgentError::new(AgentErrorCode::ErrInternal, e.to_string()))?;
            if let Some(resp) = self.handle_line(&line) {
                writeln!(out_lock, "{resp}")
                    .map_err(|e| AgentError::new(AgentErrorCode::ErrInternal, e.to_string()))?;
                out_lock
                    .flush()
                    .map_err(|e| AgentError::new(AgentErrorCode::ErrInternal, e.to_string()))?;
            }
        }
        Ok(())
    }
}
