pub mod chunker;
pub mod cohort;
pub mod diff;
pub mod edits;
pub mod engine;
pub mod error;
pub mod fast;
pub mod http_range;
pub mod index;
pub mod paired;
pub mod region;
pub mod sketch;
pub mod streaming;

pub use chunker::{chunk_records, chunk_records_with_mode};
pub use cohort::{diff_cohort_footers, CohortDiffSummary, CohortEntry, CohortPairMetric};
pub use diff::{
    diff_archives, diff_footers, diff_indexed_archives, ArchiveDiffSummary, DiffOptions,
    RecordDiffEntry,
};
pub use edits::{
    summarize_divergent_edits, write_paired_divergent_fasta, ArchiveEditSummary,
    DivergentBlockEdit, EditSummaryOptions, VariantEvent,
};
pub use engine::{compress_stream, decompress_stream, CompressOptions, CompressionProfile};
pub use error::StreamError;
pub use http_range::HttpRangeSource;
pub use index::{ByteRangeSource, FileRangeSource, IndexedArchive, MemoryRangeSource};
pub use paired::{compress_paired_fastq, decompress_paired_fastq};
pub use region::{parse_bed_regions, resolve_region_frames, GenomicRegion, ResolvedRegionFrames};
pub use sketch::{
    jaccard_similarity, mash_ani_pct, merge_sketches, sketch_sequence, KmerSketcher, SKETCH_K,
    SKETCH_SIZE,
};
pub use streaming::{StreamDecoder, StreamEncoder};
pub use v4proto::{FOOTER_MAGIC, FOOTER_TRAILER_BYTES};

pub fn max_frame_header_bytes() -> usize {
    v4zip_sys::MAX_ARCHIVE_HEADER_BYTES
}
