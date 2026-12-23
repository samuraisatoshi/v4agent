use std::path::PathBuf;

use serde::Serialize;
use serde_json::{json, Value};

use crate::control::{ControlLimits, ControlPlane};
use crate::mcp::McpServer;
use crate::setup::{count_v4z_archives, discover_workbenches, HardwareProfile};

#[derive(Debug, Clone)]
pub struct DoctorOptions {
    pub archive_dir: Option<PathBuf>,
    pub home_override: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DoctorCheck {
    pub name: String,
    pub status: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DoctorReport {
    pub ok: bool,
    pub version: String,
    pub hardware: HardwareProfile,
    pub checks: Vec<DoctorCheck>,
}

fn find_v4stream_sibling() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    #[cfg(target_os = "windows")]
    let candidate = dir.join("v4stream.exe");
    #[cfg(not(target_os = "windows"))]
    let candidate = dir.join("v4stream");
    if candidate.exists() {
        Some(candidate)
    } else {
        None
    }
}

pub fn run_doctor(options: &DoctorOptions) -> DoctorReport {
    let hardware = HardwareProfile::detect();
    let mut checks = Vec::new();
    let mut all_ok = true;

    checks.push(DoctorCheck {
        name: "binary_version".to_string(),
        status: "ok".to_string(),
        detail: format!("v4agent {}", env!("CARGO_PKG_VERSION")),
    });

    if let Some(v4s) = find_v4stream_sibling() {
        checks.push(DoctorCheck {
            name: "v4stream_sibling".to_string(),
            status: "ok".to_string(),
            detail: v4s.display().to_string(),
        });
    } else {
        checks.push(DoctorCheck {
            name: "v4stream_sibling".to_string(),
            status: "warn".to_string(),
            detail: "v4stream not found next to v4agent executable".to_string(),
        });
    }

    checks.push(DoctorCheck {
        name: "hardware_acceleration".to_string(),
        status: "ok".to_string(),
        detail: format!(
            "{}/{} ({} cores) - {} - recommended profile: {}",
            hardware.os,
            hardware.arch,
            hardware.cpu_cores,
            hardware.accelerator,
            hardware.recommended_profile
        ),
    });

    let mut limits = ControlLimits::default();
    if let Some(dir) = &options.archive_dir {
        if dir.is_dir() {
            let count = count_v4z_archives(dir);
            limits.archive_roots.push(dir.clone());
            checks.push(DoctorCheck {
                name: "archive_dir".to_string(),
                status: "ok".to_string(),
                detail: format!("{} ({} .v4z archive(s))", dir.display(), count),
            });
        } else {
            all_ok = false;
            checks.push(DoctorCheck {
                name: "archive_dir".to_string(),
                status: "fail".to_string(),
                detail: format!("directory not found: {}", dir.display()),
            });
        }
    } else {
        checks.push(DoctorCheck {
            name: "archive_dir".to_string(),
            status: "warn".to_string(),
            detail: "not specified (pass --archive-dir PATH)".to_string(),
        });
    }

    match discover_workbenches(options.home_override.as_deref()) {
        Ok(list) => {
            let configured: Vec<String> = list
                .iter()
                .filter(|w| w.already_configured)
                .map(|w| w.id.clone())
                .collect();
            let detail = if configured.is_empty() {
                "no workbenches configured yet (run v4agent setup)".to_string()
            } else {
                configured.join(", ")
            };
            checks.push(DoctorCheck {
                name: "configured_workbenches".to_string(),
                status: if configured.is_empty() { "warn" } else { "ok" }.to_string(),
                detail,
            });
        }
        Err(err) => {
            checks.push(DoctorCheck {
                name: "configured_workbenches".to_string(),
                status: "warn".to_string(),
                detail: err,
            });
        }
    }

    let server = McpServer::new(ControlPlane::new(limits));
    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": { "name": "v4agent-doctor", "version": env!("CARGO_PKG_VERSION") }
        }
    })
    .to_string();
    let tools_req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {}
    })
    .to_string();
    let list_req = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": { "name": "list_archives", "arguments": {} }
    })
    .to_string();

    let init_ok = server
        .handle_line(&init_req)
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .is_some_and(|v| v.get("result").is_some() && v.get("error").is_none());
    let tools_count = server
        .handle_line(&tools_req)
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| {
            v.get("result")?
                .get("tools")?
                .as_array()
                .map(|a| a.len())
        })
        .unwrap_or(0);
    let list_resp = server
        .handle_line(&list_req)
        .unwrap_or_default();
    let list_ok = serde_json::from_str::<Value>(&list_resp)
        .ok()
        .is_some_and(|v| v.get("result").is_some() && v.get("error").is_none());

    if init_ok && tools_count == 8 && list_ok {
        checks.push(DoctorCheck {
            name: "mcp_handshake".to_string(),
            status: "ok".to_string(),
            detail: format!("initialize ok, {} tools registered, list_archives ok", tools_count),
        });
    } else {
        all_ok = false;
        checks.push(DoctorCheck {
            name: "mcp_handshake".to_string(),
            status: "fail".to_string(),
            detail: format!(
                "init_ok={init_ok}, tools_count={tools_count}, list_ok={list_ok}"
            ),
        });
    }

    DoctorReport {
        ok: all_ok,
        version: env!("CARGO_PKG_VERSION").to_string(),
        hardware,
        checks,
    }
}

pub fn format_doctor_text(report: &DoctorReport) -> String {
    let mut out = format!("v4agent doctor ({})\n", report.version);
    for c in &report.checks {
        let tag = match c.status.as_str() {
            "ok" => "[OK]  ",
            "warn" => "[WARN]",
            _ => "[FAIL]",
        };
        out.push_str(&format!("  {tag} {}: {}\n", c.name, c.detail));
    }
    out.push_str(if report.ok {
        "Result: READY\n"
    } else {
        "Result: FAILED\n"
    });
    out
}
