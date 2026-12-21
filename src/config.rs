//! CLI、共有状態、宛先 ACL。

use clap::{Args, Parser, Subcommand, ValueEnum};
use ipnet::IpNet;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

/// 永続 PTY セッションの環境変数初期化モード。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum PtyEnvMode {
    /// GUI 端末や SSH ログインと同様に、親シェルの汚染を遮断したクリーン環境で起動する（既定）。
    #[default]
    Clean,
    /// 親プロセスの環境変数を継承しつつ、マルチプレクサ系およびサーバ機密変数を除去する。
    Inherit,
}

/// サブコマンド。省略時はサーバモードで起動する。
#[derive(Debug, Clone, Subcommand)]
pub enum Command {
    /// ローカルの stdio MCP クライアントとリモートの /mcp エンドポイントを中継する。
    McpStdio(McpStdioArgs),
    /// リモートサーバ上の永続 PTY セッションへターミナルから直接接続する（Ctrl+] でデタッチ）。
    Attach(AttachArgs),
}

/// `attach` サブコマンドの引数。
#[derive(Debug, Clone, Args)]
pub struct AttachArgs {
    /// 接続先サーバのベース URL（例: http://127.0.0.1:8080 または https://...）。
    #[arg(long, env = "APP_URL")]
    pub url: String,

    /// API の Bearer トークン。
    #[arg(long, env = "APP_AUTH_TOKEN")]
    pub token: String,

    /// 接続する既存セッション ID（省略時は新規作成）。
    #[arg(long)]
    pub id: Option<String>,

    /// 新規作成時のセッション名（`--id` 省略時）。
    #[arg(long)]
    pub name: Option<String>,

    /// 新規作成時のシェル指定（任意）。
    #[arg(long)]
    pub shell: Option<String>,

    /// 新規作成時の作業ディレクトリ（任意）。
    #[arg(long)]
    pub cwd: Option<String>,

    /// 自己署名・社内 CA の PEM 証明書ファイルパス（https:// 接続時）。
    #[arg(long, env = "APP_CA_CERT")]
    pub ca_cert: Option<String>,

    /// TLS 証明書検証をスキップする（開発・検証用）。
    #[arg(
        long,
        env = "APP_INSECURE",
        default_value_t = false,
        action = clap::ArgAction::Set,
        num_args = 0..=1,
        default_missing_value = "true"
    )]
    pub insecure: bool,
}

/// `mcp-stdio` サブコマンドの引数。
#[derive(Debug, Clone, Args)]
pub struct McpStdioArgs {
    /// 接続先リモートサーバの /mcp URL（例: http://127.0.0.1:8080/mcp または https://...）。
    #[arg(long, env = "APP_MCP_URL")]
    pub url: String,

    /// API / MCP の Bearer トークン。
    #[arg(long, env = "APP_AUTH_TOKEN")]
    pub token: String,

    /// 1 リクエストあたりの HTTP タイムアウト（秒）。
    #[arg(long, env = "APP_MCP_TIMEOUT_SECS", default_value_t = 65)]
    pub timeout_secs: u64,

    /// 自己署名・社内 CA の PEM 証明書ファイルパス（https:// 接続時）。
    #[arg(long, env = "APP_MCP_CA_CERT")]
    pub ca_cert: Option<String>,

    /// TLS 証明書検証をスキップする（開発・検証用）。
    #[arg(
        long,
        env = "APP_MCP_INSECURE",
        default_value_t = false,
        action = clap::ArgAction::Set,
        num_args = 0..=1,
        default_missing_value = "true"
    )]
    pub insecure: bool,
}

/// 起動引数。環境変数は仕様の `APP_*`。
#[derive(Debug, Clone, Parser)]
#[command(
    name = "bridge-shellgate",
    version,
    about = "Forward proxy, remote command execution API, and MCP server"
)]
pub struct CliArgs {
    #[command(subcommand)]
    pub command: Option<Command>,

    /// API サーバの待ち受けアドレス。
    #[arg(long, env = "APP_API_LISTEN", default_value = "127.0.0.1:8080")]
    pub api_listen: String,

    /// TLS 証明書パス（`--tls-key` と併用）。
    #[arg(long, env = "APP_TLS_CERT")]
    pub tls_cert: Option<String>,

    /// TLS 秘密鍵パス。
    #[arg(long, env = "APP_TLS_KEY")]
    pub tls_key: Option<String>,

    /// SOCKS5 プロキシを有効にする。
    #[arg(
        long,
        env = "APP_ENABLE_SOCKS5",
        default_value_t = true,
        action = clap::ArgAction::Set,
        num_args = 0..=1,
        default_missing_value = "true"
    )]
    pub enable_socks5: bool,

    /// SOCKS5 の待ち受けアドレス。
    #[arg(long, env = "APP_SOCKS5_LISTEN", default_value = "127.0.0.1:1080")]
    pub socks5_listen: String,

    /// HTTP プロキシを有効にする。
    #[arg(
        long,
        env = "APP_ENABLE_HTTP_PROXY",
        default_value_t = true,
        action = clap::ArgAction::Set,
        num_args = 0..=1,
        default_missing_value = "true"
    )]
    pub enable_http_proxy: bool,

    /// HTTP プロキシの待ち受けアドレス。
    #[arg(long, env = "APP_HTTP_PROXY_LISTEN", default_value = "127.0.0.1:3128")]
    pub http_proxy_listen: String,

    /// 指定時、このポートで SOCKS5 と HTTP を先頭バイトで判別する。
    #[arg(long, env = "APP_UNIFIED_PROXY_LISTEN")]
    pub unified_proxy_listen: Option<String>,

    /// フォワードプロキシ用ランタイムのワーカー数。
    #[arg(long, env = "APP_PROXY_THREADS", default_value_t = 2)]
    pub proxy_threads: usize,

    /// API の Bearer トークン（サーバモードでは必須）。
    #[arg(long, env = "APP_AUTH_TOKEN")]
    pub auth_token: Option<String>,

    /// プロキシ認証ユーザ名（`--proxy-pass` と併用）。
    #[arg(long, env = "APP_PROXY_USER")]
    pub proxy_user: Option<String>,

    /// プロキシ認証パスワード。
    #[arg(long, env = "APP_PROXY_PASS")]
    pub proxy_pass: Option<String>,

    /// 許可する宛先 CIDR（カンマ区切り）。空なら拒否リスト以外を許可する。
    #[arg(long, env = "APP_ALLOW_CIDR", value_delimiter = ',')]
    pub allow_cidr: Vec<String>,

    /// 拒否する宛先 CIDR（カンマ区切り、allow より優先）。
    #[arg(long, env = "APP_DENY_CIDR", value_delimiter = ',')]
    pub deny_cidr: Vec<String>,

    /// リクエストの `shell: true` を許可する。
    #[arg(
        long,
        env = "APP_ALLOW_SHELL",
        default_value_t = false,
        action = clap::ArgAction::Set,
        num_args = 0..=1,
        default_missing_value = "true"
    )]
    pub allow_shell: bool,

    /// 永続 PTY セッションの環境変数初期化モード（`clean` / `inherit`）。
    #[arg(long, env = "APP_PTY_ENV_MODE", value_enum, default_value_t = PtyEnvMode::Clean)]
    pub pty_env_mode: PtyEnvMode,

    /// `POST /mcp` エンドポイントを有効にする。
    #[arg(
        long,
        env = "APP_ENABLE_MCP",
        default_value_t = true,
        action = clap::ArgAction::Set,
        num_args = 0..=1,
        default_missing_value = "true"
    )]
    pub enable_mcp: bool,

    /// Web ダッシュボード（`GET /`）を有効にする。
    #[arg(
        long,
        env = "APP_ENABLE_UI",
        default_value_t = true,
        action = clap::ArgAction::Set,
        num_args = 0..=1,
        default_missing_value = "true"
    )]
    pub enable_ui: bool,

    /// ファイル転送 API（`/api/v1/files/*`）を有効にする（既定無効）。
    #[arg(
        long,
        env = "APP_ENABLE_FILES",
        default_value_t = false,
        action = clap::ArgAction::Set,
        num_args = 0..=1,
        default_missing_value = "true"
    )]
    pub enable_files: bool,

    /// ファイル転送で許可するルートディレクトリ（`--enable-files` 時は必須）。
    #[arg(long, env = "APP_FILES_ROOT")]
    pub files_root: Option<PathBuf>,

    /// ファイル転送 1 ファイルあたりの最大サイズ（バイト）。
    #[arg(long, env = "APP_MAX_FILE_BYTES", default_value_t = 104_857_600)]
    pub max_file_bytes: u64,

    /// 画面キャプチャ機能（`/api/v1/screen/*`）を有効にする（既定無効）。
    #[arg(
        long,
        env = "APP_ENABLE_SCREEN",
        default_value_t = false,
        action = clap::ArgAction::Set,
        num_args = 0..=1,
        default_missing_value = "true"
    )]
    pub enable_screen: bool,

    /// 画面キャプチャ連続取得の最小間隔（ミリ秒）。
    #[arg(long, env = "APP_SCREEN_MIN_INTERVAL_MS", default_value_t = 200)]
    pub screen_min_interval_ms: u64,

    /// 画面キャプチャの既定 JPEG 画質（1〜100）。
    #[arg(long, env = "APP_SCREEN_DEFAULT_QUALITY", default_value_t = 70)]
    pub screen_default_quality: u8,

    /// 画面キャプチャの既定縮小率（10〜100%）。
    #[arg(long, env = "APP_SCREEN_DEFAULT_SCALE", default_value_t = 75)]
    pub screen_default_scale: u8,

    /// コマンド実行タイムアウトの上限（秒）。
    #[arg(long, env = "APP_EXEC_TIMEOUT_SECS", default_value_t = 60)]
    pub exec_timeout_secs: u64,

    /// stdout / stderr それぞれの最大保持バイト数。
    #[arg(long, env = "APP_MAX_OUTPUT_BYTES", default_value_t = 1_048_576)]
    pub max_output_bytes: usize,

    /// 上流 TCP 接続タイムアウト（秒）。
    #[arg(long, env = "APP_PROXY_CONNECT_TIMEOUT_SECS", default_value_t = 10)]
    pub proxy_connect_timeout_secs: u64,

    /// プロキシ通信の無通信タイムアウト（秒）。0 で無効。
    #[arg(long, env = "APP_PROXY_IDLE_TIMEOUT_SECS", default_value_t = 300)]
    pub proxy_idle_timeout_secs: u64,
}

/// 解決後の宛先 IP に適用する ACL。`deny` は `allow` より優先する。
#[derive(Debug, Clone, Default)]
pub struct EgressAcl {
    allow: Vec<IpNet>,
    deny: Vec<IpNet>,
}

impl EgressAcl {
    pub fn parse(allow: &[String], deny: &[String]) -> Result<Self, String> {
        Ok(Self {
            allow: parse_cidrs("allow-cidr", allow)?,
            deny: parse_cidrs("deny-cidr", deny)?,
        })
    }

    /// 接続してよければ `true`。
    pub fn check(&self, ip: IpAddr) -> bool {
        if self.deny.iter().any(|net| net.contains(&ip)) {
            return false;
        }
        if self.allow.is_empty() {
            return true;
        }
        self.allow.iter().any(|net| net.contains(&ip))
    }
}

fn parse_cidrs(flag: &str, values: &[String]) -> Result<Vec<IpNet>, String> {
    let mut nets = Vec::new();
    for raw in values {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let net = raw
            .parse::<IpNet>()
            .map_err(|e| format!("--{flag} `{raw}` を解釈できません: {e}"))?;
        nets.push(net);
    }
    Ok(nets)
}

/// ハンドラとプロキシスレッドが共有する設定。
#[derive(Debug, Clone)]
pub struct AppState {
    pub api_listen: String,
    pub tls_cert: Option<String>,
    pub tls_key: Option<String>,
    pub enable_socks5: bool,
    pub socks5_listen: SocketAddr,
    pub enable_http_proxy: bool,
    pub http_proxy_listen: SocketAddr,
    pub unified_proxy_listen: Option<SocketAddr>,
    pub proxy_threads: usize,
    pub auth_token: String,
    pub proxy_user: Option<String>,
    pub proxy_pass: Option<String>,
    pub acl: EgressAcl,
    pub allow_shell: bool,
    pub pty_env_mode: PtyEnvMode,
    pub enable_mcp: bool,
    pub enable_ui: bool,
    pub enable_files: bool,
    pub files_root: Option<PathBuf>,
    pub max_file_bytes: u64,
    pub enable_screen: bool,
    pub screen_min_interval_ms: u64,
    pub screen_default_quality: u8,
    pub screen_default_scale: u8,
    pub exec_timeout_secs: u64,
    pub max_output_bytes: usize,
    pub proxy_connect_timeout: Duration,
    pub proxy_idle_timeout: Duration,
}

impl AppState {
    pub fn from_cli(args: CliArgs) -> Result<Self, String> {
        match (&args.tls_cert, &args.tls_key) {
            (Some(_), None) | (None, Some(_)) => {
                return Err(
                    "--tls-cert と --tls-key は両方指定するか、両方省略してください".into(),
                );
            }
            _ => {}
        }
        match (&args.proxy_user, &args.proxy_pass) {
            (Some(_), None) | (None, Some(_)) => {
                return Err(
                    "--proxy-user と --proxy-pass は両方指定するか、両方省略してください".into(),
                );
            }
            (Some(user), Some(_)) if user.is_empty() => {
                return Err("--proxy-user が空です".into());
            }
            _ => {}
        }
        let auth_token = match args.auth_token {
            Some(token) if !token.is_empty() => token,
            _ => return Err("--auth-token (または APP_AUTH_TOKEN) は必須です".into()),
        };
        if args.proxy_threads == 0 {
            return Err("--proxy-threads は 1 以上にしてください".into());
        }
        let api_listen = parse_listen("api-listen", &args.api_listen)?;
        let socks5_listen = parse_listen("socks5-listen", &args.socks5_listen)?;
        let http_proxy_listen = parse_listen("http-proxy-listen", &args.http_proxy_listen)?;
        let unified = match &args.unified_proxy_listen {
            Some(value) => Some(parse_listen("unified-proxy-listen", value)?),
            None => None,
        };
        if let Some(unified) = unified {
            if !args.enable_socks5 && !args.enable_http_proxy {
                return Err(
                    "--unified-proxy-listen を使うには SOCKS5 か HTTP プロキシを有効にしてください"
                        .into(),
                );
            }
            if args.enable_socks5 && unified == socks5_listen {
                return Err(
                    "--unified-proxy-listen が --socks5-listen と重複しています。専用ポートを止めるか、別ポートにしてください"
                        .into(),
                );
            }
            if args.enable_http_proxy && unified == http_proxy_listen {
                return Err(
                    "--unified-proxy-listen が --http-proxy-listen と重複しています。専用ポートを止めるか、別ポートにしてください"
                        .into(),
                );
            }
        }
        let files_root = if args.enable_files {
            let Some(root) = args.files_root else {
                return Err(
                    "--enable-files を有効にするには --files-root (または APP_FILES_ROOT) の指定が必須です"
                        .into(),
                );
            };
            let canonical = std::fs::canonicalize(&root).map_err(|err| {
                format!(
                    "--files-root `{}` を解決できません: {err}",
                    root.display()
                )
            })?;
            if !canonical.is_dir() {
                return Err(format!(
                    "--files-root `{}` はディレクトリではありません",
                    canonical.display()
                ));
            }
            if args.max_file_bytes == 0 {
                return Err("--max-file-bytes は 1 以上にしてください".into());
            }
            Some(canonical)
        } else {
            None
        };
        let _ = api_listen;
        Ok(Self {
            api_listen: args.api_listen,
            tls_cert: args.tls_cert,
            tls_key: args.tls_key,
            enable_socks5: args.enable_socks5,
            socks5_listen,
            enable_http_proxy: args.enable_http_proxy,
            http_proxy_listen,
            unified_proxy_listen: unified,
            proxy_threads: args.proxy_threads,
            auth_token,
            proxy_user: args.proxy_user,
            proxy_pass: args.proxy_pass,
            acl: EgressAcl::parse(&args.allow_cidr, &args.deny_cidr)?,
            allow_shell: args.allow_shell,
            pty_env_mode: args.pty_env_mode,
            enable_mcp: args.enable_mcp,
            enable_ui: args.enable_ui,
            enable_files: args.enable_files,
            files_root,
            max_file_bytes: args.max_file_bytes,
            enable_screen: args.enable_screen,
            screen_min_interval_ms: args.screen_min_interval_ms.max(50),
            screen_default_quality: args.screen_default_quality.clamp(1, 100),
            screen_default_scale: args.screen_default_scale.clamp(10, 100),
            exec_timeout_secs: args.exec_timeout_secs,
            max_output_bytes: args.max_output_bytes,
            proxy_connect_timeout: Duration::from_secs(args.proxy_connect_timeout_secs),
            proxy_idle_timeout: Duration::from_secs(args.proxy_idle_timeout_secs),
        })
    }

    pub fn proxy_enabled(&self) -> bool {
        self.enable_socks5 || self.enable_http_proxy || self.unified_proxy_listen.is_some()
    }

    /// 認証なしで非ループバックを待ち受けるプロキシアドレス。
    pub fn open_proxy_warnings(&self) -> Vec<SocketAddr> {
        if self.proxy_user.is_some() {
            return Vec::new();
        }
        let mut addrs = Vec::new();
        if self.enable_socks5 {
            addrs.push(self.socks5_listen);
        }
        if self.enable_http_proxy {
            addrs.push(self.http_proxy_listen);
        }
        if let Some(addr) = self.unified_proxy_listen {
            addrs.push(addr);
        }
        addrs.retain(|addr| !addr.ip().is_loopback());
        addrs
    }
}

fn parse_listen(flag: &str, value: &str) -> Result<SocketAddr, String> {
    value
        .parse::<SocketAddr>()
        .map_err(|e| format!("--{flag} `{value}` はホスト:ポートではありません: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn args(extra: &[&str]) -> CliArgs {
        let mut argv = vec!["bridge-shellgate", "--auth-token", "secret"];
        argv.extend_from_slice(extra);
        CliArgs::try_parse_from(argv).unwrap()
    }

    #[test]
    fn defaults_and_bool_env_style_flags() {
        let state = AppState::from_cli(args(&["--enable-socks5=false"])).unwrap();
        assert!(!state.enable_socks5);
        assert!(state.enable_http_proxy);
        assert!(!state.allow_shell);
        assert_eq!(state.pty_env_mode, PtyEnvMode::Clean);
        assert!(state.enable_mcp);
        assert!(state.enable_ui);
        assert_eq!(state.socks5_listen.port(), 1080);
        assert_eq!(state.http_proxy_listen.port(), 3128);
        assert_eq!(state.exec_timeout_secs, 60);
        assert_eq!(state.max_output_bytes, 1_048_576);

        let inherit_state =
            AppState::from_cli(args(&["--pty-env-mode", "inherit"])).unwrap();
        assert_eq!(inherit_state.pty_env_mode, PtyEnvMode::Inherit);
    }

    #[test]
    fn tls_and_proxy_auth_must_be_paired() {
        let err = AppState::from_cli(args(&["--tls-cert", "/tmp/cert.pem"])).unwrap_err();
        assert!(err.contains("tls"));
        let err = AppState::from_cli(args(&["--proxy-user", "alice"])).unwrap_err();
        assert!(err.contains("proxy"));
    }

    #[test]
    fn acl_deny_wins_over_allow() {
        let acl = EgressAcl::parse(
            &["10.0.0.0/8".into(), "127.0.0.0/8".into()],
            &["127.0.0.1/32".into()],
        )
        .unwrap();
        assert!(acl.check(IpAddr::V4(Ipv4Addr::new(10, 1, 2, 3))));
        assert!(!acl.check(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))));
        assert!(!acl.check(IpAddr::V4(Ipv4Addr::new(192, 168, 0, 1))));
        let open = EgressAcl::parse(&[], &[]).unwrap();
        assert!(open.check(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))));
    }

    #[test]
    fn warns_when_proxy_is_public_and_unauthenticated() {
        let state = AppState::from_cli(args(&[
            "--socks5-listen",
            "0.0.0.0:1080",
            "--enable-http-proxy=false",
        ]))
        .unwrap();
        assert_eq!(state.open_proxy_warnings().len(), 1);
        let authed = AppState::from_cli(args(&[
            "--socks5-listen",
            "0.0.0.0:1080",
            "--enable-http-proxy=false",
            "--proxy-user",
            "alice",
            "--proxy-pass",
            "secret",
        ]))
        .unwrap();
        assert!(authed.open_proxy_warnings().is_empty());
    }
}
