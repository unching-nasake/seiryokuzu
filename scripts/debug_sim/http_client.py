"""
標準ライブラリのみ・プロキシ無効化の軽量 JSON HTTP クライアントと管理者認証ヘルパー。
"""

from __future__ import annotations

import http.cookies
import json
import time
import urllib.error
import urllib.request
from typing import Any


class ApiError(RuntimeError):
    def __init__(self, status: int, message: str, code: str | None = None, body: Any = None):
        super().__init__(f"HTTP {status}: {message}" + (f" (code={code})" if code else ""))
        self.status = status
        self.message = message
        self.code = code
        self.body = body


class HttpClient:
    """標準ライブラリのみ・プロキシ無効化の軽量 JSON HTTP クライアント。"""

    def __init__(self, base_url: str, timeout: float = 30.0):
        self.base_url = base_url.rstrip("/")
        self.timeout = timeout
        self._opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def request(
        self,
        method: str,
        path: str,
        payload: dict[str, Any] | None = None,
        cookies: dict[str, str] | None = None,
        headers: dict[str, str] | None = None,
        max_retries: int = 6,
        retry_network_errors: bool = True,
    ) -> tuple[Any, dict[str, str]]:
        url = f"{self.base_url}{path}"
        data = json.dumps(payload).encode("utf-8") if payload is not None else None
        req_headers = {
            "Origin": self.base_url,
            "Accept": "application/json",
        }
        if data is not None:
            req_headers["Content-Type"] = "application/json"
        if cookies:
            req_headers["Cookie"] = "; ".join(f"{k}={v}" for k, v in cookies.items())
        if headers:
            req_headers.update(headers)

        for attempt in range(max_retries + 1):
            req = urllib.request.Request(url, data=data, headers=req_headers, method=method)
            try:
                with self._opener.open(req, timeout=self.timeout) as resp:
                    raw = resp.read().decode("utf-8")
                    set_cookies: dict[str, str] = {}
                    for sc in resp.headers.get_all("Set-Cookie") or []:
                        jar = http.cookies.SimpleCookie()
                        jar.load(sc)
                        for key, morsel in jar.items():
                            set_cookies[key] = morsel.value
                    return (json.loads(raw) if raw else None), set_cookies
            except urllib.error.HTTPError as e:
                raw = e.read().decode("utf-8", errors="replace")
                parsed: Any = None
                msg = raw
                code = None
                try:
                    parsed = json.loads(raw)
                    if isinstance(parsed, dict):
                        msg = str(parsed.get("error", raw))
                        code = parsed.get("code")
                except json.JSONDecodeError:
                    pass
                if e.code == 429 and attempt < max_retries:
                    time.sleep(0.25 * (attempt + 1))
                    continue
                raise ApiError(e.code, msg, code, parsed) from None
            except urllib.error.URLError as e:
                if retry_network_errors and attempt < max_retries:
                    time.sleep(0.25 * (attempt + 1))
                    continue
                raise RuntimeError(f"接続エラー ({method} {path}): {e}") from e
        raise RuntimeError(f"リトライ上限超過 ({method} {path})")


def fetch_admin_board_state(
    client: HttpClient, admin_cookies: dict[str, str]
) -> tuple[int, str, int, int]:
    """(season_id, entity_generation, tick_number, max_ticks) を返す。"""
    try:
        sync_data, _ = client.request("GET", "/api/admin/debug/sync", cookies=admin_cookies)
        return (
            int(sync_data["season_id"]),
            str(sync_data["entity_generation"]),
            int(sync_data["tick_number"]),
            int(sync_data["max_ticks"]),
        )
    except ApiError as e:
        if e.status != 404:
            raise
    accounts_data, _ = client.request("GET", "/api/admin/debug/accounts", cookies=admin_cookies)
    season_status, _ = client.request("GET", "/api/season/status")
    return (
        int(accounts_data["season_id"]),
        str(accounts_data["entity_generation"]),
        int(season_status["tick_number"]),
        int(season_status["max_ticks"]),
    )


def admin_login(client: HttpClient, admin_id: str, admin_pass: str) -> dict[str, str]:
    _, cookies = client.request(
        "POST",
        "/api/admin/login",
        payload={"id": admin_id, "password": admin_pass},
    )
    if "seiryokuzu_admin_session" not in cookies:
        raise RuntimeError("管理者ログインに失敗しました（Cookie が返されませんでした）")
    return cookies


def impersonate_user(
    client: HttpClient,
    admin_cookies: dict[str, str],
    entity_gen: str | None,
    user_id: int,
    *,
    for_bot: bool = True,
) -> dict[str, str] | None:
    """管理デバッグ API の代理ログインで指定ユーザーのセッション cookie を取得する。"""
    imp_res, imp_cookies = client.request(
        "POST",
        "/api/admin/debug/impersonate",
        payload={
            "user_id": user_id,
            "entity_generation": entity_gen,
            "for_bot": bool(for_bot),
        },
        cookies=admin_cookies,
        retry_network_errors=False,
    )
    session_token = imp_cookies.get("seiryokuzu_session")
    if not session_token:
        user_obj = (imp_res or {}).get("user") or {}
        session_token = user_obj.get("token")
    if not session_token:
        return None
    return {"seiryokuzu_session": str(session_token)}
