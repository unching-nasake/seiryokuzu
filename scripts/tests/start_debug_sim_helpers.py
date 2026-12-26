#!/usr/bin/env python3
"""
scripts/start_debug_sim.py の回帰テスト。
固定時間待ちに依存せず、使い捨て SQLite と制御可能な代替子プロセスで検証する。
"""

from __future__ import annotations

import http.server
import json
import os
import signal
import socket
import sqlite3
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import start_debug_sim as sim


def free_loopback_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def create_minimal_source_db(path: Path) -> None:
    conn = sqlite3.connect(str(path))
    try:
        conn.execute("CREATE TABLE game_settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
        conn.execute(
            """
            CREATE TABLE season_map_meta (
                season_id INTEGER PRIMARY KEY,
                board_width INTEGER,
                board_height INTEGER,
                land_ratio_pct INTEGER,
                continent_ratio_pct INTEGER,
                max_island_count INTEGER,
                max_lake_count INTEGER,
                seed INTEGER,
                max_lake_area_pct INTEGER
            )
            """
        )
        conn.execute(
            "INSERT INTO game_settings(key, value) VALUES ('ap_config', ?)",
            (json.dumps({"initial_ap": 100, "max_ap": 1000}),),
        )
        conn.execute(
            "INSERT INTO game_settings(key, value) VALUES ('cost_config', ?)",
            (json.dumps({"claim_cost": 1}),),
        )
        conn.execute(
            "INSERT INTO game_settings(key, value) VALUES ('game_rules', ?)",
            (json.dumps({"max_ticks": 100, "faction_max_members": 6, "alliance_max_members": 6}),),
        )
        conn.execute(
            "INSERT INTO season_map_meta VALUES (1, 100, 100, 35, 95, 5, 5, 12345, 20)"
        )
        conn.commit()
    finally:
        conn.close()


def create_managed_sim_db(path: Path) -> None:
    """--no-reset 検証用の管理下 DB（ユーザー・勢力・同盟・戦争・盤面マーカーを保持）。"""
    conn = sqlite3.connect(str(path))
    try:
        conn.execute("CREATE TABLE users (id INTEGER PRIMARY KEY, username TEXT)")
        conn.execute("CREATE TABLE factions (id INTEGER PRIMARY KEY, name TEXT)")
        conn.execute("CREATE TABLE alliances (id INTEGER PRIMARY KEY, name TEXT)")
        conn.execute("CREATE TABLE diplomacy_wars (id INTEGER PRIMARY KEY, faction_a INTEGER, faction_b INTEGER)")
        conn.execute("CREATE TABLE board_cells (idx INTEGER PRIMARY KEY, val INTEGER)")
        conn.execute("INSERT INTO users VALUES (1, 'Keep_Alice'), (2, 'Keep_Bob')")
        conn.execute("INSERT INTO factions VALUES (1, '保持王国'), (2, '不変帝国')")
        conn.execute("INSERT INTO alliances VALUES (1, '永続同盟')")
        conn.execute("INSERT INTO diplomacy_wars VALUES (1, 1, 2)")
        conn.execute("INSERT INTO board_cells VALUES (42, 999)")
        conn.commit()
    finally:
        conn.close()
    sim.write_managed_marker(path)


def snapshot_managed_db(path: Path) -> dict[str, list[tuple]]:
    conn = sqlite3.connect(str(path))
    try:
        return {
            table: conn.execute(f"SELECT * FROM {table} ORDER BY 1").fetchall()
            for table in ("users", "factions", "alliances", "diplomacy_wars", "board_cells")
        }
    finally:
        conn.close()


def write_fake_server_script(path: Path) -> None:
    """
    環境変数 FAKE_MODE に応じて挙動を切り替えられる代替子プロセス。
    - normal: ループバックに bind し、起動完了ログ/boot_epoch/API を提供。停止シグナルで exit 0。
    - bind_fail: 起動完了ログを出さず即 exit 1（ポート競合を模擬）。
    - hang_no_ready: 起動完了ログを出さず待機。停止シグナルで exit 0。
    - exit_nonzero_on_stop: 1 回目の起動後に停止シグナルを受けると exit 3 で終了。
    - ignore_stop: 停止シグナルを無視（タイムアウト強制終了を模擬）。
    - fail_on_second_boot: 2 回目の起動時に bind 失敗を模擬（再起動失敗時の子回収を検証）。
    """
    code = r'''
import http.server
import json
import os
import signal
import sys
import threading
from pathlib import Path

mode = os.environ.get("FAKE_MODE", "normal")
bind_addr = os.environ["SEIRYOKUZU_BIND_ADDR"]
host, port_s = bind_addr.rsplit(":", 1)
host = host.strip("[]")
port = int(port_s)
log_file = os.environ.get("FAKE_LOG_FILE")
pid_file = os.environ.get("FAKE_PID_FILE")
state_file = os.environ.get("FAKE_STATE_FILE")

def record(obj):
    if log_file:
        with open(log_file, "a", encoding="utf-8") as f:
            f.write(json.dumps(obj, ensure_ascii=False) + "\n")

if pid_file:
    with open(pid_file, "a", encoding="utf-8") as f:
        f.write(f"{os.getpid()}\n")

boot_count = 1
if state_file:
    sp = Path(state_file)
    if sp.exists():
        boot_count = int(sp.read_text(encoding="utf-8").strip() or "0") + 1
    sp.write_text(str(boot_count), encoding="utf-8")

stop_event = threading.Event()

def on_stop(signum, _frame):
    record({"event": "signal", "boot": boot_count, "signum": signum, "pid": os.getpid()})
    if mode == "ignore_stop":
        return
    stop_event.set()

if os.name == "nt":
    signal.signal(signal.SIGBREAK, on_stop)
signal.signal(signal.SIGINT, on_stop)
if hasattr(signal, "SIGTERM"):
    signal.signal(signal.SIGTERM, on_stop)

if mode == "bind_fail":
    print("ポートのバインドに失敗しました", flush=True)
    record({"event": "bind_fail", "boot": boot_count, "pid": os.getpid()})
    sys.exit(1)

if mode == "fail_on_second_boot" and boot_count >= 2:
    print("ポートのバインドに失敗しました", flush=True)
    record({"event": "second_boot_fail", "boot": boot_count, "pid": os.getpid()})
    sys.exit(1)

if mode == "hang_no_ready":
    partial_db = os.environ.get("SEIRYOKUZU_DB_PATH", "")
    if os.environ.get("FAKE_WRITE_PARTIAL_DB") == "1" and partial_db:
        Path(partial_db).parent.mkdir(parents=True, exist_ok=True)
        Path(partial_db).write_bytes(b"partial-db")
        Path(f"{partial_db}-wal").write_bytes(b"partial-wal")
    record({"event": "hang_no_ready", "boot": boot_count, "pid": os.getpid()})
    while not stop_event.wait(0.05):
        pass
    sys.exit(0)

tick_number = 0

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        return

    def _send(self, code, payload, cookie=None):
        data = json.dumps(payload).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        if cookie:
            self.send_header("Set-Cookie", cookie)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    generation = "gen-1"

    def do_GET(self):
        record({"event": "http", "method": "GET", "path": self.path, "boot": boot_count})
        if self.path == "/healthz":
            self._send(200, {"ok": True, "status": "ok"})
        elif self.path == "/api/admin/debug/accounts":
            self._send(200, {"season_id": 1, "entity_generation": Handler.generation})
        elif self.path == "/api/season/status":
            self._send(200, {"tick_number": tick_number, "max_ticks": 100})
        else:
            self._send(404, {"error": "not found"})

    def do_POST(self):
        global tick_number
        length = int(self.headers.get("Content-Length", "0"))
        payload = json.loads(self.rfile.read(length)) if length else {}
        if self.path in ("/api/admin/map/regenerate", "/api/admin/phase"):
            if payload.get("entity_generation") != Handler.generation:
                self._send(409, {"code": "entity_generation_mismatch"})
                return
            if self.path == "/api/admin/map/regenerate":
                Handler.generation = "gen-2"
        record({"event": "http", "method": "POST", "path": self.path, "boot": boot_count})
        if self.path == "/api/admin/login":
            self._send(200, {"ok": True}, cookie="seiryokuzu_admin_session=tok123; Path=/")
        elif self.path == "/api/admin/debug/seed_factions":
            self._send(200, {"ok": True, "generated_password": "FakePassword123"})
        elif self.path == "/api/admin/tick":
            tick_number += 1
            self._send(200, {"tick_number": tick_number, "replayed": False})
        else:
            self._send(200, {"ok": True})

server = http.server.ThreadingHTTPServer((host, port), Handler)
server_thread = threading.Thread(target=server.serve_forever, daemon=True)
server_thread.start()
actual_port = server.server_address[1]
print(f"サーバー起動エポックを初期化しました: boot_epoch={boot_count}", flush=True)
print(f"サーバー起動完了: http://{host}:{actual_port}", flush=True)
record({"event": "ready", "boot": boot_count, "pid": os.getpid(), "port": actual_port})

while not stop_event.wait(0.05):
    pass
server.shutdown()
server.server_close()

if mode == "exit_nonzero_on_stop":
    record({"event": "exit_nonzero", "boot": boot_count, "pid": os.getpid()})
    sys.exit(3)
record({"event": "exit_clean", "boot": boot_count, "pid": os.getpid()})
sys.exit(0)
'''
    path.write_text(code, encoding="utf-8")


def read_jsonl(path: Path) -> list[dict]:
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]


def is_pid_alive(pid: int) -> bool:
    if os.name == "nt":
        import ctypes
        PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
        STILL_ACTIVE = 259
        handle = ctypes.windll.kernel32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
        if not handle:
            return False
        try:
            code = ctypes.c_ulong()
            ok = ctypes.windll.kernel32.GetExitCodeProcess(handle, ctypes.byref(code))
            return bool(ok and code.value == STILL_ACTIVE)
        finally:
            ctypes.windll.kernel32.CloseHandle(handle)
    try:
        os.kill(pid, 0)
        return True
    except OSError:
        return False


class StartDebugSimTestBase(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.source_db = self.tmp / "source.db"
        create_minimal_source_db(self.source_db)
        self.fake_server = self.tmp / "fake_server.py"
        write_fake_server_script(self.fake_server)
        self.log_file = self.tmp / "events.jsonl"
        self.pid_file = self.tmp / "pids.txt"
        self.state_file = self.tmp / "boot_state.txt"

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def _base_env_patch(self, fake_mode: str) -> dict[str, str]:
        return {
            "FAKE_MODE": fake_mode,
            "FAKE_LOG_FILE": str(self.log_file),
            "FAKE_PID_FILE": str(self.pid_file),
            "FAKE_STATE_FILE": str(self.state_file),
        }

    def _read_pids(self) -> list[int]:
        if not self.pid_file.exists():
            return []
        return [int(line.strip()) for line in self.pid_file.read_text(encoding="utf-8").splitlines() if line.strip()]
