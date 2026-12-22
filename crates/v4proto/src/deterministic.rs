use prost::Message;

use crate::agent::v1::{SliceChunk, SliceManifest, SlicePayloadFormat, SliceTicket};
use crate::container::v1::V4FooterIndex;
use crate::trailer::{crc32, FooterError};

pub fn canonicalize_footer(footer: &mut V4FooterIndex) {
    footer.frames.sort_by_key(|f| f.frame_index);
    footer.records.sort_by_key(|r| r.record_index);
    for posting in &mut footer.tag_postings {
        posting.record_indices.sort_unstable();
        posting.record_indices.dedup();
    }
    footer
        .tag_postings
        .sort_by(|a, b| a.key.cmp(&b.key).then_with(|| a.value.cmp(&b.value)));
}

pub fn canonicalize_ticket(ticket: &mut SliceTicket) {
    ticket.record_indices.sort_unstable();
    ticket.record_indices.dedup();
    ticket.target_frame_indices.sort_unstable();
    ticket.target_frame_indices.dedup();
    ticket.regions.sort_by(|a, b| {
        a.accession
            .cmp(&b.accession)
            .then_with(|| a.start_base.cmp(&b.start_base))
            .then_with(|| a.end_base.cmp(&b.end_base))
    });
    ticket.frame_ranges.sort_by(|a, b| {
        a.offset
            .cmp(&b.offset)
            .then_with(|| a.frame_index.cmp(&b.frame_index))
            .then_with(|| a.length.cmp(&b.length))
    });
}

pub fn canonicalize_manifest(manifest: &mut SliceManifest) {
    manifest.hits.sort_by(|a, b| {
        a.record_index
            .cmp(&b.record_index)
            .then_with(|| a.accession.cmp(&b.accession))
    });
    if let Some(ticket) = manifest.slice_ticket.as_mut() {
        canonicalize_ticket(ticket);
    }
}

pub fn encode_manifest_binary(manifest: &SliceManifest) -> Vec<u8> {
    let mut canonical = manifest.clone();
    canonicalize_manifest(&mut canonical);
    canonical.encode_to_vec()
}

pub fn encode_manifest_protojson(manifest: &SliceManifest) -> Result<String, serde_json::Error> {
    let mut canonical = manifest.clone();
    canonicalize_manifest(&mut canonical);
    serde_json::to_string(&canonical)
}

pub fn make_slice_chunk(
    ticket_id: String,
    sequence_number: u64,
    payload_format: SlicePayloadFormat,
    frame_index: u32,
    payload: Vec<u8>,
    is_final: bool,
) -> SliceChunk {
    let payload_crc32 = crc32(&payload);
    SliceChunk {
        ticket_id,
        sequence_number,
        payload_format: payload_format as i32,
        frame_index,
        payload,
        payload_crc32,
        is_final,
    }
}

pub fn encode_slice_chunk_binary(chunk: &SliceChunk) -> Vec<u8> {
    chunk.encode_to_vec()
}

pub fn verify_slice_chunk(chunk: &SliceChunk) -> Result<(), FooterError> {
    let actual = crc32(&chunk.payload);
    if actual != chunk.payload_crc32 {
        return Err(FooterError::ChunkCrcMismatch {
            expected: chunk.payload_crc32,
            actual,
        });
    }
    Ok(())
}
