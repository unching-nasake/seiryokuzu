from __future__ import annotations

import http.server
import json
import os
import sqlite3
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
from start_debug_sim_helpers import (
    StartDebugSimTestBase,
    create_managed_sim_db,
    create_minimal_source_db,
    free_loopback_port,
    is_pid_alive,
    read_jsonl,
    sim,
    snapshot_managed_db,
)


class StartDebugSimLifecycleTests(StartDebugSimTestBase):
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
                "--tick-interval", "0",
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
                if path == "/api/admin/debug/sync":
                    raise sim.ApiError(404, "not found")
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
            tick_interval_secs=0.0,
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
                if path == "/api/admin/debug/sync":
                    raise sim.ApiError(404, "not found")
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
                tick_interval_secs=0.0,
                pending_timeout_secs=2.0,
                pending_poll_secs=0.0,
            )

    # (6) 重複交戦ペアで空の戦役・名簿が残らない
    def test_wait_for_server_exit_uses_finite_timeout_and_allows_sigint(self) -> None:
        timeouts: list[float | None] = []

        class FakeProc:
            def wait(self, timeout=None):
                timeouts.append(timeout)
                if len(timeouts) == 1:
                    raise subprocess.TimeoutExpired(cmd="fake", timeout=timeout or 0.0)
                if len(timeouts) == 2:
                    raise KeyboardInterrupt("signal 2")
                return 0

        with self.assertRaises(KeyboardInterrupt):
            sim._runner._wait_for_server_exit(FakeProc(), poll_interval_secs=0.2)

        self.assertEqual(timeouts, [0.2, 0.2])
        self.assertTrue(all(t is not None and t > 0 for t in timeouts))

    def test_tick_interval_default_validation_and_sleep_behavior(self) -> None:
        default_args = sim.parse_args([])
        self.assertEqual(default_args.tick_interval, 2.0)

        custom_args = sim.parse_args(["--tick-interval", "0.5"])
        self.assertEqual(custom_args.tick_interval, 0.5)

        for bad in ("-0.1", "nan", "inf"):
            bad_args = sim.parse_args(["--tick-interval", bad])
            with self.assertRaises(ValueError):
                sim.run_simulation(bad_args)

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

        sleeps: list[float] = []
        with (
            mock.patch.object(sim._runner.time, "monotonic", return_value=10.0),
            mock.patch.object(sim._runner.time, "sleep", side_effect=sleeps.append),
        ):
            final_tick = sim.advance_ticks(
                FakeServer(),
                FakeClient(),
                {"seiryokuzu_admin_session": "tok"},
                target_ticks=3,
                season_id=1,
                entity_gen="gen-1",
                cur_tick=0,
                max_ticks=10,
                tick_interval_secs=2.0,
            )
        self.assertEqual(final_tick, 3)
        # 3 tick のうち待機は tick 1->2 と 2->3 の 2 回のみ
        self.assertEqual(sleeps, [2.0, 2.0])

    def test_serve_mode_sigint_stops_child_gracefully(self) -> None:
        target_db = self.tmp / "serve_sigint" / "debug-sim.db"
        target_db.parent.mkdir()
        create_managed_sim_db(target_db)

        args = sim.parse_args(
            [
                "--source-db", str(self.source_db),
                "--db-path", str(target_db),
                "--server-bin", str(self.fake_server),
                "--bind", f"127.0.0.1:{free_loopback_port()}",
                "--ticks", "1",
                "--no-reset",
                "--no-build",
            ]
        )
        orig_wait = sim._runner._wait_for_server_exit
        calls = 0

        def interrupting_wait(proc, poll_interval_secs: float = 0.2):
            nonlocal calls
            calls += 1
            # 1回だけ有限タイムアウト待機が機能したことを確認し、SIGINT を送出する
            with self.assertRaises(subprocess.TimeoutExpired):
                proc.wait(timeout=0.05)
            raise KeyboardInterrupt("signal 2")

        with mock.patch.dict(os.environ, self._base_env_patch("normal")):
            with mock.patch.object(sim._runner, "run_live_bot_loop", side_effect=lambda server, *a, **kw: interrupting_wait(server.proc)):
                with self.assertRaises(KeyboardInterrupt):
                    sim.run_simulation(args)

        self.assertEqual(calls, 1)
        self.assertIsNotNone(orig_wait)
        pids = self._read_pids()
        self.assertEqual(len(pids), 1)
        self.assertFalse(is_pid_alive(pids[0]), f"Ctrl+C 中断後に子プロセスが残っています: pid={pids[0]}")

    def test_live_bot_loop_runs_on_natural_tick_progression(self) -> None:
        from debug_sim.runner import run_live_bot_loop

        class DummyProc:
            def poll(self):
                return None

        class DummyServer:
            proc = DummyProc()

        bot_steps: list[int] = []
        event_calls: list[int] = []
        ticks_seq = iter([10, 12, 15, 20])

        class DummyClient:
            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                if path == "/api/admin/debug/bot/step":
                    bot_steps.append(int(payload["expected_tick_number"]))
                    return {"report": {"tactical_actions": 2, "diplomacy_ran": True}}, {}
                raise AssertionError(f"unexpected: {method} {path}")

        def fake_board_state(_client, _cookies):
            return 1, "gen-1", next(ticks_seq), 20

        stats: dict[str, int] = {}
        with mock.patch.object(sim._runner, "fetch_admin_board_state", side_effect=fake_board_state):
            rc = run_live_bot_loop(
                DummyServer(),  # type: ignore[arg-type]
                DummyClient(),  # type: ignore[arg-type]
                {"seiryokuzu_admin_session": "adm"},
                season_id=1,
                entity_gen="gen-1",
                cur_tick=9,
                max_ticks=20,
                rng=sim.random.Random(1),
                unaffiliated_prob=1.0,
                diplomacy_interval=5,
                bot_enabled=True,
                bot_interval=5,
                bot_mode="full",
                event_stats=stats,
                poll_interval_secs=0.0,
                max_polls=4,
                unaffiliated_fn=lambda *a, **kw: (event_calls.append(1), None)[1],
            )

        self.assertEqual(rc, 0)
        # 10 と 15 で bot step が実行され、20 (max_ticks 到達) では実行されない
        self.assertEqual(bot_steps, [10, 15])
        self.assertEqual(len(event_calls), 2)
        self.assertEqual(stats["tactical_actions"], 4)

    def _prepare_fake_server_repo(self, name: str) -> tuple[Path, Path, Path, Path]:
        repo = self.tmp / name
        src_file = repo / "server" / "src" / "main.rs"
        src_file.parent.mkdir(parents=True, exist_ok=True)
        src_file.write_text("fn main() {}\n", encoding="utf-8")
        exe_name = "seiryokuzu-server.exe" if os.name == "nt" else "seiryokuzu-server"
        debug_bin = repo / "server" / "target" / "debug" / exe_name
        release_bin = repo / "server" / "target" / "release" / exe_name
        return repo, src_file, debug_bin, release_bin

    def test_resolve_server_binary_rebuilds_when_existing_binary_is_stale(self) -> None:
        repo, src_file, debug_bin, _ = self._prepare_fake_server_repo("stale_bin_repo")
        debug_bin.parent.mkdir(parents=True, exist_ok=True)
        debug_bin.write_bytes(b"old")
        os.utime(debug_bin, (1_700_000_000, 1_700_000_000))
        os.utime(src_file, (1_700_000_100, 1_700_000_100))

        with mock.patch("debug_sim.server_proc.subprocess.run") as run_mock:
            def fake_build(cmd, cwd, check):
                debug_bin.write_bytes(b"new")
                os.utime(debug_bin, (1_700_000_200, 1_700_000_200))
                return subprocess.CompletedProcess(cmd, 0)

            run_mock.side_effect = fake_build
            resolved = sim.resolve_server_binary(None, auto_build=True, repo_root=repo)

        self.assertEqual(resolved, debug_bin)
        run_mock.assert_called_once_with(
            ["cargo", "build", "--locked"],
            cwd=repo / "server",
            check=True,
        )

    def test_resolve_server_binary_skips_rebuild_when_binary_is_fresh(self) -> None:
        repo, src_file, debug_bin, _ = self._prepare_fake_server_repo("fresh_bin_repo")
        debug_bin.parent.mkdir(parents=True, exist_ok=True)
        debug_bin.write_bytes(b"fresh")
        os.utime(src_file, (1_700_000_000, 1_700_000_000))
        os.utime(debug_bin, (1_700_000_100, 1_700_000_100))

        with mock.patch("debug_sim.server_proc.subprocess.run") as run_mock:
            resolved = sim.resolve_server_binary(None, auto_build=True, repo_root=repo)

        self.assertEqual(resolved, debug_bin)
        run_mock.assert_not_called()

    def test_resolve_server_binary_prefers_fresh_release_over_stale_debug(self) -> None:
        repo, src_file, debug_bin, release_bin = self._prepare_fake_server_repo("fresh_release_repo")
        debug_bin.parent.mkdir(parents=True, exist_ok=True)
        release_bin.parent.mkdir(parents=True, exist_ok=True)
        debug_bin.write_bytes(b"old-debug")
        release_bin.write_bytes(b"fresh-release")
        os.utime(debug_bin, (1_700_000_000, 1_700_000_000))
        os.utime(src_file, (1_700_000_100, 1_700_000_100))
        os.utime(release_bin, (1_700_000_200, 1_700_000_200))

        with mock.patch("debug_sim.server_proc.subprocess.run") as run_mock:
            resolved = sim.resolve_server_binary(None, auto_build=True, repo_root=repo)

        self.assertEqual(resolved, release_bin)
        run_mock.assert_not_called()

    def test_resolve_server_binary_no_build_uses_stale_binary_without_building(self) -> None:
        repo, src_file, debug_bin, _ = self._prepare_fake_server_repo("no_build_stale_repo")
        debug_bin.parent.mkdir(parents=True, exist_ok=True)
        debug_bin.write_bytes(b"old")
        os.utime(debug_bin, (1_700_000_000, 1_700_000_000))
        os.utime(src_file, (1_700_000_100, 1_700_000_100))

        with mock.patch("debug_sim.server_proc.subprocess.run") as run_mock:
            resolved = sim.resolve_server_binary(None, auto_build=False, repo_root=repo)

        self.assertEqual(resolved, debug_bin)
        run_mock.assert_not_called()

    def test_fetch_admin_board_state_prefers_lightweight_sync(self) -> None:
        from debug_sim.http_client import fetch_admin_board_state

        called_paths: list[str] = []

        class SyncClient:
            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                called_paths.append(path)
                if path == "/api/admin/debug/sync":
                    return {
                        "season_id": 2,
                        "entity_generation": "gen-sync",
                        "tick_number": 42,
                        "max_ticks": 1000,
                        "phase": "active",
                    }, {}
                raise AssertionError(f"should not call heavy endpoint: {method} {path}")

        res = fetch_admin_board_state(SyncClient(), {"seiryokuzu_admin_session": "adm"})  # type: ignore[arg-type]
        self.assertEqual(res, (2, "gen-sync", 42, 1000))
        self.assertEqual(called_paths, ["/api/admin/debug/sync"])

    def test_live_bot_loop_recovers_from_401_and_backs_off_on_relogin_failure(self) -> None:
        from debug_sim.runner import run_live_bot_loop

        class DummyProc:
            def poll(self):
                return None

        class DummyServer:
            proc = DummyProc()

        bot_steps: list[int] = []
        relogin_calls: list[tuple[str, str]] = []
        state_calls = 0

        def fake_board_state(_client, cookies):
            nonlocal state_calls
            state_calls += 1
            if state_calls == 1:
                raise sim.ApiError(401, "expired")
            return 1, "gen-1", 10, 20

        class DummyClient:
            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                if path == "/api/admin/debug/bot/step":
                    bot_steps.append(int(payload["expected_tick_number"]))
                    return {"report": {"tactical_actions": 1, "diplomacy_ran": False}}, {}
                raise AssertionError(f"unexpected: {method} {path}")

        def fake_relogin(_client, aid, apw):
            relogin_calls.append((aid, apw))
            return {"seiryokuzu_admin_session": "fresh"}

        with mock.patch.object(sim._runner, "fetch_admin_board_state", side_effect=fake_board_state):
            rc = run_live_bot_loop(
                DummyServer(),  # type: ignore[arg-type]
                DummyClient(),  # type: ignore[arg-type]
                {"seiryokuzu_admin_session": "stale"},
                season_id=1,
                entity_gen="gen-1",
                cur_tick=9,
                max_ticks=20,
                bot_enabled=True,
                bot_interval=5,
                bot_mode="full",
                admin_id="admin",
                admin_pass="secret",
                poll_interval_secs=0.0,
                max_polls=1,
                relogin_fn=fake_relogin,
            )
        self.assertEqual(rc, 0)
        self.assertEqual(relogin_calls, [("admin", "secret")])
        self.assertEqual(bot_steps, [10])

        # 再認証失敗時はバックオフ待機し、無限連続 401 を防ぐ
        sleeps: list[float] = []
        with mock.patch.object(
            sim._runner,
            "fetch_admin_board_state",
            side_effect=sim.ApiError(401, "expired"),
        ):
            with mock.patch.object(sim._runner.time, "sleep", side_effect=lambda s: sleeps.append(s)):
                rc2 = run_live_bot_loop(
                    DummyServer(),  # type: ignore[arg-type]
                    DummyClient(),  # type: ignore[arg-type]
                    {"seiryokuzu_admin_session": "stale"},
                    season_id=1,
                    entity_gen="gen-1",
                    cur_tick=9,
                    max_ticks=20,
                    bot_enabled=True,
                    bot_interval=5,
                    bot_mode="full",
                    admin_id="admin",
                    admin_pass="wrong",
                    poll_interval_secs=0.5,
                    max_polls=3,
                    relogin_fn=lambda *_: (_ for _ in ()).throw(sim.ApiError(401, "bad password")),
                )
        self.assertEqual(rc2, 0)
        self.assertEqual(len(sleeps), 3)
        self.assertTrue(sleeps[0] < sleeps[1] < sleeps[2])

    def test_live_bot_loop_continues_when_optional_event_raises(self) -> None:
        from debug_sim.runner import run_live_bot_loop

        class DummyProc:
            def poll(self):
                return None

        class DummyServer:
            proc = DummyProc()

        bot_steps: list[int] = []
        ticks_seq = iter([10, 15])

        class DummyClient:
            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                if path == "/api/admin/debug/bot/step":
                    bot_steps.append(int(payload["expected_tick_number"]))
                    return {"report": {"tactical_actions": 1, "diplomacy_ran": True}}, {}
                raise AssertionError(f"unexpected: {method} {path}")

        def failing_event(*a, **kw):
            raise sim.ApiError(404, "user deleted")

        with mock.patch.object(
            sim._runner,
            "fetch_admin_board_state",
            side_effect=lambda *_: (1, "gen-1", next(ticks_seq), 50),
        ):
            rc = run_live_bot_loop(
                DummyServer(),  # type: ignore[arg-type]
                DummyClient(),  # type: ignore[arg-type]
                {"seiryokuzu_admin_session": "adm"},
                season_id=1,
                entity_gen="gen-1",
                cur_tick=9,
                max_ticks=50,
                rng=sim.random.Random(1),
                unaffiliated_prob=1.0,
                diplomacy_interval=5,
                bot_enabled=True,
                bot_interval=5,
                bot_mode="full",
                poll_interval_secs=0.0,
                max_polls=2,
                unaffiliated_fn=failing_event,
            )
        self.assertEqual(rc, 0)
        self.assertEqual(bot_steps, [10, 15])

    def test_live_bot_loop_aborts_cycle_when_board_generation_changes(self) -> None:
        from debug_sim.runner import run_live_bot_loop

        class DummyProc:
            def poll(self):
                return None

        class DummyServer:
            proc = DummyProc()

        events_seen: list[str | None] = []
        bot_calls: list[tuple[str, int]] = []
        # poll 1: gen-A tick 10 (bot step returns 409) -> same-cycle Python events aborted
        # poll 2: gen-B tick 5 (generation switch detected)
        # poll 3: gen-B tick 10 (bot step succeeds) -> Python event runs with gen-B
        board_seq = iter([
            (1, "gen-A", 10, 50),
            (1, "gen-B", 5, 50),
            (1, "gen-B", 10, 50),
        ])

        class DummyClient:
            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                if path == "/api/admin/debug/bot/step":
                    bot_calls.append((str(payload["entity_generation"]), int(payload["expected_tick_number"])))
                    if payload["entity_generation"] == "gen-A":
                        raise sim.ApiError(409, "entity_generation_mismatch", "entity_generation_mismatch")
                    return {"report": {"tactical_actions": 1, "diplomacy_ran": True}}, {}
                raise AssertionError(f"unexpected: {method} {path}")

        with mock.patch.object(
            sim._runner,
            "fetch_admin_board_state",
            side_effect=lambda *_: next(board_seq),
        ):
            rc = run_live_bot_loop(
                DummyServer(),  # type: ignore[arg-type]
                DummyClient(),  # type: ignore[arg-type]
                {"seiryokuzu_admin_session": "adm"},
                season_id=1,
                entity_gen="gen-A",
                cur_tick=9,
                max_ticks=50,
                rng=sim.random.Random(1),
                unaffiliated_prob=1.0,
                diplomacy_interval=5,
                bot_enabled=True,
                bot_interval=5,
                bot_mode="full",
                poll_interval_secs=0.0,
                max_polls=3,
                unaffiliated_fn=lambda *a, **kw: (events_seen.append(kw.get("expected_entity_gen")), None)[1],
            )
        self.assertEqual(rc, 0)
        self.assertEqual(bot_calls, [("gen-A", 10), ("gen-B", 10)])
        self.assertEqual(events_seen, ["gen-B"])

    def test_carryover_grudges_preserved_until_diplomacy_and_cleared_on_gen_change(self) -> None:
        from debug_sim.runner import run_live_bot_loop

        class DummyProc:
            def poll(self):
                return None

        class DummyServer:
            proc = DummyProc()

        sent_grudges: list[list[list[int]] | None] = []
        board_seq = iter([
            (1, "gen-1", 5, 50),   # 非外交ステップ -> 因縁保持
            (1, "gen-1", 10, 50),  # 外交ステップ成功 -> 因縁消費
            (1, "gen-1", 15, 50),  # 消費済み
        ])
        diplomacy_seq = iter([False, True, False])

        class DummyClient:
            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                if path == "/api/admin/debug/bot/step":
                    sent_grudges.append(payload.get("war_grudges"))
                    return {"report": {"tactical_actions": 0, "diplomacy_ran": next(diplomacy_seq)}}, {}
                raise AssertionError(f"unexpected: {method} {path}")

        with mock.patch.object(
            sim._runner,
            "fetch_admin_board_state",
            side_effect=lambda *_: next(board_seq),
        ):
            rc = run_live_bot_loop(
                DummyServer(),  # type: ignore[arg-type]
                DummyClient(),  # type: ignore[arg-type]
                {"seiryokuzu_admin_session": "adm"},
                season_id=1,
                entity_gen="gen-1",
                cur_tick=4,
                max_ticks=50,
                bot_enabled=True,
                bot_interval=5,
                bot_mode="full",
                initial_state={
                    "season_id": 1,
                    "entity_gen": "gen-1",
                    "pending_war_grudges": [[2, 3]],
                },
                poll_interval_secs=0.0,
                max_polls=3,
            )
        self.assertEqual(rc, 0)
        self.assertEqual(sent_grudges, [[[2, 3]], [[2, 3]], None])

        # 盤面世代が異なれば持ち越さない
        sent_after_switch: list[list[list[int]] | None] = []

        class DummyClient2:
            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                if path == "/api/admin/debug/bot/step":
                    sent_after_switch.append(payload.get("war_grudges"))
                    return {"report": {"tactical_actions": 0, "diplomacy_ran": True}}, {}
                raise AssertionError(f"unexpected: {method} {path}")

        with mock.patch.object(
            sim._runner,
            "fetch_admin_board_state",
            side_effect=lambda *_: (1, "gen-2", 5, 50),
        ):
            run_live_bot_loop(
                DummyServer(),  # type: ignore[arg-type]
                DummyClient2(),  # type: ignore[arg-type]
                {"seiryokuzu_admin_session": "adm"},
                season_id=1,
                entity_gen="gen-2",
                cur_tick=4,
                max_ticks=50,
                bot_enabled=True,
                bot_interval=5,
                bot_mode="full",
                initial_state={
                    "season_id": 1,
                    "entity_gen": "gen-1",
                    "pending_war_grudges": [[2, 3]],
                },
                poll_interval_secs=0.0,
                max_polls=1,
            )
        self.assertEqual(sent_after_switch, [None])

    def test_build_server_env_strips_inherited_seiryokuzu_vars_and_pins_rust_log(self) -> None:
        with mock.patch.dict(
            os.environ,
            {
                "RUST_LOG": "error",
                "SEIRYOKUZU_VAPID_PRIVATE_KEY": "secret-should-not-leak",
                "SEIRYOKUZU_INVITE_CODE": "invite-123",
                "SEIRYOKUZU_MAP_SEED": "999",
            },
            clear=False,
        ):
            env = sim.build_server_env(
                db_path=self.tmp / "sim.db",
                bind_addr="127.0.0.1:3999",
                admin_id="admin",
                admin_pass="pass",
                static_dir=None,
                backup_dir=self.tmp / "backups",
            )
        self.assertEqual(env["RUST_LOG"], "info,sqlx=warn")
        self.assertEqual(env["SEIRYOKUZU_DISABLE_PUSH"], "1")
        self.assertNotIn("SEIRYOKUZU_VAPID_PRIVATE_KEY", env)
        self.assertNotIn("SEIRYOKUZU_INVITE_CODE", env)
        self.assertNotIn("SEIRYOKUZU_MAP_SEED", env)

    def test_fresh_startup_failure_cleans_up_newly_created_marker_and_rejects_symlink(self) -> None:
        target_db = self.tmp / "fresh_fail_cleanup" / "debug-sim.db"
        args = sim.parse_args(
            [
                "--source-db", str(self.source_db),
                "--db-path", str(target_db),
                "--server-bin", str(self.fake_server),
                "--bind", f"127.0.0.1:{free_loopback_port()}",
                "--ticks", "1",
                "--no-build",
                "--no-serve",
                "--startup-timeout", "0.5",
                "--stop-timeout", "2.0",
            ]
        )
        with mock.patch.dict(os.environ, self._base_env_patch("hang_no_ready")):
            with self.assertRaises(sim.SafetyError):
                sim.run_simulation(args)

        self.assertFalse(
            sim.marker_path_for(target_db).exists(),
            "新規起動失敗後に管理マーカーが残留してはならない",
        )
        self.assertFalse(
            target_db.exists(),
            "新規起動失敗後に部分作成 DB が残留してはならない",
        )

        # シンボリックリンク対象は validate_db_target で拒否されること
        symlink_db = self.tmp / "symlink_target" / "link.db"
        orig_is_symlink = Path.is_symlink
        with mock.patch.object(
            Path,
            "is_symlink",
            autospec=True,
            side_effect=lambda p: p == symlink_db or orig_is_symlink(p),
        ):
            with self.assertRaises(sim.SafetyError):
                sim.validate_db_target(
                    self.source_db, symlink_db, reset=False, no_reset=False
                )

    def test_cli_rejects_symlink_db_path_before_resolve(self) -> None:
        real_dir = self.tmp / "real_target"
        real_dir.mkdir(parents=True, exist_ok=True)
        existing_target = real_dir / "existing.db"
        existing_target.write_bytes(b"original-bytes")
        dangling_target = real_dir / "dangling.db"
        link_existing = self.tmp / "link_existing.db"
        link_dangling = self.tmp / "link_dangling.db"

        # OS にリンク作成権限がない場合でも実 CLI 経路（parse_args -> run_simulation）をモックで検証する
        orig_is_symlink = Path.is_symlink
        orig_islink = os.path.islink
        with (
            mock.patch.object(
                Path,
                "is_symlink",
                autospec=True,
                side_effect=lambda p: p == link_dangling or orig_is_symlink(p),
            ),
            mock.patch(
                "scripts.debug_sim.safety.os.path.islink",
                side_effect=lambda p: Path(p) == link_dangling or orig_islink(p),
            ),
        ):
            args = sim.parse_args(
                [
                    "--source-db", str(self.source_db),
                    "--db-path", str(link_dangling),
                    "--server-bin", str(self.fake_server),
                    "--bind", f"127.0.0.1:{free_loopback_port()}",
                    "--no-build",
                    "--no-serve",
                ]
            )
            with self.assertRaises(sim.SafetyError):
                sim.run_simulation(args)
        self.assertFalse(dangling_target.exists())
        self.assertFalse(sim.marker_path_for(dangling_target).exists())
        self.assertFalse(sim.marker_path_for(link_dangling).exists())

        # 実シンボリックリンクが作成できる環境では既存先・未作成先の両方を実ファイルで検証する
        try:
            os.symlink(existing_target, link_existing)
            os.symlink(dangling_target, link_dangling)
        except OSError as exc:
            self.skipTest(f"OS がシンボリックリンク作成を許可していないため実リンク検証をスキップ: {exc}")

        for link_path, target_path in (
            (link_existing, existing_target),
            (link_dangling, dangling_target),
        ):
            args = sim.parse_args(
                [
                    "--source-db", str(self.source_db),
                    "--db-path", str(link_path),
                    "--server-bin", str(self.fake_server),
                    "--bind", f"127.0.0.1:{free_loopback_port()}",
                    "--no-build",
                    "--no-serve",
                ]
            )
            with self.assertRaises(sim.SafetyError):
                sim.run_simulation(args)
            self.assertFalse(sim.marker_path_for(target_path).exists())
            self.assertFalse(Path(f"{target_path}-wal").exists())
            self.assertFalse(Path(f"{target_path}-shm").exists())
        self.assertEqual(existing_target.read_bytes(), b"original-bytes")
        self.assertFalse(dangling_target.exists())

    def test_startup_failure_cleanup_preserves_marker_until_stop_and_delete_succeed(self) -> None:
        # 1) 疑似子が部分 DB/WAL を作成して起動失敗し、削除失敗注入中はマーカー・DB を保持する
        target_dir = self.tmp / "delete_fail_cleanup"
        target_db = target_dir / "debug-sim.db"
        pre_existing_backup = target_dir / "debug-sim-backups"
        pre_existing_backup.mkdir(parents=True, exist_ok=True)
        args = sim.parse_args(
            [
                "--source-db", str(self.source_db),
                "--db-path", str(target_db),
                "--server-bin", str(self.fake_server),
                "--bind", f"127.0.0.1:{free_loopback_port()}",
                "--ticks", "1",
                "--no-build",
                "--no-serve",
                "--startup-timeout", "0.5",
                "--stop-timeout", "2.0",
            ]
        )
        env = self._base_env_patch("hang_no_ready")
        env["FAKE_WRITE_PARTIAL_DB"] = "1"
        with (
            mock.patch.dict(os.environ, env),
            mock.patch(
                "debug_sim.runner.remove_db_files_safely",
                side_effect=OSError("locked"),
            ),
        ):
            with self.assertRaises(sim.SafetyError):
                sim.run_simulation(args)
        self.assertTrue(sim.marker_path_for(target_db).exists(), "削除失敗時は管理マーカーを保持するべき")
        self.assertTrue(target_db.exists(), "削除失敗時は部分 DB を保持するべき")
        self.assertTrue(Path(f"{target_db}-wal").exists(), "削除失敗時は部分 WAL を保持するべき")
        self.assertTrue(pre_existing_backup.exists(), "既設の空バックアップディレクトリは削除しないべき")

        # 2) ロック解除後は保持された管理マーカーの下で --reset 再試行が可能であること
        retry_args = sim.parse_args(
            [
                "--source-db", str(self.source_db),
                "--db-path", str(target_db),
                "--server-bin", str(self.fake_server),
                "--bind", f"127.0.0.1:{free_loopback_port()}",
                "--ticks", "1",
                "--reset",
                "--no-build",
                "--no-serve",
                "--startup-timeout", "0.5",
                "--stop-timeout", "2.0",
            ]
        )
        with mock.patch.dict(os.environ, self._base_env_patch("hang_no_ready")):
            with self.assertRaises(sim.SafetyError):
                sim.run_simulation(retry_args)
        self.assertTrue(sim.marker_path_for(target_db).exists(), "既存の管理マーカーは起動失敗でも保持するべき")

        # 3) 新規対象への --reset 失敗は今回作成したマーカーと空のバックアップディレクトリを掃除する
        fresh_reset_db = self.tmp / "fresh_reset_fail" / "debug-sim.db"
        fresh_reset_backup = fresh_reset_db.parent / "debug-sim-backups"
        fresh_reset_args = sim.parse_args(
            [
                "--source-db", str(self.source_db),
                "--db-path", str(fresh_reset_db),
                "--server-bin", str(self.fake_server),
                "--bind", f"127.0.0.1:{free_loopback_port()}",
                "--ticks", "1",
                "--reset",
                "--no-build",
                "--no-serve",
                "--startup-timeout", "0.5",
                "--stop-timeout", "2.0",
            ]
        )
        with mock.patch.dict(os.environ, self._base_env_patch("hang_no_ready")):
            with self.assertRaises(sim.SafetyError):
                sim.run_simulation(fresh_reset_args)
        self.assertFalse(sim.marker_path_for(fresh_reset_db).exists(), "新規 --reset 失敗後は今回作成のマーカーを掃除するべき")
        self.assertFalse(fresh_reset_backup.exists(), "新規作成した空のバックアップディレクトリは掃除するべき")

        # 4) 子プロセス停止未確認時は DB・マーカー・バックアップディレクトリを保持する
        unconfirmed_db = self.tmp / "stop_unconfirmed" / "debug-sim.db"
        unconfirmed_args = sim.parse_args(
            [
                "--source-db", str(self.source_db),
                "--db-path", str(unconfirmed_db),
                "--server-bin", str(self.fake_server),
                "--bind", f"127.0.0.1:{free_loopback_port()}",
                "--ticks", "1",
                "--no-build",
                "--no-serve",
                "--startup-timeout", "0.5",
                "--stop-timeout", "2.0",
            ]
        )
        orig_stop = sim.ManagedServer.stop_gracefully

        def stop_then_report_failed(srv: sim.ManagedServer):
            orig_stop(srv)
            raise RuntimeError("stop unconfirmed")

        with (
            mock.patch.dict(os.environ, env),
            mock.patch.object(sim.ManagedServer, "stop_gracefully", autospec=True, side_effect=stop_then_report_failed),
        ):
            with self.assertRaises((sim.SafetyError, RuntimeError)):
                sim.run_simulation(unconfirmed_args)
        self.assertTrue(sim.marker_path_for(unconfirmed_db).exists(), "停止未確認時は管理マーカーを保持するべき")
        self.assertTrue(unconfirmed_db.exists(), "停止未確認時は DB を保持するべき")

    def test_default_source_db_is_relative_to_repo_root(self) -> None:
        self.assertEqual(
            sim.DEFAULT_SOURCE_DB,
            sim.REPO_ROOT / "server" / "data" / "seiryokuzu.db",
        )


if __name__ == "__main__":
    unittest.main()
