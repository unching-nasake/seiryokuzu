use std::env;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::str::FromStr;

/// CIDR または単一 IP アドレスを表現するネットワーク定義
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IpNet {
    V4 { net: u32, prefix: u8 },
    V6 { net: u128, prefix: u8 },
}

impl IpNet {
    /// IP 文字列（例: `"127.0.0.1"`, `"10.0.0.0/8"`, `"2001:db8::/32"`）をパースする
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some((ip_part, prefix_part)) = trimmed.split_once('/') {
            let ip = IpAddr::from_str(ip_part.trim()).ok()?;
            let prefix = prefix_part.trim().parse::<u8>().ok()?;
            match ip {
                IpAddr::V4(v4) => {
                    if prefix > 32 {
                        return None;
                    }
                    let mask = if prefix == 0 { 0 } else { !0u32 << (32 - prefix) };
                    Some(Self::V4 {
                        net: u32::from(v4) & mask,
                        prefix,
                    })
                }
                IpAddr::V6(v6) => {
                    if prefix > 128 {
                        return None;
                    }
                    if let Some(v4) = v6.to_ipv4_mapped() {
                        if prefix >= 96 {
                            let p4 = prefix - 96;
                            let mask = if p4 == 0 { 0 } else { !0u32 << (32 - p4) };
                            return Some(Self::V4 {
                                net: u32::from(v4) & mask,
                                prefix: p4,
                            });
                        }
                    }
                    let mask = if prefix == 0 { 0 } else { !0u128 << (128 - prefix) };
                    Some(Self::V6 {
                        net: u128::from(v6) & mask,
                        prefix,
                    })
                }
            }
        } else {
            let ip = IpAddr::from_str(trimmed).ok()?.to_canonical();
            match ip {
                IpAddr::V4(v4) => Some(Self::V4 {
                    net: u32::from(v4),
                    prefix: 32,
                }),
                IpAddr::V6(v6) => Some(Self::V6 {
                    net: u128::from(v6),
                    prefix: 128,
                }),
            }
        }
    }

    /// 指定 IP がこのネットワークに含まれるか判定する（IPv4-mapped IPv6 は正規化して判定）
    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self, ip.to_canonical()) {
            (Self::V4 { net, prefix }, IpAddr::V4(v4)) => {
                let mask = if *prefix == 0 { 0 } else { !0u32 << (32 - *prefix) };
                (u32::from(v4) & mask) == *net
            }
            (Self::V6 { net, prefix }, IpAddr::V6(v6)) => {
                let mask = if *prefix == 0 { 0 } else { !0u128 << (128 - *prefix) };
                (u128::from(v6) & mask) == *net
            }
            _ => false,
        }
    }
}

/// 信頼済みプロキシ背後でクライアント IP 抽出に用いるヘッダ種別
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProxyIpHeader {
    Auto,
    XForwardedFor,
    XRealIp,
    CfConnectingIp,
}

impl ProxyIpHeader {
    pub fn from_env_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Some(Self::Auto),
            "x-forwarded-for" | "xff" => Some(Self::XForwardedFor),
            "x-real-ip" | "xrealip" => Some(Self::XRealIp),
            "cf-connecting-ip" | "cf" => Some(Self::CfConnectingIp),
            _ => None,
        }
    }
}

/// デフォルトの信頼済みプロキシ（ループバックのみ）
pub fn default_loopback_proxies() -> Vec<IpNet> {
    vec![
        IpNet::V4 {
            net: u32::from(Ipv4Addr::LOCALHOST),
            prefix: 32,
        },
        IpNet::V6 {
            net: u128::from(Ipv6Addr::LOCALHOST),
            prefix: 128,
        },
    ]
}

/// `SEIRYOKUZU_RAYON_THREADS` で指定可能な Rayon スレッド数の上限
pub const MAX_RAYON_THREADS: usize = 64;
/// 自動算出時の Rayon グローバルスレッド数上限
pub const DEFAULT_AUTO_MAX_RAYON_THREADS: usize = 16;
/// `SEIRYOKUZU_BACKUP_INTERVAL_HOURS` の許容上限（1年 = 8760時間）
pub const MAX_BACKUP_INTERVAL_HOURS: u64 = 8760;

/// `SEIRYOKUZU_DB_SYNCHRONOUS` を厳格に解釈する（未指定・空は `normal` = `false`）
pub(crate) fn parse_db_synchronous_env(raw: Option<&str>) -> Result<bool, String> {
    let Some(v) = raw else {
        return Ok(false);
    };
    let norm = v.trim().to_ascii_lowercase();
    match norm.as_str() {
        "" | "normal" => Ok(false),
        "full" => Ok(true),
        other => Err(format!(
            "SEIRYOKUZU_DB_SYNCHRONOUS に未対応の値 {:?} が指定されました（normal または full を指定してください）",
            other
        )),
    }
}

/// `SEIRYOKUZU_BACKUP_INTERVAL_HOURS` を厳格に解釈する（未指定・空は `0` = 無効、上限 8760 時間）
pub(crate) fn parse_backup_interval_hours_env(raw: Option<&str>) -> Result<u64, String> {
    let Some(v) = raw else {
        return Ok(0);
    };
    let trimmed = v.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    let hours = trimmed.parse::<u64>().map_err(|_| {
        format!(
            "SEIRYOKUZU_BACKUP_INTERVAL_HOURS に不正な値 {:?} が指定されました（0〜{} の整数を指定してください）",
            trimmed, MAX_BACKUP_INTERVAL_HOURS
        )
    })?;
    if hours > MAX_BACKUP_INTERVAL_HOURS {
        return Err(format!(
            "SEIRYOKUZU_BACKUP_INTERVAL_HOURS ({}) が上限 ({} 時間) を超えています",
            hours, MAX_BACKUP_INTERVAL_HOURS
        ));
    }
    Ok(hours)
}

/// 環境変数設定と利用可能コア数から Rayon グローバルプールへ適用するスレッド数を解決する
/// - `explicit` (`SEIRYOKUZU_RAYON_THREADS`) が指定されていればそれを採用
/// - 未指定かつ `rayon_env` (`RAYON_NUM_THREADS`) が非空なら Rayon 標準挙動に委任 (`None`)
/// - 両方未指定なら、3コア以上は Tokio I/O 用に1コア残して上限16、2コア以下はコア数そのままを返す
pub fn resolve_rayon_threads(
    explicit: Option<usize>,
    rayon_env: Option<&str>,
    available_cores: usize,
) -> Option<usize> {
    if let Some(n) = explicit {
        return Some(n.clamp(1, MAX_RAYON_THREADS));
    }
    if rayon_env.is_some_and(|v| !v.trim().is_empty()) {
        return None;
    }
    let cores = available_cores.max(1);
    if cores <= 2 {
        Some(cores)
    } else {
        Some((cores - 1).min(DEFAULT_AUTO_MAX_RAYON_THREADS))
    }
}

/// 確定済み公開ルートの実体配下にある通常ファイルに限定して UTF-8 テキストを読み込む
pub(crate) fn read_contained_static_text(
    static_root: &Path,
    rel_name: &str,
) -> Result<String, String> {
    let canon_root = std::fs::canonicalize(static_root)
        .map(normalize_verbatim_prefix)
        .map_err(|e| format!("公開ルート {} を解決できません: {e}", static_root.display()))?;
    let target = canon_root.join(rel_name);
    let canon_target = std::fs::canonicalize(&target)
        .map(normalize_verbatim_prefix)
        .map_err(|e| format!("{} を解決できません: {e}", target.display()))?;
    if !path_starts_with_os(&canon_target, &canon_root) {
        return Err(format!(
            "{} が公開ルート ({}) の外部を指しているため読み込めません",
            target.display(),
            canon_root.display()
        ));
    }
    let meta = std::fs::metadata(&canon_target)
        .map_err(|e| format!("{} のメタデータを取得できません: {e}", canon_target.display()))?;
    if !meta.is_file() {
        return Err(format!("{} は通常ファイルではありません", canon_target.display()));
    }
    std::fs::read_to_string(&canon_target)
        .map_err(|e| format!("{} を読み込めません: {e}", canon_target.display()))
}

/// サーバー動作設定
#[derive(Clone)]
pub struct Config {
    /// 待受アドレス
    pub bind_addr: String,
    /// SQLite データベースファイルパス
    pub db_path: PathBuf,
    /// フロントエンド静的ファイルディレクトリ
    pub static_dir: PathBuf,
    /// 開発モード（フェーズ切替・手動ティック・AP補充APIの有効化）
    pub dev_mode: bool,
    /// マップ生成シード値（未指定時はランダムまたはシーズン番号から算出）
    pub map_seed: Option<u64>,
    /// 管理者ログインID（デフォルト: admin）
    pub admin_id: String,
    /// 管理者パスワード（未設定時は dev_mode=true なら Some("admin")、dev_mode=false なら None）
    pub admin_password: Option<String>,
    /// リバースプロキシからの転送ヘッダを信頼するか
    pub trust_proxy: bool,
    /// 転送ヘッダを信頼するプロキシの IP / CIDR 一覧
    pub trusted_proxies: Vec<IpNet>,
    /// プロキシ背後でのクライアント IP 抽出ヘッダ方式
    pub proxy_ip_header: ProxyIpHeader,
    /// X-Forwarded-For の右端から何ホップ目の IP を採用するか（1..=10）
    pub proxy_trusted_hops: usize,
    /// セッションクッキーに Secure 属性を付与するか
    pub cookie_secure: bool,
    /// CORS / Origin チェックで許可するオリジン一覧
    pub allowed_origins: Vec<String>,
    /// SQLite の PRAGMA synchronous を FULL にするか（false 時は WAL 向けの NORMAL）
    pub db_synchronous_full: bool,
    /// オンライン DB バックアップ保存先ディレクトリ
    pub backup_dir: PathBuf,
    /// バックアップ名前空間を環境ごとに明示分離するためのデプロイ識別子（未設定時は DB 親ディレクトリの .seiryokuzu_deploy_id を自動利用）
    pub backup_instance_id: Option<String>,
    /// 自動 DB バックアップ間隔（時間、0 で無効）
    pub backup_interval_hours: u64,
    /// 保持する DB バックアップ最大世代数
    pub backup_keep_count: usize,
    /// シーズンあたりの最大登録ユーザー数（0 で無制限）
    pub max_users_per_season: usize,
    /// IP ごとの登録枠の容量。24時間で同数を連続補充する（0 で無効）
    pub register_daily_limit_per_ip: usize,
    /// 新規登録に必要な招待コード（未設定時は不要）
    pub invite_code: Option<String>,
    /// Cloudflare Turnstile 公開サイトキー（シークレットキーと両方設定時のみ有効）
    pub turnstile_site_key: Option<String>,
    /// Cloudflare Turnstile シークレットキー（サイトキーと両方設定時のみ有効）
    pub turnstile_secret_key: Option<String>,
    /// `/metrics` エンドポイント閲覧用 Bearer トークン（未設定時は管理者セッションのみ許可）
    pub metrics_token: Option<String>,
    /// Web Push VAPID 公開鍵（Base64URL 非圧縮 65 バイト、未設定時は DB から読み込みまたは自動生成）
    pub vapid_public_key: Option<String>,
    /// Web Push VAPID 秘密鍵（Base64URL 32 バイト、未設定時は DB から読み込みまたは自動生成）
    pub vapid_private_key: Option<String>,
    /// Web Push VAPID Subject（mailto: または https://）
    pub vapid_subject: Option<String>,
    /// 標準ブラウザ Push ホストに加えて許可する追加ホスト一覧（完全一致または `.` 始まりでサフィックス一致）
    pub push_allowed_hosts: Vec<String>,
    /// CPU 並列処理 (Rayon) スレッド数の明示指定（未指定時は自動算出）
    pub rayon_threads: Option<usize>,
}

/// 環境変数読み取り結果について `NotPresent` と `NotUnicode` を区別して厳格に返す
fn parse_env_var_result_strict(
    name: &str,
    raw: Result<String, env::VarError>,
) -> Result<Option<String>, String> {
    match raw {
        Ok(v) => Ok(Some(v)),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(env::VarError::NotUnicode(_)) => Err(format!(
            "{name} に非 UTF-8 値が指定されています"
        )),
    }
}

/// `SEIRYOKUZU_DISABLE_PUSH` の値を厳格に解釈する（未指定・空は `false`、非Unicode・未対応値はエラー）
pub(crate) fn parse_disable_push_env(raw: Result<String, env::VarError>) -> Result<bool, String> {
    let val = match raw {
        Ok(v) => v,
        Err(env::VarError::NotPresent) => return Ok(false),
        Err(env::VarError::NotUnicode(_)) => {
            return Err(
                "SEIRYOKUZU_DISABLE_PUSH に非 UTF-8 値が指定されたため起動を中止します（0/1/true/false を指定してください）"
                    .to_string(),
            );
        }
    };
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return Ok(false);
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "1" | "true" => Ok(true),
        "0" | "false" => Ok(false),
        other => Err(format!(
            "SEIRYOKUZU_DISABLE_PUSH に未対応の値 {:?} が指定されたため起動を中止します（0/1/true/false を指定してください）",
            other
        )),
    }
}

/// `SEIRYOKUZU_DISABLE_PUSH` による Web Push 送信抑止（復旧訓練・隔離検証向け）を厳格に解決する
pub(crate) fn is_push_disabled_env_strict() -> Result<bool, String> {
    parse_disable_push_env(env::var("SEIRYOKUZU_DISABLE_PUSH"))
}

/// 環境変数文字列を真偽値として解釈し、未対応の非空値時は警告を出して規定値を返す
fn parse_env_bool_warn(key: &str, default: bool) -> bool {
    let Ok(val) = env::var(key) else {
        return default;
    };
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return default;
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "1" | "true" => true,
        "0" | "false" => false,
        other => {
            tracing::warn!(
                "{} に未対応の真偽値 {:?} が指定されたため規定値({})を使用します",
                key,
                other,
                default
            );
            default
        }
    }
}

/// 環境変数文字列（任意）を真偽値として解釈し、未対応の非空値時は警告を出して None を返す
fn parse_env_bool_opt_warn(key: &str) -> Option<bool> {
    let val = env::var(key).ok()?;
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        other => {
            tracing::warn!(
                "{} に未対応の真偽値 {:?} が指定されたため自動判定を使用します",
                key,
                other
            );
            None
        }
    }
}

/// 環境変数を読み込み、前後の空白を除去したうえで空文字列なら None を返す
fn env_non_empty(key: &str) -> Option<String> {
    env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// 範囲指定のある正の整数環境変数を解釈する。
/// 上限超過時は互換性のため警告を出して上限値を維持し、下限未満や不正値は警告を出して既定値を返す。
pub(crate) fn parse_env_usize_in_range(
    raw: Option<&str>,
    key: &str,
    min: usize,
    max: usize,
    default: usize,
) -> usize {
    let Some(val) = raw else {
        return default;
    };
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return default;
    }
    match trimmed.parse::<usize>() {
        Ok(n) if (min..=max).contains(&n) => n,
        Ok(n) if n > max => {
            tracing::warn!(
                "{} に上限を超える値 {} が指定されたため上限値({})を維持します（有効範囲: {}..={}）",
                key,
                n,
                max,
                min,
                max
            );
            max
        }
        _ => {
            tracing::warn!(
                "{} に不正な値 {:?} が指定されたため既定値({})を使用します（有効範囲: {}..={}）",
                key,
                trimmed,
                default,
                min,
                max
            );
            default
        }
    }
}

/// ポート番号文字列が 1..=65535 の有効な数値か検証する
fn parse_valid_port(port_str: &str) -> Option<u16> {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    port_str.parse::<u16>().ok().filter(|&p| p > 0)
}

/// 許可オリジン文字列を検証し、正規化済みオリジン（`scheme://host[:port]`）を返す
pub fn validate_and_normalize_origin(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "*" || trimmed.eq_ignore_ascii_case("null") {
        return None;
    }

    // スキームを大文字小文字無視で検証し、小文字へ正規化する
    let (scheme, rest) = if trimmed
        .get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
    {
        ("http", &trimmed[7..])
    } else if trimmed
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
    {
        ("https", &trimmed[8..])
    } else {
        return None;
    };

    // 末尾のスラッシュ1つのみ許容して除去する（パス付きオリジンは後続チェックで拒否）
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    if authority.is_empty()
        || authority.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || matches!(c, '/' | '?' | '#' | '@' | '\\')
        })
    {
        return None;
    }

    // ホスト部とポート部を分離して検証する
    let (host_lower, port_opt) = if let Some(after_bracket) = authority.strip_prefix('[') {
        // IPv6 リテラル: `[addr]` または `[addr]:port`
        let close_idx = after_bracket.find(']')?;
        let ipv6_host = &after_bracket[..close_idx];
        if ipv6_host.is_empty() || ipv6_host.contains('[') {
            return None;
        }
        let remainder = &after_bracket[close_idx + 1..];
        let port_opt = if remainder.is_empty() {
            None
        } else {
            let port_str = remainder.strip_prefix(':')?;
            Some(parse_valid_port(port_str)?)
        };
        (format!("[{}]", ipv6_host.to_ascii_lowercase()), port_opt)
    } else if let Some((host, port_str)) = authority.split_once(':') {
        if host.is_empty() || port_str.contains(':') {
            return None;
        }
        let port = parse_valid_port(port_str)?;
        (host.to_ascii_lowercase(), Some(port))
    } else {
        (authority.to_ascii_lowercase(), None)
    };

    // デフォルトポート（http:80 / https:443）はブラウザの Origin ヘッダ仕様に合わせて省略する
    let normalized_port = match (scheme, port_opt) {
        ("http", Some(80)) | ("https", Some(443)) => None,
        (_, p) => p,
    };
    match normalized_port {
        Some(port) => Some(format!("{scheme}://{host_lower}:{port}")),
        None => Some(format!("{scheme}://{host_lower}")),
    }
}

/// 許可オリジン一覧を検証・正規化し、不正値・空要素を除外しつつ重複を除いて返す
pub fn normalize_allowed_origins<I, S>(raw_origins: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut origins = Vec::new();
    for item in raw_origins {
        let trimmed = item.as_ref().trim();
        if trimmed.is_empty() {
            continue;
        }
        match validate_and_normalize_origin(trimmed) {
            Some(origin) => {
                if !origins.contains(&origin) {
                    origins.push(origin);
                }
            }
            None => {
                tracing::warn!(
                    "CORS 許可オリジンとして不正な値を除外しました: {:?}",
                    trimmed
                );
            }
        }
    }
    origins
}

/// `SEIRYOKUZU_PUSH_ALLOWED_HOSTS` を正規化する（空白・空要素・不正文字を除外し小文字・末尾ドット除去で重複排除）
pub fn normalize_push_allowed_hosts<'a>(entries: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut hosts = Vec::new();
    for raw in entries {
        let trimmed = raw.trim().to_ascii_lowercase();
        let cleaned = trimmed.trim_end_matches('.');
        let body = cleaned.strip_prefix('.').unwrap_or(cleaned);
        let is_forbidden_local_host = body == "localhost"
            || body.ends_with(".localhost")
            || body.ends_with(".local")
            || body.ends_with(".internal");
        if body.is_empty()
            || body.starts_with('.')
            || body.contains("..")
            || !body.contains('.')
            || is_forbidden_local_host
            || cleaned.bytes().any(|b| {
                b.is_ascii_whitespace() || matches!(b, b'/' | b'\\' | b':' | b'?' | b'#' | b'@')
            })
        {
            if !trimmed.is_empty() {
                tracing::warn!(
                    "SEIRYOKUZU_PUSH_ALLOWED_HOSTS から不正または内部向けエントリを除外しました: {:?}",
                    raw.trim()
                );
            }
            continue;
        }
        let norm = cleaned.to_string();
        if !hosts.contains(&norm) {
            hosts.push(norm);
        }
    }
    hosts
}

/// パスの `.` と `..` を字句的に正規化する
fn normalize_lexical_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            Component::Normal(s) => out.push(s),
        }
    }
    out
}

#[cfg(windows)]
pub(crate) fn normalize_verbatim_prefix(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{}", rest));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path
}

#[cfg(not(windows))]
pub(crate) fn normalize_verbatim_prefix(path: PathBuf) -> PathBuf {
    path
}

/// パスを可能な限り存在する祖先から `canonicalize` し、未作成ファイルでも正規化済み絶対パスへ解決する
/// 論理パス（リンク解決を行わない絶対・語彙正規化済みパス）を返す
fn resolve_logical_path(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };
    normalize_verbatim_prefix(normalize_lexical_path(&abs))
}

pub(crate) fn resolve_normalized_path(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return normalize_verbatim_prefix(canon);
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };
    let lexical = normalize_lexical_path(&abs);
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = lexical.as_path();
    while !cur.as_os_str().is_empty() {
        if let Ok(canon) = std::fs::canonicalize(cur) {
            let mut out = normalize_verbatim_prefix(canon);
            for part in suffix.iter().rev() {
                out.push(part);
            }
            return out;
        }
        let Some(name) = cur.file_name() else {
            break;
        };
        suffix.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            break;
        };
        cur = parent;
    }
    normalize_verbatim_prefix(lexical)
}

/// OS のファイルシステム特性に合わせてパス包含を判定する（Windows/macOS では未作成パスを含め大文字小文字を区別しない）
pub(crate) fn path_starts_with_os(child: &Path, base: &Path) -> bool {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        let child_lower = PathBuf::from(child.to_string_lossy().to_ascii_lowercase());
        let base_lower = PathBuf::from(base.to_string_lossy().to_ascii_lowercase());
        child_lower.starts_with(&base_lower)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        child.starts_with(base)
    }
}

/// 登録画面 `<input maxLength={128}>` と揃えた招待コードの最大長（UTF-16 コード単位）
pub const MAX_INVITE_CODE_UTF16_UNITS: usize = 128;

/// `SEIRYOKUZU_MAX_USERS_PER_SEASON` を解析する（未指定・空は既定値 2000、0 は無制限、`i64::MAX` 超過は `i64::MAX` に丸める）
pub(crate) fn parse_max_users_per_season(raw: Option<&str>) -> usize {
    const DEFAULT_MAX_USERS: usize = 2000;
    let max_allowed = usize::try_from(i64::MAX).unwrap_or(usize::MAX);
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return DEFAULT_MAX_USERS;
    };
    match trimmed.parse::<usize>() {
        Ok(0) => 0,
        Ok(n) if n <= max_allowed => n,
        Ok(n) => {
            tracing::warn!(
                "SEIRYOKUZU_MAX_USERS_PER_SEASON ({}) が i64::MAX を超えているため上限値 {} に丸めます",
                n,
                max_allowed
            );
            max_allowed
        }
        Err(_) => {
            tracing::warn!(
                "SEIRYOKUZU_MAX_USERS_PER_SEASON に不正な値 {:?} が指定されたため既定値({})を使用します",
                trimmed,
                DEFAULT_MAX_USERS
            );
            DEFAULT_MAX_USERS
        }
    }
}

/// 指定パスがインメモリ DB 指定（`:memory:` または SQLite URI のメモリ指定）か判定する（通常ファイル名の部分一致では誤判定しない）
pub(crate) fn is_memory_db_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case(":memory:") {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    (lower.starts_with("file:") || lower.starts_with("sqlite:"))
        && (lower.starts_with("file::memory:")
            || lower.starts_with("sqlite::memory:")
            || lower.split_once('?').is_some_and(|(_, q)| {
                q.split('&').any(|pair| pair == "mode=memory")
            }))
}

/// `SEIRYOKUZU_DB_PATH` を解析する。
/// 未設定 (`None`) のみ既定の `data/seiryokuzu.db` を使い、明示的に空・空白が指定された場合は空パスのまま返して起動前検証でエラーにする。
pub(crate) fn parse_db_path_env(raw: Option<&str>) -> PathBuf {
    match raw {
        None => PathBuf::from("data/seiryokuzu.db"),
        Some(v) => {
            let trimmed = v.trim();
            if trimmed.is_empty() {
                PathBuf::new()
            } else {
                PathBuf::from(trimmed)
            }
        }
    }
}

/// 実起動で拒否すべき非通常 DB パス（空・`:memory:`・SQLite URI）を判定する
pub(crate) fn unsupported_runtime_db_path_reason(path: &Path) -> Option<&'static str> {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Some("SEIRYOKUZU_DB_PATH が空です。通常のファイルパスを指定してください");
    }
    if trimmed.contains('\0') {
        return Some("SEIRYOKUZU_DB_PATH に不正な文字が含まれています");
    }
    if trimmed.eq_ignore_ascii_case(":memory:") {
        return Some("実起動では SEIRYOKUZU_DB_PATH にインメモリ DB (:memory:) を使用できません。通常のファイルパスを指定してください");
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("file:") || lower.starts_with("sqlite:") {
        return Some("実起動では SEIRYOKUZU_DB_PATH に SQLite URI 形式 (file: / sqlite:) を使用できません。通常のファイルパスを指定してください");
    }
    if raw.chars().last().is_some_and(std::path::is_separator) {
        return Some("SEIRYOKUZU_DB_PATH がパス区切り文字で終わっています。通常のファイルパスを指定してください");
    }
    let last_segment = raw
        .rsplit(|c| std::path::is_separator(c))
        .next()
        .unwrap_or("");
    if last_segment == "." || last_segment == ".." {
        return Some("SEIRYOKUZU_DB_PATH の末尾が '.' または '..' のため通常のファイルパスとして使用できません");
    }
    if !matches!(path.components().next_back(), Some(std::path::Component::Normal(_))) {
        return Some("SEIRYOKUZU_DB_PATH の末尾に通常ファイル名が含まれていません");
    }
    None
}

impl Config {
    /// 実起動で使用できない非通常パス（インメモリ DB・SQLite URI 等）を起動・初期化前に拒否する
    pub fn validate_db_path_for_runtime(&self) -> Result<(), String> {
        if let Some(reason) = unsupported_runtime_db_path_reason(&self.db_path) {
            return Err(reason.to_string());
        }
        Ok(())
    }
    /// 現在の登録ユーザー数がシーズン登録上限に達しているか（0 は無制限、`usize::MAX` 相当でも負数化しない）
    pub fn is_season_user_limit_reached(&self, current_user_count: i64) -> bool {
        if self.max_users_per_season == 0 {
            return false;
        }
        usize::try_from(current_user_count)
            .is_ok_and(|cnt| cnt >= self.max_users_per_season)
    }

    /// 指定された接続元 IP が信頼済みプロキシであるか判定する
    pub fn is_trusted_proxy(&self, ip: IpAddr) -> bool {
        self.trust_proxy && self.trusted_proxies.iter().any(|net| net.contains(ip))
    }

    /// Cloudflare Turnstile 検証が有効か（サイトキー・シークレットキー両方設定時のみ有効）
    pub fn turnstile_enabled(&self) -> bool {
        self.turnstile_site_key.is_some() && self.turnstile_secret_key.is_some()
    }

    /// 有効時のみ Cloudflare Turnstile の公開サイトキーを返す
    pub fn effective_turnstile_site_key(&self) -> Option<&str> {
        if self.turnstile_enabled() {
            self.turnstile_site_key.as_deref()
        } else {
            None
        }
    }

    /// 保持している平文の管理者パスワードを取り出し、Config 内のフィールドを None に消去する
    pub fn take_admin_password(&mut self) -> Option<String> {
        self.admin_password.take()
    }

    #[cfg(test)]
    pub fn set_admin_password_for_test(&mut self, pw: Option<String>) {
        self.admin_password = pw;
    }

    /// 起動時の管理者認証情報変更検知に使う Argon2id 入力文字列を構築する（パスワード未設定時は None）
    pub fn admin_credentials_fingerprint_material(&self) -> Option<String> {
        self.admin_password.as_deref().map(|pw| {
            format!(
                "v1\0dev={}\0id={}\0pw={}",
                u8::from(self.dev_mode),
                self.admin_id,
                pw
            )
        })
    }

    /// 確定済みの DB 実体パスが `backup_dir` 配下や管理対象バックアップ命名でないか検証する
    pub fn validate_backup_dir_safety_for_resolved(&self, resolved_db: &Path) -> Result<(), String> {
        let norm_db = normalize_verbatim_prefix(resolved_db.to_path_buf());
        let norm_backup = resolve_normalized_path(&self.backup_dir);
        if path_starts_with_os(&norm_db, &norm_backup) {
            return Err(format!(
                "稼働中の DB パス ({}) がバックアップディレクトリ ({}) 配下に配置されているため起動を中止しました。復元時はバックアップファイルを保管先の外へコピーして起動してください",
                norm_db.display(),
                norm_backup.display()
            ));
        }
        // 指定パス名だけでなく解決後の実体ファイル名も検査し、通常名の別名（シンボリックリンク等）経由での管理対象バックアップ直接起動を防ぐ
        for candidate in [self.db_path.as_path(), norm_db.as_path()] {
            if candidate
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(crate::db::is_managed_backup_filename)
            {
                return Err(format!(
                    "管理対象のバックアップファイル ({}) を稼働 DB として直接開くことはできません。復元時は保管先の外へ通常の DB 名（例: seiryokuzu.db）としてコピーしてから起動してください",
                    candidate.display()
                ));
            }
        }
        Ok(())
    }

    /// 稼働中 DB パスが `backup_dir` 配下や管理対象バックアップ命名でないか検証する（世代整理による稼働 DB 削除・直接起動を防止）
    #[cfg(test)]
    pub fn validate_backup_dir_safety(&self) -> Result<(), String> {
        if self.db_path == Path::new(":memory:") {
            return Ok(());
        }
        if self
            .db_path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(crate::db::is_managed_backup_filename)
        {
            return Err(format!(
                "管理対象のバックアップファイル ({}) を稼働 DB として直接開くことはできません。復元時は保管先の外へ通常の DB 名（例: seiryokuzu.db）としてコピーしてから起動してください",
                self.db_path.display()
            ));
        }
        if let Some(resolved_db) = crate::db::resolve_runtime_db_path_for_preflight(&self.db_path)? {
            self.validate_backup_dir_safety_for_resolved(&resolved_db)?;
        }
        Ok(())
    }

    /// 本番の同時配信モードとして起動時・readiness 判定で `index.html` の読込成功を必須とするか
    pub fn requires_static_index_html(&self) -> bool {
        !self.dev_mode && !self.static_dir.as_os_str().is_empty()
    }

    /// 確定済みの DB 実体パスを共有して、バックアップ先および静的配信ディレクトリの安全性を一括検証する
    pub fn validate_static_dir_safety_for_resolved(&self, resolved_db: &Path) -> Result<(), String> {
        self.validate_backup_dir_safety_for_resolved(resolved_db)?;
        if self.static_dir.as_os_str().is_empty() {
            return Ok(());
        }
        let norm_static = resolve_normalized_path(&self.static_dir);
        let logical_static = resolve_logical_path(&self.static_dir);
        let norm_db = normalize_verbatim_prefix(resolved_db.to_path_buf());
        let logical_db = resolve_logical_path(&self.db_path);
        // 実体パス同士・論理パス同士をそれぞれ比較し、公開ルートに別名がある場合でも
        // 論理パス経由の公開ツリー配下配置と実体包含の双方を確実に拒否する
        if path_starts_with_os(&norm_db, &norm_static)
            || path_starts_with_os(&logical_db, &logical_static)
        {
            let msg = format!(
                "SEIRYOKUZU_STATIC_DIR ({}) の配下に DB パス ({}) が含まれており、DB ファイルが静的配信される恐れがあります",
                norm_static.display(),
                norm_db.display()
            );
            if !self.dev_mode {
                return Err(msg);
            }
            tracing::warn!("{}（dev_mode のため継続します）", msg);
        }
        self.validate_backup_dir_not_under_static_dir(&norm_static, &logical_static)
    }

    fn validate_backup_dir_not_under_static_dir(
        &self,
        norm_static: &Path,
        logical_static: &Path,
    ) -> Result<(), String> {
        let norm_backup = resolve_normalized_path(&self.backup_dir);
        let logical_backup = resolve_logical_path(&self.backup_dir);
        if path_starts_with_os(&norm_backup, norm_static)
            || path_starts_with_os(&logical_backup, logical_static)
        {
            let msg = format!(
                "SEIRYOKUZU_STATIC_DIR ({}) の配下にバックアップディレクトリ ({}) が含まれており、バックアップファイルが静的配信される恐れがあります",
                norm_static.display(),
                norm_backup.display()
            );
            if !self.dev_mode {
                return Err(msg);
            }
            tracing::warn!("{}（dev_mode のため継続します）", msg);
        }
        Ok(())
    }

    /// `static_dir` 配下に `db_path` や `backup_dir` が含まれて DB ファイルが静的配信で露出しないか検証する
    pub fn validate_static_dir_safety(&self) -> Result<(), String> {
        if self.db_path == Path::new(":memory:") {
            return Ok(());
        }
        if self
            .db_path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(crate::db::is_managed_backup_filename)
        {
            return Err(format!(
                "管理対象のバックアップファイル ({}) を稼働 DB として直接開くことはできません。復元時は保管先の外へ通常の DB 名（例: seiryokuzu.db）としてコピーしてから起動してください",
                self.db_path.display()
            ));
        }
        match crate::db::resolve_runtime_db_path_for_preflight(&self.db_path)? {
            Some(resolved_db) => self.validate_static_dir_safety_for_resolved(&resolved_db),
            None => {
                // 親未作成かつ `..` を含む場合は仮候補で誤拒否せず、backup_dir 側の検査のみ先行実施し、
                // DB実体の包含検査は bootstrap 内の親作成・実体確定後（DBオープン前）に共有実行する
                if !self.static_dir.as_os_str().is_empty() {
                    let norm_static = resolve_normalized_path(&self.static_dir);
                    let logical_static = resolve_logical_path(&self.static_dir);
                    self.validate_backup_dir_not_under_static_dir(&norm_static, &logical_static)?;
                }
                Ok(())
            }
        }
    }

    /// 本番運用向けの起動時設定整合性を検証する（不整合時は Err を返し起動中断する）
    pub fn validate_production_readiness(&self) -> Result<(), String> {
        if !self.dev_mode {
            if self.cookie_secure
                && self.allowed_origins.iter().any(|origin| !origin.starts_with("https://"))
            {
                return Err("HTTPS 必須の本番環境では SEIRYOKUZU_ALLOWED_ORIGINS に https:// のみ指定できます".into());
            }
            if self.trust_proxy && self.proxy_ip_header == ProxyIpHeader::Auto {
                return Err("本番のプロキシ運用では SEIRYOKUZU_PROXY_IP_HEADER に前段で上書きするヘッダを明示してください".into());
            }
            if let Some(ref pw) = self.admin_password {
                if pw.len() > crate::auth::MAX_PASSWORD_BYTES {
                    return Err(format!(
                        "SEIRYOKUZU_ADMIN_PASS が最大バイト数 ({} bytes) を超えているため本番環境でログインできません",
                        crate::auth::MAX_PASSWORD_BYTES
                    ));
                }
                if pw.chars().count() < 12 {
                    tracing::warn!(
                        "本番モードで設定された SEIRYOKUZU_ADMIN_PASS が 12 文字未満です。推測困難な長いパスワードを強く推奨します"
                    );
                }
            }
        }
        if self.backup_interval_hours > MAX_BACKUP_INTERVAL_HOURS {
            return Err(format!(
                "SEIRYOKUZU_BACKUP_INTERVAL_HOURS ({}) が上限 ({} 時間) を超えています",
                self.backup_interval_hours, MAX_BACKUP_INTERVAL_HOURS
            ));
        }
        if let Some(ref code) = self.invite_code {
            let utf16_len = code.encode_utf16().count();
            if utf16_len > MAX_INVITE_CODE_UTF16_UNITS {
                return Err(format!(
                    "SEIRYOKUZU_INVITE_CODE が長すぎます（{} UTF-16 単位）。登録画面の入力上限に合わせて {} UTF-16 単位以下にしてください",
                    utf16_len, MAX_INVITE_CODE_UTF16_UNITS
                ));
            }
        }
        if self.turnstile_site_key.is_some() ^ self.turnstile_secret_key.is_some() {
            let msg = "SEIRYOKUZU_TURNSTILE_SITE_KEY と SEIRYOKUZU_TURNSTILE_SECRET_KEY は両方設定するか、両方未設定にしてください";
            if !self.dev_mode {
                return Err(msg.to_string());
            }
            tracing::warn!("{}（dev_mode のため Turnstile を無効化して継続します）", msg);
        }
        if self.requires_static_index_html() && !is_memory_db_path(&self.db_path) {
            if let Err(e) = read_contained_static_text(&self.static_dir, "index.html") {
                return Err(format!(
                    "本番の同時配信モードで index.html を読み込めません: {}（クライアントビルド `npm run build` を配置するか、API専用起動の場合は SEIRYOKUZU_STATIC_DIR=\"\" を指定してください）",
                    e
                ));
            }
        } else if self.dev_mode
            && !self.static_dir.as_os_str().is_empty()
            && !is_memory_db_path(&self.db_path)
            && !self.static_dir.join("index.html").exists()
        {
            tracing::warn!(
                "SEIRYOKUZU_STATIC_DIR ({}) に index.html が見つかりません。クライアントビルド (`npm run build`) を確認してください",
                self.static_dir.display()
            );
        }
        Ok(())
    }

    /// 起動時に Rayon グローバルプールへ適用するスレッド数を解決する（`None` は `RAYON_NUM_THREADS` 委任）
    pub fn effective_rayon_threads(&self) -> Option<usize> {
        let rayon_env = env::var("RAYON_NUM_THREADS").ok();
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        resolve_rayon_threads(self.rayon_threads, rayon_env.as_deref(), cores)
    }

    /// 環境変数から設定を読み込む（テスト互換用：不正値は警告して規定値にフォールバック）
    #[cfg(test)]
    pub fn from_env() -> Self {
        Self::from_env_inner(false).expect("non-strict config parse must not fail")
    }

    /// 環境変数から設定を厳格に読み込む（耐久性・バックアップ間隔の非空不正値は起動エラーとする）
    pub fn from_env_strict() -> Result<Self, String> {
        Self::from_env_inner(true)
    }

    fn from_env_inner(strict: bool) -> Result<Self, String> {
        let bind_addr =
            env_non_empty("SEIRYOKUZU_BIND_ADDR").unwrap_or_else(|| "127.0.0.1:3000".to_string());
        let db_path = match env::var("SEIRYOKUZU_DB_PATH") {
            Ok(v) => parse_db_path_env(Some(&v)),
            Err(env::VarError::NotPresent) => parse_db_path_env(None),
            Err(env::VarError::NotUnicode(_)) => PathBuf::new(),
        };
        let static_dir = match env::var("SEIRYOKUZU_STATIC_DIR") {
            Ok(v) if v.trim().is_empty() => PathBuf::new(),
            Ok(v) => PathBuf::from(v.trim()),
            Err(_) => PathBuf::from("../client/dist"),
        };
        let dev_mode = parse_env_bool_warn("SEIRYOKUZU_DEVMODE", false);
        let map_seed = env::var("SEIRYOKUZU_MAP_SEED").ok().and_then(|v| {
            let trimmed = v.trim();
            if trimmed.is_empty() {
                return None;
            }
            let Ok(parsed) = trimmed.parse::<u64>() else {
                tracing::warn!(
                    "SEIRYOKUZU_MAP_SEED に数値以外の値 {:?} が指定されたため無視します",
                    trimmed
                );
                return None;
            };
            if parsed > crate::map_gen::MAX_SAFE_SEED {
                tracing::warn!(
                    "SEIRYOKUZU_MAP_SEED ({}) が MAX_SAFE_SEED ({}) を超えているため無視します",
                    parsed,
                    crate::map_gen::MAX_SAFE_SEED
                );
                return None;
            }
            Some(parsed)
        });
        let db_synchronous_full = match parse_env_var_result_strict(
            "SEIRYOKUZU_DB_SYNCHRONOUS",
            env::var("SEIRYOKUZU_DB_SYNCHRONOUS"),
        )
        .and_then(|v| parse_db_synchronous_env(v.as_deref()))
        {
            Ok(v) => v,
            Err(msg) if strict => return Err(msg),
            Err(msg) => {
                tracing::warn!("{}（NORMAL を使用します）", msg);
                false
            }
        };
        let admin_id = env::var("SEIRYOKUZU_ADMIN_ID")
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "admin".to_string());
        let admin_password = match env::var("SEIRYOKUZU_ADMIN_PASS") {
            Ok(pw) if !pw.is_empty() => Some(pw),
            _ => {
                if dev_mode {
                    Some("admin".to_string())
                } else {
                    None
                }
            }
        };
        let trust_proxy = parse_env_bool_warn("SEIRYOKUZU_TRUST_PROXY", false);
        let trusted_proxies = match env_non_empty("SEIRYOKUZU_TRUSTED_PROXIES") {
            Some(raw) => {
                let mut nets = Vec::new();
                for item in raw.split(',') {
                    let trimmed = item.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    match IpNet::parse(trimmed) {
                        Some(net) => nets.push(net),
                        None => tracing::warn!(
                            "SEIRYOKUZU_TRUSTED_PROXIES の不正なエントリを除外しました: {:?}",
                            trimmed
                        ),
                    }
                }
                if nets.is_empty() && trust_proxy {
                    tracing::warn!(
                        "SEIRYOKUZU_TRUSTED_PROXIES に有効なエントリがないためループバックのみ信頼します"
                    );
                    default_loopback_proxies()
                } else {
                    nets
                }
            }
            None => default_loopback_proxies(),
        };
        let proxy_ip_header = env::var("SEIRYOKUZU_PROXY_IP_HEADER")
            .ok()
            .and_then(|v| match ProxyIpHeader::from_env_str(&v) {
                Some(h) => Some(h),
                None => {
                    tracing::warn!(
                        "SEIRYOKUZU_PROXY_IP_HEADER に未対応の値 {:?} が指定されたため auto を使用します",
                        v
                    );
                    None
                }
            })
            .unwrap_or(ProxyIpHeader::Auto);
        let proxy_trusted_hops = parse_env_usize_in_range(
            env::var("SEIRYOKUZU_PROXY_TRUSTED_HOPS").ok().as_deref(),
            "SEIRYOKUZU_PROXY_TRUSTED_HOPS",
            1,
            10,
            1,
        );
        let cookie_secure = parse_env_bool_opt_warn("SEIRYOKUZU_COOKIE_SECURE").unwrap_or_else(|| {
                trust_proxy
                    || (!bind_addr.starts_with("127.0.0.1:")
                        && !bind_addr.starts_with("localhost:")
                        && !bind_addr.starts_with("[::1]:"))
            });
        let allowed_origins = env::var("SEIRYOKUZU_ALLOWED_ORIGINS")
            .ok()
            .map(|v| normalize_allowed_origins(v.split(',')))
            .unwrap_or_default();

        let backup_dir = env_non_empty("SEIRYOKUZU_BACKUP_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                if db_path == Path::new(":memory:") {
                    PathBuf::from("data/backups")
                } else {
                    db_path
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .map(|p| p.join("backups"))
                        .unwrap_or_else(|| PathBuf::from("backups"))
                }
            });
        let backup_instance_id = env_non_empty("SEIRYOKUZU_BACKUP_INSTANCE_ID");
        let backup_interval_hours = match parse_env_var_result_strict(
            "SEIRYOKUZU_BACKUP_INTERVAL_HOURS",
            env::var("SEIRYOKUZU_BACKUP_INTERVAL_HOURS"),
        )
        .and_then(|v| parse_backup_interval_hours_env(v.as_deref()))
        {
            Ok(h) => h,
            Err(msg) if strict => return Err(msg),
            Err(msg) => {
                tracing::warn!("{}（自動バックアップを無効化します）", msg);
                0
            }
        };
        let backup_keep_count = parse_env_usize_in_range(
            env::var("SEIRYOKUZU_BACKUP_KEEP").ok().as_deref(),
            "SEIRYOKUZU_BACKUP_KEEP",
            1,
            100,
            7,
        );
        let max_users_per_season = parse_max_users_per_season(
            env::var("SEIRYOKUZU_MAX_USERS_PER_SEASON").ok().as_deref(),
        );
        let register_daily_limit_per_ip = env::var("SEIRYOKUZU_REGISTER_DAILY_LIMIT_PER_IP")
            .ok()
            .and_then(|v| {
                let trimmed = v.trim();
                if trimmed.is_empty() {
                    return None;
                }
                match trimmed.parse::<usize>() {
                    Ok(n) => Some(n),
                    Err(_) => {
                        tracing::warn!(
                            "SEIRYOKUZU_REGISTER_DAILY_LIMIT_PER_IP に不正な値 {:?} が指定されたため既定値(10)を使用します",
                            trimmed
                        );
                        None
                    }
                }
            })
            .unwrap_or(10);
        let invite_code = env_non_empty("SEIRYOKUZU_INVITE_CODE");
        let turnstile_site_key = env_non_empty("SEIRYOKUZU_TURNSTILE_SITE_KEY");
        let turnstile_secret_key = env_non_empty("SEIRYOKUZU_TURNSTILE_SECRET_KEY");
        let metrics_token = env_non_empty("SEIRYOKUZU_METRICS_TOKEN");
        let vapid_public_key = env_non_empty("SEIRYOKUZU_VAPID_PUBLIC_KEY");
        let vapid_private_key = env_non_empty("SEIRYOKUZU_VAPID_PRIVATE_KEY");
        let vapid_subject = env_non_empty("SEIRYOKUZU_VAPID_SUBJECT");
        let push_allowed_hosts = env::var("SEIRYOKUZU_PUSH_ALLOWED_HOSTS")
            .ok()
            .map(|v| normalize_push_allowed_hosts(v.split(',')))
            .unwrap_or_default();
        let rayon_threads = env_non_empty("SEIRYOKUZU_RAYON_THREADS").and_then(|v| {
            match v.parse::<usize>() {
                Ok(n) if (1..=MAX_RAYON_THREADS).contains(&n) => Some(n),
                _ => {
                    tracing::warn!(
                        "SEIRYOKUZU_RAYON_THREADS に不正な値 {:?} が指定されたため自動算出を使用します（有効範囲: 1..={}）",
                        v,
                        MAX_RAYON_THREADS
                    );
                    None
                }
            }
        });

        Ok(Self {
            bind_addr,
            db_path,
            static_dir,
            dev_mode,
            map_seed,
            admin_id,
            admin_password,
            trust_proxy,
            trusted_proxies,
            proxy_ip_header,
            proxy_trusted_hops,
            cookie_secure,
            allowed_origins,
            db_synchronous_full,
            backup_dir,
            backup_instance_id,
            backup_interval_hours,
            backup_keep_count,
            max_users_per_season,
            register_daily_limit_per_ip,
            invite_code,
            turnstile_site_key,
            turnstile_secret_key,
            metrics_token,
            vapid_public_key,
            vapid_private_key,
            vapid_subject,
            push_allowed_hosts,
            rayon_threads,
        })
    }
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 秘匿情報はログ出力時の漏洩を防ぐためマスクする
        let masked_password = self.admin_password.as_ref().map(|_| "[REDACTED]");
        let masked_invite = self.invite_code.as_ref().map(|_| "[REDACTED]");
        let masked_turnstile_secret = self.turnstile_secret_key.as_ref().map(|_| "[REDACTED]");
        let masked_metrics = self.metrics_token.as_ref().map(|_| "[REDACTED]");
        let masked_vapid_priv = self.vapid_private_key.as_ref().map(|_| "[REDACTED]");
        f.debug_struct("Config")
            .field("bind_addr", &self.bind_addr)
            .field("db_path", &self.db_path)
            .field("static_dir", &self.static_dir)
            .field("dev_mode", &self.dev_mode)
            .field("map_seed", &self.map_seed)
            .field("admin_id", &self.admin_id)
            .field("admin_password", &masked_password)
            .field("trust_proxy", &self.trust_proxy)
            .field("trusted_proxies", &self.trusted_proxies)
            .field("proxy_ip_header", &self.proxy_ip_header)
            .field("proxy_trusted_hops", &self.proxy_trusted_hops)
            .field("cookie_secure", &self.cookie_secure)
            .field("allowed_origins", &self.allowed_origins)
            .field("db_synchronous_full", &self.db_synchronous_full)
            .field("backup_dir", &self.backup_dir)
            .field("backup_instance_id", &self.backup_instance_id)
            .field("backup_interval_hours", &self.backup_interval_hours)
            .field("backup_keep_count", &self.backup_keep_count)
            .field("max_users_per_season", &self.max_users_per_season)
            .field("register_daily_limit_per_ip", &self.register_daily_limit_per_ip)
            .field("invite_code", &masked_invite)
            .field("turnstile_site_key", &self.turnstile_site_key)
            .field("turnstile_secret_key", &masked_turnstile_secret)
            .field("metrics_token", &masked_metrics)
            .field("vapid_public_key", &self.vapid_public_key)
            .field("vapid_private_key", &masked_vapid_priv)
            .field("vapid_subject", &self.vapid_subject.as_ref().map(|_| "[REDACTED]"))
            .field("push_allowed_hosts", &self.push_allowed_hosts)
            .field("rayon_threads", &self.rayon_threads)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_config(static_dir: PathBuf, db_path: PathBuf, dev_mode: bool) -> Config {
        Config {
            bind_addr: "127.0.0.1:3000".into(),
            db_path,
            static_dir,
            dev_mode,
            map_seed: None,
            admin_id: "admin".into(),
            admin_password: None,
            trust_proxy: false,
            trusted_proxies: default_loopback_proxies(),
            proxy_ip_header: ProxyIpHeader::Auto,
            proxy_trusted_hops: 1,
            cookie_secure: false,
            allowed_origins: Vec::new(),
            db_synchronous_full: false,
            backup_dir: PathBuf::from("../data/backups"),
            backup_instance_id: None,
            backup_interval_hours: 0,
            backup_keep_count: 7,
            max_users_per_season: 2000,
            register_daily_limit_per_ip: 10,
            invite_code: None,
            turnstile_site_key: None,
            turnstile_secret_key: None,
            metrics_token: None,
            vapid_public_key: None,
            vapid_private_key: None,
            vapid_subject: None,
            push_allowed_hosts: Vec::new(),
            rayon_threads: None,
        }
    }

    #[test]
    fn validate_static_dir_safety_detects_backup_dir_inside_static_dir() {
        let mut cfg = dummy_config(
            PathBuf::from("../client/dist"),
            PathBuf::from("data/seiryokuzu.db"),
            false,
        );
        cfg.backup_dir = PathBuf::from("../client/dist/backups");
        assert!(cfg.validate_static_dir_safety().is_err());

        cfg.dev_mode = true;
        assert!(cfg.validate_static_dir_safety().is_ok());
    }

    #[test]
    fn validate_static_dir_safety_detects_relative_db_inside_static_dir() {
        let cfg_prod = dummy_config(PathBuf::from("."), PathBuf::from("./data/seiryokuzu.db"), false);
        assert!(cfg_prod.validate_static_dir_safety().is_err());

        let cfg_nested_nonexistent = dummy_config(
            PathBuf::from("."),
            PathBuf::from("nonexistent_dir_1/nonexistent_dir_2/seiryokuzu.db"),
            false,
        );
        assert!(cfg_nested_nonexistent.validate_static_dir_safety().is_err());

        let cfg_dev = dummy_config(PathBuf::from("."), PathBuf::from("./data/seiryokuzu.db"), true);
        assert!(cfg_dev.validate_static_dir_safety().is_ok());

        let cfg_safe = dummy_config(
            PathBuf::from("../client/dist"),
            PathBuf::from("data/seiryokuzu.db"),
            false,
        );
        assert!(cfg_safe.validate_static_dir_safety().is_ok());
    }

    #[test]
    fn validate_and_normalize_origin_strips_default_ports() {
        assert_eq!(
            validate_and_normalize_origin("http://Example.com:80"),
            Some("http://example.com".to_string())
        );
        assert_eq!(
            validate_and_normalize_origin("https://Example.com:443/"),
            Some("https://example.com".to_string())
        );
        assert_eq!(
            validate_and_normalize_origin("https://Example.com:8443"),
            Some("https://example.com:8443".to_string())
        );
    }

    #[test]
    fn production_https_rejects_http_allowed_origins() {
        let mut cfg = dummy_config(PathBuf::from("."), PathBuf::from(":memory:"), false);
        cfg.allowed_origins = vec!["https://game.example".into(), "http://other.example".into()];
        assert!(cfg.validate_production_readiness().is_ok());
        cfg.cookie_secure = true;
        assert!(cfg.validate_production_readiness().is_err());
        cfg.allowed_origins.pop();
        assert!(cfg.validate_production_readiness().is_ok());
    }

    #[test]
    fn production_proxy_requires_explicit_header() {
        let mut cfg = dummy_config(PathBuf::from("."), PathBuf::from(":memory:"), false);
        cfg.trust_proxy = true;
        assert!(cfg.validate_production_readiness().is_err());
        cfg.proxy_ip_header = ProxyIpHeader::XRealIp;
        assert!(cfg.validate_production_readiness().is_ok());
    }

    #[test]
    fn parse_max_users_per_season_and_limit_check_handle_zero_default_and_i64_overflow() {
        assert_eq!(parse_max_users_per_season(None), 2000);
        assert_eq!(parse_max_users_per_season(Some("")), 2000);
        assert_eq!(parse_max_users_per_season(Some("  ")), 2000);
        assert_eq!(parse_max_users_per_season(Some("0")), 0);
        assert_eq!(parse_max_users_per_season(Some("250")), 250);
        assert_eq!(parse_max_users_per_season(Some("-1")), 2000);
        assert_eq!(parse_max_users_per_season(Some("invalid")), 2000);

        let max_allowed = usize::try_from(i64::MAX).unwrap_or(usize::MAX);
        assert_eq!(
            parse_max_users_per_season(Some(&max_allowed.to_string())),
            max_allowed
        );
        assert_eq!(
            parse_max_users_per_season(Some(&usize::MAX.to_string())),
            max_allowed
        );

        let mut cfg = dummy_config(PathBuf::from("."), PathBuf::from(":memory:"), false);
        cfg.max_users_per_season = 0;
        assert!(!cfg.is_season_user_limit_reached(0));
        assert!(!cfg.is_season_user_limit_reached(i64::MAX));

        cfg.max_users_per_season = 2;
        assert!(!cfg.is_season_user_limit_reached(0));
        assert!(!cfg.is_season_user_limit_reached(1));
        assert!(cfg.is_season_user_limit_reached(2));
        assert!(cfg.is_season_user_limit_reached(3));

        // 構造体へ直接 usize::MAX が入っても負数へ折り返して 0 人で拒否しないこと
        cfg.max_users_per_season = usize::MAX;
        assert!(!cfg.is_season_user_limit_reached(0));
        assert!(!cfg.is_season_user_limit_reached(i64::MAX));
    }

    #[test]
    fn validate_production_readiness_enforces_invite_code_utf16_limit_and_supplementary_chars() {
        for dev_mode in [false, true] {
            let mut cfg = dummy_config(PathBuf::from("."), PathBuf::from(":memory:"), dev_mode);

            // ASCII 128 UTF-16 単位は許可、129 は拒否
            cfg.invite_code = Some("a".repeat(MAX_INVITE_CODE_UTF16_UNITS));
            assert!(cfg.validate_production_readiness().is_ok());

            cfg.invite_code = Some("a".repeat(MAX_INVITE_CODE_UTF16_UNITS + 1));
            assert!(cfg.validate_production_readiness().is_err());

            // サロゲートペア（補助文字 😀 = 2 UTF-16 単位）: 64文字 (=128単位) は許可、65文字 (=130単位) は拒否
            cfg.invite_code = Some("😀".repeat(64));
            assert_eq!(cfg.invite_code.as_deref().unwrap().encode_utf16().count(), 128);
            assert!(cfg.validate_production_readiness().is_ok());

            cfg.invite_code = Some("😀".repeat(65));
            assert_eq!(cfg.invite_code.as_deref().unwrap().encode_utf16().count(), 130);
            assert!(cfg.validate_production_readiness().is_err());

            // 127 ASCII + 1 補助文字 (=129 UTF-16 単位) は拒否
            cfg.invite_code = Some(format!("{}😀", "a".repeat(127)));
            assert_eq!(cfg.invite_code.as_deref().unwrap().encode_utf16().count(), 129);
            assert!(cfg.validate_production_readiness().is_err());
        }
    }

    #[test]
    fn validate_production_readiness_rejects_oversized_admin_password() {
        let mut cfg = dummy_config(PathBuf::from("."), PathBuf::from(":memory:"), false);
        cfg.admin_password = Some("a".repeat(crate::auth::MAX_PASSWORD_BYTES + 1));
        assert!(cfg.validate_production_readiness().is_err());

        cfg.admin_password = Some("valid-long-admin-password-123".into());
        assert!(cfg.validate_production_readiness().is_ok());

        // Debug 出力で秘匿情報がマスクされること
        cfg.invite_code = Some("secret-inv".into());
        cfg.metrics_token = Some("secret-met".into());
        cfg.vapid_private_key = Some("secret-vapid-priv".into());
        let dbg = format!("{:?}", cfg);
        assert!(!dbg.contains("valid-long-admin-password-123"));
        assert!(!dbg.contains("secret-inv"));
        assert!(!dbg.contains("secret-met"));
        assert!(!dbg.contains("secret-vapid-priv"));
    }

    #[test]
    fn ip_net_parse_and_contains_handle_v4_v6_and_ipv4_mapped() {
        let v4_cidr = IpNet::parse(" 10.20.0.5/16 ").expect("v4 cidr");
        assert!(v4_cidr.contains("10.20.99.1".parse().unwrap()));
        assert!(v4_cidr.contains("::ffff:10.20.99.1".parse().unwrap()));
        assert!(!v4_cidr.contains("10.21.0.1".parse().unwrap()));
        assert!(!v4_cidr.contains("2001:db8::1".parse().unwrap()));

        let v4_all = IpNet::parse("0.0.0.0/0").expect("v4 /0");
        assert!(v4_all.contains("203.0.113.42".parse().unwrap()));

        let v6_mapped = IpNet::parse("::ffff:192.168.1.0/120").expect("ipv4-mapped cidr");
        assert!(v6_mapped.contains("192.168.1.55".parse().unwrap()));
        assert!(!v6_mapped.contains("192.168.2.55".parse().unwrap()));

        let v6_single = IpNet::parse("::ffff:127.0.0.1").expect("mapped single");
        assert!(v6_single.contains("127.0.0.1".parse().unwrap()));

        let v6_cidr = IpNet::parse("2001:db8:abcd::/48").expect("v6 cidr");
        assert!(v6_cidr.contains("2001:db8:abcd:ffff::1".parse().unwrap()));
        assert!(!v6_cidr.contains("2001:db8:abce::1".parse().unwrap()));

        assert!(IpNet::parse("").is_none());
        assert!(IpNet::parse("10.0.0.1/33").is_none());
        assert!(IpNet::parse("2001:db8::/129").is_none());
        assert!(IpNet::parse("not-an-ip").is_none());
    }

    #[test]
    fn proxy_ip_header_from_env_str_and_origin_validation_edges() {
        assert_eq!(ProxyIpHeader::from_env_str(""), Some(ProxyIpHeader::Auto));
        assert_eq!(ProxyIpHeader::from_env_str(" AUTO "), Some(ProxyIpHeader::Auto));
        assert_eq!(
            ProxyIpHeader::from_env_str("X-Forwarded-For"),
            Some(ProxyIpHeader::XForwardedFor)
        );
        assert_eq!(
            ProxyIpHeader::from_env_str("xff"),
            Some(ProxyIpHeader::XForwardedFor)
        );
        assert_eq!(
            ProxyIpHeader::from_env_str("XREALIP"),
            Some(ProxyIpHeader::XRealIp)
        );
        assert_eq!(
            ProxyIpHeader::from_env_str("CF-Connecting-IP"),
            Some(ProxyIpHeader::CfConnectingIp)
        );
        assert_eq!(ProxyIpHeader::from_env_str("cf"), Some(ProxyIpHeader::CfConnectingIp));
        assert_eq!(ProxyIpHeader::from_env_str("forwarded"), None);

        assert_eq!(
            validate_and_normalize_origin("HTTP://[::1]:80/"),
            Some("http://[::1]".to_string())
        );
        assert_eq!(
            validate_and_normalize_origin("https://[2001:DB8::1]:8443"),
            Some("https://[2001:db8::1]:8443".to_string())
        );
        assert_eq!(validate_and_normalize_origin("ftp://example.com"), None);
        assert_eq!(validate_and_normalize_origin("https://example.com/path"), None);
        assert_eq!(validate_and_normalize_origin("https://user@example.com"), None);
        assert_eq!(validate_and_normalize_origin("https://example.com:0"), None);
        assert_eq!(validate_and_normalize_origin("https://example.com:65536"), None);
        assert_eq!(validate_and_normalize_origin("https://[]:8080"), None);
    }

    #[test]
    fn resolve_rayon_threads_respects_explicit_env_and_core_limits() {
        // 明示指定が最優先され、1..=MAX_RAYON_THREADS へクランプされる
        assert_eq!(resolve_rayon_threads(Some(4), Some("12"), 16), Some(4));
        assert_eq!(resolve_rayon_threads(Some(0), None, 8), Some(1));
        assert_eq!(
            resolve_rayon_threads(Some(999), None, 8),
            Some(MAX_RAYON_THREADS)
        );

        // 明示指定がなく RAYON_NUM_THREADS が非空なら Rayon 標準挙動へ委任
        assert_eq!(resolve_rayon_threads(None, Some("6"), 16), None);
        assert_eq!(resolve_rayon_threads(None, Some("  "), 16), Some(15));

        // コア数に応じた自動算出（2コア以下はそのまま、3コア以上はコア数-1で上限16）
        assert_eq!(resolve_rayon_threads(None, None, 0), Some(1));
        assert_eq!(resolve_rayon_threads(None, None, 1), Some(1));
        assert_eq!(resolve_rayon_threads(None, None, 2), Some(2));
        assert_eq!(resolve_rayon_threads(None, None, 3), Some(2));
        assert_eq!(resolve_rayon_threads(None, None, 4), Some(3));
        assert_eq!(resolve_rayon_threads(None, None, 8), Some(7));
        assert_eq!(
            resolve_rayon_threads(None, None, 32),
            Some(DEFAULT_AUTO_MAX_RAYON_THREADS)
        );
    }

    #[test]
    fn normalize_push_allowed_hosts_normalizes_dedups_and_filters_invalid_entries() {
        let actual = normalize_push_allowed_hosts(
            [
                "",
                "   ",
                ".",
                "..",
                "..com",
                "push..example.com",
                "  Example.COM  ",
                "example.com.",
                ".Sub.Example.ORG..",
                ".sub.example.org",
                "https://bad.example.com",
                "bad.example.com/path",
                "bad.example.com:8443",
                "bad.example.com?q=1",
                "bad.example.com#frag",
                "user@bad.example.com",
                "bad host.example.com",
                "localhost",
                ".localhost",
                "custom-push.local",
                "push.internal",
            ]
            .into_iter(),
        );
        assert_eq!(
            actual,
            vec![
                "example.com".to_string(),
                ".sub.example.org".to_string(),
            ]
        );
    }

    #[test]
    fn turnstile_config_requires_both_keys_in_production_and_masks_secret_in_debug() {
        let mut cfg = dummy_config(
            PathBuf::from("../client/dist"),
            PathBuf::from(":memory:"),
            false,
        );
        assert!(!cfg.turnstile_enabled());
        assert_eq!(cfg.effective_turnstile_site_key(), None);
        assert!(cfg.validate_production_readiness().is_ok());

        // 片方のみ設定時は本番モードで起動エラー
        cfg.turnstile_site_key = Some("1x00000000000000000000AA".into());
        assert!(!cfg.turnstile_enabled());
        assert_eq!(cfg.effective_turnstile_site_key(), None);
        assert!(cfg.validate_production_readiness().is_err());

        // 開発モードでは警告のみで継続（機能は無効のまま）
        cfg.dev_mode = true;
        assert!(cfg.validate_production_readiness().is_ok());
        assert!(!cfg.turnstile_enabled());

        // 両方設定時は本番モードでも有効化され、Debug 出力でシークレットがマスクされる
        cfg.dev_mode = false;
        cfg.turnstile_secret_key = Some("super-secret-turnstile-key".into());
        assert!(cfg.turnstile_enabled());
        assert_eq!(
            cfg.effective_turnstile_site_key(),
            Some("1x00000000000000000000AA")
        );
        assert!(cfg.validate_production_readiness().is_ok());
        let dbg = format!("{:?}", cfg);
        assert!(dbg.contains("1x00000000000000000000AA"));
        assert!(!dbg.contains("super-secret-turnstile-key"));
    }

    #[test]
    fn parse_env_usize_in_range_clamps_above_max_and_falls_back_on_invalid_or_below_min() {
        // 未指定・空文字は既定値
        assert_eq!(parse_env_usize_in_range(None, "SEIRYOKUZU_BACKUP_KEEP", 1, 100, 7), 7);
        assert_eq!(parse_env_usize_in_range(Some("   "), "SEIRYOKUZU_BACKUP_KEEP", 1, 100, 7), 7);

        // 範囲内はそのまま採用
        assert_eq!(parse_env_usize_in_range(Some("1"), "SEIRYOKUZU_BACKUP_KEEP", 1, 100, 7), 1);
        assert_eq!(parse_env_usize_in_range(Some(" 100 "), "SEIRYOKUZU_BACKUP_KEEP", 1, 100, 7), 100);
        assert_eq!(parse_env_usize_in_range(Some("10"), "SEIRYOKUZU_PROXY_TRUSTED_HOPS", 1, 10, 1), 10);

        // 上限超過は既存環境との互換性のため上限値を維持する
        assert_eq!(parse_env_usize_in_range(Some("101"), "SEIRYOKUZU_BACKUP_KEEP", 1, 100, 7), 100);
        assert_eq!(parse_env_usize_in_range(Some("150"), "SEIRYOKUZU_BACKUP_KEEP", 1, 100, 7), 100);
        assert_eq!(parse_env_usize_in_range(Some("11"), "SEIRYOKUZU_PROXY_TRUSTED_HOPS", 1, 10, 1), 10);

        // 0・負数・非数値は既定値へフォールバックする
        assert_eq!(parse_env_usize_in_range(Some("0"), "SEIRYOKUZU_BACKUP_KEEP", 1, 100, 7), 7);
        assert_eq!(parse_env_usize_in_range(Some("-1"), "SEIRYOKUZU_BACKUP_KEEP", 1, 100, 7), 7);
        assert_eq!(parse_env_usize_in_range(Some("abc"), "SEIRYOKUZU_BACKUP_KEEP", 1, 100, 7), 7);
        assert_eq!(parse_env_usize_in_range(Some("0"), "SEIRYOKUZU_PROXY_TRUSTED_HOPS", 1, 10, 1), 1);
    }

    #[test]
    fn validate_backup_dir_safety_rejects_managed_backup_target_even_via_normal_alias_and_dangling_symlink() {
        let base = std::env::temp_dir().join(format!(
            "seiryokuzu_cfg_resolved_db_{}_{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let data_dir = base.join("data");
        let backup_dir = base.join("backups");
        let outside_dir = base.join("outside");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(&backup_dir).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();

        // 通常名の DB パスでも、解決先の実体が管理対象バックアップ名なら拒否する
        let alias_path = data_dir.join("seiryokuzu.db");
        let managed_outside = outside_dir.join("seiryokuzu_backup_0123456789abcdef_20260401_120000_000.db");
        let legacy_managed_outside = outside_dir.join("seiryokuzu_backup_20260401_120000_000.db");
        std::fs::write(&managed_outside, b"sqlite-placeholder").unwrap();
        std::fs::write(&legacy_managed_outside, b"sqlite-placeholder").unwrap();

        let mut cfg = dummy_config(PathBuf::new(), alias_path.clone(), false);
        cfg.backup_dir = backup_dir.clone();
        assert!(
            cfg.validate_backup_dir_safety_for_resolved(&managed_outside).is_err(),
            "通常名の別名でも実体が現行管理対象バックアップ名なら直接起動を拒否すべきです"
        );
        assert!(
            cfg.validate_backup_dir_safety_for_resolved(&legacy_managed_outside).is_err(),
            "通常名の別名でも実体が旧形式管理対象バックアップ名なら直接起動を拒否すべきです"
        );

        // シンボリックリンク作成が許可される環境では、リンク先未作成のシンボリックリンクと
        // 管理対象バックアップへの通常名シンボリックリンクの両方を実ファイルシステムで検証する
        let create_file_symlink = |target: &Path, link: &Path| -> std::io::Result<()> {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(target, link)
            }
            #[cfg(windows)]
            {
                std::os::windows::fs::symlink_file(target, link)
            }
        };

        let dangling_link = data_dir.join("dangling.db");
        let missing_target = outside_dir.join("not_yet_created.db");
        if create_file_symlink(&missing_target, &dangling_link).is_ok() {
            let err = crate::db::resolve_runtime_db_path(&dangling_link, false)
                .expect_err("リンク先未作成のシンボリックリンクは拒否されるべきです");
            assert!(err.contains("リンク先が未作成"), "想定外エラー: {err}");

            let mut dangling_cfg = dummy_config(PathBuf::new(), dangling_link.clone(), false);
            dangling_cfg.backup_dir = backup_dir.clone();
            assert!(
                dangling_cfg.validate_backup_dir_safety().is_err(),
                "安全検査でもリンク先未作成のシンボリックリンクを拒否すべきです"
            );
        }

        let alias_link = data_dir.join("live_alias.db");
        if create_file_symlink(&managed_outside, &alias_link).is_ok() {
            let mut alias_cfg = dummy_config(PathBuf::new(), alias_link.clone(), false);
            alias_cfg.backup_dir = backup_dir.clone();
            assert!(
                alias_cfg.validate_backup_dir_safety().is_err(),
                "通常名のシンボリックリンク経由で管理対象バックアップ実体を指す起動は拒否されるべきです"
            );
        }

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn parse_db_path_env_distinguishes_unset_from_explicit_empty_value() {
        // 未設定のみ既定 DB パスを使う
        assert_eq!(parse_db_path_env(None), PathBuf::from("data/seiryokuzu.db"));
        assert_eq!(
            parse_db_path_env(Some("  /var/lib/seiryokuzu/prod.db  ")),
            PathBuf::from("/var/lib/seiryokuzu/prod.db")
        );

        // 明示的な空文字・空白は既定 DB を開かず、実起動検証でエラーになる空パスを返す
        for empty_raw in ["", "   ", "\t\n"] {
            let parsed = parse_db_path_env(Some(empty_raw));
            assert!(
                parsed.as_os_str().is_empty(),
                "明示的な空値 {empty_raw:?} は既定 DB にフォールバックしてはいけません"
            );
            let cfg = dummy_config(PathBuf::new(), parsed, false);
            assert!(
                cfg.validate_db_path_for_runtime().is_err(),
                "明示的な空値 {empty_raw:?} は実起動検証でエラーになるべきです"
            );
        }
    }

    #[test]
    fn static_dir_safety_compares_logical_and_real_paths_with_aliased_static_root() {
        let base = std::env::temp_dir().join(format!(
            "seiryokuzu_cfg_static_alias_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let real_public = base.join("real_public");
        let external_data = base.join("external_data");
        let alias_public = base.join("alias_public");
        let link_inside_public = real_public.join("linked_data");
        std::fs::create_dir_all(&real_public).unwrap();
        std::fs::create_dir_all(&external_data).unwrap();

        let make_dir_alias = |target: &Path, link: &Path| -> bool {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(target, link).is_ok()
            }
            #[cfg(windows)]
            {
                std::process::Command::new("cmd")
                    .args([
                        "/C",
                        "mklink",
                        "/J",
                        &link.to_string_lossy(),
                        &target.to_string_lossy(),
                    ])
                    .output()
                    .map(|o| o.status.success())
                    .unwrap_or(false)
            }
        };

        assert!(
            make_dir_alias(&real_public, &alias_public),
            "公開ルート別名ディレクトリの作成に成功すること"
        );
        assert!(
            make_dir_alias(&external_data, &link_inside_public),
            "公開ルート内リンクディレクトリの作成に成功すること"
        );

        let external_db = external_data.join("seiryokuzu.db");
        std::fs::write(&external_db, b"").unwrap();
        let real_public_db = real_public.join("seiryokuzu.db");
        std::fs::write(&real_public_db, b"").unwrap();

        // 1) 公開ルートが別名かつ DB が公開ルート内リンク経由で外部実体を指す場合:
        //    実体は external_data 配下だが、論理パス同士 (alias_public/... vs alias_public) で拒否されること
        let mut via_alias_cfg = dummy_config(
            alias_public.clone(),
            alias_public.join("linked_data").join("seiryokuzu.db"),
            false,
        );
        via_alias_cfg.backup_dir = external_data.join("backups");
        let resolved_via_alias = crate::db::resolve_runtime_db_path(&via_alias_cfg.db_path, false).unwrap();
        assert!(
            via_alias_cfg
                .validate_static_dir_safety_for_resolved(&resolved_via_alias)
                .is_err(),
            "公開ルート別名配下の論理パス経由で DB を指す構成は拒否されるべきです"
        );

        // 2) 公開ルートが別名かつ DB が実体公開ルート配下を直接指す場合:
        //    論理パス同士は不一致でも、実体パス同士 (real_public/... vs real_public) で拒否されること
        let mut real_inside_cfg = dummy_config(alias_public.clone(), real_public_db.clone(), false);
        real_inside_cfg.backup_dir = external_data.join("backups");
        let resolved_real_inside = crate::db::resolve_runtime_db_path(&real_inside_cfg.db_path, false).unwrap();
        assert!(
            real_inside_cfg
                .validate_static_dir_safety_for_resolved(&resolved_real_inside)
                .is_err(),
            "実体公開ルート配下の DB は公開ルート別名指定でも実体パス同士の比較で拒否されるべきです"
        );

        // 3) 公開ルートが別名かつ backup_dir が公開ルート別名内リンク経由で外部実体を指す場合も論理パス同士で拒否されること
        let mut backup_via_alias_cfg = dummy_config(alias_public.clone(), external_db.clone(), false);
        backup_via_alias_cfg.backup_dir = alias_public.join("linked_data").join("backups");
        let resolved_external = crate::db::resolve_runtime_db_path(&backup_via_alias_cfg.db_path, false).unwrap();
        assert!(
            backup_via_alias_cfg
                .validate_static_dir_safety_for_resolved(&resolved_external)
                .is_err(),
            "公開ルート別名配下の論理パス経由でバックアップ先を指す構成は拒否されるべきです"
        );

        // 4) DB もバックアップ先も論理・実体の双方で公開ルート外なら許可されること
        let mut outside_cfg = dummy_config(alias_public.clone(), external_db.clone(), false);
        outside_cfg.backup_dir = external_data.join("backups");
        assert!(
            outside_cfg
                .validate_static_dir_safety_for_resolved(&resolved_external)
                .is_ok(),
            "論理・実体ともに公開ルート外の DB とバックアップ先は許可されるべきです"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn parse_db_synchronous_and_backup_interval_reject_invalid_non_empty_values() {
        assert_eq!(parse_db_synchronous_env(None).unwrap(), false);
        assert_eq!(parse_db_synchronous_env(Some("")).unwrap(), false);
        assert_eq!(parse_db_synchronous_env(Some("  normal ")).unwrap(), false);
        assert_eq!(parse_db_synchronous_env(Some("FULL")).unwrap(), true);
        assert!(parse_db_synchronous_env(Some("extra")).is_err());
        assert!(parse_db_synchronous_env(Some("2")).is_err());

        assert_eq!(parse_backup_interval_hours_env(None).unwrap(), 0);
        assert_eq!(parse_backup_interval_hours_env(Some("   ")).unwrap(), 0);
        assert_eq!(parse_backup_interval_hours_env(Some("0")).unwrap(), 0);
        assert_eq!(parse_backup_interval_hours_env(Some("24")).unwrap(), 24);
        assert_eq!(
            parse_backup_interval_hours_env(Some("8760")).unwrap(),
            MAX_BACKUP_INTERVAL_HOURS
        );
        assert!(parse_backup_interval_hours_env(Some("6h")).is_err());
        assert!(parse_backup_interval_hours_env(Some("-1")).is_err());
        assert!(parse_backup_interval_hours_env(Some("8761")).is_err());

        let mut cfg = dummy_config(PathBuf::new(), PathBuf::from(":memory:"), false);
        cfg.backup_interval_hours = MAX_BACKUP_INTERVAL_HOURS + 1;
        assert!(cfg.validate_production_readiness().is_err());
    }

    #[test]
    fn parse_disable_push_env_rejects_invalid_and_non_unicode_values() {
        assert_eq!(parse_disable_push_env(Err(env::VarError::NotPresent)).unwrap(), false);
        assert_eq!(parse_disable_push_env(Ok("".into())).unwrap(), false);
        assert_eq!(parse_disable_push_env(Ok("   ".into())).unwrap(), false);
        assert_eq!(parse_disable_push_env(Ok("0".into())).unwrap(), false);
        assert_eq!(parse_disable_push_env(Ok("false".into())).unwrap(), false);
        assert_eq!(parse_disable_push_env(Ok("FALSE".into())).unwrap(), false);
        assert_eq!(parse_disable_push_env(Ok("1".into())).unwrap(), true);
        assert_eq!(parse_disable_push_env(Ok("true".into())).unwrap(), true);
        assert_eq!(parse_disable_push_env(Ok(" TRUE ".into())).unwrap(), true);
        assert!(parse_disable_push_env(Ok("on".into())).is_err());
        assert!(parse_disable_push_env(Ok("yes".into())).is_err());
        assert!(parse_disable_push_env(Ok("2".into())).is_err());
        assert!(parse_disable_push_env(Err(env::VarError::NotUnicode("x".into()))).is_err());
    }

    #[test]
    fn parse_env_var_result_strict_distinguishes_not_present_from_not_unicode() {
        assert_eq!(
            parse_env_var_result_strict("SEIRYOKUZU_DB_SYNCHRONOUS", Err(env::VarError::NotPresent))
                .and_then(|v| parse_db_synchronous_env(v.as_deref()))
                .unwrap(),
            false
        );
        assert!(
            parse_env_var_result_strict(
                "SEIRYOKUZU_DB_SYNCHRONOUS",
                Err(env::VarError::NotUnicode("bad".into())),
            )
            .and_then(|v| parse_db_synchronous_env(v.as_deref()))
            .is_err()
        );
        assert_eq!(
            parse_env_var_result_strict(
                "SEIRYOKUZU_BACKUP_INTERVAL_HOURS",
                Err(env::VarError::NotPresent),
            )
            .and_then(|v| parse_backup_interval_hours_env(v.as_deref()))
            .unwrap(),
            0
        );
        assert!(
            parse_env_var_result_strict(
                "SEIRYOKUZU_BACKUP_INTERVAL_HOURS",
                Err(env::VarError::NotUnicode("bad".into())),
            )
            .and_then(|v| parse_backup_interval_hours_env(v.as_deref()))
            .is_err()
        );
        assert_eq!(
            parse_env_var_result_strict("SEIRYOKUZU_BACKUP_INTERVAL_HOURS", Ok("0".into()))
                .and_then(|v| parse_backup_interval_hours_env(v.as_deref()))
                .unwrap(),
            0
        );
        assert_eq!(
            parse_env_var_result_strict("SEIRYOKUZU_BACKUP_INTERVAL_HOURS", Ok("8760".into()))
                .and_then(|v| parse_backup_interval_hours_env(v.as_deref()))
                .unwrap(),
            8760
        );
        assert!(
            parse_env_var_result_strict("SEIRYOKUZU_BACKUP_INTERVAL_HOURS", Ok("8761".into()))
                .and_then(|v| parse_backup_interval_hours_env(v.as_deref()))
                .is_err()
        );
    }
}
