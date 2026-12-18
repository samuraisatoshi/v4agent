use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::control::ControlPlane;
use crate::error::{AgentError, AgentErrorCode};
use crate::mcp::McpServer;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpRequest {
    pub request_id: String,
    pub action: String,
    #[serde(default)]
    pub arguments: Value,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpResponse {
    pub request_id: String,
    pub status: &'static str,
    pub stage: u8,
    pub content_type: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<AgentError>,
}

pub struct AcpRouter {
    mcp: McpServer,
}

impl AcpRouter {
    pub fn new(control: ControlPlane) -> Self {
        Self {
            mcp: McpServer::new(control),
        }
    }

    pub fn dispatch(&self, raw_json: &str, now_ms: u64) -> String {
        let req: AcpRequest = match serde_json::from_str(raw_json) {
            Ok(r) => r,
            Err(e) => {
                let err_resp = AcpResponse {
                    request_id: String::new(),
                    status: "error",
                    stage: 1,
                    content_type: "application/protojson",
                    payload: None,
                    error: Some(AgentError::new(
                        AgentErrorCode::ErrInvalidParams,
                        format!("invalid ACP request JSON: {e}"),
                    )),
                };
                return serde_json::to_string(&err_resp).unwrap_or_default();
            }
        };

        let call_params = json!({
            "name": req.action,
            "arguments": req.arguments,
        });
        let resp = match self.mcp.dispatch_tool_call(call_params, now_ms) {
            Ok(text) => {
                let payload_val: Value = serde_json::from_str(&text).unwrap_or(Value::String(text));
                AcpResponse {
                    request_id: req.request_id,
                    status: "ok",
                    stage: 1,
                    content_type: "application/protojson",
                    payload: Some(payload_val),
                    error: None,
                }
            }
            Err(err) => AcpResponse {
                request_id: req.request_id,
                status: "error",
                stage: 1,
                content_type: "application/protojson",
                payload: None,
                error: Some(err),
            },
        };
        serde_json::to_string(&resp).unwrap_or_default()
    }
}
