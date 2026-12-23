use std::fs;
use std::process::Command;

use serde_json::Value;
use tempfile::TempDir;
use v4agent::{
    plan_and_apply_setup, run_doctor, DoctorOptions, SetupOptions, WorkbenchKind,
};

#[test]
fn setup_merges_json_with_backup_and_preserves_existing_servers() {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path();
    let cfg_path = WorkbenchKind::AntigravityDesktop.config_path(home);
    fs::create_dir_all(cfg_path.parent().expect("parent")).expect("mkdir");
    fs::write(
        &cfg_path,
        r#"{"mcpServers":{"existing":{"command":"/usr/bin/echo","args":["hi"]}}}"#,
    )
    .expect("seed config");

    let report = plan_and_apply_setup(&SetupOptions {
        binary_path: home.join("bin/v4agent"),
        archive_dir: Some(home.join("genomes")),
        workbenches: vec![WorkbenchKind::AntigravityDesktop],
        dry_run: false,
        home_override: Some(home.to_path_buf()),
    })
    .expect("setup ok");

    assert_eq!(report.changes.len(), 1);
    assert!(!report.changes[0].created);
    let backup = report.changes[0].backup_path.as_ref().expect("backup");
    assert!(backup.exists());

    let parsed: Value =
        serde_json::from_str(&fs::read_to_string(&cfg_path).expect("read")).expect("json");
    assert!(parsed["mcpServers"]["existing"].is_object());
    assert_eq!(
        parsed["mcpServers"]["v4agent"]["command"].as_str(),
        Some(home.join("bin/v4agent").to_string_lossy().as_ref())
    );
    assert_eq!(
        parsed["mcpServers"]["v4agent"]["args"],
        serde_json::json!([
            "mcp-stdio",
            "--archive-dir",
            home.join("genomes").to_string_lossy()
        ])
    );
}

#[test]
fn setup_opencode_array_command_and_codex_idempotent_toml() {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path();
    let codex_path = WorkbenchKind::Codex.config_path(home);
    fs::create_dir_all(codex_path.parent().expect("parent")).expect("mkdir");
    fs::write(&codex_path, "model = \"o3\"\n\n[profiles.fast]\nquiet = true\n").expect("seed");

    let opts = SetupOptions {
        binary_path: home.join("bin/v4agent"),
        archive_dir: Some(home.join("data")),
        workbenches: vec![WorkbenchKind::OpenCode, WorkbenchKind::Codex],
        dry_run: false,
        home_override: Some(home.to_path_buf()),
    };

    plan_and_apply_setup(&opts).expect("first setup");
    plan_and_apply_setup(&opts).expect("second setup");

    let oc_path = WorkbenchKind::OpenCode.config_path(home);
    let oc: Value =
        serde_json::from_str(&fs::read_to_string(&oc_path).expect("read oc")).expect("json");
    assert_eq!(oc["mcp"]["servers"]["v4agent"]["type"], "local");
    assert_eq!(oc["mcp"]["servers"]["v4agent"]["command"].as_array().map(|a| a.len()), Some(4));

    let codex_raw = fs::read_to_string(&codex_path).expect("read codex");
    assert!(codex_raw.contains("model = \"o3\""));
    assert!(codex_raw.contains("[profiles.fast]"));
    assert_eq!(codex_raw.matches("[mcp_servers.v4agent]").count(), 1);
}

#[test]
fn setup_dry_run_creates_zero_files_and_doctor_passes_mcp_handshake() {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path();
    let archive_dir = home.join("archives");
    fs::create_dir_all(&archive_dir).expect("mkdir archives");
    fs::write(archive_dir.join("sample.v4z"), b"").expect("dummy v4z");

    let dry = plan_and_apply_setup(&SetupOptions {
        binary_path: home.join("bin/v4agent"),
        archive_dir: Some(archive_dir.clone()),
        workbenches: vec![WorkbenchKind::Cursor, WorkbenchKind::GrokMcp],
        dry_run: true,
        home_override: Some(home.to_path_buf()),
    })
    .expect("dry run ok");

    assert!(dry.dry_run);
    assert!(!WorkbenchKind::Cursor.config_path(home).exists());
    assert!(!WorkbenchKind::GrokMcp.config_path(home).exists());

    let doc = run_doctor(&DoctorOptions {
        archive_dir: Some(archive_dir),
        home_override: Some(home.to_path_buf()),
    });
    assert!(doc.ok);
    let mcp = doc
        .checks
        .iter()
        .find(|c| c.name == "mcp_handshake")
        .expect("mcp check");
    assert_eq!(mcp.status, "ok");
    assert!(mcp.detail.contains("8 tools"));
}

#[test]
fn cli_setup_non_interactive_and_doctor_json_end_to_end() {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path();
    let archive_dir = home.join("genomes");
    fs::create_dir_all(&archive_dir).expect("mkdir");
    let bin = env!("CARGO_BIN_EXE_v4agent");

    let setup_out = Command::new(bin)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .args([
            "setup",
            "--non-interactive",
            "--json",
            "--workbench",
            "cursor,codex",
            "--archive-dir",
            archive_dir.to_str().expect("utf8"),
        ])
        .output()
        .expect("run setup");
    assert!(setup_out.status.success(), "stderr={}", String::from_utf8_lossy(&setup_out.stderr));
    let setup_json: Value = serde_json::from_slice(&setup_out.stdout).expect("setup json");
    assert_eq!(setup_json["changes"].as_array().map(|a| a.len()), Some(2));

    let doctor_out = Command::new(bin)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .args([
            "doctor",
            "--json",
            "--archive-dir",
            archive_dir.to_str().expect("utf8"),
        ])
        .output()
        .expect("run doctor");
    assert!(doctor_out.status.success(), "stderr={}", String::from_utf8_lossy(&doctor_out.stderr));
    let doctor_json: Value = serde_json::from_slice(&doctor_out.stdout).expect("doctor json");
    assert_eq!(doctor_json["ok"], true);
}
