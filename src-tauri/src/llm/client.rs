//! Pure helpers for the OpenAI-compatible llama-server API: prompts, normalization, query cache,
//! and the streaming (SSE) chat accumulator.

use super::{ChatDelta, ChatResponse, ToolCall};
use serde_json::Value;

/// Max chars sent per embedding input (~1500-2000 tokens).
pub const EMBED_MAX_CHARS: usize = 6000;

pub fn truncate_chars(s: &str, max: usize) -> &str {
    match s.char_indices().nth(max) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

pub fn doc_prompt(title: Option<&str>, text: &str, max_chars: usize) -> String {
    let t = title.map(str::trim).filter(|t| !t.is_empty()).unwrap_or("none");
    format!("title: {t} | text: {}", truncate_chars(text, max_chars))
}

pub fn query_prompt(q: &str) -> String {
    format!("task: search result | query: {}", truncate_chars(q, EMBED_MAX_CHARS))
}

/// `/v1/embeddings` body for pictures: one OpenAI content array per input, each holding one
/// `image_url` part with a JPEG `data:` URL.
pub fn image_embeddings_body(jpegs: &[Vec<u8>]) -> Value {
    let input: Vec<Value> = jpegs
        .iter()
        .map(|j| {
            serde_json::json!({"content": [{"type": "image_url", "image_url": {"url": crate::imaging::data_url(j)}}]})
        })
        .collect();
    serde_json::json!({ "input": input, "encoding_format": "float" })
}

/// Guard against a server that ignores the picture (e.g. no projector loaded, or the legacy
/// `image_data` path): different pictures in one request that all come back with the same vector.
pub fn check_distinct_images(jpegs: &[Vec<u8>], vecs: &[Vec<f32>]) -> anyhow::Result<()> {
    let n = vecs.len().min(jpegs.len());
    let differ = (1..n).any(|i| jpegs[i] != jpegs[0]);
    if differ && (1..n).all(|i| vecs[i] == vecs[0]) {
        anyhow::bail!("The search engine returned the same vector for different pictures; it does not read pictures.");
    }
    Ok(())
}

pub fn l2_normalize(v: &mut [f32]) {
    let n: f64 = v.iter().map(|x| (*x as f64) * (*x as f64)).sum::<f64>().sqrt();
    if n > 0.0 {
        let inv = (1.0 / n) as f32;
        v.iter_mut().for_each(|x| *x *= inv);
    }
}

/// Parse `/v1/embeddings` response into vectors ordered by `index`.
pub fn parse_embeddings(body: &Value, expected: usize) -> anyhow::Result<Vec<Vec<f32>>> {
    let data = body
        .get("data")
        .and_then(|d| d.as_array())
        .ok_or_else(|| anyhow::anyhow!("unexpected embeddings response"))?;
    let mut out: Vec<Option<Vec<f32>>> = vec![None; expected];
    for (pos, item) in data.iter().enumerate() {
        let idx = item.get("index").and_then(|i| i.as_u64()).map(|i| i as usize).unwrap_or(pos);
        let emb = item
            .get("embedding")
            .and_then(|e| e.as_array())
            .ok_or_else(|| anyhow::anyhow!("embedding missing"))?;
        // Some servers return [[...]] per token pool; take the first row in that case.
        let row = match emb.first() {
            Some(Value::Array(inner)) => inner.clone(),
            _ => emb.clone(),
        };
        let mut v: Vec<f32> = row.iter().map(|x| x.as_f64().unwrap_or(0.0) as f32).collect();
        l2_normalize(&mut v);
        if idx < expected {
            out[idx] = Some(v);
        }
    }
    out.into_iter()
        .enumerate()
        .map(|(i, v)| v.ok_or_else(|| anyhow::anyhow!("embedding {i} missing in response")))
        .collect()
}

/// Tiny LRU (most recent at the end).
pub struct LruCache<V> {
    cap: usize,
    items: Vec<(String, V)>,
}

impl<V: Clone> LruCache<V> {
    pub fn new(cap: usize) -> Self {
        Self { cap, items: Vec::new() }
    }
    pub fn get(&mut self, k: &str) -> Option<V> {
        let pos = self.items.iter().position(|(key, _)| key == k)?;
        let item = self.items.remove(pos);
        let v = item.1.clone();
        self.items.push(item);
        Some(v)
    }
    pub fn put(&mut self, k: String, v: V) {
        self.items.retain(|(key, _)| *key != k);
        if self.items.len() >= self.cap {
            self.items.remove(0);
        }
        self.items.push((k, v));
    }
    pub fn clear(&mut self) {
        self.items.clear();
    }
    pub fn len(&self) -> usize {
        self.items.len()
    }
}

/// A tool call that a small model wrote as plain text instead of a structured `tool_calls`
/// entry (Gemma does this now and then). Only recognized when the whole content (trimmed) is
/// exactly one call in one of these shapes:
/// - `{"name":"search_files","arguments":{...}}` (`parameters` is accepted for `arguments`)
/// - the same inside a ```json / ``` fence
/// - the same inside `<tool_call>…</tool_call>`
///
/// Returns the name and the arguments object. Anything else (text around it, several calls,
/// extra keys) returns None so ordinary answers are never swallowed. The caller still checks
/// the name and the arguments against the offered tools.
pub fn text_tool_call(content: &str) -> Option<(String, serde_json::Map<String, Value>)> {
    let mut s = content.trim();
    if let Some(inner) = s.strip_prefix("<tool_call>").and_then(|r| r.strip_suffix("</tool_call>")) {
        s = inner.trim();
    }
    if let Some(rest) = s.strip_prefix("```") {
        let rest = rest.strip_prefix("json").unwrap_or(rest);
        let inner = rest.strip_suffix("```")?;
        // the fence must hold the JSON only (no other ``` inside)
        if inner.contains("```") {
            return None;
        }
        s = inner.trim();
    }
    if !s.starts_with('{') || !s.ends_with('}') {
        return None;
    }
    let Value::Object(obj) = serde_json::from_str::<Value>(s).ok()? else { return None };
    if obj.keys().any(|k| !matches!(k.as_str(), "name" | "arguments" | "parameters")) {
        return None;
    }
    let name = obj.get("name")?.as_str()?.trim().to_string();
    if name.is_empty() {
        return None;
    }
    let args = match (obj.get("arguments"), obj.get("parameters")) {
        (Some(a), None) | (None, Some(a)) => a,
        (None, None) => return Some((name, serde_json::Map::new())),
        _ => return None,
    };
    match args {
        Value::Object(m) => Some((name, m.clone())),
        // arguments as a JSON-encoded string, like the structured form
        Value::String(t) => match serde_json::from_str::<Value>(t).ok()? {
            Value::Object(m) => Some((name, m)),
            _ => None,
        },
        _ => None,
    }
}

#[derive(Default, Debug)]
struct PartialCall {
    id: String,
    name: String,
    arguments: String,
}

/// Accumulates an OpenAI-style streaming chat response from raw SSE bytes.
#[derive(Default)]
pub struct SseAccumulator {
    buf: String,
    content: String,
    reasoning: String,
    calls: Vec<PartialCall>,
    finish_reason: Option<String>,
    pub done: bool,
    pub error: Option<String>,
}

impl SseAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed a chunk of the response body; returns deltas to stream to the UI.
    pub fn feed(&mut self, chunk: &str) -> Vec<ChatDelta> {
        self.buf.push_str(chunk);
        let mut out = Vec::new();
        while let Some(nl) = self.buf.find('\n') {
            let line: String = self.buf.drain(..=nl).collect();
            self.line(line.trim_end_matches(['\r', '\n']), &mut out);
        }
        out
    }

    /// Flush any trailing line without newline.
    pub fn flush(&mut self) -> Vec<ChatDelta> {
        let mut out = Vec::new();
        if !self.buf.is_empty() {
            let line = std::mem::take(&mut self.buf);
            self.line(line.trim_end(), &mut out);
        }
        out
    }

    fn line(&mut self, line: &str, out: &mut Vec<ChatDelta>) {
        let Some(data) = line.strip_prefix("data:") else { return };
        let data = data.trim();
        if data.is_empty() {
            return;
        }
        if data == "[DONE]" {
            self.done = true;
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else { return };
        if let Some(err) = v.get("error") {
            let msg = err
                .get("message")
                .and_then(|m| m.as_str())
                .map(String::from)
                .unwrap_or_else(|| err.to_string());
            self.error = Some(msg);
            return;
        }
        let Some(choices) = v.get("choices").and_then(|c| c.as_array()) else { return };
        for ch in choices {
            if let Some(fr) = ch.get("finish_reason").and_then(|f| f.as_str()) {
                self.finish_reason = Some(fr.to_string());
            }
            let Some(delta) = ch.get("delta") else { continue };
            if let Some(t) = delta.get("reasoning_content").and_then(|t| t.as_str()) {
                if !t.is_empty() {
                    self.reasoning.push_str(t);
                    out.push(ChatDelta::Reasoning(t.to_string()));
                }
            }
            if let Some(t) = delta.get("content").and_then(|t| t.as_str()) {
                if !t.is_empty() {
                    self.content.push_str(t);
                    out.push(ChatDelta::Content(t.to_string()));
                }
            }
            if let Some(calls) = delta.get("tool_calls").and_then(|t| t.as_array()) {
                for (pos, c) in calls.iter().enumerate() {
                    let idx = c.get("index").and_then(|i| i.as_u64()).map(|i| i as usize).unwrap_or(pos);
                    while self.calls.len() <= idx {
                        self.calls.push(PartialCall::default());
                    }
                    let pc = &mut self.calls[idx];
                    if let Some(id) = c.get("id").and_then(|i| i.as_str()) {
                        if !id.is_empty() {
                            pc.id = id.to_string();
                        }
                    }
                    if let Some(f) = c.get("function") {
                        if let Some(n) = f.get("name").and_then(|n| n.as_str()) {
                            pc.name.push_str(n);
                        }
                        if let Some(a) = f.get("arguments").and_then(|a| a.as_str()) {
                            pc.arguments.push_str(a);
                        }
                    }
                }
            }
        }
    }

    pub fn finish(mut self, cancelled: bool) -> ChatResponse {
        let _ = self.flush();
        let tool_calls: Vec<ToolCall> = self
            .calls
            .into_iter()
            .enumerate()
            .filter(|(_, c)| !c.name.is_empty())
            .map(|(i, c)| ToolCall {
                id: if c.id.is_empty() { format!("call_{i}") } else { c.id },
                name: c.name,
                arguments: if c.arguments.trim().is_empty() { "{}".into() } else { c.arguments },
            })
            .collect();
        let finish_reason = if cancelled {
            "cancelled".to_string()
        } else {
            self.finish_reason
                .unwrap_or_else(|| if tool_calls.is_empty() { "stop".into() } else { "tool_calls".into() })
        };
        ChatResponse {
            content: self.content,
            reasoning: (!self.reasoning.is_empty()).then_some(self.reasoning),
            tool_calls,
            finish_reason,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts() {
        assert_eq!(doc_prompt(None, "hello", 6000), "title: none | text: hello");
        assert_eq!(doc_prompt(Some("Report"), "hello", 6000), "title: Report | text: hello");
        assert_eq!(doc_prompt(Some(" "), "hõõ", 2), "title: none | text: hõ");
        assert_eq!(query_prompt("arve"), "task: search result | query: arve");
    }

    #[test]
    fn image_request_shape() {
        let body = image_embeddings_body(&[vec![0xFF, 0xD8, 0xFF], vec![1, 2, 3]]);
        assert_eq!(
            body,
            serde_json::json!({
                "input": [
                    {"content": [{"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,/9j/"}}]},
                    {"content": [{"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,AQID"}}]}
                ],
                "encoding_format": "float"
            })
        );
        // no text prefix for pictures
        assert!(!body.to_string().contains("task:") && !body.to_string().contains("title:"));
        let a = vec![vec![1u8], vec![2u8]];
        assert!(check_distinct_images(&a, &[vec![1.0, 0.0], vec![1.0, 0.0]]).is_err());
        assert!(check_distinct_images(&a, &[vec![1.0, 0.0], vec![0.0, 1.0]]).is_ok());
        let three = vec![vec![1u8], vec![2u8], vec![3u8]];
        assert!(check_distinct_images(&three, &[vec![1.0], vec![1.0], vec![0.5]]).is_ok(), "two alike is fine");
        assert!(check_distinct_images(&[vec![1u8], vec![1u8]], &[vec![1.0], vec![1.0]]).is_ok(), "same picture twice");
    }

    #[test]
    fn normalize() {
        let mut v = vec![3.0, 4.0];
        l2_normalize(&mut v);
        assert!((v[0] - 0.6).abs() < 1e-6 && (v[1] - 0.8).abs() < 1e-6);
        let mut z = vec![0.0, 0.0];
        l2_normalize(&mut z);
        assert_eq!(z, vec![0.0, 0.0]);
    }

    #[test]
    fn embeddings_order() {
        let body = serde_json::json!({"data":[
            {"index":1,"embedding":[0.0,2.0]},
            {"index":0,"embedding":[[3.0,0.0]]}
        ]});
        let v = parse_embeddings(&body, 2).unwrap();
        assert_eq!(v[0], vec![1.0, 0.0]);
        assert_eq!(v[1], vec![0.0, 1.0]);
        assert!(parse_embeddings(&body, 3).is_err());
    }

    #[test]
    fn lru() {
        let mut c = LruCache::new(2);
        c.put("a".into(), 1);
        c.put("b".into(), 2);
        assert_eq!(c.get("a"), Some(1));
        c.put("c".into(), 3); // evicts b
        assert_eq!(c.get("b"), None);
        assert_eq!(c.get("a"), Some(1));
        assert_eq!(c.len(), 2);
    }

    #[test]
    fn sse_content_and_reasoning() {
        let mut acc = SseAccumulator::new();
        let mut deltas = acc.feed("data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"think\"}}]}\n\nda");
        deltas.extend(acc.feed("ta: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\r\n"));
        deltas.extend(acc.feed("data: {\"choices\":[{\"delta\":{\"content\":\"lo\"},\"finish_reason\":\"stop\"}]}\n"));
        deltas.extend(acc.feed(": keepalive\ndata: [DONE]\n"));
        assert!(acc.done);
        assert_eq!(deltas.len(), 3);
        assert!(matches!(&deltas[0], ChatDelta::Reasoning(t) if t == "think"));
        let r = acc.finish(false);
        assert_eq!(r.content, "Hello");
        assert_eq!(r.reasoning.as_deref(), Some("think"));
        assert_eq!(r.finish_reason, "stop");
        assert!(r.tool_calls.is_empty());
    }

    #[test]
    fn sse_tool_call_deltas() {
        let mut acc = SseAccumulator::new();
        let lines = [
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","type":"function","function":{"name":"search_files","arguments":""}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"query\":"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"c2","function":{"name":"read_file","arguments":"{\"path\":\"a\"}"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"arve\"}"}}]}}]}"#,
            r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        ];
        for l in lines {
            acc.feed(&format!("data: {l}\n\n"));
        }
        let r = acc.finish(false);
        assert_eq!(r.finish_reason, "tool_calls");
        assert_eq!(r.tool_calls.len(), 2);
        assert_eq!(r.tool_calls[0].id, "c1");
        assert_eq!(r.tool_calls[0].name, "search_files");
        assert_eq!(r.tool_calls[0].arguments, r#"{"query":"arve"}"#);
        assert_eq!(r.tool_calls[1].name, "read_file");
        assert_eq!(r.tool_calls[1].arguments, r#"{"path":"a"}"#);
    }

    #[test]
    fn plain_text_tool_calls() {
        let (n, a) = text_tool_call(r#"{"name":"search_files","arguments":{"query":"arve"}}"#).unwrap();
        assert_eq!((n.as_str(), a["query"].as_str()), ("search_files", Some("arve")));
        let fenced = "  ```json\n{\"name\": \"read_file\", \"parameters\": {\"path\": \"/a.md\"}}\n```\n";
        assert_eq!(text_tool_call(fenced).unwrap().1["path"], "/a.md");
        let tagged = "<tool_call>\n{\"name\":\"list_folder\",\"arguments\":\"{\\\"path\\\":\\\"/d\\\"}\"}\n</tool_call>";
        assert_eq!(text_tool_call(tagged).unwrap().1["path"], "/d");
        assert_eq!(text_tool_call("```\n{\"name\":\"open_files\"}\n```").unwrap().0, "open_files");
        // anything that is not exactly one call stays text
        for not in [
            "Here you go: {\"name\":\"search_files\",\"arguments\":{\"query\":\"x\"}}",
            "{\"name\":\"search_files\",\"arguments\":{\"query\":\"x\"}} and more",
            "{\"name\":\"Mari\",\"age\":30}",
            "{\"name\":\"search_files\",\"arguments\":[1]}",
            "{\"name\":\"search_files\",\"arguments\":{},\"parameters\":{}}",
            "```json\n{\"a\":1}\n```\ntext\n```json\n{\"b\":2}\n```",
            "{\"name\": 5}",
            "{not json}",
            "Tere!",
        ] {
            assert!(text_tool_call(not).is_none(), "{not}");
        }
    }

    #[test]
    fn sse_error_and_cancel() {
        let mut acc = SseAccumulator::new();
        acc.feed("data: {\"error\":{\"message\":\"context too long\"}}\n");
        assert_eq!(acc.error.as_deref(), Some("context too long"));
        let mut acc = SseAccumulator::new();
        acc.feed("data: {\"choices\":[{\"delta\":{\"content\":\"par\"}}]}");
        let r = acc.finish(true);
        assert_eq!(r.content, "par");
        assert_eq!(r.finish_reason, "cancelled");
    }
}
