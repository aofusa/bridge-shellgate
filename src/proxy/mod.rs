//! 専用スレッド上の `veil::tokio` ランタイムで SOCKS5 / HTTP を受け付ける。

pub(crate) mod http;
pub(crate) mod outbound;
mod socks5;

use crate::config::AppState;
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};
use std::thread::JoinHandle;
use veil::tokio::net::{TcpListener, TcpSocket, TcpStream};
use veil::tokio::sync::Notify;

/// プロセス終了までプロキシスレッドを保持する。
static PROXY_GUARD: Mutex<Option<ProxyGuard>> = Mutex::new(None);

struct Shutdown {
    flag: AtomicBool,
    waker: Mutex<Option<Waker>>,
}

impl Shutdown {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            flag: AtomicBool::new(false),
            waker: Mutex::new(None),
        })
    }

    fn notify(&self) {
        self.flag.store(true, Ordering::Release);
        if let Some(waker) = self.waker.lock().unwrap().take() {
            waker.wake();
        }
    }
}

pub struct ProxyGuard {
    shutdown: Arc<Shutdown>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for ProxyGuard {
    fn drop(&mut self) {
        self.shutdown.notify();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// サーバ起動用。ガードはプロセス終了時まで静的に保持する。
pub fn install(state: AppState) -> Result<(), String> {
    let guard = start(state)?;
    *PROXY_GUARD.lock().unwrap() = Some(guard);
    Ok(())
}

pub fn start(state: AppState) -> Result<ProxyGuard, String> {
    let shutdown = Shutdown::new();
    if !state.proxy_enabled() {
        return Ok(ProxyGuard {
            shutdown,
            thread: None,
        });
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let shutdown_thread = Arc::clone(&shutdown);
    let thread = std::thread::Builder::new()
        .name("veil-forward-proxy".into())
        .spawn(move || thread_main(state, shutdown_thread, tx))
        .map_err(|err| format!("プロキシスレッドを起動できません: {err}"))?;
    match rx.recv() {
        Ok(Ok(())) => Ok(ProxyGuard {
            shutdown,
            thread: Some(thread),
        }),
        Ok(Err(err)) => {
            shutdown.notify();
            let _ = thread.join();
            Err(err)
        }
        Err(_) => {
            shutdown.notify();
            let _ = thread.join();
            Err("プロキシスレッドが待受前に終了しました".into())
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum ListenerKind {
    Socks5,
    Http,
    Unified,
}

fn thread_main(
    state: AppState,
    shutdown: Arc<Shutdown>,
    ready: std::sync::mpsc::Sender<Result<(), String>>,
) {
    let threads = state.proxy_threads.max(1);
    let runtime = match veil::tokio::runtime::Builder::new_multi_thread()
        .worker_threads(threads)
        .thread_name("veil-forward-worker")
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            let _ = ready.send(Err(format!("プロキシランタイムを作成できません: {err}")));
            return;
        }
    };

    let specs = listen_specs(&state);
    if specs.is_empty() {
        let _ = ready.send(Ok(()));
        return;
    }

    // このスレッドはまだランタイムに入っていない。spawn はワーカーへ配られる。
    // veil::tokio の I/O は作ったスレッドに固定されるため、bind と accept はワーカー上で行う。
    // Unix は SO_REUSEPORT でワーカー数分のリスナーを張る。Windows は SO_REUSEPORT が無いため
    // アドレスごとに 1 リスナーだけを張り、accept した接続をランタイムへ spawn する。
    let state = Arc::new(state);
    #[cfg(unix)]
    let listeners_per_spec = threads;
    #[cfg(not(unix))]
    let listeners_per_spec = 1usize;
    let total = specs.len() * listeners_per_spec;
    let (tx, rx) = std::sync::mpsc::channel();
    let go = Arc::new(Notify::new());
    for _ in 0..listeners_per_spec {
        for (addr, kind) in &specs {
            let tx = tx.clone();
            let go = Arc::clone(&go);
            let state = Arc::clone(&state);
            let shutdown = Arc::clone(&shutdown);
            let addr = *addr;
            let kind = *kind;
            runtime.spawn(async move {
                match bind_listener(addr) {
                    Ok(listener) => {
                        let wait = Arc::clone(&go).notified_owned();
                        let _ = tx.send(Ok(()));
                        wait.await;
                        if shutdown.flag.load(Ordering::Acquire) {
                            return;
                        }
                        accept_loop(listener, kind, state, shutdown).await;
                    }
                    Err(err) => {
                        let _ = tx.send(Err(format!("{addr} を待ち受けできません: {err}")));
                    }
                }
            });
        }
    }
    drop(tx);

    let mut failure = None;
    for _ in 0..total {
        match rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                if failure.is_none() {
                    failure = Some(err);
                }
            }
            Err(_) => {
                if failure.is_none() {
                    failure = Some("プロキシの待受タスクが途中で終了しました".into());
                }
            }
        }
    }
    if let Some(err) = failure {
        shutdown.notify();
        go.notify_waiters();
        drop(runtime);
        let _ = ready.send(Err(err));
        return;
    }

    go.notify_waiters();
    let _ = ready.send(Ok(()));
    runtime.block_on(wait_shutdown(shutdown));
}

fn listen_specs(state: &AppState) -> Vec<(SocketAddr, ListenerKind)> {
    let mut specs = Vec::new();
    if state.enable_socks5 {
        specs.push((state.socks5_listen, ListenerKind::Socks5));
    }
    if state.enable_http_proxy {
        specs.push((state.http_proxy_listen, ListenerKind::Http));
    }
    if let Some(addr) = state.unified_proxy_listen {
        specs.push((addr, ListenerKind::Unified));
    }
    specs
}

fn bind_listener(addr: SocketAddr) -> io::Result<TcpListener> {
    let socket = if addr.is_ipv4() {
        TcpSocket::new_v4()?
    } else {
        TcpSocket::new_v6()?
    };
    socket.set_reuseaddr(true)?;
    #[cfg(unix)]
    socket.set_reuseport(true)?;
    socket.bind(addr)?;
    socket.listen(1024)
}

async fn accept_loop(
    listener: TcpListener,
    kind: ListenerKind,
    state: Arc<AppState>,
    shutdown: Arc<Shutdown>,
) {
    loop {
        if shutdown.flag.load(Ordering::Acquire) {
            break;
        }
        match listener.accept().await {
            Ok((sock, _)) => {
                let state = Arc::clone(&state);
                let shutdown = Arc::clone(&shutdown);
                veil::tokio::spawn(async move {
                    if shutdown.flag.load(Ordering::Acquire) {
                        return;
                    }
                    dispatch(sock, kind, state).await;
                });
            }
            Err(_) => {
                if shutdown.flag.load(Ordering::Acquire) {
                    break;
                }
                veil::tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        }
    }
}

async fn dispatch(sock: TcpStream, kind: ListenerKind, state: Arc<AppState>) {
    let _ = sock.set_nodelay(true);
    match kind {
        ListenerKind::Socks5 => socks5::handle(sock, state).await,
        ListenerKind::Http => http::handle(sock, state).await,
        ListenerKind::Unified => dispatch_unified(sock, state).await,
    }
}

async fn dispatch_unified(sock: TcpStream, state: Arc<AppState>) {
    let mut byte = [0u8; 1];
    let peeked = if state.proxy_idle_timeout.is_zero() {
        sock.peek(&mut byte).await
    } else {
        match veil::tokio::time::timeout(state.proxy_idle_timeout, sock.peek(&mut byte)).await {
            Ok(result) => result,
            Err(_) => return,
        }
    };
    match peeked {
        Ok(1) if byte[0] == 0x05 && state.enable_socks5 => socks5::handle(sock, state).await,
        Ok(1) if byte[0] != 0x05 && is_http_lead(byte[0]) && state.enable_http_proxy => {
            http::handle(sock, state).await
        }
        _ => {}
    }
}

fn is_http_lead(byte: u8) -> bool {
    byte.is_ascii() && !byte.is_ascii_control()
}

async fn wait_shutdown(shutdown: Arc<Shutdown>) {
    std::future::poll_fn(|cx| {
        if shutdown.flag.load(Ordering::Acquire) {
            return Poll::Ready(());
        }
        *shutdown.waker.lock().unwrap() = Some(cx.waker().clone());
        if shutdown.flag.load(Ordering::Acquire) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AppState, EgressAcl};
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, SocketAddr, TcpListener as StdListener, TcpStream as StdStream};
    use std::time::Duration;

    struct Echo {
        addr: SocketAddr,
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl Echo {
        fn start() -> Self {
            let listener = StdListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            listener.set_nonblocking(true).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let flag = Arc::clone(&stop);
            let thread = std::thread::spawn(move || {
                while !flag.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((sock, _)) => {
                            std::thread::spawn(move || serve_one(sock));
                        }
                        Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                addr,
                stop,
                thread: Some(thread),
            }
        }
    }

    impl Drop for Echo {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn serve_one(mut sock: StdStream) {
        let _ = sock.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = sock.set_write_timeout(Some(Duration::from_secs(2)));
        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        while buf.len() < 16 * 1024 {
            match sock.read(&mut tmp) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&tmp[..n]);
                    let http = buf.starts_with(b"GET ")
                        || buf.starts_with(b"POST ")
                        || buf.starts_with(b"HEAD ");
                    if http && buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                    if !http {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        if buf.starts_with(b"GET ") || buf.starts_with(b"POST ") || buf.starts_with(b"HEAD ") {
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                buf.len()
            );
            let _ = sock.write_all(header.as_bytes());
            let _ = sock.write_all(&buf);
        } else if !buf.is_empty() {
            let _ = sock.write_all(&buf);
        }
    }

    fn free_port() -> u16 {
        StdListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    fn state(
        socks: Option<SocketAddr>,
        http: Option<SocketAddr>,
        unified: Option<SocketAddr>,
        deny: &[&str],
        user: Option<&str>,
    ) -> AppState {
        let enable_socks5 = socks.is_some() || unified.is_some();
        let enable_http = http.is_some() || unified.is_some();
        AppState {
            api_listen: "127.0.0.1:9".into(),
            tls_cert: None,
            tls_key: None,
            enable_socks5,
            socks5_listen: socks.unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], free_port()))),
            enable_http_proxy: enable_http,
            http_proxy_listen: http
                .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], free_port()))),
            unified_proxy_listen: unified,
            proxy_threads: 2,
            auth_token: "secret".into(),
            proxy_user: user.map(str::to_string),
            proxy_pass: user.map(|_| "pw".to_string()),
            acl: EgressAcl::parse(
                &[],
                &deny
                    .iter()
                    .map(|item| (*item).to_string())
                    .collect::<Vec<_>>(),
            )
            .unwrap(),
            allow_shell: false,
            pty_env_mode: crate::config::PtyEnvMode::Clean,
            enable_mcp: true,
            enable_ui: true,
            enable_files: false,
            files_root: None,
            max_file_bytes: 104_857_600,
            enable_screen: false,
            screen_min_interval_ms: 200,
            screen_default_quality: 70,
            screen_default_scale: 75,
            exec_timeout_secs: 5,
            max_output_bytes: 4096,
            proxy_connect_timeout: Duration::from_secs(2),
            proxy_idle_timeout: Duration::from_secs(3),
        }
    }

    fn dial(addr: SocketAddr) -> StdStream {
        let sock = StdStream::connect_timeout(&addr, Duration::from_secs(3)).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        sock.set_write_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        sock
    }

    fn socks_ipv4(ip: Ipv4Addr, port: u16) -> Vec<u8> {
        let mut body = vec![0x05, 0x01, 0x00, 0x01];
        body.extend_from_slice(&ip.octets());
        body.extend_from_slice(&port.to_be_bytes());
        body
    }

    fn socks_domain(host: &str, port: u16) -> Vec<u8> {
        let mut body = vec![0x05, 0x01, 0x00, 0x03, host.len() as u8];
        body.extend_from_slice(host.as_bytes());
        body.extend_from_slice(&port.to_be_bytes());
        body
    }

    fn read_rep(sock: &mut StdStream) -> u8 {
        let mut head = [0u8; 4];
        sock.read_exact(&mut head).unwrap();
        let rest = match head[3] {
            0x01 => 6,
            0x04 => 18,
            0x03 => {
                let mut len = [0u8; 1];
                sock.read_exact(&mut len).unwrap();
                len[0] as usize + 2
            }
            _ => 0,
        };
        if rest > 0 {
            let mut body = vec![0u8; rest];
            sock.read_exact(&mut body).unwrap();
        }
        head[1]
    }

    fn socks_hello(sock: &mut StdStream) {
        sock.write_all(&[0x05, 0x01, 0x00]).unwrap();
        let mut greet = [0u8; 2];
        sock.read_exact(&mut greet).unwrap();
        assert_eq!(greet, [0x05, 0x00]);
    }

    fn expect_echo(sock: &mut StdStream) {
        sock.write_all(b"ping\n").unwrap();
        let mut buf = [0u8; 5];
        sock.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"ping\n");
    }

    fn read_until(sock: &mut StdStream, marker: &[u8]) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 512];
        while !buf.windows(marker.len()).any(|w| w == marker) {
            let n = sock.read(&mut tmp).unwrap();
            assert!(n > 0, "connection closed before headers");
            buf.extend_from_slice(&tmp[..n]);
        }
        buf
    }

    #[test]
    fn forward_proxy_relays_and_applies_acl() {
        let echo = Echo::start();
        let socks_addr = SocketAddr::from(([127, 0, 0, 1], free_port()));
        let http_addr = SocketAddr::from(([127, 0, 0, 1], free_port()));
        let guard = start(state(Some(socks_addr), Some(http_addr), None, &[], None)).unwrap();

        let mut ipv4 = dial(socks_addr);
        socks_hello(&mut ipv4);
        ipv4.write_all(&socks_ipv4(Ipv4Addr::LOCALHOST, echo.addr.port()))
            .unwrap();
        assert_eq!(read_rep(&mut ipv4), 0x00);
        expect_echo(&mut ipv4);

        let mut domain = dial(socks_addr);
        socks_hello(&mut domain);
        domain
            .write_all(&socks_domain("localhost", echo.addr.port()))
            .unwrap();
        assert_eq!(read_rep(&mut domain), 0x00);
        expect_echo(&mut domain);

        let mut connect = dial(http_addr);
        let connect_req = format!(
            "CONNECT 127.0.0.1:{} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
            echo.addr.port(),
            echo.addr.port()
        );
        connect.write_all(connect_req.as_bytes()).unwrap();
        let established = read_until(&mut connect, b"\r\n\r\n");
        let established = String::from_utf8_lossy(&established);
        assert!(established.starts_with("HTTP/1.1 200"), "{established}");
        expect_echo(&mut connect);

        let mut plain = dial(http_addr);
        let absolute = format!(
            "GET http://127.0.0.1:{port}/hello?x=1 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nProxy-Authorization: Basic bm9wZTpub3Bl\r\nProxy-Connection: keep-alive\r\n\r\n",
            port = echo.addr.port()
        );
        plain.write_all(absolute.as_bytes()).unwrap();
        let head = read_until(&mut plain, b"\r\n\r\n");
        let head_text = String::from_utf8_lossy(&head);
        assert!(head_text.starts_with("HTTP/1.1 200"), "{head_text}");
        let length = head_text
            .lines()
            .find_map(|line| {
                line.split_once(':').and_then(|(name, value)| {
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
            })
            .unwrap();
        let mut body = vec![0u8; length];
        // read_until はヘッダ終端までしか保証しない。終端以降が同じ read に含まれる。
        let header_end = head.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        let carried = head.len() - header_end;
        body[..carried].copy_from_slice(&head[header_end..]);
        if carried < length {
            plain.read_exact(&mut body[carried..]).unwrap();
        }
        let body = String::from_utf8_lossy(&body);
        assert!(body.contains("GET /hello?x=1 HTTP/1.1"), "{body}");
        assert!(body.contains("Connection: close"), "{body}");
        assert!(
            !body.to_ascii_lowercase().contains("proxy-authorization"),
            "{body}"
        );
        assert!(
            !body.to_ascii_lowercase().contains("proxy-connection"),
            "{body}"
        );

        drop(guard);

        let denied_addr = SocketAddr::from(([127, 0, 0, 1], free_port()));
        let denied = start(state(Some(denied_addr), None, None, &["127.0.0.0/8"], None)).unwrap();
        let mut blocked = dial(denied_addr);
        socks_hello(&mut blocked);
        blocked
            .write_all(&socks_ipv4(Ipv4Addr::LOCALHOST, echo.addr.port()))
            .unwrap();
        assert_eq!(read_rep(&mut blocked), 0x02);
        drop(denied);

        let auth_addr = SocketAddr::from(([127, 0, 0, 1], free_port()));
        let authed = start(state(Some(auth_addr), None, None, &[], Some("user"))).unwrap();
        let mut no_method = dial(auth_addr);
        no_method.write_all(&[0x05, 0x01, 0x00]).unwrap();
        let mut chosen = [0u8; 2];
        no_method.read_exact(&mut chosen).unwrap();
        assert_eq!(chosen, [0x05, 0xFF]);

        let mut bad_pass = dial(auth_addr);
        bad_pass.write_all(&[0x05, 0x01, 0x02]).unwrap();
        bad_pass.read_exact(&mut chosen).unwrap();
        assert_eq!(chosen, [0x05, 0x02]);
        bad_pass
            .write_all(&[0x01, 4, b'u', b's', b'e', b'r', 4, b'n', b'o', b'p', b'e'])
            .unwrap();
        let mut auth_rep = [0u8; 2];
        bad_pass.read_exact(&mut auth_rep).unwrap();
        assert_eq!(auth_rep, [0x01, 0x01]);
        drop(authed);

        let unified_addr = SocketAddr::from(([127, 0, 0, 1], free_port()));
        let unified = start(state(None, None, Some(unified_addr), &[], None)).unwrap();
        let mut sniffed = dial(unified_addr);
        socks_hello(&mut sniffed);
        sniffed
            .write_all(&socks_ipv4(Ipv4Addr::LOCALHOST, echo.addr.port()))
            .unwrap();
        assert_eq!(read_rep(&mut sniffed), 0x00);
        expect_echo(&mut sniffed);
        drop(unified);
    }
}
