use super::{
    VapidKeys, DEFAULT_VAPID_SUBJECT, MAX_PUSH_PAYLOAD_BYTES, SETTING_VAPID_PRIVATE_KEY,
};
use crate::config::Config;
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes128Gcm, Nonce};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hkdf::Hkdf;
use p256::ecdh::diffie_hellman;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::SigningKey;
use p256::elliptic_curve::rand_core::{OsRng, RngCore};
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::{PublicKey, SecretKey};
use sha2::Sha256;
use sqlx::SqlitePool;
use url::Url;

/// VAPID 鍵の Subject（mailto: または https://）を検証し、不正時はデフォルト値へフォールバックする
fn normalize_vapid_subject(raw: Option<&str>) -> String {
    let Some(value) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return DEFAULT_VAPID_SUBJECT.to_string();
    };
    let valid = value.len() <= 256
        && !value.chars().any(|c| c.is_control() || c.is_whitespace())
        && Url::parse(value).is_ok_and(|url| match url.scheme() {
            "https" => value.split_once(':').and_then(|(_, rest)| rest.strip_prefix("//"))
                .is_some_and(|authority| !authority.starts_with('/') && !authority.contains('\\'))
                && url.has_host() && url.username().is_empty() && url.password().is_none(),
            "mailto" => url.cannot_be_a_base() && url.path().split(',').all(|addr| {
                addr.split_once('@').is_some_and(|(local, domain)| {
                    !local.is_empty() && !domain.is_empty() && !domain.contains(['@', '/'])
                })
            }),
            _ => false,
        });
    if valid {
        value.to_string()
    } else {
        tracing::warn!("SEIRYOKUZU_VAPID_SUBJECT が不正な形式のため既定値を使用します");
        DEFAULT_VAPID_SUBJECT.to_string()
    }
}

/// 32 バイト秘密鍵（Base64URL 無パディング）から VapidKeys を復元する
fn vapid_keys_from_private_b64(private_b64: &str, subject: String) -> Result<VapidKeys, String> {
    let raw_priv = URL_SAFE_NO_PAD
        .decode(private_b64.trim())
        .map_err(|e| format!("VAPID 秘密鍵の Base64URL デコードに失敗しました: {}", e))?;
    let secret_key = SecretKey::from_slice(&raw_priv)
        .map_err(|e| format!("VAPID 秘密鍵の P-256 復元に失敗しました: {}", e))?;
    let public_point = secret_key.public_key().to_encoded_point(false);
    let public_key_b64 = URL_SAFE_NO_PAD.encode(public_point.as_bytes());
    let signing_key = SigningKey::from(&secret_key);
    Ok(VapidKeys {
        public_key_b64,
        signing_key,
        subject,
    })
}

/// 環境変数（優先）または DB (game_settings) から VAPID 鍵ペアを取得し、未生成時は自動生成して永続化する
pub async fn ensure_vapid_keys(pool: &SqlitePool, config: &Config) -> Result<VapidKeys, String> {
    if config.vapid_public_key.is_some() && config.vapid_private_key.is_none() {
        return Err(
            "SEIRYOKUZU_VAPID_PUBLIC_KEY を指定する場合は SEIRYOKUZU_VAPID_PRIVATE_KEY も設定してください"
                .to_string(),
        );
    }
    let subject = normalize_vapid_subject(config.vapid_subject.as_deref());
    if !config.dev_mode && subject.to_ascii_lowercase().ends_with(".local") {
        tracing::warn!(
            "SEIRYOKUZU_VAPID_SUBJECT に .local が設定されています。Apple Web Push 等で拒否される恐れがあるため本番用連絡先へ変更してください"
        );
    }

    if let Some(priv_b64) = config.vapid_private_key.as_deref() {
        let keys = vapid_keys_from_private_b64(priv_b64, subject)?;
        if let Some(expected_pub) = config.vapid_public_key.as_deref() {
            if expected_pub.trim() != keys.public_key_b64 {
                return Err(
                    "SEIRYOKUZU_VAPID_PUBLIC_KEY と SEIRYOKUZU_VAPID_PRIVATE_KEY のペアが一致しません"
                        .to_string(),
                );
            }
        }
        return Ok(keys);
    }

    if let Some(saved_priv) = crate::db::load_setting_strict(pool, SETTING_VAPID_PRIVATE_KEY)
        .await
        .map_err(|e| format!("VAPID 秘密鍵の読み込みに失敗しました: {}", e))?
    {
        return vapid_keys_from_private_b64(&saved_priv, subject);
    }

    // 初回起動時は新しい P-256 鍵ペアを生成して DB に永続化する（並列起動に備え INSERT OR IGNORE 後に再読込）
    let generated_secret = SecretKey::random(&mut OsRng);
    let priv_b64 = URL_SAFE_NO_PAD.encode(generated_secret.to_bytes());
    let now = crate::db::now_rfc3339();

    let mut tx = crate::db::begin_immediate(pool)
        .await
        .map_err(|e| format!("VAPID 鍵保存TX開始失敗: {}", e))?;
    sqlx::query(
        "INSERT OR IGNORE INTO game_settings (key, value, updated_at) VALUES (?, ?, ?)",
    )
    .bind(SETTING_VAPID_PRIVATE_KEY)
    .bind(&priv_b64)
    .bind(&now)
    .execute(&mut *tx)
    .await
    .map_err(|e| format!("VAPID 秘密鍵保存失敗: {}", e))?;
    tx.commit()
        .await
        .map_err(|e| format!("VAPID 鍵保存TXコミット失敗: {}", e))?;

    let final_priv = crate::db::load_setting_strict(pool, SETTING_VAPID_PRIVATE_KEY)
        .await
        .map_err(|e| format!("VAPID 秘密鍵の再読み込みに失敗しました: {}", e))?
        .ok_or_else(|| "VAPID 秘密鍵の永続化後の再取得に失敗しました".to_string())?;
    vapid_keys_from_private_b64(&final_priv, subject)
}

/// RFC 8292 に従う VAPID Authorization ヘッダ値を生成する
pub fn build_vapid_auth_header(
    vapid: &VapidKeys,
    endpoint: &str,
    now_unix: i64,
) -> Result<String, String> {
    let parsed = Url::parse(endpoint)
        .map_err(|_| "VAPID aud 抽出用の URL パースに失敗しました".to_string())?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "VAPID aud 用のホストが取得できません".to_string())?
        .trim_end_matches('.');
    if host.is_empty() {
        return Err("VAPID aud 用のホストが取得できません".to_string());
    }
    let aud = format!("{}://{}", parsed.scheme(), host);

    let header_json = serde_json::json!({
        "typ": "JWT",
        "alg": "ES256"
    })
    .to_string();
    let claims_json = serde_json::json!({
        "aud": aud,
        "exp": now_unix + 12 * 3600,
        "sub": vapid.subject,
    })
    .to_string();

    let header_b64 = URL_SAFE_NO_PAD.encode(header_json.as_bytes());
    let claims_b64 = URL_SAFE_NO_PAD.encode(claims_json.as_bytes());
    let signing_input = format!("{}.{}", header_b64, claims_b64);

    let sig: p256::ecdsa::Signature = vapid.signing_key.sign(signing_input.as_bytes());
    let sig_b64 = URL_SAFE_NO_PAD.encode(sig.to_bytes());
    Ok(format!(
        "vapid t={}.{}, k={}",
        signing_input, sig_b64, vapid.public_key_b64
    ))
}

/// RFC 8291 (aes128gcm) 形式で Web Push ペイロードを暗号化する
pub fn encrypt_web_push_payload(
    plaintext: &[u8],
    ua_p256dh_b64: &str,
    auth_secret_b64: &str,
) -> Result<Vec<u8>, String> {
    if plaintext.len() > MAX_PUSH_PAYLOAD_BYTES {
        return Err("Web Push ペイロードサイズが上限を超えています".to_string());
    }
    let ua_pub_bytes = URL_SAFE_NO_PAD
        .decode(ua_p256dh_b64.trim())
        .map_err(|_| "UA 公開鍵のデコードに失敗しました".to_string())?;
    let ua_pub = PublicKey::from_sec1_bytes(&ua_pub_bytes)
        .map_err(|_| "UA 公開鍵が不正です".to_string())?;
    let ua_pub_uncompressed = ua_pub.to_encoded_point(false);
    let ua_pub_slice = ua_pub_uncompressed.as_bytes();
    if ua_pub_slice.len() != 65 {
        return Err("UA 公開鍵の長さが 65 バイトではありません".to_string());
    }

    let auth_secret = URL_SAFE_NO_PAD
        .decode(auth_secret_b64.trim())
        .map_err(|_| "auth シークレットのデコードに失敗しました".to_string())?;
    if auth_secret.len() != 16 {
        return Err("auth シークレットの長さが 16 バイトではありません".to_string());
    }

    let mut salt = [0u8; 16];
    OsRng.fill_bytes(&mut salt);

    let as_secret = SecretKey::random(&mut OsRng);
    let as_pub_uncompressed = as_secret.public_key().to_encoded_point(false);
    let as_pub_slice = as_pub_uncompressed.as_bytes();
    if as_pub_slice.len() != 65 {
        return Err("一時サーバー公開鍵の長さが 65 バイトではありません".to_string());
    }

    let shared_secret = diffie_hellman(as_secret.to_nonzero_scalar(), ua_pub.as_affine());

    let mut key_info = Vec::with_capacity(14 + 65 + 65);
    key_info.extend_from_slice(b"WebPush: info\0");
    key_info.extend_from_slice(ua_pub_slice);
    key_info.extend_from_slice(as_pub_slice);

    let hkdf_auth = Hkdf::<Sha256>::new(Some(&auth_secret), shared_secret.raw_secret_bytes());
    let mut ikm = [0u8; 32];
    hkdf_auth
        .expand(&key_info, &mut ikm)
        .map_err(|_| "Web Push IKM 導出に失敗しました".to_string())?;

    let hkdf_payload = Hkdf::<Sha256>::new(Some(&salt), &ikm);
    let mut cek = [0u8; 16];
    hkdf_payload
        .expand(b"Content-Encoding: aes128gcm\0", &mut cek)
        .map_err(|_| "Web Push CEK 導出に失敗しました".to_string())?;
    let mut nonce_bytes = [0u8; 12];
    hkdf_payload
        .expand(b"Content-Encoding: nonce\0", &mut nonce_bytes)
        .map_err(|_| "Web Push Nonce 導出に失敗しました".to_string())?;

    let mut padded = Vec::with_capacity(plaintext.len() + 1);
    padded.extend_from_slice(plaintext);
    padded.push(0x02);

    let cipher = Aes128Gcm::new_from_slice(&cek)
        .map_err(|_| "AES-128-GCM 初期化に失敗しました".to_string())?;
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), padded.as_slice())
        .map_err(|_| "Web Push 暗号化に失敗しました".to_string())?;

    let mut body = Vec::with_capacity(16 + 4 + 1 + 65 + ciphertext.len());
    body.extend_from_slice(&salt);
    body.extend_from_slice(&4096u32.to_be_bytes());
    body.push(65u8);
    body.extend_from_slice(as_pub_slice);
    body.extend_from_slice(&ciphertext);
    Ok(body)
}
