//! Causal chunking of Loro updates so no WebSocket frame exceeds the relay's frame limit.

use crate::SyncError;
use loro::{ExportMode, IdSpan, LoroDoc, VersionVector, ID};

/// Maximum WebSocket frame size accepted by `cboard-relay` (8 MiB).
pub const MAX_WS_FRAME_BYTES: usize = 8 * 1024 * 1024;

/// Maximum binary payload for a `TAG_UPDATE` frame (1-byte tag prefix + payload <= 8 MiB).
pub const MAX_UPDATE_PAYLOAD_BYTES: usize = MAX_WS_FRAME_BYTES - 1;

/// Exports all operations in `doc` missing from `from_vv` as causally ordered Loro update chunks,
/// each at most `max_payload_bytes` bytes. Returns `SyncError::PayloadTooLarge` if an indivisible
/// operation exceeds `max_payload_bytes`.
pub fn export_chunked_updates(
    doc: &LoroDoc,
    from_vv: &VersionVector,
    max_payload_bytes: usize,
) -> Result<Vec<Vec<u8>>, SyncError> {
    if max_payload_bytes == 0 {
        return Err(SyncError::PayloadTooLarge(
            "maximum update payload size must be greater than zero".into(),
        ));
    }
    let doc_vv = doc.oplog_vv();
    if from_vv.includes_vv(&doc_vv) {
        return Ok(Vec::new());
    }
    let full = doc
        .export(ExportMode::updates(from_vv))
        .map_err(|e| SyncError::Loro(format!("{e:?}")))?;
    if full.is_empty() {
        return Ok(Vec::new());
    }
    if full.len() <= max_payload_bytes {
        return Ok(vec![full]);
    }

    // Collect every missing change span and sort by Lamport timestamp so every prefix is causally
    // closed relative to `from_vv`.
    let mut ordered: Vec<(u32, IdSpan)> = Vec::new();
    for (&peer, &end_ctr) in doc_vv.iter() {
        let mut ctr = from_vv.get(&peer).copied().unwrap_or(0);
        while ctr < end_ctr {
            if let Some(meta) = doc.get_change(ID::new(peer, ctr)) {
                let change_start = meta.id.counter;
                let change_end = change_start.saturating_add(meta.len as i32);
                let span_end = change_end.min(end_ctr);
                if span_end <= ctr {
                    let next = ctr.saturating_add(1).min(end_ctr);
                    ordered.push((meta.lamport, IdSpan::new(peer, ctr, next)));
                    ctr = next;
                } else {
                    let offset = (ctr - change_start).max(0) as u32;
                    let span_lamport = meta.lamport.saturating_add(offset);
                    ordered.push((span_lamport, IdSpan::new(peer, ctr, span_end)));
                    ctr = span_end;
                }
            } else {
                ordered.push((u32::MAX, IdSpan::new(peer, ctr, end_ctr)));
                break;
            }
        }
    }
    ordered.sort_by_key(|(lamport, span)| (*lamport, span.peer, span.counter.start));
    let spans: Vec<IdSpan> = ordered.into_iter().map(|(_, s)| s).collect();

    let mut out = Vec::new();
    emit_spans(doc, &spans, max_payload_bytes, &mut out)?;
    Ok(out)
}

fn emit_spans(
    doc: &LoroDoc,
    spans: &[IdSpan],
    max_payload_bytes: usize,
    out: &mut Vec<Vec<u8>>,
) -> Result<(), SyncError> {
    if spans.is_empty() {
        return Ok(());
    }
    let bytes = doc
        .export(ExportMode::updates_in_range(spans))
        .map_err(|e| SyncError::Loro(format!("{e:?}")))?;
    if bytes.len() <= max_payload_bytes {
        if !bytes.is_empty() {
            out.push(bytes);
        }
        return Ok(());
    }
    if spans.len() > 1 {
        let mid = spans.len() / 2;
        emit_spans(doc, &spans[..mid], max_payload_bytes, out)?;
        emit_spans(doc, &spans[mid..], max_payload_bytes, out)?;
        return Ok(());
    }
    let span = spans[0];
    let len = span.counter.end - span.counter.start;
    if len <= 1 {
        return Err(SyncError::PayloadTooLarge(format!(
            "indivisible update of {} bytes exceeds frame payload limit of {} bytes",
            bytes.len(),
            max_payload_bytes
        )));
    }
    let mid = span.counter.start + len / 2;
    emit_spans(
        doc,
        &[IdSpan::new(span.peer, span.counter.start, mid)],
        max_payload_bytes,
        out,
    )?;
    emit_spans(
        doc,
        &[IdSpan::new(span.peer, mid, span.counter.end)],
        max_payload_bytes,
        out,
    )?;
    Ok(())
}
