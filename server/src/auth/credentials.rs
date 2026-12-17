use argon2::{
    password_hash::{
        rand_core::{OsRng, RngCore},
        PasswordHash, PasswordHasher, PasswordVerifier, SaltString,
    },
    Argon2,
};
use sha2::{Digest, Sha256};

/// SQLite・キャッシュに保存するハッシュ化セッショントークンの接頭辞
pub const SESSION_TOKEN_HASH_PREFIX: &str = "sha256:";

/// 一般ユーザーセッションは発行から7日固定（秒）。アクセスによる延長はしない。
pub const USER_SESSION_TTL_SECS: i64 = 7 * 24 * 3600;

/// 旧版の自動延長分を除き、保存済みの短い期限は維持する。
pub fn effective_user_session_expiry(created_at: &str, stored: i64) -> Option<i64> {
    let issued = chrono::DateTime::parse_from_rfc3339(created_at).ok()?;
    Some(stored.min(issued.timestamp() + USER_SESSION_TTL_SECS))
}

/// 管理者セッションの有効期限（秒）: 12時間
pub const ADMIN_SESSION_TTL_SECS: i64 = 12 * 3600;
/// 新規パスワードの最小文字数
pub const MIN_PASSWORD_CHARS: usize = 8;
/// 新規パスワードの最大バイト長
pub const MAX_PASSWORD_BYTES: usize = 128;
/// 新規ユーザー名の最小文字数
pub const USERNAME_MIN_LEN: usize = 1;
/// 新規ユーザー名の最大文字数
pub const USERNAME_MAX_LEN: usize = 16;

/// パスワードを Argon2id でハッシュ化
pub fn hash_password(password: &str) -> Result<String, String> {
    let salt = SaltString::generate(&mut OsRng);
    let argon2 = Argon2::default();
    argon2
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| format!("パスワードハッシュ失敗: {}", e))
}

/// パスワードを検証
pub fn verify_password(password: &str, hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// ランダムなセッショントークン (64文字の16進文字列) を生成
pub fn generate_session_token() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// セッショントークンを DB・キャッシュ保存用の SHA-256 ダイジェスト文字列へ変換する
/// Cookie から受け取った生トークンを必ず本関数でハッシュ化してから照会する
pub fn hash_session_token(raw_token: &str) -> String {
    let digest = Sha256::digest(raw_token.as_bytes());
    format!("{}{}", SESSION_TOKEN_HASH_PREFIX, hex::encode(digest))
}

/// 既にハッシュ済みの DB トークン値または生トークンを内部キャッシュ・失効キー（SHA-256 形式）へ正規化する
/// 失効・追い出し・WS インデックス削除用途専用（認証照会には必ず `hash_session_token` を使用すること）
pub fn normalize_session_token_key(token_or_hash: &str) -> String {
    if token_or_hash.starts_with(SESSION_TOKEN_HASH_PREFIX) {
        token_or_hash.to_string()
    } else {
        hash_session_token(token_or_hash)
    }
}

/// OsRng を用いて指定文字数の英数字ランダムパスワードを生成する
pub fn generate_random_password(len: usize) -> String {
    const CHARSET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut out = String::with_capacity(len);
    let mut buf = [0u8; 32];
    while out.len() < len {
        OsRng.fill_bytes(&mut buf);
        for &b in &buf {
            // 62 * 4 = 248 未満のみ採用し、文字出現確率の偏りをなくす
            if b < 248 {
                out.push(CHARSET[(b % 62) as usize] as char);
                if out.len() == len {
                    break;
                }
            }
        }
    }
    out
}

/// 新規パスワードの文字数・バイト長制約を検証する
pub fn validate_new_password(password: &str) -> Result<(), &'static str> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err("パスワードは8文字以上で入力してください");
    }
    if password.len() > MAX_PASSWORD_BYTES {
        return Err("パスワードは128バイト以下で入力してください");
    }
    Ok(())
}

/// ユーザー名・勢力名などの表示名から制御文字・ゼロ幅文字・Bidi フォーマット文字を除外して検証する
pub fn validate_display_name(
    raw: &str,
    min_chars: usize,
    max_chars: usize,
    label: &str,
) -> Result<String, String> {
    // 空白トリム前に制御文字（\r, \n, \t 等）や不可視文字をチェックし、先頭・末尾の制御文字混入を確実に拒否する
    for c in raw.chars() {
        if (c.is_control())
            || matches!(
                c,
                '\u{200B}'..='\u{200F}'
                    | '\u{2028}'..='\u{202F}'
                    | '\u{2060}'..='\u{206F}'
                    | '\u{FEFF}'
                    | '\u{00AD}'
                    | '\u{034F}'
                    | '\u{061C}'
                    | '\u{180E}'
                    | '\u{2800}'
                    | '\u{3164}'
                    | '\u{FFA0}'
            )
        {
            return Err(format!("{}に使用できない制御文字または不可視文字が含まれています", label));
        }
    }
    let trimmed = raw.trim();
    let len = trimmed.chars().count();
    if len == 0 || len < min_chars || len > max_chars {
        return Err(format!(
            "{}は{}〜{}文字で入力してください",
            label, min_chars, max_chars
        ));
    }
    Ok(trimmed.to_string())
}

/// 長さ差と全バイト XOR を早期リターンなしで畳み込む定数時間比較
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    // 短い秘密値の長さ情報漏洩を抑えるため最低 64 バイト幅で走査する
    const MIN_COMPARE_LEN: usize = 64;
    let mut diff = std::hint::black_box(a.len() ^ b.len());
    let scan_len = a.len().max(b.len()).max(MIN_COMPARE_LEN);
    for i in 0..scan_len {
        let x = if i < a.len() { a[i] } else { 0 };
        let y = if i < b.len() { b[i] } else { 0 };
        let x = std::hint::black_box(x);
        let y = std::hint::black_box(y);
        diff |= std::hint::black_box((x ^ y) as usize);
    }
    std::hint::black_box(diff) == 0
}
