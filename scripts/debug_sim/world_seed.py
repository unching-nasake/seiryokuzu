"""
初期ワールド構築（勢力名・ユーザー名・同盟・初期戦争・侵略側ランダム参戦の直接 SQL シード）。
"""

from __future__ import annotations

import random
import sqlite3
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

FACTION_BASE_NAMES: list[str] = [
    "プユユ",
    "ナサケ",
    "コンガン",
    "タカハシ",
    "ポポ",
    "モンモ",
    "オクムラ",
    "ユメメ",
    "ナザボン",
    "ウユウユ",
    "ユアレタ",
    "プー",
    "ウメ",
    "ペユユ",
    "ノープール",
    "チクチク",
    "フワフワ",
    "チッティティ",
    "プール",
    "ガーデン",
    "チューリップ",
    "オイモ",
    "ガゾウ",
    "ベユユ",
    "ニワッチ",
    "ニワンチュ",
    "クソスレ",
    "ノルディア",
    "フロレンティア",
    "カルミア",
    "テンプエスト",
    "エメラルド",
    "アヴァロン",
    "シルヴァニア",
    "ヘリオス",
    "オメガ",
    "アルカディア",
    "ルミナリア",
    "ゼフィロス",
    "クロノス",
    "ソラリス",
    "アストリア",
    "ヴァルハラ",
    "エリシオン",
    "セレスティア",
    "アクエリアス",
    "マグノリア",
    "ティタニア",
    "オルフェウス",
    "オーロラ",
    "ノヴァリス",
    "グラディウス",
    "アイオーン",
    "アルビオン",
    "ヴァレリア",
    "エテリア",
    "カレドニア",
    "ギガース",
    "クレセント",
    "サイレン",
    "シオン",
    "ステラ",
    "ゾディアック",
    "ダスク",
    "テルミドール",
    "ネメシス",
    "ハーモニア",
    "フェニックス",
    "ホライズン",
    "ミスリル",
    "ユーフォリア",
    "リベリオン",
    "レガリア",
    "アトランティス",
    "イグニス",
    "ヴィクトリア",
    "エデン",
    "カオス",
    "グラヴィティ",
    "ケルベロス",
    "サイファー",
    "シャングリラ",
    "セラフィム",
    "タルタロス",
    "テンペラ",
    "ニルヴァーナ",
    "バビロン",
    "フォルトゥナ",
    "マイティ",
    "ユートピア",
    "リバイアサン",
    "ルナリア",
    "レギオン",
    "アーク",
    "インフィニティ",
    "ヴァルキリー",
    "エクリプス",
    "ガイア",
    "グランド",
    "コルセア",
    "サンクチュアリ",
    "シルフィード",
    "ソブリン",
    "ティアマト",
    "トリニティ",
    "ノクターン",
    "ヴァーミリオン",
    "フェアリー",
    "プレアデス",
    "メテオ",
    "ユニコーン",
    "ラグナロク",
    "ルキフェル",
    "レイヴン",
    "アズール",
    "イージス",
    "ヴェスペリア",
    "エルドラド",
    "カルマ",
    "クインテット",
    "ゲヘナ",
    "サファイア",
    "シリウス",
    "スカーレット",
    "ゼニス",
    "ディアボロス",
    "ドラグーン",
    "ネルガル",
    "パンドラ",
    "フレイム",
    "ペガサス",
    "ミラージュ",
    "ユグドラシル",
    "ラミア",
    "ルージュ",
    "レクイエム",
    "アポロン",
    "イリス",
    "ヴォルテックス",
    "エーテル",
    "ガーネット",
    "クオリア",
    "コバルト",
    "ザンザス",
    "シンフォニア",
    "スピリット",
    "セイント",
    "ティアラ",
    "ドミニオン",
    "ネビュラ",
    "ヴァルゴ",
    "フレア",
    "プロメテウス",
    "ミスト",
    "ユーリシーズ",
    "ラピスラズリ",
    "ルーセント",
    "レヴァンテ",
    "アカシャ",
    "イデア",
    "ウィンディ",
    "エステラ",
    "ガリレオ",
    "クリムゾン",
    "コロッサス",
    "サンダー",
    "シューティング",
    "スターダスト",
    "ゼロス",
    "ディヴァイン",
    "トライデント",
    "ノワール",
    "パラス",
    "ブリリアント",
    "ポラリス",
    "モルガン",
    "ユーロパ",
    "ライフ",
    "ルーン",
    "レディアント",
    "アステリズム",
    "イルミナ",
    "ヴァイオレット",
    "エレメンタ",
    "カメリア",
    "グリフォン",
    "コンパス",
    "サターン",
    "ジュピター",
    "ストーム",
    "セレナーデ",
    "ターコイズ",
    "ナヴァール",
    "ヒュペリオン",
    "ペリドット",
    "マーズ",
    "メサイア",
    "ユーレカ",
    "ラファエル",
    "ヴェネティア",
]

FACTION_GOVERNMENT_TYPES: list[str] = [
    "国",
    "王国",
    "帝国",
    "共和国",
    "民主共和国",
    "人民共和国",
    "公国",
    "大公国",
    "皇国",
    "連邦",
    "自由国",
    "独立国",
    "合衆国",
    "首長国",
    "主権国",
    "汗国",
    "専制侯国",
]

ALLIANCE_NAMES: list[str] = [
    "防衛同盟",
    "協調機構",
    "連合国",
    "条約国",
    "鉄壁防衛条約",
    "主権同盟",
    "独立連合",
    "自由協定",
    "独立防衛共同体",
    "秩序維持機構",
    "安全保障条約",
    "相互防衛条約",
    "集団安全保障機構",
    "庭園同盟",
    "通商振興機構",
    "協商連合",
    "友好協力条約",
    "国家連合",
    "不戦盟約",
    "聖域防衛同盟",
    "統一機構",
    "恒久平和機構",
    "たけのこ派",
    "きのこ派",
]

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
    "Hana_Goto",
    "Yuma_Hasegawa",
    "Rin_Murakami",
    "Sho_Kondo",
    "Himari_Sakamoto",
    "Hayato_Endo",
    "Sana_Aoki",
    "Ryo_Fujii",
    "Ichika_Nishimura",
    "Koki_Fukuda",
    "Kokoa_Ota",
    "Toma_Miura",
    "Miyu_Fujiwara",
    "Ritsu_Okamoto",
    "Ayaka_Matsuda",
    "Soma_Nakagawa",
    "Honoka_Nakano",
    "Aoto_Harada",
    "Yuzuki_Ono",
    "Kazuki_Tamura",
    "Momo_Takeuchi",
    "Ryusei_Kaneko",
    "Rio_Wada",
    "Kou_Nakayama",
    "Fuka_Ishida",
    "Taiga_Ueda",
    "Natsuki_Morita",
    "Haruma_Kojima",
    "Miku_Shibata",
    "Yu_Sakai",
    "Saki_Kudo",
    "Kosei_Yokoyama",
    "Mao_Miyazaki",
    "Rento_Miyamoto",
    "Aina_Uchida",
    "Kento_Takagi",
    "Hiyori_Ando",
    "Reo_Taniguchi",
    "Sumire_Ohno",
    "Keita_Maruyama",
    "Noa_Imai",
    "Yuuto_Takada",
    "Kaho_Kono",
    "Tsubasa_Takeda",
    "Rika_Ueno",
    "Arata_Sugiyama",
    "Mina_Chiba",
    "Shin_Masuda",
    "Yua_Sugawara",
    "Kota_Hirano",
    "Momoka_Kubo",
    "Eita_Kojima",
    "Haruka_Matsui",
    "Shun_Iwasaki",
    "Kotone_Sakurai",
    "Yamato_Noguchi",
    "Kanna_Matsuo",
    "Rikuo_Kikuchi",
    "Shiori_Nomura",
    "Daichi_Kinoshita",
    "Aya_Sano",
    "Koji_Onishi",
    "Mizuki_Sugimoto",
    "Takuma_Arai",
    "Yume_Kuroda",
    "Hibiki_Otsuka",
    "Niko_Higuchi",
    "Fumiya_Koizumi",
    "Chihiro_Mochizuki",
    "Rei_Kawakami",
    "Oliver_Bennett",
    "Charlotte_Hayes",
    "Ethan_Brooks",
    "Amelia_Ward",
    "Liam_Foster",
    "Evelyn_Price",
    "Henry_Sanders",
    "Harper_Ross",
    "Alexander_Cole",
    "Aria_Hughes",
    "Sebastian_Wood",
    "Chloe_Butler",
    "Jack_Barnes",
    "Grace_Henderson",
    "Daniel_Perry",
    "Zoe_Powell",
    "Owen_Long",
    "Lily_Patterson",
    "Samuel_Griffin",
    "Hannah_Flores",
    "Gabriel_Washington",
    "Natalie_Simmons",
    "Matthew_Jordan",
    "Audrey_Reynolds",
    "Luke_Fisher",
    "Claire_Ellis",
    "Isaac_Harrison",
    "Stella_Gibson",
    "Nathan_McDonald",
    "Bella_Cruz",
    "Caleb_Marshall",
    "Lucy_Ortiz",
    "Ryan_Gomez",
    "Savannah_Murray",
    "Adrian_Freeman",
    "Maya_Wells",
    "Eli_Webb",
    "Eva_Simpson",
    "Aaron_Stevens",
    "Ruby_Tucker",
    "Lukas_Wagner",
    "Hanna_Bauer",
    "Maximilian_Hoffmann",
    "Lena_Schafer",
    "Paul_Koch",
    "Emma_Richter",
    "Jonas_Klein",
    "Marie_Wolf",
    "Tim_Schroder",
    "Laura_Neumann",
    "Hugo_Bernard",
    "Camille_Petit",
    "Louis_Robert",
    "Lea_Richard",
    "Arthur_Durand",
    "Manon_Leroy",
    "Jules_Simon",
    "Ines_Michel",
    "Lorenzo_Russo",
    "Giulia_Ferrari",
    "Alessandro_Esposito",
    "Aurora_Bianchi",
    "Mattia_Romano",
    "Ginevra_Colombo",
    "Marco_Ricci",
    "Beatrice_Marino",
    "Diego_Garcia",
    "Lucia_Martinez",
    "Carlos_Lopez",
    "Elena_Gonzalez",
    "Javier_Perez",
    "Carmen_Sanchez",
    "Miguel_Torres",
    "Alba_Ramirez",
    "Nikolai_Volkov",
    "Anastasia_Sokolova",
    "Dmitri_Popov",
    "Katya_Lebedeva",
    "Soren_Nielsen",
    "Astrid_Jensen"
]


def build_names(
    rng: random.Random, count: int, pool: list[str], fallback_prefix: str
) -> list[str]:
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


def build_faction_names(
    rng: random.Random,
    count: int,
    base_names: list[str] = FACTION_BASE_NAMES,
    gov_types: list[str] = FACTION_GOVERNMENT_TYPES,
    fallback_prefix: str = "新興国",
) -> list[str]:
    """固有名詞と政体名をそれぞれランダムに組み合わせて重複しない勢力名を生成する。"""
    result: list[str] = []
    used: set[str] = set()

    shuffled_bases = list(base_names)
    rng.shuffle(shuffled_bases)
    for base in shuffled_bases:
        if len(result) >= count:
            return result
        candidate = f"{base}{rng.choice(gov_types)}"
        if candidate not in used:
            used.add(candidate)
            result.append(candidate)

    if len(result) < count:
        combos = [
            f"{base}{gov}"
            for base in base_names
            for gov in gov_types
            if f"{base}{gov}" not in used
        ]
        rng.shuffle(combos)
        for candidate in combos:
            if len(result) >= count:
                return result
            used.add(candidate)
            result.append(candidate)

    seq = 1
    while len(result) < count:
        candidate = f"{fallback_prefix}{seq}"
        seq += 1
        if candidate not in used:
            used.add(candidate)
            result.append(candidate)
    return result


def pick_unused_faction_name(
    rng: random.Random,
    used_names: set[str],
    base_names: list[str] = FACTION_BASE_NAMES,
    gov_types: list[str] = FACTION_GOVERNMENT_TYPES,
    fallback_prefix: str = "新興国",
) -> str:
    """既存名と重複しない「固有名詞+政体名」をランダムに返す。"""
    used_bases = {
        base for name in used_names for base in base_names if name.startswith(base)
    }
    unused_bases = [base for base in base_names if base not in used_bases]
    if unused_bases:
        base = rng.choice(unused_bases)
        gov = rng.choice(gov_types)
        candidate = f"{base}{gov}"
        if candidate not in used_names:
            return candidate

    combos = [
        f"{base}{gov}"
        for base in base_names
        for gov in gov_types
        if f"{base}{gov}" not in used_names
    ]
    if combos:
        return rng.choice(combos)

    seq = 1
    while True:
        candidate = f"{fallback_prefix}{seq}"
        if candidate not in used_names:
            return candidate
        seq += 1


def pick_unused_color_id(rng: random.Random, used_colors: set[int]) -> int | None:
    candidates = [cid for cid in range(256) if cid not in used_colors]
    if not candidates:
        return None
    return rng.choice(candidates)


def choose_alliance_groups(
    rng: random.Random,
    faction_ids: list[int],
    max_members: int,
    max_alliances: int | None = None,
    min_alliances: int = 1,
) -> list[list[int]]:
    """同盟構成数と同盟数が上下限の範囲内に収まるようにランダムな勢力グループを作る。"""
    if min_alliances < 0:
        raise ValueError(f"min_alliances は 0 以上を指定してください: {min_alliances}")
    if max_alliances is not None and max_alliances < 0:
        raise ValueError(f"max_alliances は 0 以上を指定してください: {max_alliances}")
    if max_alliances is not None and min_alliances > max_alliances:
        raise ValueError(
            f"min_alliances ({min_alliances}) は max_alliances ({max_alliances}) 以下にしてください"
        )

    effective_max = (
        len(faction_ids) if max_members == 0 else min(max_members, len(faction_ids))
    )
    max_possible = (len(faction_ids) // 2) if (len(faction_ids) >= 2 and effective_max >= 2) else 0

    if min_alliances > max_possible:
        raise ValueError(
            f"勢力数 {len(faction_ids)}・同盟加盟上限 {max_members or '無制限'} では "
            f"最低 {min_alliances} 同盟を結成できません（実現可能な上限: {max_possible}）"
        )
    if max_possible == 0 or (max_alliances is not None and max_alliances == 0):
        return []

    if max_alliances is None:
        alliance_upper = min(max_possible, max(1, len(faction_ids) // 3, min_alliances))
    else:
        alliance_upper = min(max_alliances, max_possible)
    if alliance_upper < 1:
        return []

    target_alliance_count = rng.randint(min_alliances, alliance_upper)
    if target_alliance_count <= 0:
        return []

    shuffled = list(faction_ids)
    rng.shuffle(shuffled)
    groups: list[list[int]] = []
    idx = 0
    while len(groups) < target_alliance_count:
        remain = len(shuffled) - idx
        remaining_alliances = target_alliance_count - len(groups) - 1
        size_upper = min(effective_max, remain - remaining_alliances * 2)
        size = rng.randint(2, size_upper)
        groups.append(shuffled[idx : idx + size])
        idx += size
    return groups


def pick_random_war_pairs(
    rng: random.Random,
    faction_ids: list[int],
    alliance_groups: list[list[int]],
    max_wars: int | None = None,
    min_wars: int | None = None,
) -> list[tuple[int, int]]:
    """同盟内同士を避けつつランダムな戦争ペアを選出する。"""
    if min_wars is not None and min_wars < 0:
        raise ValueError(f"min_wars は 0 以上を指定してください: {min_wars}")
    if max_wars is not None and max_wars < 0:
        raise ValueError(f"max_wars は 0 以上を指定してください: {max_wars}")
    if min_wars is not None and max_wars is not None and min_wars > max_wars:
        raise ValueError(
            f"min_wars ({min_wars}) は max_wars ({max_wars}) 以下にしてください"
        )
    if len(faction_ids) < 2:
        if min_wars is not None and min_wars > 0:
            raise ValueError(
                f"最低 {min_wars} 件の初期開戦を選出できません（勢力数: {len(faction_ids)}）"
            )
        return []
    if max_wars == 0:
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

    if min_wars is not None and min_wars > len(candidates):
        raise ValueError(
            f"最低 {min_wars} 件の初期開戦を選出できません（実現可能な上限: {len(candidates)}）"
        )
    if not candidates:
        return []
    rng.shuffle(candidates)
    lower = 1 if min_wars is None else min_wars
    if max_wars is None:
        upper = min(len(candidates), max(2, len(faction_ids) // 2, lower))
    else:
        upper = min(len(candidates), max_wars)
    if upper < 1:
        return []
    war_count = rng.randint(lower, upper)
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
    min_wars: int | None = None,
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
        faction_names = build_faction_names(rng, len(factions))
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
            conn.execute(
                "UPDATE users SET username=? WHERE id=?",
                (f"__tmp_ren_{row['id']}", int(row["id"])),
            )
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
            else pick_random_war_pairs(
                rng, faction_ids, alliance_groups, max_wars=max_wars, min_wars=min_wars
            )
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
                conn.execute(
                    "UPDATE war_members SET joined=1 WHERE war_id=? AND fid=?",
                    (war_id, attacker),
                )
                record_campaign_opening_history(conn, war_id, now)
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
                        conn.execute(
                            "UPDATE war_members SET joined=1 WHERE war_id=? AND fid=?",
                            (war_id, ally_fid),
                        )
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


def record_campaign_opening_history(conn: sqlite3.Connection, war_id: int, now: str) -> bool:
    """実交戦が成立した戦争の初期履歴を campaign_history に記録する（既存履歴は上書きしない）。"""
    has_table = conn.execute(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name='campaign_history'"
    ).fetchone()
    if not has_table:
        return False
    exists = conn.execute(
        "SELECT 1 FROM campaign_history WHERE war_id=?", (war_id,)
    ).fetchone()
    if exists:
        return False
    row = conn.execute(
        """
        WITH active AS (
            SELECT faction_a AS fid FROM diplomacy_wars WHERE war_id=?1
            UNION SELECT faction_b AS fid FROM diplomacy_wars WHERE war_id=?1
        )
        SELECT c.season_id, c.origin, c.target,
               sum(r.attacking), sum(NOT r.attacking),
               max(CASE WHEN r.attacking THEN r.alliance_id END),
               max(CASE WHEN NOT r.attacking THEN r.alliance_id END)
        FROM campaigns c
        JOIN war_roster r ON r.war_id=c.id
        JOIN active USING(fid)
        WHERE c.id=?1 AND c.origin IS NOT NULL AND c.target IS NOT NULL
        GROUP BY c.id
        """,
        (war_id,),
    ).fetchone()
    if row is None:
        return False
    season_id, origin, target, attackers, defenders, attack_alliance, defense_alliance = row
    attack_key = -attack_alliance if attackers > 1 and attack_alliance is not None else origin
    defense_key = -defense_alliance if defenders > 1 and defense_alliance is not None else target
    active = attackers + defenders
    round_num = conn.execute(
        """
        SELECT coalesce(max(round), 0) + 1 FROM campaign_history
        WHERE season_id=? AND min(attack_key, defense_key)=? AND max(attack_key, defense_key)=?
        """,
        (season_id, min(attack_key, defense_key), max(attack_key, defense_key)),
    ).fetchone()[0]
    world_num = 0
    if active >= 6:
        world_num = conn.execute(
            """
            SELECT CASE WHEN 2 * ?2 >= (SELECT count(*) FROM factions WHERE season_id=?1 AND NOT is_extinct)
                   THEN coalesce(max(world), 0) + 1 ELSE 0 END
            FROM campaign_history WHERE season_id=?1
            """,
            (season_id, active),
        ).fetchone()[0]
    conn.execute(
        """
        INSERT INTO campaign_history(season_id, war_id, at, entrant, attack_key, defense_key, round, peak, world)
        VALUES (?, ?, ?, NULL, ?, ?, ?, ?, ?)
        """,
        (season_id, war_id, now, attack_key, defense_key, round_num, active, world_num),
    )
    return True
