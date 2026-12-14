//! ThermalBridge HTTP API on 127.0.0.1:17420.
//!
//! Security model (Tech Design v4 §3.2):
//!  1. Bound to loopback only.
//!  2. Host header must be 127.0.0.1/localhost:<port> (blocks DNS rebinding).
//!  3. /v1/* requires an allowlisted Origin (our site or our extension).
//!  4. Everything except /v1/status and pairing requires a paired X-Bridge-Token.
//!     Pairing needs a person to click Allow in a native dialog on this computer.

pub mod autostart;
pub mod config;
pub mod printers;
pub mod prompt;

use axum::{
    extract::{DefaultBodyLimit, Path, Query, Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Form, Json, Router,
};
use base64::Engine;
use config::{Config, PairedClient, RoutingRule, TcpPrinter};
use printers::{Backend, Format, Job, Printer};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::watch;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_PORT: u16 = 17420;
pub const SITE_ORIGINS: [&str; 2] = ["https://thermallabelmaker.com", "https://www.thermallabelmaker.com"];
const PAIR_TTL: Duration = Duration::from_secs(90);
const MAX_JOBS: usize = 1000;

pub type Prompter = Arc<dyn Fn(String, String) -> Pin<Box<dyn Future<Output = Option<bool>> + Send>> + Send + Sync>;

struct PendingPair {
    origin: String,
    client: String,
    code: String,
    nonce: String,
    created: Instant,
    decision: watch::Sender<Option<bool>>,
}

pub struct App {
    pub port: u16,
    origins: Vec<String>,
    cfg: Mutex<Config>,
    cfg_path: Option<PathBuf>,
    pairs: Mutex<HashMap<String, PendingPair>>,
    backend: Arc<dyn Backend>,
    prompter: Prompter,
}

pub struct Options {
    pub port: u16,
    pub cfg_path: Option<PathBuf>,
    pub extra_origins: Vec<String>,
    pub backend: Arc<dyn Backend>,
    pub prompter: Prompter,
}

impl App {
    pub fn new(o: Options) -> Arc<Self> {
        let cfg = o.cfg_path.as_deref().map(config::load).unwrap_or_default();
        let mut origins: Vec<String> = SITE_ORIGINS.iter().map(|s| s.to_string()).collect();
        if let Some(id) = option_env!("TLM_EXTENSION_ID").filter(|s| !s.is_empty()) {
            origins.push(format!("chrome-extension://{id}"));
        }
        origins.extend(cfg.extra_origins.iter().cloned());
        origins.extend(o.extra_origins);
        Arc::new(Self { port: o.port, origins, cfg: Mutex::new(cfg), cfg_path: o.cfg_path, pairs: Mutex::default(), backend: o.backend, prompter: o.prompter })
    }

    fn persist(&self, cfg: &Config) {
        if let Some(p) = &self.cfg_path {
            if let Err(e) = config::save(p, cfg) {
                eprintln!("ThermalBridge: could not save config: {e}");
            }
        }
    }

    fn token_ok(&self, headers: &HeaderMap) -> bool {
        let Some(t) = headers.get("x-bridge-token").and_then(|v| v.to_str().ok()) else { return false };
        let h = sha256_hex(t.as_bytes());
        self.cfg.lock().unwrap().clients.iter().any(|c| ct_eq(c.token_hash.as_bytes(), h.as_bytes()))
    }

    /// Decide a pending pairing request (dialog button or confirm page).
    pub fn decide(&self, id: &str, allow: bool) -> bool {
        match self.pairs.lock().unwrap().get(id) {
            Some(p) => {
                // send_replace stores the value even before anyone waits on it.
                p.decision.send_replace(Some(allow));
                true
            }
            None => false,
        }
    }
}

pub fn router(app: Arc<App>) -> Router {
    let api = Router::new()
        .route("/v1/status", get(status))
        .route("/v1/pair", post(pair_start))
        .route("/v1/pair/wait", post(pair_wait))
        .route("/v1/unpair", post(unpair))
        .route("/v1/printers", get(list_printers))
        .route("/v1/routes", get(get_routes).put(put_routes))
        .route("/v1/tcp-printers", get(get_tcp).put(put_tcp))
        .route("/v1/print", post(print))
        .route_layer(middleware::from_fn_with_state(app.clone(), guard_api));
    let local = Router::new().route("/pair/confirm/{id}", get(confirm_page).post(confirm_submit));
    Router::new()
        .merge(api)
        .merge(local)
        .layer(middleware::from_fn_with_state(app.clone(), guard_host))
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
        .with_state(app)
}

// ---------------- guards ----------------

fn err(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "error": msg.into() }))).into_response()
}

async fn guard_host(State(app): State<Arc<App>>, req: Request, next: Next) -> Response {
    let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    let ok = [format!("127.0.0.1:{}", app.port), format!("localhost:{}", app.port), format!("[::1]:{}", app.port)].iter().any(|h| h == host);
    if !ok {
        return err(StatusCode::FORBIDDEN, "Bad Host");
    }
    next.run(req).await
}

async fn guard_api(State(app): State<Arc<App>>, req: Request, next: Next) -> Response {
    let origin = req.headers().get(header::ORIGIN).and_then(|o| o.to_str().ok()).unwrap_or("").to_string();
    if !app.origins.iter().any(|o| *o == origin) {
        return err(StatusCode::FORBIDDEN, "Origin not allowed");
    }
    let mut res = if req.method() == Method::OPTIONS {
        let mut r = StatusCode::NO_CONTENT.into_response();
        let h = r.headers_mut();
        h.insert("access-control-allow-methods", HeaderValue::from_static("GET, POST, PUT, OPTIONS"));
        h.insert("access-control-allow-headers", HeaderValue::from_static("content-type, x-bridge-token"));
        h.insert("access-control-allow-private-network", HeaderValue::from_static("true"));
        h.insert("access-control-max-age", HeaderValue::from_static("600"));
        r
    } else {
        let path = req.uri().path();
        let open = path == "/v1/status" || path.starts_with("/v1/pair");
        if !open && !app.token_ok(req.headers()) {
            let mut r = err(StatusCode::UNAUTHORIZED, "Not paired");
            add_cors(&mut r, &origin);
            return r;
        }
        next.run(req).await
    };
    add_cors(&mut res, &origin);
    res
}

fn add_cors(res: &mut Response, origin: &str) {
    if let Ok(v) = HeaderValue::from_str(origin) {
        let h = res.headers_mut();
        h.insert("access-control-allow-origin", v);
        h.insert(header::VARY, HeaderValue::from_static("Origin"));
    }
}

// ---------------- status & pairing ----------------

async fn status(State(app): State<Arc<App>>, headers: HeaderMap) -> Json<Value> {
    let has_token = headers.contains_key("x-bridge-token");
    let valid = if has_token { app.token_ok(&headers) } else { false };
    let any_paired = !app.cfg.lock().unwrap().clients.is_empty();
    let mut v = json!({
        "version": VERSION,
        "os": std::env::consts::OS,
        "paired": if has_token { valid } else { any_paired }
    });
    if has_token {
        v["tokenValid"] = json!(valid);
    }
    Json(v)
}

async fn unpair(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let Some(t) = headers.get("x-bridge-token").and_then(|v| v.to_str().ok()) else {
        return err(StatusCode::UNAUTHORIZED, "Missing token");
    };
    let h = sha256_hex(t.as_bytes());
    let mut cfg = app.cfg.lock().unwrap();
    let before = cfg.clients.len();
    cfg.clients.retain(|c| !ct_eq(c.token_hash.as_bytes(), h.as_bytes()));
    if cfg.clients.len() != before {
        app.persist(&cfg);
    }
    Json(json!({ "ok": true })).into_response()
}

#[derive(Deserialize)]
struct PairStart {
    #[serde(default)]
    client: String,
}

async fn pair_start(State(app): State<Arc<App>>, headers: HeaderMap, Json(body): Json<PairStart>) -> Response {
    let origin = headers.get(header::ORIGIN).and_then(|o| o.to_str().ok()).unwrap_or("").to_string();
    let (id, code, nonce) = (rand_hex(16), six_digits(), rand_hex(16));
    {
        let mut pairs = app.pairs.lock().unwrap();
        pairs.retain(|_, p| p.created.elapsed() < PAIR_TTL);
        if !pairs.is_empty() {
            return err(StatusCode::TOO_MANY_REQUESTS, "A pairing prompt is already open on this computer.");
        }
        let (tx, _) = watch::channel(None);
        let client: String = body.client.chars().filter(|c| !c.is_control()).take(80).collect();
        pairs.insert(id.clone(), PendingPair { origin: origin.clone(), client, code: code.clone(), nonce: nonce.clone(), created: Instant::now(), decision: tx });
    }
    let (app2, id2) = (app.clone(), id.clone());
    let prompter = app.prompter.clone();
    let shown_code = code.clone();
    let fallback = format!("http://127.0.0.1:{}/pair/confirm/{}?n={}", app.port, id, nonce);
    tokio::spawn(async move {
        match prompter(origin, shown_code).await {
            Some(allow) => {
                app2.decide(&id2, allow);
            }
            None => {
                println!("Confirm pairing at: {fallback}");
                prompt::open_url(&fallback)
            }
        }
    });
    // Reap abandoned pairing requests if the caller never calls /v1/pair/wait.
    let (app_reap, id_reap) = (app.clone(), id.clone());
    tokio::spawn(async move {
        tokio::time::sleep(PAIR_TTL + Duration::from_secs(5)).await;
        app_reap.pairs.lock().unwrap().remove(&id_reap);
    });
    Json(json!({ "requestId": id, "code": code })).into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PairWait {
    request_id: String,
}

async fn pair_wait(State(app): State<Arc<App>>, headers: HeaderMap, Json(body): Json<PairWait>) -> Response {
    let origin = headers.get(header::ORIGIN).and_then(|o| o.to_str().ok()).unwrap_or("");
    let mut rx = {
        let pairs = app.pairs.lock().unwrap();
        match pairs.get(&body.request_id) {
            Some(p) if p.origin == origin => p.decision.subscribe(),
            _ => return err(StatusCode::NOT_FOUND, "Unknown pairing request"),
        }
    };
    let decided = tokio::time::timeout(PAIR_TTL, rx.wait_for(|d| d.is_some())).await.ok().and_then(|r| r.ok().and_then(|d| *d));
    let pending = app.pairs.lock().unwrap().remove(&body.request_id);
    match (decided, pending) {
        (Some(true), Some(p)) => {
            let token = rand_hex(32);
            let mut cfg = app.cfg.lock().unwrap();
            cfg.clients.push(PairedClient { token_hash: sha256_hex(token.as_bytes()), origin: p.origin, client: p.client, created_at: now() });
            app.persist(&cfg);
            Json(json!({ "token": token })).into_response()
        }
        (Some(false), _) => err(StatusCode::FORBIDDEN, "Pairing was denied on this computer."),
        _ => err(StatusCode::REQUEST_TIMEOUT, "Pairing timed out. Try again."),
    }
}

#[derive(Deserialize)]
struct NonceQ {
    n: String,
}

fn page_headers(html: String) -> Response {
    let mut r = Html(html).into_response();
    let h = r.headers_mut();
    h.insert("content-security-policy", HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'"));
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    h.insert("cache-control", HeaderValue::from_static("no-store"));
    r
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

const PAGE_CSS: &str = "body{font:15px/1.5 -apple-system,Segoe UI,Inter,sans-serif;background:#fafafa;color:#111;display:grid;place-items:center;min-height:100vh;margin:0}main{background:#fff;border:1px solid #e5e5e5;border-radius:12px;padding:32px;max-width:420px}h1{font-size:18px;margin:0 0 8px}code{display:block;font:600 28px ui-monospace,Menlo,monospace;letter-spacing:.12em;margin:16px 0;padding:12px;background:#f4f4f5;border-radius:8px;text-align:center}button{font:inherit;padding:8px 16px;border-radius:8px;border:1px solid #d4d4d8;background:#fff;cursor:pointer;margin-right:8px}button.p{background:#111;color:#fff;border-color:#111}p.s{color:#71717a;font-size:13px}";

async fn confirm_page(State(app): State<Arc<App>>, Path(id): Path<String>, Query(q): Query<NonceQ>) -> Response {
    let pairs = app.pairs.lock().unwrap();
    let Some(p) = pairs.get(&id).filter(|p| p.nonce == q.n && p.created.elapsed() < PAIR_TTL) else {
        return page_headers(format!("<!doctype html><title>ThermalBridge</title><style>{PAGE_CSS}</style><main><h1>This pairing request expired</h1><p class=s>Start pairing again from your browser.</p></main>"));
    };
    page_headers(format!(
        "<!doctype html><meta charset=utf-8><title>Allow printing? · ThermalBridge</title><style>{PAGE_CSS}</style><main><h1>Allow {} to print on this computer?</h1><p class=s>Only allow if this code matches the one in your browser tab.</p><code>{}</code><form method=post><input type=hidden name=n value=\"{}\"><button class=p name=allow value=1>Allow</button><button name=allow value=0>Deny</button></form></main>",
        esc(&p.origin),
        esc(&p.code),
        esc(&q.n)
    ))
}

#[derive(Deserialize)]
struct ConfirmForm {
    n: String,
    allow: String,
}

async fn confirm_submit(State(app): State<Arc<App>>, Path(id): Path<String>, Form(f): Form<ConfirmForm>) -> Response {
    let valid = app
        .pairs
        .lock()
        .unwrap()
        .get(&id)
        .is_some_and(|p| ct_eq(p.nonce.as_bytes(), f.n.as_bytes()) && p.created.elapsed() < PAIR_TTL);
    if !valid {
        return err(StatusCode::FORBIDDEN, "Invalid or expired request");
    }
    let allow = f.allow == "1";
    app.decide(&id, allow);
    let msg = if allow { "Paired. You can close this tab and print from thermallabelmaker.com." } else { "Denied. Nothing was paired." };
    page_headers(format!("<!doctype html><meta charset=utf-8><title>ThermalBridge</title><style>{PAGE_CSS}</style><main><h1>{msg}</h1></main>"))
}

// ---------------- printers & routes ----------------

async fn all_printers(app: &Arc<App>) -> Result<Vec<Printer>, String> {
    let backend = app.backend.clone();
    // A machine without CUPS (or with the spooler stopped) can still print to network printers.
    let mut list = match tokio::task::spawn_blocking(move || backend.list()).await.map_err(|e| e.to_string())? {
        Ok(l) => l,
        Err(e) => {
            eprintln!("ThermalBridge: system printers unavailable: {e}");
            Vec::new()
        }
    };
    for t in app.cfg.lock().unwrap().tcp_printers.iter() {
        list.push(Printer { name: t.name.clone(), kind: "tcp", is_default: false, status: Some(format!("{}:{}", t.host, t.port)) });
    }
    Ok(list)
}

async fn list_printers(State(app): State<Arc<App>>) -> Response {
    match all_printers(&app).await {
        Ok(p) => Json(json!({ "printers": p })).into_response(),
        Err(e) => err(StatusCode::SERVICE_UNAVAILABLE, e),
    }
}

async fn get_routes(State(app): State<Arc<App>>) -> Json<Value> {
    Json(json!({ "rules": app.cfg.lock().unwrap().rules }))
}

#[derive(Deserialize)]
struct RoutesBody {
    rules: Vec<RoutingRule>,
}

async fn put_routes(State(app): State<Arc<App>>, Json(b): Json<RoutesBody>) -> Response {
    if b.rules.len() > 32 {
        return err(StatusCode::BAD_REQUEST, "Too many rules");
    }
    if let Some(e) = b.rules.iter().find_map(|r| r.validate().err()) {
        return err(StatusCode::BAD_REQUEST, e);
    }
    let mut cfg = app.cfg.lock().unwrap();
    cfg.rules = b.rules;
    app.persist(&cfg);
    Json(json!({ "ok": true })).into_response()
}

async fn get_tcp(State(app): State<Arc<App>>) -> Json<Value> {
    Json(json!({ "printers": app.cfg.lock().unwrap().tcp_printers }))
}

#[derive(Deserialize)]
struct TcpBody {
    printers: Vec<TcpPrinter>,
}

async fn put_tcp(State(app): State<Arc<App>>, Json(b): Json<TcpBody>) -> Response {
    if b.printers.len() > 32 {
        return err(StatusCode::BAD_REQUEST, "Too many printers");
    }
    for p in &b.printers {
        if p.name.trim().is_empty() || p.name.len() > 80 {
            return err(StatusCode::BAD_REQUEST, "Printer name must be 1-80 chars");
        }
        if !printers::valid_tcp_host(&p.host) || !printers::valid_tcp_port(p.port) {
            return err(StatusCode::BAD_REQUEST, format!("{}: use a private LAN IP/hostname and port 9100-9109", p.name));
        }
    }
    let mut cfg = app.cfg.lock().unwrap();
    cfg.tcp_printers = b.printers;
    app.persist(&cfg);
    Json(json!({ "ok": true })).into_response()
}

// ---------------- print ----------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JobIn {
    width_in: f64,
    height_in: f64,
    format: String,
    data: String,
    #[serde(default)]
    copies: Option<u32>,
    #[serde(default)]
    job_name: Option<String>,
    #[serde(default)]
    printer: Option<String>,
}

#[derive(Deserialize)]
struct PrintBody {
    jobs: Vec<JobIn>,
}

struct Prepared {
    idx: usize,
    printer: String,
    tcp: Option<TcpPrinter>,
    data: Vec<u8>,
    format: Format,
    w: f64,
    h: f64,
    copies: u32,
    name: String,
}

async fn print(State(app): State<Arc<App>>, Json(b): Json<PrintBody>) -> Response {
    if b.jobs.is_empty() || b.jobs.len() > MAX_JOBS {
        return err(StatusCode::BAD_REQUEST, "Send 1-1000 jobs");
    }
    let printers = match all_printers(&app).await {
        Ok(p) => p,
        Err(e) => return err(StatusCode::SERVICE_UNAVAILABLE, e),
    };
    let (rules, tcp) = {
        let c = app.cfg.lock().unwrap();
        (c.rules.clone(), c.tcp_printers.clone())
    };
    let default = printers.iter().find(|p| p.is_default).map(|p| p.name.clone());

    let mut prepared = Vec::with_capacity(b.jobs.len());
    for (idx, j) in b.jobs.into_iter().enumerate() {
        if !j.width_in.is_finite() || !j.height_in.is_finite() || !(0.5..=24.0).contains(&j.width_in) || !(0.5..=24.0).contains(&j.height_in) {
            return err(StatusCode::BAD_REQUEST, "widthIn and heightIn must be between 0.5 and 24.0 inches");
        }
        let Some(format) = Format::parse(&j.format) else { return err(StatusCode::BAD_REQUEST, "format must be zpl, tspl or pdf") };
        let Ok(data) = base64::engine::general_purpose::STANDARD.decode(j.data.as_bytes()) else { return err(StatusCode::BAD_REQUEST, "data must be base64") };
        if format == Format::Pdf && !data.starts_with(b"%PDF-") {
            return err(StatusCode::BAD_REQUEST, "data is not a PDF");
        }
        let target = j
            .printer
            .clone()
            .or_else(|| config::match_rule(&rules, j.width_in, j.height_in).map(|r| r.target_printer_name.clone()))
            .or_else(|| default.clone());
        let Some(printer) = target else {
            return err(StatusCode::UNPROCESSABLE_ENTITY, format!("No printer set for {}″×{}″ labels. Add a routing rule in Bridge settings.", j.width_in, j.height_in));
        };
        if !printers.iter().any(|p| p.name == printer) {
            return err(StatusCode::UNPROCESSABLE_ENTITY, format!("Printer \"{printer}\" isn't connected to this computer."));
        }
        let cleaned_name: String = j.job_name.unwrap_or_default().chars().filter(|c| !c.is_control()).take(120).collect();
        let name = if cleaned_name.trim().is_empty() { "ThermalLabelMaker".into() } else { cleaned_name };
        prepared.push(Prepared {
            idx,
            tcp: tcp.iter().find(|t| t.name == printer).cloned(),
            printer,
            data,
            format,
            w: j.width_in,
            h: j.height_in,
            copies: j.copies.unwrap_or(1).clamp(1, 999),
            name,
        });
    }

    // One queue per printer; printers run in parallel, jobs on a printer stay in order.
    let mut groups: HashMap<String, Vec<Prepared>> = HashMap::new();
    for p in prepared {
        groups.entry(p.printer.clone()).or_default().push(p);
    }
    let mut tasks = Vec::new();
    for (_, jobs) in groups {
        let backend = app.backend.clone();
        tasks.push(tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            for p in jobs {
                let t0 = Instant::now();
                let job = Job { data: &p.data, format: p.format, width_in: p.w, height_in: p.h, copies: p.copies, name: &p.name };
                let r = match &p.tcp {
                    Some(t) => printers::tcp_send(t, &job),
                    None => backend.send(&p.printer, &job),
                };
                let failed = r.is_err();
                out.push((p.idx, p.printer.clone(), r, t0.elapsed().as_millis() as u64));
                if failed {
                    break;
                }
            }
            out
        }));
    }
    let mut results: Vec<(usize, String, Result<String, String>, u64)> = Vec::new();
    for t in tasks {
        match t.await {
            Ok(v) => results.extend(v),
            Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        }
    }
    results.sort_by_key(|r| r.0);
    if let Some((_, printer, Err(e), _)) = results.iter().find(|r| r.2.is_err()) {
        let summary = format!("{printer}: {e}");
        let per_job: Vec<Value> = results
            .into_iter()
            .map(|(_, p, r, ms)| match r {
                Ok(job_id) => json!({ "printer": p, "ok": true, "jobId": job_id, "ms": ms }),
                Err(err_msg) => json!({ "printer": p, "ok": false, "error": err_msg, "ms": ms }),
            })
            .collect();
        return (StatusCode::BAD_GATEWAY, Json(json!({ "error": summary, "results": per_job }))).into_response();
    }
    let out: Vec<Value> = results.into_iter().map(|(_, printer, r, ms)| json!({ "printer": printer, "jobId": r.unwrap_or_default(), "ms": ms })).collect();
    Json(json!({ "results": out })).into_response()
}

// ---------------- utils ----------------

fn rand_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("OS RNG");
    b
}

fn rand_hex(n: usize) -> String {
    let bytes = rand_bytes::<32>();
    bytes[..n].iter().map(|b| format!("{b:02x}")).collect()
}

fn six_digits() -> String {
    let b = rand_bytes::<4>();
    format!("{:06}", u32::from_le_bytes(b) % 1_000_000)
}

pub fn sha256_hex(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}
