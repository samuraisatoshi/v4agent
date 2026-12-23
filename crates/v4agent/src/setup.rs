use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{json, Map, Value};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HardwareProfile {
    pub os: String,
    pub arch: String,
    pub cpu_cores: usize,
    pub accelerator: String,
    pub recommended_profile: String,
}

impl HardwareProfile {
    pub fn detect() -> Self {
        let os = std::env::consts::OS.to_string();
        let arch = std::env::consts::ARCH.to_string();
        let cpu_cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        let accelerator = if cfg!(target_os = "macos") {
            "Apple Metal (native)".to_string()
        } else {
            "CPU Multi-Core (Vulkan dynamic fallback)".to_string()
        };
        Self {
            os,
            arch,
            cpu_cores,
            accelerator,
            recommended_profile: "stream-optimized".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkbenchKind {
    AntigravityDesktop,
    ClaudeDesktop,
    ClaudeCode,
    Cursor,
    OpenCode,
    Codex,
    GrokMcp,
}

impl WorkbenchKind {
    pub fn all() -> &'static [WorkbenchKind] {
        &[
            WorkbenchKind::AntigravityDesktop,
            WorkbenchKind::ClaudeDesktop,
            WorkbenchKind::ClaudeCode,
            WorkbenchKind::Cursor,
            WorkbenchKind::OpenCode,
            WorkbenchKind::Codex,
            WorkbenchKind::GrokMcp,
        ]
    }

    pub fn id(self) -> &'static str {
        match self {
            WorkbenchKind::AntigravityDesktop => "antigravity-desktop",
            WorkbenchKind::ClaudeDesktop => "claude-desktop",
            WorkbenchKind::ClaudeCode => "claude-code",
            WorkbenchKind::Cursor => "cursor",
            WorkbenchKind::OpenCode => "opencode",
            WorkbenchKind::Codex => "codex",
            WorkbenchKind::GrokMcp => "grok-mcp",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            WorkbenchKind::AntigravityDesktop => "Antigravity Desktop",
            WorkbenchKind::ClaudeDesktop => "Claude Desktop",
            WorkbenchKind::ClaudeCode => "Claude Code CLI",
            WorkbenchKind::Cursor => "Cursor",
            WorkbenchKind::OpenCode => "OpenCode",
            WorkbenchKind::Codex => "OpenAI Codex CLI",
            WorkbenchKind::GrokMcp => "xAI Grok (HTTP MCP/ACP)",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let norm = raw.trim().to_ascii_lowercase();
        match norm.as_str() {
            "antigravity" | "antigravity-desktop" | "agy" => Some(WorkbenchKind::AntigravityDesktop),
            "claude-desktop" | "claude_desktop" => Some(WorkbenchKind::ClaudeDesktop),
            "claude-code" | "claude_code" | "claude" => Some(WorkbenchKind::ClaudeCode),
            "cursor" => Some(WorkbenchKind::Cursor),
            "opencode" | "open-code" => Some(WorkbenchKind::OpenCode),
            "codex" | "openai-codex" => Some(WorkbenchKind::Codex),
            "grok" | "grok-mcp" | "xai" => Some(WorkbenchKind::GrokMcp),
            _ => None,
        }
    }

    pub fn config_path(self, home: &Path) -> PathBuf {
        match self {
            WorkbenchKind::AntigravityDesktop => home.join(".gemini/antigravity/mcp_config.json"),
            WorkbenchKind::ClaudeDesktop => {
                #[cfg(target_os = "macos")]
                {
                    home.join("Library/Application Support/Claude/claude_desktop_config.json")
                }
                #[cfg(target_os = "windows")]
                {
                    if let Ok(appdata) = std::env::var("APPDATA") {
                        PathBuf::from(appdata).join("Claude/claude_desktop_config.json")
                    } else {
                        home.join("AppData/Roaming/Claude/claude_desktop_config.json")
                    }
                }
                #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
                {
                    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
                        PathBuf::from(xdg).join("Claude/claude_desktop_config.json")
                    } else {
                        home.join(".config/Claude/claude_desktop_config.json")
                    }
                }
            }
            WorkbenchKind::ClaudeCode => home.join(".claude.json"),
            WorkbenchKind::Cursor => home.join(".cursor/mcp.json"),
            WorkbenchKind::OpenCode => {
                #[cfg(target_os = "windows")]
                {
                    home.join(".config/opencode/opencode.jsonc")
                }
                #[cfg(not(target_os = "windows"))]
                {
                    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
                        PathBuf::from(xdg).join("opencode/opencode.jsonc")
                    } else {
                        home.join(".config/opencode/opencode.jsonc")
                    }
                }
            }
            WorkbenchKind::Codex => home.join(".codex/config.toml"),
            WorkbenchKind::GrokMcp => home.join(".config/v4agent/grok-mcp.json"),
        }
    }

    fn marker_dir(self, home: &Path) -> PathBuf {
        let cfg = self.config_path(home);
        match self {
            WorkbenchKind::ClaudeCode => home.join(".claude"),
            _ => cfg.parent().unwrap_or(home).to_path_buf(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredWorkbench {
    pub kind: WorkbenchKind,
    pub id: String,
    pub label: String,
    pub config_path: PathBuf,
    pub detected: bool,
    pub already_configured: bool,
}

pub fn resolve_home_dir(home_override: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(p) = home_override {
        return Ok(p.to_path_buf());
    }
    if let Ok(h) = std::env::var("HOME") {
        if !h.is_empty() {
            return Ok(PathBuf::from(h));
        }
    }
    if let Ok(u) = std::env::var("USERPROFILE") {
        if !u.is_empty() {
            return Ok(PathBuf::from(u));
        }
    }
    Err("could not resolve home directory (HOME or USERPROFILE is unset)".to_string())
}

pub fn discover_workbenches(home_override: Option<&Path>) -> Result<Vec<DiscoveredWorkbench>, String> {
    let home = resolve_home_dir(home_override)?;
    let mut out = Vec::new();
    for &kind in WorkbenchKind::all() {
        let config_path = kind.config_path(&home);
        let marker = kind.marker_dir(&home);
        let detected = config_path.exists() || marker.exists();
        let already_configured = if let Ok(content) = fs::read_to_string(&config_path) {
            content.contains("\"v4agent\"") || content.contains("[mcp_servers.v4agent]")
        } else {
            false
        };
        out.push(DiscoveredWorkbench {
            kind,
            id: kind.id().to_string(),
            label: kind.label().to_string(),
            config_path,
            detected,
            already_configured,
        });
    }
    Ok(out)
}

#[derive(Debug, Clone)]
pub struct SetupOptions {
    pub binary_path: PathBuf,
    pub archive_dir: Option<PathBuf>,
    pub workbenches: Vec<WorkbenchKind>,
    pub dry_run: bool,
    pub home_override: Option<PathBuf>,
}

impl SetupOptions {
    pub fn default_binary_path() -> PathBuf {
        std::env::current_exe().unwrap_or_else(|_| PathBuf::from("v4agent"))
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedChange {
    pub workbench: String,
    pub label: String,
    pub config_path: PathBuf,
    pub backup_path: Option<PathBuf>,
    pub created: bool,
    pub preview: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupReport {
    pub hardware: HardwareProfile,
    pub dry_run: bool,
    pub binary_path: PathBuf,
    pub archive_dir: Option<PathBuf>,
    pub changes: Vec<PlannedChange>,
}

fn mcp_args(archive_dir: Option<&Path>) -> Vec<String> {
    let mut args = vec!["mcp-stdio".to_string()];
    if let Some(dir) = archive_dir {
        args.push("--archive-dir".to_string());
        args.push(dir.to_string_lossy().to_string());
    }
    args
}

fn render_json_merge(
    kind: WorkbenchKind,
    existing: Option<&str>,
    binary_path: &Path,
    archive_dir: Option<&Path>,
) -> Result<String, String> {
    let mut root: Value = match existing {
        Some(raw) if !raw.trim().is_empty() => serde_json::from_str(raw)
            .map_err(|e| format!("failed to parse existing JSON for {}: {e}", kind.id()))?,
        _ => Value::Object(Map::new()),
    };
    let obj = root
        .as_object_mut()
        .ok_or_else(|| format!("existing config for {} is not a JSON object", kind.id()))?;

    let bin = binary_path.to_string_lossy().to_string();
    let args = mcp_args(archive_dir);

    match kind {
        WorkbenchKind::OpenCode => {
            let mcp = obj
                .entry("mcp")
                .or_insert_with(|| Value::Object(Map::new()))
                .as_object_mut()
                .ok_or_else(|| "existing 'mcp' field is not a JSON object".to_string())?;
            let servers = mcp
                .entry("servers")
                .or_insert_with(|| Value::Object(Map::new()))
                .as_object_mut()
                .ok_or_else(|| "existing 'mcp.servers' field is not a JSON object".to_string())?;
            let mut cmd = vec![bin];
            cmd.extend(args);
            servers.insert(
                "v4agent".to_string(),
                json!({
                    "type": "local",
                    "command": cmd,
                    "disabled": false
                }),
            );
            obj.entry("$schema")
                .or_insert_with(|| json!("https://opencode.ai/config.json"));
        }
        WorkbenchKind::GrokMcp => {
            let mut serve_args = vec!["serve".to_string(), "--bind".to_string(), "127.0.0.1:8080".to_string()];
            if let Some(dir) = archive_dir {
                serve_args.push("--archive-dir".to_string());
                serve_args.push(dir.to_string_lossy().to_string());
            }
            obj.insert("binary".to_string(), json!(bin));
            obj.insert("serveArgs".to_string(), json!(serve_args));
            obj.insert("mcpEndpoint".to_string(), json!("http://127.0.0.1:8080/mcp"));
            obj.insert("acpEndpoint".to_string(), json!("http://127.0.0.1:8080/acp"));
            obj.insert("serverLabel".to_string(), json!("v4agent"));
        }
        _ => {
            let servers = obj
                .entry("mcpServers")
                .or_insert_with(|| Value::Object(Map::new()))
                .as_object_mut()
                .ok_or_else(|| "existing 'mcpServers' field is not a JSON object".to_string())?;
            servers.insert(
                "v4agent".to_string(),
                json!({
                    "command": bin,
                    "args": args
                }),
            );
        }
    }

    let mut rendered = serde_json::to_string_pretty(&root)
        .map_err(|e| format!("failed to serialize JSON for {}: {e}", kind.id()))?;
    rendered.push('\n');
    Ok(rendered)
}

fn toml_escape_string(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('"', "\\\"")
}

fn render_codex_toml(existing: Option<&str>, binary_path: &Path, archive_dir: Option<&Path>) -> String {
    let bin = toml_escape_string(&binary_path.to_string_lossy());
    let args = mcp_args(archive_dir)
        .into_iter()
        .map(|a| format!("\"{}\"", toml_escape_string(&a)))
        .collect::<Vec<_>>()
        .join(", ");
    let block = format!("[mcp_servers.v4agent]\ncommand = \"{bin}\"\nargs = [{args}]\n");

    let mut kept = Vec::new();
    if let Some(raw) = existing {
        let mut skipping = false;
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed == "[mcp_servers.v4agent]" {
                skipping = true;
                continue;
            }
            if skipping && trimmed.starts_with('[') && trimmed.ends_with(']') {
                skipping = false;
            }
            if !skipping {
                kept.push(line);
            }
        }
    }

    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }

    if kept.is_empty() {
        block
    } else {
        let mut out = kept.join("\n");
        out.push_str("\n\n");
        out.push_str(&block);
        out
    }
}

pub fn render_workbench_content(
    kind: WorkbenchKind,
    existing: Option<&str>,
    binary_path: &Path,
    archive_dir: Option<&Path>,
) -> Result<String, String> {
    match kind {
        WorkbenchKind::Codex => Ok(render_codex_toml(existing, binary_path, archive_dir)),
        _ => render_json_merge(kind, existing, binary_path, archive_dir),
    }
}

fn backup_path_for(path: &Path, unix_secs: u64) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "config".to_string());
    path.with_file_name(format!("{name}.v4agent.bak.{unix_secs}"))
}

pub fn plan_and_apply_setup(options: &SetupOptions) -> Result<SetupReport, String> {
    let home = resolve_home_dir(options.home_override.as_deref())?;
    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut changes = Vec::new();

    for &kind in &options.workbenches {
        let config_path = kind.config_path(&home);
        let existed = config_path.exists();
        let existing = if existed {
            Some(
                fs::read_to_string(&config_path)
                    .map_err(|e| format!("failed to read {}: {e}", config_path.display()))?,
            )
        } else {
            None
        };
        let rendered = render_workbench_content(
            kind,
            existing.as_deref(),
            &options.binary_path,
            options.archive_dir.as_deref(),
        )?;
        let backup_path = if existed {
            Some(backup_path_for(&config_path, unix_secs))
        } else {
            None
        };

        if !options.dry_run {
            if let Some(parent) = config_path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
            }
            if let Some(bak) = &backup_path {
                fs::copy(&config_path, bak)
                    .map_err(|e| format!("failed to back up to {}: {e}", bak.display()))?;
            }
            fs::write(&config_path, &rendered)
                .map_err(|e| format!("failed to write {}: {e}", config_path.display()))?;
        }

        changes.push(PlannedChange {
            workbench: kind.id().to_string(),
            label: kind.label().to_string(),
            config_path,
            backup_path,
            created: !existed,
            preview: rendered,
        });
    }

    Ok(SetupReport {
        hardware: HardwareProfile::detect(),
        dry_run: options.dry_run,
        binary_path: options.binary_path.clone(),
        archive_dir: options.archive_dir.clone(),
        changes,
    })
}

pub fn count_v4z_archives(dir: &Path) -> usize {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return 0,
    };
    entries
        .flatten()
        .filter(|entry| {
            entry
                .path()
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("v4z"))
        })
        .count()
}
