//! 変換先の SSE を読み、Anthropic の SSE へ流す。
use axum::{
    body::Body,
    http::{StatusCode, header},
    response::Response,
};
use bytes::Bytes;
use futures_util::StreamExt;
use kotoyose_runtime::anthropic_bridge::stream::{SseEvent, StreamTranslator};
use serde_json::Value;
use std::{convert::Infallible, time::Duration};
use tokio::time::Instant;

/// ping の間隔と、チャンクが来ないまま待つ上限。
const PING_EVERY: Duration = Duration::from_secs(15);
pub(super) const STALL_LIMIT: Duration = Duration::from_secs(300);
/// 1 行の最大長。
const LINE_LIMIT: usize = 4 * 1024 * 1024;

/// 読み取った 1 行の意味。
enum Data {
    Done,
    Json(Value),
    Bad,
}

/// 溜めた中の完結した行から、次の `data:` を取り出す。他の行は捨てる。
fn next_data(buffer: &mut Vec<u8>) -> Option<Data> {
    while let Some(pos) = buffer.iter().position(|b| *b == b'\n') {
        let line: Vec<u8> = buffer.drain(..=pos).collect();
        let Ok(line) = std::str::from_utf8(&line) else {
            return Some(Data::Bad);
        };
        let Some(data) = line.trim_end_matches(['\r', '\n']).strip_prefix("data:") else {
            continue;
        };
        let data = data.trim_start();
        if data == "[DONE]" {
            return Some(Data::Done);
        }
        return Some(serde_json::from_str(data).map_or(Data::Bad, Data::Json));
    }
    None
}

fn bytes(events: Vec<SseEvent>) -> Bytes {
    Bytes::from(
        events
            .iter()
            .flat_map(SseEvent::to_bytes)
            .collect::<Vec<u8>>(),
    )
}

enum Step {
    Ping,
    Stalled,
    Chunk(Option<Result<Bytes, reqwest::Error>>),
}

/// 200 の SSE として返す。応答の頭を送った後の失敗は `error` イベントで伝える。
pub(super) fn sse_response(
    upstream: reqwest::Response,
    mut translator: StreamTranslator,
) -> Response {
    let body = async_stream::stream! {
        yield Ok::<_, Infallible>(bytes(translator.start()));
        let mut chunks = upstream.bytes_stream();
        let mut buffer: Vec<u8> = Vec::new();
        let mut ping = tokio::time::interval_at(Instant::now() + PING_EVERY, PING_EVERY);
        let stall = tokio::time::sleep(STALL_LIMIT);
        tokio::pin!(stall);
        loop {
            let step = tokio::select! {
                _ = ping.tick() => Step::Ping,
                () = &mut stall => Step::Stalled,
                chunk = chunks.next() => Step::Chunk(chunk),
            };
            let chunk = match step {
                Step::Ping => {
                    yield Ok(bytes(vec![StreamTranslator::ping()]));
                    continue;
                }
                Step::Stalled => {
                    yield Ok(bytes(translator.fail("api_error", "upstream stalled")));
                    return;
                }
                Step::Chunk(chunk) => chunk,
            };
            stall.as_mut().reset(Instant::now() + STALL_LIMIT);
            match chunk {
                None => {
                    yield Ok(bytes(translator.end()));
                    return;
                }
                Some(Err(_)) => {
                    yield Ok(bytes(translator.fail("api_error", "upstream connection lost")));
                    return;
                }
                Some(Ok(more)) => buffer.extend_from_slice(&more),
            }
            while let Some(data) = next_data(&mut buffer) {
                match data {
                    Data::Done => {
                        yield Ok(bytes(translator.end()));
                        return;
                    }
                    Data::Json(chunk) => yield Ok(bytes(translator.push(&chunk))),
                    Data::Bad => {
                        yield Ok(bytes(translator.fail("api_error", "invalid upstream stream")));
                        return;
                    }
                }
            }
            // 完結した行を処理した後の残りが、1 行として大きすぎないか。
            if buffer.len() > LINE_LIMIT {
                yield Ok(bytes(translator.fail("api_error", "upstream line too large")));
                return;
            }
        }
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .header("x-accel-buffering", "no")
        .body(Body::from_stream(body))
        .expect("sse response")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_data_lines_and_skips_others() {
        let mut buffer =
            b": keep\r\nevent: x\ndata: {\"a\":1}\n\ndata: [DONE]\ndata: {\"b\"".to_vec();
        assert!(matches!(next_data(&mut buffer), Some(Data::Json(v)) if v["a"] == 1));
        assert!(matches!(next_data(&mut buffer), Some(Data::Done)));
        // 行が完結するまでは待つ。
        assert!(next_data(&mut buffer).is_none());
        buffer.extend_from_slice(b":2}\n");
        assert!(matches!(next_data(&mut buffer), Some(Data::Json(v)) if v["b"] == 2));
        let mut bad = b"data: not-json\n".to_vec();
        assert!(matches!(next_data(&mut bad), Some(Data::Bad)));
    }
}
