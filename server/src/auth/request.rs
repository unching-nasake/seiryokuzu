use axum::http::{header, HeaderMap};
use std::net::{IpAddr, SocketAddr};
use std::str::FromStr;

/// レート制限・WS接続カウント用に IP を正規化する（IPv4-mapped IPv6 は IPv4 化、IPv6 は /64 プレフィックス単位）
pub fn normalize_ip_for_rate_limit(ip: IpAddr) -> String {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => {
            let masked = u128::from(v6) & (!0u128 << 64);
            format!("{}/64", std::net::Ipv6Addr::from(masked))
        }
    }
}

/// Config に基づいて信頼済みプロキシを検証したうえでクライアントの正規化前 IpAddr を抽出し、プロキシフォールバック発生フラグとともに返す
pub fn extract_client_ip_addr_with_fallback_flag(
    addr: SocketAddr,
    headers: &HeaderMap,
    config: &crate::config::Config,
) -> (IpAddr, bool) {
    use crate::config::ProxyIpHeader;

    let raw_socket_ip = addr.ip();
    if !config.is_trusted_proxy(raw_socket_ip) {
        return (raw_socket_ip.to_canonical(), false);
    }

    let hops = config.proxy_trusted_hops.clamp(1, 10);
    // 先頭側ヘッダに非 UTF-8 バイトが混入していても、右から数えて対象ホップのみを UTF-8 検証する
    let parse_last_xff = || -> Option<IpAddr> {
        let xff_vals: Vec<&[u8]> = headers
            .get_all("x-forwarded-for")
            .iter()
            .map(|v| v.as_bytes())
            .collect();
        let item_bytes = xff_vals
            .iter()
            .rev()
            .flat_map(|bytes| bytes.rsplit(|&b| b == b','))
            .nth(hops - 1)?;
        let item_str = std::str::from_utf8(item_bytes).ok()?;
        IpAddr::from_str(item_str.trim()).ok()
    };
    let parse_last_real_ip = || -> Option<IpAddr> {
        let val = headers.get_all("x-real-ip").iter().next_back()?.to_str().ok()?;
        IpAddr::from_str(val.trim()).ok()
    };
    let parse_cf_ip = || -> Option<IpAddr> {
        let val = headers
            .get_all("cf-connecting-ip")
            .iter()
            .next_back()?
            .to_str()
            .ok()?;
        IpAddr::from_str(val.trim()).ok()
    };

    let (extracted, fell_back) = match config.proxy_ip_header {
        ProxyIpHeader::CfConnectingIp => match parse_cf_ip() {
            Some(ip) => (ip, false),
            None => (raw_socket_ip, true),
        },
        ProxyIpHeader::XRealIp => match parse_last_real_ip() {
            Some(ip) => (ip, false),
            None => (raw_socket_ip, true),
        },
        ProxyIpHeader::XForwardedFor => match parse_last_xff() {
            Some(ip) => (ip, false),
            None => (raw_socket_ip, true),
        },
        ProxyIpHeader::Auto => {
            if headers.get("x-forwarded-for").is_some() {
                match parse_last_xff() {
                    Some(ip) => (ip, false),
                    None => (raw_socket_ip, true),
                }
            } else if headers.get("x-real-ip").is_some() {
                match parse_last_real_ip() {
                    Some(ip) => (ip, false),
                    None => (raw_socket_ip, true),
                }
            } else {
                (raw_socket_ip, true)
            }
        }
    };
    (extracted.to_canonical(), fell_back)
}

/// Config に基づいて信頼済みプロキシを検証したうえでクライアント IP を抽出し、プロキシフォールバック発生フラグとともに返す
pub fn extract_client_ip_with_fallback_flag(
    addr: SocketAddr,
    headers: &HeaderMap,
    config: &crate::config::Config,
) -> (String, bool) {
    let (ip, fell_back) = extract_client_ip_addr_with_fallback_flag(addr, headers, config);
    (normalize_ip_for_rate_limit(ip), fell_back)
}

/// Config に基づいて信頼済みプロキシを検証したうえでクライアントの正確な IP 文字列（IPv6 の /64 マスクなし）を返す
pub fn extract_client_ip_exact(
    addr: SocketAddr,
    headers: &HeaderMap,
    config: &crate::config::Config,
) -> Option<String> {
    let (ip, fallback) = extract_client_ip_addr_with_fallback_flag(addr, headers, config);
    (!fallback).then(|| ip.to_string())
}

/// 記録対象外（未記録扱い）とする IP かどうかを判定する
pub fn is_unrecorded_ip(ip: &str) -> bool {
    ip == "127.0.0.1" || ip == "::1"
}

/// IP 文字列を記録用に正規化する（`127.0.0.1`・`::1` や空文字は未記録 `None` とする）
pub fn normalize_recorded_ip(ip: Option<String>) -> Option<String> {
    ip.filter(|s| !s.is_empty() && !is_unrecorded_ip(s))
}

/// Config に基づいてクライアントの正確な IP を抽出し、記録対象外（`127.0.0.1`・`::1`）の場合は `None` を返す
pub fn extract_recorded_client_ip(
    addr: SocketAddr,
    headers: &HeaderMap,
    config: &crate::config::Config,
) -> Option<String> {
    let ip = extract_client_ip_exact(addr, headers, config)?;
    if is_unrecorded_ip(&ip) {
        None
    } else {
        Some(ip)
    }
}

/// RFC 8941 Structured Field Values の String 形式（例: `"Pixel 8"`）から安全な文字列を抽出する
fn extract_ch_string(headers: &HeaderMap, name: &str, max_chars: usize) -> Option<String> {
    let raw = headers.get(name)?.to_str().ok()?.trim();
    let unquoted = if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        let inner = &raw[1..raw.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(escaped) = chars.next() {
                    out.push(escaped);
                }
            } else {
                out.push(c);
            }
        }
        out
    } else {
        raw.to_string()
    };
    let sanitized: String = unquoted
        .chars()
        .filter(|c| !c.is_control() && *c != '[' && *c != ']')
        .take(max_chars)
        .collect();
    let trimmed = sanitized.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Android の Sec-CH-UA-Platform-Version（例: "14.0.0"）を簡潔な形式（例: "14"）に正規化する
fn normalize_android_platform_version(raw: &str) -> Option<String> {
    let mut parts: Vec<&str> = raw.split('.').collect();
    if parts.is_empty()
        || parts
            .iter()
            .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    while parts.len() > 1 && *parts.last().unwrap_or(&"") == "0" {
        parts.pop();
    }
    if parts.len() == 1 && parts[0] == "0" {
        return None;
    }
    Some(parts.join("."))
}

/// Android 端末の Client Hints ヘッダから付記用サフィックス（例: `[CH: Android 14; Pixel 8]`）を生成する
fn extract_android_client_hints_suffix(headers: &HeaderMap, ua: &str) -> Option<String> {
    let platform = extract_ch_string(headers, "sec-ch-ua-platform", 32);
    let is_android = match platform.as_deref() {
        Some(p) => p.eq_ignore_ascii_case("android"),
        None => ua.contains("Android"),
    };
    if !is_android {
        return None;
    }
    let version = extract_ch_string(headers, "sec-ch-ua-platform-version", 32)
        .and_then(|v| normalize_android_platform_version(&v));
    let model = extract_ch_string(headers, "sec-ch-ua-model", 64);
    match (version, model) {
        (Some(v), Some(m)) => Some(format!("[CH: Android {v}; {m}]")),
        (Some(v), None) => Some(format!("[CH: Android {v}]")),
        (None, Some(m)) => Some(format!("[CH: Android; {m}]")),
        (None, None) => None,
    }
}

/// User-Agent 末尾に付記する Client Hints サフィックスの開始マーカー
pub const ANDROID_CH_SUFFIX_PREFIX: &str = " [CH: ";

/// User-Agent の最大保存文字数
pub const MAX_USER_AGENT_CHARS: usize = 512;

/// 同一ベース UA の CH なし更新（例: WebSocket 接続）で既存の `[CH: ...]` サフィックスを上書き消去しないようマージする
pub fn merge_user_agent_preserving_ch(
    existing: Option<String>,
    incoming: Option<String>,
) -> Option<String> {
    let Some(new_ua) = incoming else {
        return existing;
    };
    if let Some(old_ua) = existing {
        if !new_ua.contains(ANDROID_CH_SUFFIX_PREFIX) {
            if let Some((old_base, _)) = old_ua.rsplit_once(ANDROID_CH_SUFFIX_PREFIX) {
                if !old_base.is_empty()
                    && (new_ua == old_base
                        || (old_ua.chars().count() >= MAX_USER_AGENT_CHARS
                            && new_ua.starts_with(old_base)))
                {
                    return Some(old_ua);
                }
            }
        }
    }
    Some(new_ua)
}

/// User-Agent ヘッダから制御文字を除いた安全な文字列（最大 512 文字）を抽出する
/// Android の Client Hints（Sec-CH-UA-Platform-Version / Sec-CH-UA-Model）がある場合は末尾に付記する
pub fn extract_user_agent(headers: &HeaderMap) -> Option<String> {
    const MAX_UA_CHARS: usize = MAX_USER_AGENT_CHARS;
    let raw = headers.get(header::USER_AGENT)?.to_str().ok()?;
    let sanitized: String = raw.chars().filter(|c| !c.is_control()).collect();
    let trimmed = sanitized.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(suffix) = extract_android_client_hints_suffix(headers, trimmed) {
        let suffix_chars = suffix.chars().count();
        let max_ua_chars = MAX_UA_CHARS.saturating_sub(suffix_chars + 1);
        let ua_part: String = trimmed.chars().take(max_ua_chars).collect();
        let ua_part = ua_part.trim_end();
        return Some(format!("{ua_part} {suffix}"));
    }
    let truncated: String = trimmed.chars().take(MAX_UA_CHARS).collect();
    Some(truncated)
}

/// Config に基づいて信頼済みプロキシを検証したうえでクライアント IP を抽出し、レート制限用に正規化する
pub fn extract_client_ip_with_config(
    addr: SocketAddr,
    headers: &HeaderMap,
    config: &crate::config::Config,
) -> String {
    extract_client_ip_with_fallback_flag(addr, headers, config).0
}

/// 全 Cookie ヘッダから指定名のクッキー値を取得する（空値は無視して後続を探索）
pub fn extract_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    for val in headers.get_all(header::COOKIE) {
        let Ok(raw) = val.to_str() else {
            continue;
        };
        for pair in raw.split(';') {
            if let Some((k, v)) = pair.trim().split_once('=') {
                if k.trim() == name {
                    let val_trimmed = v.trim();
                    if !val_trimmed.is_empty() {
                        return Some(val_trimmed.to_string());
                    }
                }
            }
        }
    }
    None
}

/// セッション設定用 Set-Cookie ヘッダ値を組み立てる
pub fn build_session_cookie(
    name: &str,
    value: &str,
    max_age_secs: i64,
    same_site: &str,
    secure: bool,
) -> String {
    let secure_attr = if secure { "; Secure" } else { "" };
    format!(
        "{}={}; HttpOnly; SameSite={}; Path=/; Max-Age={}{}",
        name, value, same_site, max_age_secs, secure_attr
    )
}

/// Referer ヘッダからホスト部と HTTPS かどうかを抽出する（スキーム大小文字無視）
fn extract_referer_host(referer: &str) -> Option<(&str, bool)> {
    let (rest, is_https) = if referer
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
    {
        (&referer[8..], true)
    } else if referer
        .get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
    {
        (&referer[7..], false)
    } else {
        return None;
    };
    let host = rest.split(['/', '?', '#']).next()?;
    if host.is_empty() {
        return None;
    }
    Some((host, is_https))
}

/// スキームに応じたデフォルトポート（:443 / :80）を除去してホスト表記を正規化する
fn normalize_host_port(host: &str, is_https: bool) -> &str {
    let default_port = if is_https { ":443" } else { ":80" };
    host.strip_suffix(default_port).unwrap_or(host)
}

/// オリジン文字列を `(正規化オリジン, 正規化小文字ホスト, is_https)` へ正規化する
fn normalize_origin_for_compare(raw: &str) -> Option<(String, String, bool)> {
    let norm = crate::config::validate_and_normalize_origin(raw)?;
    let (is_https, host) = if let Some(h) = norm.strip_prefix("https://") {
        (true, h)
    } else if let Some(h) = norm.strip_prefix("http://") {
        (false, h)
    } else {
        return None;
    };
    Some((norm.clone(), host.to_string(), is_https))
}

/// 開発モード時に許可するローカルホストオリジンか判定する
pub(super) fn is_dev_local_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" || lower == "127.0.0.1" || lower == "[::1]" {
        return true;
    }
    if let Some(port) = lower
        .strip_prefix("localhost:")
        .or_else(|| lower.strip_prefix("127.0.0.1:"))
        .or_else(|| lower.strip_prefix("[::1]:"))
    {
        return !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit());
    }
    false
}

/// X-Forwarded-Proto の末尾ヘッダ右端要素から HTTPS 終端か判定する
fn is_forwarded_https(headers: &HeaderMap) -> bool {
    headers
        .get_all("x-forwarded-proto")
        .iter()
        .next_back()
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.rsplit(',').next())
        .map(|p| p.trim().eq_ignore_ascii_case("https"))
        .unwrap_or(false)
}

/// 単一ヘッダの UTF-8 文字列を取得する（複数ヘッダまたは非 UTF-8 の場合は Err）
fn get_single_header_str(
    headers: &HeaderMap,
    name: impl axum::http::header::AsHeaderName,
) -> Result<Option<&str>, ()> {
    let mut iter = headers.get_all(name).iter();
    let Some(first) = iter.next() else {
        return Ok(None);
    };
    if iter.next().is_some() {
        return Err(());
    }
    first.to_str().map(|s| Some(s.trim())).map_err(|_| ())
}

/// リクエストが同一オリジンまたは許可されたオリジンからのものか検証する
pub fn is_same_origin_request(
    headers: &HeaderMap,
    allowed_origins: &[String],
    dev_mode: bool,
    trust_proxy: bool,
    require_https: bool,
) -> bool {
    // 複数 Host ヘッダまたは非 UTF-8 Host ヘッダによるヘッダインジェクションを拒否する
    let Ok(host_header) = get_single_header_str(headers, header::HOST) else {
        return false;
    };
    let effective_https = require_https || (trust_proxy && is_forwarded_https(headers));

    let Ok(origin_header) = get_single_header_str(headers, header::ORIGIN) else {
        return false;
    };
    if let Some(origin) = origin_header {
        let Some((norm_origin, norm_origin_host, is_https)) =
            normalize_origin_for_compare(origin)
        else {
            return false;
        };
        // HTTPS 環境（または信頼プロキシの HTTPS 終端）での HTTP オリジンからのスキームダウングレードを拒否する
        if effective_https && !is_https {
            return false;
        }
        if allowed_origins.iter().any(|allowed| {
            normalize_origin_for_compare(allowed)
                .map(|(norm_allowed, _, _)| norm_allowed == norm_origin)
                .unwrap_or_else(|| allowed == origin)
        }) {
            return true;
        }
        if let Some(host) = host_header {
            let host_lower = host.to_ascii_lowercase();
            let norm_host = normalize_host_port(&host_lower, is_https);
            if norm_origin_host == norm_host {
                return true;
            }
        }
        if dev_mode && is_dev_local_host(&norm_origin_host) {
            return true;
        }
        return false;
    }

    // Origin ヘッダがない場合は Sec-Fetch-Site を same-origin のみ許容する
    let Ok(sfs_header) = get_single_header_str(headers, "sec-fetch-site") else {
        return false;
    };
    if let Some(sfs) = sfs_header {
        return sfs.eq_ignore_ascii_case("same-origin");
    }

    // Origin と Sec-Fetch-Site が両方欠落している場合は Referer のホスト一致を確認する
    let Ok(referer_header) = get_single_header_str(headers, header::REFERER) else {
        return false;
    };
    if let Some(referer) = referer_header {
        let Some((ref_host, is_https)) = extract_referer_host(referer) else {
            return false;
        };
        // HTTPS 環境（または信頼プロキシの HTTPS 終端）での HTTP リファラからのスキームダウングレードを拒否する
        if effective_https && !is_https {
            return false;
        }
        let ref_host_lower = ref_host.to_ascii_lowercase();
        let norm_ref_host = normalize_host_port(&ref_host_lower, is_https);
        let norm_ref_origin = format!(
            "{}://{}",
            if is_https { "https" } else { "http" },
            norm_ref_host
        );
        if allowed_origins.iter().any(|allowed| {
            normalize_origin_for_compare(allowed)
                .map(|(norm_allowed, _, _)| norm_allowed == norm_ref_origin)
                .unwrap_or(false)
        }) {
            return true;
        }
        if let Some(host) = host_header {
            let host_lower = host.to_ascii_lowercase();
            let norm_host = normalize_host_port(&host_lower, is_https);
            if norm_ref_host == norm_host {
                return true;
            }
        }
        if dev_mode && is_dev_local_host(norm_ref_host) {
            return true;
        }
        return false;
    }

    // Origin / Sec-Fetch-Site / Referer がすべて欠落している場合は本番モードではフェイルクローズ
    dev_mode
}

/// WebSocket 接続の Origin を検証する（Origin ヘッダ必須）
pub fn is_valid_ws_origin(
    headers: &HeaderMap,
    allowed_origins: &[String],
    dev_mode: bool,
    trust_proxy: bool,
    require_https: bool,
) -> bool {
    if headers.get(header::ORIGIN).is_none() {
        return false;
    }
    is_same_origin_request(headers, allowed_origins, dev_mode, trust_proxy, require_https)
}

/// 管理セッション専用。監視用 Bearer は別に検証する。
pub fn admin_session_token(headers: &HeaderMap) -> Option<String> {
    extract_cookie(headers, "seiryokuzu_admin_session").or_else(|| {
        headers.get("x-admin-token")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    })
}
