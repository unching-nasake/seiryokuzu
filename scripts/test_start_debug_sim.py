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

sys.path.insert(0, str(Path(__file__).resolve().parent))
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

    def do_GET(self):
        record({"event": "http", "method": "GET", "path": self.path, "boot": boot_count})
        if self.path == "/healthz":
            self._send(200, {"ok": True, "status": "ok"})
        elif self.path == "/api/admin/debug/accounts":
            self._send(200, {"season_id": 1, "entity_generation": "gen-1"})
        elif self.path == "/api/season/status":
            self._send(200, {"tick_number": tick_number, "max_ticks": 100})
        else:
            self._send(404, {"error": "not found"})

    def do_POST(self):
        global tick_number
        length = int(self.headers.get("Content-Length", "0"))
        if length:
            self.rfile.read(length)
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


class StartDebugSimRegressionTests(unittest.TestCase):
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

    # (a) 所有不明・使用中 DB を変更しない
    def test_a_refuses_unmanaged_existing_db_without_modifying_files(self) -> None:
        target_dir = self.tmp / "unmanaged"
        target_dir.mkdir()
        target_db = target_dir / "prod.db"
        wal_file = Path(f"{target_db}-wal")
        shm_file = Path(f"{target_db}-shm")
        target_db.write_bytes(b"ORIGINAL-DB-BYTES")
        wal_file.write_bytes(b"ORIGINAL-WAL-BYTES")
        shm_file.write_bytes(b"ORIGINAL-SHM-BYTES")

        for extra_flags in ([], ["--reset"], ["--no-reset"]):
            args = sim.parse_args(
                [
                    "--source-db", str(self.source_db),
                    "--db-path", str(target_db),
                    "--server-bin", str(self.fake_server),
                    "--bind", f"127.0.0.1:{free_loopback_port()}",
                    "--no-build",
                    "--no-serve",
                    *extra_flags,
                ]
            )
            with self.assertRaises(sim.SafetyError):
                sim.run_simulation(args)
            self.assertEqual(target_db.read_bytes(), b"ORIGINAL-DB-BYTES")
            self.assertEqual(wal_file.read_bytes(), b"ORIGINAL-WAL-BYTES")
            self.assertEqual(shm_file.read_bytes(), b"ORIGINAL-SHM-BYTES")

    def test_a_refuses_locked_managed_db_without_deleting_files(self) -> None:
        target_dir = self.tmp / "locked_managed"
        target_dir.mkdir()
        target_db = target_dir / "debug-sim.db"
        wal_file = Path(f"{target_db}-wal")
        shm_file = Path(f"{target_db}-shm")
        target_db.write_bytes(b"LOCKED-DB")
        wal_file.write_bytes(b"LOCKED-WAL")
        shm_file.write_bytes(b"LOCKED-SHM")
        sim.write_managed_marker(target_db)

        with sim.InstanceLock(sim.lock_path_for(target_db)):
            for flag in ("--reset", "--no-reset"):
                args = sim.parse_args(
                    [
                        "--source-db", str(self.source_db),
                        "--db-path", str(target_db),
                        "--server-bin", str(self.fake_server),
                        "--bind", f"127.0.0.1:{free_loopback_port()}",
                        "--no-build",
                        "--no-serve",
                        flag,
                    ]
                )
                with self.assertRaises(sim.SafetyError):
                    sim.run_simulation(args)
                self.assertEqual(target_db.read_bytes(), b"LOCKED-DB")
                self.assertEqual(wal_file.read_bytes(), b"LOCKED-WAL")
                self.assertEqual(shm_file.read_bytes(), b"LOCKED-SHM")

    def test_a_refuses_same_path_as_source_db_and_non_loopback_bind(self) -> None:
        with self.assertRaises(sim.SafetyError):
            sim.validate_loopback_bind("0.0.0.0:3001")
        with self.assertRaises(sim.SafetyError):
            sim.validate_loopback_bind("192.168.1.10:3001")

        args = sim.parse_args(
            [
                "--source-db", str(self.source_db),
                "--db-path", str(self.source_db),
                "--server-bin", str(self.fake_server),
                "--bind", f"127.0.0.1:{free_loopback_port()}",
                "--no-build",
                "--no-serve",
                "--reset",
            ]
        )
        with self.assertRaises(sim.SafetyError):
            sim.run_simulation(args)

    # (b) ポート競合で既存側への管理リクエスト 0 件
    def test_b_port_conflict_sends_zero_requests_to_existing_server(self) -> None:
        received_requests: list[tuple[str, str]] = []

        class ExistingHandler(http.server.BaseHTTPRequestHandler):
            def log_message(self, format, *args):
                return

            def do_GET(self):
                received_requests.append(("GET", self.path))
                body = json.dumps({"ok": True}).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_POST(self):
                received_requests.append(("POST", self.path))
                self.send_response(500)
                self.end_headers()

        existing = http.server.ThreadingHTTPServer(("127.0.0.1", 0), ExistingHandler)
        port = existing.server_address[1]
        t = threading.Thread(target=existing.serve_forever, daemon=True)
        t.start()
        try:
            target_db = self.tmp / "conflict_run" / "debug-sim.db"
            args = sim.parse_args(
                [
                    "--source-db", str(self.source_db),
                    "--db-path", str(target_db),
                    "--server-bin", str(self.fake_server),
                    "--bind", f"127.0.0.1:{port}",
                    "--no-build",
                    "--no-serve",
                    "--startup-timeout", "3.0",
                ]
            )
            with mock.patch.dict(os.environ, self._base_env_patch("bind_fail")):
                with self.assertRaises(sim.SafetyError):
                    sim.run_simulation(args)

            self.assertEqual(received_requests, [])
        finally:
            existing.shutdown()
            existing.server_close()
            t.join(timeout=2.0)

    # (c) --no-reset でアカウント・外交・盤面を保持
    def test_c_no_reset_resumes_non_destructively_and_preserves_db(self) -> None:
        target_db = self.tmp / "resume_dir" / "debug-sim.db"
        target_db.parent.mkdir()
        create_managed_sim_db(target_db)
        before = snapshot_managed_db(target_db)

        args = sim.parse_args(
            [
                "--source-db", str(self.source_db),
                "--db-path", str(target_db),
                "--server-bin", str(self.fake_server),
                "--bind", f"127.0.0.1:{free_loopback_port()}",
                "--ticks", "2",
                "--no-reset",
                "--no-build",
                "--no-serve",
            ]
        )
        with mock.patch.dict(os.environ, self._base_env_patch("normal")):
            with mock.patch.object(sim, "populate_world_in_db") as mock_populate:
                rc = sim.run_simulation(args)
                self.assertEqual(rc, 0)
                mock_populate.assert_not_called()

        events = read_jsonl(self.log_file)
        http_paths = [(e["method"], e["path"]) for e in events if e.get("event") == "http"]
        forbidden = {
            "/api/admin/map/regenerate",
            "/api/admin/ap_config",
            "/api/admin/cost_config",
            "/api/admin/rules_config",
            "/api/admin/debug/seed_factions",
            "/api/admin/phase",
        }
        for _m, p in http_paths:
            self.assertNotIn(p, forbidden)

        tick_calls = [p for _m, p in http_paths if p == "/api/admin/tick"]
        self.assertEqual(len(tick_calls), 2)
        self.assertEqual(snapshot_managed_db(target_db), before)
        for pid in self._read_pids():
            self.assertFalse(is_pid_alive(pid), f"子プロセスが残っています: pid={pid}")

    # (d) 初回・再起動失敗で子が残らず、異常終了後の直接 SQL も 0 件
    def test_d_initial_startup_failure_reaps_child(self) -> None:
        target_db = self.tmp / "fail_initial" / "debug-sim.db"
        args = sim.parse_args(
            [
                "--source-db", str(self.source_db),
                "--db-path", str(target_db),
                "--server-bin", str(self.fake_server),
                "--bind", f"127.0.0.1:{free_loopback_port()}",
                "--no-build",
                "--no-serve",
                "--startup-timeout", "0.5",
                "--stop-timeout", "2.0",
            ]
        )
        with mock.patch.dict(os.environ, self._base_env_patch("hang_no_ready")):
            with mock.patch.object(sim, "populate_world_in_db") as mock_populate:
                with self.assertRaises(sim.SafetyError):
                    sim.run_simulation(args)
                mock_populate.assert_not_called()

        pids = self._read_pids()
        self.assertEqual(len(pids), 1)
        self.assertFalse(is_pid_alive(pids[0]), f"初回失敗後に子プロセスが残っています: pid={pids[0]}")

    def test_d_nonzero_exit_blocks_direct_sql(self) -> None:
        target_db = self.tmp / "fail_stop_rc" / "debug-sim.db"
        args = sim.parse_args(
            [
                "--source-db", str(self.source_db),
                "--db-path", str(target_db),
                "--server-bin", str(self.fake_server),
                "--bind", f"127.0.0.1:{free_loopback_port()}",
                "--no-build",
                "--no-serve",
                "--stop-timeout", "3.0",
            ]
        )
        with mock.patch.dict(os.environ, self._base_env_patch("exit_nonzero_on_stop")):
            with mock.patch.object(sim, "populate_world_in_db") as mock_populate:
                with self.assertRaises(sim.SafetyError):
                    sim.run_simulation(args)
                mock_populate.assert_not_called()

        for pid in self._read_pids():
            self.assertFalse(is_pid_alive(pid), f"異常終了後に子プロセスが残っています: pid={pid}")

    def test_d_stop_timeout_forces_kill_and_blocks_direct_sql(self) -> None:
        target_db = self.tmp / "fail_stop_timeout" / "debug-sim.db"
        args = sim.parse_args(
            [
                "--source-db", str(self.source_db),
                "--db-path", str(target_db),
                "--server-bin", str(self.fake_server),
                "--bind", f"127.0.0.1:{free_loopback_port()}",
                "--no-build",
                "--no-serve",
                "--stop-timeout", "0.3",
            ]
        )
        with mock.patch.dict(os.environ, self._base_env_patch("ignore_stop")):
            with mock.patch.object(sim, "populate_world_in_db") as mock_populate:
                with self.assertRaises(sim.SafetyError):
                    sim.run_simulation(args)
                mock_populate.assert_not_called()

        pids = self._read_pids()
        self.assertEqual(len(pids), 1)
        self.assertFalse(is_pid_alive(pids[0]), f"タイムアウト後に子プロセスが残っています: pid={pids[0]}")

    def test_d_restart_failure_reaps_both_children(self) -> None:
        target_db = self.tmp / "fail_restart" / "debug-sim.db"
        args = sim.parse_args(
            [
                "--source-db", str(self.source_db),
                "--db-path", str(target_db),
                "--server-bin", str(self.fake_server),
                "--bind", f"127.0.0.1:{free_loopback_port()}",
                "--no-build",
                "--no-serve",
                "--stop-timeout", "3.0",
            ]
        )
        with mock.patch.dict(os.environ, self._base_env_patch("fail_on_second_boot")):
            with mock.patch.object(sim, "populate_world_in_db", return_value={
                "total_users": 30,
                "faction_count": 10,
                "member_counts": [3] * 10,
                "unassigned_count": 0,
                "alliances": [],
                "wars": [],
            }):
                with self.assertRaises(sim.SafetyError):
                    sim.run_simulation(args)

        pids = self._read_pids()
        self.assertEqual(len(pids), 2)
        for pid in pids:
            self.assertFalse(is_pid_alive(pid), f"再起動失敗後に子プロセスが残っています: pid={pid}")


if __name__ == "__main__":
    unittest.main()
