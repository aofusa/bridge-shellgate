//! クライアント・サーバ間ファイル転送 API（`/api/v1/files/*`）。
//! すべてのファイル操作は `--files-root` 配下に厳格に閉じ込め、パストラバーサルと
//! シンボリックリンク脱出を遮断する。

use crate::auth::require_bearer;
use crate::config::AppState;
use crate::exec::json_error;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;
use veil::api::{Request, Response};

#[derive(Debug, Clone, Serialize)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_unix: u64,
}

#[derive(Debug)]
pub struct FileApiError {
    pub status: u16,
    pub message: String,
}

impl FileApiError {
    fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

fn require_files_enabled(state: &AppState) -> Result<PathBuf, Response> {
    if !state.enable_files {
        return Err(json_error(404, "file transfer is disabled"));
    }
    state
        .files_root
        .clone()
        .ok_or_else(|| json_error(500, "files root is not configured"))
}

#[veil::route(path = "/api/v1/files", method = "GET")]
async fn list_files(req: Request) -> Response {
    let Some(state) = req.state::<AppState>() else {
        return json_error(500, "server state is not initialized");
    };
    if let Err(resp) = require_bearer(&req, &state.auth_token) {
        return resp;
    }
    let root = match require_files_enabled(&state) {
        Ok(root) => root,
        Err(resp) => return resp,
    };
    let rel = req
        .query_param("path")
        .map(|s| s.into_owned())
        .unwrap_or_default();
    match veil::tokio::task::spawn_blocking(move || list_dir_blocking(&root, &rel)).await {
        Ok(Ok((norm_path, entries))) => Response::json(&json!({
            "path": norm_path,
            "entries": entries,
        })),
        Ok(Err(err)) => json_error(err.status, &err.message),
        Err(_) => json_error(500, "file list task failed"),
    }
}

#[veil::route(path = "/api/v1/files/upload", method = "POST")]
async fn upload_file(req: Request) -> Response {
    let Some(state) = req.state::<AppState>() else {
        return json_error(500, "server state is not initialized");
    };
    if let Err(resp) = require_bearer(&req, &state.auth_token) {
        return resp;
    }
    let root = match require_files_enabled(&state) {
        Ok(root) => root,
        Err(resp) => return resp,
    };
    let Some(rel) = req.query_param("path").map(|s| s.into_owned()) else {
        return json_error(400, "path is required");
    };
    let offset = match req.query_param("offset") {
        None => 0u64,
        Some(raw) => match raw.parse::<u64>() {
            Ok(v) => v,
            Err(_) => return json_error(400, "offset is invalid"),
        },
    };
    let truncate = match req.query_param("truncate") {
        None => offset == 0,
        Some(raw) => match raw.as_ref() {
            "true" | "1" => true,
            "false" | "0" => false,
            _ => return json_error(400, "truncate must be true or false"),
        },
    };
    let max_bytes = state.max_file_bytes;
    let body = req.body().to_vec();
    match veil::tokio::task::spawn_blocking(move || {
        write_chunk_blocking(&root, &rel, offset, truncate, &body, max_bytes)
    })
    .await
    {
        Ok(Ok((norm_path, written, total_size))) => Response::json(&json!({
            "path": norm_path,
            "written": written,
            "size": total_size,
        })),
        Ok(Err(err)) => json_error(err.status, &err.message),
        Err(_) => json_error(500, "file upload task failed"),
    }
}

#[veil::route(path = "/api/v1/files/download", method = "GET")]
async fn download_file(req: Request) -> Response {
    let Some(state) = req.state::<AppState>() else {
        return json_error(500, "server state is not initialized");
    };
    if let Err(resp) = require_bearer(&req, &state.auth_token) {
        return resp;
    }
    let root = match require_files_enabled(&state) {
        Ok(root) => root,
        Err(resp) => return resp,
    };
    let Some(rel) = req.query_param("path").map(|s| s.into_owned()) else {
        return json_error(400, "path is required");
    };
    let range_header = req.header("range").map(str::to_string);
    let max_bytes = state.max_file_bytes;
    match veil::tokio::task::spawn_blocking(move || {
        read_download_blocking(&root, &rel, range_header.as_deref(), max_bytes)
    })
    .await
    {
        Ok(Ok(dl)) => {
            let mut resp = Response::bytes(dl.data)
                .status(if dl.is_partial { 206 } else { 200 })
                .with_header("content-type", "application/octet-stream")
                .with_header("accept-ranges", "bytes")
                .with_header(
                    "content-disposition",
                    format!("attachment; filename=\"{}\"", sanitize_filename(&dl.name)),
                );
            if let Some(cr) = dl.content_range {
                resp = resp.with_header("content-range", cr);
            }
            resp
        }
        Ok(Err(err)) => json_error(err.status, &err.message),
        Err(_) => json_error(500, "file download task failed"),
    }
}

#[derive(Debug, Deserialize)]
struct MkdirRequest {
    path: String,
}

#[veil::route(path = "/api/v1/files/mkdir", method = "POST")]
async fn mkdir_api(req: Request) -> Response {
    let Some(state) = req.state::<AppState>() else {
        return json_error(500, "server state is not initialized");
    };
    if let Err(resp) = require_bearer(&req, &state.auth_token) {
        return resp;
    }
    let root = match require_files_enabled(&state) {
        Ok(root) => root,
        Err(resp) => return resp,
    };
    let body = match req.json::<MkdirRequest>() {
        Ok(body) => body,
        Err(err) => return json_error(400, &format!("invalid json: {err}")),
    };
    match veil::tokio::task::spawn_blocking(move || mkdir_blocking(&root, &body.path)).await {
        Ok(Ok(norm_path)) => Response::json(&json!({ "path": norm_path, "created": true })),
        Ok(Err(err)) => json_error(err.status, &err.message),
        Err(_) => json_error(500, "mkdir task failed"),
    }
}

#[veil::route(path = "/api/v1/files", method = "DELETE")]
async fn delete_file(req: Request) -> Response {
    let Some(state) = req.state::<AppState>() else {
        return json_error(500, "server state is not initialized");
    };
    if let Err(resp) = require_bearer(&req, &state.auth_token) {
        return resp;
    }
    let root = match require_files_enabled(&state) {
        Ok(root) => root,
        Err(resp) => return resp,
    };
    let Some(rel) = req.query_param("path").map(|s| s.into_owned()) else {
        return json_error(400, "path is required");
    };
    match veil::tokio::task::spawn_blocking(move || delete_blocking(&root, &rel)).await {
        Ok(Ok(norm_path)) => Response::json(&json!({ "path": norm_path, "deleted": true })),
        Ok(Err(err)) => json_error(err.status, &err.message),
        Err(_) => json_error(500, "delete task failed"),
    }
}

/// 相対パスを正規化し、`..`・絶対パス・NUL バイトを拒否する。
pub(crate) fn sanitize_rel_path(raw: &str) -> Result<PathBuf, FileApiError> {
    if raw.contains('\0') {
        return Err(FileApiError::new(400, "path contains NUL byte"));
    }
    let trimmed = raw.trim().replace('\\', "/");
    if trimmed.starts_with('/') {
        return Err(FileApiError::new(400, "absolute paths are not allowed"));
    }
    let mut clean = PathBuf::new();
    for comp in Path::new(&trimmed).components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(part) => clean.push(part),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(FileApiError::new(400, "path traversal is not allowed"));
            }
        }
    }
    Ok(clean)
}

fn path_to_slash(path: &Path) -> String {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(p) => Some(p.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn resolve_existing(root: &Path, rel: &Path) -> Result<PathBuf, FileApiError> {
    let candidate = root.join(rel);
    let canonical = fs::canonicalize(&candidate).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            FileApiError::new(404, "path not found")
        } else {
            FileApiError::new(400, format!("invalid path: {err}"))
        }
    })?;
    if !canonical.starts_with(root) {
        return Err(FileApiError::new(403, "path escapes files root"));
    }
    Ok(canonical)
}

fn resolve_create_target(root: &Path, rel: &Path) -> Result<PathBuf, FileApiError> {
    let Some(file_name) = rel.file_name() else {
        return Err(FileApiError::new(400, "file or directory name is required"));
    };
    let parent_rel = rel.parent().unwrap_or_else(|| Path::new(""));
    let parent_abs = resolve_existing(root, parent_rel)?;
    if !parent_abs.is_dir() {
        return Err(FileApiError::new(400, "parent path is not a directory"));
    }
    let target = parent_abs.join(file_name);
    if let Ok(meta) = fs::symlink_metadata(&target) {
        if meta.file_type().is_symlink() {
            return Err(FileApiError::new(
                403,
                "writing through symlinks is not allowed",
            ));
        }
    }
    Ok(target)
}

pub(crate) fn list_dir_blocking(
    root: &Path,
    raw_rel: &str,
) -> Result<(String, Vec<FileEntry>), FileApiError> {
    let rel = sanitize_rel_path(raw_rel)?;
    let dir = resolve_existing(root, &rel)?;
    if !dir.is_dir() {
        return Err(FileApiError::new(400, "path is not a directory"));
    }
    let mut entries = Vec::new();
    let rd = fs::read_dir(&dir).map_err(|err| FileApiError::new(500, format!("read_dir: {err}")))?;
    for item in rd {
        let Ok(entry) = item else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        let entry_path = entry.path();
        // ルート外を指すシンボリックリンクは一覧に出さない。
        let Ok(canon) = fs::canonicalize(&entry_path) else {
            continue;
        };
        if !canon.starts_with(root) {
            continue;
        }
        let Ok(meta) = fs::metadata(&canon) else {
            continue;
        };
        let modified_unix = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let child_rel = rel.join(&name);
        entries.push(FileEntry {
            name,
            path: path_to_slash(&child_rel),
            is_dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            modified_unix,
        });
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
    Ok((path_to_slash(&rel), entries))
}

pub(crate) fn write_chunk_blocking(
    root: &Path,
    raw_rel: &str,
    offset: u64,
    truncate: bool,
    data: &[u8],
    max_bytes: u64,
) -> Result<(String, usize, u64), FileApiError> {
    let rel = sanitize_rel_path(raw_rel)?;
    let end_pos = offset
        .checked_add(data.len() as u64)
        .ok_or_else(|| FileApiError::new(413, "file size overflow"))?;
    if end_pos > max_bytes {
        return Err(FileApiError::new(
            413,
            format!("file exceeds max_file_bytes ({max_bytes})"),
        ));
    }
    let target = resolve_create_target(root, &rel)?;
    if target.is_dir() {
        return Err(FileApiError::new(400, "target path is a directory"));
    }
    let mut opts = OpenOptions::new();
    opts.create(true).write(true);
    if truncate {
        opts.truncate(true);
    }
    let mut file = opts
        .open(&target)
        .map_err(|err| FileApiError::new(500, format!("failed to open file: {err}")))?;
    file.seek(SeekFrom::Start(offset))
        .map_err(|err| FileApiError::new(500, format!("failed to seek file: {err}")))?;
    file.write_all(data)
        .map_err(|err| FileApiError::new(500, format!("failed to write file: {err}")))?;
    let total_size = file
        .metadata()
        .map(|m| m.len())
        .unwrap_or(end_pos);
    Ok((path_to_slash(&rel), data.len(), total_size))
}

#[derive(Debug)]
pub(crate) struct DownloadPayload {
    pub name: String,
    pub data: Vec<u8>,
    pub is_partial: bool,
    pub content_range: Option<String>,
}

pub(crate) fn read_download_blocking(
    root: &Path,
    raw_rel: &str,
    range_header: Option<&str>,
    max_bytes: u64,
) -> Result<DownloadPayload, FileApiError> {
    let rel = sanitize_rel_path(raw_rel)?;
    let target = resolve_existing(root, &rel)?;
    if !target.is_file() {
        return Err(FileApiError::new(400, "path is not a regular file"));
    }
    let meta = fs::metadata(&target)
        .map_err(|err| FileApiError::new(500, format!("failed to stat file: {err}")))?;
    let total = meta.len();
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "download.bin".into());

    let (start, end, is_partial) = match range_header {
        Some(hdr) => {
            let (s, e) = parse_byte_range(hdr, total)?;
            (s, e, true)
        }
        None => {
            if total > max_bytes {
                return Err(FileApiError::new(
                    413,
                    format!(
                        "file size ({total}) exceeds max_file_bytes ({max_bytes}); use Range header"
                    ),
                ));
            }
            if total == 0 {
                return Ok(DownloadPayload {
                    name,
                    data: Vec::new(),
                    is_partial: false,
                    content_range: None,
                });
            }
            (0, total - 1, false)
        }
    };

    let len = (end - start + 1) as usize;
    if len as u64 > max_bytes {
        return Err(FileApiError::new(
            413,
            format!("requested range exceeds max_file_bytes ({max_bytes})"),
        ));
    }
    let mut file = fs::File::open(&target)
        .map_err(|err| FileApiError::new(500, format!("failed to open file: {err}")))?;
    file.seek(SeekFrom::Start(start))
        .map_err(|err| FileApiError::new(500, format!("failed to seek file: {err}")))?;
    let mut buf = vec![0u8; len];
    file.read_exact(&mut buf)
        .map_err(|err| FileApiError::new(500, format!("failed to read file: {err}")))?;
    let content_range = if is_partial {
        Some(format!("bytes {start}-{end}/{total}"))
    } else {
        None
    };
    Ok(DownloadPayload {
        name,
        data: buf,
        is_partial,
        content_range,
    })
}

pub(crate) fn mkdir_blocking(root: &Path, raw_rel: &str) -> Result<String, FileApiError> {
    let rel = sanitize_rel_path(raw_rel)?;
    let target = resolve_create_target(root, &rel)?;
    fs::create_dir(&target).map_err(|err| {
        if err.kind() == std::io::ErrorKind::AlreadyExists {
            FileApiError::new(409, "directory already exists")
        } else {
            FileApiError::new(500, format!("failed to create directory: {err}"))
        }
    })?;
    Ok(path_to_slash(&rel))
}

pub(crate) fn delete_blocking(root: &Path, raw_rel: &str) -> Result<String, FileApiError> {
    let rel = sanitize_rel_path(raw_rel)?;
    if rel.as_os_str().is_empty() {
        return Err(FileApiError::new(400, "cannot delete files root"));
    }
    let target = resolve_existing(root, &rel)?;
    if target == root {
        return Err(FileApiError::new(400, "cannot delete files root"));
    }
    if target.is_dir() {
        fs::remove_dir(&target).map_err(|err| {
            FileApiError::new(400, format!("failed to remove directory (must be empty): {err}"))
        })?;
    } else {
        fs::remove_file(&target)
            .map_err(|err| FileApiError::new(500, format!("failed to remove file: {err}")))?;
    }
    Ok(path_to_slash(&rel))
}

fn parse_byte_range(header: &str, total: u64) -> Result<(u64, u64), FileApiError> {
    if total == 0 {
        return Err(FileApiError::new(416, "range not satisfiable"));
    }
    let spec = header
        .trim()
        .strip_prefix("bytes=")
        .ok_or_else(|| FileApiError::new(416, "invalid range header"))?;
    let first = spec.split(',').next().unwrap_or("").trim();
    let (start_str, end_str) = first
        .split_once('-')
        .ok_or_else(|| FileApiError::new(416, "invalid range syntax"))?;
    if start_str.is_empty() {
        let suffix: u64 = end_str
            .parse()
            .map_err(|_| FileApiError::new(416, "invalid suffix range"))?;
        if suffix == 0 {
            return Err(FileApiError::new(416, "empty suffix range"));
        }
        let start = total.saturating_sub(suffix);
        return Ok((start, total - 1));
    }
    let start: u64 = start_str
        .parse()
        .map_err(|_| FileApiError::new(416, "invalid range start"))?;
    let end: u64 = if end_str.is_empty() {
        total - 1
    } else {
        end_str
            .parse::<u64>()
            .map_err(|_| FileApiError::new(416, "invalid range end"))?
            .min(total - 1)
    };
    if start > end || start >= total {
        return Err(FileApiError::new(416, "range not satisfiable"));
    }
    Ok((start, end))
}

fn sanitize_filename(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '"' | '\\' | '\r' | '\n' | ';' => '_',
            _ => c,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bridge-shellgate-files-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::canonicalize(dir).unwrap()
    }

    #[test]
    fn rejects_traversal_and_absolute_paths() {
        assert!(sanitize_rel_path("../secret").is_err());
        assert!(sanitize_rel_path("a/../../b").is_err());
        assert!(sanitize_rel_path("/etc/passwd").is_err());
        assert!(sanitize_rel_path("foo\0bar").is_err());
        assert_eq!(
            path_to_slash(&sanitize_rel_path("sub/file.txt").unwrap()),
            "sub/file.txt"
        );
    }

    #[test]
    fn chunked_upload_range_download_list_and_delete() {
        let root = temp_root("crud");
        mkdir_blocking(&root, "sub").unwrap();

        let (p, w1, s1) = write_chunk_blocking(&root, "sub/hello.txt", 0, true, b"hello ", 1024).unwrap();
        assert_eq!(p, "sub/hello.txt");
        assert_eq!(w1, 6);
        assert_eq!(s1, 6);

        let (_, w2, s2) = write_chunk_blocking(&root, "sub/hello.txt", 6, false, b"world", 1024).unwrap();
        assert_eq!(w2, 5);
        assert_eq!(s2, 11);

        // サイズ上限超過は 413
        let err = write_chunk_blocking(&root, "sub/big.bin", 0, true, &[0u8; 20], 10).unwrap_err();
        assert_eq!(err.status, 413);

        // 一覧
        let (dir_path, entries) = list_dir_blocking(&root, "sub").unwrap();
        assert_eq!(dir_path, "sub");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "hello.txt");
        assert_eq!(entries[0].size, 11);

        // 通常ダウンロード
        let full = read_download_blocking(&root, "sub/hello.txt", None, 1024).unwrap();
        assert!(!full.is_partial);
        assert_eq!(full.data, b"hello world");

        // Range ダウンロード
        let part = read_download_blocking(&root, "sub/hello.txt", Some("bytes=6-10"), 1024).unwrap();
        assert!(part.is_partial);
        assert_eq!(part.data, b"world");
        assert_eq!(part.content_range.as_deref(), Some("bytes 6-10/11"));

        // 削除（ルート自身は拒否）
        assert_eq!(delete_blocking(&root, "").unwrap_err().status, 400);
        delete_blocking(&root, "sub/hello.txt").unwrap();
        delete_blocking(&root, "sub").unwrap();
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn blocks_symlink_escape() {
        let root = temp_root("symlink");
        let outside = temp_root("outside");
        let outside_file = outside.join("secret.txt");
        fs::write(&outside_file, b"top-secret").unwrap();
        std::os::unix::fs::symlink(&outside_file, root.join("leak.txt")).unwrap();

        let err = read_download_blocking(&root, "leak.txt", None, 1024).unwrap_err();
        assert_eq!(err.status, 403);

        let err = write_chunk_blocking(&root, "leak.txt", 0, true, b"x", 1024).unwrap_err();
        assert_eq!(err.status, 403);

        let (_, entries) = list_dir_blocking(&root, "").unwrap();
        assert!(entries.is_empty());

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }
}
