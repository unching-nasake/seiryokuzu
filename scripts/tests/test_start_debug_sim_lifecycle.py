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


if __name__ == "__main__":
    unittest.main()
