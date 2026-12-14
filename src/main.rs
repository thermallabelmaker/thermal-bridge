// No console window on Windows: it runs quietly in the background.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::sync::Arc;
use thermal_bridge::{autostart, config, printers::SystemBackend, prompt, router, App, Options, DEFAULT_PORT, VERSION};

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let mut port = DEFAULT_PORT;
    let mut extra = Vec::new();
    let mut cfg_path = config::default_path();
    let mut no_autostart = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--port" => port = args.next().and_then(|v| v.parse().ok()).unwrap_or(DEFAULT_PORT),
            // For local development only, e.g. --allow-origin http://localhost:3000
            "--allow-origin" => extra.extend(args.next()),
            "--config" => cfg_path = args.next().map(Into::into),
            "--version" | "-V" => return println!("thermal-bridge {VERSION}"),
            "--uninstall" => return println!("{}", autostart::uninstall().unwrap_or_else(|e| e)),
            "--no-autostart" => no_autostart = true,
            "--help" | "-h" => {
                return println!(
                    "ThermalBridge {VERSION}: silent label printing for thermallabelmaker.com\n\n  --port <n>            listen port (default {DEFAULT_PORT}, loopback only)\n  --allow-origin <url>  also accept this site (development)\n  --config <file>       config file (default: {})\n  --no-autostart        don't add ThermalBridge to login items\n  --uninstall           remove ThermalBridge from login items\n",
                    config::default_path().map(|p| p.display().to_string()).unwrap_or_default()
                )
            }
            other => eprintln!("ignoring unknown argument {other}"),
        }
    }
    // First run: register to start at login so silent printing keeps working after a reboot.
    if !no_autostart && cfg_path.as_ref().is_some_and(|p| !p.exists()) {
        match autostart::install() {
            Ok(m) => println!("{m}"),
            Err(e) => eprintln!("Couldn't add to login items: {e}"),
        }
        if let Some(p) = &cfg_path {
            let _ = config::save(p, &config::Config::default());
        }
    }
    let app = App::new(Options {
        port,
        cfg_path,
        extra_origins: extra,
        backend: Arc::new(SystemBackend),
        prompter: Arc::new(|origin, code| Box::pin(prompt::ask(origin, code))),
    });
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("ThermalBridge: can't listen on 127.0.0.1:{port} ({e}). Is it already running?");
            std::process::exit(1);
        }
    };
    println!("ThermalBridge {VERSION} listening on http://127.0.0.1:{port}");
    axum::serve(listener, router(app))
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("server error");
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            sig.recv().await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
