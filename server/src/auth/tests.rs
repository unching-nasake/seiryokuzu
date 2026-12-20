use super::*;
use axum::http::{header, HeaderMap};
use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use axum::http::HeaderValue;

#[test]
fn password_hash_and_verify() {
    let hash = hash_password("secret123").unwrap();
    assert!(verify_password("secret123", &hash));
    assert!(!verify_password("wrongpass", &hash));
}

#[test]
fn rate_limiter_enforces_10_per_sec() {
    let limiter = RateLimiter::new(10);
    for _ in 0..10 {
        assert!(limiter.check_and_consume("127.0.0.1"));
    }
    // 11回目は即座に拒否される
    assert!(!limiter.check_and_consume("127.0.0.1"));
    // 別キーは影響しない
    assert!(limiter.check_and_consume("10.0.0.1"));
}

#[test]
fn rate_limiter_with_burst_respects_burst_capacity() {
    let limiter = RateLimiter::with_burst(3.0, 0.1);
    assert!(limiter.check_and_consume("user1"));
    assert!(limiter.check_and_consume("user1"));
    assert!(limiter.check_and_consume("user1"));
    assert!(!limiter.check_and_consume("user1"));
}

#[test]
fn rate_limiter_refund_restores_up_to_burst() {
    let limiter = RateLimiter::with_burst(2.0, 0.0);
    assert!(limiter.check_and_consume("k"));
    assert!(limiter.check_and_consume("k"));
    assert!(!limiter.check_and_consume("k"));

    limiter.refund("k");
    assert!(limiter.has_token("k"));
    assert!(limiter.check_and_consume("k"));
    assert!(!limiter.check_and_consume("k"));

    // burst 上限を超えて増えないこと
    limiter.refund("k");
    limiter.refund("k");
    limiter.refund("k");
    assert!(limiter.check_and_consume("k"));
    assert!(limiter.check_and_consume("k"));
    assert!(!limiter.check_and_consume("k"));
}

#[test]
fn constant_time_eq_works() {
    assert!(constant_time_eq(b"abcdef", b"abcdef"));
    assert!(constant_time_eq(b"", b""));
    assert!(!constant_time_eq(b"abcdef", b"abcdeg"));
    assert!(!constant_time_eq(b"abcdef", b"abcde"));
    assert!(!constant_time_eq(b"abc", b"abcdef"));
}

#[test]
fn validate_new_password_enforces_bounds() {
    assert!(validate_new_password("1234567").is_err());
    assert!(validate_new_password("12345678").is_ok());
    assert!(validate_new_password(&"a".repeat(128)).is_ok());
    assert!(validate_new_password(&"a".repeat(129)).is_err());
    // マルチバイト文字は8文字以上かつ128バイト以下
    assert!(validate_new_password("あいうえおかきく").is_ok());
    assert!(validate_new_password(&"あ".repeat(43)).is_err());
}

#[test]
fn extract_cookie_finds_target() {
    let mut headers = HeaderMap::new();
    headers.append(
        header::COOKIE,
        HeaderValue::from_static("foo=bar; seiryokuzu_session=abc123; baz=qux"),
    );
    assert_eq!(
        extract_cookie(&headers, "seiryokuzu_session").as_deref(),
        Some("abc123")
    );
    assert_eq!(extract_cookie(&headers, "missing"), None);
}

#[test]
fn is_same_origin_request_checks_origin_and_sec_fetch() {
    let mut headers = HeaderMap::new();
    headers.insert(header::HOST, HeaderValue::from_static("game.example.com"));
    headers.insert(
        header::ORIGIN,
        HeaderValue::from_static("https://game.example.com"),
    );
    assert!(is_same_origin_request(&headers, &[], false, false, false));

    // 別オリジンは拒否、許可リストにあれば許可（大文字・デフォルトポート正規化含む）
    headers.insert(
        header::ORIGIN,
        HeaderValue::from_static("https://EVIL.example.com:443"),
    );
    assert!(!is_same_origin_request(&headers, &[], false, false, false));
    assert!(is_same_origin_request(
        &headers,
        &["https://evil.example.com".to_string()],
        false,
        false,
        false
    ));

    // dev_mode 時は localhost 各ポートを許可
    headers.insert(
        header::ORIGIN,
        HeaderValue::from_static("http://localhost:5173"),
    );
    assert!(!is_same_origin_request(&headers, &[], false, false, false));
    assert!(is_same_origin_request(&headers, &[], true, false, false));

    // Origin なし + Sec-Fetch-Site: same-origin のみ許可（cross-site / same-site / none は拒否）
    headers.remove(header::ORIGIN);
    for denied in ["cross-site", "same-site", "none"] {
        headers.insert("sec-fetch-site", HeaderValue::from_static(denied));
        assert!(!is_same_origin_request(&headers, &[], false, false, false));
    }
    headers.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
    assert!(is_same_origin_request(&headers, &[], false, false, false));
}

#[test]
fn login_lockout_lifecycle() {
    let lockout = LoginLockout::new(3, Duration::from_secs(60));
    assert!(!lockout.is_locked("user1"));
    lockout.record_failure("user1");
    lockout.record_failure("user1");
    assert!(!lockout.is_locked("user1"));
    lockout.record_failure("user1");
    assert!(lockout.is_locked("user1"));

    lockout.record_success("user1");
    assert!(!lockout.is_locked("user1"));
}

fn make_proxy_test_config(
    trust_proxy: bool,
    trusted_proxies: Vec<crate::config::IpNet>,
) -> crate::config::Config {
    use crate::config::ProxyIpHeader;
    use std::path::PathBuf;

    crate::config::Config {
        bind_addr: "127.0.0.1:3000".into(),
        db_path: PathBuf::from(":memory:"),
        static_dir: PathBuf::from("."),
        dev_mode: false,
        map_seed: None,
        admin_id: "admin".into(),
        admin_password: None,
        trust_proxy,
        trusted_proxies,
        proxy_ip_header: ProxyIpHeader::Auto,
        proxy_trusted_hops: 1,
        cookie_secure: false,
        allowed_origins: Vec::new(),
        db_synchronous_full: false,
        backup_dir: PathBuf::from("data/backups"),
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
fn extract_client_ip_prefers_last_xff_header_and_rightmost_ip() {
    use crate::config::IpNet;

    let addr: SocketAddr = "192.0.2.1:12345".parse().unwrap();
    let cfg_trusted = make_proxy_test_config(true, vec![IpNet::parse("192.0.2.1/32").unwrap()]);
    let cfg_untrusted =
        make_proxy_test_config(false, vec![IpNet::parse("192.0.2.1/32").unwrap()]);

    let mut headers = HeaderMap::new();
    headers.append("x-forwarded-for", HeaderValue::from_static("198.51.100.1, 203.0.113.10"));
    headers.append("x-forwarded-for", HeaderValue::from_static("198.51.100.2, 203.0.113.20"));
    headers.insert("x-real-ip", HeaderValue::from_static("198.51.100.99"));
    assert_eq!(
        extract_client_ip_with_config(addr, &headers, &cfg_trusted),
        "203.0.113.20"
    );
    assert_eq!(
        extract_client_ip_with_config(addr, &headers, &cfg_untrusted),
        "192.0.2.1"
    );

    // X-Forwarded-For が無い場合は X-Real-IP にフォールバック
    headers.remove("x-forwarded-for");
    assert_eq!(
        extract_client_ip_with_config(addr, &headers, &cfg_trusted),
        "198.51.100.99"
    );
}

#[test]
fn is_same_origin_request_normalizes_default_ports_and_checks_referer() {
    let mut headers = HeaderMap::new();
    headers.insert(header::HOST, HeaderValue::from_static("game.example.com"));
    headers.insert(
        header::ORIGIN,
        HeaderValue::from_static("https://game.example.com:443"),
    );
    assert!(is_same_origin_request(&headers, &[], false, false, false));

    // Origin / Sec-Fetch-Site 欠落時は Referer を検証
    headers.remove(header::ORIGIN);
    headers.insert(
        header::REFERER,
        HeaderValue::from_static("https://evil.example.com/attack"),
    );
    assert!(!is_same_origin_request(&headers, &[], false, false, false));

    headers.insert(
        header::REFERER,
        HeaderValue::from_static("https://game.example.com:443/play"),
    );
    assert!(is_same_origin_request(&headers, &[], false, false, false));

    // trust_proxy=true の HTTPS プロキシ配下での HTTP Referer ダウングレードを拒否
    headers.insert(
        "x-forwarded-proto",
        HeaderValue::from_static("HTTPS"),
    );
    headers.insert(
        header::REFERER,
        HeaderValue::from_static("http://game.example.com/play"),
    );
    assert!(!is_same_origin_request(&headers, &[], false, true, false));
    // trust_proxy=false かつ require_https=false なら X-Forwarded-Proto は無視される
    assert!(is_same_origin_request(&headers, &[], false, false, false));
    // require_https=true なら X-Forwarded-Proto 無しでも HTTP Referer は拒否される
    headers.remove("x-forwarded-proto");
    assert!(!is_same_origin_request(&headers, &[], false, false, true));
}

#[test]
fn https_requirement_precedes_allowed_origins() {
    let allowed = vec!["http://allowed.example".to_string()];
    for name in [header::ORIGIN, header::REFERER] {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("game.example"));
        headers.insert(name, HeaderValue::from_static("http://allowed.example"));
        assert!(is_same_origin_request(&headers, &allowed, false, false, false));
        assert!(!is_same_origin_request(&headers, &allowed, false, false, true));
        headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        assert!(!is_same_origin_request(&headers, &allowed, false, true, false));
    }
}

#[test]
fn extract_client_ip_hardening_and_canonicalization() {
    use crate::config::IpNet;

    let v4_mapped_addr: SocketAddr = "[::ffff:192.0.2.1]:12345".parse().unwrap();
    let cfg = make_proxy_test_config(true, vec![IpNet::parse("192.0.2.1/32").unwrap()]);
    let mut headers = HeaderMap::new();
    // X-Forwarded-For が不正値の場合は X-Real-IP へフォールバックせずソケット IP を返す
    headers.insert("x-forwarded-for", HeaderValue::from_static("not-an-ip"));
    headers.insert("x-real-ip", HeaderValue::from_static("198.51.100.50"));
    assert_eq!(
        extract_client_ip_with_config(v4_mapped_addr, &headers, &cfg),
        "192.0.2.1"
    );

    // X-Real-IP が複数ある場合は末尾を優先し、IPv4-mapped IPv6 は正規化される
    headers.remove("x-forwarded-for");
    headers.append("x-real-ip", HeaderValue::from_static("::ffff:198.51.100.77"));
    assert_eq!(
        extract_client_ip_with_config(v4_mapped_addr, &headers, &cfg),
        "198.51.100.77"
    );
}

#[test]
fn is_same_origin_request_enforces_whitelist_and_fail_closed() {
    // Origin / Sec-Fetch-Site / Referer がすべて欠落している場合は本番で拒否、dev_mode で許可
    let empty = HeaderMap::new();
    assert!(!is_same_origin_request(&empty, &[], false, false, false));
    assert!(is_same_origin_request(&empty, &[], true, false, false));

    // 複数 Origin や複数 Host は拒否
    let mut multi_origin = HeaderMap::new();
    multi_origin.insert(header::HOST, HeaderValue::from_static("game.example.com"));
    multi_origin.append(
        header::ORIGIN,
        HeaderValue::from_static("https://game.example.com"),
    );
    multi_origin.append(
        header::ORIGIN,
        HeaderValue::from_static("https://evil.example.com"),
    );
    assert!(!is_same_origin_request(&multi_origin, &[], false, false, false));

    let mut multi_host = HeaderMap::new();
    multi_host.append(header::HOST, HeaderValue::from_static("game.example.com"));
    multi_host.append(header::HOST, HeaderValue::from_static("evil.example.com"));
    multi_host.insert(
        header::ORIGIN,
        HeaderValue::from_static("https://game.example.com"),
    );
    assert!(!is_same_origin_request(&multi_host, &[], false, false, false));

    // Sec-Fetch-Site は same-origin のみ許容
    let mut sfs = HeaderMap::new();
    sfs.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
    assert!(is_same_origin_request(&sfs, &[], false, false, false));
    for denied in ["cross-site", "same-site", "none", "unknown", "same-origin, cross-site"] {
        sfs.insert("sec-fetch-site", HeaderValue::from_static(denied));
        assert!(!is_same_origin_request(&sfs, &[], false, false, false));
    }

    // trust_proxy=true の多段プロキシの X-Forwarded-Proto でも http:// ダウングレードを拒否
    let mut proto = HeaderMap::new();
    proto.insert(header::HOST, HeaderValue::from_static("game.example.com"));
    proto.insert(
        header::ORIGIN,
        HeaderValue::from_static("http://game.example.com"),
    );
    proto.insert(
        "x-forwarded-proto",
        HeaderValue::from_static("http, https"),
    );
    assert!(!is_same_origin_request(&proto, &[], false, true, false));
}

#[test]
fn validate_display_name_rejects_control_zero_width_and_bidi_chars() {
    assert_eq!(
        validate_display_name("  Player1  ", USERNAME_MIN_LEN, USERNAME_MAX_LEN, "ユーザー名")
            .unwrap(),
        "Player1"
    );
    // 境界値: 1文字・16文字（日本語含む）は許可、空・17文字は拒否
    assert_eq!(
        validate_display_name("あ", USERNAME_MIN_LEN, USERNAME_MAX_LEN, "ユーザー名").unwrap(),
        "あ"
    );
    assert_eq!(
        validate_display_name(
            "あいうえおかきくけこさしすせそた",
            USERNAME_MIN_LEN,
            USERNAME_MAX_LEN,
            "ユーザー名"
        )
        .unwrap(),
        "あいうえおかきくけこさしすせそた"
    );
    assert!(validate_display_name("", USERNAME_MIN_LEN, USERNAME_MAX_LEN, "ユーザー名").is_err());
    assert!(validate_display_name(
        "あいうえおかきくけこさしすせそたち",
        USERNAME_MIN_LEN,
        USERNAME_MAX_LEN,
        "ユーザー名"
    )
    .is_err());
    assert!(validate_display_name("a\nb", USERNAME_MIN_LEN, USERNAME_MAX_LEN, "ユーザー名").is_err());
    assert!(validate_display_name("ab\r", USERNAME_MIN_LEN, USERNAME_MAX_LEN, "ユーザー名").is_err());
    assert!(validate_display_name("ab\u{200B}c", USERNAME_MIN_LEN, USERNAME_MAX_LEN, "ユーザー名").is_err());
    assert!(validate_display_name("ab\u{202E}c", USERNAME_MIN_LEN, USERNAME_MAX_LEN, "ユーザー名").is_err());
    assert!(validate_display_name("\u{3000}\u{3000}", 1, 16, "勢力名").is_err());
}

#[test]
fn rate_limiter_evicts_at_max_entries_and_keeps_count_bounded() {
    let limiter = RateLimiter::new(10);
    for i in 0..(MAX_TRACKED_ENTRIES + 200) {
        let key = format!("rl-key-{}", i);
        assert!(limiter.check_and_consume(&key));
    }

    let actual_len: usize = limiter.table.shards.iter().map(|s| s.read().len()).sum();
    assert_eq!(limiter.table.entry_count.load(Ordering::Relaxed), actual_len);
    assert!(actual_len <= MAX_TRACKED_ENTRIES);
    assert!(!limiter.table.eviction_lock.is_locked());

    limiter.cleanup_stale(Duration::ZERO);
    let after_cleanup: usize = limiter.table.shards.iter().map(|s| s.read().len()).sum();
    assert_eq!(after_cleanup, 0);
    assert_eq!(limiter.table.entry_count.load(Ordering::Relaxed), 0);
}

#[test]
fn rate_limiter_at_capacity_does_not_skip_concurrent_eviction() {
    use std::sync::mpsc;

    let limiter = RateLimiter::new(10);
    for i in 0..MAX_TRACKED_ENTRIES {
        assert!(limiter.check_and_consume(&format!("seed-{i}")));
    }

    std::thread::scope(|scope| {
        let guard = limiter.table.eviction_lock.lock();
        // 既存キーは追い出し中でも更新できる。別の新規挿入は空き枠ができるまで待つ。
        assert!(limiter.check_and_consume("seed-0"));
        let (started_tx, started) = mpsc::channel();
        let (done_tx, done) = mpsc::channel();
        let limiter = &limiter;
        scope.spawn(move || {
            started_tx.send(()).unwrap();
            done_tx.send(limiter.check_and_consume("new")).unwrap();
        });
        started.recv().unwrap();
        let early = done.recv_timeout(Duration::from_millis(100));
        drop(guard);
        assert_eq!(early, Err(mpsc::RecvTimeoutError::Timeout));
        assert!(done.recv_timeout(Duration::from_secs(5)).unwrap());
    });
    let actual: usize = limiter.table.shards.iter().map(|s| s.read().len()).sum();
    assert_eq!(limiter.entry_count_for_test(), actual);
    assert!(actual <= MAX_TRACKED_ENTRIES);
}

#[test]
fn rate_limiter_concurrent_eviction_is_serialized_and_safe() {
    use std::sync::{Arc, Barrier};

    let limiter = Arc::new(RateLimiter::new(10));
    for i in 0..MAX_TRACKED_ENTRIES {
        limiter.check_and_consume(&format!("seed-{}", i));
    }

    let threads = 4;
    let barrier = Arc::new(Barrier::new(threads));
    let mut handles = Vec::with_capacity(threads);
    for t in 0..threads {
        let limiter = Arc::clone(&limiter);
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            for j in 0..100 {
                limiter.check_and_consume(&format!("conc-{}-{}", t, j));
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    let actual_len: usize = limiter.table.shards.iter().map(|s| s.read().len()).sum();
    assert_eq!(limiter.table.entry_count.load(Ordering::Relaxed), actual_len);
    assert!(actual_len <= MAX_TRACKED_ENTRIES);
    assert!(!limiter.table.eviction_lock.is_locked());
}

#[test]
fn login_lockout_eviction_preserves_locked_entries_over_unlocked() {
    let lockout = LoginLockout::new(3, Duration::from_secs(600));
    // 100 件をロックアウト状態にする
    for i in 0..100 {
        let key = format!("locked-{}", i);
        lockout.record_failure(&key);
        lockout.record_failure(&key);
        lockout.record_failure(&key);
        assert!(lockout.is_locked(&key));
    }
    // 残りを未ロック状態（1回失敗）で上限まで埋める
    for i in 0..(MAX_TRACKED_ENTRIES - 100) {
        lockout.record_failure(&format!("unlocked-{}", i));
    }
    // さらに新規キーを追加して追い出しを複数回発動させる
    for i in 0..500 {
        lockout.record_failure(&format!("extra-{}", i));
    }

    // 未ロックエントリが優先削除され、ロック中エントリはすべて保護されている
    for i in 0..100 {
        assert!(
            lockout.is_locked(&format!("locked-{}", i)),
            "ロック中エントリ locked-{} が誤って追い出された",
            i
        );
    }
    let actual_len: usize = lockout.table.shards.iter().map(|s| s.read().len()).sum();
    assert_eq!(lockout.table.entry_count.load(Ordering::Relaxed), actual_len);
    assert!(actual_len <= MAX_TRACKED_ENTRIES);
    assert!(!lockout.table.eviction_lock.is_locked());
}

#[test]
fn login_lockout_eviction_falls_back_to_locked_when_no_unlocked_exist() {
    let lockout = LoginLockout::new(1, Duration::from_secs(600));
    // 全件ロックアウト状態で上限まで埋める
    for i in 0..MAX_TRACKED_ENTRIES {
        let key = format!("all-locked-{}", i);
        lockout.record_failure(&key);
    }
    // さらに新規キーを追加するとフォールバック削除が働き上限以内に収まる
    for i in 0..100 {
        lockout.record_failure(&format!("overflow-{}", i));
    }

    let actual_len: usize = lockout.table.shards.iter().map(|s| s.read().len()).sum();
    assert_eq!(lockout.table.entry_count.load(Ordering::Relaxed), actual_len);
    assert!(actual_len <= MAX_TRACKED_ENTRIES);
    assert!(!lockout.table.eviction_lock.is_locked());
}

#[test]
fn dev_local_host_recognizes_ipv6_loopback() {
    assert!(is_dev_local_host("localhost"));
    assert!(is_dev_local_host("127.0.0.1:5173"));
    assert!(is_dev_local_host("[::1]"));
    assert!(is_dev_local_host("[::1]:5173"));
    assert!(!is_dev_local_host("[::1]:abc"));
    assert!(!is_dev_local_host("example.com"));
}

#[test]
fn extract_cookie_skips_empty_values() {
    let mut empty_only = HeaderMap::new();
    empty_only.insert(header::COOKIE, HeaderValue::from_static("seiryokuzu_session="));
    assert_eq!(extract_cookie(&empty_only, "seiryokuzu_session"), None);

    let mut empty_then_valid = HeaderMap::new();
    empty_then_valid.insert(
        header::COOKIE,
        HeaderValue::from_static("seiryokuzu_session=; other=1; seiryokuzu_session=tok123"),
    );
    assert_eq!(
        extract_cookie(&empty_then_valid, "seiryokuzu_session").as_deref(),
        Some("tok123")
    );
}

#[test]
fn extract_client_ip_with_config_checks_trusted_proxies_hops_and_ipv6_slash64() {
    use crate::config::{IpNet, ProxyIpHeader};
    use std::path::PathBuf;

    let mut cfg = crate::config::Config {
        bind_addr: "127.0.0.1:3000".into(),
        db_path: PathBuf::from(":memory:"),
        static_dir: PathBuf::from("."),
        dev_mode: false,
        map_seed: None,
        admin_id: "admin".into(),
        admin_password: None,
        trust_proxy: true,
        trusted_proxies: vec![IpNet::parse("10.0.0.0/8").unwrap()],
        proxy_ip_header: ProxyIpHeader::Auto,
        proxy_trusted_hops: 1,
        cookie_secure: false,
        allowed_origins: Vec::new(),
        db_synchronous_full: false,
        backup_dir: PathBuf::from("data/backups"),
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
    };

    let mut headers = HeaderMap::new();
    headers.insert(
        "x-forwarded-for",
        HeaderValue::from_static("198.51.100.10, 203.0.113.50"),
    );
    headers.insert("x-real-ip", HeaderValue::from_static("198.51.100.99"));

    // 未信頼プロキシからの接続は転送ヘッダを無視して実ソケット IP を返す
    let untrusted_addr: SocketAddr = "192.0.2.55:12345".parse().unwrap();
    assert_eq!(
        extract_client_ip_with_config(untrusted_addr, &headers, &cfg),
        "192.0.2.55"
    );

    // 信頼済みプロキシ (10.0.0.0/8) からは hops=1 で右端を採用
    let trusted_addr: SocketAddr = "10.1.2.3:12345".parse().unwrap();
    assert_eq!(
        extract_client_ip_with_config(trusted_addr, &headers, &cfg),
        "203.0.113.50"
    );

    // 多段プロキシ (hops=2) では右から2番目を採用
    cfg.proxy_trusted_hops = 2;
    assert_eq!(
        extract_client_ip_with_config(trusted_addr, &headers, &cfg),
        "198.51.100.10"
    );

    // XRealIp モードでは X-Forwarded-For の偽装を無視して X-Real-IP を採用
    cfg.proxy_ip_header = ProxyIpHeader::XRealIp;
    assert_eq!(
        extract_client_ip_with_config(trusted_addr, &headers, &cfg),
        "198.51.100.99"
    );

    // IPv6 は /64 プレフィックスへ正規化され、IPv4-mapped IPv6 は IPv4 になる
    headers.insert(
        "x-real-ip",
        HeaderValue::from_static("2001:db8:abcd:0012:dead:beef:cafe:0001"),
    );
    assert_eq!(
        extract_client_ip_with_config(trusted_addr, &headers, &cfg),
        "2001:db8:abcd:12::/64"
    );
    headers.insert(
        "x-real-ip",
        HeaderValue::from_static("::ffff:203.0.113.77"),
    );
    assert_eq!(
        extract_client_ip_with_config(trusted_addr, &headers, &cfg),
        "203.0.113.77"
    );
}

#[test]
fn extract_client_ip_handles_split_xff_headers_and_rate_limiter_has_token() {
    use crate::config::{IpNet, ProxyIpHeader};

    let mut cfg = make_proxy_test_config(true, vec![IpNet::parse("10.0.0.0/8").unwrap()]);
    cfg.proxy_ip_header = ProxyIpHeader::XForwardedFor;
    cfg.proxy_trusted_hops = 2;
    let trusted_addr: SocketAddr = "10.1.2.3:12345".parse().unwrap();

    // 複数行に分割された X-Forwarded-For でも全ヘッダを逆順フラット化して hops=2 を抽出できる
    let mut headers = HeaderMap::new();
    headers.append("x-forwarded-for", HeaderValue::from_static("198.51.100.5"));
    headers.append("x-forwarded-for", HeaderValue::from_static("10.0.0.1"));
    assert_eq!(
        extract_client_ip_with_config(trusted_addr, &headers, &cfg),
        "198.51.100.5"
    );

    // ホップ数不足時は raw_socket_ip へフォールバックし、proxy_fallback フラグを立てる
    let mut short_headers = HeaderMap::new();
    short_headers.append("x-forwarded-for", HeaderValue::from_static("10.0.0.1"));
    assert_eq!(
        extract_client_ip_with_fallback_flag(trusted_addr, &short_headers, &cfg),
        ("10.1.2.3".to_string(), true)
    );

    // 先頭ヘッダに非 UTF-8 バイトが混入しても、対象ホップが末尾の正当な値であれば正しく抽出できる
    let mut bad_prefix_headers = HeaderMap::new();
    bad_prefix_headers.append(
        "x-forwarded-for",
        HeaderValue::from_bytes(b"\xff\xfe").unwrap(),
    );
    bad_prefix_headers.append(
        "x-forwarded-for",
        HeaderValue::from_static("198.51.100.9, 10.0.0.1"),
    );
    assert_eq!(
        extract_client_ip_with_fallback_flag(trusted_addr, &bad_prefix_headers, &cfg),
        ("198.51.100.9".to_string(), false)
    );

    // 対象ホップ自体が非 UTF-8 の場合は安全側で raw_socket_ip + fallback=true を返す
    let mut bad_target_headers = HeaderMap::new();
    bad_target_headers.append(
        "x-forwarded-for",
        HeaderValue::from_bytes(b"\xff\xfe, 10.0.0.1").unwrap(),
    );
    assert_eq!(
        extract_client_ip_with_fallback_flag(trusted_addr, &bad_target_headers, &cfg),
        ("10.1.2.3".to_string(), true)
    );

    // RateLimiter::has_token はトークンを消費せず残量を判定する
    let limiter = RateLimiter::with_burst(2.0, 0.0001);
    assert!(limiter.has_token("k"));
    assert!(limiter.has_token("k"));
    assert!(limiter.check_and_consume("k"));
    assert!(limiter.has_token("k"));
    assert!(limiter.check_and_consume("k"));
    assert!(!limiter.has_token("k"));
    assert!(!limiter.check_and_consume("k"));

    // 日次制限 1件/日 の掃除間隔が 0.0001 下限で 2.8時間に短縮されず 86400秒を保つこと
    let daily_idle = RateLimiter::cleanup_idle_duration(1.0, 1.0 / 86_400.0);
    assert!(daily_idle >= Duration::from_secs(86_400));
}

#[test]
fn rate_limiter_check_and_consume_with_rate_applies_dynamic_limit() {
    let limiter = RateLimiter::new(10);
    assert!(limiter.check_and_consume_with_rate("global", 2.0, 2.0));
    assert!(limiter.check_and_consume_with_rate("global", 2.0, 2.0));
    assert!(!limiter.check_and_consume_with_rate("global", 2.0, 2.0));
}

#[test]
fn adaptive_rate_limiter_enforces_penalty_and_recovers_after_duration() {
    let limiter = AdaptiveRateLimiter::new_for_test(
        8.0,
        8.0,
        2.0,
        1.0,
        Duration::from_secs(300),
    );
    let window = Duration::from_secs(600);
    let t0 = Instant::now();

    // 通常モードは 1 秒あたり 8 回、バースト 8 で連続許可され 9 回目は通常拒否
    for _ in 0..8 {
        assert_eq!(
            limiter.check_and_consume_at("u1", 1000, window, t0),
            AdaptiveRateLimitResult::Allowed
        );
    }
    assert_eq!(
        limiter.check_and_consume_at("u1", 1000, window, t0),
        AdaptiveRateLimitResult::RejectedNormal
    );

    // 1 秒ずつ進めながら累計 1000 回まで到達させる（1000 回目自体は成功する）
    let mut t = t0;
    let mut allowed_count = 8u32;
    while allowed_count < 1000 {
        t += Duration::from_secs(1);
        for _ in 0..8 {
            if allowed_count >= 1000 {
                break;
            }
            assert_eq!(
                limiter.check_and_consume_at("u1", 1000, window, t),
                AdaptiveRateLimitResult::Allowed
            );
            allowed_count += 1;
        }
    }

    // 1000 回到達直後の次リクエストは残トークン 0 のため即座に厳格拒否される
    assert_eq!(
        limiter.check_and_consume_at("u1", 1000, window, t),
        AdaptiveRateLimitResult::RejectedStrict
    );

    // 厳格モード中は 1 秒ごとに 1 回のみ許可・2 回目は拒否（バースト上限は 2）
    let t_strict = t + Duration::from_secs(3);
    assert_eq!(
        limiter.check_and_consume_at("u1", 1000, window, t_strict),
        AdaptiveRateLimitResult::Allowed
    );
    assert_eq!(
        limiter.check_and_consume_at("u1", 1000, window, t_strict),
        AdaptiveRateLimitResult::Allowed
    );
    assert_eq!(
        limiter.check_and_consume_at("u1", 1000, window, t_strict),
        AdaptiveRateLimitResult::RejectedStrict
    );

    // 5 分（300 秒）未満の時点ではまだ厳格モードが維持される（拒否・成功で延長はされない）
    let t_before_end = t + Duration::from_secs(299);
    assert_eq!(
        limiter.check_and_consume_at("u1", 1000, window, t_before_end),
        AdaptiveRateLimitResult::Allowed
    );
    assert_eq!(
        limiter.check_and_consume_at("u1", 1000, window, t_before_end),
        AdaptiveRateLimitResult::Allowed
    );
    assert_eq!(
        limiter.check_and_consume_at("u1", 1000, window, t_before_end),
        AdaptiveRateLimitResult::RejectedStrict
    );

    // 300 秒経過後は通常レート（8 req/s）へ自動復帰し、カウントもリセットされる
    let t_after_end = t + Duration::from_secs(300);
    for _ in 0..8 {
        assert_eq!(
            limiter.check_and_consume_at("u1", 1000, window, t_after_end),
            AdaptiveRateLimitResult::Allowed
        );
    }
    assert_eq!(
        limiter.check_and_consume_at("u1", 1000, window, t_after_end),
        AdaptiveRateLimitResult::RejectedNormal
    );
}

#[test]
fn adaptive_rate_limiter_resets_window_and_respects_zero_threshold_and_cleanup() {
    let limiter = AdaptiveRateLimiter::new_for_test(
        8.0,
        8.0,
        2.0,
        1.0,
        Duration::from_secs(300),
    );
    let window = Duration::from_secs(600);
    let t0 = Instant::now();

    // 閾値 5 に対し 4 回消費後、10 分経過するとカウント窓がリセットされ 5 回目でも厳格化しない
    for _ in 0..4 {
        assert_eq!(
            limiter.check_and_consume_at("win", 5, window, t0),
            AdaptiveRateLimitResult::Allowed
        );
    }
    let t_after_win = t0 + Duration::from_secs(600);
    for _ in 0..4 {
        assert_eq!(
            limiter.check_and_consume_at("win", 5, window, t_after_win),
            AdaptiveRateLimitResult::Allowed
        );
    }
    assert_eq!(
        limiter.check_and_consume_at("win", 5, window, t_after_win + Duration::from_secs(1)),
        AdaptiveRateLimitResult::Allowed
    );
    // この時点で新窓の 5 回目に達したので次は厳格拒否
    assert_eq!(
        limiter.check_and_consume_at("win", 5, window, t_after_win + Duration::from_secs(1)),
        AdaptiveRateLimitResult::RejectedStrict
    );

    // しきい値 0 に変更するとペナルティ中ユーザーも即座に解除される
    assert_eq!(
        limiter.check_and_consume_at("win", 0, window, t_after_win + Duration::from_secs(2)),
        AdaptiveRateLimitResult::Allowed
    );
    for _ in 0..7 {
        assert_eq!(
            limiter.check_and_consume_at("win", 0, window, t_after_win + Duration::from_secs(2)),
            AdaptiveRateLimitResult::Allowed
        );
    }

    // しきい値未満のカウントも無効化時に捨て、再開後の最初の操作から新しい窓を数える。
    for (threshold, elapsed) in [(2, 0), (0, 10), (2, 590), (2, 620)] {
        assert_eq!(
            limiter.check_and_consume_at("partial", threshold, window, t0 + Duration::from_secs(elapsed)),
            AdaptiveRateLimitResult::Allowed
        );
    }
    assert_eq!(
        limiter.check_and_consume_at("partial", 2, window, t0 + Duration::from_secs(620)),
        AdaptiveRateLimitResult::RejectedStrict
    );

    // cleanup_stale(Duration::ZERO, window) でも現在時刻ベースの有効窓・ペナルティ中エントリは保護される
    let live_limiter = AdaptiveRateLimiter::new_for_test(
        8.0,
        8.0,
        2.0,
        1.0,
        Duration::from_secs(300),
    );
    assert_eq!(
        live_limiter.check_and_consume("keep", 2, Duration::from_secs(600)),
        AdaptiveRateLimitResult::Allowed
    );
    live_limiter.cleanup_stale(Duration::ZERO, Duration::from_secs(600));
    assert_eq!(live_limiter.table.entry_count.load(Ordering::Relaxed), 1);
    // 2 回目でペナルティに入り、cleanup_stale 後も保持される
    assert_eq!(
        live_limiter.check_and_consume("keep", 2, Duration::from_secs(600)),
        AdaptiveRateLimitResult::Allowed
    );
    live_limiter.cleanup_stale(Duration::ZERO, Duration::from_secs(600));
    assert_eq!(live_limiter.table.entry_count.load(Ordering::Relaxed), 1);
    assert_eq!(
        live_limiter.check_and_consume("keep", 2, Duration::from_secs(600)),
        AdaptiveRateLimitResult::RejectedStrict
    );
}

#[test]
fn is_valid_ws_origin_requires_origin_header_even_in_dev_mode() {
    let mut missing_origin = HeaderMap::new();
    missing_origin.insert(header::HOST, HeaderValue::from_static("game.example.com"));
    missing_origin.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
    assert!(
        !is_valid_ws_origin(&missing_origin, &[], true, false, false),
        "dev_mode=true でも Origin ヘッダ欠落の WS 接続は拒否されるべきです"
    );

    let mut same_origin = HeaderMap::new();
    same_origin.insert(header::HOST, HeaderValue::from_static("game.example.com"));
    same_origin.insert(header::ORIGIN, HeaderValue::from_static("https://game.example.com"));
    same_origin.insert("x-forwarded-proto", HeaderValue::from_static("https"));
    assert!(is_valid_ws_origin(&same_origin, &[], false, true, true));

    let mut cross_origin = HeaderMap::new();
    cross_origin.insert(header::HOST, HeaderValue::from_static("game.example.com"));
    cross_origin.insert(header::ORIGIN, HeaderValue::from_static("https://evil.example.net"));
    assert!(!is_valid_ws_origin(&cross_origin, &[], false, false, false));

    let allowed = vec!["https://allowed.example.org".to_string()];
    let mut allowed_hdr = HeaderMap::new();
    allowed_hdr.insert(header::HOST, HeaderValue::from_static("game.example.com"));
    allowed_hdr.insert(
        header::ORIGIN,
        HeaderValue::from_static("https://allowed.example.org"),
    );
    assert!(is_valid_ws_origin(&allowed_hdr, &allowed, false, false, false));
}

#[test]
fn extract_client_ip_supports_cf_connecting_ip_and_fallback() {
    use crate::config::{IpNet, ProxyIpHeader};

    let mut cfg = make_proxy_test_config(true, vec![IpNet::parse("127.0.0.1/32").unwrap()]);
    cfg.proxy_ip_header = ProxyIpHeader::CfConnectingIp;
    let trusted_addr: SocketAddr = "127.0.0.1:443".parse().unwrap();

    let mut v4_headers = HeaderMap::new();
    v4_headers.insert("cf-connecting-ip", HeaderValue::from_static("203.0.113.42"));
    assert_eq!(
        extract_client_ip_with_fallback_flag(trusted_addr, &v4_headers, &cfg),
        ("203.0.113.42".to_string(), false)
    );

    // IPv6 は /64 プレフィックスへ正規化される
    let mut v6_headers = HeaderMap::new();
    v6_headers.insert(
        "cf-connecting-ip",
        HeaderValue::from_static("2001:db8:1234:5678::99"),
    );
    assert_eq!(
        extract_client_ip_with_fallback_flag(trusted_addr, &v6_headers, &cfg),
        ("2001:db8:1234:5678::/64".to_string(), false)
    );

    // 欠落時はプロキシ自身の IP + fallback=true
    let empty = HeaderMap::new();
    assert_eq!(
        extract_client_ip_with_fallback_flag(trusted_addr, &empty, &cfg),
        ("127.0.0.1".to_string(), true)
    );
}

#[test]
fn rate_limiter_remove_key_and_delimited_value_clears_exact_matches_only() {
    let limiter = RateLimiter::with_burst(2.0, 2.0 / 300.0);
    assert!(limiter.check_and_consume("127.0.0.1|alice"));
    assert!(limiter.check_and_consume("127.0.0.1|alice"));
    assert!(!limiter.check_and_consume("127.0.0.1|alice"));
    assert!(limiter.check_and_consume("10.0.0.2|alice"));
    assert!(limiter.check_and_consume("10.0.0.2|alice"));
    assert!(!limiter.check_and_consume("10.0.0.2|alice"));
    assert!(limiter.check_and_consume("127.0.0.1|bob"));
    assert!(limiter.check_and_consume("127.0.0.1|bob"));
    assert!(!limiter.check_and_consume("127.0.0.1|bob"));
    // 末尾が "|alice" でもユーザー名全体が異なる別名
    assert!(limiter.check_and_consume("127.0.0.1|foo|alice"));
    assert!(limiter.check_and_consume("127.0.0.1|foo|alice"));
    assert!(!limiter.check_and_consume("127.0.0.1|foo|alice"));
    assert_eq!(limiter.entry_count_for_test(), 4);

    // ユーザー名部分の完全一致削除で alice のみ解除され、似た末尾の別名は残ること
    limiter.remove_keys_with_delimited_value('|', "alice");
    assert_eq!(limiter.entry_count_for_test(), 2);
    assert!(limiter.check_and_consume("127.0.0.1|alice"));
    assert!(limiter.check_and_consume("10.0.0.2|alice"));
    assert!(!limiter.check_and_consume("127.0.0.1|bob"));
    assert!(
        !limiter.check_and_consume("127.0.0.1|foo|alice"),
        "末尾が似ていても別名の枠は残るべき"
    );

    // 個別削除で bob のエントリが解除され、空文字列は無操作であること
    limiter.remove_keys_with_delimited_value('|', "");
    assert_eq!(limiter.entry_count_for_test(), 4);
    assert!(limiter.remove_key("127.0.0.1|bob"));
    assert!(!limiter.remove_key("127.0.0.1|bob"));
    assert_eq!(limiter.entry_count_for_test(), 3);
    assert!(limiter.check_and_consume("127.0.0.1|bob"));
}

#[test]
fn extract_client_ip_exact_preserves_ipv6_and_user_agent_sanitizes() {
    use crate::config::{IpNet, ProxyIpHeader};

    let mut cfg = make_proxy_test_config(true, vec![IpNet::parse("127.0.0.1/32").unwrap()]);
    cfg.proxy_ip_header = ProxyIpHeader::XForwardedFor;
    let trusted_addr: SocketAddr = "127.0.0.1:443".parse().unwrap();

    let mut headers = HeaderMap::new();
    headers.insert(
        "x-forwarded-for",
        HeaderValue::from_static("2001:db8:1234:5678::99"),
    );
    // レート制限用は /64 に正規化されるが、exact は正確なアドレスを返す
    assert_eq!(
        extract_client_ip_with_config(trusted_addr, &headers, &cfg),
        "2001:db8:1234:5678::/64"
    );
    assert_eq!(
        extract_client_ip_exact(trusted_addr, &headers, &cfg).unwrap(),
        "2001:db8:1234:5678::99"
    );

    // User-Agent の制御文字除去・トリム・512文字上限・空文字処理
    let mut ua_headers = HeaderMap::new();
    ua_headers.insert(
        header::USER_AGENT,
        HeaderValue::from_static("  Mozilla/5.0 (Windows NT 10.0)  "),
    );
    assert_eq!(
        extract_user_agent(&ua_headers).as_deref(),
        Some("Mozilla/5.0 (Windows NT 10.0)")
    );

    let long_ua = "a".repeat(600);
    let mut long_headers = HeaderMap::new();
    long_headers.insert(header::USER_AGENT, HeaderValue::from_str(&long_ua).unwrap());
    assert_eq!(extract_user_agent(&long_headers).unwrap().len(), 512);

    let mut empty_headers = HeaderMap::new();
    empty_headers.insert(header::USER_AGENT, HeaderValue::from_static("   "));
    assert_eq!(extract_user_agent(&empty_headers), None);
}

#[test]
fn extract_user_agent_appends_android_client_hints_safely() {
    let reduced_ua = "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36";

    // バージョン・機種名の両方あり（末尾 .0 正規化あり）
    let mut both = HeaderMap::new();
    both.insert(header::USER_AGENT, HeaderValue::from_static(reduced_ua));
    both.insert("sec-ch-ua-platform", HeaderValue::from_static("\"Android\""));
    both.insert(
        "sec-ch-ua-platform-version",
        HeaderValue::from_static("\"14.0.0\""),
    );
    both.insert("sec-ch-ua-model", HeaderValue::from_static("\"Pixel 8\""));
    assert_eq!(
        extract_user_agent(&both).as_deref(),
        Some(format!("{reduced_ua} [CH: Android 14; Pixel 8]").as_str())
    );

    // バージョンのみ（マイナーバージョン保持）
    let mut ver_only = HeaderMap::new();
    ver_only.insert(header::USER_AGENT, HeaderValue::from_static(reduced_ua));
    ver_only.insert("sec-ch-ua-platform", HeaderValue::from_static("\"Android\""));
    ver_only.insert(
        "sec-ch-ua-platform-version",
        HeaderValue::from_static("\"14.1.0\""),
    );
    ver_only.insert("sec-ch-ua-model", HeaderValue::from_static("\"\""));
    assert_eq!(
        extract_user_agent(&ver_only).as_deref(),
        Some(format!("{reduced_ua} [CH: Android 14.1]").as_str())
    );

    // 機種名のみ（"0.0.0" は無効バージョンとして無視、角括弧除去）
    let mut model_only = HeaderMap::new();
    model_only.insert(header::USER_AGENT, HeaderValue::from_static(reduced_ua));
    model_only.insert("sec-ch-ua-platform", HeaderValue::from_static("\"Android\""));
    model_only.insert(
        "sec-ch-ua-platform-version",
        HeaderValue::from_static("\"0.0.0\""),
    );
    model_only.insert(
        "sec-ch-ua-model",
        HeaderValue::from_static("\"SC-51D [test]\""),
    );
    assert_eq!(
        extract_user_agent(&model_only).as_deref(),
        Some(format!("{reduced_ua} [CH: Android; SC-51D test]").as_str())
    );

    // 非 Android（Windows）では Client Hints を付記しない
    let mut win_headers = HeaderMap::new();
    win_headers.insert(
        header::USER_AGENT,
        HeaderValue::from_static("Mozilla/5.0 (Windows NT 10.0) Chrome/131.0"),
    );
    win_headers.insert("sec-ch-ua-platform", HeaderValue::from_static("\"Windows\""));
    win_headers.insert(
        "sec-ch-ua-platform-version",
        HeaderValue::from_static("\"15.0.0\""),
    );
    assert_eq!(
        extract_user_agent(&win_headers).as_deref(),
        Some("Mozilla/5.0 (Windows NT 10.0) Chrome/131.0")
    );

    // 512 文字超の UA でもサフィックスが末尾に保持され合計 512 文字以内に収まる
    let long_ua = format!("Mozilla/5.0 (Linux; Android 10; K) {}", "x".repeat(600));
    let mut long_android = HeaderMap::new();
    long_android.insert(header::USER_AGENT, HeaderValue::from_str(&long_ua).unwrap());
    long_android.insert("sec-ch-ua-platform", HeaderValue::from_static("\"Android\""));
    long_android.insert(
        "sec-ch-ua-platform-version",
        HeaderValue::from_static("\"15.0.0\""),
    );
    long_android.insert("sec-ch-ua-model", HeaderValue::from_static("\"Pixel 9\""));
    let extracted = extract_user_agent(&long_android).unwrap();
    assert_eq!(extracted.chars().count(), 512);
    assert!(extracted.ends_with(" [CH: Android 15; Pixel 9]"));
}

#[test]
fn extract_and_normalize_recorded_ip_treats_loopback_as_unrecorded() {
    let cfg = make_proxy_test_config(false, vec![]);
    let proxy = make_proxy_test_config(true, vec![crate::config::IpNet::parse("10.0.0.0/8").unwrap()]);
    let addr = "10.1.2.3:1234".parse().unwrap();
    assert_eq!(extract_client_ip_exact(addr, &HeaderMap::new(), &proxy), None);
    assert_eq!(extract_recorded_client_ip(addr, &HeaderMap::new(), &proxy), None);
    let loopback_v4: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let loopback_v6: SocketAddr = "[::1]:12345".parse().unwrap();
    let global_addr: SocketAddr = "203.0.113.10:12345".parse().unwrap();

    assert_eq!(
        extract_recorded_client_ip(loopback_v4, &HeaderMap::new(), &cfg),
        None
    );
    assert_eq!(
        extract_recorded_client_ip(loopback_v6, &HeaderMap::new(), &cfg),
        None
    );
    assert_eq!(
        extract_recorded_client_ip(global_addr, &HeaderMap::new(), &cfg).as_deref(),
        Some("203.0.113.10")
    );
    assert_eq!(normalize_recorded_ip(Some("127.0.0.1".to_string())), None);
    assert_eq!(normalize_recorded_ip(Some("::1".to_string())), None);
    assert_eq!(normalize_recorded_ip(Some(String::new())), None);
    assert_eq!(
        normalize_recorded_ip(Some("198.51.100.20".to_string())).as_deref(),
        Some("198.51.100.20")
    );
}

#[test]
fn rate_limiter_and_adaptive_limiter_clear_resets_all_entries() {
    let limiter = RateLimiter::with_burst(1.0, 0.0);
    assert!(limiter.check_and_consume("1"));
    assert!(!limiter.check_and_consume("1"));
    assert_eq!(limiter.entry_count_for_test(), 1);
    limiter.clear();
    assert_eq!(limiter.entry_count_for_test(), 0);
    assert!(limiter.check_and_consume("1"));

    let adaptive = AdaptiveRateLimiter::new_for_test(1.0, 0.0, 1.0, 0.0, Duration::from_secs(60));
    assert_eq!(
        adaptive.check_and_consume("1", 1, Duration::from_secs(60)),
        AdaptiveRateLimitResult::Allowed
    );
    assert_ne!(
        adaptive.check_and_consume("1", 1, Duration::from_secs(60)),
        AdaptiveRateLimitResult::Allowed
    );
    adaptive.clear();
    assert_eq!(
        adaptive.check_and_consume("1", 1, Duration::from_secs(60)),
        AdaptiveRateLimitResult::Allowed
    );
}
