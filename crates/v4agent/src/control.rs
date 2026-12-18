use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use sha2::{Digest, Sha256};
use v4proto::agent::v1::{
    ByteRange, QueryRequest, RecordHit, SliceManifest, SlicePayloadFormat, SliceTicket, TagFilter,
};
use v4proto::container::v1::{FrameKind, OntologicalDeltaSummary, SequenceFormat, V4FooterIndex};
use v4proto::{canonicalize_manifest, canonicalize_ticket, encode_manifest_protojson};
use v4stream::{FileRangeSource, HttpRangeSource, IndexedArchive, StreamError};

use crate::error::{AgentError, AgentErrorCode};

#[derive(Debug, Clone)]
pub struct ControlLimits {
    pub max_records: u32,
    pub max_decoded_bytes: u64,
    pub max_response_bytes: usize,
    pub ticket_ttl_ms: u64,
}

impl Default for ControlLimits {
    fn default() -> Self {
        Self {
            max_records: 1000,
            max_decoded_bytes: 64 * 1024 * 1024,
            max_response_bytes: 512 * 1024,
            ticket_ttl_ms: 300_000,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectReport {
    pub archive_uri: String,
    pub sequence_format: String,
    pub compression_profile: String,
    pub total_original_bytes: u64,
    pub total_compressed_frame_bytes: u64,
    pub total_dna_bases: u64,
    pub frame_count: usize,
    pub record_count: usize,
    pub tag_posting_count: usize,
    pub archive_sha256_hex: String,
    pub ontology: Option<OntologicalDeltaSummary>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HeaderSearchReport {
    pub archive_uri: String,
    pub matched_count: usize,
    pub truncated: bool,
    pub hits: Vec<RecordHit>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KleinOrbitDeltas {
    pub identity_delta: i64,
    pub reverse_delta: i64,
    pub complement_delta: i64,
    pub reverse_complement_delta: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OntologicalDiffReport {
    pub archive_a: String,
    pub archive_b: String,
    pub total_bases_delta: i64,
    pub literal_bases_delta: i64,
    pub exact_homology_bases_delta: i64,
    pub approx_homology_bases_delta: i64,
    pub motif_dictionary_bases_delta: i64,
    pub hairpin_bases_delta: i64,
    pub transition_count_delta: i64,
    pub transversion_count_delta: i64,
    pub transition_ratio_a: f64,
    pub transition_ratio_b: f64,
    pub dictionary_entries_delta: i64,
    pub klein_orbit_deltas: KleinOrbitDeltas,
}

pub fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn resolve_archive_path(archive_uri: &str) -> Result<String, AgentError> {
    if archive_uri.trim().is_empty() {
        return Err(AgentError::new(
            AgentErrorCode::ErrInvalidParams,
            "archive_uri must not be empty",
        ));
    }
    if let Some(local) = archive_uri.strip_prefix("file://") {
        return Ok(local.to_string());
    }
    Ok(archive_uri.to_string())
}

fn map_open_error(err: StreamError, uri: &str) -> AgentError {
    match err {
        StreamError::Io(io_err) if io_err.kind() == std::io::ErrorKind::NotFound => AgentError::new(
            AgentErrorCode::ErrArchiveNotFound,
            format!("archive not found: {uri}"),
        ),
        other => AgentError::new(AgentErrorCode::ErrInvalidParams, other.to_string()),
    }
}

pub fn load_footer(archive_uri: &str) -> Result<V4FooterIndex, AgentError> {
    let resolved = resolve_archive_path(archive_uri)?;
    if resolved.starts_with("http://") || resolved.starts_with("https://") {
        let src = HttpRangeSource::connect(&resolved).map_err(|e| map_open_error(e, archive_uri))?;
        let idx = IndexedArchive::open(src).map_err(|e| map_open_error(e, archive_uri))?;
        Ok(idx.footer().clone())
    } else {
        let src = FileRangeSource::open(&resolved).map_err(|e| map_open_error(e, archive_uri))?;
        let idx = IndexedArchive::open(src).map_err(|e| map_open_error(e, archive_uri))?;
        Ok(idx.footer().clone())
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

fn sequence_format_name(code: i32) -> &'static str {
    match SequenceFormat::try_from(code) {
        Ok(SequenceFormat::Fasta) => "FASTA",
        Ok(SequenceFormat::Fastq) => "FASTQ",
        Ok(SequenceFormat::PairedFastq) => "PAIRED_FASTQ",
        _ => "UNSPECIFIED",
    }
}

fn compression_profile_name(footer: &V4FooterIndex) -> &'static str {
    let mut has_max = false;
    let mut has_stream_opt = false;
    let mut has_fast = false;
    for f in &footer.frames {
        let is_strategy_6 = f.ontology.as_ref().is_some_and(|o| o.dna_strategy == 6);
        match FrameKind::try_from(f.kind) {
            Ok(FrameKind::StreamOptimized) => has_stream_opt = true,
            Ok(FrameKind::FastZstd) => has_fast = true,
            Ok(FrameKind::Independent | FrameKind::FounderKeyframe | FrameKind::Delta1hop) => {
                if is_strategy_6 {
                    has_stream_opt = true;
                } else {
                    has_max = true;
                }
            }
            _ => {}
        }
    }
    match (has_max, has_stream_opt, has_fast) {
        (true, false, false) | (false, false, false) => "max-compression",
        (false, true, false) => "stream-optimized",
        (false, false, true) => "fast-zstd",
        _ => "mixed",
    }
}

fn transition_ratio(o: &OntologicalDeltaSummary) -> f64 {
    let total = o.transition_count + o.transversion_count;
    if total == 0 {
        0.0
    } else {
        o.transition_count as f64 / total as f64
    }
}

pub fn compute_ticket_digest(ticket: &SliceTicket) -> Vec<u8> {
    let mut canonical = ticket.clone();
    canonical.ticket_digest_sha256.clear();
    canonicalize_ticket(&mut canonical);

    let mut hasher = Sha256::new();
    hasher.update(canonical.ticket_id.as_bytes());
    hasher.update(b"|");
    hasher.update(canonical.archive_uri.as_bytes());
    hasher.update(b"|");
    hasher.update(&canonical.archive_sha256);
    hasher.update(canonical.payload_format.to_le_bytes());
    for &idx in &canonical.record_indices {
        hasher.update(idx.to_le_bytes());
    }
    for r in &canonical.frame_ranges {
        hasher.update(r.offset.to_le_bytes());
        hasher.update(r.length.to_le_bytes());
        hasher.update(r.frame_index.to_le_bytes());
        hasher.update([u8::from(r.is_founder_frame)]);
    }
    hasher.update(canonical.estimated_compressed_bytes.to_le_bytes());
    hasher.update(canonical.estimated_decoded_bytes.to_le_bytes());
    hasher.update(canonical.issued_at_unix_ms.to_le_bytes());
    hasher.update(canonical.expires_at_unix_ms.to_le_bytes());
    hasher.finalize().to_vec()
}

pub fn validate_ticket(ticket: &SliceTicket, now_ms: u64) -> Result<(), AgentError> {
    if ticket.ticket_id.is_empty() || ticket.ticket_digest_sha256.len() != 32 {
        return Err(AgentError::new(
            AgentErrorCode::ErrTicketInvalid,
            "missing ticket_id or malformed SHA-256 digest",
        ));
    }
    let expected = compute_ticket_digest(ticket);
    if expected != ticket.ticket_digest_sha256 {
        return Err(AgentError::new(
            AgentErrorCode::ErrTicketInvalid,
            "slice ticket SHA-256 digest verification failed",
        ));
    }
    if now_ms > ticket.expires_at_unix_ms {
        return Err(AgentError::new(
            AgentErrorCode::ErrTicketExpired,
            format!(
                "slice ticket expired at {} (now={})",
                ticket.expires_at_unix_ms, now_ms
            ),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct ControlPlane {
    limits: ControlLimits,
}

impl ControlPlane {
    pub fn new(limits: ControlLimits) -> Self {
        Self { limits }
    }

    pub fn limits(&self) -> &ControlLimits {
        &self.limits
    }

    pub fn enforce_response_limit(&self, json: &str) -> Result<(), AgentError> {
        if json.len() > self.limits.max_response_bytes {
            return Err(AgentError::new(
                AgentErrorCode::ErrBudgetExceeded,
                format!(
                    "response size {} exceeds max_response_bytes {}",
                    json.len(),
                    self.limits.max_response_bytes
                ),
            ));
        }
        Ok(())
    }

    pub fn inspect(&self, archive_uri: &str) -> Result<InspectReport, AgentError> {
        let footer = load_footer(archive_uri)?;
        let report = InspectReport {
            archive_uri: archive_uri.to_string(),
            sequence_format: sequence_format_name(footer.sequence_format).to_string(),
            compression_profile: compression_profile_name(&footer).to_string(),
            total_original_bytes: footer.total_original_bytes,
            total_compressed_frame_bytes: footer.total_compressed_frame_bytes,
            total_dna_bases: footer.total_dna_bases,
            frame_count: footer.frames.len(),
            record_count: footer.records.len(),
            tag_posting_count: footer.tag_postings.len(),
            archive_sha256_hex: hex_encode(&footer.archive_sha256),
            ontology: footer.archive_ontology,
        };
        let encoded = serde_json::to_string(&report)
            .map_err(|e| AgentError::new(AgentErrorCode::ErrInternal, e.to_string()))?;
        self.enforce_response_limit(&encoded)?;
        Ok(report)
    }

    fn filter_record_indices(
        footer: &V4FooterIndex,
        accessions: &[String],
        tag_filters: &[TagFilter],
    ) -> Vec<u32> {
        let mut candidate_set: Option<BTreeSet<u32>> = None;

        if !accessions.is_empty() {
            let acc_lookup: BTreeSet<&str> = accessions.iter().map(String::as_str).collect();
            let mut matched = BTreeSet::new();
            for rec in &footer.records {
                if acc_lookup.contains(rec.accession.as_str()) {
                    matched.insert(rec.record_index);
                }
            }
            candidate_set = Some(matched);
        }

        for tf in tag_filters {
            let mut tag_matched = BTreeSet::new();
            for posting in &footer.tag_postings {
                if posting.key == tf.key && posting.value == tf.value {
                    tag_matched.extend(posting.record_indices.iter().copied());
                }
            }
            candidate_set = Some(match candidate_set {
                Some(prev) => prev.intersection(&tag_matched).copied().collect(),
                None => tag_matched,
            });
        }

        match candidate_set {
            Some(set) => set.into_iter().collect(),
            None => footer.records.iter().map(|r| r.record_index).collect(),
        }
    }

    pub fn search_headers(
        &self,
        archive_uri: &str,
        accessions: &[String],
        tag_filters: &[TagFilter],
        limit: Option<u32>,
    ) -> Result<HeaderSearchReport, AgentError> {
        let footer = load_footer(archive_uri)?;
        let indices = Self::filter_record_indices(&footer, accessions, tag_filters);
        let max_hits = limit
            .unwrap_or(self.limits.max_records)
            .min(self.limits.max_records) as usize;
        let truncated = indices.len() > max_hits;

        let mut hits = Vec::with_capacity(indices.len().min(max_hits));
        for rec_idx in indices.iter().take(max_hits) {
            if let Ok(rpos) = footer
                .records
                .binary_search_by_key(rec_idx, |r| r.record_index)
            {
                let rec = &footer.records[rpos];
                let frame = footer
                    .frames
                    .binary_search_by_key(&rec.first_frame_index, |f| f.frame_index)
                    .ok()
                    .map(|p| &footer.frames[p]);
                hits.push(RecordHit {
                    record_index: rec.record_index,
                    accession: rec.accession.clone(),
                    header: rec.header.clone(),
                    base_count: rec.base_count,
                    record_bytes: rec.record_bytes,
                    frame_index: rec.first_frame_index,
                    requires_founder: frame.map(|f| f.has_founder).unwrap_or(false),
                    founder_frame_index: frame.map(|f| f.founder_frame_index).unwrap_or(0),
                });
            }
        }

        let report = HeaderSearchReport {
            archive_uri: archive_uri.to_string(),
            matched_count: indices.len(),
            truncated,
            hits,
        };
        let encoded = serde_json::to_string(&report)
            .map_err(|e| AgentError::new(AgentErrorCode::ErrInternal, e.to_string()))?;
        self.enforce_response_limit(&encoded)?;
        Ok(report)
    }

    pub fn ontological_diff(
        &self,
        archive_a: &str,
        archive_b: &str,
    ) -> Result<OntologicalDiffReport, AgentError> {
        let fa = load_footer(archive_a)?;
        let fb = load_footer(archive_b)?;
        let oa = fa.archive_ontology.unwrap_or_default();
        let ob = fb.archive_ontology.unwrap_or_default();

        let report = OntologicalDiffReport {
            archive_a: archive_a.to_string(),
            archive_b: archive_b.to_string(),
            total_bases_delta: ob.total_bases as i64 - oa.total_bases as i64,
            literal_bases_delta: ob.literal_bases as i64 - oa.literal_bases as i64,
            exact_homology_bases_delta: ob.exact_homology_bases as i64
                - oa.exact_homology_bases as i64,
            approx_homology_bases_delta: ob.approx_homology_bases as i64
                - oa.approx_homology_bases as i64,
            motif_dictionary_bases_delta: ob.motif_dictionary_bases as i64
                - oa.motif_dictionary_bases as i64,
            hairpin_bases_delta: ob.hairpin_bases as i64 - oa.hairpin_bases as i64,
            transition_count_delta: ob.transition_count as i64 - oa.transition_count as i64,
            transversion_count_delta: ob.transversion_count as i64 - oa.transversion_count as i64,
            transition_ratio_a: transition_ratio(&oa),
            transition_ratio_b: transition_ratio(&ob),
            dictionary_entries_delta: ob.dictionary_entries as i64 - oa.dictionary_entries as i64,
            klein_orbit_deltas: KleinOrbitDeltas {
                identity_delta: ob.identity_hits as i64 - oa.identity_hits as i64,
                reverse_delta: ob.reverse_hits as i64 - oa.reverse_hits as i64,
                complement_delta: ob.complement_hits as i64 - oa.complement_hits as i64,
                reverse_complement_delta: ob.reverse_complement_hits as i64
                    - oa.reverse_complement_hits as i64,
            },
        };
        let encoded = serde_json::to_string(&report)
            .map_err(|e| AgentError::new(AgentErrorCode::ErrInternal, e.to_string()))?;
        self.enforce_response_limit(&encoded)?;
        Ok(report)
    }

    pub fn issue_slice_ticket(
        &self,
        req: &QueryRequest,
        now_ms: u64,
    ) -> Result<SliceManifest, AgentError> {
        let footer = load_footer(&req.archive_uri)?;
        let indices = Self::filter_record_indices(&footer, &req.accessions, &req.tag_filters);

        let rec_budget = if req.max_records == 0 {
            self.limits.max_records
        } else {
            req.max_records.min(self.limits.max_records)
        };
        let byte_budget = if req.max_decoded_bytes == 0 {
            self.limits.max_decoded_bytes
        } else {
            req.max_decoded_bytes.min(self.limits.max_decoded_bytes)
        };

        let mut selected_indices = Vec::new();
        let mut hits = Vec::new();
        let mut estimated_decoded_bytes = 0u64;
        let mut truncated_by_budget = false;
        let mut required_frames: BTreeMap<u32, bool> = BTreeMap::new();

        for rec_idx in indices {
            let Ok(rpos) = footer
                .records
                .binary_search_by_key(&rec_idx, |r| r.record_index)
            else {
                continue;
            };
            let rec = &footer.records[rpos];
            if selected_indices.len() >= rec_budget as usize
                || estimated_decoded_bytes.saturating_add(rec.record_bytes) > byte_budget
            {
                if selected_indices.is_empty() {
                    return Err(AgentError::new(
                        AgentErrorCode::ErrBudgetExceeded,
                        format!(
                            "matched record {} ({} bytes) exceeds decoded budget {}",
                            rec.record_index, rec.record_bytes, byte_budget
                        ),
                    ));
                }
                truncated_by_budget = true;
                break;
            }

            let frame_opt = footer
                .frames
                .binary_search_by_key(&rec.first_frame_index, |f| f.frame_index)
                .ok()
                .map(|p| &footer.frames[p]);
            let requires_founder = frame_opt.map(|f| f.has_founder).unwrap_or(false);
            let founder_frame_index = frame_opt.map(|f| f.founder_frame_index).unwrap_or(0);

            for delta in 0..rec.frame_span.max(1) {
                let f_idx = rec.first_frame_index + delta;
                required_frames.entry(f_idx).or_insert(false);
                if let Ok(fpos) = footer.frames.binary_search_by_key(&f_idx, |f| f.frame_index) {
                    let f = &footer.frames[fpos];
                    if f.has_founder {
                        required_frames.insert(f.founder_frame_index, true);
                    }
                }
            }

            selected_indices.push(rec.record_index);
            estimated_decoded_bytes += rec.record_bytes;
            hits.push(RecordHit {
                record_index: rec.record_index,
                accession: rec.accession.clone(),
                header: rec.header.clone(),
                base_count: rec.base_count,
                record_bytes: rec.record_bytes,
                frame_index: rec.first_frame_index,
                requires_founder,
                founder_frame_index,
            });
        }

        let mut frame_ranges = Vec::with_capacity(required_frames.len());
        let mut estimated_compressed_bytes = 0u64;
        for (f_idx, is_founder) in required_frames {
            if let Ok(fpos) = footer.frames.binary_search_by_key(&f_idx, |f| f.frame_index) {
                let f = &footer.frames[fpos];
                estimated_compressed_bytes += f.compressed_bytes;
                frame_ranges.push(ByteRange {
                    offset: f.byte_offset,
                    length: f.compressed_bytes,
                    frame_index: f.frame_index,
                    is_founder_frame: is_founder,
                });
            }
        }

        let payload_format = if req.preferred_format == SlicePayloadFormat::Unspecified as i32 {
            if footer.sequence_format == SequenceFormat::Fastq as i32 {
                SlicePayloadFormat::DecodedFastq as i32
            } else {
                SlicePayloadFormat::DecodedFasta as i32
            }
        } else {
            req.preferred_format
        };

        let mut ticket = SliceTicket {
            ticket_id: String::new(),
            archive_uri: req.archive_uri.clone(),
            archive_sha256: footer.archive_sha256.clone(),
            ticket_digest_sha256: Vec::new(),
            payload_format,
            record_indices: selected_indices,
            frame_ranges,
            estimated_compressed_bytes,
            estimated_decoded_bytes,
            issued_at_unix_ms: now_ms,
            expires_at_unix_ms: now_ms.saturating_add(self.limits.ticket_ttl_ms),
        };
        let digest = compute_ticket_digest(&ticket);
        ticket.ticket_id = format!("v4t-{}", &hex_encode(&digest)[..16]);
        let finalized_digest = compute_ticket_digest(&ticket);
        ticket.ticket_digest_sha256 = finalized_digest;

        let ontology_summary = if req.include_ontology_diff {
            footer.archive_ontology
        } else {
            None
        };

        let mut manifest = SliceManifest {
            archive_uri: req.archive_uri.clone(),
            sequence_format: footer.sequence_format,
            matched_record_count: hits.len() as u32,
            estimated_compressed_bytes,
            estimated_decoded_bytes,
            truncated_by_budget,
            hits,
            ontology_summary,
            slice_ticket: Some(ticket),
        };
        canonicalize_manifest(&mut manifest);

        let protojson = encode_manifest_protojson(&manifest)
            .map_err(|e| AgentError::new(AgentErrorCode::ErrInternal, e.to_string()))?;
        self.enforce_response_limit(&protojson)?;

        Ok(manifest)
    }
}
