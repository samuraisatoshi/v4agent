use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status};
use v4proto::agent::v1::{SliceChunk, SlicePayloadFormat, SliceTicket};
use v4proto::make_slice_chunk;
use v4stream::{ByteRangeSource, FileRangeSource, GenomicRegion, HttpRangeSource, IndexedArchive};

use crate::control::{current_unix_ms, resolve_archive_path, validate_ticket};
use crate::error::AgentErrorCode;

pub mod pb {
    tonic::include_proto!("v4proto.agent.v1");
}

pub use pb::v4_agent_data_plane_client::V4AgentDataPlaneClient;
pub use pb::v4_agent_data_plane_server::{V4AgentDataPlane, V4AgentDataPlaneServer};

const CHUNK_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct DataPlaneService {
    chunk_bytes: usize,
}

impl Default for DataPlaneService {
    fn default() -> Self {
        Self {
            chunk_bytes: CHUNK_BYTES,
        }
    }
}

impl DataPlaneService {
    pub fn with_chunk_bytes(chunk_bytes: usize) -> Self {
        Self {
            chunk_bytes: chunk_bytes.max(1024),
        }
    }

    pub fn chunk_bytes(&self) -> usize {
        self.chunk_bytes
    }
}

pub(crate) fn drive_slice_source<S: ByteRangeSource, F: FnMut(SliceChunk) -> bool>(
    source: S,
    ticket: &SliceTicket,
    chunk_bytes: usize,
    mut emit: F,
) -> Result<(), Status> {
    let archive = IndexedArchive::open(source)
        .map_err(|e| Status::not_found(format!("failed to open archive: {e}")))?;
    if archive.footer().archive_sha256 != ticket.archive_sha256 {
        return Err(Status::failed_precondition(
            "archive SHA-256 no longer matches slice ticket",
        ));
    }

    let payload_format = SlicePayloadFormat::try_from(ticket.payload_format)
        .unwrap_or(SlicePayloadFormat::DecodedFasta);

    if payload_format == SlicePayloadFormat::CompressedV4zFrames {
        let total_ranges = ticket.frame_ranges.len();
        if total_ranges == 0 {
            let empty = make_slice_chunk(
                ticket.ticket_id.clone(),
                0,
                payload_format,
                0,
                Vec::new(),
                true,
            );
            let _ = emit(empty);
            return Ok(());
        }

        let mut seq = 0u64;
        for (r_idx, range) in ticket.frame_ranges.iter().enumerate() {
            let frame_bytes = archive
                .source()
                .read_range(range.offset, range.length)
                .map_err(|e| Status::internal(e.to_string()))?;
            let is_last_range = r_idx + 1 == total_ranges;
            let slices: Vec<&[u8]> = if frame_bytes.is_empty() {
                vec![&[]]
            } else {
                frame_bytes.chunks(chunk_bytes).collect()
            };
            let slice_count = slices.len();
            for (s_idx, slice) in slices.into_iter().enumerate() {
                let is_final = is_last_range && (s_idx + 1 == slice_count);
                let chunk = make_slice_chunk(
                    ticket.ticket_id.clone(),
                    seq,
                    payload_format,
                    range.frame_index,
                    slice.to_vec(),
                    is_final,
                );
                seq += 1;
                if !emit(chunk) {
                    return Ok(());
                }
            }
        }
        return Ok(());
    }

    let decoded = if !ticket.regions.is_empty() {
        let regions: Vec<GenomicRegion> = ticket
            .regions
            .iter()
            .map(|r| GenomicRegion {
                accession: r.accession.clone(),
                start_base: r.start_base,
                end_base: r.end_base,
            })
            .collect();
        archive
            .extract_regions(&regions)
            .map_err(|e| Status::internal(e.to_string()))?
    } else if !ticket.target_frame_indices.is_empty() {
        let frames = archive
            .extract_frames(&ticket.target_frame_indices)
            .map_err(|e| Status::internal(e.to_string()))?;
        let total: usize = frames.iter().map(Vec::len).sum();
        let mut combined = Vec::with_capacity(total);
        for f in frames {
            combined.extend_from_slice(&f);
        }
        combined
    } else {
        archive
            .extract_records(&ticket.record_indices)
            .map_err(|e| Status::internal(e.to_string()))?
    };
    if decoded.is_empty() {
        let empty = make_slice_chunk(
            ticket.ticket_id.clone(),
            0,
            payload_format,
            0,
            Vec::new(),
            true,
        );
        let _ = emit(empty);
        return Ok(());
    }

    let slices: Vec<&[u8]> = decoded.chunks(chunk_bytes).collect();
    let total_chunks = slices.len();
    for (idx, slice) in slices.into_iter().enumerate() {
        let is_final = idx + 1 == total_chunks;
        let frame_index = ticket
            .frame_ranges
            .first()
            .map(|r| r.frame_index)
            .unwrap_or(0);
        let chunk = make_slice_chunk(
            ticket.ticket_id.clone(),
            idx as u64,
            payload_format,
            frame_index,
            slice.to_vec(),
            is_final,
        );
        if !emit(chunk) {
            return Ok(());
        }
    }
    Ok(())
}

fn stream_from_source<S: ByteRangeSource>(
    source: S,
    ticket: &SliceTicket,
    chunk_bytes: usize,
    tx: &mpsc::Sender<Result<SliceChunk, Status>>,
) -> Result<(), Status> {
    drive_slice_source(source, ticket, chunk_bytes, |chunk| {
        tx.blocking_send(Ok(chunk)).is_ok()
    })
}

#[tonic::async_trait]
impl V4AgentDataPlane for DataPlaneService {
    type StreamSliceStream = ReceiverStream<Result<SliceChunk, Status>>;

    async fn stream_slice(
        &self,
        request: Request<SliceTicket>,
    ) -> Result<Response<Self::StreamSliceStream>, Status> {
        let ticket = request.into_inner();
        let now_ms = current_unix_ms();
        if let Err(err) = validate_ticket(&ticket, now_ms) {
            return Err(match err.code {
                AgentErrorCode::ErrTicketExpired => Status::failed_precondition(err.message),
                _ => Status::invalid_argument(err.message),
            });
        }

        let resolved = resolve_archive_path(&ticket.archive_uri)
            .map_err(|e| Status::invalid_argument(e.message))?;
        let chunk_bytes = self.chunk_bytes;
        let (tx, rx) = mpsc::channel(16);

        tokio::task::spawn_blocking(move || {
            let res = if resolved.starts_with("http://") || resolved.starts_with("https://") {
                match HttpRangeSource::connect(&resolved) {
                    Ok(src) => stream_from_source(src, &ticket, chunk_bytes, &tx),
                    Err(e) => Err(Status::unavailable(e.to_string())),
                }
            } else {
                match FileRangeSource::open(&resolved) {
                    Ok(src) => stream_from_source(src, &ticket, chunk_bytes, &tx),
                    Err(e) => Err(Status::not_found(e.to_string())),
                }
            };
            if let Err(status) = res {
                let _ = tx.blocking_send(Err(status));
            }
        });

        Ok(Response::new(ReceiverStream::new(rx)))
    }
}
