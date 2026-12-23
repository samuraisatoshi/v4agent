use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::process::ExitCode;

use v4proto::read_footer_from_archive;
use v4stream::chunker::TransparentReader;
use v4stream::{
    compress_paired_fastq, compress_stream, decompress_paired_fastq, decompress_stream,
    diff_cohort_footers, diff_indexed_archives, parse_bed_regions, summarize_divergent_edits,
    write_paired_divergent_fasta, ByteRangeSource, CompressOptions, CompressionProfile,
    DiffOptions, EditSummaryOptions, FileRangeSource, GenomicRegion, HttpRangeSource,
    IndexedArchive, StreamDecoder, StreamEncoder, StreamError,
};

fn parse_size_arg(raw: &str) -> Result<usize, StreamError> {
    if let Some(s) = raw.strip_suffix(['K', 'k']) {
        let v: usize = s
            .parse()
            .map_err(|_| StreamError::InvalidArgument(format!("invalid size: {raw}")))?;
        return Ok(v * 1024);
    }
    if let Some(s) = raw.strip_suffix(['M', 'm']) {
        let v: usize = s
            .parse()
            .map_err(|_| StreamError::InvalidArgument(format!("invalid size: {raw}")))?;
        return Ok(v * 1024 * 1024);
    }
    raw.parse()
        .map_err(|_| StreamError::InvalidArgument(format!("invalid size: {raw}")))
}

fn open_input(path: &str) -> Result<Box<dyn Read>, StreamError> {
    if path == "-" {
        Ok(Box::new(io::stdin().lock()))
    } else {
        Ok(Box::new(BufReader::new(File::open(path)?)))
    }
}

fn open_output(path: &str) -> Result<Box<dyn Write>, StreamError> {
    if path == "-" {
        Ok(Box::new(io::stdout().lock()))
    } else {
        Ok(Box::new(BufWriter::with_capacity(
            1024 * 1024,
            File::create(path)?,
        )))
    }
}

fn run_cli() -> Result<(), StreamError> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        println!(
            "v4stream {} - commands: compress | decompress | inspect | query | slice | diff | compress-paired | decompress-paired",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    }

    let cmd = args[1].as_str();
    let mut input_path = "-".to_string();
    let mut output_path = "-".to_string();
    let mut r1_path = String::new();
    let mut r2_path = String::new();
    let mut accession_filter: Option<String> = None;
    let mut tag_filter: Option<(String, String)> = None;
    let mut frame_filter: Vec<u32> = Vec::new();
    let mut region_filters: Vec<GenomicRegion> = Vec::new();
    let mut bed_path: Option<String> = None;
    let mut opts = CompressOptions::default();
    let mut max_output = usize::MAX;
    let mut streaming_mode = false;
    let mut archive_a_path = String::new();
    let mut archive_b_path = String::new();
    let mut strict_bytes = false;
    let mut json_output = false;
    let mut extract_div_a: Option<String> = None;
    let mut extract_div_b: Option<String> = None;
    let mut emit_edits = false;
    let mut paired_prefix: Option<String> = None;
    let mut cohort_paths: Vec<String> = Vec::new();

    let mut i = 2usize;
    while i < args.len() {
        match args[i].as_str() {
            "-i" | "--input" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| StreamError::InvalidArgument("missing --input value".to_string()))?
                    .clone();
                if cmd == "diff-cohort" {
                    cohort_paths.push(v);
                } else {
                    input_path = v;
                }
            }
            "--archives" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| {
                    StreamError::InvalidArgument("missing --archives value".to_string())
                })?;
                for part in v.split(',').filter(|s| !s.trim().is_empty()) {
                    cohort_paths.push(part.trim().to_string());
                }
            }
            "-o" | "--output" => {
                i += 1;
                output_path = args
                    .get(i)
                    .ok_or_else(|| StreamError::InvalidArgument("missing --output value".to_string()))?
                    .clone();
            }
            "-1" => {
                i += 1;
                r1_path = args
                    .get(i)
                    .ok_or_else(|| StreamError::InvalidArgument("missing -1 value".to_string()))?
                    .clone();
            }
            "-2" => {
                i += 1;
                r2_path = args
                    .get(i)
                    .ok_or_else(|| StreamError::InvalidArgument("missing -2 value".to_string()))?
                    .clone();
            }
            "--accession" => {
                i += 1;
                accession_filter = Some(
                    args.get(i)
                        .ok_or_else(|| {
                            StreamError::InvalidArgument("missing --accession value".to_string())
                        })?
                        .clone(),
                );
            }
            "--tag" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| StreamError::InvalidArgument("missing --tag value".to_string()))?;
                let (k, v) = raw.split_once('=').ok_or_else(|| {
                    StreamError::InvalidArgument("expected --tag KEY=VALUE".to_string())
                })?;
                tag_filter = Some((k.to_string(), v.to_string()));
            }
            "--frame" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| StreamError::InvalidArgument("missing --frame value".to_string()))?;
                let idx: u32 = v
                    .parse()
                    .map_err(|_| StreamError::InvalidArgument(format!("invalid frame: {v}")))?;
                frame_filter.push(idx);
            }
            "--region" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| StreamError::InvalidArgument("missing --region value".to_string()))?;
                region_filters.push(GenomicRegion::parse(v)?);
            }
            "--bed" => {
                i += 1;
                bed_path = Some(
                    args.get(i)
                        .ok_or_else(|| StreamError::InvalidArgument("missing --bed value".to_string()))?
                        .clone(),
                );
            }
            "--frames" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| StreamError::InvalidArgument("missing --frames value".to_string()))?;
                for part in v.split(',').filter(|s| !s.is_empty()) {
                    let idx: u32 = part
                        .parse()
                        .map_err(|_| StreamError::InvalidArgument(format!("invalid frame: {part}")))?;
                    frame_filter.push(idx);
                }
            }
            "--fastq" => opts.fastq = true,
            "--fast" => opts.fast_mode = true,
            "--cdc" => opts.cdc = true,
            "-a" | "--archive-a" => {
                i += 1;
                archive_a_path = args
                    .get(i)
                    .ok_or_else(|| {
                        StreamError::InvalidArgument("missing --archive-a value".to_string())
                    })?
                    .clone();
            }
            "-b" | "--archive-b" => {
                i += 1;
                archive_b_path = args
                    .get(i)
                    .ok_or_else(|| {
                        StreamError::InvalidArgument("missing --archive-b value".to_string())
                    })?
                    .clone();
            }
            "--strict-bytes" => strict_bytes = true,
            "--emit-edits" => emit_edits = true,
            "--paired-prefix" => {
                i += 1;
                paired_prefix = Some(
                    args.get(i)
                        .ok_or_else(|| {
                            StreamError::InvalidArgument("missing --paired-prefix value".to_string())
                        })?
                        .clone(),
                );
            }
            "--json" => json_output = true,
            "--extract-divergent-a" => {
                i += 1;
                extract_div_a = Some(
                    args.get(i)
                        .ok_or_else(|| {
                            StreamError::InvalidArgument(
                                "missing --extract-divergent-a value".to_string(),
                            )
                        })?
                        .clone(),
                );
            }
            "--extract-divergent-b" => {
                i += 1;
                extract_div_b = Some(
                    args.get(i)
                        .ok_or_else(|| {
                            StreamError::InvalidArgument(
                                "missing --extract-divergent-b value".to_string(),
                            )
                        })?
                        .clone(),
                );
            }
            "--profile" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| {
                    StreamError::InvalidArgument("missing --profile value".to_string())
                })?;
                let profile = CompressionProfile::parse(v)?;
                opts = opts.with_profile(profile);
            }
            "--streaming" => streaming_mode = true,
            "-t" | "--threads" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| {
                    StreamError::InvalidArgument("missing --threads value".to_string())
                })?;
                opts.threads = v
                    .parse()
                    .map_err(|_| StreamError::InvalidArgument(format!("invalid threads: {v}")))?;
            }
            "--frame-size" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| {
                    StreamError::InvalidArgument("missing --frame-size value".to_string())
                })?;
                opts.frame_size_bytes = parse_size_arg(v)?;
            }
            "--keyframe-interval" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| {
                    StreamError::InvalidArgument("missing --keyframe-interval value".to_string())
                })?;
                opts.keyframe_interval = v.parse().map_err(|_| {
                    StreamError::InvalidArgument(format!("invalid keyframe-interval: {v}"))
                })?;
            }
            "--max-output" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| {
                    StreamError::InvalidArgument("missing --max-output value".to_string())
                })?;
                max_output = parse_size_arg(v)?;
            }
            other => {
                return Err(StreamError::InvalidArgument(format!("unknown option: {other}")));
            }
        }
        i += 1;
    }

    match cmd {
        "compress" => {
            let reader = open_input(&input_path)?;
            let mut writer = open_output(&output_path)?;
            if streaming_mode {
                let mut tr = TransparentReader::new(reader)?;
                let mut enc = StreamEncoder::new(opts)?;
                let mut buf = vec![0u8; 1024 * 1024];
                loop {
                    let n = tr.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    enc.push(&buf[..n])?;
                    let chunk = enc.pull();
                    if !chunk.is_empty() {
                        writer.write_all(&chunk)?;
                    }
                }
                let tail = enc.finish()?;
                if !tail.is_empty() {
                    writer.write_all(&tail)?;
                }
                writer.flush()?;
            } else {
                let _ = compress_stream(reader, writer, &opts)?;
            }
            Ok(())
        }
        "decompress" => {
            let mut reader = open_input(&input_path)?;
            let mut writer = open_output(&output_path)?;
            if streaming_mode {
                let mut dec = StreamDecoder::new(max_output);
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    let n = reader.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    dec.push(&buf[..n]);
                    let out = dec.pull()?;
                    if !out.is_empty() {
                        writer.write_all(&out)?;
                    }
                }
                let out = dec.pull()?;
                if !out.is_empty() {
                    writer.write_all(&out)?;
                }
                writer.flush()?;
            } else {
                let _ = decompress_stream(reader, writer, opts.threads, max_output)?;
            }
            Ok(())
        }
        "inspect" => {
            let json = if input_path == "-" {
                let mut reader = open_input(&input_path)?;
                let mut data = Vec::new();
                reader.read_to_end(&mut data)?;
                let (_, footer) = read_footer_from_archive(&data)?;
                serde_json::to_string_pretty(&footer)
            } else if input_path.starts_with("http://") || input_path.starts_with("https://") {
                let archive = IndexedArchive::open(HttpRangeSource::connect(&input_path)?)?;
                serde_json::to_string_pretty(archive.footer())
            } else {
                let archive = IndexedArchive::open(FileRangeSource::open(&input_path)?)?;
                serde_json::to_string_pretty(archive.footer())
            }
            .map_err(|e| StreamError::Format(e.to_string()))?;
            println!("{json}");
            Ok(())
        }
        "query" | "slice" => {
            let is_slice = cmd == "slice";
            if let Some(ref bp) = bed_path {
                let text = fs::read_to_string(bp)?;
                region_filters.extend(parse_bed_regions(&text)?);
            }
            let writer = open_output(&output_path)?;
            if input_path.starts_with("http://") || input_path.starts_with("https://") {
                let archive = IndexedArchive::open(HttpRangeSource::connect(&input_path)?)?;
                execute_query_or_slice(
                    archive,
                    is_slice,
                    accession_filter.as_deref(),
                    tag_filter.as_ref(),
                    &frame_filter,
                    &region_filters,
                    writer,
                )?;
            } else {
                let archive = IndexedArchive::open(FileRangeSource::open(&input_path)?)?;
                execute_query_or_slice(
                    archive,
                    is_slice,
                    accession_filter.as_deref(),
                    tag_filter.as_ref(),
                    &frame_filter,
                    &region_filters,
                    writer,
                )?;
            }
            Ok(())
        }
        "diff" => {
            if archive_a_path.is_empty() || archive_b_path.is_empty() {
                return Err(StreamError::InvalidArgument(
                    "diff requires -a <archive_a> and -b <archive_b>".to_string(),
                ));
            }
            let diff_opts = DiffOptions {
                strict_bytes,
                max_record_diffs: None,
            };
            let is_http_a =
                archive_a_path.starts_with("http://") || archive_a_path.starts_with("https://");
            let is_http_b =
                archive_b_path.starts_with("http://") || archive_b_path.starts_with("https://");
            let (summary, edits_summary) = match (is_http_a, is_http_b) {
                (false, false) => {
                    let aa = IndexedArchive::open(FileRangeSource::open(&archive_a_path)?)?;
                    let ab = IndexedArchive::open(FileRangeSource::open(&archive_b_path)?)?;
                    let s = diff_indexed_archives(&aa, &ab, &diff_opts)?;
                    extract_divergent_if_requested(
                        &aa,
                        &s.divergent_frame_indices_a,
                        extract_div_a.as_deref(),
                    )?;
                    extract_divergent_if_requested(
                        &ab,
                        &s.divergent_frame_indices_b,
                        extract_div_b.as_deref(),
                    )?;
                    write_paired_if_requested(&aa, &ab, strict_bytes, paired_prefix.as_deref())?;
                    let e = if emit_edits {
                        Some(summarize_divergent_edits(
                            &aa,
                            &ab,
                            &EditSummaryOptions {
                                strict_bytes,
                                ..Default::default()
                            },
                        )?)
                    } else {
                        None
                    };
                    (s, e)
                }
                (true, true) => {
                    let aa = IndexedArchive::open(HttpRangeSource::connect(&archive_a_path)?)?;
                    let ab = IndexedArchive::open(HttpRangeSource::connect(&archive_b_path)?)?;
                    let s = diff_indexed_archives(&aa, &ab, &diff_opts)?;
                    extract_divergent_if_requested(
                        &aa,
                        &s.divergent_frame_indices_a,
                        extract_div_a.as_deref(),
                    )?;
                    extract_divergent_if_requested(
                        &ab,
                        &s.divergent_frame_indices_b,
                        extract_div_b.as_deref(),
                    )?;
                    write_paired_if_requested(&aa, &ab, strict_bytes, paired_prefix.as_deref())?;
                    let e = if emit_edits {
                        Some(summarize_divergent_edits(
                            &aa,
                            &ab,
                            &EditSummaryOptions {
                                strict_bytes,
                                ..Default::default()
                            },
                        )?)
                    } else {
                        None
                    };
                    (s, e)
                }
                (true, false) => {
                    let aa = IndexedArchive::open(HttpRangeSource::connect(&archive_a_path)?)?;
                    let ab = IndexedArchive::open(FileRangeSource::open(&archive_b_path)?)?;
                    let s = diff_indexed_archives(&aa, &ab, &diff_opts)?;
                    extract_divergent_if_requested(
                        &aa,
                        &s.divergent_frame_indices_a,
                        extract_div_a.as_deref(),
                    )?;
                    extract_divergent_if_requested(
                        &ab,
                        &s.divergent_frame_indices_b,
                        extract_div_b.as_deref(),
                    )?;
                    write_paired_if_requested(&aa, &ab, strict_bytes, paired_prefix.as_deref())?;
                    let e = if emit_edits {
                        Some(summarize_divergent_edits(
                            &aa,
                            &ab,
                            &EditSummaryOptions {
                                strict_bytes,
                                ..Default::default()
                            },
                        )?)
                    } else {
                        None
                    };
                    (s, e)
                }
                (false, true) => {
                    let aa = IndexedArchive::open(FileRangeSource::open(&archive_a_path)?)?;
                    let ab = IndexedArchive::open(HttpRangeSource::connect(&archive_b_path)?)?;
                    let s = diff_indexed_archives(&aa, &ab, &diff_opts)?;
                    extract_divergent_if_requested(
                        &aa,
                        &s.divergent_frame_indices_a,
                        extract_div_a.as_deref(),
                    )?;
                    extract_divergent_if_requested(
                        &ab,
                        &s.divergent_frame_indices_b,
                        extract_div_b.as_deref(),
                    )?;
                    write_paired_if_requested(&aa, &ab, strict_bytes, paired_prefix.as_deref())?;
                    let e = if emit_edits {
                        Some(summarize_divergent_edits(
                            &aa,
                            &ab,
                            &EditSummaryOptions {
                                strict_bytes,
                                ..Default::default()
                            },
                        )?)
                    } else {
                        None
                    };
                    (s, e)
                }
            };
            if let Some(edits) = edits_summary {
                if json_output {
                    let combined = serde_json::json!({
                        "diff": summary,
                        "edits": edits,
                    });
                    let json = serde_json::to_string_pretty(&combined)
                        .map_err(|e| StreamError::Format(e.to_string()))?;
                    println!("{json}");
                } else {
                    println!(
                        "blocks={} subs={} ins={} del={} structural_skipped={}",
                        edits.blocks_analyzed,
                        edits.total_substitutions,
                        edits.total_insertions,
                        edits.total_deletions,
                        edits.structural_blocks_skipped
                    );
                }
            } else if json_output {
                let json = serde_json::to_string_pretty(&summary)
                    .map_err(|e| StreamError::Format(e.to_string()))?;
                println!("{json}");
            } else {
                println!(
                    "fingerprint={} records={}/{} matched={} identical={} changed={} only_a={} only_b={}",
                    summary.fingerprint_mode,
                    summary.total_records_a,
                    summary.total_records_b,
                    summary.matched_records,
                    summary.identical_records,
                    summary.changed_records,
                    summary.only_in_a_records,
                    summary.only_in_b_records
                );
                println!(
                    "frames={}/{} identical={} exact_byte_identical={} divergent={}/{} extra_founders={}/{}",
                    summary.total_frames_a,
                    summary.total_frames_b,
                    summary.identical_frames,
                    summary.exact_byte_identical_frames,
                    summary.divergent_frames_a,
                    summary.divergent_frames_b,
                    summary.founder_frames_needed_a,
                    summary.founder_frames_needed_b
                );
                println!(
                    "stage1_footer_io={}B ({:.4}%) / {}B ({:.4}%)",
                    summary.footer_io_bytes_a,
                    summary.stage1_read_pct_a,
                    summary.footer_io_bytes_b,
                    summary.stage1_read_pct_b
                );
                println!(
                    "stage2_total_io={}B ({:.2}% read, {:.2}% skipped) / {}B ({:.2}% read, {:.2}% skipped)",
                    summary.stage2_total_io_bytes_a,
                    summary.stage2_read_pct_a,
                    summary.bytes_skipped_pct_a,
                    summary.stage2_total_io_bytes_b,
                    summary.stage2_read_pct_b,
                    summary.bytes_skipped_pct_b
                );
                if let (Some(j), Some(ani)) = (summary.sketch_jaccard, summary.estimated_ani_pct) {
                    println!("sketch_jaccard={j:.4} estimated_ani={ani:.2}%");
                }
            }
            Ok(())
        }
        "diff-cohort" => {
            if cohort_paths.len() < 2 {
                return Err(StreamError::InvalidArgument(
                    "diff-cohort requires at least 2 archives via -i or --archives".to_string(),
                ));
            }
            let mut opened = Vec::with_capacity(cohort_paths.len());
            for p in &cohort_paths {
                let (footer, total_len, footer_io) =
                    if p.starts_with("http://") || p.starts_with("https://") {
                        let a = IndexedArchive::open(HttpRangeSource::connect(p)?)?;
                        let t = a.source().total_len()?;
                        let f_io = t.saturating_sub(a.trailer().footer_offset);
                        (a.footer().clone(), t, f_io)
                    } else {
                        let a = IndexedArchive::open(FileRangeSource::open(p)?)?;
                        let t = a.source().total_len()?;
                        let f_io = t.saturating_sub(a.trailer().footer_offset);
                        (a.footer().clone(), t, f_io)
                    };
                opened.push((p.clone(), footer, total_len, footer_io));
            }
            let refs: Vec<(&str, &v4proto::container::v1::V4FooterIndex, u64, u64)> = opened
                .iter()
                .map(|(p, f, t, fio)| (p.as_str(), f, *t, *fio))
                .collect();
            let summary = diff_cohort_footers(&refs, strict_bytes)?;
            if json_output {
                let json = serde_json::to_string_pretty(&summary)
                    .map_err(|e| StreamError::Format(e.to_string()))?;
                println!("{json}");
            } else {
                println!(
                    "mode={} archives={} unique_frames={} core={} accessory={} singleton={}",
                    summary.fingerprint_mode,
                    summary.archive_count,
                    summary.total_unique_frames,
                    summary.core_frames_all,
                    summary.accessory_frames,
                    summary.singleton_frames
                );
                for pm in &summary.pairwise {
                    println!(
                        "pair={} <-> {} shared={}/{} frame_jaccard={:.4} skip_a={:.2}% skip_b={:.2}%",
                        pm.label_a,
                        pm.label_b,
                        pm.shared_frames,
                        pm.union_frames,
                        pm.frame_jaccard,
                        pm.stage2_skip_pct_a,
                        pm.stage2_skip_pct_b
                    );
                }
            }
            Ok(())
        }
        "compress-paired" => {
            let r1 = fs::read(&r1_path)?;
            let r2 = fs::read(&r2_path)?;
            let writer = open_output(&output_path)?;
            let _ = compress_paired_fastq(&r1, &r2, writer, &opts)?;
            Ok(())
        }
        "decompress-paired" => {
            let archive = fs::read(&input_path)?;
            let (out1, out2) = decompress_paired_fastq(&archive)?;
            fs::write(&r1_path, &out1)?;
            fs::write(&r2_path, &out2)?;
            Ok(())
        }
        "--version" | "-V" => {
            println!("v4stream {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        other => Err(StreamError::InvalidArgument(format!(
            "unknown command: {other}"
        ))),
    }
}

fn execute_query_or_slice<S: ByteRangeSource, W: Write>(
    archive: IndexedArchive<S>,
    is_slice: bool,
    accession_filter: Option<&str>,
    tag_filter: Option<&(String, String)>,
    frame_filter: &[u32],
    region_filters: &[GenomicRegion],
    mut writer: W,
) -> Result<(), StreamError> {
    if !region_filters.is_empty() {
        if is_slice {
            let payload = archive.extract_regions(region_filters)?;
            writer.write_all(&payload)?;
        } else {
            let mut resolved = Vec::with_capacity(region_filters.len());
            for region in region_filters {
                resolved.push(archive.resolve_region(region)?);
            }
            let json = serde_json::to_string_pretty(&resolved)
                .map_err(|e| StreamError::Format(e.to_string()))?;
            writeln!(writer, "{json}")?;
        }
        writer.flush()?;
        return Ok(());
    }
    if !frame_filter.is_empty() {
        if is_slice {
            for payload in archive.extract_frames(frame_filter)? {
                writer.write_all(&payload)?;
            }
        } else {
            let matched: Vec<_> = frame_filter
                .iter()
                .filter_map(|&idx| {
                    archive
                        .footer()
                        .frames
                        .binary_search_by_key(&idx, |f| f.frame_index)
                        .ok()
                        .map(|pos| archive.footer().frames[pos].clone())
                })
                .collect();
            let json = serde_json::to_string_pretty(&matched)
                .map_err(|e| StreamError::Format(e.to_string()))?;
            writeln!(writer, "{json}")?;
        }
        writer.flush()?;
        return Ok(());
    }
    let hits = if let Some(acc) = accession_filter {
        archive.query_by_accession(acc)
    } else if let Some((k, v)) = tag_filter {
        archive.query_by_tag(k, v)
    } else {
        archive.footer().records.iter().collect()
    };
    if is_slice {
        let idxs: Vec<u32> = hits.iter().map(|r| r.record_index).collect();
        let payload = archive.extract_records(&idxs)?;
        writer.write_all(&payload)?;
    } else {
        let matched: Vec<_> = hits.into_iter().cloned().collect();
        let json = serde_json::to_string_pretty(&matched)
            .map_err(|e| StreamError::Format(e.to_string()))?;
        writeln!(writer, "{json}")?;
    }
    writer.flush()?;
    Ok(())
}

fn extract_divergent_if_requested<S: ByteRangeSource>(
    archive: &IndexedArchive<S>,
    frame_indices: &[u32],
    out_path: Option<&str>,
) -> Result<(), StreamError> {
    let Some(path) = out_path else {
        return Ok(());
    };
    let mut writer = open_output(path)?;
    for payload in archive.extract_frames(frame_indices)? {
        writer.write_all(&payload)?;
    }
    writer.flush()?;
    Ok(())
}

fn write_paired_if_requested<SA: ByteRangeSource, SB: ByteRangeSource>(
    archive_a: &IndexedArchive<SA>,
    archive_b: &IndexedArchive<SB>,
    strict_bytes: bool,
    prefix: Option<&str>,
) -> Result<(), StreamError> {
    let Some(pfx) = prefix else {
        return Ok(());
    };
    let mut wa = open_output(&format!("{pfx}.a.fa"))?;
    let mut wb = open_output(&format!("{pfx}.b.fa"))?;
    let _ = write_paired_divergent_fasta(archive_a, archive_b, strict_bytes, &mut wa, &mut wb)?;
    Ok(())
}

fn main() -> ExitCode {
    match run_cli() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("v4stream error: {err}");
            ExitCode::FAILURE
        }
    }
}
