#!/usr/bin/env python3
"""
現在の DB からマップ・ルール設定を読み取り（読み取り専用）、
デバッグモード・0 tick 開始の再利用可能なシミュレーション環境を起動するスクリプト。

主な安全設計:
  1. 元の DB (--source-db) は `?mode=ro` で読み取り専用参照し、一切変更しない。
  2. 既定では毎回新規の隔離ディレクトリ (server/data/debug-sim/<run-id>/) に専用 DB を作成する。
     既存 DB は無変更で拒否し、--reset / --no-reset は管理マーカーが一致し、
     かつ排他ロックを確保できた専用 DB に対してのみ許可する。
  3. デバッグ待受はループバックアドレス (127.0.0.1 / ::1 / localhost) に限定し、
     HTTP クライアントはプロキシ環境変数を無効化して直接接続する。
  4. /healthz の 200 だけでは起動成功とみなさず、起動した子プロセス自身が出力した
     bind 成功ログと起動識別 (boot_epoch) を確認してから管理リクエストを送る。
  5. --no-reset は非破壊の再開専用とし、マップ再生成・ルール上書き・シード・直接 SQL を一切行わない。
  6. 子プロセスは Popen 直後から追跡し、正常停止 (exit code 0・強制終了なし) を確認できた場合だけ
     直接 SQL 更新へ進む。失敗・中断・例外時も自分の子だけを確実に回収する。
"""

from __future__ import annotations

import argparse
import contextlib
import http.cookies
import ipaddress
import json
import os
import random
import re
import secrets
import signal
import sqlite3
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

if os.name == "nt":
    import msvcrt
else:
    import fcntl

# リポジトリルート（scripts/ の親ディレクトリ）
REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_SOURCE_DB = Path(r"D:\Projects\seiryokuzu\server\data\seiryokuzu.db")
DEFAULT_SIM_ROOT = REPO_ROOT / "server" / "data" / "debug-sim"
MARKER_FILENAME = ".seiryokuzu-debug-sim-marker.json"
LOCK_FILENAME = ".seiryokuzu-debug-sim.lock"
MARKER_SCHEMA_VERSION = 1

READY_LINE_RE = re.compile(r"サーバー起動完了:\s*(https?://\S+)")
BOOT_EPOCH_RE = re.compile(r"boot_epoch=(\d+)")

# それらしい国名（勢力名）リスト
FACTION_NAMES: list[str] = [
    "アルカディア王国",
    "ヴァルハラ帝国",
    "セレスティア連邦",
    "アウロラ共和国",
    "ノヴァリス公国",
    "ソルティス皇国",
    "エリュシオン連合",
    "グランディア王国",
    "ミストラル自由国",
    "レオンハルト帝国",
    "ベルヴェディア公国",
    "クロノス連邦",
    "アトランティス共和国",
    "オリオン商業同盟",
    "ルミナス王国",
    "ドラゴニア皇国",
    "サフィール公国",
    "イグニス連邦",
    "ヴェリタス共和国",
    "ステラリス王国",
    "ノルディア連合",
    "フロレンティア公国",
    "カルミア自由都市",
    "テンプエスト帝国",
    "エメラルド連邦",
    "アヴァロン王国",
    "シルヴァニア公国",
    "ヘリオス共和国",
    "オメガ商業連合",
    "蒼穹皇国",
    "白銀王国",
    "紅蓮帝国",
]

# それらしい同盟名リスト
ALLIANCE_NAMES: list[str] = [
    "北方防衛同盟",
    "中央協調機構",
    "黎明盟約",
    "黄金商業同盟",
    "星辰連合",
    "蒼海条約機構",
    "鉄壁防衛条約",
    "翡翠協調同盟",
    "暁光同盟",
    "極東安全保障条約",
]

# それらしいユーザー名（英数字＋アンダースコアのサーバー検証を通る形式）
USER_NAME_POOL: list[str] = [
    "Aoi_Sato",
    "Ren_Takahashi",
    "Hina_Tanaka",
    "Haruto_Watanabe",
    "Yui_Ito",
    "Sota_Yamamoto",
    "Mio_Nakamura",
    "Riku_Kobayashi",
    "Sakura_Kato",
    "Kaito_Yoshida",
    "Mei_Yamada",
    "Yuto_Sasaki",
    "Akari_Yamaguchi",
    "Hinata_Matsumoto",
    "Koharu_Inoue",
    "Minato_Kimura",
    "Tsumugi_Hayashi",
    "Itsuki_Shimizu",
    "Ema_Yamazaki",
    "Asahi_Mori",
    "Rina_Abe",
    "Daiki_Ikeda",
    "Nana_Hashimoto",
    "Takumi_Yamashita",
    "Kanon_Ishikawa",
    "Shota_Nakajima",
    "Yuna_Maeda",
    "Kenta_Fujita",
    "Sora_Ogawa",
    "Airi_Okada",
    "Arthur_Pendragon",
    "Elena_Vance",
    "Marcus_Aurelius",
    "Clara_Schmidt",
    "Lucas_Moreau",
    "Sofia_Rossi",
    "Noah_Fischer",
    "Amelie_Laurent",
    "Leo_Lindqvist",
    "Mia_Novak",
    "Viktor_Kovacs",
    "Freya_Hansen",
    "Julian_Weber",
    "Iris_DeVries",
    "Mateo_Silva",
    "Nora_Berg",
    "Felix_Keller",
    "Lina_Holm",
    "Theo_Dubois",
    "Anna_Kowalska",
]


class SafetyError(RuntimeError):
    """DB 保護・待受安全性・プロセス同一性などの安全性違反エラー。"""


class ApiError(RuntimeError):
    def __init__(self, status: int, message: str, code: str | None = None, body: Any = None):
        super().__init__(f"HTTP {status}: {message}" + (f" (code={code})" if code else ""))
        self.status = status
        self.message = message
        self.code = code
        self.body = body


@dataclass(frozen=True)
class StopOutcome:
    returncode: int | None
    graceful: bool
    forced_kill: bool
    timed_out: bool


class InstanceLock:
    """シミュレーション用 DB ディレクトリ単位の排他ロック（並行起動・削除競合を防止）。"""

    def __init__(self, lock_path: Path):
        self.lock_path = lock_path
        self._fh: Any = None

    def acquire(self) -> None:
        self.lock_path.parent.mkdir(parents=True, exist_ok=True)
        fh = open(self.lock_path, "a+b")
        try:
            fh.seek(0, os.SEEK_END)
            if fh.tell() == 0:
                fh.write(b"\0")
                fh.flush()
            fh.seek(0)
            if os.name == "nt":
                msvcrt.locking(fh.fileno(), msvcrt.LK_NBLCK, 1)
            else:
                fcntl.flock(fh.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError as e:
            fh.close()
            raise SafetyError(
                f"別のプロセスがこの DB ディレクトリを使用中です ({self.lock_path}): {e}"
            ) from e
        self._fh = fh

    def release(self) -> None:
        if self._fh is None:
            return
        fh = self._fh
        self._fh = None
        try:
            fh.seek(0)
            if os.name == "nt":
                with contextlib.suppress(OSError):
                    msvcrt.locking(fh.fileno(), msvcrt.LK_UNLCK, 1)
            else:
                with contextlib.suppress(OSError):
                    fcntl.flock(fh.fileno(), fcntl.LOCK_UN)
        finally:
            fh.close()

    def __enter__(self) -> "InstanceLock":
        self.acquire()
        return self

    def __exit__(self, _exc_type: Any, _exc: Any, _tb: Any) -> None:
        self.release()


def validate_loopback_bind(bind_addr: str) -> tuple[str, int, str]:
    """
    待受アドレスをループバック (127.0.0.1 / ::1 / localhost) のみに限定して検証する。
    (normalized_host, port, formatted_bind_addr) を返す。
    """
    raw = bind_addr.strip()
    if not raw:
        raise SafetyError("--bind が空です。")

    if raw.startswith("["):
        if "]:" not in raw:
            raise SafetyError(f"--bind の形式が不正です: {bind_addr}")
        host_part, port_part = raw[1:].split("]:", 1)
        is_v6_bracket = True
    else:
        if raw.count(":") != 1:
            raise SafetyError(f"--bind の形式が不正です（IPv6 は [::1]:3001 形式を使用してください）: {bind_addr}")
        host_part, port_part = raw.split(":", 1)
        is_v6_bracket = False

    if not port_part.isdigit():
        raise SafetyError(f"--bind のポート番号が不正です: {bind_addr}")
    port = int(port_part)
    if port < 0 or port > 65535:
        raise SafetyError(f"--bind のポート番号が範囲外です (0..=65535): {port}")

    host_clean = host_part.strip()
    if host_clean.lower() == "localhost":
        normalized_host = "127.0.0.1"
        formatted = f"{normalized_host}:{port}"
        return normalized_host, port, formatted

    try:
        ip = ipaddress.ip_address(host_clean)
    except ValueError as e:
        raise SafetyError(f"デバッグ待受はループバックアドレスのみ許可されています: {bind_addr}") from e

    if not ip.is_loopback:
        raise SafetyError(
            f"デバッグ待受はループバックアドレス (127.0.0.1 / ::1 / localhost) のみ許可されています: {bind_addr}"
        )

    normalized_host = str(ip)
    formatted = f"[{normalized_host}]:{port}" if (ip.version == 6 or is_v6_bracket) else f"{normalized_host}:{port}"
    return normalized_host, port, formatted


def paths_refer_to_same_file(a: Path, b: Path) -> bool:
    """パス文字列の正規化および実体ファイル同一性 (inode/file index) で同一性を判定する。"""
    try:
        if a.resolve() == b.resolve():
            return True
    except OSError:
        pass
    if a.exists() and b.exists():
        try:
            if os.path.samefile(a, b):
                return True
        except OSError:
            pass
    return False


def db_related_files(db_path: Path) -> list[Path]:
    return [Path(f"{db_path}{suffix}") for suffix in ("", "-wal", "-shm")]


def existing_db_files(db_path: Path) -> list[Path]:
    return [p for p in db_related_files(db_path) if p.exists()]


def marker_path_for(db_path: Path) -> Path:
    return db_path.parent / MARKER_FILENAME


def lock_path_for(db_path: Path) -> Path:
    return db_path.parent / LOCK_FILENAME


def write_managed_marker(db_path: Path) -> None:
    marker_file = marker_path_for(db_path)
    data = {
        "schema_version": MARKER_SCHEMA_VERSION,
        "managed_by": "scripts/start_debug_sim.py",
        "db_filename": db_path.name,
        "created_at": datetime.now(timezone.utc).isoformat(),
    }
    marker_file.parent.mkdir(parents=True, exist_ok=True)
    tmp_path = marker_file.with_suffix(".tmp")
    tmp_path.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding="utf-8")
    os.replace(tmp_path, marker_file)


def verify_managed_marker(db_path: Path) -> bool:
    """対象 DB がこのスクリプト管理下の専用 DB であることをマーカーで検証する。"""
    marker_file = marker_path_for(db_path)
    if not marker_file.exists():
        return False
    try:
        data = json.loads(marker_file.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return False
    return (
        isinstance(data, dict)
        and data.get("managed_by") == "scripts/start_debug_sim.py"
        and data.get("db_filename") == db_path.name
    )


def validate_db_target(
    source_db: Path,
    target_db: Path,
    *,
    reset: bool,
    no_reset: bool,
) -> None:
    """
    ロック取得後に、対象 DB パスへの操作 (新規作成 / --reset / --no-reset) が安全か検証する。
    """
    for candidate in db_related_files(source_db):
        if paths_refer_to_same_file(candidate, target_db):
            raise SafetyError(
                f"--db-path に --source-db と同一のファイルは指定できません: {target_db}"
            )
    for target_file in db_related_files(target_db):
        if paths_refer_to_same_file(source_db, target_file):
            raise SafetyError(
                f"--db-path 関連ファイルが --source-db と衝突しています: {target_file}"
            )

    existing = existing_db_files(target_db)
    is_managed = verify_managed_marker(target_db)

    if no_reset:
        if not target_db.exists():
            raise SafetyError(
                f"--no-reset が指定されましたが、再開対象の DB が見つかりません: {target_db}"
            )
        if not is_managed:
            raise SafetyError(
                f"--no-reset は管理マーカー一致の専用 DB のみ許可されます（所有不明のため拒否）: {target_db}"
            )
        return

    if reset:
        if existing and not is_managed:
            raise SafetyError(
                f"--reset は管理マーカー一致の専用 DB のみ許可されます（所有不明 DB の破壊防止のため拒否）: {target_db}"
            )
        return

    # 既定モード: 既存ファイルがあれば無変更で拒否
    if existing:
        names = ", ".join(p.name for p in existing)
        raise SafetyError(
            f"既存の DB ファイルが存在するため無変更で中止しました ({names})。"
            "新規起動する場合は別パス/既定パスを使い、管理下 DB の再開は --no-reset、"
            "管理下 DB の初期化は --reset を明示してください。"
        )


def remove_db_files_safely(db_path: Path) -> None:
    """必ず InstanceLock 保持下かつ verify_managed_marker 検証済みの対象のみ削除する。"""
    for p in db_related_files(db_path):
        if p.exists():
            p.unlink()


class HttpClient:
    """標準ライブラリのみ・プロキシ無効化の軽量 JSON HTTP クライアント。"""

    def __init__(self, base_url: str, timeout: float = 30.0):
        self.base_url = base_url.rstrip("/")
        self.timeout = timeout
        # 環境変数 HTTP_PROXY / HTTPS_PROXY 等による外部転送を完全に無効化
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


class ManagedServer:
    """
    Popen 成功直後から子プロセスを追跡し、
    子自身の bind 成功確認・boot_epoch 確認・正常停止・確実回収を保証する管理ラッパ。
    """

    def __init__(
        self,
        cmd: list[str],
        cwd: Path,
        env: dict[str, str],
        *,
        expected_base_url: str | None = None,
        previous_boot_epoch: int | None = None,
        stop_timeout_secs: float = 15.0,
        startup_timeout_secs: float = 30.0,
        echo_output: bool = True,
    ):
        self.cmd = cmd
        self.cwd = cwd
        self.env = env
        self.expected_base_url = expected_base_url.rstrip("/") if expected_base_url else None
        self.previous_boot_epoch = previous_boot_epoch
        self.stop_timeout_secs = stop_timeout_secs
        self.startup_timeout_secs = startup_timeout_secs
        self.echo_output = echo_output

        self.proc: subprocess.Popen[str] | None = None
        self.actual_base_url: str | None = None
        self.boot_epoch: int | None = None
        self.last_stop_outcome: StopOutcome | None = None

        self._event = threading.Event()
        self._lock = threading.Lock()
        self._reader_thread: threading.Thread | None = None
        self._recent_lines: list[str] = []
        self._stopped = False

    def start(self) -> None:
        popen_kwargs: dict[str, Any] = {
            "cwd": str(self.cwd),
            "env": self.env,
            "stdout": subprocess.PIPE,
            "stderr": subprocess.STDOUT,
            "text": True,
            "encoding": "utf-8",
            "errors": "replace",
            "bufsize": 1,
        }
        if os.name == "nt":
            popen_kwargs["creationflags"] = subprocess.CREATE_NEW_PROCESS_GROUP
        else:
            popen_kwargs["start_new_session"] = True

        # Popen 成功直後から必ず self.proc を保持し、以降の失敗経路でも回収できるようにする
        self.proc = subprocess.Popen(self.cmd, **popen_kwargs)
        self._stopped = False
        self._reader_thread = threading.Thread(
            target=self._read_output_loop,
            args=(self.proc,),
            daemon=True,
        )
        self._reader_thread.start()

        try:
            self._wait_for_child_ready()
            self._wait_for_health()
        except Exception:
            self.stop_gracefully()
            raise

    def _read_output_loop(self, proc: subprocess.Popen[str]) -> None:
        assert proc.stdout is not None
        for line in proc.stdout:
            text = line.rstrip("\r\n")
            if self.echo_output:
                print(text, flush=True)
            with self._lock:
                self._recent_lines.append(text)
                if len(self._recent_lines) > 80:
                    del self._recent_lines[0]
                if self.boot_epoch is None:
                    m_epoch = BOOT_EPOCH_RE.search(text)
                    if m_epoch:
                        self.boot_epoch = int(m_epoch.group(1))
                if self.actual_base_url is None:
                    m_ready = READY_LINE_RE.search(text)
                    if m_ready:
                        self.actual_base_url = m_ready.group(1).rstrip("/")
                        self._event.set()
        self._event.set()

    def _wait_for_child_ready(self) -> None:
        assert self.proc is not None
        deadline = time.monotonic() + self.startup_timeout_secs
        while time.monotonic() < deadline:
            if self._event.wait(timeout=0.05):
                break
            if self.proc.poll() is not None:
                break

        with self._lock:
            ready_url = self.actual_base_url
            boot_epoch = self.boot_epoch
            tail = "\n".join(self._recent_lines[-10:])

        if ready_url is None:
            rc = self.proc.poll()
            raise SafetyError(
                f"子プロセス自身が bind・起動完了を通知する前に終了またはタイムアウトしました "
                f"(exit={rc})。ポート競合の可能性があります。既存サーバーへは一切リクエストを送信していません。\n{tail}"
            )
        if self.proc.poll() is not None:
            raise SafetyError(
                f"起動通知後に子プロセスが終了しました (exit={self.proc.returncode})。\n{tail}"
            )
        if self.expected_base_url and not self.expected_base_url.endswith(":0"):
            if ready_url != self.expected_base_url:
                raise SafetyError(
                    f"子プロセスの待受 URL ({ready_url}) が想定 ({self.expected_base_url}) と一致しません。"
                )
        if self.previous_boot_epoch is not None:
            if boot_epoch is None or boot_epoch <= self.previous_boot_epoch:
                raise SafetyError(
                    f"再起動後の boot_epoch ({boot_epoch}) が前回 ({self.previous_boot_epoch}) より進んでいないため、"
                    "別インスタンスの可能性があり中止します。"
                )

    def _wait_for_health(self) -> None:
        assert self.proc is not None
        assert self.actual_base_url is not None
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        url = f"{self.actual_base_url}/healthz"
        deadline = time.monotonic() + self.startup_timeout_secs
        while time.monotonic() < deadline:
            if self.proc.poll() is not None:
                raise SafetyError(
                    f"ヘルスチェック中に子プロセスが終了しました (exit={self.proc.returncode})"
                )
            try:
                with opener.open(url, timeout=2.0) as resp:
                    if resp.status == 200:
                        body = json.loads(resp.read().decode("utf-8"))
                        if isinstance(body, dict) and body.get("ok") is True:
                            self.ensure_alive()
                            return
            except Exception:
                time.sleep(0.05)
        raise TimeoutError(f"ヘルスチェックがタイムアウトしました: {url}")

    def ensure_alive(self) -> None:
        if self.proc is None or self.proc.poll() is not None:
            rc = None if self.proc is None else self.proc.returncode
            raise SafetyError(f"管理対象の子プロセスが既に終了しています (exit={rc})")

    def stop_gracefully(self) -> StopOutcome:
        if self.proc is None:
            outcome = StopOutcome(returncode=None, graceful=True, forced_kill=False, timed_out=False)
            self.last_stop_outcome = outcome
            return outcome
        if self._stopped and self.last_stop_outcome is not None:
            return self.last_stop_outcome

        proc = self.proc
        forced_kill = False
        timed_out = False

        if proc.poll() is None:
            try:
                if os.name == "nt":
                    proc.send_signal(signal.CTRL_BREAK_EVENT)
                else:
                    proc.terminate()
                proc.wait(timeout=self.stop_timeout_secs)
            except subprocess.TimeoutExpired:
                timed_out = True
                forced_kill = True
                with contextlib.suppress(OSError):
                    proc.kill()
                proc.wait(timeout=5.0)
            except (OSError, ValueError):
                if proc.poll() is None:
                    forced_kill = True
                    with contextlib.suppress(OSError):
                        proc.kill()
                    proc.wait(timeout=5.0)

        if self._reader_thread is not None:
            self._reader_thread.join(timeout=2.0)
        if proc.stdout is not None:
            with contextlib.suppress(OSError):
                proc.stdout.close()

        rc = proc.returncode
        graceful = (not forced_kill) and (not timed_out) and (rc == 0)
        outcome = StopOutcome(
            returncode=rc,
            graceful=graceful,
            forced_kill=forced_kill,
            timed_out=timed_out,
        )
        self.last_stop_outcome = outcome
        self._stopped = True
        return outcome

    def require_clean_stop(self) -> None:
        outcome = self.stop_gracefully()
        if not outcome.graceful:
            raise SafetyError(
                "サーバーが正常停止しなかったため、直接 SQL 更新および成功処理を中止します "
                f"(returncode={outcome.returncode}, timed_out={outcome.timed_out}, forced_kill={outcome.forced_kill})"
            )


def load_source_db_config(source_db: Path) -> dict[str, Any]:
    """
    元の DB を読み取り専用 (?mode=ro) で開き、単一の読み取りトランザクション内で
    現在のシーズン ID・そのシーズンの盤面設定・ルール設定を同一時点から取得する。
    """
    if not source_db.exists():
        raise FileNotFoundError(f"設定読み取り元 DB が見つかりません: {source_db}")

    ro_uri = f"file:{source_db.resolve().as_posix()}?mode=ro"
    conn = sqlite3.connect(ro_uri, uri=True, isolation_level=None)
    conn.row_factory = sqlite3.Row
    try:
        conn.execute("BEGIN")
        try:
            cur = conn.cursor()
            cur.execute(
                """
                SELECT key, value FROM game_settings
                WHERE key IN ('last_active_season_id', 'ap_config', 'cost_config', 'game_rules')
                """
            )
            raw_settings = {row["key"]: row["value"] for row in cur.fetchall()}

            season_id: int | None = None
            raw_sid = raw_settings.get("last_active_season_id")
            if raw_sid is not None:
                try:
                    parsed_sid = int(str(raw_sid).strip())
                    if parsed_sid > 0:
                        season_id = parsed_sid
                except ValueError:
                    season_id = None

            if season_id is not None:
                cur.execute(
                    """
                    SELECT season_id, board_width, board_height, land_ratio_pct,
                           continent_ratio_pct, max_island_count, max_lake_count,
                           seed, max_lake_area_pct
                    FROM season_map_meta
                    WHERE season_id = ?
                    """,
                    (season_id,),
                )
                meta = cur.fetchone()
            else:
                cur.execute(
                    """
                    SELECT season_id, board_width, board_height, land_ratio_pct,
                           continent_ratio_pct, max_island_count, max_lake_count,
                           seed, max_lake_area_pct
                    FROM season_map_meta
                    ORDER BY season_id DESC
                    LIMIT 1
                    """
                )
                meta = cur.fetchone()

            if meta is None:
                if season_id is not None:
                    raise RuntimeError(
                        f"現在シーズン (season_id={season_id}) の season_map_meta が見つかりません: {source_db}"
                    )
                raise RuntimeError(f"season_map_meta が空です: {source_db}")

            map_params = {
                "width": int(meta["board_width"]),
                "height": int(meta["board_height"]),
                "land_ratio_pct": int(meta["land_ratio_pct"]),
                "continent_ratio_pct": int(meta["continent_ratio_pct"]),
                "max_island_count": meta["max_island_count"],
                "max_lake_count": meta["max_lake_count"],
                "max_lake_area_pct": int(meta["max_lake_area_pct"]) if meta["max_lake_area_pct"] is not None else 20,
                "seed": int(meta["seed"]),
            }
            result = {
                "season_id": int(meta["season_id"]),
                "map_params": map_params,
                "ap_config": json.loads(raw_settings["ap_config"]) if "ap_config" in raw_settings else None,
                "cost_config": json.loads(raw_settings["cost_config"]) if "cost_config" in raw_settings else None,
                "game_rules": json.loads(raw_settings["game_rules"]) if "game_rules" in raw_settings else None,
            }
            conn.execute("COMMIT")
            return result
        except Exception:
            with contextlib.suppress(sqlite3.Error):
                conn.execute("ROLLBACK")
            raise
    finally:
        conn.close()


def resolve_server_binary(explicit_bin: Path | None, auto_build: bool) -> Path:
    if explicit_bin is not None:
        if not explicit_bin.exists():
            raise FileNotFoundError(f"指定されたサーバーバイナリが見つかりません: {explicit_bin}")
        return explicit_bin.resolve()

    exe_name = "seiryokuzu-server.exe" if os.name == "nt" else "seiryokuzu-server"
    candidates = [
        REPO_ROOT / "server" / "target" / "debug" / exe_name,
        REPO_ROOT / "server" / "target" / "release" / exe_name,
    ]
    for path in candidates:
        if path.exists():
            return path

    if not auto_build:
        raise FileNotFoundError(
            "サーバーバイナリが見つかりません。先に `cargo build --locked` を実行するか --server-bin を指定してください"
        )

    print("[setup] サーバーバイナリをビルドしています (cargo build --locked)...")
    subprocess.run(
        ["cargo", "build", "--locked"],
        cwd=REPO_ROOT / "server",
        check=True,
    )
    debug_bin = REPO_ROOT / "server" / "target" / "debug" / exe_name
    if not debug_bin.exists():
        raise FileNotFoundError(f"ビルド後もバイナリが見つかりません: {debug_bin}")
    return debug_bin


def build_server_env(
    db_path: Path,
    bind_addr: str,
    admin_id: str,
    admin_pass: str,
    static_dir: Path | None,
    backup_dir: Path,
) -> dict[str, str]:
    env = os.environ.copy()
    env.update(
        {
            "SEIRYOKUZU_BIND_ADDR": bind_addr,
            "SEIRYOKUZU_DB_PATH": str(db_path),
            "SEIRYOKUZU_BACKUP_DIR": str(backup_dir),
            "SEIRYOKUZU_STATIC_DIR": str(static_dir) if static_dir else "",
            "SEIRYOKUZU_DEVMODE": "1",
            "SEIRYOKUZU_ADMIN_ID": admin_id,
            "SEIRYOKUZU_ADMIN_PASS": admin_pass,
            "SEIRYOKUZU_COOKIE_SECURE": "0",
            "SEIRYOKUZU_TRUST_PROXY": "0",
            "SEIRYOKUZU_REGISTER_DAILY_LIMIT_PER_IP": "0",
            "SEIRYOKUZU_MAX_USERS_PER_SEASON": "0",
            "SEIRYOKUZU_BACKUP_INTERVAL_HOURS": "0",
        }
    )
    return env


def build_server_command(server_bin: Path) -> list[str]:
    if server_bin.suffix.lower() == ".py":
        return [sys.executable, "-u", str(server_bin)]
    return [str(server_bin)]


def build_names(rng: random.Random, count: int, pool: list[str], fallback_prefix: str) -> list[str]:
    shuffled = list(pool)
    rng.shuffle(shuffled)
    result: list[str] = []
    used: set[str] = set()
    for name in shuffled:
        if len(result) >= count:
            break
        result.append(name)
        used.add(name)
    seq = 1
    while len(result) < count:
        candidate = f"{fallback_prefix}{seq}"
        seq += 1
        if candidate not in used:
            used.add(candidate)
            result.append(candidate)
    return result


def choose_alliance_groups(
    rng: random.Random,
    faction_ids: list[int],
    max_members: int,
    max_alliances: int | None = None,
    min_alliances: int = 1,
) -> list[list[int]]:
    """同盟構成数と同盟数が上下限の範囲内に収まるようにランダムな勢力グループを作る。"""
    if len(faction_ids) < 2:
        return []
    if max_alliances is not None and max_alliances <= 0:
        return []
    effective_max = len(faction_ids) if max_members == 0 else min(max_members, len(faction_ids))
    if effective_max < 2:
        return []

    max_possible = len(faction_ids) // 2
    if max_alliances is None:
        alliance_upper = min(max_possible, max(1, len(faction_ids) // 3))
    else:
        alliance_upper = min(max_alliances, max_possible)
    if alliance_upper < 1:
        return []

    alliance_lower = min(max(0, min_alliances), alliance_upper)
    target_alliance_count = rng.randint(alliance_lower, alliance_upper)
    if target_alliance_count <= 0:
        return []

    shuffled = list(faction_ids)
    rng.shuffle(shuffled)
    groups: list[list[int]] = []
    idx = 0
    while len(groups) < target_alliance_count and (len(shuffled) - idx) >= 2:
        remain = len(shuffled) - idx
        size_upper = min(effective_max, remain)
        size = rng.randint(2, size_upper)
        groups.append(shuffled[idx : idx + size])
        idx += size
    return groups


def pick_random_war_pairs(
    rng: random.Random,
    faction_ids: list[int],
    alliance_groups: list[list[int]],
    max_wars: int | None = None,
) -> list[tuple[int, int]]:
    """同盟内同士を避けつつランダムな戦争ペアを選出する。"""
    if len(faction_ids) < 2:
        return []
    if max_wars is not None and max_wars <= 0:
        return []
    alliance_of: dict[int, int] = {}
    for idx, grp in enumerate(alliance_groups):
        for fid in grp:
            alliance_of[fid] = idx

    candidates: list[tuple[int, int]] = []
    for i, a in enumerate(faction_ids):
        for b in faction_ids[i + 1 :]:
            if a in alliance_of and alliance_of.get(a) == alliance_of.get(b):
                continue
            candidates.append((a, b) if rng.random() < 0.5 else (b, a))

    if not candidates:
        return []
    rng.shuffle(candidates)
    if max_wars is None:
        upper = min(len(candidates), max(2, len(faction_ids) // 2))
    else:
        upper = min(len(candidates), max_wars)
    if upper < 1:
        return []
    war_count = rng.randint(1, upper)
    return candidates[:war_count]


def populate_world_in_db(
    db_path: Path,
    season_id: int,
    total_users: int,
    faction_max_members: int,
    alliance_max_members: int,
    initial_ap: int,
    enable_auto_paint: bool,
    rng: random.Random,
    *,
    forced_alliance_groups: list[list[int]] | None = None,
    forced_war_pairs: list[tuple[int, int]] | None = None,
    attacker_ally_join_prob: float = 0.5,
    max_alliances: int | None = None,
    min_alliances: int = 1,
    max_wars: int | None = None,
) -> dict[str, Any]:
    """
    サーバー正常停止後に SQLite を更新する:
      - seed_factions で作成した勢力・初期ユーザーを国名/人名にリネーム
      - 残りユーザーを同じ Argon2id ハッシュで追加し、faction_max_members 以内でランダム配分
      - alliance_max_members 以内でランダムに同盟を結成
      - 非同盟ペア同士でランダムに開戦 (server/src/db/wars.rs の declare() / join() と同一 SQL)
      - 侵略側の同盟国もランダムに参戦させる
    """
    now = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%f000Z")
    conn = sqlite3.connect(str(db_path))
    conn.row_factory = sqlite3.Row
    try:
        conn.execute("BEGIN IMMEDIATE")

        factions = conn.execute(
            "SELECT id, name, color_id, leader_user_id FROM factions WHERE season_id=? ORDER BY id",
            (season_id,),
        ).fetchall()
        users = conn.execute(
            "SELECT id, username, password_hash, faction_id FROM users ORDER BY id"
        ).fetchall()
        if not factions or not users:
            raise RuntimeError("seed_factions による初期勢力/ユーザーが見つかりません")

        pw_hash = users[0]["password_hash"]
        faction_names = build_names(rng, len(factions), FACTION_NAMES, "新興国")
        all_usernames = build_names(rng, total_users, USER_NAME_POOL, "Player_")

        faction_id_to_name: dict[int, str] = {}
        for row, new_name in zip(factions, faction_names):
            fid = int(row["id"])
            faction_id_to_name[fid] = new_name
            conn.execute("UPDATE factions SET name=? WHERE id=?", (new_name, fid))
            conn.execute(
                "UPDATE faction_history SET name=? WHERE season_id=? AND faction_id=?",
                (new_name, season_id, fid),
            )

        for row in users:
            conn.execute("UPDATE users SET username=? WHERE id=?", (f"__tmp_ren_{row['id']}", int(row["id"])))
        for idx, row in enumerate(users):
            uid = int(row["id"])
            conn.execute(
                "UPDATE users SET username=?, auto_paint_enabled=? WHERE id=?",
                (all_usernames[idx], 1 if enable_auto_paint else 0, uid),
            )

        faction_ids = [int(r["id"]) for r in factions]
        member_counts: dict[int, int] = {fid: 0 for fid in faction_ids}
        for row in users:
            fid = int(row["faction_id"])
            if fid in member_counts:
                member_counts[fid] += 1

        extra_usernames = all_usernames[len(users) :]
        unassigned_count = 0
        for uname in extra_usernames:
            candidates = [
                fid
                for fid in faction_ids
                if faction_max_members == 0 or member_counts[fid] < faction_max_members
            ]
            if candidates:
                assigned_fid = rng.choice(candidates)
                member_counts[assigned_fid] += 1
            else:
                assigned_fid = 0
                unassigned_count += 1

            cur = conn.execute(
                """
                INSERT INTO users (username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
                VALUES (?, ?, ?, ?, ?, ?)
                """,
                (uname, pw_hash, initial_ap, assigned_fid, 1 if enable_auto_paint else 0, now),
            )
            uid = cur.lastrowid
            if assigned_fid > 0:
                conn.execute(
                    """
                    INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at, joined_tick, joined_gen)
                    VALUES (?, ?, 0, ?, 0, 0)
                    """,
                    (assigned_fid, uid, now),
                )

        alliance_groups = (
            forced_alliance_groups
            if forced_alliance_groups is not None
            else choose_alliance_groups(
                rng,
                faction_ids,
                alliance_max_members,
                max_alliances=max_alliances,
                min_alliances=min_alliances,
            )
        )
        alliance_names = build_names(rng, len(alliance_groups), ALLIANCE_NAMES, "同盟")
        alliance_colors = list(range(100, 256))
        rng.shuffle(alliance_colors)
        created_alliances: list[dict[str, Any]] = []

        for g_idx, grp in enumerate(alliance_groups):
            aname = alliance_names[g_idx]
            acolor = alliance_colors[g_idx % len(alliance_colors)]
            cur_a = conn.execute(
                "INSERT INTO alliances (season_id, name, color_id) VALUES (?, ?, ?)",
                (season_id, aname, acolor),
            )
            aid = int(cur_a.lastrowid)
            for m_idx, fid in enumerate(grp):
                conn.execute(
                    """
                    INSERT INTO alliance_members (season_id, alliance_id, faction_id, designated)
                    VALUES (?, ?, ?, ?)
                    """,
                    (season_id, aid, fid, 1 if m_idx == 0 else 0),
                )
            created_alliances.append(
                {
                    "id": aid,
                    "name": aname,
                    "members": [faction_id_to_name[fid] for fid in grp],
                }
            )

        war_pairs = (
            forced_war_pairs
            if forced_war_pairs is not None
            else pick_random_war_pairs(rng, faction_ids, alliance_groups, max_wars=max_wars)
        )
        created_wars: list[tuple[str, str]] = []
        created_war_attacker_allies: list[list[str]] = []
        for war_idx, (attacker, defender) in enumerate(war_pairs):
            savepoint = f"sp_war_{war_idx}"
            conn.execute(f"SAVEPOINT {savepoint}")
            cur_w = conn.execute(
                """
                INSERT INTO campaigns(season_id, origin, target, started_at, attack_name, defense_name)
                SELECT ?, ?, ?, ?,
                  (SELECT name FROM alliances WHERE id=(SELECT alliance_id FROM alliance_members WHERE season_id=?1 AND faction_id=?2)),
                  (SELECT name FROM alliances WHERE id=(SELECT alliance_id FROM alliance_members WHERE season_id=?1 AND faction_id=?3))
                """,
                (season_id, attacker, defender, now),
            )
            war_id = cur_w.lastrowid
            for fid, attack in ((attacker, 1), (defender, 0)):
                conn.execute(
                    """
                    INSERT INTO war_members(war_id, fid, name, seat, attacking, joined)
                    SELECT ?, f.id, f.name, m.id, ?, CASE WHEN f.id=?3 OR NOT ?2 THEN 1 ELSE 0 END
                    FROM factions f
                    LEFT JOIN alliance_members m ON m.season_id=f.season_id AND m.faction_id=f.id
                    WHERE f.season_id=?4 AND (
                        f.id=?3 OR m.alliance_id=(SELECT alliance_id FROM alliance_members WHERE season_id=?4 AND faction_id=?3)
                    )
                    """,
                    (war_id, attack, fid, season_id),
                )
            cur_join = conn.execute(
                """
                INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, attacker_faction_id, started_at, war_id)
                SELECT c.season_id, min(?2, d.fid), max(?2, d.fid), ?2, ?3, d.war_id
                FROM war_roster d
                JOIN campaigns c ON c.id=d.war_id
                WHERE d.war_id=?1 AND d.attacking=0 AND d.alive AND d.representative IS NOT NULL
                  AND NOT EXISTS (
                    SELECT 1 FROM diplomacy_truces t
                    WHERE t.season_id=c.season_id AND t.faction_a=min(?2, d.fid) AND t.faction_b=max(?2, d.fid)
                  )
                ON CONFLICT(season_id, faction_a, faction_b) DO NOTHING
                """,
                (war_id, attacker, now),
            )
            if cur_join.rowcount > 0:
                conn.execute("UPDATE war_members SET joined=1 WHERE war_id=? AND fid=?", (war_id, attacker))
                conn.execute(
                    """
                    UPDATE factions SET protection_remaining_ticks=0
                    WHERE protection_remaining_ticks>0 AND id IN (
                        SELECT faction_a FROM diplomacy_wars WHERE war_id=?1
                        UNION
                        SELECT faction_b FROM diplomacy_wars WHERE war_id=?1
                    )
                    """,
                    (war_id,),
                )
                att_name = faction_id_to_name[attacker]
                def_name = faction_id_to_name[defender]
                conn.execute(
                    """
                    INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                    VALUES (?, 0, 0, 'システム', ?, ?, 'war', ?, 0, ?)
                    """,
                    (season_id, attacker, defender, f"{att_name} が {def_name} に宣戦布告した", now),
                )
                ally_rows = conn.execute(
                    "SELECT fid FROM war_members WHERE war_id=? AND attacking=1 AND joined=0 ORDER BY fid",
                    (war_id,),
                ).fetchall()
                joined_ally_names: list[str] = []
                for ally_row in ally_rows:
                    if rng.random() >= attacker_ally_join_prob:
                        continue
                    ally_fid = int(ally_row["fid"])
                    cur_ally_join = conn.execute(
                        """
                        INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, attacker_faction_id, started_at, war_id)
                        SELECT c.season_id, min(?2, d.fid), max(?2, d.fid), ?2, ?3, d.war_id
                        FROM war_roster d
                        JOIN campaigns c ON c.id=d.war_id
                        WHERE d.war_id=?1 AND d.attacking=0 AND d.alive AND d.representative IS NOT NULL
                          AND NOT EXISTS (
                            SELECT 1 FROM diplomacy_truces t
                            WHERE t.season_id=c.season_id AND t.faction_a=min(?2, d.fid) AND t.faction_b=max(?2, d.fid)
                          )
                        ON CONFLICT(season_id, faction_a, faction_b) DO NOTHING
                        """,
                        (war_id, ally_fid, now),
                    )
                    if cur_ally_join.rowcount > 0:
                        conn.execute("UPDATE war_members SET joined=1 WHERE war_id=? AND fid=?", (war_id, ally_fid))
                        conn.execute(
                            """
                            UPDATE factions SET protection_remaining_ticks=0
                            WHERE protection_remaining_ticks>0 AND id IN (
                                SELECT faction_a FROM diplomacy_wars WHERE war_id=?1
                                UNION
                                SELECT faction_b FROM diplomacy_wars WHERE war_id=?1
                            )
                            """,
                            (war_id,),
                        )
                        ally_name = faction_id_to_name[ally_fid]
                        conn.execute(
                            """
                            INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                            VALUES (?, 0, 0, 'システム', ?, ?, 'war', ?, 0, ?)
                            """,
                            (season_id, ally_fid, defender, f"{ally_name} が {att_name} 側で参戦した", now),
                        )
                        joined_ally_names.append(ally_name)
                conn.execute(f"RELEASE SAVEPOINT {savepoint}")
                created_wars.append((att_name, def_name))
                created_war_attacker_allies.append(joined_ally_names)
            else:
                conn.execute(f"ROLLBACK TO SAVEPOINT {savepoint}")
                conn.execute(f"RELEASE SAVEPOINT {savepoint}")

        conn.commit()
        return {
            "total_users": len(all_usernames),
            "faction_count": len(factions),
            "member_counts": sorted(member_counts.values(), reverse=True),
            "unassigned_count": unassigned_count,
            "alliances": created_alliances,
            "wars": created_wars,
            "war_attacker_allies": created_war_attacker_allies,
            "sample_usernames": all_usernames[:5],
            "faction_names": list(faction_id_to_name.values()),
        }
    except Exception:
        conn.rollback()
        raise
    finally:
        conn.close()


def fetch_admin_board_state(client: HttpClient, admin_cookies: dict[str, str]) -> tuple[int, str, int, int]:
    """(season_id, entity_generation, tick_number, max_ticks) を返す。"""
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


def _ensure_same_board(
    expected_season_id: int,
    expected_entity_gen: str,
    actual_season_id: int,
    actual_entity_gen: str,
) -> None:
    if actual_season_id != expected_season_id or actual_entity_gen != expected_entity_gen:
        raise SafetyError(
            f"盤面またはシーズンが変更されたため tick 進行を中止しました "
            f"(expected={expected_season_id}/{expected_entity_gen}, actual={actual_season_id}/{actual_entity_gen})"
        )


def _lookup_manual_tick_outcome(
    server: ManagedServer,
    client: HttpClient,
    admin_cookies: dict[str, str],
    *,
    op_id: str,
    season_id: int,
    entity_gen: str,
    expected_tick_number: int,
    max_ticks: int,
    pending_timeout_secs: float,
    pending_poll_secs: float,
) -> dict[str, Any] | None:
    """
    応答が不明だった手動 Tick について、同一 X-Idempotency-Key + lookup_only=True で確定結果を照合する。
    確定結果が見つかった場合はレスポンス dict、未実行 (tick_not_found) が確定した場合は None を返す。
    """
    deadline = time.monotonic() + pending_timeout_secs
    while True:
        server.ensure_alive()
        try:
            res, _ = client.request(
                "POST",
                "/api/admin/tick",
                payload={
                    "expected_season_id": season_id,
                    "entity_generation": entity_gen,
                    "expected_tick_number": expected_tick_number,
                    "expected_max_ticks": max_ticks,
                    "lookup_only": True,
                },
                cookies=admin_cookies,
                headers={"X-Idempotency-Key": op_id},
                retry_network_errors=False,
            )
            return res
        except ApiError as e:
            if e.code == "tick_not_found":
                return None
            if e.code == "scheduled_tick_pending":
                if time.monotonic() >= deadline:
                    raise SafetyError(
                        f"定期 Tick の確定待ちがタイムアウトしました (lookup op_id={op_id})"
                    ) from e
                time.sleep(pending_poll_secs)
                continue
            raise
        except RuntimeError:
            if time.monotonic() >= deadline:
                raise
            time.sleep(pending_poll_secs)


def pick_unused_name(
    rng: random.Random,
    used_names: set[str],
    pool: list[str],
    fallback_prefix: str,
) -> str:
    candidates = [name for name in pool if name not in used_names]
    if candidates:
        return rng.choice(candidates)
    seq = 1
    while True:
        candidate = f"{fallback_prefix}{seq}"
        if candidate not in used_names:
            return candidate
        seq += 1


def pick_unused_faction_name(rng: random.Random, used_names: set[str]) -> str:
    return pick_unused_name(rng, used_names, FACTION_NAMES, "新興国")


def pick_unused_color_id(rng: random.Random, used_colors: set[int]) -> int | None:
    candidates = [cid for cid in range(256) if cid not in used_colors]
    if not candidates:
        return None
    return rng.choice(candidates)


def impersonate_user(
    client: HttpClient,
    admin_cookies: dict[str, str],
    entity_gen: str | None,
    user_id: int,
) -> dict[str, str] | None:
    """管理デバッグ API の代理ログインで指定ユーザーのセッション cookie を取得する。"""
    imp_res, imp_cookies = client.request(
        "POST",
        "/api/admin/debug/impersonate",
        payload={"user_id": user_id, "entity_generation": entity_gen},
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


def _faction_leader_map(accounts: list[dict[str, Any]]) -> dict[int, dict[str, Any]]:
    """各勢力の代表者（リーダー優先、次点で副リーダー）を返す。"""
    leaders: dict[int, dict[str, Any]] = {}
    for acc in accounts:
        fid = int(acc.get("faction_id", 0))
        if fid <= 0:
            continue
        is_leader = bool(acc.get("is_leader", False))
        is_vice = bool(acc.get("is_vice_leader", False))
        if is_leader:
            leaders[fid] = acc
        elif is_vice and fid not in leaders:
            leaders[fid] = acc
    return leaders


def try_random_secession(
    client: HttpClient,
    admin_cookies: dict[str, str],
    rng: random.Random,
    *,
    max_candidates: int = 5,
    verbose: bool = False,
) -> dict[str, Any] | None:
    """
    管理デバッグ API の代理ログインを使ってランダムな非リーダー所属ユーザーで
    分離独立プレビューを確認し、可能であれば 1 件だけ分離独立を実行する。
    """
    try:
        snapshot, _ = client.request("GET", "/api/admin/debug/accounts", cookies=admin_cookies)
    except (ApiError, RuntimeError) as e:
        if verbose:
            print(f"  [分離独立デバッグ] アカウント一覧取得失敗: {e}")
        return None

    entity_gen = snapshot.get("entity_generation")
    accounts = snapshot.get("accounts") or []
    factions = snapshot.get("factions") or []
    used_names = {str(f.get("name", "")) for f in factions if f.get("name")}
    used_colors = {
        int(f["color_id"])
        for f in factions
        if isinstance(f.get("color_id"), int)
    }

    candidates = [
        acc
        for acc in accounts
        if int(acc.get("faction_id", 0)) > 0
        and not bool(acc.get("is_leader", False))
        and int(acc.get("ap", 1)) > 0
    ]
    if not candidates:
        if verbose:
            print("  [分離独立デバッグ] 候補なし (非リーダーかつ AP>0 の所属ユーザー不在)")
        return None

    color_id = pick_unused_color_id(rng, used_colors)
    if color_id is None:
        if verbose:
            print("  [分離独立デバッグ] 未使用 color_id がありません")
        return None

    # AP が高いユーザーをやや優先しつつ候補順をばらつかせる
    rng.shuffle(candidates)
    candidates.sort(key=lambda acc: int(acc.get("ap", 0)), reverse=True)

    blocked_reasons: dict[str, int] = {}
    errors = 0
    attempted = 0
    for acc in candidates[:max_candidates]:
        attempted += 1
        uid = int(acc["id"])
        fid = int(acc["faction_id"])
        try:
            user_cookies = impersonate_user(client, admin_cookies, entity_gen, uid)
            if user_cookies is None:
                errors += 1
                continue

            preview, _ = client.request(
                "GET",
                f"/api/factions/{fid}/secede/preview",
                cookies=user_cookies,
                retry_network_errors=False,
            )
            if not preview or not preview.get("can_secede"):
                reason = str((preview or {}).get("block_reason") or "条件未達")
                blocked_reasons[reason] = blocked_reasons.get(reason, 0) + 1
                continue

            new_name = pick_unused_faction_name(rng, used_names)
            client.request(
                "POST",
                f"/api/factions/{fid}/secede",
                payload={
                    "name": new_name,
                    "color_id": color_id,
                    "expected_ap_cost": preview.get("secession_ap_cost"),
                    "confirmation_token": preview.get("confirmation_token"),
                },
                cookies=user_cookies,
                retry_network_errors=False,
            )
            return {
                "username": str(acc.get("username", uid)),
                "old_faction_name": str(acc.get("faction_name", fid)),
                "new_faction_name": new_name,
                "color_id": color_id,
            }
        except (ApiError, RuntimeError) as e:
            errors += 1
            reason = f"{type(e).__name__}: {e}"
            blocked_reasons[reason] = blocked_reasons.get(reason, 0) + 1
            continue

    if verbose:
        summary_parts = [f"{k}x{v}" for k, v in blocked_reasons.items()]
        detail = ", ".join(summary_parts) if summary_parts else "理由不明"
        print(f"  [分離独立デバッグ] 試行={attempted}, 失敗/エラー={errors}, 内訳={detail}")
    return None


def try_random_ally_join(
    client: HttpClient,
    admin_cookies: dict[str, str],
    rng: random.Random,
    *,
    verbose: bool = False,
) -> dict[str, Any] | None:
    """未参戦の侵略側同盟国を 1 つランダムに途中参戦させる。"""
    try:
        diplomacy, _ = client.request("GET", "/api/diplomacy")
        snapshot, _ = client.request("GET", "/api/admin/debug/accounts", cookies=admin_cookies)
    except (ApiError, RuntimeError) as e:
        if verbose:
            print(f"  [途中参戦デバッグ] 情報取得失敗: {e}")
        return None

    entity_gen = snapshot.get("entity_generation")
    leaders = _faction_leader_map(snapshot.get("accounts") or [])
    invitees: list[tuple[int, int, str]] = []
    for camp in diplomacy.get("campaigns") or []:
        war_id = int(camp.get("id", 0))
        if war_id <= 0:
            continue
        for member in camp.get("members") or []:
            fid = int(member.get("id", 0))
            if (
                bool(member.get("attacking"))
                and not bool(member.get("joined"))
                and bool(member.get("alive"))
                and member.get("leader") is not None
                and fid in leaders
            ):
                invitees.append((war_id, fid, str(member.get("current_name") or member.get("name") or fid)))

    if not invitees:
        return None

    rng.shuffle(invitees)
    for war_id, fid, fname in invitees[:5]:
        try:
            user_cookies = impersonate_user(client, admin_cookies, entity_gen, int(leaders[fid]["id"]))
            if user_cookies is None:
                continue
            client.request(
                "POST",
                f"/api/diplomacy/wars/{war_id}",
                payload={"action": "join"},
                cookies=user_cookies,
                retry_network_errors=False,
            )
            return {"war_id": war_id, "faction_name": fname}
        except (ApiError, RuntimeError) as e:
            if verbose:
                print(f"  [途中参戦デバッグ] war={war_id} fid={fid} 失敗: {e}")
            continue
    return None


def try_random_ceasefire(
    client: HttpClient,
    admin_cookies: dict[str, str],
    rng: random.Random,
    *,
    verbose: bool = False,
) -> dict[str, Any] | None:
    """交戦中のペアを 1 つ選び、停戦提案・受諾を実行する。"""
    try:
        diplomacy, _ = client.request("GET", "/api/diplomacy")
        snapshot, _ = client.request("GET", "/api/admin/debug/accounts", cookies=admin_cookies)
    except (ApiError, RuntimeError) as e:
        if verbose:
            print(f"  [停戦デバッグ] 情報取得失敗: {e}")
        return None

    entity_gen = snapshot.get("entity_generation")
    leaders = _faction_leader_map(snapshot.get("accounts") or [])
    faction_names = {int(f["id"]): str(f.get("name", f["id"])) for f in snapshot.get("factions") or []}
    wars = [
        w
        for w in diplomacy.get("wars") or []
        if w.get("effective_in") is None
        and int(w.get("faction_a", 0)) in leaders
        and int(w.get("faction_b", 0)) in leaders
    ]
    if not wars:
        return None

    rng.shuffle(wars)
    for war in wars[:3]:
        fa = int(war["faction_a"])
        fb = int(war["faction_b"])
        try:
            cookies_a = impersonate_user(client, admin_cookies, entity_gen, int(leaders[fa]["id"]))
            if cookies_a is None:
                continue
            client.request(
                "POST",
                "/api/diplomacy/ceasefire/propose",
                payload={"target_faction_id": fb},
                cookies=cookies_a,
                retry_network_errors=False,
            )
            after_prop, _ = client.request("GET", "/api/diplomacy")
            proposal_id = None
            for prop in after_prop.get("ceasefire_proposals") or []:
                if int(prop.get("from_faction_id", 0)) == fa and int(prop.get("to_faction_id", 0)) == fb:
                    proposal_id = int(prop["id"])
                    break
            if proposal_id is None:
                continue
            cookies_b = impersonate_user(client, admin_cookies, entity_gen, int(leaders[fb]["id"]))
            if cookies_b is None:
                continue
            client.request(
                "POST",
                f"/api/diplomacy/ceasefire/{proposal_id}/respond",
                payload={"accept": True},
                cookies=cookies_b,
                retry_network_errors=False,
            )
            return {
                "faction_a": faction_names.get(fa, str(fa)),
                "faction_b": faction_names.get(fb, str(fb)),
            }
        except (ApiError, RuntimeError) as e:
            if verbose:
                print(f"  [停戦デバッグ] ({fa}, {fb}) 失敗: {e}")
            continue
    return None


def try_random_alliance(
    client: HttpClient,
    admin_cookies: dict[str, str],
    rng: random.Random,
    *,
    max_alliances: int | None = None,
    verbose: bool = False,
) -> dict[str, Any] | None:
    """未加盟勢力 2 つから新規同盟を結成し、招待・受諾を実行する。"""
    try:
        diplomacy, _ = client.request("GET", "/api/diplomacy")
        snapshot, _ = client.request("GET", "/api/admin/debug/accounts", cookies=admin_cookies)
    except (ApiError, RuntimeError) as e:
        if verbose:
            print(f"  [同盟デバッグ] 情報取得失敗: {e}")
        return None

    alliances = diplomacy.get("alliances") or []
    if max_alliances is not None and max_alliances >= 0 and len(alliances) >= max_alliances:
        return None

    allied_fids: set[int] = set()
    used_names: set[str] = set()
    used_colors: set[int] = set()
    for a in alliances:
        if a.get("name"):
            used_names.add(str(a["name"]))
        if isinstance(a.get("color_id"), int):
            used_colors.add(int(a["color_id"]))
        for m in a.get("members") or []:
            allied_fids.add(int(m))

    entity_gen = snapshot.get("entity_generation")
    leaders = _faction_leader_map(snapshot.get("accounts") or [])
    faction_names = {int(f["id"]): str(f.get("name", f["id"])) for f in snapshot.get("factions") or []}
    free_fids = [fid for fid in leaders if fid not in allied_fids]
    if len(free_fids) < 2:
        return None

    rng.shuffle(free_fids)
    fa, fb = free_fids[0], free_fids[1]
    aname = pick_unused_name(rng, used_names, ALLIANCE_NAMES, "同盟")
    acolor = pick_unused_color_id(rng, used_colors)
    if acolor is None:
        return None

    try:
        cookies_a = impersonate_user(client, admin_cookies, entity_gen, int(leaders[fa]["id"]))
        if cookies_a is None:
            return None
        client.request(
            "POST",
            "/api/diplomacy/alliances",
            payload={"action": "create", "name": aname, "color_id": acolor},
            cookies=cookies_a,
            retry_network_errors=False,
        )
        after_create, _ = client.request("GET", "/api/diplomacy", cookies=cookies_a)
        aid = None
        for a in after_create.get("alliances") or []:
            if str(a.get("name")) == aname:
                aid = int(a["id"])
                break
        if aid is None:
            return None
        client.request(
            "POST",
            "/api/diplomacy/alliances",
            payload={"action": "invite", "alliance_id": aid, "faction_id": fb},
            cookies=cookies_a,
            retry_network_errors=False,
        )
        cookies_b = impersonate_user(client, admin_cookies, entity_gen, int(leaders[fb]["id"]))
        if cookies_b is None:
            return None
        after_inv, _ = client.request("GET", "/api/diplomacy", cookies=cookies_b)
        invite_id = None
        for inv in after_inv.get("alliance_invites") or []:
            if int(inv.get("alliance_id", 0)) == aid:
                invite_id = int(inv["id"])
                break
        if invite_id is None:
            return None
        client.request(
            "POST",
            "/api/diplomacy/alliances",
            payload={"action": "respond", "invite_id": invite_id, "accept": True},
            cookies=cookies_b,
            retry_network_errors=False,
        )
        return {
            "alliance_name": aname,
            "members": [faction_names.get(fa, str(fa)), faction_names.get(fb, str(fb))],
        }
    except (ApiError, RuntimeError) as e:
        if verbose:
            print(f"  [同盟デバッグ] ({fa}, {fb}) 失敗: {e}")
        return None


def advance_ticks(
    server: ManagedServer,
    client: HttpClient,
    admin_cookies: dict[str, str],
    *,
    target_ticks: int,
    season_id: int,
    entity_gen: str,
    cur_tick: int,
    max_ticks: int,
    pending_timeout_secs: float = 30.0,
    pending_poll_secs: float = 0.15,
    rng: random.Random | None = None,
    secession_prob: float = 0.0,
    secession_interval: int = 50,
    ally_join_prob: float = 0.0,
    ceasefire_prob: float = 0.0,
    alliance_prob: float = 0.0,
    diplomacy_interval: int = 50,
    max_alliances: int | None = None,
    verbose: bool = False,
    event_stats: dict[str, int] | None = None,
) -> int:
    if target_ticks <= 0:
        print("[tick] --ticks 0 のため tick 進行をスキップします。")
        return cur_tick

    print(f"[tick] {target_ticks} tick 進めます (上限 max_ticks={max_ticks})...")
    started_at = time.monotonic()
    advanced = 0
    stats = event_stats if event_stats is not None else {}
    stats.setdefault("secessions", 0)
    stats.setdefault("ally_joins", 0)
    stats.setdefault("ceasefires", 0)
    stats.setdefault("alliances_formed", 0)
    op_seq = 0
    run_nonce = secrets.token_hex(6)
    base_season_id = season_id
    base_entity_gen = entity_gen
    pending_deadline: float | None = None

    while advanced < target_ticks and cur_tick < max_ticks:
        server.ensure_alive()
        loop_start = time.monotonic()
        op_seq += 1
        op_id = f"sim-{run_nonce}-{op_seq}"
        expected_tick_for_op = cur_tick

        try:
            tick_res, _ = client.request(
                "POST",
                "/api/admin/tick",
                payload={
                    "expected_season_id": season_id,
                    "entity_generation": entity_gen,
                    "expected_tick_number": expected_tick_for_op,
                    "expected_max_ticks": max_ticks,
                    "lookup_only": False,
                },
                cookies=admin_cookies,
                headers={"X-Idempotency-Key": op_id},
                retry_network_errors=False,
            )
            pending_deadline = None
            cur_tick = int(tick_res["tick_number"])
            advanced += 1
        except ApiError as e:
            if e.code == "scheduled_tick_pending":
                if pending_deadline is None:
                    pending_deadline = time.monotonic() + pending_timeout_secs
                elif time.monotonic() >= pending_deadline:
                    raise SafetyError(
                        f"定期 Tick の確定待ちがタイムアウトしました (timeout={pending_timeout_secs}s)"
                    ) from e
                time.sleep(pending_poll_secs)
                next_sid, next_gen, cur_tick, max_ticks = fetch_admin_board_state(client, admin_cookies)
                _ensure_same_board(base_season_id, base_entity_gen, next_sid, next_gen)
                season_id, entity_gen = next_sid, next_gen
                continue
            if e.code in ("entity_generation_mismatch", "tick_changed"):
                pending_deadline = None
                next_sid, next_gen, cur_tick, max_ticks = fetch_admin_board_state(client, admin_cookies)
                _ensure_same_board(base_season_id, base_entity_gen, next_sid, next_gen)
                season_id, entity_gen = next_sid, next_gen
                continue
            if e.status >= 500:
                resolved = _lookup_manual_tick_outcome(
                    server,
                    client,
                    admin_cookies,
                    op_id=op_id,
                    season_id=season_id,
                    entity_gen=entity_gen,
                    expected_tick_number=expected_tick_for_op,
                    max_ticks=max_ticks,
                    pending_timeout_secs=pending_timeout_secs,
                    pending_poll_secs=pending_poll_secs,
                )
                if resolved is not None:
                    pending_deadline = None
                    cur_tick = int(resolved["tick_number"])
                    advanced += 1
                else:
                    next_sid, next_gen, cur_tick, max_ticks = fetch_admin_board_state(client, admin_cookies)
                    _ensure_same_board(base_season_id, base_entity_gen, next_sid, next_gen)
                    season_id, entity_gen = next_sid, next_gen
                    continue
            else:
                raise
        except RuntimeError:
            resolved = _lookup_manual_tick_outcome(
                server,
                client,
                admin_cookies,
                op_id=op_id,
                season_id=season_id,
                entity_gen=entity_gen,
                expected_tick_number=expected_tick_for_op,
                max_ticks=max_ticks,
                pending_timeout_secs=pending_timeout_secs,
                pending_poll_secs=pending_poll_secs,
            )
            if resolved is not None:
                pending_deadline = None
                cur_tick = int(resolved["tick_number"])
                advanced += 1
            else:
                next_sid, next_gen, cur_tick, max_ticks = fetch_admin_board_state(client, admin_cookies)
                _ensure_same_board(base_season_id, base_entity_gen, next_sid, next_gen)
                season_id, entity_gen = next_sid, next_gen
                continue

        if (
            rng is not None
            and secession_prob > 0.0
            and secession_interval > 0
            and advanced > 0
            and advanced % secession_interval == 0
            and rng.random() < secession_prob
        ):
            seceded = try_random_secession(client, admin_cookies, rng, verbose=verbose)
            if seceded is not None:
                stats["secessions"] += 1
                print(
                    f"  [分離独立] tick={cur_tick}: {seceded['username']} が "
                    f"{seceded['old_faction_name']} から {seceded['new_faction_name']} として分離独立しました"
                )

        if (
            rng is not None
            and diplomacy_interval > 0
            and advanced > 0
            and advanced % diplomacy_interval == 0
        ):
            if ally_join_prob > 0.0 and rng.random() < ally_join_prob:
                joined = try_random_ally_join(client, admin_cookies, rng, verbose=verbose)
                if joined is not None:
                    stats["ally_joins"] += 1
                    print(
                        f"  [途中参戦] tick={cur_tick}: {joined['faction_name']} が "
                        f"戦役#{joined['war_id']} の侵略側に参戦しました"
                    )
            if ceasefire_prob > 0.0 and rng.random() < ceasefire_prob:
                cf = try_random_ceasefire(client, admin_cookies, rng, verbose=verbose)
                if cf is not None:
                    stats["ceasefires"] += 1
                    print(
                        f"  [停戦] tick={cur_tick}: {cf['faction_a']} と {cf['faction_b']} が停戦を受諾しました"
                    )
            if alliance_prob > 0.0 and rng.random() < alliance_prob:
                al = try_random_alliance(
                    client,
                    admin_cookies,
                    rng,
                    max_alliances=max_alliances,
                    verbose=verbose,
                )
                if al is not None:
                    stats["alliances_formed"] += 1
                    print(
                        f"  [同盟結成] tick={cur_tick}: {al['alliance_name']} ({', '.join(al['members'])}) が結成されました"
                    )

        if advanced % 100 == 0 or advanced == target_ticks or cur_tick >= max_ticks:
            elapsed = time.monotonic() - started_at
            extras: list[str] = []
            if secession_prob > 0.0:
                extras.append(f"分離独立={stats['secessions']}")
            if ally_join_prob > 0.0:
                extras.append(f"途中参戦={stats['ally_joins']}")
            if ceasefire_prob > 0.0:
                extras.append(f"停戦={stats['ceasefires']}")
            if alliance_prob > 0.0:
                extras.append(f"新規同盟={stats['alliances_formed']}")
            extra_str = (", " + ", ".join(extras)) if extras else ""
            print(
                f"  tick 進捗: {advanced}/{target_ticks} "
                f"(現在 tick={cur_tick}/{max_ticks}, 経過 {elapsed:.1f}s{extra_str})"
            )
        elapsed_step = time.monotonic() - loop_start
        sleep_time = 0.105 - elapsed_step
        if sleep_time > 0:
            time.sleep(sleep_time)
    return cur_tick


def make_default_target_db() -> Path:
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    run_id = f"{stamp}-{secrets.token_hex(4)}"
    return DEFAULT_SIM_ROOT / run_id / "debug-sim.db"


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="現在の DB のマップ・ルール設定で再利用可能なデバッグ用シミュレーション環境を起動する"
    )
    parser.add_argument(
        "--source-db",
        type=Path,
        default=DEFAULT_SOURCE_DB,
        help="マップ・ルール設定を読み取る元 DB パス（読み取り専用）",
    )
    parser.add_argument(
        "--db-path",
        type=Path,
        default=None,
        help="使用するシミュレーション用 DB パス（未指定時は毎回新規の隔離ディレクトリを作成）",
    )
    parser.add_argument(
        "--bind",
        default="127.0.0.1:3001",
        help="サーバー待受アドレス（ループバック限定、既定: 127.0.0.1:3001）",
    )
    parser.add_argument("--admin-id", default="admin", help="管理者 ID（既定: admin）")
    parser.add_argument("--admin-pass", default="admin", help="管理者パスワード（既定: admin）")
    parser.add_argument("--users", type=int, default=30, help="作成するユーザー数（既定: 30）")
    parser.add_argument(
        "--min-factions",
        type=int,
        default=2,
        help="作成する勢力数の下限（既定: 2、1 以上）",
    )
    parser.add_argument(
        "--max-factions",
        type=int,
        default=None,
        help="作成する勢力数の上限（未指定時は自動: min(users, max(10, users // 3))、1 以上）",
    )
    parser.add_argument(
        "--min-alliances",
        type=int,
        default=0,
        help="結成する同盟数の下限（既定: 0、0 以上）",
    )
    parser.add_argument(
        "--max-alliances",
        type=int,
        default=None,
        help="結成する同盟数の上限（未指定時は min_alliances..=max(1, 勢力数 // 3) でランダム、0 で同盟なし）",
    )
    parser.add_argument(
        "--max-wars",
        type=int,
        default=None,
        help="初期開戦する戦争数の上限（未指定時は自動、0 で初期戦争なし）",
    )
    parser.add_argument(
        "--attacker-ally-join-prob",
        type=float,
        default=0.5,
        help="初期開戦時に侵略側の各同盟国が参戦する確率 (0.0..=1.0、既定: 0.5)",
    )
    parser.add_argument(
        "--secession-prob",
        type=float,
        default=0.02,
        help="--secession-interval ごとに 1 回、分離独立を試行する確率 (0.0..=1.0、既定: 0.02)",
    )
    parser.add_argument(
        "--secession-interval",
        type=int,
        default=50,
        help="分離独立の抽選を行う tick 間隔（既定: 50、0 で無効）",
    )
    parser.add_argument(
        "--ally-join-prob",
        type=float,
        default=0.05,
        help="--diplomacy-interval ごとに 1 回、侵略側の途中参戦を試行する確率 (0.0..=1.0、既定: 0.05)",
    )
    parser.add_argument(
        "--ceasefire-prob",
        type=float,
        default=0.03,
        help="--diplomacy-interval ごとに 1 回、停戦提案・受諾を試行する確率 (0.0..=1.0、既定: 0.03)",
    )
    parser.add_argument(
        "--alliance-prob",
        type=float,
        default=0.02,
        help="--diplomacy-interval ごとに 1 回、新規同盟結成を試行する確率 (0.0..=1.0、既定: 0.02)",
    )
    parser.add_argument(
        "--diplomacy-interval",
        type=int,
        default=50,
        help="途中外交イベント（途中参戦・停戦・新規同盟）の抽選間隔（既定: 50、0 で無効）",
    )
    parser.add_argument("--verbose", action="store_true", help="分離独立・外交イベント試行のデバッグ詳細を表示する")
    parser.add_argument("--ticks", type=int, default=1000, help="進める tick 数（既定: 1000、max_ticks 上限でクランプ）")
    parser.add_argument("--seed", type=int, default=None, help="ランダム構成用のシード値（任意）")
    parser.add_argument("--no-auto-paint", action="store_true", help="生成ユーザーの自動塗りを無効化する")

    mode_group = parser.add_mutually_exclusive_group()
    mode_group.add_argument(
        "--reset",
        action="store_true",
        help="管理マーカー一致の既存専用 DB のみを初期化して新規作成する",
    )
    mode_group.add_argument(
        "--no-reset",
        action="store_true",
        help="管理マーカー一致の既存専用 DB を非破壊で再開する（再シード・上書きなし）",
    )

    parser.add_argument("--no-serve", action="store_true", help="セットアップ＋tick 進行完了後にサーバーを停止して終了する")
    parser.add_argument("--no-build", action="store_true", help="サーバーバイナリ不在時の自動 cargo build を無効化する")
    parser.add_argument("--server-bin", type=Path, default=None, help="使用するサーバー実行ファイルのパス")
    parser.add_argument("--static-dir", type=Path, default=None, help="静的ファイル配信ディレクトリ（未指定時は client/dist があれば使用）")
    parser.add_argument("--stop-timeout", type=float, default=15.0, help="子プロセス正常停止待機タイムアウト秒（既定: 15.0）")
    parser.add_argument("--startup-timeout", type=float, default=30.0, help="子プロセス起動待機タイムアウト秒（既定: 30.0）")
    return parser.parse_args(argv)


def run_simulation(args: argparse.Namespace) -> int:
    used_seed = args.seed if args.seed is not None else secrets.randbits(32)
    rng = random.Random(used_seed)

    _, _, normalized_bind = validate_loopback_bind(args.bind)
    expected_base_url = f"http://{normalized_bind}"

    source_db = args.source_db.resolve()
    target_db = (args.db_path or make_default_target_db()).resolve()

    if args.no_reset and args.db_path is None:
        raise SafetyError("--no-reset を使用する場合は再開対象の --db-path を明示指定してください。")
    if args.users < 1 or args.min_factions < 1:
        raise ValueError("--users, --min-factions は 1 以上を指定してください。")
    if args.max_factions is not None and args.max_factions < 1:
        raise ValueError("--max-factions は 1 以上を指定してください。")
    if args.max_factions is not None and args.min_factions > args.max_factions:
        raise ValueError("--min-factions は --max-factions 以下にしてください。")
    if args.min_alliances < 0:
        raise ValueError("--min-alliances は 0 以上を指定してください。")
    if args.max_alliances is not None and args.max_alliances < 0:
        raise ValueError("--max-alliances は 0 以上を指定してください。")
    if args.max_alliances is not None and args.min_alliances > args.max_alliances:
        raise ValueError("--min-alliances は --max-alliances 以下にしてください。")
    if args.max_wars is not None and args.max_wars < 0:
        raise ValueError("--max-wars は 0 以上を指定してください。")
    for opt_name, val in (
        ("--attacker-ally-join-prob", args.attacker_ally_join_prob),
        ("--secession-prob", args.secession_prob),
        ("--ally-join-prob", args.ally_join_prob),
        ("--ceasefire-prob", args.ceasefire_prob),
        ("--alliance-prob", args.alliance_prob),
    ):
        if not (0.0 <= val <= 1.0):
            raise ValueError(f"{opt_name} は 0.0 から 1.0 の範囲で指定してください。")
    if args.secession_interval < 0:
        raise ValueError("--secession-interval は 0 以上を指定してください。")
    if args.diplomacy_interval < 0:
        raise ValueError("--diplomacy-interval は 0 以上を指定してください。")
    if args.ticks < 0:
        raise ValueError("--ticks は 0 以上を指定してください。")

    static_dir = args.static_dir
    if static_dir is None:
        candidate_dist = REPO_ROOT / "client" / "dist"
        if candidate_dist.is_dir():
            static_dir = candidate_dist
    backup_dir = target_db.parent / "debug-sim-backups"

    with InstanceLock(lock_path_for(target_db)):
        validate_db_target(source_db, target_db, reset=args.reset, no_reset=args.no_reset)

        server_bin = resolve_server_binary(args.server_bin, auto_build=not args.no_build)
        server_cmd = build_server_command(server_bin)
        server_env = build_server_env(
            db_path=target_db,
            bind_addr=normalized_bind,
            admin_id=args.admin_id,
            admin_pass=args.admin_pass,
            static_dir=static_dir,
            backup_dir=backup_dir,
        )

        active_server: ManagedServer | None = None
        prev_sigint = signal.getsignal(signal.SIGINT)
        prev_sigterm = signal.getsignal(signal.SIGTERM) if hasattr(signal, "SIGTERM") else None

        def handle_signal(signum: int, _frame: Any) -> None:
            print(f"\n[終了] シグナル ({signum}) を受信したため子サーバーを安全に停止します...")
            raise KeyboardInterrupt(f"signal {signum}")

        signal.signal(signal.SIGINT, handle_signal)
        if hasattr(signal, "SIGTERM"):
            signal.signal(signal.SIGTERM, handle_signal)

        try:
            if args.no_reset:
                print(f"[resume] 管理下 DB を非破壊で再開します: {target_db}")
                backup_dir.mkdir(parents=True, exist_ok=True)
                active_server = ManagedServer(
                    server_cmd,
                    cwd=REPO_ROOT / "server",
                    env=server_env,
                    expected_base_url=expected_base_url,
                    stop_timeout_secs=args.stop_timeout,
                    startup_timeout_secs=args.startup_timeout,
                )
                active_server.start()
                client = HttpClient(active_server.actual_base_url or expected_base_url)
                active_server.ensure_alive()
                admin_cookies = admin_login(client, args.admin_id, args.admin_pass)
                season_id, entity_gen, cur_tick, max_ticks = fetch_admin_board_state(client, admin_cookies)
                target_ticks = args.ticks
                if max_ticks > 0 and target_ticks > max_ticks - cur_tick:
                    target_ticks = max(0, max_ticks - cur_tick)
                    print(
                        f"  [注意] --ticks {args.ticks} は残り上限 ({max_ticks - cur_tick}) を超えるため "
                        f"{target_ticks} にクランプします。"
                    )
                event_stats: dict[str, int] = {}
                cur_tick = advance_ticks(
                    active_server,
                    client,
                    admin_cookies,
                    target_ticks=target_ticks,
                    season_id=season_id,
                    entity_gen=entity_gen,
                    cur_tick=cur_tick,
                    max_ticks=max_ticks,
                    rng=rng,
                    secession_prob=args.secession_prob,
                    secession_interval=args.secession_interval,
                    ally_join_prob=args.ally_join_prob,
                    ceasefire_prob=args.ceasefire_prob,
                    alliance_prob=args.alliance_prob,
                    diplomacy_interval=args.diplomacy_interval,
                    max_alliances=args.max_alliances,
                    verbose=args.verbose,
                    event_stats=event_stats,
                )
                print("\n=== シミュレーション再開完了 ===")
                print(f"URL:        {active_server.actual_base_url}")
                print(f"DB:         {target_db}")
                print(f"管理者ID:   {args.admin_id}")
                print(f"シード値:   {used_seed}")
                print(f"現在 tick:  {cur_tick}/{max_ticks}")
                print(
                    f"イベント数: 分離独立={event_stats.get('secessions', 0)} / "
                    f"途中参戦={event_stats.get('ally_joins', 0)} / "
                    f"停戦={event_stats.get('ceasefires', 0)} / "
                    f"新規同盟={event_stats.get('alliances_formed', 0)}"
                )
            else:
                print(f"[1/6] 元 DB からマップ・ルール設定を読み取ります (RO): {source_db}")
                cfg = load_source_db_config(source_db)
                map_params = cfg["map_params"]
                ap_config = cfg["ap_config"]
                cost_config = cfg["cost_config"]
                game_rules = cfg["game_rules"] or {}

                max_ticks_rule = int(game_rules.get("max_ticks", 10000))
                faction_max_members = int(game_rules.get("faction_max_members", 0))
                alliance_max_members = int(game_rules.get("alliance_max_members", 0))
                initial_ap = int((ap_config or {}).get("initial_ap", 100))

                target_ticks = args.ticks
                if max_ticks_rule > 0 and target_ticks > max_ticks_rule:
                    print(
                        f"  [注意] --ticks {target_ticks} は max_ticks ({max_ticks_rule}) を超えるため "
                        f"{max_ticks_rule} にクランプします。"
                    )
                    target_ticks = max_ticks_rule

                print(
                    f"  マップ: {map_params['width']}x{map_params['height']} "
                    f"(land={map_params['land_ratio_pct']}%, continent={map_params['continent_ratio_pct']}%, seed={map_params['seed']})"
                )
                print(
                    f"  ルール上限: max_ticks={max_ticks_rule}, "
                    f"faction_max_members={faction_max_members or '無制限'}, "
                    f"alliance_max_members={alliance_max_members or '無制限'}"
                )

                target_db.parent.mkdir(parents=True, exist_ok=True)
                backup_dir.mkdir(parents=True, exist_ok=True)
                if args.reset:
                    remove_db_files_safely(target_db)
                write_managed_marker(target_db)

                print(f"[2/6] デバッグモードでサーバーを起動します: {expected_base_url} (db={target_db})")
                active_server = ManagedServer(
                    server_cmd,
                    cwd=REPO_ROOT / "server",
                    env=server_env,
                    expected_base_url=expected_base_url,
                    stop_timeout_secs=args.stop_timeout,
                    startup_timeout_secs=args.startup_timeout,
                )
                active_server.start()
                first_boot_epoch = active_server.boot_epoch
                client = HttpClient(active_server.actual_base_url or expected_base_url)
                active_server.ensure_alive()
                admin_cookies = admin_login(client, args.admin_id, args.admin_pass)

                print("[3/6] マップ・ルール設定を適用し、0 tick の開催フェーズへ切り替えます...")
                client.request("POST", "/api/admin/phase", payload={"phase": "active"}, cookies=admin_cookies)
                if ap_config:
                    client.request("POST", "/api/admin/ap_config", payload=ap_config, cookies=admin_cookies)
                if cost_config:
                    client.request("POST", "/api/admin/cost_config", payload=cost_config, cookies=admin_cookies)
                if game_rules:
                    client.request("POST", "/api/admin/rules_config", payload=game_rules, cookies=admin_cookies)
                client.request(
                    "POST",
                    "/api/admin/map/regenerate",
                    payload={**map_params, "require_empty_users": False},
                    cookies=admin_cookies,
                )
                client.request("POST", "/api/admin/phase", payload={"phase": "active"}, cookies=admin_cookies)
                season_id, entity_gen, cur_tick, max_ticks = fetch_admin_board_state(client, admin_cookies)
                print(f"  開始状態確認: season_id={season_id}, tick={cur_tick}/{max_ticks}")

                auto_max_factions = max(10, args.users // 3)
                faction_upper = (
                    min(args.users, auto_max_factions)
                    if args.max_factions is None
                    else min(args.max_factions, args.users)
                )
                faction_lower = min(args.min_factions, faction_upper)
                faction_count = rng.randint(faction_lower, faction_upper)
                print(
                    f"[4/6] 初期中核付き {faction_count} 勢力 ({faction_lower}..={faction_upper}, seed={used_seed}) を生成し、"
                    f"{args.users} 人・同盟・戦争を構築します..."
                )
                seed_res, _ = client.request(
                    "POST",
                    "/api/admin/debug/seed_factions",
                    payload={
                        "entity_generation": entity_gen,
                        "faction_count": faction_count,
                        "members_per_faction": 1,
                        "initial_ap": initial_ap,
                        "place_initial_core": True,
                    },
                    cookies=admin_cookies,
                )
                generated_user_pass = seed_res.get(
                    "generated_password",
                    "(管理画面の代理ログインを利用してください)",
                )

                # 正常停止 (exit code 0・強制終了なし) を確認できた場合だけ直接 SQL 更新へ進む
                active_server.require_clean_stop()
                active_server = None

                summary = populate_world_in_db(
                    db_path=target_db,
                    season_id=season_id,
                    total_users=args.users,
                    faction_max_members=faction_max_members,
                    alliance_max_members=alliance_max_members,
                    initial_ap=initial_ap,
                    enable_auto_paint=not args.no_auto_paint,
                    rng=rng,
                    attacker_ally_join_prob=args.attacker_ally_join_prob,
                    max_alliances=args.max_alliances,
                    min_alliances=args.min_alliances,
                    max_wars=args.max_wars,
                )
                print(
                    f"  勢力構成: {summary['faction_count']} 勢力 "
                    f"(構成人数={summary['member_counts']}, 無所属={summary['unassigned_count']})"
                )
                print(f"  同盟結成: {len(summary['alliances'])} 同盟")
                for a in summary["alliances"]:
                    print(f"    - {a['name']} ({len(a['members'])} 勢力): {', '.join(a['members'])}")
                print(f"  戦争開戦: {len(summary['wars'])} 件")
                war_attacker_allies = summary.get("war_attacker_allies", [])
                for idx, (att_name, def_name) in enumerate(summary["wars"]):
                    allies = war_attacker_allies[idx] if idx < len(war_attacker_allies) else []
                    if allies:
                        print(f"    - {att_name} vs {def_name} (侵略側参戦: {', '.join(allies)})")
                    else:
                        print(f"    - {att_name} vs {def_name}")

                print("[5/6] サーバーを再起動して 0 tick 状態を読み込みます...")
                active_server = ManagedServer(
                    server_cmd,
                    cwd=REPO_ROOT / "server",
                    env=server_env,
                    expected_base_url=expected_base_url,
                    previous_boot_epoch=first_boot_epoch,
                    stop_timeout_secs=args.stop_timeout,
                    startup_timeout_secs=args.startup_timeout,
                )
                active_server.start()
                client = HttpClient(active_server.actual_base_url or expected_base_url)
                active_server.ensure_alive()
                admin_cookies = admin_login(client, args.admin_id, args.admin_pass)
                season_id, entity_gen, cur_tick, max_ticks = fetch_admin_board_state(client, admin_cookies)
                print(f"  再起動確認: season_id={season_id}, tick={cur_tick}/{max_ticks}")

                event_stats = {}
                cur_tick = advance_ticks(
                    active_server,
                    client,
                    admin_cookies,
                    target_ticks=target_ticks,
                    season_id=season_id,
                    entity_gen=entity_gen,
                    cur_tick=cur_tick,
                    max_ticks=max_ticks,
                    rng=rng,
                    secession_prob=args.secession_prob,
                    secession_interval=args.secession_interval,
                    ally_join_prob=args.ally_join_prob,
                    ceasefire_prob=args.ceasefire_prob,
                    alliance_prob=args.alliance_prob,
                    diplomacy_interval=args.diplomacy_interval,
                    max_alliances=args.max_alliances,
                    verbose=args.verbose,
                    event_stats=event_stats,
                )

                print("\n=== シミュレーション準備完了 ===")
                print(f"URL:        {active_server.actual_base_url}")
                print(f"DB:         {target_db}")
                print(f"管理者ID:   {args.admin_id}")
                print(f"管理者PW:   {args.admin_pass}")
                print(f"一般共通PW: {generated_user_pass}")
                print(f"シード値:   {used_seed}")
                print(f"現在 tick:  {cur_tick}/{max_ticks}")
                print(
                    f"ユーザー数: {summary['total_users']} 人 / 勢力数: {summary['faction_count']} / "
                    f"同盟数: {len(summary['alliances'])} / 戦争数: {len(summary['wars'])}"
                )
                print(
                    f"イベント数: 分離独立={event_stats.get('secessions', 0)} / "
                    f"途中参戦={event_stats.get('ally_joins', 0)} / "
                    f"停戦={event_stats.get('ceasefires', 0)} / "
                    f"新規同盟={event_stats.get('alliances_formed', 0)}"
                )

            if args.no_serve:
                active_server.require_clean_stop()
                active_server = None
                print("--no-serve が指定されたためサーバーを正常停止して終了しました。")
                return 0

            print("サーバーを実行中です。終了するには Ctrl+C を押してください。")
            assert active_server is not None and active_server.proc is not None
            rc = active_server.proc.wait()
            active_server.stop_gracefully()
            active_server = None
            return rc
        finally:
            if active_server is not None:
                active_server.stop_gracefully()
            signal.signal(signal.SIGINT, prev_sigint)
            if prev_sigterm is not None and hasattr(signal, "SIGTERM"):
                signal.signal(signal.SIGTERM, prev_sigterm)


def main(argv: list[str] | None = None) -> int:
    try:
        args = parse_args(argv)
        return run_simulation(args)
    except (SafetyError, ValueError, FileNotFoundError) as e:
        print(f"エラー: {e}", file=sys.stderr)
        return 2
    except KeyboardInterrupt:
        print("中断しました。", file=sys.stderr)
        return 130


if __name__ == "__main__":
    raise SystemExit(main())
