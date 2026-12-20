use crate::to_wide_null;
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::Write;
use std::mem::size_of;
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use windows::Win32::Security::Cryptography::{
    BCryptCloseAlgorithmProvider, BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash,
    BCryptHashData, BCryptOpenAlgorithmProvider, BCRYPT_ALG_HANDLE, BCRYPT_HASH_HANDLE,
    BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS, BCRYPT_SHA256_ALGORITHM,
};

const READ_CHUNK_SIZE: usize = 32 * 1024;
const SHA256_LEN: usize = 32;

/// 下载被调用方主动取消时返回的内部哨兵错误文案。
pub const DOWNLOAD_CANCELLED_ERR: &str = "__DOWNLOAD_CANCELLED__";

/// WinHTTP 句柄 RAII 守卫，防止错误早退导致句柄泄漏。
struct WinHttpHandle(*mut c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// Windows CNG 算法句柄 RAII 守卫。
struct AlgHandle(BCRYPT_ALG_HANDLE);

impl Drop for AlgHandle {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe {
                let _ = BCryptCloseAlgorithmProvider(self.0, 0);
            }
        }
    }
}

/// Windows CNG 哈希句柄 RAII 守卫。
struct HashHandle(BCRYPT_HASH_HANDLE);

impl Drop for HashHandle {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe {
                let _ = BCryptDestroyHash(self.0);
            }
        }
    }
}

/// 增量 SHA-256 哈希计算器（复用 Windows 原生 CNG，不引入第三方加密库）。
struct Sha256Hasher {
    _alg: AlgHandle,
    hash: HashHandle,
}

impl Sha256Hasher {
    fn new() -> Result<Self, String> {
        let mut alg = BCRYPT_ALG_HANDLE::default();
        let status = unsafe {
            BCryptOpenAlgorithmProvider(
                &mut alg,
                BCRYPT_SHA256_ALGORITHM,
                PCWSTR::null(),
                BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0),
            )
        };
        if !status.is_ok() {
            return Err(format!("初始化 SHA-256 算法失败: 0x{:08X}", status.0));
        }
        let alg_guard = AlgHandle(alg);

        let mut hash = BCRYPT_HASH_HANDLE::default();
        let status = unsafe { BCryptCreateHash(alg_guard.0, &mut hash, None, None, 0) };
        if !status.is_ok() {
            return Err(format!("创建 SHA-256 哈希对象失败: 0x{:08X}", status.0));
        }
        Ok(Self {
            _alg: alg_guard,
            hash: HashHandle(hash),
        })
    }

    fn update(&mut self, data: &[u8]) -> Result<(), String> {
        if data.is_empty() {
            return Ok(());
        }
        let status = unsafe { BCryptHashData(self.hash.0, data, 0) };
        if !status.is_ok() {
            return Err(format!("更新 SHA-256 摘要失败: 0x{:08X}", status.0));
        }
        Ok(())
    }

    fn finish_hex(self) -> Result<String, String> {
        let mut digest = [0u8; SHA256_LEN];
        let status = unsafe { BCryptFinishHash(self.hash.0, &mut digest, 0) };
        if !status.is_ok() {
            return Err(format!("完成 SHA-256 计算失败: 0x{:08X}", status.0));
        }
        let mut hex = String::with_capacity(SHA256_LEN * 2);
        for b in digest {
            hex.push_str(&format!("{b:02x}"));
        }
        Ok(hex)
    }
}

/// 解析 HTTPS URL 为 `(host, port, path_and_query)`。
fn parse_https_url(url: &str) -> Result<(String, u16, String), String> {
    let rest = url
        .trim()
        .strip_prefix("https://")
        .ok_or_else(|| "仅支持 HTTPS 更新地址".to_string())?;
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx..].to_string()),
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err("无效的更新 URL 主机部分".to_string());
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => {
            let parsed = p
                .parse::<u16>()
                .map_err(|_| "更新 URL 端口无效".to_string())?;
            (h.to_string(), parsed)
        }
        None => (authority.to_string(), 443),
    };
    if host.is_empty() {
        return Err("更新 URL 缺少主机名".to_string());
    }
    Ok((host, port, path))
}

/// 通过 WinHTTP 执行流式 HTTPS GET 请求（自动继承系统代理），支持进度回调与中止下载。
fn winhttp_get_stream(
    url: &str,
    user_agent: &str,
    max_bytes: usize,
    on_chunk: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    on_progress: &mut dyn FnMut(u64, Option<u64>) -> bool,
) -> Result<(), String> {
    let (host, port, path) = parse_https_url(url)?;
    let ua_w = to_wide_null(user_agent);
    let host_w = to_wide_null(&host);
    let path_w = to_wide_null(&path);
    let verb_w = to_wide_null("GET");

    let session = WinHttpHandle(unsafe {
        WinHttpOpen(
            PCWSTR(ua_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    });
    if session.0.is_null() {
        return Err("创建 WinHTTP 会话失败".to_string());
    }
    unsafe {
        let _ = WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 30_000);
    }

    let connect = WinHttpHandle(unsafe { WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0) });
    if connect.0.is_null() {
        return Err(format!("连接更新服务器失败: {host}"));
    }

    let request = WinHttpHandle(unsafe {
        WinHttpOpenRequest(
            connect.0,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    });
    if request.0.is_null() {
        return Err("创建 HTTP 请求失败".to_string());
    }

    unsafe {
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)
            .map_err(|e| format!("发送更新请求失败: {e}"))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())
            .map_err(|e| format!("接收更新响应失败: {e}"))?;
    }

    let mut status_code: u32 = 0;
    let mut status_size = size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status_code as *mut u32 as *mut c_void),
            &mut status_size,
            std::ptr::null_mut(),
        )
        .map_err(|e| format!("读取 HTTP 状态码失败: {e}"))?;
    }
    if status_code != 200 {
        return Err(format!("服务器返回异常状态码: HTTP {status_code}"));
    }

    let mut content_length_raw: u32 = 0;
    let mut cl_size = size_of::<u32>() as u32;
    let content_length = unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut content_length_raw as *mut u32 as *mut c_void),
            &mut cl_size,
            std::ptr::null_mut(),
        )
        .ok()
        .and(if content_length_raw > 0 {
            Some(content_length_raw as u64)
        } else {
            None
        })
    };

    if !on_progress(0, content_length) {
        return Err(DOWNLOAD_CANCELLED_ERR.to_string());
    }

    let mut total: usize = 0;
    let mut buf = vec![0u8; READ_CHUNK_SIZE];
    loop {
        let mut available: u32 = 0;
        unsafe {
            WinHttpQueryDataAvailable(request.0, &mut available)
                .map_err(|e| format!("查询可读响应字节数失败: {e}"))?;
        }
        if available == 0 {
            break;
        }
        let to_read = (available as usize).min(buf.len());
        let mut read: u32 = 0;
        unsafe {
            WinHttpReadData(
                request.0,
                buf.as_mut_ptr() as *mut c_void,
                to_read as u32,
                &mut read,
            )
            .map_err(|e| format!("读取更新响应数据失败: {e}"))?;
        }
        if read == 0 {
            break;
        }
        total = total.saturating_add(read as usize);
        if total > max_bytes {
            return Err("更新响应体积超出安全上限".to_string());
        }
        on_chunk(&buf[..read as usize])?;
        if !on_progress(total as u64, content_length) {
            return Err(DOWNLOAD_CANCELLED_ERR.to_string());
        }
    }

    Ok(())
}

/// 计算字节切片的小写十六进制 SHA-256 摘要。
pub fn sha256_bytes(data: &[u8]) -> Result<String, String> {
    let mut hasher = Sha256Hasher::new()?;
    hasher.update(data)?;
    hasher.finish_hex()
}

/// 发送 HTTPS GET 请求并返回完整响应字节。
pub fn http_get_bytes(url: &str, user_agent: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    winhttp_get_stream(
        url,
        user_agent,
        max_bytes,
        &mut |chunk| {
            out.extend_from_slice(chunk);
            Ok(())
        },
        &mut |_, _| true,
    )?;
    Ok(out)
}

/// 将 HTTPS 文件流式下载至指定路径，并同步计算返回小写 SHA-256 摘要（失败时清理半成品文件）。
pub fn http_download_to_file_and_sha256(
    url: &str,
    user_agent: &str,
    dest_path: &Path,
    max_bytes: usize,
) -> Result<String, String> {
    http_download_to_file_and_sha256_with_progress(url, user_agent, dest_path, max_bytes, |_, _| {
        true
    })
}

/// 流式下载更新文件并计算 SHA-256，支持按块回报进度 `(已下载字节, 总字节)`；回调返回 `false` 时中止下载并清理半成品文件。
pub fn http_download_to_file_and_sha256_with_progress<F>(
    url: &str,
    user_agent: &str,
    dest_path: &Path,
    max_bytes: usize,
    mut on_progress: F,
) -> Result<String, String>
where
    F: FnMut(u64, Option<u64>) -> bool,
{
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建临时更新目录失败: {e}"))?;
    }
    let mut file = File::create(dest_path).map_err(|e| format!("创建更新文件失败: {e}"))?;
    let mut hasher = Sha256Hasher::new()?;

    let stream_res = winhttp_get_stream(
        url,
        user_agent,
        max_bytes,
        &mut |chunk| {
            file.write_all(chunk)
                .map_err(|e| format!("写入更新文件失败: {e}"))?;
            hasher.update(chunk)
        },
        &mut on_progress,
    );
    if let Err(err) = stream_res {
        drop(file);
        let _ = fs::remove_file(dest_path);
        return Err(err);
    }
    if let Err(err) = file.flush() {
        drop(file);
        let _ = fs::remove_file(dest_path);
        return Err(format!("刷新更新文件缓冲失败: {err}"));
    }
    drop(file);

    hasher.finish_hex()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_https_url_handles_default_and_custom_port() {
        assert_eq!(
            parse_https_url("https://github.com/lzt-T/PaneDesk/releases/latest"),
            Ok((
                "github.com".to_string(),
                443,
                "/lzt-T/PaneDesk/releases/latest".to_string()
            ))
        );
        assert_eq!(
            parse_https_url("https://example.com:8443"),
            Ok(("example.com".to_string(), 8443, "/".to_string()))
        );
        assert!(parse_https_url("http://github.com/foo").is_err());
        assert!(parse_https_url("https://user@github.com/foo").is_err());
    }

    #[test]
    fn sha256_bytes_matches_known_vector() {
        assert_eq!(
            sha256_bytes(b"abc").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
