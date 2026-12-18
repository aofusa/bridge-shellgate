//! サーバ側 DNS 解決、宛先 ACL、上流接続、全二重リレー。

use crate::config::EgressAcl;
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use veil::tokio::io::{copy_bidirectional, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use veil::tokio::net::{lookup_host, TcpStream};
use veil::tokio::time::timeout;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetAddr {
    Ip(SocketAddr),
    Domain(String, u16),
}

impl TargetAddr {
    pub fn authority(&self) -> String {
        match self {
            Self::Ip(addr) => addr.to_string(),
            Self::Domain(host, port) => format!("{host}:{port}"),
        }
    }
}

#[derive(Debug)]
pub enum ProxyError {
    DnsFailed(io::Error),
    Forbidden,
    ConnectionRefused(io::Error),
    TimedOut,
    Io(io::Error),
}

impl std::fmt::Display for ProxyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DnsFailed(err) => write!(f, "dns failed: {err}"),
            Self::Forbidden => f.write_str("forbidden"),
            Self::ConnectionRefused(err) => write!(f, "connection refused: {err}"),
            Self::TimedOut => f.write_str("timed out"),
            Self::Io(err) => write!(f, "io: {err}"),
        }
    }
}

impl ProxyError {
    pub fn socks_rep(&self) -> u8 {
        match self {
            Self::Forbidden => 0x02,
            Self::DnsFailed(_) | Self::TimedOut => 0x04,
            Self::ConnectionRefused(_) => 0x05,
            Self::Io(_) => 0x01,
        }
    }

    pub fn http_status(&self) -> (u16, &'static str) {
        match self {
            Self::Forbidden => (403, "Forbidden"),
            Self::TimedOut => (504, "Gateway Timeout"),
            Self::DnsFailed(_) | Self::ConnectionRefused(_) | Self::Io(_) => (502, "Bad Gateway"),
        }
    }
}

pub async fn resolve_and_connect(
    target: TargetAddr,
    acl: &EgressAcl,
    connect_timeout: Duration,
) -> Result<(TcpStream, SocketAddr), ProxyError> {
    let addrs = match target {
        TargetAddr::Ip(addr) => vec![addr],
        TargetAddr::Domain(host, port) => match lookup_host((host, port)).await {
            Ok(iter) => iter.collect::<Vec<_>>(),
            Err(err) => return Err(ProxyError::DnsFailed(err)),
        },
    };
    if addrs.is_empty() {
        return Err(ProxyError::DnsFailed(io::Error::new(
            io::ErrorKind::NotFound,
            "name resolved to no addresses",
        )));
    }
    let allowed: Vec<SocketAddr> = addrs
        .into_iter()
        .filter(|addr| acl.check(addr.ip()))
        .collect();
    if allowed.is_empty() {
        return Err(ProxyError::Forbidden);
    }

    let mut last = ProxyError::Io(io::Error::new(
        io::ErrorKind::AddrNotAvailable,
        "no destination address",
    ));
    for addr in allowed {
        match connect_one(addr, connect_timeout).await {
            Ok(stream) => return Ok((stream, addr)),
            Err(err) => last = err,
        }
    }
    Err(last)
}

async fn connect_one(addr: SocketAddr, connect_timeout: Duration) -> Result<TcpStream, ProxyError> {
    let connect = TcpStream::connect(addr);
    let connected = if connect_timeout.is_zero() {
        connect.await.map_err(map_connect_error)?
    } else {
        match timeout(connect_timeout, connect).await {
            Ok(Ok(stream)) => stream,
            Ok(Err(err)) => return Err(map_connect_error(err)),
            Err(_) => return Err(ProxyError::TimedOut),
        }
    };
    let _ = connected.set_nodelay(true);
    Ok(connected)
}

fn map_connect_error(err: io::Error) -> ProxyError {
    if err.kind() == io::ErrorKind::ConnectionRefused {
        ProxyError::ConnectionRefused(err)
    } else if err.kind() == io::ErrorKind::TimedOut {
        ProxyError::TimedOut
    } else {
        ProxyError::Io(err)
    }
}

pub async fn relay_bidirectional(
    mut client: TcpStream,
    mut upstream: TcpStream,
    idle: Duration,
) -> Result<(), ProxyError> {
    if idle.is_zero() {
        copy_bidirectional(&mut client, &mut upstream)
            .await
            .map(|_| ())
            .map_err(ProxyError::Io)?;
        return Ok(());
    }
    relay_with_idle(client, upstream, idle).await
}

/// どちらかの方向にバイトが流れるたびに期限を延ばす。
async fn relay_with_idle(
    client: TcpStream,
    upstream: TcpStream,
    idle: Duration,
) -> Result<(), ProxyError> {
    let (client_read, client_write) = client.into_split();
    let (upstream_read, upstream_write) = upstream.into_split();
    let activity = Activity::new();
    let client_to_upstream =
        copy_with_idle(client_read, upstream_write, idle, Arc::clone(&activity));
    let upstream_to_client = copy_with_idle(upstream_read, client_write, idle, activity);
    let (left, right) = futures::future::join(client_to_upstream, upstream_to_client).await;
    left?;
    right?;
    Ok(())
}

struct Activity {
    start: Instant,
    last_ms: AtomicU64,
}

impl Activity {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            start: Instant::now(),
            last_ms: AtomicU64::new(0),
        })
    }

    fn bump(&self) {
        self.last_ms
            .store(self.start.elapsed().as_millis() as u64, Ordering::Relaxed);
    }

    fn idle_for(&self) -> Duration {
        let now = self.start.elapsed().as_millis() as u64;
        let last = self.last_ms.load(Ordering::Relaxed);
        Duration::from_millis(now.saturating_sub(last))
    }
}

async fn copy_with_idle<R, W>(
    mut reader: R,
    mut writer: W,
    idle: Duration,
    activity: Arc<Activity>,
) -> Result<(), ProxyError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buf = vec![0u8; 8192];
    loop {
        let remaining = match idle.checked_sub(activity.idle_for()) {
            Some(left) if !left.is_zero() => left,
            _ => return Err(ProxyError::TimedOut),
        };
        let read = match timeout(remaining, reader.read(&mut buf)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => n,
            Ok(Err(err)) => return Err(ProxyError::Io(err)),
            Err(_) => {
                if activity.idle_for() >= idle {
                    return Err(ProxyError::TimedOut);
                }
                continue;
            }
        };
        activity.bump();
        let remaining = match idle.checked_sub(activity.idle_for()) {
            Some(left) if !left.is_zero() => left,
            _ => return Err(ProxyError::TimedOut),
        };
        match timeout(remaining, writer.write_all(&buf[..read])).await {
            Ok(Ok(())) => activity.bump(),
            Ok(Err(err)) => return Err(ProxyError::Io(err)),
            Err(_) => return Err(ProxyError::TimedOut),
        }
    }
    writer.shutdown().await.map_err(ProxyError::Io)?;
    Ok(())
}

pub async fn write_all_timeout(
    stream: &mut TcpStream,
    bytes: &[u8],
    idle: Duration,
) -> Result<(), ProxyError> {
    if bytes.is_empty() {
        return Ok(());
    }
    if idle.is_zero() {
        return stream.write_all(bytes).await.map_err(ProxyError::Io);
    }
    match timeout(idle, stream.write_all(bytes)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(err)) => Err(ProxyError::Io(err)),
        Err(_) => Err(ProxyError::TimedOut),
    }
}
