//! リアルタイム画面キャプチャ API（`GET /api/v1/screen/capture`, `GET /api/v1/screen/ws`）。
//! 単独バイナリ配布と 3 OS クロスビルドを維持するため、OS ごとに以下のバックエンドを使う:
//! - Windows: Win32 GDI (`windows-sys`) + Pure Rust JPEG エンコード
//! - Linux: Pure Rust `x11rb` (X11) + Wayland/外部コマンドフォールバック (`grim` / `import`)
//! - macOS: 標準 `/usr/sbin/screencapture`

use crate::auth::{require_bearer, require_bearer_or_ws_ticket};
use crate::config::AppState;
use crate::exec::json_error;
use jpeg_encoder::{ColorType, Encoder};
use serde_json::json;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use veil::api::extract::FromRequest;
use veil::api::ws::{Message, WebSocket, WebSocketUpgrade};
use veil::api::{Request, Response};

static CAPTURE_BUSY: AtomicBool = AtomicBool::new(false);

struct CaptureLock;

impl CaptureLock {
    fn try_acquire() -> Option<Self> {
        CAPTURE_BUSY
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()
            .map(|_| Self)
    }
}

impl Drop for CaptureLock {
    fn drop(&mut self) {
        CAPTURE_BUSY.store(false, Ordering::Release);
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CaptureOptions {
    pub quality: u8,
    pub scale: u8,
}

#[veil::route(path = "/api/v1/screen/capture", method = "GET")]
async fn screen_capture(req: Request) -> Response {
    let Some(state) = req.state::<AppState>() else {
        return json_error(500, "server state is not initialized");
    };
    if let Err(resp) = require_bearer(&req, &state.auth_token) {
        return resp;
    }
    if !state.enable_screen {
        return json_error(404, "screen capture is disabled");
    }
    let opts = parse_capture_options(&req, &state);
    match veil::tokio::task::spawn_blocking(move || capture_jpeg_guarded(opts)).await {
        Ok(Ok(jpeg)) => Response::bytes(jpeg)
            .with_header("content-type", "image/jpeg")
            .with_header("cache-control", "no-store"),
        Ok(Err(msg)) if msg.contains("busy") => json_error(429, &msg),
        Ok(Err(msg)) => json_error(500, &msg),
        Err(_) => json_error(500, "screen capture task failed"),
    }
}

#[veil::route(path = "/api/v1/screen/ws", method = "GET")]
async fn screen_ws(req: Request) -> Response {
    let Some(state) = req.state::<AppState>() else {
        return json_error(500, "server state is not initialized");
    };
    if let Err(resp) = require_bearer_or_ws_ticket(&req, &state.auth_token) {
        return resp;
    }
    if !state.enable_screen {
        return json_error(404, "screen capture is disabled");
    }
    let upgrade = match WebSocketUpgrade::from_request(&req) {
        Ok(up) => up,
        Err(resp) => return resp,
    };
    let init_opts = parse_capture_options(&req, &state);
    let min_interval = state.screen_min_interval_ms;
    let init_interval = req
        .query_param("interval_ms")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(min_interval)
        .max(min_interval);

    upgrade.on_upgrade(move |ws: WebSocket| async move {
        let (tx, mut rx) = ws.split();
        let closed = Arc::new(AtomicBool::new(false));
        let quality = Arc::new(AtomicU8::new(init_opts.quality));
        let scale = Arc::new(AtomicU8::new(init_opts.scale));
        let interval_ms = Arc::new(AtomicU64::new(init_interval));
        let next_signal = Arc::new((Mutex::new(true), Condvar::new()));

        let w_closed = Arc::clone(&closed);
        let w_quality = Arc::clone(&quality);
        let w_scale = Arc::clone(&scale);
        let w_interval = Arc::clone(&interval_ms);
        let w_next = Arc::clone(&next_signal);
        let w_tx = tx.clone();

        std::thread::spawn(move || {
            let mut last_hash: Option<u64> = None;
            let mut last_sent = Instant::now() - Duration::from_secs(10);
            loop {
                if w_closed.load(Ordering::Acquire) {
                    break;
                }
                {
                    let (lock, cvar) = &*w_next;
                    let mut ready = lock.lock().unwrap();
                    while !*ready && !w_closed.load(Ordering::Acquire) {
                        let (guard, _) = cvar
                            .wait_timeout(ready, Duration::from_millis(200))
                            .unwrap();
                        ready = guard;
                    }
                    if w_closed.load(Ordering::Acquire) {
                        break;
                    }
                    *ready = false;
                }

                let target_interval =
                    Duration::from_millis(w_interval.load(Ordering::Relaxed).max(min_interval));
                let elapsed = last_sent.elapsed();
                if elapsed < target_interval {
                    std::thread::sleep(target_interval - elapsed);
                }
                if w_closed.load(Ordering::Acquire) {
                    break;
                }

                let opts = CaptureOptions {
                    quality: w_quality.load(Ordering::Relaxed),
                    scale: w_scale.load(Ordering::Relaxed),
                };
                match capture_jpeg_guarded(opts) {
                    Ok(jpeg) => {
                        let hash = hash_bytes(&jpeg);
                        last_sent = Instant::now();
                        if last_hash == Some(hash) {
                            let _ = w_tx.send(Message::text(
                                json!({ "type": "unchanged" }).to_string(),
                            ));
                        } else {
                            last_hash = Some(hash);
                            if w_tx.send(Message::binary(jpeg)).is_err() {
                                break;
                            }
                        }
                    }
                    Err(err) => {
                        last_sent = Instant::now();
                        let _ = w_tx.send(Message::text(
                            json!({ "type": "error", "message": err }).to_string(),
                        ));
                    }
                }
            }
        });

        while let Some(msg) = rx.recv().await {
            match msg {
                Ok(Message::Text(text)) => {
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(text.as_str()) {
                        match val.get("type").and_then(|v| v.as_str()) {
                            Some("next") => {
                                let (lock, cvar) = &*next_signal;
                                if let Ok(mut ready) = lock.lock() {
                                    *ready = true;
                                    cvar.notify_one();
                                }
                            }
                            Some("config") => {
                                if let Some(q) = val.get("quality").and_then(|v| v.as_u64()) {
                                    quality.store((q as u8).clamp(1, 100), Ordering::Relaxed);
                                }
                                if let Some(s) = val.get("scale").and_then(|v| v.as_u64()) {
                                    scale.store((s as u8).clamp(10, 100), Ordering::Relaxed);
                                }
                                if let Some(ms) = val.get("interval_ms").and_then(|v| v.as_u64()) {
                                    interval_ms.store(ms.max(min_interval), Ordering::Relaxed);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Ok(Message::Close(_)) | Err(_) => break,
                _ => {}
            }
        }
        closed.store(true, Ordering::Release);
        let (lock, cvar) = &*next_signal;
        if let Ok(mut ready) = lock.lock() {
            *ready = true;
            cvar.notify_all();
        };
    })
}

fn parse_capture_options(req: &Request, state: &AppState) -> CaptureOptions {
    let quality = req
        .query_param("quality")
        .and_then(|v| v.parse::<u8>().ok())
        .unwrap_or(state.screen_default_quality)
        .clamp(1, 100);
    let scale = req
        .query_param("scale")
        .and_then(|v| v.parse::<u8>().ok())
        .unwrap_or(state.screen_default_scale)
        .clamp(10, 100);
    CaptureOptions { quality, scale }
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

fn capture_jpeg_guarded(opts: CaptureOptions) -> Result<Vec<u8>, String> {
    let Some(_guard) = CaptureLock::try_acquire() else {
        return Err("screen capture is busy".into());
    };
    capture_platform(opts)
}

/// RGB24 バッファを縮小して JPEG バイト列へエンコードする（Pure Rust）。
pub(crate) fn encode_rgb_to_jpeg(
    rgb: &[u8],
    width: usize,
    height: usize,
    opts: CaptureOptions,
) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 || rgb.len() < width * height * 3 {
        return Err("invalid rgb image dimensions".into());
    }
    let scale = opts.scale.clamp(10, 100) as usize;
    let (out_w, out_h, scaled_buf): (usize, usize, std::borrow::Cow<'_, [u8]>) = if scale == 100 {
        (width, height, std::borrow::Cow::Borrowed(rgb))
    } else {
        let nw = ((width * scale) / 100).max(1);
        let nh = ((height * scale) / 100).max(1);
        let mut out = vec![0u8; nw * nh * 3];
        for y in 0..nh {
            let sy = (y * height) / nh;
            let src_row = sy * width * 3;
            let dst_row = y * nw * 3;
            for x in 0..nw {
                let sx = (x * width) / nw;
                let si = src_row + sx * 3;
                let di = dst_row + x * 3;
                out[di] = rgb[si];
                out[di + 1] = rgb[si + 1];
                out[di + 2] = rgb[si + 2];
            }
        }
        (nw, nh, std::borrow::Cow::Owned(out))
    };

    let mut jpeg = Vec::with_capacity((out_w * out_h) / 4);
    let encoder = Encoder::new(&mut jpeg, opts.quality.clamp(1, 100));
    encoder
        .encode(&scaled_buf, out_w as u16, out_h as u16, ColorType::Rgb)
        .map_err(|err| format!("jpeg encode failed: {err}"))?;
    Ok(jpeg)
}

#[cfg(target_os = "linux")]
fn capture_platform(opts: CaptureOptions) -> Result<Vec<u8>, String> {
    if std::env::var_os("DISPLAY").is_some() {
        if let Ok(jpeg) = capture_linux_x11(opts) {
            return Ok(jpeg);
        }
    }
    // Wayland や X11 接続失敗時は外部コマンドへフォールバック。
    use std::process::{Command, Stdio};
    let q = opts.quality.to_string();
    let candidates: &[(&str, &[&str])] = &[
        ("grim", &["-t", "jpeg", "-q", &q, "-"]),
        ("import", &["-window", "root", "-quality", &q, "jpg:-"]),
    ];
    for (prog, args) in candidates {
        if let Ok(output) = Command::new(prog)
            .args(*args)
            .stdin(Stdio::null())
            .output()
        {
            if output.status.success() && !output.stdout.is_empty() {
                return Ok(output.stdout);
            }
        }
    }
    Err("screen capture unavailable: no accessible X11 DISPLAY or Wayland capture tool (grim/import)".into())
}

#[cfg(target_os = "linux")]
fn capture_linux_x11(opts: CaptureOptions) -> Result<Vec<u8>, String> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt, ImageFormat};

    let (conn, screen_num) =
        x11rb::connect(None).map_err(|err| format!("x11 connect failed: {err}"))?;
    let screen = &conn.setup().roots[screen_num];
    let width = screen.width_in_pixels;
    let height = screen.height_in_pixels;
    let reply = conn
        .get_image(
            ImageFormat::Z_PIXMAP,
            screen.root,
            0,
            0,
            width,
            height,
            !0u32,
        )
        .map_err(|err| format!("x11 get_image request failed: {err}"))?
        .reply()
        .map_err(|err| format!("x11 get_image reply failed: {err}"))?;

    let w = width as usize;
    let h = height as usize;
    let raw = &reply.data;
    if raw.len() < w * h * 4 {
        return Err("unexpected x11 image format (expected 32bpp)".into());
    }
    let mut rgb = Vec::with_capacity(w * h * 3);
    for i in 0..(w * h) {
        let base = i * 4;
        // X11 ZPixmap (little-endian 32bpp) は通常 BGRX 順。
        rgb.push(raw[base + 2]);
        rgb.push(raw[base + 1]);
        rgb.push(raw[base]);
    }
    encode_rgb_to_jpeg(&rgb, w, h, opts)
}

#[cfg(target_os = "macos")]
fn capture_platform(_opts: CaptureOptions) -> Result<Vec<u8>, String> {
    use std::process::{Command, Stdio};
    let output = Command::new("/usr/sbin/screencapture")
        .args(["-x", "-t", "jpg", "-"])
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("failed to run screencapture: {err}"))?;
    if !output.status.success() || output.stdout.is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "screencapture failed (grant Screen Recording permission in System Settings): {}",
            stderr.trim()
        ));
    }
    Ok(output.stdout)
}

#[cfg(target_os = "windows")]
fn capture_platform(opts: CaptureOptions) -> Result<Vec<u8>, String> {
    use std::ptr::null_mut;
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        SRCCOPY,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

    unsafe {
        let width = GetSystemMetrics(SM_CXSCREEN);
        let height = GetSystemMetrics(SM_CYSCREEN);
        if width <= 0 || height <= 0 {
            return Err("invalid desktop resolution (run from an interactive desktop session, not Session 0/SSH service)".into());
        }
        let hdc_screen = GetDC(null_mut());
        if hdc_screen.is_null() {
            return Err("GetDC failed (run from an interactive desktop session)".into());
        }
        let hdc_mem = CreateCompatibleDC(hdc_screen);
        if hdc_mem.is_null() {
            ReleaseDC(null_mut(), hdc_screen);
            return Err("CreateCompatibleDC failed".into());
        }
        let hbitmap = CreateCompatibleBitmap(hdc_screen, width, height);
        if hbitmap.is_null() {
            DeleteDC(hdc_mem);
            ReleaseDC(null_mut(), hdc_screen);
            return Err("CreateCompatibleBitmap failed".into());
        }
        let old = SelectObject(hdc_mem, hbitmap);
        let blt_ok = BitBlt(hdc_mem, 0, 0, width, height, hdc_screen, 0, 0, SRCCOPY);
        let result = if blt_ok == 0 {
            Err("BitBlt failed (run bridge-shellgate from an interactive Windows desktop session, not Session 0/SSH service)".into())
        } else {
            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [std::mem::zeroed(); 1],
            };
            let w = width as usize;
            let h = height as usize;
            let mut bgra = vec![0u8; w * h * 4];
            let lines = GetDIBits(
                hdc_mem,
                hbitmap,
                0,
                height as u32,
                bgra.as_mut_ptr() as *mut _,
                &mut bmi,
                DIB_RGB_COLORS,
            );
            if lines == 0 {
                Err("GetDIBits failed".into())
            } else {
                let mut rgb = Vec::with_capacity(w * h * 3);
                for i in 0..(w * h) {
                    let base = i * 4;
                    rgb.push(bgra[base + 2]);
                    rgb.push(bgra[base + 1]);
                    rgb.push(bgra[base]);
                }
                encode_rgb_to_jpeg(&rgb, w, h, opts)
            }
        };
        SelectObject(hdc_mem, old);
        DeleteObject(hbitmap);
        DeleteDC(hdc_mem);
        ReleaseDC(null_mut(), hdc_screen);
        result
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn capture_platform(_opts: CaptureOptions) -> Result<Vec<u8>, String> {
    Err("screen capture is not supported on this OS".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_and_scales_rgb_to_valid_jpeg() {
        let w = 16usize;
        let h = 16usize;
        let mut rgb = vec![0u8; w * h * 3];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 3;
                rgb[i] = (x * 16) as u8;
                rgb[i + 1] = (y * 16) as u8;
                rgb[i + 2] = 128;
            }
        }
        let full = encode_rgb_to_jpeg(&rgb, w, h, CaptureOptions { quality: 80, scale: 100 }).unwrap();
        assert!(full.starts_with(&[0xFF, 0xD8]));
        assert!(full.ends_with(&[0xFF, 0xD9]));

        let half = encode_rgb_to_jpeg(&rgb, w, h, CaptureOptions { quality: 60, scale: 50 }).unwrap();
        assert!(half.starts_with(&[0xFF, 0xD8]));
        assert!(half.len() <= full.len());
    }
}
