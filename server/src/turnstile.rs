use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Cloudflare Turnstile の公式 Siteverify エンドポイント
pub const DEFAULT_SITEVERIFY_URL: &str =
    "https://challenges.cloudflare.com/turnstile/v0/siteverify";

/// Turnstile トークンの仕様上最大長（バイト）
pub const MAX_TURNSTILE_TOKEN_BYTES: usize = 2048;

/// Turnstile 検証エラー種別
#[derive(Debug, PartialEq, Eq)]
pub enum TurnstileVerifyError {
    /// トークン未指定・空文字・長さ上限超過
    MissingOrInvalidToken,
    /// Cloudflare 側で検証拒否（`success: false`）
    Rejected(Vec<String>),
    /// 検証 API への接続失敗・タイムアウト・非 200・不正レスポンス（フェイルクローズ）
    Unavailable(String),
}

#[derive(Serialize)]
struct SiteverifyRequest<'a> {
    secret: &'a str,
    response: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    remoteip: Option<&'a str>,
}

#[derive(Deserialize)]
struct SiteverifyResponse {
    success: bool,
    #[serde(default, rename = "error-codes")]
    error_codes: Vec<String>,
    #[serde(default)]
    hostname: Option<String>,
}

/// Turnstile Siteverify 用の HTTP クライアントを構築する
pub fn build_turnstile_http_client() -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
}

/// 指定エンドポイントに対して Cloudflare Turnstile トークンを検証する（テスト用ラッパー）
#[cfg(test)]
pub async fn verify_turnstile_token_at(
    client: &reqwest::Client,
    endpoint: &str,
    secret: &str,
    token: &str,
    remote_ip: Option<&str>,
) -> Result<(), TurnstileVerifyError> {
    verify_turnstile_token_with_hostname(client, endpoint, secret, token, remote_ip, None).await
}

/// 指定エンドポイントに対して Cloudflare Turnstile トークンを検証し、期待ホスト名指定時は `hostname` 一致も検証する
pub async fn verify_turnstile_token_with_hostname(
    client: &reqwest::Client,
    endpoint: &str,
    secret: &str,
    token: &str,
    remote_ip: Option<&str>,
    expected_hostname: Option<&str>,
) -> Result<(), TurnstileVerifyError> {
    let trimmed = token.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_TURNSTILE_TOKEN_BYTES {
        return Err(TurnstileVerifyError::MissingOrInvalidToken);
    }

    let req_body = SiteverifyRequest {
        secret,
        response: trimmed,
        remoteip: remote_ip.map(str::trim).filter(|ip| !ip.is_empty()),
    };
    let payload = serde_json::to_string(&req_body)
        .map_err(|e| TurnstileVerifyError::Unavailable(format!("リクエスト生成失敗: {e}")))?;

    let resp = client
        .post(endpoint)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(payload)
        .send()
        .await
        .map_err(|e| TurnstileVerifyError::Unavailable(format!("HTTP 通信失敗: {}", e.without_url())))?;

    let status = resp.status();
    if status != reqwest::StatusCode::OK {
        return Err(TurnstileVerifyError::Unavailable(format!(
            "HTTP ステータス異常: {status}"
        )));
    }

    let bytes = resp
        .bytes()
        .await
        .map_err(|e| TurnstileVerifyError::Unavailable(format!("レスポンス読取失敗: {}", e.without_url())))?;

    // 型エラーの詳細には応答本文の値が含まれ得るので、ログには位置だけを渡す。
    let parsed: SiteverifyResponse = serde_json::from_slice(&bytes).map_err(|e| {
        TurnstileVerifyError::Unavailable(format!(
            "JSON パース失敗 ({}行 {}列)", e.line(), e.column()
        ))
    })?;

    if !parsed.success && parsed.error_codes.iter().any(|code| matches!(code.as_str(),
        "internal-error" | "invalid-input-secret" | "missing-input-secret"
    )) {
        return Err(TurnstileVerifyError::Unavailable("Siteverify 内部障害".into()));
    }
    if !parsed.success {
        return Err(TurnstileVerifyError::Rejected(parsed.error_codes));
    }
    if !parsed.error_codes.is_empty() {
        return Err(TurnstileVerifyError::Unavailable(
            "検証成功とエラーが同時に返されました".to_string(),
        ));
    }
    if let Some(expected) = expected_hostname.map(str::trim).filter(|h| !h.is_empty()) {
        let actual = parsed.hostname.as_deref().map(str::trim).unwrap_or("");
        let expected = expected.trim_end_matches('.');
        if expected.is_empty() || !actual.trim_end_matches('.').eq_ignore_ascii_case(expected) {
            return Err(TurnstileVerifyError::Rejected(vec![
                "hostname-mismatch".to_string()
            ]));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::{Json, Router};
    use serde_json::Value;

    async fn spawn_mock_siteverify(app: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("mock listener");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{}/siteverify", addr)
    }

    #[tokio::test]
    async fn rejects_empty_and_oversized_tokens_without_network() {
        let client = build_turnstile_http_client().unwrap();
        let err_empty = verify_turnstile_token_at(
            &client,
            "http://127.0.0.1:1/never",
            "sec",
            "   ",
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err_empty, TurnstileVerifyError::MissingOrInvalidToken);

        let oversized = "a".repeat(MAX_TURNSTILE_TOKEN_BYTES + 1);
        let err_big = verify_turnstile_token_at(
            &client,
            "http://127.0.0.1:1/never",
            "sec",
            &oversized,
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err_big, TurnstileVerifyError::MissingOrInvalidToken);
    }

    #[tokio::test]
    async fn verifies_hostname_on_success() {
        let url = spawn_mock_siteverify(Router::new().route("/siteverify", post(|| async {
            Json(serde_json::json!({"success": true, "hostname": "example.org"}))
        }))).await;
        let client = build_turnstile_http_client().unwrap();
        for (host, expected) in [("EXAMPLE.org", true), ("example.org.", true), ("other.example", false)] {
            let result = verify_turnstile_token_with_hostname(&client, &url, "sec", "token", None, Some(host)).await;
            assert_eq!(result.is_ok(), expected);
        }
    }

    #[tokio::test]
    async fn verifies_success_and_rejection_against_mock_server() {
        let app = Router::new().route(
            "/siteverify",
            post(|Json(body): Json<Value>| async move {
                let tok = body.get("response").and_then(|v| v.as_str()).unwrap_or("");
                let sec = body.get("secret").and_then(|v| v.as_str()).unwrap_or("");
                if sec == "valid-secret" && tok == "valid-token" {
                    Json(serde_json::json!({ "success": true, "error-codes": [] }))
                } else {
                    Json(serde_json::json!({
                        "success": false,
                        "error-codes": ["invalid-input-response"]
                    }))
                }
            }),
        );
        let url = spawn_mock_siteverify(app).await;
        let client = build_turnstile_http_client().unwrap();

        let ok = verify_turnstile_token_at(
            &client,
            &url,
            "valid-secret",
            "valid-token",
            Some("203.0.113.10"),
        )
        .await;
        assert!(ok.is_ok());

        let rej = verify_turnstile_token_at(
            &client,
            &url,
            "valid-secret",
            "bad-token",
            Some("203.0.113.10"),
        )
        .await
        .unwrap_err();
        assert_eq!(
            rej,
            TurnstileVerifyError::Rejected(vec!["invalid-input-response".to_string()])
        );
    }

    #[tokio::test]
    async fn rejects_inconsistent_siteverify_responses_without_echoing_values() {
        let client = build_turnstile_http_client().unwrap();
        for (status, body) in [
            (StatusCode::ACCEPTED, serde_json::json!({ "success": true })),
            (StatusCode::OK, serde_json::json!({ "success": true, "error-codes": ["unexpected-value"] })),
            (StatusCode::OK, serde_json::json!({ "success": "unexpected-value" })),
        ] {
            let app = Router::new().route(
                "/siteverify",
                post(move || async move { (status, Json(body)) }),
            );
            let endpoint = spawn_mock_siteverify(app).await;
            let result = verify_turnstile_token_at(&client, &endpoint, "mock", "test", None).await;
            let Err(TurnstileVerifyError::Unavailable(reason)) = result else {
                panic!("不正な応答は検証サービス障害として扱う");
            };
            assert!(!reason.contains("unexpected-value"));
        }
    }

    #[tokio::test]
    async fn fails_closed_on_http_error_or_invalid_json() {
        let app_err = Router::new().route(
            "/siteverify",
            post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "upstream error") }),
        );
        let url_err = spawn_mock_siteverify(app_err).await;
        let client = build_turnstile_http_client().unwrap();
        assert!(matches!(
            verify_turnstile_token_at(&client, &url_err, "sec", "tok", None).await,
            Err(TurnstileVerifyError::Unavailable(_))
        ));

        let app_bad_json = Router::new().route(
            "/siteverify",
            post(|| async { (StatusCode::OK, "not-json") }),
        );
        let url_bad_json = spawn_mock_siteverify(app_bad_json).await;
        assert!(matches!(
            verify_turnstile_token_at(&client, &url_bad_json, "sec", "tok", None).await,
            Err(TurnstileVerifyError::Unavailable(_))
        ));
    }
}
