#!/usr/bin/env python3
"""
現在の DB からマップ・ルール設定を読み取り（読み取り専用）、
デバッグモード・0 tick 開始の再利用可能なシミュレーション環境を起動するスクリプト。

主な挙動:
  1. 元の DB (--source-db) は `?mode=ro` で読み取り専用参照し、一切変更しない。
  2. 新規/専用の DB (--db-path) を 0 tick から開始し、デバッグモードでサーバーを起動する。
  3. 管理者パスワードは既定で `admin` (--admin-pass で変更可能)。
  4. サーバー正規の `POST /api/admin/debug/seed_factions` で初期中核付きの勢力 (既定 10) を作成する。
  5. ユーザー 30 人・勢力 10 をそれらしい人名・国名にリネーム/追加し、
     ルール上限 (faction_max_members) を超えない範囲でランダムに配分する。
  6. ランダムに同盟を結成し、ルール上限 (alliance_max_members) を超えない範囲で配分する。
  7. ランダムな非同盟勢力ペア同士で戦争を起こす (server/src/db/wars.rs の declare と同一 SQL)。
  8. デフォルトで 1000 tick 進める (--ticks で指定可能、max_ticks を超えないようクランプ)。
  9. 完了後はそのままサーバーを維持する (--no-serve でセットアップ後に停止)。
"""

from __future__ import annotations

import argparse
import http.cookies
import json
import os
import random
import signal
import sqlite3
import subprocess
import sys
import time
import urllib.error
import urllib.request
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

# リポジトリルート（scripts/ の親ディレクトリ）
REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_SOURCE_DB = Path(r"D:\Projects\seiryokuzu\server\data\seiryokuzu.db")
DEFAULT_TARGET_DB = REPO_ROOT / "server" / "data" / "debug-sim.db"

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


class ApiError(RuntimeError):
    def __init__(self, status: int, message: str, code: str | None = None, body: Any = None):
        super().__init__(f"HTTP {status}: {message}" + (f" (code={code})" if code else ""))
        self.status = status
        self.message = message
        self.code = code
        self.body = body


class HttpClient:
    """標準ライブラリのみの軽量 JSON HTTP クライアント。"""

    def __init__(self, base_url: str, timeout: float = 30.0):
        self.base_url = base_url.rstrip("/")
        self.timeout = timeout

    def request(
        self,
        method: str,
        path: str,
        payload: dict[str, Any] | None = None,
        cookies: dict[str, str] | None = None,
        headers: dict[str, str] | None = None,
        max_retries: int = 6,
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
                with urllib.request.urlopen(req, timeout=self.timeout) as resp:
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
                if attempt < max_retries:
                    time.sleep(0.25 * (attempt + 1))
                    continue
                raise RuntimeError(f"接続エラー ({method} {path}): {e}") from e
        raise RuntimeError(f"リトライ上限超過 ({method} {path})")


def load_source_db_config(source_db: Path) -> dict[str, Any]:
    """元の DB を読み取り専用 (?mode=ro) で開き、マップ・ルール設定を取得する。"""
    if not source_db.exists():
        raise FileNotFoundError(f"設定読み取り元 DB が見つかりません: {source_db}")

    ro_uri = f"file:{source_db.resolve().as_posix()}?mode=ro"
    conn = sqlite3.connect(ro_uri, uri=True)
    conn.row_factory = sqlite3.Row
    try:
        cur = conn.cursor()
        cur.execute(
            "SELECT key, value FROM game_settings WHERE key IN ('ap_config', 'cost_config', 'game_rules')"
        )
        settings = {row["key"]: json.loads(row["value"]) for row in cur.fetchall()}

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
        return {
            "map_params": map_params,
            "ap_config": settings.get("ap_config"),
            "cost_config": settings.get("cost_config"),
            "game_rules": settings.get("game_rules"),
        }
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


def remove_db_files(db_path: Path) -> None:
    for suffix in ("", "-wal", "-shm"):
        p = Path(f"{db_path}{suffix}")
        if p.exists():
            p.unlink()


def wait_for_health(base_url: str, proc: subprocess.Popen[bytes], timeout_secs: float = 30.0) -> None:
    deadline = time.monotonic() + timeout_secs
    url = f"{base_url}/healthz"
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"サーバーが起動前に終了しました (exit={proc.returncode})")
        try:
            with urllib.request.urlopen(url, timeout=2.0) as resp:
                if resp.status == 200:
                    return
        except Exception:
            time.sleep(0.25)
    raise TimeoutError(f"サーバーのヘルスチェックがタイムアウトしました: {url}")


def start_server(
    server_bin: Path,
    db_path: Path,
    bind_addr: str,
    admin_id: str,
    admin_pass: str,
    static_dir: Path | None,
    backup_dir: Path,
) -> subprocess.Popen[bytes]:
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
    proc = subprocess.Popen(
        [str(server_bin)],
        cwd=REPO_ROOT / "server",
        env=env,
    )
    wait_for_health(f"http://{bind_addr}", proc)
    return proc


def stop_server(proc: subprocess.Popen[bytes], timeout_secs: float = 15.0) -> None:
    if proc.poll() is not None:
        return
    try:
        proc.terminate()
        proc.wait(timeout=timeout_secs)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=5.0)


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
) -> list[list[int]]:
    """同盟構成数がルール上限を超えないようにランダムな勢力グループを作る。"""
    if len(faction_ids) < 2:
        return []
    effective_max = len(faction_ids) if max_members == 0 else min(max_members, len(faction_ids))
    if effective_max < 2:
        return []

    shuffled = list(faction_ids)
    rng.shuffle(shuffled)
    groups: list[list[int]] = []
    idx = 0
    # 最低 1〜3 同盟程度をランダム形成し、一部は非同盟（無所属）で残す
    target_alliance_count = rng.randint(1, max(1, len(faction_ids) // 3))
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
) -> list[tuple[int, int]]:
    """同盟内同士を避けつつランダムな戦争ペアを選出する。"""
    if len(faction_ids) < 2:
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
    war_count = rng.randint(1, min(len(candidates), max(2, len(faction_ids) // 2)))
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
) -> dict[str, Any]:
    """
    サーバー停止中に SQLite を更新する:
      - seed_factions で作成した勢力・初期ユーザーを国名/人名にリネーム
      - 残りユーザーを同じ Argon2id ハッシュで追加し、faction_max_members 以内でランダム配分
      - alliance_max_members 以内でランダムに同盟を結成
      - 非同盟ペア同士でランダムに開戦 (server/src/db/wars.rs の declare() と同一 SQL)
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

        # 既存勢力を国名へリネーム
        faction_id_to_name: dict[int, str] = {}
        for row, new_name in zip(factions, faction_names):
            fid = int(row["id"])
            faction_id_to_name[fid] = new_name
            conn.execute("UPDATE factions SET name=? WHERE id=?", (new_name, fid))
            conn.execute(
                "UPDATE faction_history SET name=? WHERE season_id=? AND faction_id=?",
                (new_name, season_id, fid),
            )

        # 既存リーダーユーザーを人名へリネーム（重複回避のため一時名経由）
        for idx, row in enumerate(users):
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

        # 残りユーザーを追加し、ルール上限を超えないようにランダムに各勢力へ配分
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

        # ランダム同盟結成（構成数は alliance_max_members 以内）
        alliance_groups = choose_alliance_groups(rng, faction_ids, alliance_max_members)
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

        # 非同盟ペア同士でランダム開戦（db/wars.rs::declare と同一 SQL）
        war_pairs = pick_random_war_pairs(rng, faction_ids, alliance_groups)
        created_wars: list[tuple[str, str]] = []
        for attacker, defender in war_pairs:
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
                created_wars.append((att_name, def_name))

        conn.commit()
        return {
            "total_users": len(all_usernames),
            "faction_count": len(factions),
            "member_counts": sorted(member_counts.values(), reverse=True),
            "unassigned_count": unassigned_count,
            "alliances": created_alliances,
            "wars": created_wars,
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


def parse_args() -> argparse.Namespace:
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
        default=DEFAULT_TARGET_DB,
        help="起動時に使用するシミュレーション用 DB パス（元 DB と同じパスは不可）",
    )
    parser.add_argument(
        "--bind",
        default="127.0.0.1:3001",
        help="サーバー待受アドレス（既定: 127.0.0.1:3001）",
    )
    parser.add_argument("--admin-id", default="admin", help="管理者 ID（既定: admin）")
    parser.add_argument("--admin-pass", default="admin", help="管理者パスワード（既定: admin）")
    parser.add_argument("--users", type=int, default=30, help="作成するユーザー数（既定: 30）")
    parser.add_argument("--factions", type=int, default=10, help="作成する勢力数（既定: 10）")
    parser.add_argument("--ticks", type=int, default=1000, help="進める tick 数（既定: 1000、max_ticks 上限でクランプ）")
    parser.add_argument("--seed", type=int, default=None, help="ランダム構成用のシード値（任意）")
    parser.add_argument("--no-auto-paint", action="store_true", help="生成ユーザーの自動塗りを無効化する")
    parser.add_argument("--no-reset", action="store_true", help="既存 --db-path を削除せずに使用する")
    parser.add_argument("--no-serve", action="store_true", help="セットアップ＋tick 進行完了後にサーバーを停止して終了する")
    parser.add_argument("--no-build", action="store_true", help="サーバーバイナリ不在時の自動 cargo build を無効化する")
    parser.add_argument("--server-bin", type=Path, default=None, help="使用するサーバー実行ファイルのパス")
    parser.add_argument("--static-dir", type=Path, default=None, help="静的ファイル配信ディレクトリ（未指定時は client/dist があれば使用）")
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    rng = random.Random(args.seed)

    source_db = args.source_db.resolve()
    target_db = args.db_path.resolve()
    if source_db == target_db:
        print("エラー: --db-path に --source-db と同じパスは指定できません（元 DB 保護のため）。", file=sys.stderr)
        return 2
    if args.users < 1 or args.factions < 1:
        print("エラー: --users と --factions は 1 以上を指定してください。", file=sys.stderr)
        return 2
    if args.factions > args.users:
        print("エラー: --factions は --users 以下にしてください。", file=sys.stderr)
        return 2
    if args.ticks < 0:
        print("エラー: --ticks は 0 以上を指定してください。", file=sys.stderr)
        return 2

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
        print(f"  [注意] --ticks {target_ticks} は max_ticks ({max_ticks_rule}) を超えるため {max_ticks_rule} にクランプします。")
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

    server_bin = resolve_server_binary(args.server_bin, auto_build=not args.no_build)
    static_dir = args.static_dir
    if static_dir is None:
        candidate_dist = REPO_ROOT / "client" / "dist"
        if candidate_dist.is_dir():
            static_dir = candidate_dist
    backup_dir = target_db.parent / "debug-sim-backups"
    target_db.parent.mkdir(parents=True, exist_ok=True)
    backup_dir.mkdir(parents=True, exist_ok=True)

    if not args.no_reset:
        remove_db_files(target_db)

    base_url = f"http://{args.bind}"
    client = HttpClient(base_url)

    print(f"[2/6] デバッグモードでサーバーを起動します: {base_url} (db={target_db})")
    proc = start_server(
        server_bin=server_bin,
        db_path=target_db,
        bind_addr=args.bind,
        admin_id=args.admin_id,
        admin_pass=args.admin_pass,
        static_dir=static_dir,
        backup_dir=backup_dir,
    )

    def handle_signal(signum: int, _frame: Any) -> None:
        print(f"\n[終了] シグナル ({signum}) を受信したためサーバーを停止します...")
        stop_server(proc)
        sys.exit(0)

    signal.signal(signal.SIGINT, handle_signal)
    if hasattr(signal, "SIGTERM"):
        signal.signal(signal.SIGTERM, handle_signal)

    try:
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

        print(f"[4/6] 初期中核付き {args.factions} 勢力を生成し、{args.users} 人・同盟・戦争を構築します...")
        seed_res, _ = client.request(
            "POST",
            "/api/admin/debug/seed_factions",
            payload={
                "entity_generation": entity_gen,
                "faction_count": args.factions,
                "members_per_faction": 1,
                "initial_ap": initial_ap,
                "place_initial_core": True,
            },
            cookies=admin_cookies,
        )
        generated_user_pass = seed_res.get("generated_password", "(管理画面の代理ログインを利用してください)")

        stop_server(proc)
        summary = populate_world_in_db(
            db_path=target_db,
            season_id=season_id,
            total_users=args.users,
            faction_max_members=faction_max_members,
            alliance_max_members=alliance_max_members,
            initial_ap=initial_ap,
            enable_auto_paint=not args.no_auto_paint,
            rng=rng,
        )
        print(
            f"  勢力構成: {summary['faction_count']} 勢力 "
            f"(構成人数={summary['member_counts']}, 無所属={summary['unassigned_count']})"
        )
        print(f"  同盟結成: {len(summary['alliances'])} 同盟")
        for a in summary["alliances"]:
            print(f"    - {a['name']} ({len(a['members'])} 勢力): {', '.join(a['members'])}")
        print(f"  戦争開戦: {len(summary['wars'])} 件")
        for att_name, def_name in summary["wars"]:
            print(f"    - {att_name} vs {def_name}")

        print("[5/6] サーバーを再起動して 0 tick 状態を読み込みます...")
        proc = start_server(
            server_bin=server_bin,
            db_path=target_db,
            bind_addr=args.bind,
            admin_id=args.admin_id,
            admin_pass=args.admin_pass,
            static_dir=static_dir,
            backup_dir=backup_dir,
        )
        admin_cookies = admin_login(client, args.admin_id, args.admin_pass)
        season_id, entity_gen, cur_tick, max_ticks = fetch_admin_board_state(client, admin_cookies)
        print(f"  再起動確認: season_id={season_id}, tick={cur_tick}/{max_ticks}")

        if target_ticks > 0:
            print(f"[6/6] {target_ticks} tick 進めます (上限 max_ticks={max_ticks})...")
            started_at = time.monotonic()
            advanced = 0
            while advanced < target_ticks and cur_tick < max_ticks:
                loop_start = time.monotonic()
                try:
                    tick_res, _ = client.request(
                        "POST",
                        "/api/admin/tick",
                        payload={
                            "expected_season_id": season_id,
                            "entity_generation": entity_gen,
                            "expected_tick_number": cur_tick,
                            "expected_max_ticks": max_ticks,
                        },
                        cookies=admin_cookies,
                    )
                    cur_tick = int(tick_res["tick_number"])
                    advanced += 1
                    if advanced % 100 == 0 or advanced == target_ticks or cur_tick >= max_ticks:
                        elapsed = time.monotonic() - started_at
                        print(
                            f"  tick 進捗: {advanced}/{target_ticks} "
                            f"(現在 tick={cur_tick}/{max_ticks}, 経過 {elapsed:.1f}s)"
                        )
                except ApiError as e:
                    if e.code in ("entity_generation_mismatch", "tick_changed"):
                        season_id, entity_gen, cur_tick, max_ticks = fetch_admin_board_state(client, admin_cookies)
                        continue
                    raise
                elapsed_step = time.monotonic() - loop_start
                sleep_time = 0.105 - elapsed_step
                if sleep_time > 0:
                    time.sleep(sleep_time)
        else:
            print("[6/6] --ticks 0 のため tick 進行をスキップします。")

        print("\n=== シミュレーション準備完了 ===")
        print(f"URL:        {base_url}")
        print(f"DB:         {target_db}")
        print(f"管理者ID:   {args.admin_id}")
        print(f"管理者PW:   {args.admin_pass}")
        print(f"一般共通PW: {generated_user_pass}")
        print(f"現在 tick:  {cur_tick}/{max_ticks}")
        print(
            f"ユーザー数: {summary['total_users']} 人 / 勢力数: {summary['faction_count']} / "
            f"同盟数: {len(summary['alliances'])} / 戦争数: {len(summary['wars'])}"
        )

        if args.no_serve:
            stop_server(proc)
            print("--no-serve が指定されたためサーバーを停止して終了しました。")
            return 0

        print("サーバーを実行中です。終了するには Ctrl+C を押してください。")
        return proc.wait()
    except Exception:
        stop_server(proc)
        raise


if __name__ == "__main__":
    raise SystemExit(main())
