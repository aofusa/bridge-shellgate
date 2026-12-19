//! `bridge-shellgate attach` サブコマンド。
//! ローカル端末からリモートの永続 PTY セッション（`/api/v1/sessions/ws`）へ直接接続する。
//! `http://`・`https://` 両対応、Unix/Windows の raw 端末切替と自動リサイズ、`Ctrl+]` デタッチに対応。

use crate::config::AttachArgs;
use crate::mcp::http_client::{build_tls_config, parse_http_or_https, sync_http_post, TlsOptions};
use crate::proxy::outbound::TargetAddr;
use base64::Engine;
use rustls::pki_types::ServerName;
use rustls::{ClientConnection, StreamOwned};
use serde_json::json;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

const DETACH_BYTE: u8 = 0x1d; // Ctrl+]

enum WsTransport {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl WsTransport {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Self::Plain(s) => s.set_read_timeout(timeout),
            Self::Tls(s) => s.get_ref().set_read_timeout(timeout),
        }
    }
}

impl Read for WsTransport {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(s) => s.read(buf),
            Self::Tls(s) => s.read(buf),
        }
    }
}

impl Write for WsTransport {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(s) => s.write(buf),
            Self::Tls(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(s) => s.flush(),
            Self::Tls(s) => s.flush(),
        }
    }
}

enum ClientEvent {
    Input(Vec<u8>),
    Detach,
    StdinClosed,
}

pub fn run(args: AttachArgs) -> Result<(), String> {
    let base = args.url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("--url (または APP_URL) は必須です".into());
    }
    if args.token.is_empty() {
        return Err("--token (または APP_AUTH_TOKEN) は必須です".into());
    }
    let tls = TlsOptions {
        ca_cert_path: args.ca_cert,
        insecure: args.insecure,
    };

    let (init_cols, init_rows) = terminal_size().unwrap_or((100, 30));
    let session_id = match args.id {
        Some(id) if !id.trim().is_empty() => id.trim().to_string(),
        _ => {
            let create_url = format!("{base}/api/v1/sessions");
            let payload = json!({
                "name": args.name,
                "shell": args.shell,
                "cwd": args.cwd,
                "cols": init_cols,
                "rows": init_rows,
            })
            .to_string();
            let (status, body) =
                sync_http_post(&create_url, &args.token, &payload, Duration::from_secs(15), &tls)?;
            if !(200..300).contains(&status) {
                return Err(format!("failed to create session (HTTP {status}): {body}"));
            }
            let parsed: serde_json::Value = serde_json::from_str(&body)
                .map_err(|err| format!("invalid create response: {err}"))?;
            parsed
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .ok_or_else(|| format!("missing session id in response: {body}"))?
        }
    };

    let ws_url = format!("{base}/api/v1/sessions/ws?id={session_id}");
    let (mut transport, mut leftover) = ws_connect(&ws_url, &args.token, &tls)?;

    eprintln!("[bridge-shellgate] attached to session `{session_id}` (press Ctrl+] to detach)");

    let _raw_guard = RawTermGuard::enter();
    let _ = ws_write_frame(
        &mut transport,
        0x1,
        json!({ "type": "resize", "cols": init_cols, "rows": init_rows })
            .to_string()
            .as_bytes(),
    );

    let (tx, rx) = mpsc::channel::<ClientEvent>();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_in = Arc::clone(&stop);
    std::thread::spawn(move || {
        let mut stdin = io::stdin();
        let mut buf = [0u8; 1024];
        while !stop_in.load(Ordering::Acquire) {
            match stdin.read(&mut buf) {
                Ok(0) => {
                    let _ = tx.send(ClientEvent::StdinClosed);
                    break;
                }
                Ok(n) => {
                    if let Some(pos) = buf[..n].iter().position(|&b| b == DETACH_BYTE) {
                        if pos > 0 {
                            let _ = tx.send(ClientEvent::Input(buf[..pos].to_vec()));
                        }
                        let _ = tx.send(ClientEvent::Detach);
                        break;
                    }
                    if tx.send(ClientEvent::Input(buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });

    let _ = transport.set_read_timeout(Some(Duration::from_millis(25)));
    let mut stdout = io::stdout();
    let mut last_size = (init_cols, init_rows);
    let mut last_size_check = Instant::now();
    let mut detached = false;

    loop {
        // 1. 溜まっている入力をすべて送信
        let mut should_break = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                ClientEvent::Input(bytes) => {
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    let msg = json!({ "type": "input", "data": text }).to_string();
                    if ws_write_frame(&mut transport, 0x1, msg.as_bytes()).is_err() {
                        should_break = true;
                        break;
                    }
                }
                ClientEvent::Detach => {
                    detached = true;
                    let _ = ws_write_frame(&mut transport, 0x8, &[]);
                    should_break = true;
                    break;
                }
                ClientEvent::StdinClosed => {
                    // 非対話パイプ入力時は残りの出力を少し待ってから終了
                    let _ = ws_write_frame(&mut transport, 0x8, &[]);
                    should_break = true;
                    break;
                }
            }
        }
        if should_break {
            break;
        }

        // 2. 端末リサイズ監視（250ms 間隔）
        if last_size_check.elapsed() >= Duration::from_millis(250) {
            last_size_check = Instant::now();
            if let Some(sz) = terminal_size() {
                if sz != last_size {
                    last_size = sz;
                    let msg = json!({ "type": "resize", "cols": sz.0, "rows": sz.1 }).to_string();
                    let _ = ws_write_frame(&mut transport, 0x1, msg.as_bytes());
                }
            }
        }

        // 3. サーバからのフレームを受信
        match ws_read_frame(&mut transport, &mut leftover) {
            Ok(Some((0x1, payload))) => {
                if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&payload) {
                    match val.get("type").and_then(|v| v.as_str()) {
                        Some("output") => {
                            if let Some(data) = val.get("data").and_then(|v| v.as_str()) {
                                let _ = stdout.write_all(data.as_bytes());
                                let _ = stdout.flush();
                            }
                        }
                        Some("exit") => break,
                        Some("error") => {
                            if let Some(msg) = val.get("message").and_then(|v| v.as_str()) {
                                let _ = write!(stdout, "\r\n[error] {msg}\r\n");
                                let _ = stdout.flush();
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Some((0x9, payload))) => {
                // Ping -> Pong
                let _ = ws_write_frame(&mut transport, 0xA, &payload);
            }
            Ok(Some((0x8, _))) => break,
            Ok(Some(_)) => {}
            Ok(None) => {} // read timeout
            Err(_) => break,
        }
    }

    stop.store(true, Ordering::Release);
    drop(_raw_guard);
    if detached {
        eprintln!("\r\n[bridge-shellgate] detached from `{session_id}` (session remains alive on server)");
    } else {
        eprintln!("\r\n[bridge-shellgate] disconnected from `{session_id}`");
    }
    Ok(())
}

fn ws_connect(
    url: &str,
    token: &str,
    tls: &TlsOptions,
) -> Result<(WsTransport, Vec<u8>), String> {
    let Some((is_https, target, host_for_sni, path)) = parse_http_or_https(url) else {
        return Err("url must start with http:// or https://".into());
    };
    let addrs = match &target {
        TargetAddr::Ip(addr) => vec![*addr],
        TargetAddr::Domain(host, port) => (host.as_str(), *port)
            .to_socket_addrs()
            .map_err(|err| format!("dns failed: {err}"))?
            .collect(),
    };
    let mut tcp = None;
    let mut last_err = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, Duration::from_secs(10)) {
            Ok(s) => {
                tcp = Some(s);
                break;
            }
            Err(err) => last_err = Some(err),
        }
    }
    let tcp = tcp.ok_or_else(|| {
        format!(
            "connect failed: {}",
            last_err
                .map(|e| e.to_string())
                .unwrap_or_else(|| "no addresses".into())
        )
    })?;
    let _ = tcp.set_nodelay(true);
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(10)));

    let mut transport = if is_https {
        let cfg = build_tls_config(tls)?;
        let sni = ServerName::try_from(host_for_sni)
            .map_err(|_| "invalid TLS server name".to_string())?;
        let conn = ClientConnection::new(cfg, sni)
            .map_err(|err| format!("tls init failed: {err}"))?;
        WsTransport::Tls(Box::new(StreamOwned::new(conn, tcp)))
    } else {
        WsTransport::Plain(tcp)
    };

    let key = make_ws_key();
    let req = format!(
        "GET {path} HTTP/1.1\r\n\
         Host: {}\r\n\
         Authorization: Bearer {token}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: {key}\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n",
        target.authority()
    );
    transport
        .write_all(req.as_bytes())
        .map_err(|err| format!("ws handshake write failed: {err}"))?;
    let _ = transport.flush();

    let mut buf = Vec::with_capacity(512);
    let mut tmp = [0u8; 1024];
    let head_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > 16 * 1024 {
            return Err("ws handshake response too large".into());
        }
        let n = transport
            .read(&mut tmp)
            .map_err(|err| format!("ws handshake read failed: {err}"))?;
        if n == 0 {
            return Err("server closed during ws handshake".into());
        }
        buf.extend_from_slice(&tmp[..n]);
    };
    let leftover = buf.split_off(head_end);
    let head = String::from_utf8_lossy(&buf);
    let first_line = head.lines().next().unwrap_or("");
    if !first_line.contains(" 101 ") {
        return Err(format!("ws upgrade rejected: {first_line}"));
    }
    Ok((transport, leftover))
}

fn make_ws_key() -> String {
    let mut seed = Instant::now().elapsed().as_nanos() as u64 ^ (std::process::id() as u64);
    if let Ok(d) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        seed ^= d.as_nanos() as u64;
    }
    let mut raw = [0u8; 16];
    for chunk in raw.chunks_mut(8) {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        chunk.copy_from_slice(&seed.to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(raw)
}

pub(crate) fn encode_client_frame(opcode: u8, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 14);
    out.push(0x80 | (opcode & 0x0F));
    let len = payload.len();
    if len < 126 {
        out.push(0x80 | (len as u8));
    } else if len < 65536 {
        out.push(0x80 | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(&mask);
    for (i, &b) in payload.iter().enumerate() {
        out.push(b ^ mask[i % 4]);
    }
    out
}

fn ws_write_frame<W: Write>(w: &mut W, opcode: u8, payload: &[u8]) -> io::Result<()> {
    let seed = (Instant::now().elapsed().as_nanos() as u32) ^ std::process::id();
    let frame = encode_client_frame(opcode, payload, seed.to_le_bytes());
    w.write_all(&frame)?;
    w.flush()
}

/// 1 フレームを読み取る。タイムアウト時は `Ok(None)`。
pub(crate) fn ws_read_frame<R: Read>(
    r: &mut R,
    buf: &mut Vec<u8>,
) -> io::Result<Option<(u8, Vec<u8>)>> {
    loop {
        if let Some((opcode, payload, consumed)) = try_decode_frame(buf) {
            buf.drain(..consumed);
            return Ok(Some((opcode, payload)));
        }
        let mut tmp = [0u8; 4096];
        match r.read(&mut tmp) {
            Ok(0) => {
                return Err(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "websocket closed",
                ));
            }
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(err)
                if err.kind() == ErrorKind::WouldBlock || err.kind() == ErrorKind::TimedOut =>
            {
                return Ok(None);
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
}

pub(crate) fn try_decode_frame(buf: &[u8]) -> Option<(u8, Vec<u8>, usize)> {
    if buf.len() < 2 {
        return None;
    }
    let opcode = buf[0] & 0x0F;
    let masked = (buf[1] & 0x80) != 0;
    let len_byte = (buf[1] & 0x7F) as usize;
    let mut pos = 2usize;
    let payload_len = if len_byte < 126 {
        len_byte
    } else if len_byte == 126 {
        if buf.len() < pos + 2 {
            return None;
        }
        let n = u16::from_be_bytes([buf[pos], buf[pos + 1]]) as usize;
        pos += 2;
        n
    } else {
        if buf.len() < pos + 8 {
            return None;
        }
        let mut b = [0u8; 8];
        b.copy_from_slice(&buf[pos..pos + 8]);
        pos += 8;
        u64::from_be_bytes(b) as usize
    };
    let mask = if masked {
        if buf.len() < pos + 4 {
            return None;
        }
        let m = [buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]];
        pos += 4;
        Some(m)
    } else {
        None
    };
    if buf.len() < pos + payload_len {
        return None;
    }
    let mut payload = buf[pos..pos + payload_len].to_vec();
    if let Some(m) = mask {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= m[i % 4];
        }
    }
    Some((opcode, payload, pos + payload_len))
}

// ============================================================
// ローカル端末 raw モード & サイズ取得（Unix / Windows）
// ============================================================

#[cfg(unix)]
struct RawTermGuard {
    orig: Option<libc::termios>,
}

#[cfg(unix)]
impl RawTermGuard {
    fn enter() -> Self {
        unsafe {
            if libc::isatty(libc::STDIN_FILENO) != 1 {
                return Self { orig: None };
            }
            let mut orig: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(libc::STDIN_FILENO, &mut orig) != 0 {
                return Self { orig: None };
            }
            let mut raw = orig;
            libc::cfmakeraw(&mut raw);
            if libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw) != 0 {
                return Self { orig: None };
            }
            Self { orig: Some(orig) }
        }
    }
}

#[cfg(unix)]
impl Drop for RawTermGuard {
    fn drop(&mut self) {
        if let Some(orig) = self.orig {
            unsafe {
                let _ = libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &orig);
            }
        }
    }
}

#[cfg(unix)]
fn terminal_size() -> Option<(u16, u16)> {
    unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        if libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) == 0
            && ws.ws_col > 0
            && ws.ws_row > 0
        {
            Some((ws.ws_col, ws.ws_row))
        } else {
            None
        }
    }
}

#[cfg(windows)]
struct RawTermGuard {
    in_handle: windows_sys::Win32::Foundation::HANDLE,
    out_handle: windows_sys::Win32::Foundation::HANDLE,
    orig_in: Option<u32>,
    orig_out: Option<u32>,
}

#[cfg(windows)]
impl RawTermGuard {
    fn enter() -> Self {
        use windows_sys::Win32::System::Console::{
            GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT,
            ENABLE_PROCESSED_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, STD_INPUT_HANDLE,
            STD_OUTPUT_HANDLE,
        };
        unsafe {
            let in_handle = GetStdHandle(STD_INPUT_HANDLE);
            let out_handle = GetStdHandle(STD_OUTPUT_HANDLE);
            let mut orig_in = None;
            let mut mode_in = 0u32;
            if GetConsoleMode(in_handle, &mut mode_in) != 0 {
                orig_in = Some(mode_in);
                let raw_in = mode_in & !(ENABLE_ECHO_INPUT | ENABLE_LINE_INPUT | ENABLE_PROCESSED_INPUT);
                let _ = SetConsoleMode(in_handle, raw_in);
            }
            let mut orig_out = None;
            let mut mode_out = 0u32;
            if GetConsoleMode(out_handle, &mut mode_out) != 0 {
                orig_out = Some(mode_out);
                let _ = SetConsoleMode(out_handle, mode_out | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
            }
            Self {
                in_handle,
                out_handle,
                orig_in,
                orig_out,
            }
        }
    }
}

#[cfg(windows)]
impl Drop for RawTermGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Console::SetConsoleMode;
        unsafe {
            if let Some(m) = self.orig_in {
                let _ = SetConsoleMode(self.in_handle, m);
            }
            if let Some(m) = self.orig_out {
                let _ = SetConsoleMode(self.out_handle, m);
            }
        }
    }
}

#[cfg(windows)]
fn terminal_size() -> Option<(u16, u16)> {
    use windows_sys::Win32::System::Console::{
        GetConsoleScreenBufferInfo, GetStdHandle, CONSOLE_SCREEN_BUFFER_INFO, STD_OUTPUT_HANDLE,
    };
    unsafe {
        let out_handle = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut info: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
        if GetConsoleScreenBufferInfo(out_handle, &mut info) != 0 {
            let cols = (info.srWindow.Right - info.srWindow.Left + 1).max(1) as u16;
            let rows = (info.srWindow.Bottom - info.srWindow.Top + 1).max(1) as u16;
            Some((cols, rows))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{CliArgs, Command};
    use clap::Parser;

    #[test]
    fn websocket_frame_encode_decode_roundtrip() {
        let small = encode_client_frame(0x1, b"hello", [1, 2, 3, 4]);
        let (op, payload, consumed) = try_decode_frame(&small).unwrap();
        assert_eq!(op, 0x1);
        assert_eq!(payload, b"hello");
        assert_eq!(consumed, small.len());

        let medium_data = vec![b'x'; 512];
        let medium = encode_client_frame(0x1, &medium_data, [9, 8, 7, 6]);
        let (op, payload, consumed) = try_decode_frame(&medium).unwrap();
        assert_eq!(op, 0x1);
        assert_eq!(payload, medium_data);
        assert_eq!(consumed, medium.len());
    }

    #[test]
    fn parses_attach_subcommand() {
        let cli = CliArgs::try_parse_from([
            "bridge-shellgate",
            "attach",
            "--url",
            "https://example.local:8080",
            "--token",
            "tok",
            "--id",
            "work1",
            "--insecure",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Attach(a)) => {
                assert_eq!(a.url, "https://example.local:8080");
                assert_eq!(a.token, "tok");
                assert_eq!(a.id.as_deref(), Some("work1"));
                assert!(a.insecure);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }
}
