//! Programmable local OpenAI-Completions SSE mock LLM server (`127.0.0.1:0`).
//!
//! Speaks the exact wire format consumed by `pi-ai`'s `openai_completions` driver (including
//! DeepSeek `reasoning_content`, streamed text deltas, chunked `tool_calls`, cache-read `usage`,
//! deterministic mid-stream pause gates for abort/queue testing, and HTTP fault injection).

use std::collections::{BTreeMap, VecDeque};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use futures_util::stream;
use http::{Method, Request, Response, StatusCode};
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MockToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
    /// Optional byte chunk size to stream `arguments` across multiple SSE frames.
    pub argument_chunk_size: Option<usize>,
}

impl MockToolCall {
    pub fn new(id: impl Into<String>, name: impl Into<String>, arguments: Value) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            arguments,
            argument_chunk_size: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MockUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cached_tokens: u64,
}

impl Default for MockUsage {
    fn default() -> Self {
        Self {
            prompt_tokens: 240,
            completion_tokens: 48,
            cached_tokens: 120,
        }
    }
}

#[derive(Clone)]
pub struct MockStreamSpec {
    pub response_id: String,
    pub model: String,
    pub reasoning_chunks: Vec<String>,
    pub content_chunks: Vec<String>,
    pub tool_calls: Vec<MockToolCall>,
    pub finish_reason: String,
    pub usage: MockUsage,
    pub chunk_delay: Duration,
    /// When set, the stream pauses right after emitting reasoning/content deltas until notified.
    /// Useful for deterministic mid-stream abort, steering, and queue tests without sleep races.
    pub hold_before_finish: Option<Arc<Notify>>,
    /// Notified right before waiting on `hold_before_finish` so the test knows the stream is live.
    pub entered_hold: Option<Arc<Notify>>,
}

impl Default for MockStreamSpec {
    fn default() -> Self {
        Self {
            response_id: "chatcmpl-e2e-1".to_owned(),
            model: "deepseek-flash".to_owned(),
            reasoning_chunks: Vec::new(),
            content_chunks: Vec::new(),
            tool_calls: Vec::new(),
            finish_reason: "stop".to_owned(),
            usage: MockUsage::default(),
            chunk_delay: Duration::ZERO,
            hold_before_finish: None,
            entered_hold: None,
        }
    }
}

#[derive(Clone)]
pub enum MockTurn {
    Stream(MockStreamSpec),
    HttpError {
        status: u16,
        code: String,
        message: String,
    },
    DropMidStream {
        reasoning_chunks: Vec<String>,
        content_chunks: Vec<String>,
    },
}

impl MockTurn {
    pub fn text(content: impl Into<String>) -> Self {
        Self::Stream(MockStreamSpec {
            content_chunks: vec![content.into()],
            ..Default::default()
        })
    }

    pub fn reasoned_text(reasoning: Vec<&str>, content: Vec<&str>) -> Self {
        Self::Stream(MockStreamSpec {
            reasoning_chunks: reasoning.into_iter().map(str::to_owned).collect(),
            content_chunks: content.into_iter().map(str::to_owned).collect(),
            ..Default::default()
        })
    }

    pub fn tool_calls(reasoning: Option<&str>, calls: Vec<MockToolCall>) -> Self {
        Self::Stream(MockStreamSpec {
            reasoning_chunks: reasoning.into_iter().map(str::to_owned).collect(),
            tool_calls: calls,
            finish_reason: "tool_calls".to_owned(),
            ..Default::default()
        })
    }

    pub fn http_error(status: u16, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::HttpError {
            status,
            code: code.into(),
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordedLlmRequest {
    pub method: String,
    pub path: String,
    pub headers: BTreeMap<String, String>,
    pub model: Option<String>,
    pub message_count: usize,
    pub tool_names: Vec<String>,
    pub body: Value,
}

#[derive(Default)]
struct MockLlmState {
    turns: VecDeque<MockTurn>,
    requests: Vec<RecordedLlmRequest>,
    emitted_sse_frames: VecDeque<String>,
    model_list_requests: usize,
    repeat_last: bool,
    last_turn: Option<MockTurn>,
}

impl MockLlmState {
    fn record_sse_frame(&mut self, frame: &str) {
        const MAX_SSE_FRAMES: usize = 64;
        if self.emitted_sse_frames.len() >= MAX_SSE_FRAMES {
            self.emitted_sse_frames.pop_front();
        }
        self.emitted_sse_frames.push_back(frame.to_owned());
    }
}

pub struct MockLlmServer {
    addr: SocketAddr,
    state: Arc<Mutex<MockLlmState>>,
    stop: CancellationToken,
    listener_task: Option<JoinHandle<()>>,
}

impl MockLlmServer {
    pub async fn start() -> Result<Self, String> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|e| format!("无法启动本地模拟 LLM 服务: {e}"))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("无法读取模拟 LLM 监听地址: {e}"))?;
        let state = Arc::new(Mutex::new(MockLlmState::default()));
        let stop = CancellationToken::new();

        let state_bg = Arc::clone(&state);
        let stop_bg = stop.clone();
        let listener_task = tokio::spawn(async move {
            loop {
                let accepted = tokio::select! {
                    biased;
                    _ = stop_bg.cancelled() => break,
                    res = listener.accept() => res,
                };
                let Ok((stream, _peer)) = accepted else {
                    continue;
                };
                let _ = stream.set_nodelay(true);
                let io = TokioIo::new(stream);
                let conn_state = Arc::clone(&state_bg);
                let conn_stop = stop_bg.clone();
                let svc_stop = conn_stop.clone();
                tokio::spawn(async move {
                    let svc = service_fn(move |req| {
                        handle_request(Arc::clone(&conn_state), req, svc_stop.clone())
                    });
                    let serve = http1::Builder::new().serve_connection(io, svc);
                    tokio::select! {
                        biased;
                        _ = conn_stop.cancelled() => {}
                        _ = serve => {}
                    }
                });
            }
        });

        Ok(Self {
            addr,
            state,
            stop,
            listener_task: Some(listener_task),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.addr.port())
    }

    pub fn enqueue(&self, turn: MockTurn) {
        self.state
            .lock()
            .expect("mock_llm state")
            .turns
            .push_back(turn);
    }

    pub fn enqueue_many(&self, turns: impl IntoIterator<Item = MockTurn>) {
        self.state
            .lock()
            .expect("mock_llm state")
            .turns
            .extend(turns);
    }

    pub fn set_repeat_last(&self, repeat: bool) {
        self.state.lock().expect("mock_llm state").repeat_last = repeat;
    }

    pub fn recorded_requests(&self) -> Vec<RecordedLlmRequest> {
        self.state.lock().expect("mock_llm state").requests.clone()
    }

    pub fn model_list_request_count(&self) -> usize {
        self.state
            .lock()
            .expect("mock_llm state")
            .model_list_requests
    }

    pub fn request_count(&self) -> usize {
        self.state.lock().expect("mock_llm state").requests.len()
    }

    pub fn recent_sse_frames(&self, limit: usize) -> Vec<String> {
        let guard = self.state.lock().expect("mock_llm state");
        let len = guard.emitted_sse_frames.len();
        let skip = len.saturating_sub(limit);
        guard
            .emitted_sse_frames
            .iter()
            .skip(skip)
            .cloned()
            .collect()
    }

    pub async fn shutdown(mut self) {
        self.stop.cancel();
        if let Some(handle) = self.listener_task.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
        }
    }
}

impl Drop for MockLlmServer {
    fn drop(&mut self) {
        // Non-blocking teardown only (`arch-boundaries` forbids `block_on` in `Drop`).
        self.stop.cancel();
    }
}

fn json_body(status: StatusCode, payload: &Value) -> Response<BoxBody<Bytes, Infallible>> {
    let bytes = serde_json::to_vec(payload).unwrap_or_else(|_| b"{}".to_vec());
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(bytes)).boxed())
        .expect("json response")
}

async fn handle_request(
    state: Arc<Mutex<MockLlmState>>,
    req: Request<Incoming>,
    stop: CancellationToken,
) -> Result<Response<BoxBody<Bytes, Infallible>>, Infallible> {
    let method = req.method().clone();
    let path = req.uri().path().to_owned();

    if method == Method::GET && (path == "/models" || path == "/v1/models") {
        state.lock().expect("mock_llm state").model_list_requests += 1;
        return Ok(json_body(
            StatusCode::OK,
            &json!({
                "object": "list",
                "data": [
                    { "id": "deepseek-flash", "object": "model", "owned_by": "deepseek" },
                    { "id": "deepseek-v4-pro", "object": "model", "owned_by": "deepseek" }
                ]
            }),
        ));
    }

    let mut headers = BTreeMap::new();
    for (k, v) in req.headers() {
        let key = k.as_str().to_ascii_lowercase();
        let val = if key == "authorization" || key.contains("api-key") {
            "[REDACTED]".to_owned()
        } else {
            v.to_str().unwrap_or("<non-utf8>").to_owned()
        };
        headers.insert(key, val);
    }

    let raw_bytes = req
        .into_body()
        .collect()
        .await
        .map(|c| c.to_bytes())
        .unwrap_or_default();
    let body: Value = serde_json::from_slice(&raw_bytes).unwrap_or(Value::Null);

    if method != Method::POST || !(path == "/chat/completions" || path == "/v1/chat/completions") {
        return Ok(json_body(
            StatusCode::NOT_FOUND,
            &json!({ "error": { "message": format!("Unknown mock LLM path: {method} {path}") } }),
        ));
    }

    let model = body.get("model").and_then(Value::as_str).map(str::to_owned);
    let message_count = body
        .get("messages")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let tool_names = body
        .get("tools")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.pointer("/function/name").and_then(Value::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let next_turn = {
        let mut guard = state.lock().expect("mock_llm state");
        guard.requests.push(RecordedLlmRequest {
            method: method.to_string(),
            path,
            headers,
            model,
            message_count,
            tool_names,
            body,
        });
        if let Some(turn) = guard.turns.pop_front() {
            guard.last_turn = Some(turn.clone());
            Some(turn)
        } else if guard.repeat_last {
            guard.last_turn.clone()
        } else {
            None
        }
    };

    let Some(turn) = next_turn else {
        return Ok(json_body(
            StatusCode::INTERNAL_SERVER_ERROR,
            &json!({
                "error": {
                    "type": "mock_queue_exhausted",
                    "code": "mock_queue_exhausted",
                    "message": "MockLlmServer 预设回复队列已耗尽，收到预期外模型请求。"
                }
            }),
        ));
    };

    match turn {
        MockTurn::HttpError {
            status,
            code,
            message,
        } => {
            let status_code =
                StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            Ok(json_body(
                status_code,
                &json!({
                    "error": {
                        "type": code,
                        "code": code,
                        "message": message
                    }
                }),
            ))
        }
        MockTurn::Stream(spec) => Ok(spawn_sse_response(spec, state, stop, false)),
        MockTurn::DropMidStream {
            reasoning_chunks,
            content_chunks,
        } => {
            let spec = MockStreamSpec {
                reasoning_chunks,
                content_chunks,
                ..Default::default()
            };
            Ok(spawn_sse_response(spec, state, stop, true))
        }
    }
}

fn format_sse_data(payload: &Value) -> String {
    format!(
        "data: {}\n\n",
        serde_json::to_string(payload).unwrap_or_default()
    )
}

fn spawn_sse_response(
    spec: MockStreamSpec,
    state: Arc<Mutex<MockLlmState>>,
    stop: CancellationToken,
    drop_before_finish: bool,
) -> Response<BoxBody<Bytes, Infallible>> {
    let (tx, rx) = mpsc::channel::<String>(32);

    tokio::spawn(async move {
        let send_frame =
            |tx: &mpsc::Sender<String>, frame: String, state: &Arc<Mutex<MockLlmState>>| {
                let state = Arc::clone(state);
                let tx = tx.clone();
                async move {
                    state
                        .lock()
                        .expect("mock_llm state")
                        .record_sse_frame(&frame);
                    tx.send(frame).await.is_ok()
                }
            };

        for chunk in &spec.reasoning_chunks {
            if !spec.chunk_delay.is_zero() {
                tokio::select! {
                    _ = stop.cancelled() => return,
                    _ = tokio::time::sleep(spec.chunk_delay) => {}
                }
            }
            let payload = json!({
                "id": spec.response_id,
                "object": "chat.completion.chunk",
                "model": spec.model,
                "choices": [{
                    "index": 0,
                    "delta": { "role": "assistant", "reasoning_content": chunk },
                    "finish_reason": Value::Null
                }]
            });
            if !send_frame(&tx, format_sse_data(&payload), &state).await {
                return;
            }
        }

        for chunk in &spec.content_chunks {
            if !spec.chunk_delay.is_zero() {
                tokio::select! {
                    _ = stop.cancelled() => return,
                    _ = tokio::time::sleep(spec.chunk_delay) => {}
                }
            }
            let payload = json!({
                "id": spec.response_id,
                "object": "chat.completion.chunk",
                "model": spec.model,
                "choices": [{
                    "index": 0,
                    "delta": { "content": chunk },
                    "finish_reason": Value::Null
                }]
            });
            if !send_frame(&tx, format_sse_data(&payload), &state).await {
                return;
            }
        }

        for (idx, tc) in spec.tool_calls.iter().enumerate() {
            let raw_args = serde_json::to_string(&tc.arguments).unwrap_or_else(|_| "{}".to_owned());
            let chunks: Vec<String> = match tc.argument_chunk_size.filter(|&n| n > 0) {
                Some(size) => {
                    let mut parts = Vec::new();
                    let mut buf = String::new();
                    for ch in raw_args.chars() {
                        buf.push(ch);
                        if buf.len() >= size {
                            parts.push(std::mem::take(&mut buf));
                        }
                    }
                    if !buf.is_empty() {
                        parts.push(buf);
                    }
                    if parts.is_empty() {
                        vec!["{}".to_owned()]
                    } else {
                        parts
                    }
                }
                None => vec![raw_args],
            };

            for (part_i, arg_piece) in chunks.into_iter().enumerate() {
                if !spec.chunk_delay.is_zero() {
                    tokio::select! {
                        _ = stop.cancelled() => return,
                        _ = tokio::time::sleep(spec.chunk_delay) => {}
                    }
                }
                let tc_delta = if part_i == 0 {
                    json!({
                        "index": idx,
                        "id": tc.id,
                        "type": "function",
                        "function": { "name": tc.name, "arguments": arg_piece }
                    })
                } else {
                    json!({
                        "index": idx,
                        "function": { "arguments": arg_piece }
                    })
                };
                let payload = json!({
                    "id": spec.response_id,
                    "object": "chat.completion.chunk",
                    "model": spec.model,
                    "choices": [{
                        "index": 0,
                        "delta": { "tool_calls": [tc_delta] },
                        "finish_reason": Value::Null
                    }]
                });
                if !send_frame(&tx, format_sse_data(&payload), &state).await {
                    return;
                }
            }
        }

        if drop_before_finish {
            return;
        }

        if let Some(entered) = &spec.entered_hold {
            entered.notify_one();
        }
        if let Some(gate) = &spec.hold_before_finish {
            tokio::select! {
                _ = stop.cancelled() => return,
                _ = gate.notified() => {}
            }
        }

        let finish_payload = json!({
            "id": spec.response_id,
            "object": "chat.completion.chunk",
            "model": spec.model,
            "choices": [{
                "index": 0,
                "delta": {},
                "finish_reason": spec.finish_reason
            }],
            "usage": {
                "prompt_tokens": spec.usage.prompt_tokens,
                "completion_tokens": spec.usage.completion_tokens,
                "total_tokens": spec.usage.prompt_tokens + spec.usage.completion_tokens,
                "prompt_tokens_details": {
                    "cached_tokens": spec.usage.cached_tokens
                }
            }
        });
        if !send_frame(&tx, format_sse_data(&finish_payload), &state).await {
            return;
        }
        let _ = send_frame(&tx, "data: [DONE]\n\n".to_owned(), &state).await;
    });

    let body_stream = stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|frame| (Ok::<_, Infallible>(Frame::data(Bytes::from(frame))), rx))
    });
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream; charset=utf-8")
        .header("cache-control", "no-cache")
        .body(StreamBody::new(body_stream).boxed())
        .expect("sse response")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mock_llm_streams_reasoning_text_and_records_redacted_requests() {
        let server = MockLlmServer::start().await.expect("start mock llm");
        server.enqueue(MockTurn::reasoned_text(
            vec!["先检查磁盘容量"],
            vec!["C 盘剩余空间充足。"],
        ));

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let resp = client
            .post(format!("{}/chat/completions", server.base_url()))
            .bearer_auth("sk-secret-value")
            .json(&json!({
                "model": "deepseek-flash",
                "stream": true,
                "messages": [{ "role": "user", "content": "检查磁盘" }]
            }))
            .send()
            .await
            .expect("send request");
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        let text = resp.text().await.expect("read body");
        assert!(text.contains("reasoning_content"));
        assert!(text.contains("先检查磁盘容量"));
        assert!(text.contains("C 盘剩余空间充足。"));
        assert!(text.contains("data: [DONE]"));

        let reqs = server.recorded_requests();
        assert_eq!(reqs.len(), 1);
        assert_eq!(
            reqs[0].headers.get("authorization").map(String::as_str),
            Some("[REDACTED]")
        );
        assert_eq!(reqs[0].model.as_deref(), Some("deepseek-flash"));
        server.shutdown().await;
    }
}
