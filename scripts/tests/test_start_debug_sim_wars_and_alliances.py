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


class StartDebugSimWarsAndAlliancesTests(StartDebugSimTestBase):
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
        self.assertEqual(default_args.min_wars, 0)
        self.assertEqual(default_args.max_wars, 0)

        args = sim.parse_args(
            [
                "--ticks", "10",
                "--min-factions", "3",
                "--max-factions", "8",
                "--min-alliances", "1",
                "--max-alliances", "2",
                "--min-wars", "2",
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
        self.assertEqual(args.min_wars, 2)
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
            ["--min-wars", "-1"],
            ["--max-wars", "-1"],
            ["--min-wars", "4", "--max-wars", "3"],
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
        self.assertEqual(sim.pick_random_war_pairs(rng, fids, [], min_wars=0, max_wars=0), [])
        for _ in range(20):
            pairs = sim.pick_random_war_pairs(rng, fids, [], max_wars=2)
            self.assertGreaterEqual(len(pairs), 1)
            self.assertLessEqual(len(pairs), 2)
        for _ in range(20):
            pairs = sim.pick_random_war_pairs(rng, fids, [], min_wars=3, max_wars=5)
            self.assertGreaterEqual(len(pairs), 3)
            self.assertLessEqual(len(pairs), 5)
        for _ in range(20):
            pairs = sim.pick_random_war_pairs(rng, fids, [], min_wars=6, max_wars=None)
            self.assertEqual(len(pairs), 6)
        with self.assertRaises(ValueError):
            sim.pick_random_war_pairs(rng, fids, [], min_wars=-1)
        with self.assertRaises(ValueError):
            sim.pick_random_war_pairs(rng, fids, [], min_wars=4, max_wars=3)
        with self.assertRaises(ValueError):
            sim.pick_random_war_pairs(rng, [1, 2], [], min_wars=2)
        with self.assertRaises(ValueError):
            sim.pick_random_war_pairs(rng, [1], [], min_wars=1)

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
                    assert payload == {"user_id": 2, "entity_generation": "gen-9", "for_bot": True}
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
                tick_interval_secs=0.0,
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
                    assert payload == {"user_id": 20, "entity_generation": "gen-1", "for_bot": True}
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
                tick_interval_secs=0.0,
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
            tick_interval_secs=0.0,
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
            tick_interval_secs=0.0,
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
            tick_interval_secs=0.0,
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


if __name__ == "__main__":
    unittest.main()
