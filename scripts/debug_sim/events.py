"""
tick 進行中に正規 HTTP API 経由で実行するランダム外交イベント（分離独立・途中参戦・停戦・新規同盟）。
"""

from __future__ import annotations

import random
from typing import Any

from .http_client import ApiError, HttpClient, impersonate_user
from .world_seed import (
    ALLIANCE_NAMES,
    pick_unused_color_id,
    pick_unused_faction_name,
    pick_unused_name,
)


def _faction_leader_map(accounts: list[dict[str, Any]]) -> dict[int, dict[str, Any]]:
    """各勢力の代表者（リーダー優先、次点で副リーダー）を返す。"""
    leaders: dict[int, dict[str, Any]] = {}
    for acc in accounts:
        fid = int(acc.get("faction_id", 0))
        if fid <= 0:
            continue
        is_leader = bool(acc.get("is_leader", False))
        is_vice = bool(acc.get("is_vice_leader", False))
        if is_leader:
            leaders[fid] = acc
        elif is_vice and fid not in leaders:
            leaders[fid] = acc
    return leaders


def _score_secession_candidate(
    acc: dict[str, Any],
    faction_stats: dict[int, dict[str, Any]],
    war_counts: dict[int, int],
    avg_territory: float,
    avg_members: float,
) -> float:
    """勢力の肥大化・多正面戦疲弊・メンバー個人の影響力から分離独立の動機スコアを算出する。"""
    fid = int(acc.get("faction_id", 0))
    finfo = faction_stats.get(fid) or {}
    terr = int(finfo.get("territory_count", 0))
    members = int(finfo.get("member_count", 0))
    wars = war_counts.get(fid, 0)

    score = 0.0
    # 大国の肥大化による内部分裂圧力
    if avg_territory > 0.0:
        if terr >= avg_territory * 1.4:
            score += 2.5
        elif terr >= avg_territory * 1.1:
            score += 1.0
    if members >= max(3, int(avg_members * 1.2)):
        score += 1.5

    # 多正面戦・交戦による疲弊からの反乱
    if wars >= 2:
        score += 3.0
    elif wars == 1:
        score += 1.2

    # 小規模かつ平時の安定勢力からは起きにくくする
    if (
        members > 0
        and members <= 2
        and wars == 0
        and avg_territory > 0.0
        and terr < avg_territory * 0.7
    ):
        score -= 2.0

    # 副リーダーや AP に余裕のある実力者ほど蜂起しやすい
    if bool(acc.get("is_vice_leader", False)):
        score += 1.0
    ap = max(0, int(acc.get("ap", 0)))
    score += min(ap / 100.0, 2.0)
    return score


def try_random_secession(
    client: HttpClient,
    admin_cookies: dict[str, str],
    rng: random.Random,
    *,
    max_candidates: int = 5,
    verbose: bool = False,
) -> dict[str, Any] | None:
    """
    管理デバッグ API の代理ログインを使って勢力の肥大化・多正面戦疲弊・
    個人の持ち出し見込み領土を踏まえた非リーダー候補から分離独立を実行する。
    """
    try:
        snapshot, _ = client.request("GET", "/api/admin/debug/accounts", cookies=admin_cookies)
    except (ApiError, RuntimeError) as e:
        if verbose:
            print(f"  [分離独立デバッグ] アカウント一覧取得失敗: {e}")
        return None

    diplomacy: dict[str, Any] = {}
    try:
        diplomacy, _ = client.request("GET", "/api/diplomacy")
    except (ApiError, RuntimeError):
        diplomacy = {}

    entity_gen = snapshot.get("entity_generation")
    accounts = snapshot.get("accounts") or []
    factions = snapshot.get("factions") or []
    used_names = {str(f.get("name", "")) for f in factions if f.get("name")}
    used_colors = {
        int(f["color_id"]) for f in factions if isinstance(f.get("color_id"), int)
    }

    faction_stats: dict[int, dict[str, Any]] = {}
    terr_values: list[int] = []
    member_values: list[int] = []
    for f in factions:
        fid = int(f.get("id", 0))
        if fid <= 0:
            continue
        faction_stats[fid] = f
        terr_values.append(int(f.get("territory_count", 0)))
        member_values.append(int(f.get("member_count", 0)))
    avg_territory = (sum(terr_values) / len(terr_values)) if terr_values else 0.0
    avg_members = (sum(member_values) / len(member_values)) if member_values else 0.0

    campaign_effective_in: dict[int, Any] = {}
    for camp in diplomacy.get("campaigns") or []:
        cid = camp.get("id")
        if cid is None:
            continue
        campaign_effective_in[int(cid)] = camp.get("effective_in")

    war_counts: dict[int, int] = {}
    for w in diplomacy.get("wars") or []:
        # 個別停戦 (wars[].effective_in) と一括停戦 (campaigns[].effective_in) を同じ基準で扱う
        effective_in = w.get("effective_in")
        war_id = w.get("war_id")
        if effective_in is None and war_id is not None:
            effective_in = campaign_effective_in.get(int(war_id))
        if effective_in is not None:
            continue
        fa = int(w.get("faction_a", 0))
        fb = int(w.get("faction_b", 0))
        if fa > 0:
            war_counts[fa] = war_counts.get(fa, 0) + 1
        if fb > 0:
            war_counts[fb] = war_counts.get(fb, 0) + 1

    candidates = [
        acc
        for acc in accounts
        if int(acc.get("faction_id", 0)) > 0
        and not bool(acc.get("is_leader", False))
        and int(acc.get("ap", 1)) > 0
    ]
    if not candidates:
        if verbose:
            print("  [分離独立デバッグ] 候補なし (非リーダーかつ AP>0 の所属ユーザー不在)")
        return None

    color_id = pick_unused_color_id(rng, used_colors)
    if color_id is None:
        if verbose:
            print("  [分離独立デバッグ] 未使用 color_id がありません")
        return None

    scored_candidates: list[tuple[float, float, dict[str, Any]]] = []
    for acc in candidates:
        base_score = _score_secession_candidate(
            acc, faction_stats, war_counts, avg_territory, avg_members
        )
        scored_candidates.append((base_score + rng.random() * 0.8, base_score, acc))
    scored_candidates.sort(key=lambda item: item[0], reverse=True)

    blocked_reasons: dict[str, int] = {}
    errors = 0
    attempted = 0
    known_ap_cost: int | None = None
    max_preview_attempts = max(max_candidates * 4, 20)
    eligible: list[tuple[float, dict[str, Any], dict[str, str], dict[str, Any]]] = []
    for _sort_key, base_score, acc in scored_candidates:
        if len(eligible) >= max_candidates or attempted >= max_preview_attempts:
            break
        uid = int(acc["id"])
        fid = int(acc["faction_id"])
        acc_ap = acc.get("ap")
        if known_ap_cost is not None and acc_ap is not None and int(acc_ap) < known_ap_cost:
            blocked_reasons["AP不足(事前スキップ)"] = blocked_reasons.get("AP不足(事前スキップ)", 0) + 1
            continue
        attempted += 1
        try:
            user_cookies = impersonate_user(client, admin_cookies, entity_gen, uid)
            if user_cookies is None:
                errors += 1
                continue

            preview, _ = client.request(
                "GET",
                f"/api/factions/{fid}/secede/preview",
                cookies=user_cookies,
                retry_network_errors=False,
            )
            if preview and preview.get("secession_ap_cost") is not None:
                known_ap_cost = int(preview["secession_ap_cost"])
            if not preview or not preview.get("can_secede"):
                reason = str((preview or {}).get("block_reason") or "条件未達")
                blocked_reasons[reason] = blocked_reasons.get(reason, 0) + 1
                continue

            est_cells = int(
                preview.get("estimated_max_secede_cells")
                or preview.get("estimated_min_secede_cells")
                or 0
            )
            total_score = base_score + min(est_cells / 50.0, 4.0)
            eligible.append((total_score, acc, user_cookies, preview))
        except (ApiError, RuntimeError) as e:
            errors += 1
            reason = f"{type(e).__name__}: {e}"
            blocked_reasons[reason] = blocked_reasons.get(reason, 0) + 1
            continue

    eligible.sort(key=lambda item: item[0], reverse=True)
    for _total_score, acc, user_cookies, preview in eligible:
        uid = int(acc["id"])
        fid = int(acc["faction_id"])
        try:
            new_name = pick_unused_faction_name(rng, used_names)
            client.request(
                "POST",
                f"/api/factions/{fid}/secede",
                payload={
                    "name": new_name,
                    "color_id": color_id,
                    "expected_ap_cost": preview.get("secession_ap_cost"),
                    "confirmation_token": preview.get("confirmation_token"),
                },
                cookies=user_cookies,
                retry_network_errors=False,
            )
            return {
                "username": str(acc.get("username", uid)),
                "old_faction_name": str(acc.get("faction_name", fid)),
                "new_faction_name": new_name,
                "color_id": color_id,
            }
        except (ApiError, RuntimeError) as e:
            errors += 1
            reason = f"{type(e).__name__}: {e}"
            blocked_reasons[reason] = blocked_reasons.get(reason, 0) + 1
            continue

    if verbose:
        summary_parts = [f"{k}x{v}" for k, v in blocked_reasons.items()]
        detail = ", ".join(summary_parts) if summary_parts else "理由不明"
        print(f"  [分離独立デバッグ] 試行={attempted}, 失敗/エラー={errors}, 内訳={detail}")
    return None


def try_random_ally_join(
    client: HttpClient,
    admin_cookies: dict[str, str],
    rng: random.Random,
    *,
    verbose: bool = False,
) -> dict[str, Any] | None:
    """未参戦の侵略側同盟国を 1 つランダムに途中参戦させる。"""
    try:
        diplomacy, _ = client.request("GET", "/api/diplomacy")
        snapshot, _ = client.request("GET", "/api/admin/debug/accounts", cookies=admin_cookies)
    except (ApiError, RuntimeError) as e:
        if verbose:
            print(f"  [途中参戦デバッグ] 情報取得失敗: {e}")
        return None

    entity_gen = snapshot.get("entity_generation")
    leaders = _faction_leader_map(snapshot.get("accounts") or [])
    invitees: list[tuple[int, int, str]] = []
    for camp in diplomacy.get("campaigns") or []:
        war_id = int(camp.get("id", 0))
        if war_id <= 0:
            continue
        for member in camp.get("members") or []:
            fid = int(member.get("id", 0))
            if (
                bool(member.get("attacking"))
                and not bool(member.get("joined"))
                and bool(member.get("alive"))
                and member.get("leader") is not None
                and fid in leaders
            ):
                invitees.append(
                    (war_id, fid, str(member.get("current_name") or member.get("name") or fid))
                )

    if not invitees:
        return None

    rng.shuffle(invitees)
    for war_id, fid, fname in invitees[:5]:
        try:
            user_cookies = impersonate_user(
                client, admin_cookies, entity_gen, int(leaders[fid]["id"])
            )
            if user_cookies is None:
                continue
            client.request(
                "POST",
                f"/api/diplomacy/wars/{war_id}",
                payload={"action": "join"},
                cookies=user_cookies,
                retry_network_errors=False,
            )
            return {"war_id": war_id, "faction_name": fname}
        except (ApiError, RuntimeError) as e:
            if verbose:
                print(f"  [途中参戦デバッグ] war={war_id} fid={fid} 失敗: {e}")
            continue
    return None


def try_random_ceasefire(
    client: HttpClient,
    admin_cookies: dict[str, str],
    rng: random.Random,
    *,
    verbose: bool = False,
) -> dict[str, Any] | None:
    """交戦中のペアを 1 つ選び、停戦提案・受諾を実行する。"""
    try:
        diplomacy, _ = client.request("GET", "/api/diplomacy")
        snapshot, _ = client.request("GET", "/api/admin/debug/accounts", cookies=admin_cookies)
    except (ApiError, RuntimeError) as e:
        if verbose:
            print(f"  [停戦デバッグ] 情報取得失敗: {e}")
        return None

    entity_gen = snapshot.get("entity_generation")
    leaders = _faction_leader_map(snapshot.get("accounts") or [])
    faction_names = {
        int(f["id"]): str(f.get("name", f["id"])) for f in snapshot.get("factions") or []
    }
    wars = [
        w
        for w in diplomacy.get("wars") or []
        if w.get("effective_in") is None
        and int(w.get("faction_a", 0)) in leaders
        and int(w.get("faction_b", 0)) in leaders
    ]
    if not wars:
        return None

    rng.shuffle(wars)
    for war in wars[:3]:
        fa = int(war["faction_a"])
        fb = int(war["faction_b"])
        try:
            cookies_a = impersonate_user(
                client, admin_cookies, entity_gen, int(leaders[fa]["id"])
            )
            if cookies_a is None:
                continue
            client.request(
                "POST",
                "/api/diplomacy/ceasefire/propose",
                payload={"target_faction_id": fb},
                cookies=cookies_a,
                retry_network_errors=False,
            )
            after_prop, _ = client.request("GET", "/api/diplomacy")
            proposal_id = None
            for prop in after_prop.get("ceasefire_proposals") or []:
                if (
                    int(prop.get("from_faction_id", 0)) == fa
                    and int(prop.get("to_faction_id", 0)) == fb
                ):
                    proposal_id = int(prop["id"])
                    break
            if proposal_id is None:
                continue
            cookies_b = impersonate_user(
                client, admin_cookies, entity_gen, int(leaders[fb]["id"])
            )
            if cookies_b is None:
                continue
            client.request(
                "POST",
                f"/api/diplomacy/ceasefire/{proposal_id}/respond",
                payload={"accept": True},
                cookies=cookies_b,
                retry_network_errors=False,
            )
            return {
                "faction_a": faction_names.get(fa, str(fa)),
                "faction_b": faction_names.get(fb, str(fb)),
            }
        except (ApiError, RuntimeError) as e:
            if verbose:
                print(f"  [停戦デバッグ] ({fa}, {fb}) 失敗: {e}")
            continue
    return None


def try_random_alliance(
    client: HttpClient,
    admin_cookies: dict[str, str],
    rng: random.Random,
    *,
    max_alliances: int | None = None,
    verbose: bool = False,
) -> dict[str, Any] | None:
    """未加盟勢力 2 つから新規同盟を結成し、招待・受諾を実行する。"""
    try:
        diplomacy, _ = client.request("GET", "/api/diplomacy")
        snapshot, _ = client.request("GET", "/api/admin/debug/accounts", cookies=admin_cookies)
    except (ApiError, RuntimeError) as e:
        if verbose:
            print(f"  [同盟デバッグ] 情報取得失敗: {e}")
        return None

    alliances = diplomacy.get("alliances") or []
    if max_alliances is not None and max_alliances >= 0 and len(alliances) >= max_alliances:
        return None

    allied_fids: set[int] = set()
    used_names: set[str] = set()
    used_colors: set[int] = set()
    for a in alliances:
        if a.get("name"):
            used_names.add(str(a["name"]))
        if isinstance(a.get("color_id"), int):
            used_colors.add(int(a["color_id"]))
        for m in a.get("members") or []:
            allied_fids.add(int(m))

    entity_gen = snapshot.get("entity_generation")
    leaders = _faction_leader_map(snapshot.get("accounts") or [])
    faction_names = {
        int(f["id"]): str(f.get("name", f["id"])) for f in snapshot.get("factions") or []
    }
    free_fids = [fid for fid in leaders if fid not in allied_fids]
    if len(free_fids) < 2:
        return None

    rng.shuffle(free_fids)
    fa, fb = free_fids[0], free_fids[1]
    aname = pick_unused_name(rng, used_names, ALLIANCE_NAMES, "同盟")
    acolor = pick_unused_color_id(rng, used_colors)
    if acolor is None:
        return None

    try:
        cookies_a = impersonate_user(
            client, admin_cookies, entity_gen, int(leaders[fa]["id"])
        )
        if cookies_a is None:
            return None
        client.request(
            "POST",
            "/api/diplomacy/alliances",
            payload={"action": "create", "name": aname, "color_id": acolor},
            cookies=cookies_a,
            retry_network_errors=False,
        )
        after_create, _ = client.request("GET", "/api/diplomacy", cookies=cookies_a)
        aid = None
        for a in after_create.get("alliances") or []:
            if str(a.get("name")) == aname:
                aid = int(a["id"])
                break
        if aid is None:
            return None
        client.request(
            "POST",
            "/api/diplomacy/alliances",
            payload={"action": "invite", "alliance_id": aid, "faction_id": fb},
            cookies=cookies_a,
            retry_network_errors=False,
        )
        cookies_b = impersonate_user(
            client, admin_cookies, entity_gen, int(leaders[fb]["id"])
        )
        if cookies_b is None:
            return None
        after_inv, _ = client.request("GET", "/api/diplomacy", cookies=cookies_b)
        invite_id = None
        for inv in after_inv.get("alliance_invites") or []:
            if int(inv.get("alliance_id", 0)) == aid:
                invite_id = int(inv["id"])
                break
        if invite_id is None:
            return None
        client.request(
            "POST",
            "/api/diplomacy/alliances",
            payload={"action": "respond", "invite_id": invite_id, "accept": True},
            cookies=cookies_b,
            retry_network_errors=False,
        )
        return {
            "alliance_name": aname,
            "members": [faction_names.get(fa, str(fa)), faction_names.get(fb, str(fb))],
        }
    except (ApiError, RuntimeError) as e:
        if verbose:
            print(f"  [同盟デバッグ] ({fa}, {fb}) 失敗: {e}")
        return None
