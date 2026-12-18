pub mod container {
    pub mod v1 {
        include!(concat!(env!("OUT_DIR"), "/v4proto.container.v1.rs"));
    }
}

pub mod agent {
    pub mod v1 {
        include!(concat!(env!("OUT_DIR"), "/v4proto.agent.v1.rs"));
    }
}

pub mod deterministic;
pub mod trailer;

pub use deterministic::{
    canonicalize_footer, canonicalize_manifest, canonicalize_ticket, encode_manifest_binary,
    encode_manifest_protojson, encode_slice_chunk_binary, make_slice_chunk, verify_slice_chunk,
};
pub use prost::Message;
pub use trailer::{
    crc32, decode_footer_from_slice, encode_footer_with_trailer, read_footer_from_archive,
    validate_one_hop_keyframes, FooterError, FooterTrailer, FOOTER_MAGIC, FOOTER_TRAILER_BYTES,
};
