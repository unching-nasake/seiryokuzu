"""
子サーバープロセスの起動・bind/boot_epoch 検証・正常停止・回収管理。
"""

from __future__ import annotations

import contextlib
import json
import os
import re
import signal
import subprocess
import sys
import threading
import time
import urllib.request
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from .safety import REPO_ROOT, SafetyError

READY_LINE_RE = re.compile(r"サーバー起動完了:\s*(https?://\S+)")
BOOT_EPOCH_RE = re.compile(r"boot_epoch=(\d+)")


@dataclass(frozen=True)
class StopOutcome:
    returncode: int | None
    graceful: bool
    forced_kill: bool
    timed_out: bool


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
            outcome = StopOutcome(
                returncode=None, graceful=True, forced_kill=False, timed_out=False
            )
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


def _latest_server_source_mtime(server_dir: Path) -> float:
    """サーバーのビルド入力（src 配下・Cargo.toml/Cargo.lock/build.rs/.cargo/config.toml）の最新 mtime を返す。"""
    latest = 0.0
    for rel in ("Cargo.toml", "Cargo.lock", "build.rs", ".cargo/config.toml"):
        p = server_dir / rel
        if p.is_file():
            latest = max(latest, p.stat().st_mtime)
    src_dir = server_dir / "src"
    if src_dir.is_dir():
        for p in src_dir.rglob("*"):
            if p.is_file():
                latest = max(latest, p.stat().st_mtime)
    return latest


def resolve_server_binary(
    explicit_bin: Path | None,
    auto_build: bool,
    *,
    repo_root: Path | None = None,
) -> Path:
    if explicit_bin is not None:
        if not explicit_bin.exists():
            raise FileNotFoundError(
                f"指定されたサーバーバイナリが見つかりません: {explicit_bin}"
            )
        return explicit_bin.resolve()

    root = repo_root or REPO_ROOT
    server_dir = root / "server"
    exe_name = "seiryokuzu-server.exe" if os.name == "nt" else "seiryokuzu-server"
    candidates = [
        server_dir / "target" / "debug" / exe_name,
        server_dir / "target" / "release" / exe_name,
    ]
    latest_src_mtime = _latest_server_source_mtime(server_dir)
    existing = [path for path in candidates if path.exists()]
    for path in existing:
        if path.stat().st_mtime >= latest_src_mtime:
            return path

    if not auto_build:
        if existing:
            print(
                f"[注意] サーバーバイナリがソースより古いため最新機能と不整合が起きる可能性があります "
                f"(--no-build 指定により再ビルドをスキップ): {existing[0]}"
            )
            return existing[0]
        raise FileNotFoundError(
            "サーバーバイナリが見つかりません。先に `cargo build --locked` を実行するか --server-bin を指定してください"
        )

    if existing:
        print("[setup] サーバーソースが更新されているため再ビルドしています (cargo build --locked)...")
    else:
        print("[setup] サーバーバイナリをビルドしています (cargo build --locked)...")
    subprocess.run(
        ["cargo", "build", "--locked"],
        cwd=server_dir,
        check=True,
    )
    debug_bin = candidates[0]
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
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.upper().startswith("SEIRYOKUZU_")
    }
    env.update(
        {
            "RUST_LOG": "info,sqlx=warn",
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
            "SEIRYOKUZU_DISABLE_PUSH": "1",
        }
    )
    return env


def build_server_command(server_bin: Path) -> list[str]:
    if server_bin.suffix.lower() == ".py":
        return [sys.executable, "-u", str(server_bin)]
    return [str(server_bin)]
