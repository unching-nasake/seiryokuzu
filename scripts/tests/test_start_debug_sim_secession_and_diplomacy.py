from __future__ import annotations

import json
import os
import sqlite3
import sys
import tempfile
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


class StartDebugSimSecessionAndDiplomacyTests(StartDebugSimTestBase):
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
            tick_interval_secs=0.0,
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
            tick_interval_secs=0.0,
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

    # (24) オンライン中（人間ログイン中）のアカウントとリーダー勢力は操作対象から除外する
    def test_24_online_accounts_and_leaders_are_excluded(self) -> None:
        from debug_sim.events import _strict_faction_leader_map

        accounts = [
            {"id": 1, "username": "HumanLeader", "faction_id": 1, "is_leader": True, "is_vice_leader": False, "is_online": True, "ap": 100},
            {"id": 2, "username": "BotVice", "faction_id": 1, "is_leader": False, "is_vice_leader": True, "is_online": False, "ap": 100},
            {"id": 3, "username": "BotLeader", "faction_id": 2, "is_leader": True, "is_vice_leader": False, "is_online": False, "ap": 100},
        ]
        # リーダーがオンライン中の勢力1は副リーダーへフォールバックせず除外する
        leaders = sim._faction_leader_map(accounts)
        self.assertNotIn(1, leaders)
        self.assertEqual(leaders[2]["id"], 3)
        strict = _strict_faction_leader_map(accounts)
        self.assertNotIn(1, strict)
        self.assertEqual(strict[2]["id"], 3)

        # 無所属ユーザーが全員オンライン中なら建国・参加しない
        calls: list[tuple[str, str]] = []

        class OnlineOnlyClient:
            def __init__(self, accs: list[dict], facs: list[dict]) -> None:
                self.accs = accs
                self.facs = facs

            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                calls.append((method, path))
                if path == "/api/admin/debug/accounts":
                    return {"entity_generation": "gen-24", "accounts": self.accs, "factions": self.facs}, {}
                if path == "/api/diplomacy":
                    return {"alliances": [], "protectorates": [], "wars": [], "campaigns": []}, {}
                raise AssertionError(f"unexpected call for online user: {method} {path}")

        res_u = sim.try_random_unaffiliated_action(
            OnlineOnlyClient(
                [{"id": 10, "username": "Human", "faction_id": 0, "is_online": True, "ap": 100}],
                [{"id": 1, "name": "開放国", "color_id": 1, "territory_count": 50, "member_count": 1, "join_policy": 0}],
            ),
            {"seiryokuzu_admin_session": "adm"},
            sim.random.Random(1),
            unclaimed_land_hints=[[10, 20]],
        )
        self.assertIsNone(res_u)

        # 移籍候補がオンライン中なら移籍しない
        res_tr = sim.try_random_member_transfer(
            OnlineOnlyClient(
                [
                    {"id": 1, "username": "Leader", "faction_id": 1, "is_leader": True, "is_vice_leader": False, "is_online": False, "ap": 100},
                    {"id": 2, "username": "HumanMem", "faction_id": 1, "is_leader": False, "is_vice_leader": False, "is_online": True, "ap": 100},
                ],
                [
                    {"id": 1, "name": "弱小国", "color_id": 1, "territory_count": 20, "member_count": 2, "join_policy": 0},
                    {"id": 2, "name": "安定強国", "color_id": 2, "territory_count": 300, "member_count": 2, "join_policy": 0},
                ],
            ),
            {"seiryokuzu_admin_session": "adm"},
            sim.random.Random(1),
            faction_max_members=5,
        )
        self.assertIsNone(res_tr)

        # リーダーがオンライン中の勢力は副リーダー任命しない
        res_vp = sim.try_random_vice_leader_promotion(
            OnlineOnlyClient(
                [
                    {"id": 1, "username": "HumanLeader", "faction_id": 1, "is_leader": True, "is_vice_leader": False, "is_online": True, "ap": 100},
                    {"id": 2, "username": "MemA", "faction_id": 1, "is_leader": False, "is_vice_leader": False, "is_online": False, "ap": 50},
                    {"id": 3, "username": "MemB", "faction_id": 1, "is_leader": False, "is_vice_leader": False, "is_online": False, "ap": 80},
                ],
                [{"id": 1, "name": "人間国"}],
            ),
            {"seiryokuzu_admin_session": "adm"},
            sim.random.Random(1),
        )
        self.assertIsNone(res_vp)

    # (25) --diplomacy-interval 0 は正式な無効値 0 として送信し、正の間隔はステップ換算する
    def test_25_configure_bot_diplomacy_interval_zero_and_positive(self) -> None:
        sent_payloads: list[dict] = []

        class ConfigClient:
            def request(self, method, path, payload=None, cookies=None, headers=None, **kwargs):
                if method == "POST" and path == "/api/admin/debug/bot/config":
                    sent_payloads.append(dict(payload or {}))
                    return {"ok": True}, {}
                raise AssertionError(f"unexpected: {method} {path}")

        args_zero = sim.argparse.Namespace(
            bot_mode="full",
            bot_preset="balanced",
            bot_interval=5,
            diplomacy_interval=0,
            bot_budget_ms=30,
            max_alliances=None,
        )
        self.assertTrue(
            sim.configure_server_bot(
                ConfigClient(), {"seiryokuzu_admin_session": "adm"}, args_zero, used_seed=1
            )
        )
        self.assertEqual(sent_payloads[-1]["diplomacy_interval_steps"], 0)

        args_pos = sim.argparse.Namespace(
            bot_mode="full",
            bot_preset="balanced",
            bot_interval=5,
            diplomacy_interval=250,
            bot_budget_ms=30,
            max_alliances=None,
        )
        self.assertTrue(
            sim.configure_server_bot(
                ConfigClient(), {"seiryokuzu_admin_session": "adm"}, args_pos, used_seed=1
            )
        )
        self.assertEqual(sent_payloads[-1]["diplomacy_interval_steps"], 50)


if __name__ == "__main__":
    unittest.main()
