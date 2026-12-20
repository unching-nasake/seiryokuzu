use super::MAX_PUSH_ENDPOINT_LEN;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use p256::PublicKey;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use url::{Host, Url};

const DEFAULT_ALLOWED_PUSH_EXACT_HOSTS: &[&str] = &["fcm.googleapis.com"];
const DEFAULT_ALLOWED_PUSH_HOST_SUFFIXES: &[&str] = &[
    ".push.services.mozilla.com",
    ".push.apple.com",
    ".notify.windows.com",
    ".push.samsungosp.com",
    ".webpush.microsoft.com",
];

fn matches_host_pattern(host_clean: &str, pattern: &str) -> bool {
    let pat = pattern.trim().to_ascii_lowercase();
    let pat = pat.trim_end_matches('.');
    if pat.is_empty() {
        return false;
    }
    if let Some(base) = pat.strip_prefix('.') {
        !base.is_empty() && (host_clean == base || host_clean.ends_with(pat))
    } else {
        host_clean == pat
    }
}

pub(super) fn is_allowed_push_host(host_clean: &str, extra_allowed_hosts: &[String]) -> bool {
    DEFAULT_ALLOWED_PUSH_EXACT_HOSTS
        .iter()
        .any(|&h| host_clean == h)
        || DEFAULT_ALLOWED_PUSH_HOST_SUFFIXES
            .iter()
            .any(|&suffix| matches_host_pattern(host_clean, suffix))
        || extra_allowed_hosts
            .iter()
            .any(|pat| matches_host_pattern(host_clean, pat))
}

/// Web Push 購読エンドポイント URL を許可ホスト一覧（標準ブラウザ Push サービス＋追加許可設定）で検証し、正規化済み URL 文字列を返す
pub fn validate_push_endpoint_with_allowlist(
    raw: &str,
    extra_allowed_hosts: &[String],
) -> Result<String, String> {
    let parsed = normalize_push_endpoint(raw)?;
    // 非 ASCII 文字のエンコード後にも配信時の入力上限を満たすものだけ保存する。
    if parsed.as_str().len() > MAX_PUSH_ENDPOINT_LEN {
        return Err("Push エンドポイント URL の長さが不正です".to_string());
    }
    if !is_allowed_push_host(parsed.host_str().unwrap_or_default(), extra_allowed_hosts) {
        return Err("許可されていない Push エンドポイントホストです".to_string());
    }
    Ok(parsed.to_string())
}

// 解除は登録時の表記に揃え、許可対象から外れた配信先も照合する。送信時は別途ホスト検証が必須。
pub(crate) fn normalize_push_endpoint(raw: &str) -> Result<Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_PUSH_ENDPOINT_LEN {
        return Err("Push エンドポイント URL の長さが不正です".to_string());
    }
    let mut parsed = Url::parse(trimmed)
        .map_err(|_| "Push エンドポイント URL の形式が不正です".to_string())?;
    if parsed.scheme() != "https" {
        return Err("Push エンドポイント URL は https:// のみ許可されています".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Push エンドポイント URL に認証情報は含められません".to_string());
    }
    if parsed.port().is_some_and(|p| p != 443) {
        return Err("Push エンドポイント URL のポートは 443 のみ許可されています".to_string());
    }
    let host = match parsed.host() {
        Some(Host::Domain(d)) => d.to_ascii_lowercase(),
        Some(Host::Ipv4(_)) | Some(Host::Ipv6(_)) | None => {
            return Err("Push エンドポイント URL に IP アドレス直接指定は使用できません".to_string());
        }
    };
    let host_clean = host.trim_end_matches('.');
    if host_clean.is_empty()
        || host_clean == "localhost"
        || host_clean.ends_with(".localhost")
        || host_clean.ends_with(".local")
        || host_clean.ends_with(".internal")
    {
        return Err("許可されていない Push エンドポイントホストです".to_string());
    }
    if host != host_clean {
        parsed
            .set_host(Some(host_clean))
            .map_err(|_| "Push エンドポイント URL のホスト形式が不正です".to_string())?;
    }
    Ok(parsed)
}

/// 標準のブラウザ Web Push サービスホストのみでエンドポイント URL を検証する
#[cfg(test)]
pub fn validate_push_endpoint(raw: &str) -> Result<String, String> {
    validate_push_endpoint_with_allowlist(raw, &[])
}

/// クライアントの Web Push 暗号鍵（p256dh: 非圧縮65B, auth: 16B）を検証する
pub fn validate_push_keys(p256dh: &str, auth: &str) -> Result<(), String> {
    let pub_bytes = URL_SAFE_NO_PAD
        .decode(p256dh.trim())
        .map_err(|_| "Push 公開鍵 (p256dh) の形式が不正です".to_string())?;
    if pub_bytes.len() != 65 {
        return Err("Push 公開鍵 (p256dh) の長さが不正です".to_string());
    }
    PublicKey::from_sec1_bytes(&pub_bytes)
        .map_err(|_| "Push 公開鍵 (p256dh) が有効な P-256 点ではありません".to_string())?;

    let auth_bytes = URL_SAFE_NO_PAD
        .decode(auth.trim())
        .map_err(|_| "Push 認証シークレット (auth) の形式が不正です".to_string())?;
    if auth_bytes.len() != 16 {
        return Err("Push 認証シークレット (auth) の長さが不正です".to_string());
    }
    Ok(())
}

/// IPv4 アドレスがグローバルに到達可能な公開 IP か判定する
fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let oct = ip.octets();
    let is_cgnat = oct[0] == 100 && (oct[1] & 0b1100_0000) == 64;
    let is_ietf_protocol = oct[0] == 192 && oct[1] == 0 && oct[2] == 0;
    let is_benchmark = oct[0] == 198 && (oct[1] == 18 || oct[1] == 19);
    let is_reserved_high = oct[0] >= 240;
    let is_this_net = oct[0] == 0;
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || is_cgnat
        || is_ietf_protocol
        || is_benchmark
        || is_reserved_high
        || is_this_net)
}

/// IPv6 アドレスがグローバルユニキャスト (`2000::/3`) 内の到達可能な公開 IP か判定する
pub(super) fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_ipv4(v4);
    }
    let seg = ip.segments();
    // グローバルユニキャスト (2000::/3) 外はすべて拒否（ループバック・未指定・マルチキャスト・ULA・リンクローカル・NAT64・互換帯域を含む）
    if (seg[0] & 0xe000) != 0x2000 {
        return false;
    }
    // IETF Protocol Assignments (2001::/23: Teredo 2001:0::/32, Benchmarking 2001:2::/48 等を含む)
    let is_ietf_protocol = seg[0] == 0x2001 && (seg[1] & 0xfe00) == 0;
    // Documentation (2001:db8::/32, RFC 9637 3fff::/20)
    let is_doc = (seg[0] == 0x2001 && seg[1] == 0x0db8)
        || (seg[0] == 0x3fff && (seg[1] & 0xf000) == 0);
    // 6to4 (2002::/16)
    let is_6to4 = seg[0] == 0x2002;
    !(is_ietf_protocol || is_doc || is_6to4)
}

/// DNS 解決結果がすべて公開 IP であることを検証するための判定関数
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

/// 名前解決された全 IP がグローバル公開 IP のみである場合に限り接続を許可する DNS リゾルバ（SSRF / DNS Rebinding 防止）
pub(super) struct SafePublicDnsResolver;

impl Resolve for SafePublicDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let host = name.as_str().to_string();
            let resolved = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { Box::new(e) })?;
            let addrs: Vec<SocketAddr> = resolved.collect();
            if addrs.is_empty() {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "DNS 解決結果が空です",
                )) as Box<dyn std::error::Error + Send + Sync>);
            }
            if !addrs.iter().all(|a| is_public_ip(a.ip())) {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "非公開 IP アドレスへの Push 送信は遮断されました",
                )) as Box<dyn std::error::Error + Send + Sync>);
            }
            let iter: Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

/// SSRF 防御付き Web Push 送信専用 HTTP クライアントを構築する
pub fn build_push_http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .no_proxy()
        .dns_resolver(Arc::new(SafePublicDnsResolver))
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .connect_timeout(Duration::from_secs(5))
        .user_agent("seiryokuzu-webpush/1.0")
        .build()
        .map_err(|e| format!("Web Push HTTP クライアント構築失敗: {}", e))
}
