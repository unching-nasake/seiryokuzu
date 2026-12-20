use super::*;
use crate::config::Config;
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes128Gcm, Nonce};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::Utc;
use hkdf::Hkdf;
use p256::ecdh::diffie_hellman;
use p256::elliptic_curve::rand_core::{OsRng, RngCore};
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::{PublicKey, SecretKey};
use reqwest::dns::{Name, Resolve};
use sha2::Sha256;
use std::collections::VecDeque;
use std::net::Ipv6Addr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, watch, Semaphore};
use p256::ecdsa::signature::Verifier;
use p256::ecdsa::{Signature, VerifyingKey};
use std::path::PathBuf;

fn test_config() -> Config {
    Config {
        bind_addr: "127.0.0.1:3000".into(),
        db_path: PathBuf::from(":memory:"),
        static_dir: PathBuf::from("."),
        dev_mode: false,
        map_seed: None,
        admin_id: "admin".into(),
        admin_password: None,
        trust_proxy: false,
        trusted_proxies: crate::config::default_loopback_proxies(),
        proxy_ip_header: crate::config::ProxyIpHeader::Auto,
        proxy_trusted_hops: 1,
        cookie_secure: false,
        allowed_origins: Vec::new(),
        db_synchronous_full: false,
        backup_dir: PathBuf::from("."),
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
fn rfc8291_aes128gcm_encrypt_roundtrip_matches_plaintext() {
    let ua_secret = SecretKey::random(&mut OsRng);
    let ua_pub_b64 =
        URL_SAFE_NO_PAD.encode(ua_secret.public_key().to_encoded_point(false).as_bytes());
    let mut auth_secret = [0u8; 16];
    OsRng.fill_bytes(&mut auth_secret);
    let auth_b64 = URL_SAFE_NO_PAD.encode(auth_secret);

    let plaintext =
        r#"{"title":"開戦！","body":"テスト勢力が宣戦布告しました","tag":"war-1"}"#.as_bytes();
    let encrypted = encrypt_web_push_payload(plaintext, &ua_pub_b64, &auth_b64).unwrap();

    // ヘッダ解析: salt(16) || rs(4) || idlen(1) || as_pub(65) || ciphertext
    assert!(encrypted.len() > 86);
    let salt = &encrypted[0..16];
    let rs = u32::from_be_bytes(encrypted[16..20].try_into().unwrap());
    assert_eq!(rs, 4096);
    let idlen = encrypted[20] as usize;
    assert_eq!(idlen, 65);
    let as_pub_bytes = &encrypted[21..86];
    let ciphertext = &encrypted[86..];

    let as_pub = PublicKey::from_sec1_bytes(as_pub_bytes).unwrap();
    let ua_pub_bytes = ua_secret.public_key().to_encoded_point(false);
    let shared = diffie_hellman(ua_secret.to_nonzero_scalar(), as_pub.as_affine());

    let mut key_info = Vec::new();
    key_info.extend_from_slice(b"WebPush: info\0");
    key_info.extend_from_slice(ua_pub_bytes.as_bytes());
    key_info.extend_from_slice(as_pub_bytes);

    let hkdf_auth = Hkdf::<Sha256>::new(Some(&auth_secret), shared.raw_secret_bytes());
    let mut ikm = [0u8; 32];
    hkdf_auth.expand(&key_info, &mut ikm).unwrap();

    let hkdf_payload = Hkdf::<Sha256>::new(Some(salt), &ikm);
    let mut cek = [0u8; 16];
    hkdf_payload
        .expand(b"Content-Encoding: aes128gcm\0", &mut cek)
        .unwrap();
    let mut nonce = [0u8; 12];
    hkdf_payload
        .expand(b"Content-Encoding: nonce\0", &mut nonce)
        .unwrap();

    let cipher = Aes128Gcm::new_from_slice(&cek).unwrap();
    let decrypted_padded = cipher.decrypt(Nonce::from_slice(&nonce), ciphertext).unwrap();
    assert_eq!(decrypted_padded.last(), Some(&0x02));
    assert_eq!(&decrypted_padded[..decrypted_padded.len() - 1], plaintext);
}

#[test]
fn rfc8292_vapid_jwt_signature_verifies_and_contains_expected_claims() {
    let secret = SecretKey::random(&mut OsRng);
    let pub_b64 =
        URL_SAFE_NO_PAD.encode(secret.public_key().to_encoded_point(false).as_bytes());
    let vapid = VapidKeys {
        public_key_b64: pub_b64.clone(),
        signing_key: SigningKey::from(&secret),
        subject: "mailto:admin@example.com".to_string(),
    };

    let header_val = build_vapid_auth_header(
        &vapid,
        "https://fcm.googleapis.com/fcm/send/abc123",
        1_700_000_000,
    )
    .unwrap();
    let rest = header_val.strip_prefix("vapid t=").unwrap();
    let (jwt, key_part) = rest.split_once(", k=").unwrap();
    assert_eq!(key_part, pub_b64);

    let parts: Vec<&str> = jwt.split('.').collect();
    assert_eq!(parts.len(), 3);
    let signing_input = format!("{}.{}", parts[0], parts[1]);
    let sig_bytes = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
    let sig = Signature::from_slice(&sig_bytes).unwrap();
    let vk = VerifyingKey::from(&secret.public_key());
    vk.verify(signing_input.as_bytes(), &sig).unwrap();

    let claims: serde_json::Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
    assert_eq!(claims["aud"], "https://fcm.googleapis.com");
    assert_eq!(claims["sub"], "mailto:admin@example.com");
    assert_eq!(claims["exp"], 1_700_000_000 + 12 * 3600);
}

#[test]
fn push_endpoint_must_still_fit_after_url_normalization() {
    let base = "https://fcm.googleapis.com/";
    let max = format!("{base}{}", "a".repeat(MAX_PUSH_ENDPOINT_LEN - base.len()));
    assert_eq!(validate_push_endpoint(&max).unwrap(), max);
    let expanded = format!("{base}{}", "あ".repeat(120));
    assert!(expanded.len() < MAX_PUSH_ENDPOINT_LEN);
    assert!(validate_push_endpoint(&expanded).is_err());
}

#[test]
fn ssrf_validation_rejects_non_https_and_private_endpoints() {
    assert!(validate_push_endpoint("https://fcm.googleapis.com/fcm/send/xyz").is_ok());
    assert!(validate_push_endpoint("https://updates.push.services.mozilla.com/wpush/v2/abc").is_ok());
    assert!(validate_push_endpoint("https://web.push.apple.com/QAbc").is_ok());
    assert!(validate_push_endpoint("https://wns2-par02p.notify.windows.com/w/?token=x").is_ok());
    assert!(validate_push_endpoint("https://attacker.example/push").is_err());
    assert!(validate_push_endpoint("https://evilpush.apple.com/push").is_err());
    assert!(validate_push_endpoint_with_allowlist(
        "https://sub.custom-push.example/send/1",
        &[".custom-push.example".to_string()],
    )
    .is_ok());
    assert!(validate_push_endpoint("http://fcm.googleapis.com/fcm/send/xyz").is_err());
    assert!(validate_push_endpoint("https://127.0.0.1/push").is_err());
    assert!(validate_push_endpoint("https://[::1]/push").is_err());
    assert!(validate_push_endpoint("https://localhost/push").is_err());
    assert!(validate_push_endpoint("https://push.local/push").is_err());
    assert!(validate_push_endpoint("https://push.internal/push").is_err());
    assert!(validate_push_endpoint("https://localhost./push").is_err());
    assert!(validate_push_endpoint("https://foo.local./push").is_err());
    assert!(validate_push_endpoint("https://meta.internal./push").is_err());
    assert!(validate_push_endpoint("https://fcm.googleapis.com:8443/push").is_err());
    assert!(validate_push_endpoint("https://user:pass@fcm.googleapis.com/push").is_err());

    assert!(!is_public_ip("127.0.0.1".parse().unwrap()));
    assert!(!is_public_ip("10.0.0.1".parse().unwrap()));
    assert!(!is_public_ip("172.16.0.1".parse().unwrap()));
    assert!(!is_public_ip("192.168.1.1".parse().unwrap()));
    assert!(!is_public_ip("169.254.169.254".parse().unwrap()));
    assert!(!is_public_ip("100.64.0.1".parse().unwrap()));
    assert!(!is_public_ip("::1".parse().unwrap()));
    assert!(!is_public_ip("fc00::1".parse().unwrap()));
    assert!(!is_public_ip("fe80::1".parse().unwrap()));
    assert!(!is_public_ip("::ffff:10.0.0.1".parse().unwrap()));
    assert!(is_public_ip("8.8.8.8".parse().unwrap()));
    assert!(is_public_ip("2606:4700:4700::1111".parse().unwrap()));
}

#[tokio::test]
async fn vapid_contact_requires_a_real_uri_and_keeps_invalid_settings_out_of_debug_logs() {
    let pool = crate::db::init_memory_db().await.unwrap();
    let mut cfg = test_config();
    for value in [
        "mailto:", "mailto:no-address", "mailto:@example.com", "mailto:mail@",
        "mailto:one two@example.com", "https://", "https:///contact", "https://user:pass@example.com",
        "https://user@example.com", "http://example.com", "https://example.com/\nprivate",
    ] {
        cfg.vapid_subject = Some(value.into());
        let keys = ensure_vapid_keys(&pool, &cfg).await.unwrap();
        assert_eq!(keys.subject, DEFAULT_VAPID_SUBJECT);
    }
    for value in ["mailto:admin+game@example.com", "mailto:mail@example.com?subject=web%20push",
        "https://game.example.com", "https://example.com/contact"] {
        cfg.vapid_subject = Some(value.into());
        let keys = ensure_vapid_keys(&pool, &cfg).await.unwrap();
        assert_eq!(keys.subject, value);
        assert!(!format!("{keys:?}").contains(value));
    }
    cfg.vapid_subject = Some("invalid-vapid-contact".into());
    assert!(!format!("{cfg:?}").contains("invalid-vapid-contact"));
}

#[tokio::test]
async fn ensure_vapid_keys_generates_persists_and_respects_env_override() {
    let pool = crate::db::init_memory_db().await.unwrap();
    let cfg = test_config();

    // 1) 初回は自動生成して DB に保存
    let k1 = ensure_vapid_keys(&pool, &cfg).await.unwrap();
    // 2) 2回目は DB から同じ鍵ペアを復元
    let k2 = ensure_vapid_keys(&pool, &cfg).await.unwrap();
    assert_eq!(k1.public_key_b64, k2.public_key_b64);

    // 3) 環境変数上書き時は DB よりも環境変数を優先
    let env_secret = SecretKey::random(&mut OsRng);
    let env_priv_b64 = URL_SAFE_NO_PAD.encode(env_secret.to_bytes());
    let env_pub_b64 =
        URL_SAFE_NO_PAD.encode(env_secret.public_key().to_encoded_point(false).as_bytes());
    let mut cfg_override = test_config();
    cfg_override.vapid_private_key = Some(env_priv_b64.clone());
    cfg_override.vapid_public_key = Some(env_pub_b64.clone());
    cfg_override.vapid_subject = Some("https://game.example.com".into());

    let k3 = ensure_vapid_keys(&pool, &cfg_override).await.unwrap();
    assert_eq!(k3.public_key_b64, env_pub_b64);
    assert_eq!(k3.subject, "https://game.example.com");

    // 4) 環境変数の公開鍵・秘密鍵ペア不一致はエラー
    let mut cfg_mismatch = cfg_override;
    cfg_mismatch.vapid_public_key = Some(k1.public_key_b64);
    assert!(ensure_vapid_keys(&pool, &cfg_mismatch).await.is_err());

    // 5) 環境変数で公開鍵のみ設定・秘密鍵未設定もエラー
    let mut cfg_pub_only = test_config();
    cfg_pub_only.vapid_public_key = Some(env_pub_b64);
    assert!(ensure_vapid_keys(&pool, &cfg_pub_only).await.is_err());
}

#[tokio::test]
async fn shutdown_closes_intake_and_bounds_pending_and_in_flight_subscription_queries() {
    let pool = crate::db::init_memory_db().await.unwrap();
    let vapid = ensure_vapid_keys(&pool, &test_config()).await.unwrap();
    // 唯一の接続を占有し、購読一覧の取得をプール待ちにする。
    let _held = pool.acquire().await.unwrap();
    tokio::time::pause();
    for already_stopping in [true, false] {
        let (tx, rx) = mpsc::channel(2);
        let (shutdown_tx, shutdown_rx) = watch::channel(already_stopping);
        let job = PushDispatchJob {
            generation: Default::default(),
            user_ids: vec![1],
            payload: PushPayload {
                title: "t".into(), body: "b".into(), tag: "tag".into(),
                kind: "system".into(), url: "/".into(),
            },
            ttl_secs: 60,
            urgency: "normal",
        };
        tx.try_send(job.clone()).unwrap();
        tx.try_send(job.clone()).unwrap();
        let worker = run_push_worker(
            pool.clone(), vapid.clone(), Vec::new(),
            Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)), rx, shutdown_rx,
        );
        tokio::pin!(worker);
        assert!(futures_util::poll!(&mut worker).is_pending());
        assert_eq!(tx.capacity(), 1);
        if !already_stopping {
            shutdown_tx.send(true).unwrap();
        }
        let start = tokio::time::Instant::now();
        // 1件はDB接続待ち、もう1件は受付済み。空き枠があっても停止検知後は拒否する。
        assert!(futures_util::poll!(&mut worker).is_pending());
        assert!(matches!(tx.try_send(job), Err(mpsc::error::TrySendError::Closed(_))));
        tokio::time::timeout(PUSH_SHUTDOWN_DRAIN_TIMEOUT + Duration::from_millis(50), worker)
            .await.expect("購読一覧の取得が停止猶予を超えて待機しました");
        assert!(start.elapsed() >= PUSH_SHUTDOWN_DRAIN_TIMEOUT);
    }
}

#[tokio::test]
async fn run_push_worker_drains_pending_jobs_and_waits_for_tasks_on_shutdown() {
    let pool = crate::db::init_memory_db().await.unwrap();
    let vapid = ensure_vapid_keys(&pool, &test_config()).await.unwrap();
    let now_str = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'push_u', 'h', 30, 0, ?)",
    )
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();
    // ローカル無効エンドポイントはネットワーク通信なしで即時 Gone 扱いとなり DB 削除まで完走する
    sqlx::query(
        "INSERT INTO push_subscriptions (user_id, endpoint, p256dh, auth, created_at, updated_at) VALUES (1, 'https://localhost/push', 'dummy', 'dummy', ?1, ?2), (1, 'https://custom.example/push', 'dummy', 'dummy', ?1, ?2)",
    )
    .bind(&now_str)
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();

    let (tx, rx) = mpsc::channel(16);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let sent_count = Arc::new(AtomicU64::new(0));
    let failed_count = Arc::new(AtomicU64::new(0));

    tx.send(PushDispatchJob {
        generation: Default::default(),
        user_ids: vec![1],
        payload: PushPayload {
            title: "テスト".into(),
            body: "本文".into(),
            tag: "test-1".into(),
            kind: "system".into(),
            url: "/".into(),
        },
        ttl_secs: 60,
        urgency: "normal",
    })
    .await
    .unwrap();
    // ジョブ投入直後にシャットダウンしてもドレインと JoinSet 待機で DB 削除まで完了すること
    let _ = shutdown_tx.send(true);

    let worker_fut = run_push_worker(
        pool.clone(),
        vapid,
        Vec::new(),
        Arc::clone(&sent_count),
        Arc::clone(&failed_count),
        rx,
        shutdown_rx,
    );
    tokio::time::timeout(Duration::from_secs(2), worker_fut)
        .await
        .expect("Web Push ワーカーがシャットダウンタイムアウト以内に終了するべきです");

    let remaining: Vec<String> =
        sqlx::query_scalar("SELECT endpoint FROM push_subscriptions WHERE user_id = 1")
            .fetch_all(&pool)
            .await
            .unwrap();
    // 不正 URL の削除は完了し、許可設定から外れた購読だけが残る。
    assert_eq!(remaining, ["https://custom.example/push"]);
}

#[test]
fn is_public_ipv6_rejects_special_purpose_and_transition_ranges() {
    let blocked = [
        "64:ff9b::192.0.2.1",
        "64:ff9b:1::1",
        "fec0::1",
        "::192.0.2.1",
        "::ffff:0:192.0.2.1",
        "2002:c000:0201::1",
        "2001::1",
        "2001:2::1",
        "100::1",
        "3fff::1",
        "4000::1",
    ];
    for s in blocked {
        let ip: Ipv6Addr = s.parse().unwrap();
        assert!(!is_public_ipv6(ip), "{} は非公開として拒否されるべき", s);
    }
    let allowed: Ipv6Addr = "2001:4860:4860::8888".parse().unwrap();
    assert!(is_public_ipv6(allowed));
}

#[test]
fn validate_push_keys_rejects_invalid_p256_point_and_auth_len() {
    let valid_secret = SecretKey::random(&mut OsRng);
    let valid_pub_b64 =
        URL_SAFE_NO_PAD.encode(valid_secret.public_key().to_encoded_point(false).as_bytes());
    let valid_auth_b64 = URL_SAFE_NO_PAD.encode([7u8; 16]);
    assert!(validate_push_keys(&valid_pub_b64, &valid_auth_b64).is_ok());

    let invalid_point = URL_SAFE_NO_PAD.encode([0x04u8; 65]);
    assert!(validate_push_keys(&invalid_point, &valid_auth_b64).is_err());

    let short_pub = URL_SAFE_NO_PAD.encode([0x04u8; 64]);
    assert!(validate_push_keys(&short_pub, &valid_auth_b64).is_err());

    let short_auth = URL_SAFE_NO_PAD.encode([7u8; 15]);
    assert!(validate_push_keys(&valid_pub_b64, &short_auth).is_err());
}

#[test]
fn push_host_controls_enforces_per_host_concurrency_and_backoff() {
    let controls = PushHostControls::new();
    let fcm = controls.get_host_semaphore("fcm.googleapis.com");
    assert_eq!(fcm.available_permits(), 8);
    assert_eq!(controls.get_host_semaphore("other.example").available_permits(), 4);
    let slow_sem = controls.get_host_semaphore("slow.push.example");
    let mut permits = Vec::new();
    for _ in 0..PUSH_MAX_HOST_CONCURRENCY {
        permits.push(slow_sem.clone().try_acquire_owned().unwrap());
    }
    assert!(
        slow_sem.try_acquire_owned().is_err(),
        "同一ホスト上限超過時は追加許可を即取得できないべき"
    );
    assert!(
        controls
            .get_host_semaphore("other.push.example")
            .try_acquire_owned()
            .is_ok(),
        "別ホストは影響を受けないべき"
    );
    drop(permits);

    for _ in 0..PUSH_HOST_FAILURE_THRESHOLD {
        controls.record_outcome(
            "slow.push.example",
            PushSendOutcome::PermanentClientError,
        );
    }
    assert!(
        !controls.is_backed_off("slow.push.example"),
        "個別購読の 4xx エラーではホスト全体バックオフに入らないべき"
    );

    for _ in 0..PUSH_HOST_FAILURE_THRESHOLD {
        controls.record_outcome("slow.push.example", PushSendOutcome::TransientFailure);
    }
    assert!(
        controls.is_backed_off("slow.push.example"),
        "連続失敗後はバックオフ期間中と判定されるべき"
    );
    controls.record_outcome("slow.push.example", PushSendOutcome::Sent);
    assert!(!controls.is_backed_off("slow.push.example"));
}

#[test]
fn push_send_error_log_omits_subscription_url() {
    #[derive(Clone, Default)]
    struct Log(Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Log {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let url = url::Url::parse("https://push.example/private-subscription").unwrap();
    let err = reqwest::Client::new()
        .post("invalid")
        .build()
        .unwrap_err()
        .with_url(url);
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::with_default(subscriber, || worker::log_push_send_error(&err));
    let output = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(output.contains("builder"));
    assert!(!output.contains("push.example"));
    assert!(!output.contains("private-subscription"));
}

#[test]
fn push_retries_only_explicit_refusals_with_short_delays() {
    use reqwest::StatusCode as Status;
    let now = "1994-11-06T08:49:33Z".parse::<chrono::DateTime<Utc>>().unwrap();
    let delay = |status, value: Option<&str>| {
        let header = value.map(|v| reqwest::header::HeaderValue::from_str(v).unwrap());
        worker::push_retry_delay(status, header.as_ref(), now)
    };
    for status in [Status::CREATED, Status::FOUND, Status::BAD_REQUEST, Status::UNAUTHORIZED,
        Status::NOT_FOUND, Status::GONE, Status::INTERNAL_SERVER_ERROR, Status::GATEWAY_TIMEOUT] {
        assert_eq!(delay(status, Some("1")), None);
    }
    assert_eq!(delay(Status::REQUEST_TIMEOUT, None), Some(Duration::from_secs(1)));
    assert_eq!(delay(Status::SERVICE_UNAVAILABLE, None), Some(Duration::from_secs(1)));
    assert_eq!(delay(Status::TOO_MANY_REQUESTS, None), None);
    for raw in ["", "-1", "6", "bad", "18446744073709551616"] {
        assert_eq!(delay(Status::TOO_MANY_REQUESTS, Some(raw)), None);
    }
    assert_eq!(delay(Status::TOO_MANY_REQUESTS, Some("0")), Some(Duration::from_secs(1)));
    assert_eq!(delay(Status::TOO_MANY_REQUESTS, Some("5")), Some(Duration::from_secs(5)));
    assert_eq!(
        delay(Status::SERVICE_UNAVAILABLE, Some("Sun, 06 Nov 1994 08:49:37 GMT")),
        Some(Duration::from_secs(4)),
    );
}

#[tokio::test(start_paused = true)]
async fn push_retries_once_within_ttl_and_rechecks_the_recipient() {
    for last in [Some(PushSendOutcome::Sent), Some(PushSendOutcome::TransientFailure), None] {
        let (_tx, rx) = watch::channel(false);
        let start = tokio::time::Instant::now();
        let mut attempts = Vec::new();
        let result = worker::deliver_push(60, Some(rx), |ttl, _| {
            attempts.push(ttl);
            if attempts.len() > 1 && last != Some(PushSendOutcome::TransientFailure) {
                // None は待機中に解除済み、または別の購読に入れ替わった場合。
                return std::future::ready(last.map(worker::PushAttempt::from));
            }
            std::future::ready(Some(worker::PushAttempt {
                outcome: PushSendOutcome::TransientFailure,
                retry_after: Some(Duration::from_secs(2)),
            }))
        }).await;
        assert_eq!(result, last);
        assert_eq!(attempts, [60, 58]);
        assert_eq!(start.elapsed(), Duration::from_secs(2));
    }
}

#[tokio::test(start_paused = true)]
async fn push_skips_retry_when_stopping_or_out_of_time() {
    for (stop, ttl) in [(Some(false), 1), (Some(true), 60), (None, 60)] {
        let (tx, rx) = watch::channel(false);
        let start = tokio::time::Instant::now();
        let mut calls = 0;
        let result = worker::deliver_push(ttl, stop.map(|_| rx), |_, _| {
            calls += 1;
            if stop == Some(true) {
                tx.send(true).unwrap();
            }
            std::future::ready(Some(worker::PushAttempt {
                outcome: PushSendOutcome::TransientFailure,
                retry_after: Some(Duration::from_secs(1)),
            }))
        }).await;
        assert_eq!(calls, 1);
        assert_eq!(result, Some(PushSendOutcome::TransientFailure));
        assert_eq!(start.elapsed(), Duration::ZERO);
    }
}

#[tokio::test(start_paused = true)]
async fn push_host_counts_failures_from_scratch_after_backoff() {
    let controls = PushHostControls::new();
    let host = "slow.push.example";
    for _ in 0..PUSH_HOST_FAILURE_THRESHOLD {
        controls.record_outcome(host, PushSendOutcome::TransientFailure);
    }
    assert!(controls.is_backed_off(host));
    tokio::time::advance(PUSH_HOST_BACKOFF_DURATION).await;
    assert!(!controls.is_backed_off(host));
    controls.record_outcome(host, PushSendOutcome::TransientFailure);
    assert!(!controls.is_backed_off(host));
}

#[test]
fn classify_push_http_status_separates_client_errors_from_host_failures() {
    for status in [reqwest::StatusCode::MOVED_PERMANENTLY, reqwest::StatusCode::TEMPORARY_REDIRECT] {
        // リダイレクトは追跡しないが、同じホスト上の無関係な購読まで抑止しない。
        assert_eq!(classify_push_http_status(status), PushSendOutcome::PermanentClientError);
    }
    assert_eq!(
        classify_push_http_status(reqwest::StatusCode::NOT_FOUND),
        PushSendOutcome::Gone
    );
    assert_eq!(
        classify_push_http_status(reqwest::StatusCode::CREATED),
        PushSendOutcome::Sent
    );
    assert_eq!(
        classify_push_http_status(reqwest::StatusCode::GONE),
        PushSendOutcome::Gone
    );
    assert_eq!(
        classify_push_http_status(reqwest::StatusCode::BAD_REQUEST),
        PushSendOutcome::PermanentClientError
    );
    assert_eq!(
        classify_push_http_status(reqwest::StatusCode::UNAUTHORIZED),
        PushSendOutcome::PermanentClientError
    );
    assert_eq!(
        classify_push_http_status(reqwest::StatusCode::FORBIDDEN),
        PushSendOutcome::PermanentClientError
    );
    assert_eq!(
        classify_push_http_status(reqwest::StatusCode::PAYLOAD_TOO_LARGE),
        PushSendOutcome::PermanentClientError
    );
    assert_eq!(
        classify_push_http_status(reqwest::StatusCode::TOO_MANY_REQUESTS),
        PushSendOutcome::TransientFailure
    );
    assert_eq!(
        classify_push_http_status(reqwest::StatusCode::INTERNAL_SERVER_ERROR),
        PushSendOutcome::TransientFailure
    );
}

#[tokio::test]
async fn safe_public_dns_resolver_blocks_localhost() {
    let resolver = SafePublicDnsResolver;
    let err = resolver
        .resolve("localhost".parse::<Name>().unwrap())
        .await
        .err()
        .expect("localhost は非公開 IP として拒否されるべき");
    let io_err = err
        .downcast_ref::<std::io::Error>()
        .expect("IO エラーを返すべき");
    assert_eq!(io_err.kind(), std::io::ErrorKind::PermissionDenied);
}

#[tokio::test]
async fn run_push_worker_queues_more_than_host_concurrency_and_interrupts_on_shutdown() {
    let pool = crate::db::init_memory_db().await.unwrap();
    let vapid = ensure_vapid_keys(&pool, &test_config()).await.unwrap();
    let now_str = Utc::now().to_rfc3339();
    let total = PUSH_MAX_HOST_CONCURRENCY + 3;
    let mut user_ids = Vec::new();
    for i in 1..=(total as i64) {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 30, 0, ?)",
        )
        .bind(i)
        .bind(format!("push_u_{}", i))
        .bind(&now_str)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO push_subscriptions (user_id, endpoint, p256dh, auth, created_at, updated_at) VALUES (?, ?, 'dummy', 'dummy', ?, ?)",
        )
        .bind(i)
        .bind(format!("https://localhost/push/{}", i))
        .bind(&now_str)
        .bind(&now_str)
        .execute(&pool)
        .await
        .unwrap();
        user_ids.push(i);
    }

    let (tx, rx) = mpsc::channel(16);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let sent_count = Arc::new(AtomicU64::new(0));
    let failed_count = Arc::new(AtomicU64::new(0));

    tx.send(PushDispatchJob {
        generation: Default::default(),
        user_ids,
        payload: PushPayload {
            title: "一斉テスト".into(),
            body: "本文".into(),
            tag: "bulk-1".into(),
            kind: "system".into(),
            url: "/".into(),
        },
        ttl_secs: 60,
        urgency: "normal",
    })
    .await
    .unwrap();
    drop(tx);

    tokio::time::timeout(
        Duration::from_secs(3),
        run_push_worker(
            pool.clone(),
            vapid.clone(),
            Vec::new(),
            Arc::clone(&sent_count),
            Arc::clone(&failed_count),
            rx,
            shutdown_rx,
        ),
    )
    .await
    .expect("run_push_worker が全件処理して終了するべきです");

    assert_eq!(failed_count.load(Ordering::Relaxed), 0);
    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM push_subscriptions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        remaining, 0,
        "同一ホスト上限を超える件数でもドロップせず本番ワーカーで全件順次処理されるべき"
    );

    // spawn_budget 枯渇中でもシャットダウン通知で本番 try_spawn_one_from_active_job が即座に中断できること
    sqlx::query(
        "INSERT INTO push_subscriptions (user_id, endpoint, p256dh, auth, created_at, updated_at) VALUES (1, 'https://localhost/push/stall', 'dummy', 'dummy', ?, ?)",
    )
    .bind(&now_str)
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();
    let host_controls = Arc::new(PushHostControls::new());
    let mut active = prepare_active_push_job(
        &pool,
        &host_controls,
        PushDispatchJob {
            generation: Default::default(),
            user_ids: vec![1],
            payload: PushPayload {
                title: "停止".into(),
                body: "本文".into(),
                tag: "stop-1".into(),
                kind: "system".into(),
                url: "/".into(),
            },
            ttl_secs: 60,
            urgency: "normal",
        },
    )
    .await
    .expect("active job must be prepared");
    let client = build_push_http_client().unwrap();
    let zero_budget = Arc::new(Semaphore::new(0));
    let sem = Arc::new(Semaphore::new(PUSH_MAX_CONCURRENCY));
    let mut tasks = tokio::task::JoinSet::new();
    let (stx, srx) = watch::channel(true);
    let _ = stx;
    let spawned = try_spawn_one_from_active_job(
        &mut active,
        &pool,
        &client,
        &Arc::new(vapid),
        &Arc::new(Vec::new()),
        &zero_budget,
        &sem,
        &host_controls,
        &sent_count,
        &failed_count,
        &mut tasks,
        None,
        Some(&srx),
    );
    assert!(!spawned, "シャットダウン済みかつ予算枯渇時は投入されないこと");
    let _ = shutdown_tx;
}

#[tokio::test]
async fn fetch_subscriptions_for_users_handles_over_999_ids_by_chunking() {
    let pool = crate::db::init_memory_db().await.unwrap();
    let now_str = Utc::now().to_rfc3339();
    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    let mut user_ids = Vec::with_capacity(1200);
    for i in 1..=1200_i64 {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 30, 0, ?)",
        )
        .bind(i)
        .bind(format!("bulk_push_u_{}", i))
        .bind(&now_str)
        .execute(&mut *tx)
        .await
        .unwrap();
        if i == 1 || i == 600 || i == 1200 {
            sqlx::query(
                "INSERT INTO push_subscriptions (user_id, endpoint, p256dh, auth, created_at, updated_at) VALUES (?, ?, 'dummy', 'dummy', ?, ?)",
            )
            .bind(i)
            .bind(format!("https://push.example/{}", i))
            .bind(&now_str)
            .bind(&now_str)
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        user_ids.push(i);
    }
    tx.commit().await.unwrap();

    let subs = fetch_subscriptions_for_users(&pool, &user_ids)
        .await
        .expect("999件超のユーザーIDでもチャンク分割により取得できるべき");
    assert_eq!(subs.len(), 3);
}

#[tokio::test]
async fn acquire_permit_with_interrupt_waits_without_fake_timeout_and_stops_on_shutdown() {
    let sem = Arc::new(Semaphore::new(1));
    let held = Arc::clone(&sem).acquire_owned().await.unwrap();
    let (stx, mut srx) = watch::channel(false);

    let sem_c = Arc::clone(&sem);
    let waiter = tokio::spawn(async move {
        acquire_permit_with_interrupt(&sem_c, None, Some(&mut srx)).await.is_some()
    });
    // 短時間のロック保持後に解放すれば通常待機で取得できること
    tokio::time::sleep(Duration::from_millis(20)).await;
    drop(held);
    assert!(waiter.await.unwrap());

    // シャットダウン通知時は即座に中断して None を返すこと
    let _held2 = Arc::clone(&sem).acquire_owned().await.unwrap();
    let sem_c2 = Arc::clone(&sem);
    let mut srx2 = stx.subscribe();
    let waiter2 = tokio::spawn(async move {
        acquire_permit_with_interrupt(&sem_c2, None, Some(&mut srx2)).await.is_none()
    });
    tokio::time::sleep(Duration::from_millis(15)).await;
    let _ = stx.send(true);
    assert!(
        tokio::time::timeout(Duration::from_secs(1), waiter2)
            .await
            .unwrap()
            .unwrap()
    );
}

async fn prepare_subscription_check_job(
    endpoints: &[&str],
) -> (sqlx::SqlitePool, Arc<PushHostControls>, worker::ActivePushJob) {
    let pool = crate::db::init_memory_db().await.unwrap();
    sqlx::query("INSERT INTO users (id, username, password_hash, created_at) VALUES (1, 'push', 'h', 'now')")
        .execute(&pool).await.unwrap();
    // ダミー鍵で暗号化を失敗させ、外部通信なしで送信処理に進んだ件数を検出する。
    for name in endpoints {
        sqlx::query("INSERT INTO push_subscriptions (user_id, endpoint, p256dh, auth, created_at, updated_at)
                     VALUES (1, ?, 'dummy', 'dummy', 'now', 'now')")
            .bind(format!("https://fcm.googleapis.com/fcm/send/{name}"))
            .execute(&pool).await.unwrap();
    }
    let controls = Arc::new(PushHostControls::new());
    let job = PushDispatchJob {
        generation: Default::default(),
        user_ids: vec![1],
        payload: PushPayload {
            title: "t".into(), body: "b".into(), tag: "tag".into(),
            kind: "system".into(), url: "/".into(),
        },
        ttl_secs: 60,
        urgency: "normal",
    };
    let active = prepare_active_push_job(&pool, &controls, job).await.unwrap();
    (pool, controls, active)
}

#[tokio::test]
async fn push_subscription_check_releases_send_permits_when_pool_is_busy() {
    check_push_permit_release(false).await;
}

#[tokio::test]
async fn push_respects_host_backoff_started_while_waiting_for_global_permit() {
    check_push_permit_release(true).await;
}

async fn check_push_permit_release(backoff: bool) {
    let (pool, controls, mut active) = prepare_subscription_check_job(&["busy"]).await;
    let client = build_push_http_client().unwrap();
    let vapid = Arc::new(ensure_vapid_keys(&pool, &test_config()).await.unwrap());
    let host = controls.get_host_semaphore("fcm.googleapis.com");
    let available = host.available_permits();
    let global = Arc::new(Semaphore::new(if backoff { 0 } else { 1 }));
    let sent = Arc::new(AtomicU64::new(0));
    let failed = Arc::new(AtomicU64::new(0));
    let mut tasks = tokio::task::JoinSet::new();

    // メモリDBの唯一の接続を占有し、実時間やマシン負荷に依存せず待機上限を検証する。
    let _connection = pool.acquire().await.unwrap();
    tokio::time::pause();
    assert!(try_spawn_one_from_active_job(
        &mut active, &pool, &client, &vapid, &Arc::new(Vec::new()),
        &Arc::new(Semaphore::new(1)), &global, &controls,
        &sent, &failed, &mut tasks, None, None,
    ));
    tokio::time::timeout(Duration::from_millis(50), async {
        while host.available_permits() != available - 1 || global.available_permits() != 0 {
            // 停止中の仮想時計でも待機期限に到達できるようにする。
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }).await.expect("ホスト枠を取得して全体枠の取得に進む");
    let limit_ms = if backoff {
        for _ in 0..PUSH_HOST_FAILURE_THRESHOLD {
            controls.record_outcome("fcm.googleapis.com", PushSendOutcome::TransientFailure);
        }
        global.add_permits(1);
        // ホストが停止中なら DB の待機上限 (100ms) に達する前に解放する。
        50
    } else {
        200
    };
    tokio::time::timeout(Duration::from_millis(limit_ms), tasks.join_next())
        .await.expect("DB接続を待ち続けず送信枠を返す").unwrap().unwrap();
    assert_eq!(host.available_permits(), available);
    assert_eq!(global.available_permits(), 1);
    assert_eq!(sent.load(Ordering::Relaxed), 0);
    assert_eq!(failed.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn push_rechecks_subscription_id_after_waiting_for_global_permit() {
    let (pool, controls, mut active) =
        prepare_subscription_check_job(&["deleted", "renewed", "unchanged"]).await;
    let endpoint = |name: &str| format!("https://fcm.googleapis.com/fcm/send/{name}");
    let client = build_push_http_client().unwrap();
    let vapid = Arc::new(ensure_vapid_keys(&pool, &test_config()).await.unwrap());
    let extra = Arc::new(Vec::new());
    let budget = Arc::new(Semaphore::new(3));
    let global = Arc::new(Semaphore::new(0));
    let host = controls.get_host_semaphore("fcm.googleapis.com");
    let available = host.available_permits();
    let sent = Arc::new(AtomicU64::new(0));
    let failed = Arc::new(AtomicU64::new(0));
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..3 {
        assert!(try_spawn_one_from_active_job(
            &mut active, &pool, &client, &vapid, &extra, &budget, &global, &controls,
            &sent, &failed, &mut tasks, None, None,
        ));
    }
    tokio::time::timeout(Duration::from_secs(3), async {
        while host.available_permits() != available - 3 {
            tokio::task::yield_now().await;
        }
    }).await.expect("全タスクがホスト枠を取得して全体枠を待つ");

    sqlx::query("DELETE FROM push_subscriptions WHERE endpoint = ?")
        .bind(endpoint("deleted")).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO push_subscriptions (user_id, endpoint, p256dh, auth, created_at, updated_at)
                 VALUES (1, ?, 'dummy', 'dummy', 'now', 'now')
                 ON CONFLICT(endpoint) DO UPDATE SET id = excluded.id")
        .bind(endpoint("renewed")).execute(&pool).await.unwrap();
    global.add_permits(3);
    while let Some(result) = tasks.join_next().await {
        result.unwrap();
    }
    assert_eq!(sent.load(Ordering::Relaxed), 0);
    assert_eq!(failed.load(Ordering::Relaxed), 1, "変更のない購読だけが暗号化に進む");
}

#[tokio::test]
async fn try_spawn_one_from_active_job_does_not_starve_other_hosts_when_one_host_pending_is_full() {
    let pool = crate::db::init_memory_db().await.unwrap();
    let now = Utc::now().to_rfc3339();
    for uid in 1..=2i64 {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 30, 0, ?)",
        )
        .bind(uid)
        .bind(format!("push_u_{uid}"))
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }
    for i in 0..10 {
        sqlx::query(
            "INSERT INTO push_subscriptions (user_id, endpoint, p256dh, auth, created_at, updated_at) VALUES (1, ?, 'p', 'a', ?, ?)",
        )
        .bind(format!("https://slow.example/sub/{i}"))
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO push_subscriptions (user_id, endpoint, p256dh, auth, created_at, updated_at) VALUES (2, 'https://fast.example/sub/0', 'p', 'a', ?, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    let host_controls = Arc::new(PushHostControls::new());
    // slow.example の待機上限 (8) を事前に占有する
    let (_, slow_pending) = host_controls.get_host_semaphores("slow.example");
    let _slow_permits = Arc::clone(&slow_pending)
        .acquire_many_owned(PUSH_MAX_HOST_PENDING as u32)
        .await
        .unwrap();
    // fast.example 側だけバックオフ状態にして、タスク生成・実行までスキップされずに進んだことを高速計測する
    for _ in 0..PUSH_HOST_FAILURE_THRESHOLD {
        host_controls.record_outcome("fast.example", PushSendOutcome::TransientFailure);
    }

    let vapid = Arc::new(ensure_vapid_keys(&pool, &test_config()).await.unwrap());
    let client = build_push_http_client().unwrap();
    let sem = Arc::new(Semaphore::new(PUSH_MAX_CONCURRENCY));
    let spawn_budget = Arc::new(Semaphore::new(PUSH_SPAWN_BUDGET));
    let sent = Arc::new(AtomicU64::new(0));
    let failed = Arc::new(AtomicU64::new(0));
    let mut tasks = tokio::task::JoinSet::new();
    let job = PushDispatchJob {
        generation: Default::default(),
        user_ids: vec![1, 2],
        payload: PushPayload {
            title: "t".into(),
            body: "b".into(),
            tag: "tag".into(),
            kind: "war".into(),
            url: "/".into(),
        },
        ttl_secs: 60,
        urgency: "normal",
    };
    let mut active = prepare_active_push_job(&pool, &host_controls, job)
        .await
        .expect("active job must be prepared");

    // 本番スケジューラ関数を直接駆動し、slow.example 満杯でも fast.example が処理されること
    let dl = tokio::time::Instant::now() + Duration::from_millis(80);
    let extra = Arc::new(Vec::new());
    while try_spawn_one_from_active_job(
        &mut active,
        &pool,
        &client,
        &vapid,
        &extra,
        &spawn_budget,
        &sem,
        &host_controls,
        &sent,
        &failed,
        &mut tasks,
        Some(dl),
        None,
    ) {}
    assert!(
        failed.load(Ordering::Relaxed) >= 1,
        "slow.example の待機枠満杯でも fast.example が後回しにされず処理されるべきです"
    );
}

#[tokio::test]
async fn validate_push_endpoint_strips_trailing_dot_consistently() {
    let normalized = validate_push_endpoint("https://fcm.googleapis.com./fcm/send/abc").unwrap();
    assert_eq!(normalized, "https://fcm.googleapis.com/fcm/send/abc");
    assert_eq!(
        PushHostControls::endpoint_host("https://fcm.googleapis.com./fcm/send/abc").as_deref(),
        Some("fcm.googleapis.com")
    );
    let pool = crate::db::init_memory_db().await.unwrap();
    let vapid = ensure_vapid_keys(&pool, &test_config()).await.unwrap();
    let auth = build_vapid_auth_header(
        &vapid,
        "https://fcm.googleapis.com./fcm/send/abc",
        1_700_000_000,
    )
    .unwrap();
    let jwt = auth
        .strip_prefix("vapid t=")
        .unwrap()
        .split(',')
        .next()
        .unwrap();
    let payload_b64 = jwt.split('.').nth(1).unwrap();
    let payload_bytes = URL_SAFE_NO_PAD.decode(payload_b64).unwrap();
    let claims: serde_json::Value = serde_json::from_slice(&payload_bytes).unwrap();
    assert_eq!(claims["aud"], "https://fcm.googleapis.com");
}

#[tokio::test]
async fn run_push_worker_interleaves_new_jobs_without_head_of_line_blocking() {
    let pool = crate::db::init_memory_db().await.unwrap();
    let now = chrono::Utc::now().to_rfc3339();
    for uid in 1..=2 {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 100, 0, ?)",
        )
        .bind(uid)
        .bind(format!("hol_u{uid}"))
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }
    // ユーザー1は大量購読（slow.example）、ユーザー2は別ホスト（fast.example）
    for i in 0..12 {
        sqlx::query(
            "INSERT INTO push_subscriptions (user_id, endpoint, p256dh, auth, created_at, updated_at) VALUES (1, ?, 'p', 'a', ?, ?)",
        )
        .bind(format!("https://slow.example/sub/{i}"))
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO push_subscriptions (user_id, endpoint, p256dh, auth, created_at, updated_at) VALUES (2, 'https://fast.example/sub/0', 'p', 'a', ?, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    let host_controls = Arc::new(PushHostControls::new());
    let (_, slow_pending) = host_controls.get_host_semaphores("slow.example");
    let _slow_permits = Arc::clone(&slow_pending)
        .acquire_many_owned(PUSH_MAX_HOST_PENDING as u32)
        .await
        .unwrap();
    for _ in 0..PUSH_HOST_FAILURE_THRESHOLD {
        host_controls.record_outcome("fast.example", PushSendOutcome::TransientFailure);
    }

    let job1 = PushDispatchJob {
        generation: Default::default(),
        user_ids: vec![1],
        payload: PushPayload {
            title: "large".into(),
            body: "b".into(),
            tag: "t1".into(),
            kind: "war".into(),
            url: "/".into(),
        },
        ttl_secs: 60,
        urgency: "normal",
    };
    let job2 = PushDispatchJob {
        generation: Default::default(),
        user_ids: vec![2],
        payload: PushPayload {
            title: "urgent".into(),
            body: "b".into(),
            tag: "t2".into(),
            kind: "war".into(),
            url: "/".into(),
        },
        ttl_secs: 60,
        urgency: "high",
    };

    let mut active_jobs = VecDeque::new();
    active_jobs.push_back(prepare_active_push_job(&pool, &host_controls, job1).await.unwrap());
    active_jobs.push_back(prepare_active_push_job(&pool, &host_controls, job2).await.unwrap());

    let vapid = Arc::new(ensure_vapid_keys(&pool, &test_config()).await.unwrap());
    let client = build_push_http_client().unwrap();
    let sem = Arc::new(Semaphore::new(PUSH_MAX_CONCURRENCY));
    let spawn_budget = Arc::new(Semaphore::new(PUSH_SPAWN_BUDGET));
    let sent = Arc::new(AtomicU64::new(0));
    let failed = Arc::new(AtomicU64::new(0));
    let mut tasks = tokio::task::JoinSet::new();

    // 1 ラウンドで job1 (slow.example 満杯) は詰まっても job2 (fast.example) が即処理される
    let round_jobs = active_jobs.len();
    for _ in 0..round_jobs {
        let mut active = active_jobs.pop_front().unwrap();
        try_spawn_one_from_active_job(
            &mut active,
            &pool,
            &client,
            &vapid,
            &Arc::new(Vec::new()),
            &spawn_budget,
            &sem,
            &host_controls,
            &sent,
            &failed,
            &mut tasks,
            None,
            None,
        );
        if !active.queues.is_empty() {
            active_jobs.push_back(active);
        }
    }
    assert_eq!(failed.load(Ordering::Relaxed), 1);
    assert_eq!(active_jobs.len(), 1, "job2 は完了し job1 のみ残るべきです");
}

#[tokio::test]
async fn queued_push_waits_for_reset_and_discards_reused_user_id() {
    let (pool, controls, _) = prepare_subscription_check_job(&["new"]).await;
    let job = PushDispatchJob {
        generation: Default::default(),
        user_ids: vec![1],
        payload: PushPayload {
            title: "old".into(), body: "b".into(), tag: "tag".into(),
            kind: "system".into(), url: "/".into(),
        },
        ttl_secs: 60,
        urgency: "normal",
    };
    let generation = job.generation.clone();
    let reset = generation.lifecycle.write().await;
    let prepare = prepare_active_push_job(&pool, &controls, job);
    tokio::pin!(prepare);
    assert!(futures_util::poll!(&mut prepare).is_pending());
    generation.current.store(1, Ordering::Release);
    drop(reset);
    assert!(prepare.await.is_none());
}
