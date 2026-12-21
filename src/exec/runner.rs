//! `std::process::Command` による同期実行とストリーミング実行。

use super::{ExecRequest, ExecResponse, WsServerEvent};
use std::io::{ErrorKind, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct ExecLimits {
    pub timeout: Duration,
    pub max_output_bytes: usize,
    pub allow_shell: bool,
}

pub fn run_sync(req: ExecRequest, limits: ExecLimits) -> Result<ExecResponse, String> {
    validate(&req, &limits)?;
    let started = Instant::now();
    let mut child = spawn_command(&req)?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "stdout pipe is missing".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "stderr pipe is missing".to_string())?;
    let max = limits.max_output_bytes;
    let stdout_thread = thread::spawn(move || read_capped(stdout, max));
    let stderr_thread = thread::spawn(move || read_capped(stderr, max));
    let mut guard = ChildGuard(Some(child));
    let (status, timed_out) = guard.wait_for(limits.timeout, None);
    let (stdout_bytes, stdout_truncated) = stdout_thread.join().unwrap_or_default();
    let (stderr_bytes, stderr_truncated) = stderr_thread.join().unwrap_or_default();
    Ok(ExecResponse {
        exit_code: exit_code(status),
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
        timed_out,
        truncated: stdout_truncated || stderr_truncated,
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

pub fn run_streaming(
    req: ExecRequest,
    limits: ExecLimits,
    cancelled: Arc<AtomicBool>,
    on_event: impl Fn(WsServerEvent) + Send + Sync + 'static,
) {
    if let Err(message) = validate(&req, &limits) {
        on_event(WsServerEvent::Error { message });
        return;
    }
    let started = Instant::now();
    let mut child = match spawn_command(&req) {
        Ok(child) => child,
        Err(message) => {
            on_event(WsServerEvent::Error { message });
            return;
        }
    };
    let on_event: Arc<dyn Fn(WsServerEvent) + Send + Sync> = Arc::new(on_event);
    let max = limits.max_output_bytes;
    let stdout_thread = child
        .stdout
        .take()
        .map(|pipe| spawn_stream_reader(pipe, max, true, Arc::clone(&on_event)));
    let stderr_thread = child
        .stderr
        .take()
        .map(|pipe| spawn_stream_reader(pipe, max, false, Arc::clone(&on_event)));
    let mut guard = ChildGuard(Some(child));
    let (status, timed_out) = guard.wait_for(limits.timeout, Some(&cancelled));
    if let Some(thread) = stdout_thread {
        let _ = thread.join();
    }
    if let Some(thread) = stderr_thread {
        let _ = thread.join();
    }
    on_event(WsServerEvent::Exit {
        exit_code: exit_code(status),
        timed_out,
        duration_ms: started.elapsed().as_millis() as u64,
    });
}

fn validate(req: &ExecRequest, limits: &ExecLimits) -> Result<(), String> {
    if req.program.is_empty() {
        return Err("program is required".into());
    }
    if req.shell && !limits.allow_shell {
        return Err("shell execution is disabled".into());
    }
    Ok(())
}

/// 単発コマンド実行時に親プロセスから継承させない環境変数（マルチプレクサ系・サーバ機密）。
const STRIPPED_EXEC_ENV_VARS: &[&str] = &[
    "TMUX",
    "TMUX_PANE",
    "STY",
    "WINDOW",
    "TERMCAP",
    "ZELLIJ",
    "ZELLIJ_SESSION_NAME",
    "ZELLIJ_PANE_ID",
    "APP_AUTH_TOKEN",
    "APP_PROXY_PASS",
];

fn spawn_command(req: &ExecRequest) -> Result<Child, String> {
    let mut command = if req.shell {
        #[cfg(unix)]
        {
            let mut command = Command::new("sh");
            command.arg("-c").arg(&req.program);
            if !req.args.is_empty() {
                command.arg("--");
                command.args(&req.args);
            }
            command
        }
        #[cfg(windows)]
        {
            let mut command = Command::new("cmd.exe");
            command.arg("/C").arg(&req.program);
            if !req.args.is_empty() {
                command.args(&req.args);
            }
            command
        }
    } else {
        let mut command = Command::new(&req.program);
        command.args(&req.args);
        command
    };
    if let Some(cwd) = &req.cwd {
        command.current_dir(cwd);
    }
    for key in STRIPPED_EXEC_ENV_VARS {
        command.env_remove(key);
    }
    if let Some(env) = &req.env {
        command.envs(env);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command
        .spawn()
        .map_err(|err| format!("failed to spawn: {err}"))
}

fn spawn_stream_reader(
    pipe: impl Read + Send + 'static,
    max: usize,
    stdout: bool,
    on_event: Arc<dyn Fn(WsServerEvent) + Send + Sync>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut reader = pipe;
        let mut sent = 0usize;
        let mut buf = [0u8; 4096];
        loop {
            let read = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            if sent >= max {
                continue;
            }
            let take = read.min(max - sent);
            sent += take;
            let data = String::from_utf8_lossy(&buf[..take]).into_owned();
            if stdout {
                on_event(WsServerEvent::Stdout { data });
            } else {
                on_event(WsServerEvent::Stderr { data });
            }
        }
    })
}

fn read_capped(mut reader: impl Read, max: usize) -> (Vec<u8>, bool) {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    let mut truncated = false;
    loop {
        let read = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        if truncated {
            continue;
        }
        let room = max.saturating_sub(out.len());
        if read > room {
            out.extend_from_slice(&buf[..room]);
            truncated = true;
        } else {
            out.extend_from_slice(&buf[..read]);
        }
    }
    (out, truncated)
}

struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn wait_for(
        &mut self,
        timeout: Duration,
        cancelled: Option<&AtomicBool>,
    ) -> (Option<ExitStatus>, bool) {
        let started = Instant::now();
        loop {
            if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                return (self.kill_and_wait(), false);
            }
            if started.elapsed() >= timeout {
                return (self.kill_and_wait(), true);
            }
            let Some(child) = self.0.as_mut() else {
                return (None, false);
            };
            match child.try_wait() {
                Ok(Some(status)) => {
                    self.0.take();
                    return (Some(status), false);
                }
                Ok(None) => thread::sleep(Duration::from_millis(50)),
                Err(_) => return (self.kill_and_wait(), false),
            }
        }
    }

    fn kill_and_wait(&mut self) -> Option<ExitStatus> {
        let mut child = self.0.take()?;
        kill_tree(&mut child);
        child.wait().ok()
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if self.0.is_some() {
            let _ = self.kill_and_wait();
        }
    }
}

fn kill_tree(child: &mut Child) {
    #[cfg(unix)]
    {
        let pid = child.id() as libc::pid_t;
        // SAFETY: `process_group(0)` で子を新しいプロセスグループのリーダーにしている。
        // 負の pid はそのグループ全体へのシグナル。既に終了している場合の失敗は無視する。
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        let pid = child.id().to_string();
        let _ = Command::new("taskkill")
            .args(["/PID", &pid, "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
}

fn exit_code(status: Option<ExitStatus>) -> i32 {
    let Some(status) = status else {
        return -1;
    };
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    -1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::Mutex;

    fn limits(timeout_secs: u64, max: usize, allow_shell: bool) -> ExecLimits {
        ExecLimits {
            timeout: Duration::from_secs(timeout_secs),
            max_output_bytes: max,
            allow_shell,
        }
    }

    fn request(program: &str, args: &[&str]) -> ExecRequest {
        ExecRequest {
            program: program.into(),
            args: args.iter().map(|arg| (*arg).to_string()).collect(),
            shell: false,
            cwd: None,
            env: None,
            timeout_secs: None,
        }
    }

    fn echo_request(text: &str) -> ExecRequest {
        #[cfg(unix)]
        {
            request("echo", &[text])
        }
        #[cfg(windows)]
        {
            request("cmd.exe", &["/C", "echo", text])
        }
    }

    fn sleep_request() -> ExecRequest {
        #[cfg(unix)]
        {
            request("sleep", &["30"])
        }
        #[cfg(windows)]
        {
            request("cmd.exe", &["/C", "ping -n 30 127.0.0.1 >nul"])
        }
    }

    #[test]
    fn runs_echo_and_truncates() {
        let response = run_sync(echo_request("hello"), limits(5, 1024, false)).unwrap();
        assert_eq!(response.exit_code, 0);
        assert!(response.stdout.contains("hello"));
        assert!(!response.timed_out);
        assert!(!response.truncated);

        let long = "a".repeat(100);
        let response = run_sync(echo_request(&long), limits(5, 8, false)).unwrap();
        assert!(response.truncated);
        assert!(response.stdout.len() <= 8);
    }

    #[test]
    fn timeout_kills_the_child() {
        let started = Instant::now();
        let response = run_sync(sleep_request(), limits(1, 1024, false)).unwrap();
        assert!(response.timed_out);
        assert!(started.elapsed() < Duration::from_secs(5));
        #[cfg(unix)]
        assert_eq!(response.exit_code, 137);
    }

    #[test]
    fn shell_is_rejected_until_allowed() {
        let mut req = request("echo hi", &[]);
        req.shell = true;
        let err = run_sync(req.clone(), limits(5, 1024, false)).unwrap_err();
        assert!(err.contains("shell"));
        let response = run_sync(req, limits(5, 1024, true)).unwrap();
        assert_eq!(response.exit_code, 0);
        assert!(response.stdout.contains("hi"));
    }

    #[test]
    fn exec_strips_tmux_by_default_but_allows_explicit_req_env_override() {
        let mut req = {
            #[cfg(unix)]
            {
                let mut r = request("echo TMUX=${TMUX:-UNSET}", &[]);
                r.shell = true;
                r
            }
            #[cfg(windows)]
            {
                let mut r = request("if defined TMUX (echo TMUX=%TMUX%) else (echo TMUX=UNSET)", &[]);
                r.shell = true;
                r
            }
        };
        let resp = run_sync(req.clone(), limits(5, 1024, true)).unwrap();
        assert_eq!(resp.exit_code, 0);
        assert!(
            resp.stdout.contains("TMUX=UNSET"),
            "expected TMUX=UNSET, got: {}",
            resp.stdout
        );

        let mut env = std::collections::HashMap::new();
        env.insert("TMUX".into(), "explicit-override".into());
        req.env = Some(env);
        let resp_override = run_sync(req, limits(5, 1024, true)).unwrap();
        assert_eq!(resp_override.exit_code, 0);
        assert!(
            resp_override.stdout.contains("TMUX=explicit-override"),
            "expected explicit override, got: {}",
            resp_override.stdout
        );
    }

    #[cfg(unix)]
    #[test]
    fn streaming_cancel_kills_the_process_group() {
        let dir =
            std::env::temp_dir().join(format!("bridge-shellgate-cancel-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let pidfile = dir.join("child.pid");
        let script = format!("sleep 30 & echo $! > {}; wait", pidfile.display());
        let mut req = request(&script, &[]);
        req.shell = true;
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancelled);
        let pidfile_watch = pidfile.clone();
        thread::spawn(move || {
            let started = Instant::now();
            while started.elapsed() < Duration::from_secs(2) && !pidfile_watch.exists() {
                thread::sleep(Duration::from_millis(20));
            }
            thread::sleep(Duration::from_millis(100));
            flag.store(true, Ordering::Release);
        });
        let events = Arc::new(Mutex::new(Vec::new()));
        let collected = Arc::clone(&events);
        let started = Instant::now();
        run_streaming(req, limits(30, 1024, true), cancelled, move |event| {
            collected.lock().unwrap().push(event);
        });
        assert!(started.elapsed() < Duration::from_secs(5));
        let events = events.lock().unwrap();
        assert!(events.iter().any(|event| matches!(
            event,
            WsServerEvent::Exit {
                timed_out: false,
                ..
            }
        )));
        let pid: i32 = fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline && process_alive(pid) {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !process_alive(pid),
            "background sleep {pid} was still alive"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    fn process_alive(pid: i32) -> bool {
        // SAFETY: シグナル 0 はプロセス存在確認のみで、相手プロセスへシグナルを送らない。
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }
}
