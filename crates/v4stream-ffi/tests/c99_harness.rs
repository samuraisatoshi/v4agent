use std::path::PathBuf;
use std::process::Command;

#[test]
fn pure_c99_end_to_end_test() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir
        .join("../..")
        .canonicalize()
        .expect("workspace root");
    let include_dir = manifest_dir.join("include");
    let c_src = manifest_dir.join("tests/c99_test.c");

    let target_dir = workspace_root.join("target/debug");
    let lib_dylib = target_dir.join("libv4stream.dylib");
    let lib_so = target_dir.join("libv4stream.so");
    if !lib_dylib.exists() && !lib_so.exists() {
        let build = Command::new("cargo")
            .arg("build")
            .arg("-p")
            .arg("v4stream-ffi")
            .current_dir(&workspace_root)
            .output()
            .expect("cargo build -p v4stream-ffi");
        assert!(
            build.status.success(),
            "cargo build -p v4stream-ffi failed: {}",
            String::from_utf8_lossy(&build.stderr)
        );
    }

    let out_bin = std::env::temp_dir().join(format!("v4stream_c99_test_{}", std::process::id()));
    let rpath_arg = format!("-Wl,-rpath,{}", target_dir.display());
    let cc_out = Command::new("cc")
        .arg("-std=c99")
        .arg("-Wall")
        .arg("-Wextra")
        .arg("-Werror")
        .arg("-I")
        .arg(&include_dir)
        .arg(&c_src)
        .arg("-L")
        .arg(&target_dir)
        .arg("-lv4stream")
        .arg(&rpath_arg)
        .arg("-o")
        .arg(&out_bin)
        .output()
        .expect("run cc -std=c99");
    assert!(
        cc_out.status.success(),
        "C99 compilation failed: {}",
        String::from_utf8_lossy(&cc_out.stderr)
    );

    let run_out = Command::new(&out_bin).output().expect("execute c99 binary");
    let _ = std::fs::remove_file(&out_bin);
    assert!(
        run_out.status.success(),
        "C99 test binary failed: stdout={} stderr={}",
        String::from_utf8_lossy(&run_out.stdout),
        String::from_utf8_lossy(&run_out.stderr)
    );
    assert!(String::from_utf8_lossy(&run_out.stdout).contains("c99_test passed"));
}
