use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn strip_verbatim_prefix(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        p
    }
}

fn locate_v4zip_dir() -> PathBuf {
    if let Ok(explicit) = env::var("V4ZIP_SRC_DIR") {
        let p = PathBuf::from(explicit);
        let resolved = p.canonicalize().unwrap_or_else(|e| {
            panic!("failed to resolve V4ZIP_SRC_DIR {}: {}", p.display(), e);
        });
        return strip_verbatim_prefix(resolved);
    }
    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR missing"));
    let default_dir = manifest_dir.join("../../../v4zip");
    let resolved = default_dir.canonicalize().unwrap_or_else(|e| {
        panic!(
            "failed to locate upstream v4zip repository at {}: {}",
            default_dir.display(),
            e
        );
    });
    strip_verbatim_prefix(resolved)
}

fn pkg_config_query(flag: &str) -> Option<PathBuf> {
    let output = Command::new("pkg-config")
        .arg(flag)
        .arg("libzstd")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let prefix = if flag.starts_with("--cflags") {
        "-I"
    } else {
        "-L"
    };
    for token in stdout.split_whitespace() {
        if let Some(rest) = token.strip_prefix(prefix) {
            let p = PathBuf::from(rest);
            if p.exists() {
                return Some(p);
            }
        }
    }
    None
}

fn locate_dep_zstd_include() -> Option<PathBuf> {
    let raw = env::var("DEP_ZSTD_INCLUDE").ok()?;
    raw.split(';')
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .find(|p| p.join("zstd.h").exists())
}

fn locate_zstd_paths() -> (PathBuf, Option<PathBuf>) {
    if let Some(dep_inc) = locate_dep_zstd_include() {
        return (dep_inc, None);
    }

    let inc = env::var("ZSTD_INCLUDE_DIR")
        .ok()
        .map(PathBuf::from)
        .filter(|p| p.join("zstd.h").exists())
        .or_else(|| pkg_config_query("--cflags-only-I").filter(|p| p.join("zstd.h").exists()))
        .or_else(|| {
            [
                "/opt/homebrew/opt/zstd/include",
                "/opt/homebrew/include",
                "/usr/local/include",
                "/usr/include",
            ]
            .into_iter()
            .map(PathBuf::from)
            .find(|p| p.join("zstd.h").exists())
        })
        .expect("could not locate zstd.h; set ZSTD_INCLUDE_DIR or install libzstd headers");

    let lib = env::var("ZSTD_LIB_DIR")
        .ok()
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .or_else(|| pkg_config_query("--libs-only-L"))
        .or_else(|| {
            [
                "/opt/homebrew/opt/zstd/lib",
                "/opt/homebrew/lib",
                "/usr/local/lib",
                "/usr/lib",
            ]
            .into_iter()
            .map(PathBuf::from)
            .find(|p| p.exists())
        })
        .expect("could not locate libzstd directory; set ZSTD_LIB_DIR or install libzstd");

    (inc, Some(lib))
}

fn main() {
    let v4zip_dir = locate_v4zip_dir();
    let (zstd_include_dir, zstd_lib_dir) = locate_zstd_paths();

    println!("cargo:rerun-if-env-changed=V4ZIP_SRC_DIR");
    println!("cargo:rerun-if-env-changed=ZSTD_INCLUDE_DIR");
    println!("cargo:rerun-if-env-changed=ZSTD_LIB_DIR");
    println!("cargo:rerun-if-changed=cpp/v4zip_ffi.h");
    println!("cargo:rerun-if-changed=cpp/v4zip_ffi.cpp");
    println!(
        "cargo:rerun-if-changed={}",
        v4zip_dir.join("CMakeLists.txt").display()
    );

    let cpp_sources = [
        "src/dna.cpp",
        "src/archive.cpp",
        "src/archive2.cpp",
        "src/side_streams.cpp",
        "src/compute/cpu_motif_scanner.cpp",
        "src/compute/vulkan_motif_scanner.cpp",
        "src/compute/motif_scanner_factory.cpp",
        "src/governance/os_resource_adapters.cpp",
        "src/io/atomic_file_stream.cpp",
        "src/io/disk_sequence_swap_store.cpp",
        "src/io/archive_stream_pipeline.cpp",
        "src/ontology/ontological_dna_codec.cpp",
        "src/ontology/ontological_dna_decoder.cpp",
        "src/ontology/persistent_homology_session.cpp",
    ];

    let include_dir = v4zip_dir.join("include");
    let src_dir = v4zip_dir.join("src");
    let is_macos = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos");
    let is_msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");

    let mut core = cc::Build::new();
    core.cpp(true)
        .std("c++17")
        .include(&include_dir)
        .include(&src_dir)
        .include(Path::new("cpp"))
        .include(&zstd_include_dir)
        .define("V4ZIP_VERSION", "\"3.2.0\"")
        .warnings(false);

    if is_msvc {
        core.flag("/EHsc");
        core.define("NOMINMAX", None);
        core.define("_CRT_SECURE_NO_WARNINGS", None);
    }

    if is_macos {
        core.define("V4ZIP_HAS_METAL", "1");
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR missing"));
    for rel in cpp_sources {
        let full = v4zip_dir.join(rel);
        println!("cargo:rerun-if-changed={}", full.display());
        if is_msvc && rel == "src/ontology/persistent_homology_session.cpp" {
            let src = std::fs::read_to_string(&full).unwrap_or_else(|e| {
                panic!("failed to read {}: {}", full.display(), e);
            });
            let patched = src.replace(
                "if (end_g < K16 || end_g > page_offset)",
                "if (end_g < MdlAdmissionPolicy::kMotifLength || end_g > page_offset)",
            );
            let msvc_file = out_dir.join("persistent_homology_session_msvc.cpp");
            std::fs::write(&msvc_file, patched).unwrap_or_else(|e| {
                panic!("failed to write {}: {}", msvc_file.display(), e);
            });
            core.file(msvc_file);
        } else {
            core.file(full);
        }
    }
    core.file("cpp/v4zip_ffi.cpp");
    core.compile("v4zip_core");

    if is_macos {
        let metal_src = v4zip_dir.join("src/compute/metal_motif_scanner.mm");
        println!("cargo:rerun-if-changed={}", metal_src.display());
        let mut metal = cc::Build::new();
        metal
            .cpp(true)
            .std("c++17")
            .flag("-fobjc-arc")
            .include(&include_dir)
            .include(&src_dir)
            .define("V4ZIP_HAS_METAL", "1")
            .warnings(false)
            .file(metal_src);
        metal.compile("v4zip_metal");
        println!("cargo:rustc-link-lib=framework=Metal");
        println!("cargo:rustc-link-lib=framework=Foundation");
    }

    if let Some(lib_dir) = zstd_lib_dir {
        println!("cargo:rustc-link-search=native={}", lib_dir.display());
        println!("cargo:rustc-link-lib=zstd");
    }
}
