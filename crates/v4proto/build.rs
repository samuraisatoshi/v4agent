use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let proto_dir = manifest_dir.join("../../proto");
    let container_proto = proto_dir.join("v4_container.proto");
    let rpc_proto = proto_dir.join("v4_agent_rpc.proto");

    println!("cargo:rerun-if-changed={}", container_proto.display());
    println!("cargo:rerun-if-changed={}", rpc_proto.display());

    let mut config = prost_build::Config::new();
    config.type_attribute(".", "#[derive(serde::Serialize, serde::Deserialize)]");
    config.type_attribute(".", "#[serde(rename_all = \"camelCase\")]");
    config
        .compile_protos(&[&container_proto, &rpc_proto], &[&proto_dir])
        .expect("failed to compile proto3 schemas");
}
