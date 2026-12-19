//! CLI を解釈し、プロキシ専用スレッドと API サーバを起動する。

mod auth;
mod config;
mod exec;
mod files;
mod mcp;
mod proxy;
mod screen;
mod session;
mod ui;

use crate::config::{AppState, CliArgs, Command};
use clap::Parser;
use veil::api::App;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    let args = CliArgs::parse();
    match args.command {
        Some(Command::McpStdio(stdio_args)) => {
            if let Err(err) = mcp::stdio::run(stdio_args) {
                eprintln!("error: {err}");
                std::process::exit(1);
            }
            return;
        }
        Some(Command::Attach(attach_args)) => {
            if let Err(err) = session::client::run(attach_args) {
                eprintln!("error: {err}");
                std::process::exit(1);
            }
            return;
        }
        None => {}
    }
    let state = match AppState::from_cli(args) {
        Ok(state) => state,
        Err(err) => {
            eprintln!("error: {err}");
            std::process::exit(2);
        }
    };
    for addr in state.open_proxy_warnings() {
        let msg = format!(
            "proxy listen {addr} is not loopback and proxy authentication is disabled"
        );
        ftlog::warn!("{msg}");
        eprintln!("warning: {msg}");
    }
    eprintln!("{}", startup_banner(&state));

    let proxy_state = state.clone();
    let config = match build_config(&state) {
        Ok(config) => config,
        Err(err) => {
            eprintln!("error: {err}");
            std::process::exit(2);
        }
    };

    // on_setup は veil のワーカーが居ないメインスレッドで同期実行される。
    // ここで veil::tokio::spawn は呼ばず、専用スレッドのランタイムへ渡す（ADR-02）。
    if let Err(err) = App::new()
        .config(config)
        .state(state)
        .route_from_macros()
        .on_setup(move || proxy::install(proxy_state))
        .run()
    {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

fn startup_banner(state: &AppState) -> String {
    let mut parts = vec![format!("api={}", state.api_listen)];
    if state.tls_cert.is_some() {
        parts.push("tls=on".into());
    }
    if state.enable_socks5 {
        parts.push(format!("socks5={}", state.socks5_listen));
    }
    if state.enable_http_proxy {
        parts.push(format!("http-proxy={}", state.http_proxy_listen));
    }
    if let Some(addr) = state.unified_proxy_listen {
        parts.push(format!("unified={addr}"));
    }
    if state.enable_mcp {
        parts.push("mcp=on".into());
    }
    if state.enable_ui {
        parts.push("ui=on".into());
    }
    if state.enable_files {
        parts.push("files=on".into());
    }
    if state.enable_screen {
        parts.push("screen=on".into());
    }
    format!("bridge-shellgate {}", parts.join(" "))
}

fn build_config(state: &AppState) -> Result<veil::api::Config, String> {
    // 作業ディレクトリの config.toml は読まない。値は固定なので、配布バイナリ単体で同じ設定になる。
    let mut builder = veil::api::Config::new().builder().log_level("info");
    if let (Some(cert), Some(key)) = (&state.tls_cert, &state.tls_key) {
        builder = builder.listen(&state.api_listen).tls(cert, key);
    } else {
        builder = builder.listen_cleartext(&state.api_listen);
    }
    // コマンド実行がカーネルのサンドボックスで拒否されないよう、無効を固定する（ADR-04）。
    builder = builder
        .set_value("security.enable_seccomp", false)
        .map_err(|err| err.to_string())?
        .set_value("security.enable_landlock", false)
        .map_err(|err| err.to_string())?;
    Ok(builder.build())
}
