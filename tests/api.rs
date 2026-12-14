use axum::{body::Body, http::Request, Router};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use thermal_bridge::{
    printers::{Backend, Job, Printer},
    router, App, Options,
};
use tower::ServiceExt;

const SITE: &str = "https://thermallabelmaker.com";

#[derive(Default)]
struct Mock {
    sent: Mutex<Vec<(String, usize, u32)>>,
}
impl Backend for Mock {
    fn list(&self) -> Result<Vec<Printer>, String> {
        Ok(vec![
            Printer { name: "Rollo".into(), kind: "cups", is_default: true, status: Some("ready".into()) },
            Printer { name: "Zebra".into(), kind: "cups", is_default: false, status: Some("ready".into()) },
        ])
    }
    fn send(&self, printer: &str, job: &Job) -> Result<String, String> {
        self.sent.lock().unwrap().push((printer.into(), job.data.len(), job.copies));
        Ok("job-1".into())
    }
}

fn app(allow: Option<bool>) -> (Router, Arc<Mock>, Arc<App>) {
    let mock = Arc::new(Mock::default());
    let a = App::new(Options {
        port: 17420,
        cfg_path: None,
        extra_origins: vec![],
        backend: mock.clone(),
        prompter: Arc::new(move |_o, _c| Box::pin(async move { allow })),
    });
    (router(a.clone()), mock, a)
}

async fn call(r: &Router, method: &str, path: &str, origin: Option<&str>, host: &str, token: Option<&str>, body: Option<Value>) -> (u16, Value) {
    let mut b = Request::builder().method(method).uri(path).header("host", host);
    if let Some(o) = origin {
        b = b.header("origin", o);
    }
    if let Some(t) = token {
        b = b.header("x-bridge-token", t);
    }
    let req = match body {
        Some(v) => b.header("content-type", "application/json").body(Body::from(v.to_string())).unwrap(),
        None => b.body(Body::empty()).unwrap(),
    };
    let res = r.clone().oneshot(req).await.unwrap();
    let status = res.status().as_u16();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

const H: &str = "127.0.0.1:17420";

async fn pair(r: &Router) -> String {
    let (s, v) = call(r, "POST", "/v1/pair", Some(SITE), H, None, Some(json!({"client":"test"}))).await;
    assert_eq!(s, 200, "{v}");
    let id = v["requestId"].as_str().unwrap().to_string();
    let (s, v) = call(r, "POST", "/v1/pair/wait", Some(SITE), H, None, Some(json!({"requestId": id}))).await;
    assert_eq!(s, 200, "{v}");
    v["token"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn rejects_foreign_origin_and_missing_origin() {
    let (r, _, _) = app(Some(true));
    assert_eq!(call(&r, "GET", "/v1/status", Some("https://evil.example"), H, None, None).await.0, 403);
    assert_eq!(call(&r, "GET", "/v1/status", None, H, None, None).await.0, 403);
    assert_eq!(call(&r, "POST", "/v1/pair", Some("https://evil.example"), H, None, Some(json!({}))).await.0, 403);
    assert_eq!(call(&r, "GET", "/v1/status", Some(SITE), H, None, None).await.0, 200);
}

#[tokio::test]
async fn rejects_dns_rebinding_host() {
    let (r, _, _) = app(Some(true));
    assert_eq!(call(&r, "GET", "/v1/status", Some(SITE), "attacker.example:17420", None, None).await.0, 403);
    assert_eq!(call(&r, "GET", "/v1/status", Some(SITE), "localhost:17420", None, None).await.0, 200);
}

#[tokio::test]
async fn preflight_allows_private_network() {
    let (r, _, _) = app(Some(true));
    let req = Request::builder()
        .method("OPTIONS")
        .uri("/v1/print")
        .header("host", H)
        .header("origin", SITE)
        .header("access-control-request-private-network", "true")
        .body(Body::empty())
        .unwrap();
    let res = r.oneshot(req).await.unwrap();
    assert_eq!(res.status().as_u16(), 204);
    assert_eq!(res.headers()["access-control-allow-private-network"], "true");
    assert_eq!(res.headers()["access-control-allow-origin"], SITE);
}

#[tokio::test]
async fn token_required_for_printing() {
    let (r, _, _) = app(Some(true));
    assert_eq!(call(&r, "GET", "/v1/printers", Some(SITE), H, None, None).await.0, 401);
    assert_eq!(call(&r, "GET", "/v1/printers", Some(SITE), H, Some("deadbeef"), None).await.0, 401);
    let token = pair(&r).await;
    let (s, v) = call(&r, "GET", "/v1/printers", Some(SITE), H, Some(&token), None).await;
    assert_eq!(s, 200);
    assert_eq!(v["printers"].as_array().unwrap().len(), 2);
    let (_, st) = call(&r, "GET", "/v1/status", Some(SITE), H, Some(&token), None).await;
    assert_eq!(st["tokenValid"], true);
    assert_eq!(st["paired"], true);
    assert_eq!(call(&r, "POST", "/v1/unpair", Some(SITE), H, Some(&token), None).await.0, 200);
    assert_eq!(call(&r, "GET", "/v1/printers", Some(SITE), H, Some(&token), None).await.0, 401);
    let (_, st2) = call(&r, "GET", "/v1/status", Some(SITE), H, Some(&token), None).await;
    assert_eq!(st2["paired"], false);
}

#[tokio::test]
async fn denied_pairing_issues_no_token() {
    let (r, _, _) = app(Some(false));
    let (_, v) = call(&r, "POST", "/v1/pair", Some(SITE), H, None, Some(json!({}))).await;
    let (s, _) = call(&r, "POST", "/v1/pair/wait", Some(SITE), H, None, Some(json!({"requestId": v["requestId"]}))).await;
    assert_eq!(s, 403);
}

#[tokio::test]
async fn confirm_page_needs_nonce() {
    let (r, _, _) = app(None);
    let (_, v) = call(&r, "POST", "/v1/pair", Some(SITE), H, None, Some(json!({}))).await;
    let id = v["requestId"].as_str().unwrap();
    let req = Request::builder()
        .method("POST")
        .uri(format!("/pair/confirm/{id}"))
        .header("host", H)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from("n=wrong&allow=1"))
        .unwrap();
    assert_eq!(r.clone().oneshot(req).await.unwrap().status().as_u16(), 403);
}

#[tokio::test]
async fn routes_by_size_across_two_printers() {
    let (r, mock, _) = app(Some(true));
    let token = pair(&r).await;
    let rules = json!({"rules":[
        {"id":"a","label":"FNSKU","matchWidthIn":2,"matchHeightIn":1,"toleranceIn":0.1,"targetPrinterName":"Rollo","protocol":"zpl","dpi":203,"bwrDots":0,"offsetDots":{"x":0,"y":0}},
        {"id":"b","label":"Box","matchWidthIn":4,"matchHeightIn":6,"toleranceIn":0.1,"targetPrinterName":"Zebra","protocol":"zpl","dpi":203,"bwrDots":0,"offsetDots":{"x":0,"y":0}}
    ]});
    assert_eq!(call(&r, "PUT", "/v1/routes", Some(SITE), H, Some(&token), Some(rules)).await.0, 200);
    let zpl = "XlhBXlha"; // ^XA^XZ
    let jobs = json!({"jobs":[
        {"widthIn":2,"heightIn":1,"format":"zpl","data":zpl,"copies":3},
        {"widthIn":6,"heightIn":4,"format":"zpl","data":zpl}
    ]});
    let (s, v) = call(&r, "POST", "/v1/print", Some(SITE), H, Some(&token), Some(jobs)).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["results"][0]["printer"], "Rollo");
    assert_eq!(v["results"][1]["printer"], "Zebra"); // rotated match
    let sent = mock.sent.lock().unwrap();
    assert!(sent.contains(&("Rollo".into(), 6, 3)));
}

#[tokio::test]
async fn rejects_unknown_printer_and_bad_rules() {
    let (r, _, _) = app(Some(true));
    let token = pair(&r).await;
    let bad = json!({"rules":[{"id":"x","label":"x","matchWidthIn":2,"matchHeightIn":1,"toleranceIn":0.1,"targetPrinterName":"Rollo","protocol":"lpr","dpi":203}]});
    assert_eq!(call(&r, "PUT", "/v1/routes", Some(SITE), H, Some(&token), Some(bad)).await.0, 400);
    let job = json!({"jobs":[{"widthIn":2,"heightIn":1,"format":"zpl","data":"XlhBXlha","printer":"-oEvil"}]});
    assert_eq!(call(&r, "POST", "/v1/print", Some(SITE), H, Some(&token), Some(job)).await.0, 422);
    let pdf = json!({"jobs":[{"widthIn":2,"heightIn":1,"format":"pdf","data":"XlhBXlha"}]});
    assert_eq!(call(&r, "POST", "/v1/print", Some(SITE), H, Some(&token), Some(pdf)).await.0, 400);
}

#[tokio::test]
async fn tcp_printer_ssrf_guards_only_allow_rfc1918_and_9100_range() {
    let (r, _, _) = app(Some(true));
    let token = pair(&r).await;
    // Reject loopback, cloud IMDS link-local, public IPs, localhost, and non-printer ports.
    for (host, port) in [
        ("127.0.0.1", 9100),
        ("localhost", 9100),
        ("169.254.169.254", 9100),
        ("8.8.8.8", 9100),
        ("192.168.1.50", 80),
        ("192.168.1.50", 22),
    ] {
        let bad = json!({"printers":[{"name":"Bad","host":host,"port":port}]});
        assert_eq!(
            call(&r, "PUT", "/v1/tcp-printers", Some(SITE), H, Some(&token), Some(bad)).await.0,
            400,
            "expected 400 for {host}:{port}"
        );
    }
    // Accept valid RFC1918 private LAN IP on port 9100.
    let good = json!({"printers":[{"name":"Warehouse ZT411","host":"192.168.1.50","port":9100}]});
    assert_eq!(call(&r, "PUT", "/v1/tcp-printers", Some(SITE), H, Some(&token), Some(good)).await.0, 200);
}
