use prost::Message;
use v4proto::agent::v1::{
    ByteRange, RecordHit, SliceChunk, SliceManifest, SlicePayloadFormat, SliceTicket,
};
use v4proto::container::v1::{
    FrameEntry, FrameKind, OntologicalDeltaSummary, RecordIndexEntry, SequenceFormat, TagPosting,
    V4FooterIndex,
};
use v4proto::{
    crc32, encode_footer_with_trailer, encode_manifest_binary, encode_manifest_protojson,
    encode_slice_chunk_binary, make_slice_chunk, read_footer_from_archive,
    validate_one_hop_keyframes, verify_slice_chunk, FooterError, FooterTrailer, FOOTER_MAGIC,
    FOOTER_TRAILER_BYTES,
};

fn sample_ontology() -> OntologicalDeltaSummary {
    OntologicalDeltaSummary {
        total_bases: 2048,
        literal_bases: 256,
        exact_homology_bases: 1024,
        approx_homology_bases: 512,
        motif_dictionary_bases: 192,
        hairpin_bases: 64,
        transition_count: 14,
        transversion_count: 5,
        dictionary_entries: 12,
        dna_strategy: 5,
        identity_hits: 9,
        reverse_hits: 2,
        complement_hits: 1,
        reverse_complement_hits: 6,
    }
}

fn sample_footer() -> V4FooterIndex {
    let onto = sample_ontology();
    V4FooterIndex {
        schema_version: 1,
        sequence_format: SequenceFormat::Fasta as i32,
        total_original_bytes: 4096,
        total_compressed_frame_bytes: 1024,
        total_dna_bases: 2048,
        archive_sha256: vec![0xAB; 32],
        frames: vec![
            FrameEntry {
                frame_index: 0,
                byte_offset: 0,
                compressed_bytes: 600,
                original_bytes: 2048,
                dna_bases: 1024,
                original_crc32: 0x1122_3344,
                frame_version: 5,
                kind: FrameKind::FounderKeyframe as i32,
                has_founder: false,
                founder_frame_index: 0,
                fasta_continuation: false,
                first_record_index: 0,
                record_count: 1,
                ontology: Some(onto.clone()),
                original_sha256: Vec::new(),
                sequence_sha256: Vec::new(),
            },
            FrameEntry {
                frame_index: 1,
                byte_offset: 600,
                compressed_bytes: 424,
                original_bytes: 2048,
                dna_bases: 1024,
                original_crc32: 0x5566_7788,
                frame_version: 5,
                kind: FrameKind::Delta1hop as i32,
                has_founder: true,
                founder_frame_index: 0,
                fasta_continuation: false,
                first_record_index: 1,
                record_count: 1,
                ontology: Some(onto.clone()),
                original_sha256: Vec::new(),
                sequence_sha256: Vec::new(),
            },
        ],
        records: vec![
            RecordIndexEntry {
                record_index: 0,
                accession: "NC_000001.11".to_string(),
                header: ">NC_000001.11 [gene=TP53]".to_string(),
                first_frame_index: 0,
                frame_span: 1,
                offset_in_first_frame: 0,
                record_bytes: 2048,
                base_count: 1024,
                mate_pair_group: 0,
                mate_role: 0,
                kmer_sketch: Vec::new(),
            },
            RecordIndexEntry {
                record_index: 1,
                accession: "NC_000002.12".to_string(),
                header: ">NC_000002.12 [gene=BRCA1]".to_string(),
                first_frame_index: 1,
                frame_span: 1,
                offset_in_first_frame: 0,
                record_bytes: 2048,
                base_count: 1024,
                mate_pair_group: 0,
                mate_role: 0,
                kmer_sketch: Vec::new(),
            },
        ],
        tag_postings: vec![
            TagPosting {
                key: "gene".to_string(),
                value: "BRCA1".to_string(),
                record_indices: vec![1],
            },
            TagPosting {
                key: "gene".to_string(),
                value: "TP53".to_string(),
                record_indices: vec![0],
            },
        ],
        archive_ontology: Some(onto),
    }
}

#[test]
fn crc32_matches_ieee_test_vector() {
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
}

#[test]
fn footer_index_prost_roundtrip() {
    let footer = sample_footer();
    let encoded = footer.encode_to_vec();
    let decoded = V4FooterIndex::decode(encoded.as_slice()).expect("decode footer");
    assert_eq!(decoded, footer);
}

#[test]
fn trailer_codec_roundtrip_and_errors() {
    let trailer = FooterTrailer {
        footer_offset: 1024,
        footer_crc32: 0xDEAD_BEEF,
    };
    let raw = trailer.encode();
    assert_eq!(raw.len(), FOOTER_TRAILER_BYTES);
    assert_eq!(&raw[0..8], &1024u64.to_le_bytes());
    assert_eq!(&raw[8..12], &0xDEAD_BEEFu32.to_le_bytes());
    assert_eq!(&raw[12..16], &FOOTER_MAGIC);
    assert_eq!(FooterTrailer::decode(&raw).expect("decode trailer"), trailer);

    let footer = sample_footer();
    let mut archive = vec![0x42u8; 1024];
    let footer_and_trailer = encode_footer_with_trailer(&footer, archive.len() as u64);
    archive.extend_from_slice(&footer_and_trailer);

    let (parsed_trailer, parsed_footer) =
        read_footer_from_archive(&archive).expect("read footer from archive");
    assert_eq!(parsed_trailer.footer_offset, 1024);
    assert_eq!(parsed_footer, footer);

    assert_eq!(
        FooterTrailer::decode(&raw[..15]),
        Err(FooterError::TruncatedTrailer)
    );

    let mut bad_magic = raw;
    bad_magic[15] = b'Z';
    assert_eq!(FooterTrailer::decode(&bad_magic), Err(FooterError::InvalidMagic));

    let mut bad_offset_archive = archive.clone();
    let tail_start = bad_offset_archive.len() - FOOTER_TRAILER_BYTES;
    bad_offset_archive[tail_start..tail_start + 8]
        .copy_from_slice(&(archive.len() as u64).to_le_bytes());
    assert_eq!(
        read_footer_from_archive(&bad_offset_archive),
        Err(FooterError::InvalidFooterOffset)
    );

    let mut corrupted_archive = archive;
    corrupted_archive[1030] ^= 0x01;
    assert!(matches!(
        read_footer_from_archive(&corrupted_archive),
        Err(FooterError::FooterCrcMismatch { .. })
    ));
}

#[test]
fn one_hop_keyframe_validation_rules() {
    let valid = sample_footer();
    assert_eq!(validate_one_hop_keyframes(&valid), Ok(()));

    let mut multi_hop = valid.clone();
    multi_hop.frames.push(FrameEntry {
        frame_index: 2,
        byte_offset: 1024,
        compressed_bytes: 200,
        original_bytes: 1024,
        dna_bases: 512,
        original_crc32: 0x99AA_BBCC,
        frame_version: 5,
        kind: FrameKind::Delta1hop as i32,
        has_founder: true,
        founder_frame_index: 1,
        fasta_continuation: false,
        first_record_index: 2,
        record_count: 1,
        ontology: None,
        original_sha256: Vec::new(),
        sequence_sha256: Vec::new(),
    });
    assert_eq!(
        validate_one_hop_keyframes(&multi_hop),
        Err(FooterError::MultiHopKeyframe {
            frame_index: 2,
            founder_frame_index: 1,
        })
    );

    let mut forward_ref = valid;
    forward_ref.frames[1].founder_frame_index = 99;
    assert_eq!(
        validate_one_hop_keyframes(&forward_ref),
        Err(FooterError::InvalidFounderReference {
            frame_index: 1,
            founder_frame_index: 99,
        })
    );
}

#[test]
fn stage1_manifest_and_stage2_chunk_deterministic_serialization() {
    let hit_a = RecordHit {
        record_index: 0,
        accession: "ACC_A".to_string(),
        header: ">ACC_A [gene=TP53]".to_string(),
        base_count: 1000,
        record_bytes: 1024,
        frame_index: 0,
        requires_founder: false,
        founder_frame_index: 0,
    };
    let hit_b = RecordHit {
        record_index: 2,
        accession: "ACC_B".to_string(),
        header: ">ACC_B [gene=BRCA1]".to_string(),
        base_count: 1200,
        record_bytes: 1240,
        frame_index: 1,
        requires_founder: true,
        founder_frame_index: 0,
    };

    let range_0 = ByteRange {
        offset: 0,
        length: 600,
        frame_index: 0,
        is_founder_frame: true,
    };
    let range_1 = ByteRange {
        offset: 600,
        length: 424,
        frame_index: 1,
        is_founder_frame: false,
    };

    let manifest_ordered = SliceManifest {
        archive_uri: "file:///data/sample.v4z".to_string(),
        sequence_format: SequenceFormat::Fasta as i32,
        matched_record_count: 2,
        estimated_compressed_bytes: 1024,
        estimated_decoded_bytes: 2264,
        truncated_by_budget: false,
        hits: vec![hit_a.clone(), hit_b.clone()],
        ontology_summary: Some(sample_ontology()),
        slice_ticket: Some(SliceTicket {
            ticket_id: "tkt-001".to_string(),
            archive_uri: "file:///data/sample.v4z".to_string(),
            archive_sha256: vec![0x11; 32],
            ticket_digest_sha256: vec![0x22; 32],
            payload_format: SlicePayloadFormat::DecodedFasta as i32,
            record_indices: vec![0, 2],
            frame_ranges: vec![range_0.clone(), range_1.clone()],
            estimated_compressed_bytes: 1024,
            estimated_decoded_bytes: 2264,
            issued_at_unix_ms: 1_700_000_000_000,
            expires_at_unix_ms: 1_700_000_300_000,
            target_frame_indices: Vec::new(),
            regions: Vec::new(),
        }),
    };

    let manifest_shuffled = SliceManifest {
        hits: vec![hit_b, hit_a],
        slice_ticket: Some(SliceTicket {
            record_indices: vec![2, 0, 2],
            frame_ranges: vec![range_1, range_0],
            ..manifest_ordered.slice_ticket.clone().unwrap()
        }),
        ..manifest_ordered.clone()
    };

    let bin_a = encode_manifest_binary(&manifest_ordered);
    let bin_b = encode_manifest_binary(&manifest_shuffled);
    assert_eq!(bin_a, bin_b);

    let json_a = encode_manifest_protojson(&manifest_ordered).expect("protojson a");
    let json_b = encode_manifest_protojson(&manifest_shuffled).expect("protojson b");
    assert_eq!(json_a, json_b);
    assert!(json_a.contains("\"archiveUri\":\"file:///data/sample.v4z\""));
    assert!(json_a.contains("\"sliceTicket\""));

    let chunk = make_slice_chunk(
        "tkt-001".to_string(),
        0,
        SlicePayloadFormat::DecodedFasta,
        1,
        b">ACC_B\nACGTACGT\n".to_vec(),
        true,
    );
    let chunk_bin_1 = encode_slice_chunk_binary(&chunk);
    let chunk_bin_2 = encode_slice_chunk_binary(&chunk);
    assert_eq!(chunk_bin_1, chunk_bin_2);

    let decoded_chunk = SliceChunk::decode(chunk_bin_1.as_slice()).expect("decode chunk");
    assert_eq!(verify_slice_chunk(&decoded_chunk), Ok(()));

    let mut bad_chunk = decoded_chunk;
    bad_chunk.payload[0] ^= 0xFF;
    assert!(matches!(
        verify_slice_chunk(&bad_chunk),
        Err(FooterError::ChunkCrcMismatch { .. })
    ));
}
