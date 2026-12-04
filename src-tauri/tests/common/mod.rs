//! Shared helpers for the end-to-end tests: a headless `AppState` on a temp data folder,
//! office file generators, and a fake OpenAI-compatible `llama-server`.
#![allow(dead_code)]

use officebuddy_lib::{paths::DataPaths, settings::Settings, state::AppState};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

// ───────────────────────────── app environment ─────────────────────────────

pub struct Env {
    pub dir: PathBuf,
    pub docs: PathBuf,
    pub state: Arc<AppState>,
}

impl Env {
    /// Fresh data folder + `docs/` folder (canonical paths, as the app stores them).
    pub fn new(tweak: impl FnOnce(&mut Settings)) -> Self {
        let dir = std::env::temp_dir().join(format!("ob-e2e-{}", uuid::Uuid::new_v4()));
        let docs = dir.join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        let dir = dir.canonicalize().unwrap();
        let docs = docs.canonicalize().unwrap();
        let data = dir.join("officebuddy_data");
        let paths = DataPaths { root: data.clone() };
        for d in [paths.models(), paths.runtime(), paths.versions(), paths.logs(), paths.modules()] {
            std::fs::create_dir_all(d).unwrap();
        }
        let mut s = Settings { pause_on_battery: false, languages: vec!["et".into(), "en".into()], ..Default::default() };
        tweak(&mut s);
        s.save(&paths.settings()).unwrap();
        let state = Arc::new(AppState::open(paths, None).unwrap());
        Self { dir, docs, state }
    }

    pub fn write(&self, rel: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let p = self.docs.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, bytes).unwrap();
        p
    }

    /// Make `docs/` an indexed folder (same steps as the `add_index_root` command).
    pub fn index_docs(&self) -> i64 {
        let data = officebuddy_lib::indexer::scan::canonical(&self.state.paths.root).unwrap();
        let id = {
            let conn = self.state.db.lock();
            match officebuddy_lib::indexer::commands::add_root(&conn, &self.docs, &data).unwrap() {
                officebuddy_lib::indexer::commands::AddOutcome::Added(id)
                | officebuddy_lib::indexer::commands::AddOutcome::Existing(id) => id,
            }
        };
        self.state.indexer.roots_changed();
        id
    }

    pub fn count(&self, sql: &str) -> i64 {
        self.state.db.lock().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// Wait until `cond` holds (polling), panicking with `what` after `secs`.
    pub fn wait_for(&self, secs: u64, what: &str, mut cond: impl FnMut(&Env) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            if cond(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let files: Vec<(String, String, Option<String>)> = self
            .state
            .db
            .lock()
            .prepare("SELECT name, status, error FROM files")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        panic!("timed out waiting for {what}; files: {files:?}; status: {:?}", self.state.indexer.status());
    }

    /// Wait until `n` files are known and none is waiting for its text phase.
    pub fn wait_indexed(&self, n: i64) {
        self.wait_for(30, "text indexing", |e| {
            e.count("SELECT count(*) FROM files") == n && e.count("SELECT count(*) FROM files WHERE status = 'pending'") == 0
        });
    }

    pub fn search(&self, q: &str) -> Vec<officebuddy_lib::search::SearchHit> {
        let query = officebuddy_lib::search::SearchQuery { text: q.into(), ..Default::default() };
        tauri::async_runtime::block_on(officebuddy_lib::search::search(&self.state, query)).unwrap()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        self.state.chat.cancel_all();
        self.state.llm.shutdown();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub fn names(hits: &[officebuddy_lib::search::SearchHit]) -> Vec<&str> {
    hits.iter().map(|h| h.name.as_str()).collect()
}

// ───────────────────────────── office files ─────────────────────────────

fn zip_parts(parts: &[(&str, String)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, body) in parts {
        zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Minimal Word document: one paragraph per item.
pub fn docx(title: &str, paragraphs: &[&str]) -> Vec<u8> {
    let body: String = paragraphs.iter().map(|p| format!("<w:p><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>", esc(p))).collect();
    zip_parts(&[
        ("[Content_Types].xml", "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"/>".into()),
        (
            "docProps/core.xml",
            format!("<cp:coreProperties xmlns:cp=\"x\" xmlns:dc=\"y\"><dc:title>{}</dc:title></cp:coreProperties>", esc(title)),
        ),
        (
            "word/document.xml",
            format!("<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body>{body}</w:body></w:document>"),
        ),
    ])
}

/// Minimal PowerPoint deck: one slide per item.
pub fn pptx(slides: &[&str]) -> Vec<u8> {
    let mut parts: Vec<(String, String)> = vec![(
        "[Content_Types].xml".into(),
        "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"/>".into(),
    )];
    for (i, s) in slides.iter().enumerate() {
        parts.push((
            format!("ppt/slides/slide{}.xml", i + 1),
            format!("<p:sld xmlns:p=\"p\" xmlns:a=\"a\"><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>{}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>", esc(s)),
        ));
    }
    let refs: Vec<(&str, String)> = parts.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
    zip_parts(&refs)
}

/// Excel workbook written by umya: rows of strings/numbers on one sheet.
pub fn xlsx(path: &Path, sheet: &str, rows: &[Vec<Value>]) {
    let mut book = umya_spreadsheet::new_file();
    let ws = book.get_sheet_mut(&0).unwrap();
    ws.set_name(sheet);
    for (r, row) in rows.iter().enumerate() {
        for (c, v) in row.iter().enumerate() {
            let cell = ws.get_cell_mut((c as u32 + 1, r as u32 + 1));
            match v {
                Value::Number(n) => {
                    cell.set_value_number(n.as_f64().unwrap());
                }
                Value::String(s) => {
                    cell.set_value_string(s);
                }
                _ => {}
            }
        }
    }
    umya_spreadsheet::writer::xlsx::write(&book, path).unwrap();
}

// ───────────────────────────── fake llama-server ─────────────────────────────

pub const DIMS: usize = 768;

/// Words that mean the same for the fake embedding model ("meaning" without shared words).
const SYNONYMS: &[(&str, &str)] = &[("puhkus", "vacation"), ("puhkuse", "vacation"), ("holiday", "vacation"), ("leave", "vacation")];
const PROMPT_WORDS: &[&str] = &["title", "text", "none", "task", "search", "result", "query"];

fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Deterministic bag-of-words vector, hashed into 768 dims and L2-normalized.
pub fn fake_embedding(text: &str) -> Vec<f32> {
    let mut v = vec![0f32; DIMS];
    let lower = text.to_lowercase();
    for w in lower.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 1) {
        if PROMPT_WORDS.contains(&w) {
            continue;
        }
        let w = SYNONYMS.iter().find(|(a, _)| *a == w).map(|(_, b)| *b).unwrap_or(w);
        v[(fnv(w) % DIMS as u64) as usize] += 1.0;
    }
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        v.iter_mut().for_each(|x| *x /= n);
    } else {
        v[0] = 1.0;
    }
    v
}

/// Word a picture "means" for the fake model: its dominant color ("red", "green", "blue") or
/// "gray<blue level>". A text query with that word gets the same vector as the picture.
pub fn fake_picture_word(bytes: &[u8]) -> String {
    let Ok(img) = image::load_from_memory(bytes) else { return "unreadable".into() };
    let rgb = img.into_rgb8();
    let n = (rgb.width() * rgb.height()).max(1) as f64;
    let mut sum = [0f64; 3];
    for p in rgb.pixels() {
        for c in 0..3 {
            sum[c] += p[c] as f64;
        }
    }
    let [r, g, b] = sum.map(|x| x / n);
    let word = if r > g + 60.0 && r > b + 60.0 {
        "red"
    } else if g > r + 60.0 && g > b + 60.0 {
        "green"
    } else if b > r + 60.0 && b > g + 60.0 {
        "blue"
    } else {
        return format!("gray{}", b.round() as u32); // distinct grays mean different things
    };
    word.into()
}

/// PNG of one color.
pub fn png(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(w, h, image::Rgb(rgb));
    let mut out = Vec::new();
    image::DynamicImage::ImageRgb8(img).write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
    out
}

/// Word document with one paragraph and one embedded picture (`word/media/image1.png`).
pub fn docx_with_picture(paragraph: &str, picture: &[u8]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    zip.start_file("[Content_Types].xml", opts).unwrap();
    zip.write_all(b"<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"/>").unwrap();
    zip.start_file("word/document.xml", opts).unwrap();
    zip.write_all(format!("<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body><w:p><w:r><w:t>{}</w:t></w:r></w:p></w:body></w:document>", esc(paragraph)).as_bytes()).unwrap();
    zip.start_file("word/media/image1.png", opts).unwrap();
    zip.write_all(picture).unwrap();
    zip.finish().unwrap().into_inner()
}

/// One scripted streaming answer: the JSON `data:` payloads to send (then `[DONE]`).
pub type Script = Vec<Value>;

/// An HTTP error answer instead of a stream (e.g. llama-server's context overflow).
pub fn http_error(status: &str, message: &str) -> Script {
    vec![json!({"_status": status, "_body": {"error": {"code": 400, "message": message, "type": "exceed_context_size_error"}}})]
}

pub fn sse_text(parts: &[&str]) -> Script {
    let mut out: Script = parts.iter().map(|p| json!({"choices":[{"index":0,"delta":{"content":p}}]})).collect();
    out.push(json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}));
    out
}

/// A tool call streamed in two argument pieces, like llama-server does.
pub fn sse_tool_call(id: &str, name: &str, args: &Value) -> Script {
    let a = args.to_string();
    let (x, y) = a.split_at(a.len() / 2);
    vec![
        json!({"choices":[{"index":0,"delta":{"role":"assistant","content":null}}]}),
        json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":id,"type":"function","function":{"name":name,"arguments":x}}]}}]}),
        json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":y}}]}}]}),
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
    ]
}

#[derive(Default)]
struct Shared {
    scripts: VecDeque<Script>,
    chat_requests: Vec<Value>,
    embed_inputs: Vec<String>,
    /// Raw `input` items that were not plain strings (content parts).
    image_inputs: Vec<Value>,
}

pub struct FakeLlm {
    pub url: String,
    shared: Arc<Mutex<Shared>>,
}

impl FakeLlm {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let shared: Arc<Mutex<Shared>> = Arc::default();
        let sh = shared.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let sh = sh.clone();
                std::thread::spawn(move || {
                    let _ = handle(stream, &sh);
                });
            }
        });
        Self { url, shared }
    }
    pub fn push(&self, s: Script) {
        self.shared.lock().scripts.push_back(s);
    }
    pub fn chat_requests(&self) -> Vec<Value> {
        self.shared.lock().chat_requests.clone()
    }
    pub fn embed_inputs(&self) -> Vec<String> {
        self.shared.lock().embed_inputs.clone()
    }
    pub fn image_inputs(&self) -> Vec<Value> {
        self.shared.lock().image_inputs.clone()
    }
}

fn handle(mut stream: TcpStream, sh: &Mutex<Shared>) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next().unwrap_or("").to_string(), parts.next().unwrap_or("").to_string());
    let mut len = 0usize;
    loop {
        let mut h = String::new();
        reader.read_line(&mut h)?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((_, v)) = h.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("content-length")) {
            len = v.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    let respond = |stream: &mut TcpStream, code: &str, ctype: &str, body: &str| {
        write!(stream, "HTTP/1.1 {code}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
    };
    match (method.as_str(), path.as_str()) {
        ("GET", "/health") => respond(&mut stream, "200 OK", "application/json", "{\"status\":\"ok\"}")?,
        ("POST", "/v1/embeddings") => {
            let v: Value = serde_json::from_slice(&body).unwrap_or_default();
            let items: Vec<Value> = match &v["input"] {
                Value::Array(a) => a.clone(),
                Value::String(s) => vec![Value::String(s.clone())],
                _ => vec![],
            };
            // Like llama-server: a string is text; {"content":[{"type":"image_url",...}]} is
            // a picture (data URL), embedded as the word for its dominant color.
            let mut inputs = Vec::new();
            for item in &items {
                match item {
                    Value::String(s) => inputs.push(s.clone()),
                    other => {
                        sh.lock().image_inputs.push(other.clone());
                        let url = other.pointer("/content/0/image_url/url").and_then(Value::as_str).unwrap_or("");
                        let b64 = url.strip_prefix("data:image/jpeg;base64,").unwrap_or("");
                        use base64::Engine;
                        let bytes = base64::engine::general_purpose::STANDARD.decode(b64).unwrap_or_default();
                        inputs.push(format!("[image:{}]", fake_picture_word(&bytes)));
                    }
                }
            }
            sh.lock().embed_inputs.extend(inputs.iter().cloned());
            let data: Vec<Value> = inputs
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    let text = t.strip_prefix("[image:").and_then(|w| w.strip_suffix(']')).unwrap_or(t);
                    json!({"object":"embedding","index":i,"embedding":fake_embedding(text)})
                })
                .collect();
            let out = json!({"object":"list","data":data,"model":"fake","usage":{"prompt_tokens":0,"total_tokens":0}});
            respond(&mut stream, "200 OK", "application/json", &out.to_string())?
        }
        ("POST", "/v1/chat/completions") => {
            let v: Value = serde_json::from_slice(&body).unwrap_or_default();
            let script = {
                let mut s = sh.lock();
                s.chat_requests.push(v);
                s.scripts.pop_front()
            };
            let Some(script) = script else {
                return respond(&mut stream, "500 Internal Server Error", "application/json", "{\"error\":{\"code\":500,\"message\":\"no scripted answer left\"}}");
            };
            // `[{"_status": "400 Bad Request", "_body": {...}}]` answers with an HTTP error.
            if let Some(status) = script.first().and_then(|v| v.get("_status")).and_then(Value::as_str) {
                let body = script[0].get("_body").cloned().unwrap_or_default().to_string();
                return respond(&mut stream, status, "application/json", &body);
            }
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n")?;
            for ev in script {
                if let Some(ms) = ev.get("_sleep_ms").and_then(Value::as_u64) {
                    std::thread::sleep(Duration::from_millis(ms));
                    continue;
                }
                write!(stream, "data: {ev}\n\n")?;
                stream.flush()?;
                std::thread::sleep(Duration::from_millis(5));
            }
            write!(stream, "data: [DONE]\n\n")?;
            stream.flush()?;
        }
        _ => respond(&mut stream, "404 Not Found", "text/plain", "not found")?,
    }
    stream.flush()?;
    let _ = stream.shutdown(std::net::Shutdown::Both);
    Ok(())
}
