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

    # (5) scheduled_tick_pending と応答不明時の同一操作ID照合
    def test_5_scheduled_tick_pending_and_idempotent_lookup(self) -> None:
        calls: list[dict] = []
        tick_state = {"cur": 0, "step": 0}

        class FakeServer:
            def ensure_alive(self) -> None:
                return

        class FakeClient:
            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                calls.append({"method": method, "path": path, "payload": payload, "headers": headers})
                if path == "/api/admin/debug/accounts":
                    return {"season_id": 1, "entity_generation": "gen-1"}, {}
                if path == "/api/season/status":
                    return {"tick_number": tick_state["cur"], "max_ticks": 10}, {}
                if path == "/api/admin/tick":
                    tick_state["step"] += 1
                    s = tick_state["step"]
                    if s == 1:
                        raise sim.ApiError(409, "pending", "scheduled_tick_pending")
                    if s == 2:
                        # サーバー側では実行されたが応答だけ 500 で不明になったケースを模擬
                        tick_state["cur"] = 1
                        raise sim.ApiError(500, "ambiguous", None)
                    if s == 3:
                        assert payload and payload.get("lookup_only") is True
                        return {"tick_number": 1, "replayed": True}, {}
                    if s == 4:
                        tick_state["cur"] = 2
                        return {"tick_number": 2, "replayed": False}, {}
                raise AssertionError(f"unexpected call: {method} {path}")

        final_tick = sim.advance_ticks(
            FakeServer(),
            FakeClient(),
            {"seiryokuzu_admin_session": "tok"},
            target_ticks=2,
            season_id=1,
            entity_gen="gen-1",
            cur_tick=0,
            max_ticks=10,
            pending_timeout_secs=2.0,
            pending_poll_secs=0.0,
        )
        self.assertEqual(final_tick, 2)
        tick_calls = [c for c in calls if c["path"] == "/api/admin/tick"]
        self.assertEqual(len(tick_calls), 4)
        # 2回目の実行と3回目の照合が同一 X-Idempotency-Key を使用していること
        self.assertEqual(
            tick_calls[1]["headers"]["X-Idempotency-Key"],
            tick_calls[2]["headers"]["X-Idempotency-Key"],
        )
        self.assertTrue(tick_calls[2]["payload"]["lookup_only"])
        self.assertFalse(tick_calls[3]["payload"]["lookup_only"])

    def test_5_scheduled_tick_pending_aborts_if_board_changes(self) -> None:
        class FakeServer:
            def ensure_alive(self) -> None:
                return

        class FakeClient:
            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                if path == "/api/admin/debug/accounts":
                    return {"season_id": 1, "entity_generation": "gen-2"}, {}
                if path == "/api/season/status":
                    return {"tick_number": 0, "max_ticks": 10}, {}
                if path == "/api/admin/tick":
                    raise sim.ApiError(409, "pending", "scheduled_tick_pending")
                raise AssertionError(path)

        with self.assertRaises(sim.SafetyError):
            sim.advance_ticks(
                FakeServer(),
                FakeClient(),
                {"seiryokuzu_admin_session": "tok"},
                target_ticks=1,
                season_id=1,
                entity_gen="gen-1",
                cur_tick=0,
                max_ticks=10,
                pending_timeout_secs=2.0,
                pending_poll_secs=0.0,
            )

    # (6) 重複交戦ペアで空の戦役・名簿が残らない
    def test_6_duplicate_war_pair_leaves_no_empty_campaign(self) -> None:
        db_path = self.tmp / "dup_war.db"
        conn = sqlite3.connect(str(db_path))
        try:
            conn.executescript(
                """
                CREATE TABLE users (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    username TEXT NOT NULL UNIQUE,
                    password_hash TEXT NOT NULL,
                    ap INTEGER NOT NULL DEFAULT 100,
                    faction_id INTEGER NOT NULL DEFAULT 0,
                    auto_paint_enabled INTEGER NOT NULL DEFAULT 0,
                    created_at TEXT NOT NULL
                );
                CREATE TABLE factions (
                    id INTEGER PRIMARY KEY,
                    season_id INTEGER NOT NULL,
                    name TEXT NOT NULL,
                    color_id INTEGER NOT NULL,
                    leader_user_id INTEGER NOT NULL,
                    is_extinct INTEGER NOT NULL DEFAULT 0,
                    protection_remaining_ticks INTEGER NOT NULL DEFAULT 0
                );
                CREATE TABLE faction_history (
                    season_id INTEGER NOT NULL,
                    faction_id INTEGER NOT NULL,
                    name TEXT NOT NULL,
                    color_id INTEGER NOT NULL
                );
                CREATE TABLE faction_members (
                    faction_id INTEGER NOT NULL,
                    user_id INTEGER NOT NULL,
                    is_vice_leader INTEGER NOT NULL DEFAULT 0,
                    joined_at TEXT NOT NULL,
                    joined_tick INTEGER,
                    joined_gen INTEGER NOT NULL DEFAULT 0
                );
                CREATE TABLE alliances (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    season_id INTEGER NOT NULL,
                    name TEXT NOT NULL,
                    color_id INTEGER NOT NULL
                );
                CREATE TABLE alliance_members (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    season_id INTEGER NOT NULL,
                    alliance_id INTEGER NOT NULL,
                    faction_id INTEGER NOT NULL,
                    designated INTEGER NOT NULL DEFAULT 0
                );
                CREATE TABLE campaigns (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    season_id INTEGER NOT NULL,
                    origin INTEGER NOT NULL,
                    target INTEGER NOT NULL,
                    started_at TEXT NOT NULL,
                    attack_name TEXT,
                    defense_name TEXT
                );
                CREATE TABLE war_members (
                    war_id INTEGER NOT NULL,
                    fid INTEGER NOT NULL,
                    name TEXT NOT NULL,
                    seat INTEGER,
                    attacking INTEGER NOT NULL,
                    joined INTEGER NOT NULL
                );
                CREATE TABLE diplomacy_wars (
                    season_id INTEGER NOT NULL,
                    faction_a INTEGER NOT NULL,
                    faction_b INTEGER NOT NULL,
                    attacker_faction_id INTEGER,
                    started_at TEXT NOT NULL,
                    war_id INTEGER NOT NULL,
                    PRIMARY KEY (season_id, faction_a, faction_b)
                );
                CREATE TABLE diplomacy_truces (
                    season_id INTEGER NOT NULL,
                    faction_a INTEGER NOT NULL,
                    faction_b INTEGER NOT NULL
                );
                CREATE TABLE player_logs (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    season_id INTEGER NOT NULL,
                    user_id INTEGER NOT NULL,
                    actor_user_id INTEGER NOT NULL,
                    username TEXT NOT NULL,
                    faction_id INTEGER NOT NULL,
                    target_faction_id INTEGER NOT NULL,
                    category TEXT NOT NULL,
                    summary TEXT NOT NULL,
                    visibility INTEGER NOT NULL,
                    created_at TEXT NOT NULL
                );
                CREATE VIEW war_roster AS
                SELECT
                    m.war_id,
                    m.fid,
                    m.attacking,
                    m.joined,
                    1 AS alive,
                    m.fid AS representative
                FROM war_members m;
                """
            )
            for fid in (1, 2, 3, 4):
                conn.execute(
                    "INSERT INTO factions(id, season_id, name, color_id, leader_user_id) VALUES (?, 1, ?, ?, ?)",
                    (fid, f"F{fid}", fid, fid),
                )
                conn.execute(
                    "INSERT INTO faction_history VALUES (1, ?, ?, ?)",
                    (fid, f"F{fid}", fid),
                )
                conn.execute(
                    "INSERT INTO users(id, username, password_hash, faction_id, created_at) VALUES (?, ?, 'hash', ?, '2026')",
                    (fid, f"u{fid}", fid),
                )
            conn.commit()
        finally:
            conn.close()

        # 同盟 [1, 2] と [3, 4] に対し、(1, 3) で (1,3) と (1,4) が同時開戦済みになるため (1, 4) は重複で 0 件
        summary = sim.populate_world_in_db(
            db_path=db_path,
            season_id=1,
            total_users=4,
            faction_max_members=6,
            alliance_max_members=6,
            initial_ap=100,
            enable_auto_paint=False,
            rng=sim.random.Random(1),
            forced_alliance_groups=[[1, 2], [3, 4]],
            forced_war_pairs=[(1, 3), (1, 4)],
            attacker_ally_join_prob=0.0,
        )
        self.assertEqual(len(summary["wars"]), 1)

        conn = sqlite3.connect(str(db_path))
        try:
            campaign_ids = [r[0] for r in conn.execute("SELECT id FROM campaigns").fetchall()]
            self.assertEqual(len(campaign_ids), 1)
            orphan_war_members = conn.execute(
                "SELECT COUNT(*) FROM war_members WHERE war_id NOT IN (SELECT war_id FROM diplomacy_wars)"
            ).fetchone()[0]
            self.assertEqual(orphan_war_members, 0)
            war_pair_count = conn.execute("SELECT COUNT(*) FROM diplomacy_wars").fetchone()[0]
            self.assertEqual(war_pair_count, 2)
        finally:
            conn.close()

    # (7) 元 DB のルールと盤面設定を単一トランザクションで同一シーズンから読む
    def test_7_load_source_db_config_uses_single_consistent_snapshot(self) -> None:
        db_path = self.tmp / "multi_season.db"
        conn = sqlite3.connect(str(db_path))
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
            conn.execute("INSERT INTO game_settings VALUES ('last_active_season_id', '1')")
            conn.execute(
                "INSERT INTO game_settings VALUES ('ap_config', ?)",
                (json.dumps({"initial_ap": 100}),),
            )
            conn.execute(
                "INSERT INTO game_settings VALUES ('cost_config', ?)",
                (json.dumps({"claim_cost": 1}),),
            )
            conn.execute(
                "INSERT INTO game_settings VALUES ('game_rules', ?)",
                (json.dumps({"max_ticks": 500}),),
            )
            # シーズン 1 が現在シーズン、シーズン 2 は別データとして共存させる
            conn.execute("INSERT INTO season_map_meta VALUES (1, 100, 100, 35, 95, 5, 5, 111, 20)")
            conn.execute("INSERT INTO season_map_meta VALUES (2, 200, 200, 40, 80, 9, 9, 222, 30)")
            conn.commit()
        finally:
            conn.close()

        cfg = sim.load_source_db_config(db_path)
        self.assertEqual(cfg["season_id"], 1)
        self.assertEqual(cfg["map_params"]["width"], 100)
        self.assertEqual(cfg["map_params"]["seed"], 111)
        self.assertEqual(cfg["game_rules"]["max_ticks"], 500)

    # (8) 侵略側の同盟国が確率に応じて参戦する
    def _create_war_schema_db(self, db_path: Path, faction_ids: tuple[int, ...]) -> None:
        conn = sqlite3.connect(str(db_path))
        try:
            conn.executescript(
                """
                CREATE TABLE users (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    username TEXT NOT NULL UNIQUE,
                    password_hash TEXT NOT NULL,
                    ap INTEGER NOT NULL DEFAULT 100,
                    faction_id INTEGER NOT NULL DEFAULT 0,
                    auto_paint_enabled INTEGER NOT NULL DEFAULT 0,
                    created_at TEXT NOT NULL
                );
                CREATE TABLE factions (
                    id INTEGER PRIMARY KEY,
                    season_id INTEGER NOT NULL,
                    name TEXT NOT NULL,
                    color_id INTEGER NOT NULL,
                    leader_user_id INTEGER NOT NULL,
                    is_extinct INTEGER NOT NULL DEFAULT 0,
                    protection_remaining_ticks INTEGER NOT NULL DEFAULT 0
                );
                CREATE TABLE faction_history (
                    season_id INTEGER NOT NULL,
                    faction_id INTEGER NOT NULL,
                    name TEXT NOT NULL,
                    color_id INTEGER NOT NULL
                );
                CREATE TABLE faction_members (
                    faction_id INTEGER NOT NULL,
                    user_id INTEGER NOT NULL,
                    is_vice_leader INTEGER NOT NULL DEFAULT 0,
                    joined_at TEXT NOT NULL,
                    joined_tick INTEGER,
                    joined_gen INTEGER NOT NULL DEFAULT 0
                );
                CREATE TABLE alliances (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    season_id INTEGER NOT NULL,
                    name TEXT NOT NULL,
                    color_id INTEGER NOT NULL
                );
                CREATE TABLE alliance_members (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    season_id INTEGER NOT NULL,
                    alliance_id INTEGER NOT NULL,
                    faction_id INTEGER NOT NULL,
                    designated INTEGER NOT NULL DEFAULT 0
                );
                CREATE TABLE campaigns (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    season_id INTEGER NOT NULL,
                    origin INTEGER NOT NULL,
                    target INTEGER NOT NULL,
                    started_at TEXT NOT NULL,
                    attack_name TEXT,
                    defense_name TEXT
                );
                CREATE TABLE war_members (
                    war_id INTEGER NOT NULL,
                    fid INTEGER NOT NULL,
                    name TEXT NOT NULL,
                    seat INTEGER,
                    attacking INTEGER NOT NULL,
                    joined INTEGER NOT NULL
                );
                CREATE TABLE diplomacy_wars (
                    season_id INTEGER NOT NULL,
                    faction_a INTEGER NOT NULL,
                    faction_b INTEGER NOT NULL,
                    attacker_faction_id INTEGER,
                    started_at TEXT NOT NULL,
                    war_id INTEGER NOT NULL,
                    PRIMARY KEY (season_id, faction_a, faction_b)
                );
                CREATE TABLE diplomacy_truces (
                    season_id INTEGER NOT NULL,
                    faction_a INTEGER NOT NULL,
                    faction_b INTEGER NOT NULL
                );
                CREATE TABLE player_logs (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    season_id INTEGER NOT NULL,
                    user_id INTEGER NOT NULL,
                    actor_user_id INTEGER NOT NULL,
                    username TEXT NOT NULL,
                    faction_id INTEGER NOT NULL,
                    target_faction_id INTEGER NOT NULL,
                    category TEXT NOT NULL,
                    summary TEXT NOT NULL,
                    visibility INTEGER NOT NULL,
                    created_at TEXT NOT NULL
                );
                CREATE VIEW war_roster AS
                SELECT
                    m.war_id,
                    m.fid,
                    m.attacking,
                    m.joined,
                    1 AS alive,
                    m.fid AS representative
                FROM war_members m;
                """
            )
            for fid in faction_ids:
                conn.execute(
                    "INSERT INTO factions(id, season_id, name, color_id, leader_user_id, protection_remaining_ticks) VALUES (?, 1, ?, ?, ?, 10)",
                    (fid, f"F{fid}", fid, fid),
                )
                conn.execute(
                    "INSERT INTO faction_history VALUES (1, ?, ?, ?)",
                    (fid, f"F{fid}", fid),
                )
                conn.execute(
                    "INSERT INTO users(id, username, password_hash, faction_id, created_at) VALUES (?, ?, 'hash', ?, '2026')",
                    (fid, f"u{fid}", fid),
                )
            conn.commit()
        finally:
            conn.close()

    def test_8_attacker_allies_join_all_when_prob_is_one(self) -> None:
        db_path = self.tmp / "ally_join_all.db"
        self._create_war_schema_db(db_path, (1, 2, 3, 4, 5))
        summary = sim.populate_world_in_db(
            db_path=db_path,
            season_id=1,
            total_users=5,
            faction_max_members=6,
            alliance_max_members=6,
            initial_ap=100,
            enable_auto_paint=False,
            rng=sim.random.Random(42),
            forced_alliance_groups=[[1, 2, 3], [4, 5]],
            forced_war_pairs=[(1, 4)],
            attacker_ally_join_prob=1.0,
        )
        self.assertEqual(len(summary["wars"]), 1)
        self.assertEqual(len(summary["war_attacker_allies"]), 1)
        self.assertEqual(len(summary["war_attacker_allies"][0]), 2)

        conn = sqlite3.connect(str(db_path))
        try:
            joined_rows = conn.execute(
                "SELECT fid, joined FROM war_members WHERE attacking=1 ORDER BY fid"
            ).fetchall()
            self.assertEqual(joined_rows, [(1, 1), (2, 1), (3, 1)])
            war_pair_count = conn.execute("SELECT COUNT(*) FROM diplomacy_wars").fetchone()[0]
            self.assertEqual(war_pair_count, 6)
            prot_rows = conn.execute(
                "SELECT id, protection_remaining_ticks FROM factions ORDER BY id"
            ).fetchall()
            self.assertEqual(prot_rows, [(1, 0), (2, 0), (3, 0), (4, 0), (5, 0)])
            join_logs = conn.execute(
                "SELECT COUNT(*) FROM player_logs WHERE category='war' AND summary LIKE '%側で参戦した'"
            ).fetchone()[0]
            self.assertEqual(join_logs, 2)
        finally:
            conn.close()

    def test_8_attacker_allies_skip_when_prob_is_zero(self) -> None:
        db_path = self.tmp / "ally_join_none.db"
        self._create_war_schema_db(db_path, (1, 2, 3, 4, 5))
        summary = sim.populate_world_in_db(
            db_path=db_path,
            season_id=1,
            total_users=5,
            faction_max_members=6,
            alliance_max_members=6,
            initial_ap=100,
            enable_auto_paint=False,
            rng=sim.random.Random(42),
            forced_alliance_groups=[[1, 2, 3], [4, 5]],
            forced_war_pairs=[(1, 4)],
            attacker_ally_join_prob=0.0,
        )
        self.assertEqual(len(summary["wars"]), 1)
        self.assertEqual(summary["war_attacker_allies"], [[]])

        conn = sqlite3.connect(str(db_path))
        try:
            joined_rows = conn.execute(
                "SELECT fid, joined FROM war_members WHERE attacking=1 ORDER BY fid"
            ).fetchall()
            self.assertEqual(joined_rows, [(1, 1), (2, 0), (3, 0)])
            war_pair_count = conn.execute("SELECT COUNT(*) FROM diplomacy_wars").fetchone()[0]
            self.assertEqual(war_pair_count, 2)
            join_logs = conn.execute(
                "SELECT COUNT(*) FROM player_logs WHERE category='war' AND summary LIKE '%側で参戦した'"
            ).fetchone()[0]
            self.assertEqual(join_logs, 0)
        finally:
            conn.close()

    # (9) 国・同盟の上限オプションと固定数オプション廃止
    def test_9_cli_replaces_factions_with_max_options(self) -> None:
        with self.assertRaises(SystemExit):
            sim.parse_args(["--factions", "5"])

        default_args = sim.parse_args([])
        self.assertEqual(default_args.users, 50)
        self.assertEqual(default_args.min_factions, 25)
        self.assertEqual(default_args.ticks, 0)
        self.assertIsNone(default_args.max_factions)
        self.assertIsNone(default_args.max_alliances)

        args = sim.parse_args(
            [
                "--ticks", "10",
                "--min-factions", "3",
                "--max-factions", "8",
                "--min-alliances", "1",
                "--max-alliances", "2",
                "--max-wars", "3",
                "--attacker-ally-join-prob", "0.7",
                "--secession-prob", "0.25",
                "--secession-interval", "10",
                "--ally-join-prob", "0.3",
                "--ceasefire-prob", "0.2",
                "--alliance-prob", "0.1",
                "--diplomacy-interval", "20",
                "--verbose",
            ]
        )
        self.assertEqual(args.ticks, 10)
        self.assertEqual(args.min_factions, 3)
        self.assertEqual(args.max_factions, 8)
        self.assertEqual(args.min_alliances, 1)
        self.assertEqual(args.max_alliances, 2)
        self.assertEqual(args.max_wars, 3)
        self.assertEqual(args.attacker_ally_join_prob, 0.7)
        self.assertEqual(args.secession_prob, 0.25)
        self.assertEqual(args.secession_interval, 10)
        self.assertEqual(args.ally_join_prob, 0.3)
        self.assertEqual(args.ceasefire_prob, 0.2)
        self.assertEqual(args.alliance_prob, 0.1)
        self.assertEqual(args.diplomacy_interval, 20)
        self.assertTrue(args.verbose)

        for bad_flags in (
            ["--min-factions", "0"],
            ["--max-factions", "0"],
            ["--min-factions", "5", "--max-factions", "3"],
            ["--min-alliances", "-1"],
            ["--max-alliances", "-1"],
            ["--min-alliances", "3", "--max-alliances", "2"],
            ["--max-wars", "-1"],
            ["--attacker-ally-join-prob", "1.5"],
            ["--secession-prob", "-0.1"],
            ["--secession-prob", "1.1"],
            ["--secession-interval", "-1"],
            ["--ally-join-prob", "-0.1"],
            ["--ceasefire-prob", "1.2"],
            ["--alliance-prob", "2.0"],
            ["--diplomacy-interval", "-1"],
        ):
            bad_args = sim.parse_args(
                [
                    "--source-db", str(self.source_db),
                    "--db-path", str(self.tmp / "bad" / "debug-sim.db"),
                    "--server-bin", str(self.fake_server),
                    "--no-build",
                    "--no-serve",
                    *bad_flags,
                ]
            )
            with self.assertRaises(ValueError):
                sim.run_simulation(bad_args)

    def test_9_choose_alliance_groups_respects_max_alliances(self) -> None:
        rng = sim.random.Random(7)
        fids = list(range(1, 13))
        self.assertEqual(
            sim.choose_alliance_groups(rng, fids, max_members=3, max_alliances=0, min_alliances=0),
            [],
        )
        for _ in range(20):
            groups = sim.choose_alliance_groups(rng, fids, max_members=3, max_alliances=2, min_alliances=2)
            self.assertEqual(len(groups), 2)
            for grp in groups:
                self.assertGreaterEqual(len(grp), 2)
                self.assertLessEqual(len(grp), 3)

        # 4勢力・2同盟固定・加盟上限なしで、どの乱数シードでも必ず2組(各2勢力)になること
        for seed in range(50):
            groups = sim.choose_alliance_groups(
                sim.random.Random(seed), [1, 2, 3, 4], max_members=0, max_alliances=2, min_alliances=2
            )
            self.assertEqual(len(groups), 2, f"seed={seed}: {groups}")
            self.assertEqual([len(g) for g in groups], [2, 2], f"seed={seed}: {groups}")

        # 実現不能な下限は黙って切り下げず ValueError で通知すること
        with self.assertRaises(ValueError):
            sim.choose_alliance_groups(rng, [1, 2, 3], max_members=0, max_alliances=None, min_alliances=2)
        with self.assertRaises(ValueError):
            sim.choose_alliance_groups(rng, [1, 2, 3, 4], max_members=1, max_alliances=None, min_alliances=1)

    def test_9_pick_random_war_pairs_respects_max_wars(self) -> None:
        rng = sim.random.Random(11)
        fids = [1, 2, 3, 4, 5, 6]
        self.assertEqual(sim.pick_random_war_pairs(rng, fids, [], max_wars=0), [])
        for _ in range(20):
            pairs = sim.pick_random_war_pairs(rng, fids, [], max_wars=2)
            self.assertGreaterEqual(len(pairs), 1)
            self.assertLessEqual(len(pairs), 2)

    # (10) 確率的分離独立の試行ロジック
    def test_10_try_random_secession_uses_non_leader_and_unused_name_color(self) -> None:
        calls: list[dict] = []

        class FakeClient:
            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                calls.append({"method": method, "path": path, "payload": payload, "cookies": cookies})
                if path == "/api/admin/debug/accounts":
                    return {
                        "entity_generation": "gen-9",
                        "accounts": [
                            {"id": 1, "username": "Leader", "faction_id": 1, "faction_name": "既存国A", "is_leader": True},
                            {"id": 2, "username": "Member", "faction_id": 1, "faction_name": "既存国A", "is_leader": False},
                        ],
                        "factions": [
                            {"id": 1, "name": "アルカディア王国", "color_id": 5},
                        ],
                    }, {}
                if path == "/api/diplomacy":
                    return {"wars": [], "alliances": []}, {}
                if path == "/api/admin/debug/impersonate":
                    assert payload == {"user_id": 2, "entity_generation": "gen-9"}
                    return {"ok": True}, {"seiryokuzu_session": "user-tok-2"}
                if path == "/api/factions/1/secede/preview":
                    assert cookies == {"seiryokuzu_session": "user-tok-2"}
                    return {
                        "can_secede": True,
                        "secession_ap_cost": 50,
                        "confirmation_token": "conf-123",
                    }, {}
                if path == "/api/factions/1/secede":
                    assert cookies == {"seiryokuzu_session": "user-tok-2"}
                    return {"ok": True}, {}
                raise AssertionError(f"unexpected call: {method} {path}")

        res = sim.try_random_secession(
            FakeClient(),
            {"seiryokuzu_admin_session": "admin-tok"},
            sim.random.Random(3),
        )
        self.assertIsNotNone(res)
        assert res is not None
        self.assertEqual(res["username"], "Member")
        self.assertNotEqual(res["new_faction_name"], "アルカディア王国")
        self.assertNotEqual(res["color_id"], 5)

        secede_call = [c for c in calls if c["path"] == "/api/factions/1/secede"][0]
        self.assertEqual(secede_call["payload"]["expected_ap_cost"], 50)
        self.assertEqual(secede_call["payload"]["confirmation_token"], "conf-123")
        self.assertEqual(secede_call["payload"]["name"], res["new_faction_name"])
        self.assertEqual(secede_call["payload"]["color_id"], res["color_id"])

    def test_10_advance_ticks_triggers_secession_when_prob_is_one(self) -> None:
        class FakeServer:
            def ensure_alive(self) -> None:
                return

        class FakeClient:
            def __init__(self) -> None:
                self.tick = 0

            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                if path == "/api/admin/tick":
                    self.tick += 1
                    return {"tick_number": self.tick, "replayed": False}, {}
                raise AssertionError(path)

        with mock.patch.object(
            sim,
            "try_random_secession",
            return_value={
                "username": "Member",
                "old_faction_name": "既存国A",
                "new_faction_name": "新興国X",
                "color_id": 12,
            },
        ) as mock_sec:
            final_tick = sim.advance_ticks(
                FakeServer(),
                FakeClient(),
                {"seiryokuzu_admin_session": "admin-tok"},
                target_ticks=4,
                season_id=1,
                entity_gen="gen-1",
                cur_tick=0,
                max_ticks=10,
                rng=sim.random.Random(1),
                secession_prob=1.0,
                secession_interval=2,
            )
            self.assertEqual(final_tick, 4)
            self.assertEqual(mock_sec.call_count, 2)

    # (11) 途中外交イベント（途中参戦・停戦・新規同盟）と event_stats 集計
    def test_11_try_random_ally_join(self) -> None:
        calls: list[dict] = []

        class FakeClient:
            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                calls.append({"method": method, "path": path, "payload": payload})
                if path == "/api/diplomacy":
                    return {
                        "campaigns": [
                            {
                                "id": 10,
                                "members": [
                                    {"id": 1, "name": "A", "attacking": True, "joined": True, "alive": True, "leader": 1},
                                    {"id": 2, "name": "B", "attacking": True, "joined": False, "alive": True, "leader": 2},
                                ],
                            }
                        ]
                    }, {}
                if path == "/api/admin/debug/accounts":
                    return {
                        "entity_generation": "gen-1",
                        "accounts": [
                            {"id": 20, "username": "LeaderB", "faction_id": 2, "is_leader": True},
                        ],
                    }, {}
                if path == "/api/admin/debug/impersonate":
                    assert payload == {"user_id": 20, "entity_generation": "gen-1"}
                    return {"ok": True}, {"seiryokuzu_session": "tok-b"}
                if path == "/api/diplomacy/wars/10":
                    assert payload == {"action": "join"}
                    return {"ok": True}, {}
                raise AssertionError(f"unexpected: {method} {path}")

        res = sim.try_random_ally_join(FakeClient(), {"seiryokuzu_admin_session": "adm"}, sim.random.Random(1))
        self.assertEqual(res, {"war_id": 10, "faction_name": "B"})

    def test_11_try_random_ceasefire(self) -> None:
        class FakeClient:
            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                if path == "/api/diplomacy" and method == "GET":
                    if cookies is None:
                        return {
                            "wars": [{"faction_a": 1, "faction_b": 2, "effective_in": None}],
                            "ceasefire_proposals": [{"id": 77, "from_faction_id": 1, "to_faction_id": 2}],
                        }, {}
                if path == "/api/admin/debug/accounts":
                    return {
                        "entity_generation": "gen-1",
                        "accounts": [
                            {"id": 10, "faction_id": 1, "is_leader": True},
                            {"id": 20, "faction_id": 2, "is_leader": True},
                        ],
                        "factions": [{"id": 1, "name": "国A"}, {"id": 2, "name": "国B"}],
                    }, {}
                if path == "/api/admin/debug/impersonate":
                    return {"ok": True}, {"seiryokuzu_session": f"tok-{payload['user_id']}"}
                if path == "/api/diplomacy/ceasefire/propose":
                    assert payload == {"target_faction_id": 2}
                    return {"ok": True}, {}
                if path == "/api/diplomacy/ceasefire/77/respond":
                    assert payload == {"accept": True}
                    return {"ok": True, "accepted": True}, {}
                raise AssertionError(f"unexpected: {method} {path}")

        res = sim.try_random_ceasefire(FakeClient(), {"seiryokuzu_admin_session": "adm"}, sim.random.Random(1))
        self.assertEqual(res, {"faction_a": "国A", "faction_b": "国B"})

    def test_11_try_random_alliance(self) -> None:
        state = {"created_name": None}

        class FakeClient:
            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                if path == "/api/diplomacy":
                    if cookies is None:
                        return {"alliances": []}, {}
                    if state["created_name"]:
                        return {
                            "alliances": [{"id": 5, "name": state["created_name"], "members": [1]}],
                            "alliance_invites": [{"id": 99, "alliance_id": 5}],
                        }, {}
                if path == "/api/admin/debug/accounts":
                    return {
                        "entity_generation": "gen-1",
                        "accounts": [
                            {"id": 10, "faction_id": 1, "is_leader": True},
                            {"id": 20, "faction_id": 2, "is_leader": True},
                        ],
                        "factions": [{"id": 1, "name": "国A"}, {"id": 2, "name": "国B"}],
                    }, {}
                if path == "/api/admin/debug/impersonate":
                    return {"ok": True}, {"seiryokuzu_session": f"tok-{payload['user_id']}"}
                if path == "/api/diplomacy/alliances":
                    if payload["action"] == "create":
                        state["created_name"] = payload["name"]
                    elif payload["action"] == "invite":
                        assert payload["alliance_id"] == 5
                    elif payload["action"] == "respond":
                        assert payload == {"action": "respond", "invite_id": 99, "accept": True}
                    return {"ok": True}, {}
                raise AssertionError(f"unexpected: {method} {path}")

        res = sim.try_random_alliance(FakeClient(), {"seiryokuzu_admin_session": "adm"}, sim.random.Random(1))
        self.assertIsNotNone(res)
        assert res is not None
        self.assertEqual(set(res["members"]), {"国A", "国B"})

    def test_11_advance_ticks_records_event_stats(self) -> None:
        class FakeServer:
            def ensure_alive(self) -> None:
                return

        class FakeClient:
            def __init__(self) -> None:
                self.tick = 0

            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                if path == "/api/admin/tick":
                    self.tick += 1
                    return {"tick_number": self.tick, "replayed": False}, {}
                raise AssertionError(path)

        stats: dict[str, int] = {}
        with (
            mock.patch.object(
                sim,
                "try_random_secession",
                return_value={"username": "u", "old_faction_name": "A", "new_faction_name": "B", "color_id": 3},
            ),
            mock.patch.object(sim, "try_random_ally_join", return_value={"war_id": 1, "faction_name": "C"}),
            mock.patch.object(sim, "try_random_ceasefire", return_value={"faction_a": "A", "faction_b": "D"}),
            mock.patch.object(sim, "try_random_alliance", return_value={"alliance_name": "X", "members": ["E", "F"]}),
        ):
            sim.advance_ticks(
                FakeServer(),
                FakeClient(),
                {"seiryokuzu_admin_session": "adm"},
                target_ticks=2,
                season_id=1,
                entity_gen="gen-1",
                cur_tick=0,
                max_ticks=10,
                rng=sim.random.Random(1),
                secession_prob=1.0,
                secession_interval=2,
                ally_join_prob=1.0,
                ceasefire_prob=1.0,
                alliance_prob=1.0,
                diplomacy_interval=2,
                event_stats=stats,
            )
        self.assertEqual(
            stats,
            {
                "secessions": 1,
                "wars_declared": 0,
                "ally_joins": 1,
                "ceasefires": 1,
                "ceasefires_rejected": 0,
                "alliances_formed": 1,
                "alliances_joined": 0,
                "alliances_left": 0,
                "alliances_transferred": 0,
                "alliances_kicked": 0,
                "protectorates_formed": 0,
                "protectorates_released": 0,
                "protectorate_revolts": 0,
                "cessions": 0,
                "annexations": 0,
                "cession_requests_accepted": 0,
                "cession_requests_rejected": 0,
                "cession_requests_expired": 0,
                "factions_founded": 0,
                "unaffiliated_joins": 0,
                "member_transfers": 0,
                "member_transfers_stranded": 0,
                "vice_promotions": 0,
                "tactical_actions": 0,
                "developments": 0,
                "ap_refills": 0,
            },
        )

    # (12) サーバー側 debug_bot オプションと bot/step 連携
    def test_12_bot_cli_options_and_step_integration(self) -> None:
        args = sim.parse_args(
            [
                "--bot-mode", "tactical",
                "--bot-preset", "total_war",
                "--bot-interval", "3",
                "--bot-budget-ms", "45",
            ]
        )
        self.assertEqual(args.bot_mode, "tactical")
        self.assertEqual(args.bot_preset, "total_war")
        self.assertEqual(args.bot_interval, 3)
        self.assertEqual(args.bot_budget_ms, 45)

        class FakeServer:
            def ensure_alive(self) -> None:
                return

        class FakeClient:
            def __init__(self) -> None:
                self.tick = 0
                self.bot_steps = 0

            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                if path == "/api/admin/tick":
                    self.tick += 1
                    return {"tick_number": self.tick, "replayed": False}, {}
                if path == "/api/admin/debug/bot/step":
                    self.bot_steps += 1
                    assert payload == {
                        "expected_season_id": 1,
                        "entity_generation": "gen-1",
                        "expected_tick_number": self.tick,
                    }
                    return {
                        "ok": True,
                        "report": {
                            "tactical_actions": 4,
                            "elapsed_ms": 2,
                            "strategy": {
                                "wars_declared": 1,
                                "ally_joins": 1,
                                "ceasefires_scheduled": 0,
                                "ceasefires_rejected": 1,
                                "campaign_ceasefires_scheduled": 1,
                                "alliances_formed": 1,
                                "alliances_joined": 2,
                                "alliances_left": 1,
                                "alliances_transferred": 1,
                                "alliances_kicked": 1,
                                "protectorates_formed": 1,
                                "protectorates_released": 0,
                                "protectorate_revolts": 1,
                            },
                        },
                    }, {}
                raise AssertionError(f"unexpected: {method} {path}")

        client = FakeClient()
        stats: dict[str, int] = {}
        sim.advance_ticks(
            FakeServer(),
            client,
            {"seiryokuzu_admin_session": "adm"},
            target_ticks=4,
            season_id=1,
            entity_gen="gen-1",
            cur_tick=0,
            max_ticks=10,
            rng=sim.random.Random(1),
            bot_enabled=True,
            bot_interval=2,
            bot_mode="full",
            event_stats=stats,
        )
        self.assertEqual(client.bot_steps, 2)
        self.assertEqual(stats["tactical_actions"], 8)
        self.assertEqual(stats["wars_declared"], 2)
        self.assertEqual(stats["ally_joins"], 2)
        self.assertEqual(stats["ceasefires"], 2)
        self.assertEqual(stats["ceasefires_rejected"], 2)
        self.assertEqual(stats["alliances_formed"], 2)
        self.assertEqual(stats["alliances_joined"], 4)
        self.assertEqual(stats["alliances_left"], 2)
        self.assertEqual(stats["alliances_transferred"], 2)
        self.assertEqual(stats["alliances_kicked"], 2)
        self.assertEqual(stats["protectorates_formed"], 2)
        self.assertEqual(stats["protectorates_released"], 0)
        self.assertEqual(stats["protectorate_revolts"], 2)
        # 旧応答でフィールドが欠けても 0 扱いになること
        self.assertEqual(stats["developments"], 0)
        self.assertEqual(stats["ap_refills"], 0)

        # 非ゼロの複数ステップ応答が正しく合計され、終了時一覧フォーマットに含まれること
        class FakeEconClient:
            def __init__(self) -> None:
                self.tick = 0
                self.bot_steps = 0

            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                if path == "/api/admin/tick":
                    self.tick += 1
                    return {"tick_number": self.tick, "replayed": False}, {}
                if path == "/api/admin/debug/bot/step":
                    self.bot_steps += 1
                    return {
                        "ok": True,
                        "report": {
                            "tactical_actions": 3,
                            "elapsed_ms": 1,
                            "tactics": {"developments": 2},
                            "strategy": {"ap_refills_triggered": 1},
                        },
                    }, {}
                raise AssertionError(f"unexpected: {method} {path}")

        econ_stats: dict[str, int] = {}
        sim.advance_ticks(
            FakeServer(),
            FakeEconClient(),
            {"seiryokuzu_admin_session": "adm"},
            target_ticks=4,
            season_id=1,
            entity_gen="gen-1",
            cur_tick=0,
            max_ticks=10,
            rng=sim.random.Random(1),
            bot_enabled=True,
            bot_interval=2,
            bot_mode="full",
            event_stats=econ_stats,
        )
        self.assertEqual(econ_stats["developments"], 4)
        self.assertEqual(econ_stats["ap_refills"], 2)
        summary_line = sim.format_event_stats(econ_stats)
        self.assertIn("開発=4", summary_line)
        self.assertIn("AP均等配布=2", summary_line)

        # 最終 Tick と Bot 間隔が一致しても最終 Tick 到達後は bot/step を呼ばない
        client_final = FakeClient()
        sim.advance_ticks(
            FakeServer(),
            client_final,
            {"seiryokuzu_admin_session": "adm"},
            target_ticks=4,
            season_id=1,
            entity_gen="gen-1",
            cur_tick=0,
            max_ticks=4,
            rng=sim.random.Random(1),
            bot_enabled=True,
            bot_interval=2,
            bot_mode="full",
            event_stats={},
        )
        self.assertEqual(client_final.bot_steps, 1)

    # (13) 勢力名の固有名詞 + 政体名ランダム合成
    def test_13_faction_names_combine_base_and_government_randomly(self) -> None:
        rng = sim.random.Random(123)
        names = sim.build_faction_names(rng, 10)
        self.assertEqual(len(names), 10)
        self.assertEqual(len(set(names)), 10)
        for name in names:
            self.assertLessEqual(len(name), 16)
            matched = [
                (base, gov)
                for base in sim.FACTION_BASE_NAMES
                for gov in sim.FACTION_GOVERNMENT_TYPES
                if name == f"{base}{gov}"
            ]
            self.assertEqual(len(matched), 1, f"不正な勢力名: {name}")

        # 固有名詞数 (32) を超えても別政体との組み合わせでユニークに生成できること
        many_names = sim.build_faction_names(sim.random.Random(99), len(sim.FACTION_BASE_NAMES) + 5)
        self.assertEqual(len(many_names), len(sim.FACTION_BASE_NAMES) + 5)
        self.assertEqual(len(set(many_names)), len(many_names))

        # pick_unused_faction_name も既存名と重複せず合成されること
        used = {f"{base}王国" for base in sim.FACTION_BASE_NAMES}
        picked = sim.pick_unused_faction_name(sim.random.Random(7), used)
        self.assertNotIn(picked, used)
        self.assertTrue(any(picked.endswith(gov) for gov in sim.FACTION_GOVERNMENT_TYPES))

    # (14) プリセットと明示オプションの区別（0.0 上書き・Bot なし既定値）
    def test_14_resolve_effective_probs_distinguishes_preset_explicit_zero_and_off(self) -> None:
        chaos_args = sim.parse_args(["--bot-mode", "full", "--bot-preset", "chaos"])
        self.assertEqual(
            sim.resolve_effective_probs(chaos_args),
            {
                "secession_prob": 0.08,
                "ally_join_prob": 0.30,
                "ceasefire_prob": 0.10,
                "alliance_prob": 0.10,
                "alliance_join_prob": 0.12,
                "alliance_leave_prob": 0.10,
                "alliance_manage_prob": 0.08,
                "protectorate_prob": 0.10,
                "protectorate_release_prob": 0.08,
                "cession_prob": 0.06,
                "annex_prob": 0.05,
                "cession_request_prob": 0.06,
                "unaffiliated_prob": 0.40,
                "transfer_prob": 0.06,
                "vice_leader_prob": 0.15,
            },
        )

        # 明示指定 0.0 はプリセット値より優先されること
        override_args = sim.parse_args(
            [
                "--bot-mode", "full",
                "--bot-preset", "chaos",
                "--ally-join-prob", "0.0",
                "--secession-prob", "0.5",
                "--alliance-join-prob", "0.0",
                "--alliance-leave-prob", "0.25",
                "--alliance-manage-prob", "0.12",
                "--protectorate-prob", "0.0",
                "--protectorate-release-prob", "0.15",
                "--cession-prob", "0.0",
                "--annex-prob", "0.09",
                "--cession-request-prob", "0.0",
                "--unaffiliated-prob", "0.5",
                "--transfer-prob", "0.0",
                "--vice-leader-prob", "0.2",
            ]
        )
        self.assertEqual(
            sim.resolve_effective_probs(override_args),
            {
                "secession_prob": 0.5,
                "ally_join_prob": 0.0,
                "ceasefire_prob": 0.10,
                "alliance_prob": 0.10,
                "alliance_join_prob": 0.0,
                "alliance_leave_prob": 0.25,
                "alliance_manage_prob": 0.12,
                "protectorate_prob": 0.0,
                "protectorate_release_prob": 0.15,
                "cession_prob": 0.0,
                "annex_prob": 0.09,
                "cession_request_prob": 0.0,
                "unaffiliated_prob": 0.5,
                "transfer_prob": 0.0,
                "vice_leader_prob": 0.2,
            },
        )

        # configure_server_bot が同盟参加・離反確率もそのまま送信すること
        sent_payloads: list[dict[str, object]] = []

        class CaptureClient:
            def request(self, method, path, payload=None, cookies=None, **kwargs):
                sent_payloads.append(dict(payload or {}))
                return {"ok": True}, {}

        ok = sim.configure_server_bot(
            CaptureClient(),
            {"seiryokuzu_admin_session": "adm"},
            override_args,
            used_seed=42,
        )
        self.assertTrue(ok)
        self.assertEqual(len(sent_payloads), 1)
        self.assertEqual(sent_payloads[0]["alliance_join_prob"], 0.0)
        self.assertEqual(sent_payloads[0]["alliance_leave_prob"], 0.25)
        self.assertEqual(sent_payloads[0]["alliance_manage_prob"], 0.12)
        self.assertEqual(sent_payloads[0]["protectorate_prob"], 0.0)
        self.assertEqual(sent_payloads[0]["protectorate_release_prob"], 0.15)

        # Bot なし (off / auto_only) では既存の既定値を維持すること
        for mode in ("off", "auto_only"):
            off_args = sim.parse_args(["--bot-mode", mode, "--bot-preset", "chaos"])
            self.assertEqual(sim.resolve_effective_probs(off_args), sim.LEGACY_DEFAULT_PROBS)

    # (15) 負数・境界シードから Rust Bot 向け u64 シードを決定論的に派生
    def test_15_derive_bot_seed_u64_handles_negative_and_boundaries(self) -> None:
        max_u64 = (1 << 64) - 1
        for seed in (-1, -99999999999999999999, 0, 1, 42, max_u64, 1 << 64, 1 << 128):
            derived = sim.derive_bot_seed_u64(seed)
            self.assertIsInstance(derived, int)
            self.assertGreaterEqual(derived, 0)
            self.assertLessEqual(derived, max_u64)
            self.assertEqual(derived, sim.derive_bot_seed_u64(seed))
        self.assertNotEqual(sim.derive_bot_seed_u64(-1), sim.derive_bot_seed_u64(1))

    # (16) 状況判断ベースの分離独立（肥大化・多正面戦勢力と持ち出し規模優先）
    def test_16_try_random_secession_prefers_bloated_strained_faction_and_larger_cluster(self) -> None:
        seceded_paths: list[tuple[str, dict]] = []

        class FakeClient:
            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                if path == "/api/admin/debug/accounts":
                    return {
                        "entity_generation": "gen-16",
                        "accounts": [
                            # 小規模・平時の勢力1
                            {"id": 1, "username": "SmallLeader", "faction_id": 1, "faction_name": "小国A", "is_leader": True, "ap": 100},
                            {"id": 2, "username": "SmallMember", "faction_id": 1, "faction_name": "小国A", "is_leader": False, "ap": 100},
                            # 肥大化・多正面戦の勢力2（候補2名）
                            {"id": 3, "username": "BigLeader", "faction_id": 2, "faction_name": "大帝国B", "is_leader": True, "ap": 100},
                            {"id": 4, "username": "BigMemberWeak", "faction_id": 2, "faction_name": "大帝国B", "is_leader": False, "ap": 100},
                            {"id": 5, "username": "BigMemberStrong", "faction_id": 2, "faction_name": "大帝国B", "is_leader": False, "is_vice_leader": True, "ap": 100},
                        ],
                        "factions": [
                            {"id": 1, "name": "小国A", "color_id": 1, "territory_count": 50, "member_count": 2},
                            {"id": 2, "name": "大帝国B", "color_id": 2, "territory_count": 500, "member_count": 6},
                            {"id": 3, "name": "隣国C", "color_id": 3, "territory_count": 100, "member_count": 2},
                            {"id": 4, "name": "隣国D", "color_id": 4, "territory_count": 100, "member_count": 2},
                        ],
                    }, {}
                if path == "/api/diplomacy":
                    return {
                        "wars": [
                            {"faction_a": 2, "faction_b": 3, "effective_in": None},
                            {"faction_a": 2, "faction_b": 4, "effective_in": None},
                        ],
                    }, {}
                if path == "/api/admin/debug/impersonate":
                    uid = int(payload["user_id"])
                    return {"ok": True}, {"seiryokuzu_session": f"tok-{uid}"}
                if path.endswith("/secede/preview"):
                    tok = cookies["seiryokuzu_session"]
                    est = {"tok-2": 30, "tok-4": 40, "tok-5": 250}[tok]
                    return {
                        "can_secede": True,
                        "secession_ap_cost": 50,
                        "confirmation_token": f"conf-{tok}",
                        "estimated_max_secede_cells": est,
                    }, {}
                if path.endswith("/secede"):
                    seceded_paths.append((path, dict(cookies or {})))
                    return {"ok": True}, {}
                raise AssertionError(f"unexpected call: {method} {path}")

        res = sim.try_random_secession(
            FakeClient(),
            {"seiryokuzu_admin_session": "admin-tok"},
            sim.random.Random(1),
            max_candidates=5,
        )
        self.assertIsNotNone(res)
        assert res is not None
        self.assertEqual(res["username"], "BigMemberStrong")
        self.assertEqual(res["old_faction_name"], "大帝国B")
        self.assertEqual(seceded_paths, [("/api/factions/2/secede", {"seiryokuzu_session": "tok-5"})])

    # (17) 分離独立: AP不足の高得点5人で候補枠が埋まっても6人目を実行できること
    def test_17_secession_does_not_waste_candidate_slots_on_insufficient_ap(self) -> None:
        previewed_uids: list[int] = []
        seceded_uids: list[int] = []

        class FakeClient:
            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                if path == "/api/admin/debug/accounts":
                    accounts = [
                        {"id": 1, "username": "LeaderBig", "faction_id": 1, "faction_name": "大国A", "is_leader": True, "ap": 1000},
                        {"id": 10, "username": "LeaderSmall", "faction_id": 2, "faction_name": "小国B", "is_leader": True, "ap": 1000},
                    ]
                    # 高得点・1 AP の非リーダー 5 人（大国・副リーダー）
                    for uid in range(2, 7):
                        accounts.append({
                            "id": uid,
                            "username": f"LowAP{uid}",
                            "faction_id": 1,
                            "faction_name": "大国A",
                            "is_leader": False,
                            "is_vice_leader": True,
                            "ap": 1,
                        })
                    # 6 人目: スコアは低いが 500 AP を満たす実行可能な候補（小国・一般）
                    accounts.append({
                        "id": 7,
                        "username": "ReadyMember",
                        "faction_id": 2,
                        "faction_name": "小国B",
                        "is_leader": False,
                        "is_vice_leader": False,
                        "ap": 600,
                    })
                    return {
                        "entity_generation": "gen-17",
                        "accounts": accounts,
                        "factions": [
                            {"id": 1, "name": "大国A", "color_id": 1, "territory_count": 500, "member_count": 6},
                            {"id": 2, "name": "小国B", "color_id": 2, "territory_count": 50, "member_count": 2},
                        ],
                    }, {}
                if path == "/api/diplomacy":
                    return {"wars": [], "campaigns": []}, {}
                if path == "/api/admin/debug/impersonate":
                    uid = int(payload["user_id"])
                    return {"ok": True}, {"seiryokuzu_session": f"tok-{uid}"}
                if path.endswith("/secede/preview"):
                    uid = int(cookies["seiryokuzu_session"].split("-")[1])
                    previewed_uids.append(uid)
                    if uid < 7:
                        return {
                            "can_secede": False,
                            "block_reason": "分離独立には500 APが必要です",
                            "secession_ap_cost": 500,
                        }, {}
                    return {
                        "can_secede": True,
                        "secession_ap_cost": 500,
                        "confirmation_token": "conf-7",
                        "estimated_max_secede_cells": 80,
                    }, {}
                if path.endswith("/secede"):
                    uid = int(cookies["seiryokuzu_session"].split("-")[1])
                    seceded_uids.append(uid)
                    return {"ok": True}, {}
                raise AssertionError(f"unexpected call: {method} {path}")

        res = sim.try_random_secession(
            FakeClient(),
            {"seiryokuzu_admin_session": "admin-tok"},
            sim.random.Random(1),
            max_candidates=5,
        )
        self.assertIsNotNone(res)
        assert res is not None
        self.assertEqual(res["username"], "ReadyMember")
        self.assertEqual(seceded_uids, [7])
        # 1 人目で必要 AP=500 を学習するため、残りの AP=1 候補 4 人は preview せずスキップされる
        self.assertEqual(len(previewed_uids), 2)
        self.assertEqual(previewed_uids[-1], 7)

    # (18) 個別停戦と一括停戦で合意直後・猶予中・発効後の戦況評価を同じ基準で扱うこと
    def test_18_secession_treats_individual_and_campaign_ceasefire_grace_identically(self) -> None:
        def run_case(diplomacy: dict) -> str:
            class FakeClient:
                def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                    if path == "/api/admin/debug/accounts":
                        return {
                            "entity_generation": "gen-18",
                            "accounts": [
                                {"id": 1, "username": "L1", "faction_id": 1, "faction_name": "国1", "is_leader": True, "ap": 100},
                                {"id": 2, "username": "M1", "faction_id": 1, "faction_name": "国1", "is_leader": False, "ap": 100},
                                {"id": 3, "username": "L2", "faction_id": 2, "faction_name": "国2", "is_leader": True, "ap": 100},
                                {"id": 4, "username": "M2", "faction_id": 2, "faction_name": "国2", "is_leader": False, "ap": 100},
                            ],
                            "factions": [
                                {"id": 1, "name": "国1", "color_id": 1, "territory_count": 200, "member_count": 2},
                                {"id": 2, "name": "国2", "color_id": 2, "territory_count": 200, "member_count": 2},
                                {"id": 3, "name": "国3", "color_id": 3, "territory_count": 200, "member_count": 2},
                                {"id": 4, "name": "国4", "color_id": 4, "territory_count": 200, "member_count": 2},
                            ],
                        }, {}
                    if path == "/api/diplomacy":
                        return diplomacy, {}
                    if path == "/api/admin/debug/impersonate":
                        uid = int(payload["user_id"])
                        return {"ok": True}, {"seiryokuzu_session": f"tok-{uid}"}
                    if path.endswith("/secede/preview"):
                        return {
                            "can_secede": True,
                            "secession_ap_cost": 50,
                            "confirmation_token": "conf",
                            "estimated_max_secede_cells": 50,
                        }, {}
                    if path.endswith("/secede"):
                        return {"ok": True}, {}
                    raise AssertionError(f"unexpected call: {method} {path}")

            res = sim.try_random_secession(
                FakeClient(),
                {"seiryokuzu_admin_session": "admin-tok"},
                sim.random.Random(1),
                max_candidates=2,
            )
            assert res is not None
            return res["username"]

        # 国1は常に国3と1件の通常交戦中。国2は比較対象（個別 or 一括停戦の3フェーズ）。
        # (a) 合意直後/交戦中: 国2は 2 件交戦 -> M2 優勢
        ind_active = run_case({
            "wars": [
                {"faction_a": 1, "faction_b": 3, "war_id": 10, "effective_in": None},
                {"faction_a": 2, "faction_b": 3, "war_id": 20, "effective_in": None},
                {"faction_a": 2, "faction_b": 4, "war_id": 21, "effective_in": None},
            ],
            "campaigns": [],
        })
        camp_active = run_case({
            "wars": [
                {"faction_a": 1, "faction_b": 3, "war_id": 10, "effective_in": None},
                {"faction_a": 2, "faction_b": 3, "war_id": 20, "effective_in": None},
                {"faction_a": 2, "faction_b": 4, "war_id": 20, "effective_in": None},
            ],
            "campaigns": [{"id": 20, "effective_in": None}],
        })
        self.assertEqual(ind_active, "M2")
        self.assertEqual(camp_active, ind_active)

        # (b) 停戦猶予中: 国2の交戦は除外 -> 交戦1件の M1 が選ばれる（個別・一括で一致）
        ind_grace = run_case({
            "wars": [
                {"faction_a": 1, "faction_b": 3, "war_id": 10, "effective_in": None},
                {"faction_a": 2, "faction_b": 3, "war_id": 20, "effective_in": 3},
                {"faction_a": 2, "faction_b": 4, "war_id": 21, "effective_in": 3},
            ],
            "campaigns": [],
        })
        camp_grace = run_case({
            "wars": [
                {"faction_a": 1, "faction_b": 3, "war_id": 10, "effective_in": None},
                {"faction_a": 2, "faction_b": 3, "war_id": 20, "effective_in": None},
                {"faction_a": 2, "faction_b": 4, "war_id": 20, "effective_in": None},
            ],
            "campaigns": [{"id": 20, "effective_in": 3}],
        })
        self.assertEqual(ind_grace, "M1")
        self.assertEqual(camp_grace, ind_grace)

        # (c) 発効後: 国2の戦争が消える -> M1 が選ばれる（猶予中と一致）
        after = run_case({
            "wars": [{"faction_a": 1, "faction_b": 3, "war_id": 10, "effective_in": None}],
            "campaigns": [],
        })
        self.assertEqual(after, "M1")
        self.assertEqual(camp_grace, after)

    # (19) --alliance-join-prob / --alliance-leave-prob の有効範囲チェックと 404 通知
    def test_19_alliance_join_leave_options_scope_and_404_warning(self) -> None:
        import io
        from contextlib import redirect_stdout

        for mode in ("off", "auto_only", "tactical"):
            # 正値は盤面準備前に拒否
            for opt in (
                "--alliance-join-prob",
                "--alliance-leave-prob",
                "--alliance-manage-prob",
                "--protectorate-prob",
                "--protectorate-release-prob",
            ):
                args = sim.parse_args(["--bot-mode", mode, opt, "0.2", "--ticks", "0"])
                with self.assertRaisesRegex(ValueError, "--bot-mode full"):
                    sim.run_simulation(args)

            # 0 は許容（別のチェックへ進ませるためヘルパ確認）
            zero_args = sim.parse_args(
                [
                    "--bot-mode",
                    mode,
                    "--alliance-join-prob",
                    "0.0",
                    "--alliance-leave-prob",
                    "0.0",
                    "--alliance-manage-prob",
                    "0.0",
                    "--protectorate-prob",
                    "0.0",
                    "--protectorate-release-prob",
                    "0.0",
                ]
            )
            self.assertEqual(sim.resolve_effective_probs(zero_args)["alliance_join_prob"], 0.0)
            self.assertEqual(sim.resolve_effective_probs(zero_args)["alliance_leave_prob"], 0.0)
            self.assertEqual(sim.resolve_effective_probs(zero_args)["alliance_manage_prob"], 0.0)
            self.assertEqual(sim.resolve_effective_probs(zero_args)["protectorate_prob"], 0.0)
            self.assertEqual(sim.resolve_effective_probs(zero_args)["protectorate_release_prob"], 0.0)

        # 古いサーバー (404) へのフォールバック時は黙って無視せず警告を出す
        class OldServerClient:
            def request(self, method, path, payload=None, cookies=None, **kwargs):
                raise sim.ApiError(404, "not_found", "missing")

        buf = io.StringIO()
        pos_args = sim.parse_args(["--bot-mode", "full", "--alliance-join-prob", "0.1"])
        with redirect_stdout(buf):
            ok = sim.configure_server_bot(OldServerClient(), {"seiryokuzu_admin_session": "a"}, pos_args, used_seed=1)
        self.assertFalse(ok)
        self.assertIn("適用されません", buf.getvalue())

        buf_zero = io.StringIO()
        zero_full_args = sim.parse_args(
            [
                "--bot-mode",
                "full",
                "--alliance-join-prob",
                "0.0",
                "--alliance-leave-prob",
                "0.0",
                "--alliance-manage-prob",
                "0.0",
                "--protectorate-prob",
                "0.0",
                "--protectorate-release-prob",
                "0.0",
            ]
        )
        with redirect_stdout(buf_zero):
            ok_zero = sim.configure_server_bot(
                OldServerClient(), {"seiryokuzu_admin_session": "a"}, zero_full_args, used_seed=1
            )
        self.assertFalse(ok_zero)
        self.assertNotIn("適用されません", buf_zero.getvalue())

    # (20) 状況判断ベースの部分割譲・併合（正規API経由・メンバー上限・失敗時キャンセル）
    def test_20_dynamic_cession_and_annexation_use_hints_and_official_api(self) -> None:
        calls: list[tuple[str, str, dict | None]] = []

        class FakeClient:
            def __init__(self, fail_respond: bool = False) -> None:
                self.fail_respond = fail_respond

            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                calls.append((method, path, payload))
                if path == "/api/diplomacy":
                    return {
                        "wars": [],
                        "campaigns": [],
                        "alliances": [],
                        "protectorates": [
                            {"id": 1, "suzerain_faction_id": 1, "protectorate_faction_id": 2},
                        ],
                    }, {}
                if path == "/api/admin/debug/accounts":
                    return {
                        "entity_generation": "gen-20",
                        "accounts": [
                            {"id": 1, "username": "SuzLeader", "faction_id": 1, "is_leader": True},
                            {"id": 2, "username": "ProtLeader", "faction_id": 2, "is_leader": True},
                            {"id": 3, "username": "FullLeader", "faction_id": 3, "is_leader": True},
                        ],
                        "factions": [
                            {"id": 1, "name": "宗主帝国", "territory_count": 500, "core_count": 3, "member_count": 2},
                            {"id": 2, "name": "小保護国", "territory_count": 40, "core_count": 1, "member_count": 2},
                            {"id": 3, "name": "満員大国", "territory_count": 600, "core_count": 3, "member_count": 5},
                        ],
                    }, {}
                if path == "/api/admin/debug/impersonate":
                    return {"ok": True}, {"seiryokuzu_session": f"tok-{payload['user_id']}"}
                if path == "/api/diplomacy/cession/propose":
                    return {"ok": True, "id": 77, "cell_count": 6}, {}
                if path == "/api/diplomacy/cession/77":
                    return {"id": 77, "confirmation_token": "ctok-77"}, {}
                if path == "/api/diplomacy/cession/77/respond":
                    if self.fail_respond:
                        raise sim.ApiError(409, "conflict", "changed")
                    return {"ok": True}, {}
                if path == "/api/diplomacy/cession/77/cancel":
                    return {"ok": True}, {}
                raise AssertionError(f"unexpected: {method} {path}")

        hints = [
            {"from_fid": 1, "to_fid": 2, "spans": [[10, 49, 49], [11, 49, 49]]},
            {"from_fid": 2, "to_fid": 1, "spans": [[10, 50, 50]]},
            {"from_fid": 2, "to_fid": 3, "spans": [[10, 50, 50]]},
        ]

        # 1. 部分割譲: 保護関係にあるペアで mode=partial が実行される
        ces = sim.try_random_cession(
            FakeClient(),
            {"seiryokuzu_admin_session": "adm"},
            sim.random.Random(1),
            cession_hints=hints,
        )
        self.assertIsNotNone(ces)
        assert ces is not None
        self.assertEqual(ces["cell_count"], 6)
        propose_calls = [p for m, path, p in calls if path == "/api/diplomacy/cession/propose"]
        self.assertEqual(propose_calls[0]["mode"], "partial")

        # 2. 併合: faction_max_members=5 のため満員大国(5+2>5)は除外され、宗主帝国(2+2<=5)へ併合
        calls.clear()
        anx = sim.try_random_annexation(
            FakeClient(),
            {"seiryokuzu_admin_session": "adm"},
            sim.random.Random(1),
            cession_hints=hints,
            faction_max_members=5,
        )
        self.assertIsNotNone(anx)
        assert anx is not None
        self.assertEqual(anx["from_faction_name"], "小保護国")
        self.assertEqual(anx["to_faction_name"], "宗主帝国")
        propose_anx = [p for m, path, p in calls if path == "/api/diplomacy/cession/propose"]
        self.assertEqual(propose_anx[0]["mode"], "all")
        self.assertEqual(propose_anx[0]["target_faction_id"], 1)

        # 3. 応答失敗時は cancel を呼んでゴミ提案を残さない
        calls.clear()
        failed = sim.try_random_annexation(
            FakeClient(fail_respond=True),
            {"seiryokuzu_admin_session": "adm"},
            sim.random.Random(1),
            cession_hints=hints,
            faction_max_members=5,
        )
        self.assertIsNone(failed)
        self.assertTrue(any(path == "/api/diplomacy/cession/77/cancel" for _, path, _ in calls))

    # (21) 割譲・併合要求の受諾・却下と却下時の war_grudges 送信
    def test_21_cession_request_accept_and_reject_triggers_war_grudge(self) -> None:
        def make_client(target_in_alliance: bool):
            calls: list[tuple[str, str, dict | None]] = []

            class FakeClient:
                def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                    calls.append((method, path, payload))
                    if path == "/api/admin/debug/accounts":
                        return {
                            "entity_generation": "gen-21",
                            "accounts": [
                                {"id": 1, "username": "BigLeader", "faction_id": 1, "is_leader": True, "ap": 100},
                                {"id": 2, "username": "SmallLeader", "faction_id": 2, "is_leader": True, "ap": 100},
                            ],
                            "factions": [
                                {"id": 1, "name": "大帝国", "color_id": 1, "territory_count": 500, "core_count": 3, "member_count": 1, "join_policy": 0},
                                {"id": 2, "name": "小国", "color_id": 2, "territory_count": 20, "core_count": 1, "member_count": 1, "join_policy": 0},
                            ],
                        }, {}
                    if path == "/api/diplomacy":
                        alliances = [{"id": 10, "members": [2, 3]}] if target_in_alliance else []
                        return {"alliances": alliances, "protectorates": [], "wars": [], "campaigns": []}, {}
                    if path == "/api/admin/debug/impersonate":
                        return {"ok": True}, {"seiryokuzu_session": f"u{payload['user_id']}"}
                    if path == "/api/diplomacy/cession/request":
                        return {"ok": True, "id": 91, "cell_count": 20}, {}
                    if path == "/api/diplomacy/cession/91":
                        return {"id": 91, "confirmation_token": "tok-91"}, {}
                    if path == "/api/diplomacy/cession/91/respond":
                        return {"ok": True}, {}
                    raise AssertionError(f"unexpected: {method} {path}")

            return FakeClient(), calls

        hints = [{"from_fid": 2, "to_fid": 1, "spans": [[10, 50, 50]]}]

        # 1. 後ろ盾なし & ratio >= 4.0 → 受諾
        c_acc, calls_acc = make_client(target_in_alliance=False)
        res_acc = sim.try_random_cession_request(
            c_acc, {"seiryokuzu_admin_session": "adm"}, sim.random.Random(1), cession_hints=hints
        )
        self.assertIsNotNone(res_acc)
        assert res_acc is not None
        self.assertTrue(res_acc["accepted"])
        self.assertEqual(res_acc["mode"], "all")
        resp_acc = [p for _, path, p in calls_acc if path == "/api/diplomacy/cession/91/respond"]
        self.assertTrue(resp_acc[0]["accept"])

        # 2. 同盟後ろ盾あり → 却下
        c_rej, calls_rej = make_client(target_in_alliance=True)
        res_rej = sim.try_random_cession_request(
            c_rej, {"seiryokuzu_admin_session": "adm"}, sim.random.Random(1), cession_hints=hints
        )
        self.assertIsNotNone(res_rej)
        assert res_rej is not None
        self.assertFalse(res_rej["accepted"])
        resp_rej = [p for _, path, p in calls_rej if path == "/api/diplomacy/cession/91/respond"]
        self.assertFalse(resp_rej[0]["accept"])

        # 3. advance_ticks が却下後に次回の bot/step へ war_grudges を渡し、送信後はクリアする
        bot_payloads: list[dict] = []

        class FakeServer:
            def ensure_alive(self) -> None:
                return

        class StepClient:
            def __init__(self) -> None:
                self.tick = 0
                self.diplomacy_steps = set()

            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                if path == "/api/admin/tick":
                    self.tick += 1
                    return {"tick_number": self.tick, "replayed": False}, {}
                if path == "/api/admin/debug/bot/step":
                    bot_payloads.append(dict(payload or {}))
                    ran = self.tick in self.diplomacy_steps
                    return {
                        "ok": True,
                        "report": {"diplomacy_ran": ran, "tactical_actions": 0, "strategy": {}},
                    }, {}
                raise AssertionError(f"unexpected: {method} {path}")

        # 3. 既定間隔 (5/50) で 50 却下 -> 55 (外交未実行) は因縁維持 -> 100 (外交実行) で除去
        step_client = StepClient()
        step_client.diplomacy_steps = {100}
        stats: dict[str, int] = {}
        sim.advance_ticks(
            FakeServer(),
            step_client,
            {"seiryokuzu_admin_session": "adm"},
            target_ticks=100,
            season_id=1,
            entity_gen="gen-21",
            cur_tick=0,
            max_ticks=200,
            rng=sim.random.Random(1),
            cession_request_prob=1.0,
            diplomacy_interval=50,
            bot_enabled=True,
            bot_interval=5,
            bot_mode="full",
            event_stats=stats,
            cession_request_fn=lambda *a, **kw: {
                "accepted": False,
                "expired": False,
                "mode": "partial",
                "requester_fid": 1,
                "target_fid": 2,
                "requester_name": "大帝国",
                "target_name": "小国",
                "cell_count": 0,
            },
        )
        self.assertEqual(stats["cession_requests_rejected"], 2)
        by_tick = {p["expected_tick_number"]: p for p in bot_payloads}
        self.assertNotIn("war_grudges", by_tick[50])
        self.assertEqual(by_tick[55]["war_grudges"], [[1, 2]])
        self.assertEqual(by_tick[100]["war_grudges"], [[1, 2]])

        # 4. 失効 (expired=True)・部分成立 (ceded_cells 優先)・全中核小国の併合要求候補分離
        class OutcomeClient:
            def __init__(self, respond_body: dict, factions: list[dict]) -> None:
                self._respond = respond_body
                self._factions = factions
                self.propose_payloads: list[dict] = []

            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                if path == "/api/admin/debug/accounts":
                    return {
                        "entity_generation": "gen-21",
                        "accounts": [
                            {"id": 1, "username": "BigLeader", "faction_id": 1, "is_leader": True, "ap": 100},
                            {"id": 2, "username": "SmallLeader", "faction_id": 2, "is_leader": True, "ap": 100},
                        ],
                        "factions": self._factions,
                    }, {}
                if path == "/api/diplomacy":
                    return {"alliances": [], "protectorates": [], "wars": [], "campaigns": []}, {}
                if path == "/api/admin/debug/impersonate":
                    return {"ok": True}, {"seiryokuzu_session": f"u{payload['user_id']}"}
                if path == "/api/diplomacy/cession/request":
                    self.propose_payloads.append(dict(payload or {}))
                    return {"ok": True, "id": 92, "cell_count": 99}, {}
                if path == "/api/diplomacy/cession/92":
                    return {"id": 92, "confirmation_token": "tok-92"}, {}
                if path == "/api/diplomacy/cession/92/respond":
                    return dict(self._respond), {}
                raise AssertionError(f"unexpected: {method} {path}")

        # 失効は accepted=False, expired=True で返る
        exp_client = OutcomeClient(
            {"ok": True, "accepted": False, "expired": True},
            [
                {"id": 1, "name": "大帝国", "color_id": 1, "territory_count": 500, "core_count": 3, "member_count": 1, "join_policy": 0},
                {"id": 2, "name": "小国", "color_id": 2, "territory_count": 20, "core_count": 1, "member_count": 1, "join_policy": 0},
            ],
        )
        res_exp = sim.try_random_cession_request(
            exp_client, {"seiryokuzu_admin_session": "adm"}, sim.random.Random(1), cession_hints=hints
        )
        self.assertIsNotNone(res_exp)
        assert res_exp is not None
        self.assertTrue(res_exp["expired"])
        self.assertFalse(res_exp["accepted"])

        # 部分成立は要求時の cell_count (99) ではなく応答の ceded_cells (4) を使う
        part_client = OutcomeClient(
            {"ok": True, "accepted": True, "ceded_cells": 4},
            [
                {"id": 1, "name": "大帝国", "color_id": 1, "territory_count": 500, "core_count": 3, "member_count": 1, "join_policy": 0},
                {"id": 2, "name": "中堅国", "color_id": 2, "territory_count": 100, "core_count": 2, "member_count": 1, "join_policy": 0},
            ],
        )
        # ratio=5.0 だが territory 100 >= avg*0.5 (150) ではないので partial にするには 100 vs 200 (ratio=2.0) にするか war 付与
        part_client._factions[0]["territory_count"] = 450
        part_client._factions[1]["territory_count"] = 100
        # avg=275, avg*0.5=137.5 → faction 3 を足して avg を下げ、partial を選ぶ
        part_client._factions.append({"id": 3, "name": "第三国", "color_id": 3, "territory_count": 10, "core_count": 1, "member_count": 1, "join_policy": 0})
        res_part = sim.try_random_cession_request(
            part_client, {"seiryokuzu_admin_session": "adm"}, sim.random.Random(1), cession_hints=hints
        )
        self.assertIsNotNone(res_part)
        assert res_part is not None
        self.assertTrue(res_part["accepted"])
        self.assertEqual(res_part["mode"], "partial")
        self.assertEqual(res_part["cell_count"], 4)

        # 全中核の小国 (cession_hints なし、adjacent_pairs のみ) は併合要求候補になる
        core_only_client = OutcomeClient(
            {"ok": True, "accepted": True, "ceded_cells": 2},
            [
                {"id": 1, "name": "大帝国", "color_id": 1, "territory_count": 500, "core_count": 3, "member_count": 1, "join_policy": 0},
                {"id": 2, "name": "全中核小国", "color_id": 2, "territory_count": 2, "core_count": 2, "member_count": 1, "join_policy": 0},
            ],
        )
        res_core_all = sim.try_random_cession_request(
            core_only_client,
            {"seiryokuzu_admin_session": "adm"},
            sim.random.Random(1),
            cession_hints=[],
            adjacent_pairs=[[2, 1]],
        )
        self.assertIsNotNone(res_core_all)
        assert res_core_all is not None
        self.assertEqual(res_core_all["mode"], "all")
        self.assertEqual(core_only_client.propose_payloads[0]["mode"], "all")

        # 部分割譲対象のみ（ratio < avg*0.5 を満たさない）の場合、cession_hints が空なら要求されない
        core_only_no_part = OutcomeClient(
            {"ok": True, "accepted": True, "ceded_cells": 2},
            [
                {"id": 1, "name": "大帝国", "color_id": 1, "territory_count": 300, "core_count": 3, "member_count": 1, "join_policy": 0},
                {"id": 2, "name": "全中核中堅", "color_id": 2, "territory_count": 150, "core_count": 2, "member_count": 1, "join_policy": 0},
                {"id": 3, "name": "第三国", "color_id": 3, "territory_count": 200, "core_count": 3, "member_count": 1, "join_policy": 0},
            ],
        )
        res_core_skip = sim.try_random_cession_request(
            core_only_no_part,
            {"seiryokuzu_admin_session": "adm"},
            sim.random.Random(1),
            cession_hints=[],
            adjacent_pairs=[[2, 1]],
        )
        self.assertIsNone(res_core_skip)
        self.assertEqual(core_only_no_part.propose_payloads, [])

    # (22) 無所属ユーザーの建国・参加と弱小/交戦勢力からの勢力間移籍
    def test_22_unaffiliated_create_join_and_member_transfer(self) -> None:
        calls: list[tuple[str, str, dict | None]] = []

        class FakeClient:
            def __init__(self, factions: list[dict], accounts: list[dict], wars: list[dict] | None = None) -> None:
                self._factions = factions
                self._accounts = accounts
                self._wars = wars or []

            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                calls.append((method, path, payload))
                if path == "/api/admin/debug/accounts":
                    return {
                        "entity_generation": "gen-22",
                        "accounts": self._accounts,
                        "factions": self._factions,
                    }, {}
                if path == "/api/diplomacy":
                    return {"alliances": [], "protectorates": [], "wars": self._wars, "campaigns": []}, {}
                if path == "/api/admin/debug/impersonate":
                    return {"ok": True}, {"seiryokuzu_session": f"u{payload['user_id']}"}
                if path == "/api/factions":
                    return {"ok": True, "id": 99}, {}
                if path.endswith("/join") or path.endswith("/leave"):
                    return {"ok": True}, {}
                raise AssertionError(f"unexpected: {method} {path}")

        # 1. 開放勢力なし + 未占領ヒントあり → 建国
        c_create = FakeClient(
            factions=[{"id": 1, "name": "閉鎖国", "color_id": 1, "territory_count": 100, "member_count": 2, "join_policy": 1}],
            accounts=[{"id": 10, "username": "Nomad", "faction_id": 0, "is_leader": False, "ap": 100}],
        )
        res_create = sim.try_random_unaffiliated_action(
            c_create,
            {"seiryokuzu_admin_session": "adm"},
            sim.random.Random(1),
            unclaimed_land_hints=[[15, 25]],
        )
        self.assertIsNotNone(res_create)
        assert res_create is not None
        self.assertEqual(res_create["action"], "create")
        create_calls = [p for m, path, p in calls if m == "POST" and path == "/api/factions"]
        self.assertEqual(create_calls[0]["x"], 15)
        self.assertEqual(create_calls[0]["y"], 25)

        # 2. ヒントなし + 開放勢力あり（人数上限未満のみ対象） → 参加
        calls.clear()
        c_join = FakeClient(
            factions=[
                {"id": 1, "name": "満員国", "color_id": 1, "territory_count": 500, "member_count": 3, "join_policy": 0},
                {"id": 2, "name": "開放国", "color_id": 2, "territory_count": 200, "member_count": 1, "join_policy": 0},
            ],
            accounts=[{"id": 11, "username": "Drifter", "faction_id": 0, "is_leader": False, "ap": 100}],
        )
        res_join = sim.try_random_unaffiliated_action(
            c_join,
            {"seiryokuzu_admin_session": "adm"},
            sim.random.Random(1),
            unclaimed_land_hints=[],
            faction_max_members=3,
        )
        self.assertIsNotNone(res_join)
        assert res_join is not None
        self.assertEqual(res_join["action"], "join")
        self.assertEqual(res_join["faction_name"], "開放国")
        self.assertTrue(any(path == "/api/factions/2/join" for _, path, _ in calls))

        # 3. 弱小・交戦勢力の非リーダーが安定強国へ移籍（leave -> join）
        calls.clear()
        c_tr = FakeClient(
            factions=[
                {"id": 1, "name": "弱小国", "color_id": 1, "territory_count": 20, "member_count": 2, "join_policy": 0},
                {"id": 2, "name": "安定強国", "color_id": 2, "territory_count": 300, "member_count": 2, "join_policy": 0},
            ],
            accounts=[
                {"id": 1, "username": "WeakLeader", "faction_id": 1, "is_leader": True, "ap": 100},
                {"id": 2, "username": "Defector", "faction_id": 1, "is_leader": False, "ap": 100},
            ],
            wars=[{"faction_a": 1, "faction_b": 3, "effective_in": None}],
        )
        res_tr = sim.try_random_member_transfer(
            c_tr,
            {"seiryokuzu_admin_session": "adm"},
            sim.random.Random(1),
            faction_max_members=5,
        )
        self.assertIsNotNone(res_tr)
        assert res_tr is not None
        self.assertEqual(res_tr["username"], "Defector")
        self.assertEqual(res_tr["old_faction_name"], "弱小国")
        self.assertEqual(res_tr["new_faction_name"], "安定強国")
        seq = [path for m, path, _ in calls if m == "POST" and ("/leave" in path or "/join" in path)]
        self.assertEqual(seq, ["/api/factions/1/leave", "/api/factions/2/join"])

        # 4. 副リーダーしかいない勢力では脱退を送らない (#11)
        calls.clear()
        c_vice_only = FakeClient(
            factions=[
                {"id": 1, "name": "弱小国", "color_id": 1, "territory_count": 20, "member_count": 2, "join_policy": 0},
                {"id": 2, "name": "安定強国", "color_id": 2, "territory_count": 300, "member_count": 2, "join_policy": 0},
            ],
            accounts=[
                {"id": 1, "username": "WeakLeader", "faction_id": 1, "is_leader": True, "is_vice_leader": False, "ap": 100},
                {"id": 2, "username": "OnlyVice", "faction_id": 1, "is_leader": False, "is_vice_leader": True, "ap": 100},
            ],
        )
        res_vice = sim.try_random_member_transfer(
            c_vice_only, {"seiryokuzu_admin_session": "adm"}, sim.random.Random(1), faction_max_members=5
        )
        self.assertIsNone(res_vice)
        self.assertFalse(any("/leave" in path for _, path, _ in calls))

        # 5. 移籍先が満員なら脱退しない (#2)
        calls.clear()
        c_full = FakeClient(
            factions=[
                {"id": 1, "name": "弱小国", "color_id": 1, "territory_count": 20, "member_count": 2, "join_policy": 0},
                {"id": 2, "name": "満員強国", "color_id": 2, "territory_count": 300, "member_count": 3, "join_policy": 0},
            ],
            accounts=[
                {"id": 1, "username": "WeakLeader", "faction_id": 1, "is_leader": True, "is_vice_leader": False, "ap": 100},
                {"id": 2, "username": "Regular", "faction_id": 1, "is_leader": False, "is_vice_leader": False, "ap": 100},
            ],
        )
        res_full = sim.try_random_member_transfer(
            c_full, {"seiryokuzu_admin_session": "adm"}, sim.random.Random(1), faction_max_members=3
        )
        self.assertIsNone(res_full)
        self.assertFalse(any("/leave" in path for _, path, _ in calls))

        # 6. 脱退後に移籍先が満員等で拒否され無所属になった場合、部分結果 stranded=True を返す (#2)
        class RaceClient:
            def __init__(self) -> None:
                self.left = False

            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                if path == "/api/admin/debug/accounts":
                    cur_fid = 0 if self.left else 1
                    return {
                        "entity_generation": "gen-22",
                        "accounts": [
                            {"id": 1, "username": "WeakLeader", "faction_id": 1, "is_leader": True, "is_vice_leader": False, "ap": 100},
                            {"id": 2, "username": "Regular", "faction_id": cur_fid, "is_leader": False, "is_vice_leader": False, "ap": 100},
                        ],
                        "factions": [
                            {"id": 1, "name": "弱小国", "color_id": 1, "territory_count": 20, "member_count": 2, "join_policy": 0},
                            {"id": 2, "name": "安定強国", "color_id": 2, "territory_count": 300, "member_count": 2, "join_policy": 0},
                        ],
                    }, {}
                if path == "/api/diplomacy":
                    return {"alliances": [], "protectorates": [], "wars": [], "campaigns": []}, {}
                if path == "/api/admin/debug/impersonate":
                    return {"ok": True}, {"seiryokuzu_session": f"u{payload['user_id']}"}
                if path == "/api/factions/1/leave":
                    self.left = True
                    return {"ok": True}, {}
                if path == "/api/factions/2/join":
                    raise sim.ApiError(409, "full", "満員")
                raise AssertionError(f"unexpected: {method} {path}")

        res_race = sim.try_random_member_transfer(
            RaceClient(), {"seiryokuzu_admin_session": "adm"}, sim.random.Random(1), faction_max_members=3
        )
        self.assertIsNotNone(res_race)
        assert res_race is not None
        self.assertTrue(res_race["stranded"])
        self.assertEqual(res_race["actual_faction_id"], 0)

    # (23) 副リーダー自動任命: 副0人の3人以上勢力でAP最大の一般メンバーを任命する
    def test_23_vice_leader_promotion_assigns_highest_ap_member_when_missing(self) -> None:
        calls: list[tuple[str, str, dict | None]] = []

        class FakeClient:
            def __init__(self, accounts: list[dict]) -> None:
                self._accounts = accounts

            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                calls.append((method, path, payload))
                if path == "/api/admin/debug/accounts":
                    return {
                        "entity_generation": "gen-23",
                        "accounts": self._accounts,
                        "factions": [{"id": 1, "name": "共和連邦"}],
                    }, {}
                if path == "/api/admin/debug/impersonate":
                    return {"ok": True}, {"seiryokuzu_session": f"u{payload['user_id']}"}
                if path.endswith("/permissions"):
                    return {"ok": True}, {}
                raise AssertionError(f"unexpected: {method} {path}")

        # 3人・副0人 → AP最大 (uid=3, AP=400) を副リーダーに任命
        res = sim.try_random_vice_leader_promotion(
            FakeClient(
                [
                    {"id": 1, "username": "Leader", "faction_id": 1, "is_leader": True, "is_vice_leader": False, "ap": 999},
                    {"id": 2, "username": "LowAP", "faction_id": 1, "is_leader": False, "is_vice_leader": False, "ap": 50},
                    {"id": 3, "username": "HighAP", "faction_id": 1, "is_leader": False, "is_vice_leader": False, "ap": 400},
                ]
            ),
            {"seiryokuzu_admin_session": "adm"},
            sim.random.Random(1),
        )
        self.assertIsNotNone(res)
        assert res is not None
        self.assertEqual(res["faction_name"], "共和連邦")
        self.assertEqual(res["username"], "HighAP")
        patch_calls = [(m, p, body) for m, p, body in calls if m == "PATCH"]
        self.assertEqual(patch_calls, [("PATCH", "/api/factions/1/members/3/permissions", {"is_vice_leader": True})])

        # 3人・すでに副1人 → 任命不要 (None)
        calls.clear()
        res_skip = sim.try_random_vice_leader_promotion(
            FakeClient(
                [
                    {"id": 1, "username": "Leader", "faction_id": 1, "is_leader": True, "is_vice_leader": False, "ap": 999},
                    {"id": 2, "username": "Vice", "faction_id": 1, "is_leader": False, "is_vice_leader": True, "ap": 50},
                    {"id": 3, "username": "Regular", "faction_id": 1, "is_leader": False, "is_vice_leader": False, "ap": 400},
                ]
            ),
            {"seiryokuzu_admin_session": "adm"},
            sim.random.Random(1),
        )
        self.assertIsNone(res_skip)
        self.assertFalse(any(m == "PATCH" for m, _, _ in calls))

        # 応答欠落 (RuntimeError) でも再照合で反映済みなら成功として返し、2人目を任命しない (#12)
        patch_targets: list[str] = []

        class LostResponseClient:
            def __init__(self) -> None:
                self.promoted_uid: int | None = None

            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                if path == "/api/admin/debug/accounts":
                    return {
                        "entity_generation": "gen-23",
                        "accounts": [
                            {"id": 1, "username": "Leader1", "faction_id": 1, "is_leader": True, "is_vice_leader": False, "ap": 999},
                            {"id": 2, "username": "Reg1", "faction_id": 1, "is_leader": False, "is_vice_leader": self.promoted_uid == 2, "ap": 300},
                            {"id": 3, "username": "Reg1b", "faction_id": 1, "is_leader": False, "is_vice_leader": False, "ap": 100},
                            {"id": 4, "username": "Leader2", "faction_id": 2, "is_leader": True, "is_vice_leader": False, "ap": 999},
                            {"id": 5, "username": "Reg2", "faction_id": 2, "is_leader": False, "is_vice_leader": self.promoted_uid == 5, "ap": 300},
                            {"id": 6, "username": "Reg2b", "faction_id": 2, "is_leader": False, "is_vice_leader": False, "ap": 100},
                        ],
                        "factions": [{"id": 1, "name": "国A"}, {"id": 2, "name": "国B"}],
                    }, {}
                if path == "/api/admin/debug/impersonate":
                    return {"ok": True}, {"seiryokuzu_session": f"u{payload['user_id']}"}
                if path.endswith("/permissions"):
                    patch_targets.append(path)
                    self.promoted_uid = int(path.split("/")[-2])
                    raise RuntimeError("connection reset")
                raise AssertionError(f"unexpected: {method} {path}")

        res_lost = sim.try_random_vice_leader_promotion(
            LostResponseClient(), {"seiryokuzu_admin_session": "adm"}, sim.random.Random(1)
        )
        self.assertIsNotNone(res_lost)
        self.assertEqual(len(patch_targets), 1)

        # 応答欠落かつ再照合でも確認できない場合も、同じ抽選で2人目へ進まない (#12)
        patch_targets_unconfirmed: list[str] = []

        class UnconfirmedClient:
            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                if path == "/api/admin/debug/accounts":
                    return {
                        "entity_generation": "gen-23",
                        "accounts": [
                            {"id": 1, "username": "Leader1", "faction_id": 1, "is_leader": True, "is_vice_leader": False, "ap": 999},
                            {"id": 2, "username": "Reg1", "faction_id": 1, "is_leader": False, "is_vice_leader": False, "ap": 300},
                            {"id": 3, "username": "Reg1b", "faction_id": 1, "is_leader": False, "is_vice_leader": False, "ap": 100},
                            {"id": 4, "username": "Leader2", "faction_id": 2, "is_leader": True, "is_vice_leader": False, "ap": 999},
                            {"id": 5, "username": "Reg2", "faction_id": 2, "is_leader": False, "is_vice_leader": False, "ap": 300},
                            {"id": 6, "username": "Reg2b", "faction_id": 2, "is_leader": False, "is_vice_leader": False, "ap": 100},
                        ],
                        "factions": [{"id": 1, "name": "国A"}, {"id": 2, "name": "国B"}],
                    }, {}
                if path == "/api/admin/debug/impersonate":
                    return {"ok": True}, {"seiryokuzu_session": f"u{payload['user_id']}"}
                if path.endswith("/permissions"):
                    patch_targets_unconfirmed.append(path)
                    raise RuntimeError("timeout")
                raise AssertionError(f"unexpected: {method} {path}")

        res_unconf = sim.try_random_vice_leader_promotion(
            UnconfirmedClient(), {"seiryokuzu_admin_session": "adm"}, sim.random.Random(1)
        )
        self.assertIsNone(res_unconf)
        self.assertEqual(len(patch_targets_unconfirmed), 1)

    # (24) 空き地ヒントが非空 -> 空/欠損に変わったら過去候補を捨てる (#8)
    def test_24_unclaimed_land_hints_replaced_when_empty_or_missing(self) -> None:
        seen_hints: list[list[list[int]] | None] = []

        class FakeServer:
            def ensure_alive(self) -> None:
                return

        class HintsClient:
            def __init__(self) -> None:
                self.tick = 0

            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                if path == "/api/admin/tick":
                    self.tick += 1
                    return {"tick_number": self.tick, "replayed": False}, {}
                if path == "/api/admin/debug/bot/step":
                    if self.tick == 1:
                        return {"ok": True, "report": {"unclaimed_land_hints": [[10, 20]], "strategy": {}}}, {}
                    if self.tick == 2:
                        return {"ok": True, "report": {"unclaimed_land_hints": [], "strategy": {}}}, {}
                    return {"ok": True, "report": {"strategy": {}}}, {}
                raise AssertionError(f"unexpected: {method} {path}")

        sim.advance_ticks(
            FakeServer(),
            HintsClient(),
            {"seiryokuzu_admin_session": "adm"},
            target_ticks=3,
            season_id=1,
            entity_gen="gen-24",
            cur_tick=0,
            max_ticks=10,
            rng=sim.random.Random(1),
            unaffiliated_prob=1.0,
            diplomacy_interval=1,
            bot_enabled=True,
            bot_interval=1,
            bot_mode="full",
            event_stats={},
            unaffiliated_fn=lambda *a, **kw: (seen_hints.append(kw.get("unclaimed_land_hints")), None)[1],
        )
        self.assertEqual(seen_hints, [[[10, 20]], [], []])


if __name__ == "__main__":
    unittest.main()
