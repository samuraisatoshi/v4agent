use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let proto_dir = manifest_dir.join("../../proto");
    let service_proto = proto_dir.join("v4_agent_service.proto");
    let rpc_proto = proto_dir.join("v4_agent_rpc.proto");
    let container_proto = proto_dir.join("v4_container.proto");

    println!("cargo:rerun-if-changed={}", service_proto.display());
    println!("cargo:rerun-if-changed={}", rpc_proto.display());
    println!("cargo:rerun-if-changed={}", container_proto.display());

    tonic_build::configure()
        .extern_path(".v4proto.container.v1", "::v4proto::container::v1")
        .extern_path(".v4proto.agent.v1", "::v4proto::agent::v1")
        .compile_protos(&[&service_proto], &[&proto_dir])
        .expect("failed to compile v4_agent_service.proto");
}
