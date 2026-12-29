//! Media streaming: Range/seek over a path file or SAF fd, inline
//! disposition, correct MIME, `perf.transfer_buffer_kib` chunks. Media streams do not take
//! transfer-manager slots (they are playback, not transfers), so a
//! download and a stream can run simultaneously; they do count as
//! media-service connections via the gate middleware.

use crate::api::{err, err_internal};
use crate::files::parse_range;
use axum::{
    body::Body,
    http::{header, HeaderMap, StatusCode},
    response::Response,
};
use tokio::io::AsyncSeekExt;
use tokio_util::io::ReaderStream;

pub async fn stream_media(
    mut file: tokio::fs::File,
    len: u64,
    name: &str,
    mime: &str,
    headers: &HeaderMap,
    buffer_bytes: usize,
) -> Response {
    let range_header = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let (start, end, partial) = match range_header {
        Some(h) if h.starts_with("bytes=") && !h.contains(',') => match parse_range(h, len) {
            Some((s, e)) => (s, e, true),
            None => {
                return Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(header::CONTENT_RANGE, format!("bytes */{len}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::json!({"error":{"code":"range_not_satisfiable","message":"range not satisfiable"}})
                            .to_string(),
                    ))
                    .unwrap_or_else(|_| err_internal("body error"));
            }
        },
        _ => (0, len.saturating_sub(1), false),
    };
    if start > 0 && file.seek(std::io::SeekFrom::Start(start)).await.is_err() {
        return err(
            StatusCode::RANGE_NOT_SATISFIABLE,
            "range_not_satisfiable",
            "media is not seekable for this range",
        );
    }
    let take = if len == 0 { 0 } else { end - start + 1 };
    let safe_name: String =
        name.chars().filter(|c| *c != '"' && !c.is_control()).collect();
    let mut builder = Response::builder()
        .status(if partial { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK })
        .header(header::CONTENT_TYPE, mime.to_string())
        .header(header::CONTENT_LENGTH, take)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "private, no-cache")
        .header(
            header::CONTENT_DISPOSITION,
            format!("inline; filename=\"{safe_name}\""),
        );
    if partial {
        builder = builder.header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{len}"));
    }
    let reader =
        ReaderStream::with_capacity(tokio::io::AsyncReadExt::take(file, take), buffer_bytes);
    builder.body(Body::from_stream(reader)).unwrap_or_else(|_| err_internal("body error"))
}
