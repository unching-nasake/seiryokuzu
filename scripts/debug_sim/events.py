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


def _is_online(acc: dict[str, Any]) -> bool:
    """アカウントが現在 WebSocket 接続中（人間ログイン中）かを返す。"""
    return bool(acc.get("is_online", False))


def _matches_expected_entity_gen(
    actual_gen: Any,
    expected_entity_gen: str | None,
    *,
    verbose: bool = False,
) -> bool:
    """期待する盤面世代が指定されている場合、取得したスナップショットと一致するか照合する。"""
    if expected_entity_gen is not None and str(actual_gen or "") != expected_entity_gen:
        if verbose:
            print(
                f"  [イベントデバッグ] 盤面世代不一致のため中止 "
                f"(expected={expected_entity_gen}, actual={actual_gen})"
            )
        return False
    return True


def _faction_leader_map(accounts: list[dict[str, Any]]) -> dict[int, dict[str, Any]]:
    """各勢力の代表者（リーダー優先、次点で副リーダー）を返す。代表者がオンライン中の勢力は除外する。"""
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
    return {fid: acc for fid, acc in leaders.items() if not _is_online(acc)}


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
    expected_entity_gen: str | None = None,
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
    if not _matches_expected_entity_gen(entity_gen, expected_entity_gen, verbose=verbose):
        return None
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
        and not _is_online(acc)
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
    expected_entity_gen: str | None = None,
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
    if not _matches_expected_entity_gen(entity_gen, expected_entity_gen, verbose=verbose):
        return None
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
    expected_entity_gen: str | None = None,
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
    if not _matches_expected_entity_gen(entity_gen, expected_entity_gen, verbose=verbose):
        return None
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
    expected_entity_gen: str | None = None,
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
    if not _matches_expected_entity_gen(entity_gen, expected_entity_gen, verbose=verbose):
        return None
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


def _strict_faction_leader_map(accounts: list[dict[str, Any]]) -> dict[int, dict[str, Any]]:
    """各勢力の勢力主（is_leader=True かつオフライン）だけを返す。"""
    leaders: dict[int, dict[str, Any]] = {}
    for acc in accounts:
        fid = int(acc.get("faction_id", 0))
        if fid > 0 and bool(acc.get("is_leader", False)) and not _is_online(acc):
            leaders[fid] = acc
    return leaders


def _diplomacy_relations_summary(
    diplomacy: dict[str, Any],
) -> tuple[dict[int, int], dict[int, int], set[tuple[int, int]], dict[int, int]]:
    """外交スナップショットから (alliance_of, suzerain_of, active_war_pairs, war_counts) を返す。"""
    alliance_of: dict[int, int] = {}
    for a in diplomacy.get("alliances") or []:
        aid = int(a.get("id", 0))
        for m in a.get("members") or []:
            alliance_of[int(m)] = aid

    suzerain_of: dict[int, int] = {}
    for p in diplomacy.get("protectorates") or []:
        suz = int(p.get("suzerain_faction_id", 0))
        sub = int(p.get("protectorate_faction_id", 0))
        if suz > 0 and sub > 0:
            suzerain_of[sub] = suz

    campaign_effective_in: dict[int, Any] = {}
    for camp in diplomacy.get("campaigns") or []:
        cid = camp.get("id")
        if cid is not None:
            campaign_effective_in[int(cid)] = camp.get("effective_in")

    active_war_pairs: set[tuple[int, int]] = set()
    war_counts: dict[int, int] = {}
    for w in diplomacy.get("wars") or []:
        effective_in = w.get("effective_in")
        war_id = w.get("war_id")
        if effective_in is None and war_id is not None:
            effective_in = campaign_effective_in.get(int(war_id))
        if effective_in is not None:
            continue
        fa = int(w.get("faction_a", 0))
        fb = int(w.get("faction_b", 0))
        if fa > 0 and fb > 0:
            active_war_pairs.add((min(fa, fb), max(fa, fb)))
            war_counts[fa] = war_counts.get(fa, 0) + 1
            war_counts[fb] = war_counts.get(fb, 0) + 1
    return alliance_of, suzerain_of, active_war_pairs, war_counts


def _execute_cession_offer_and_accept(
    client: HttpClient,
    admin_cookies: dict[str, str],
    entity_gen: Any,
    from_uid: int,
    to_uid: int,
    target_fid: int,
    mode: str,
    spans: list[list[int]],
    *,
    expected_core_count: int | None = None,
) -> dict[str, Any] | None:
    """正規 HTTP API で割譲提案→詳細確認→承認を実行し、失敗時は提案を取り下げる。"""
    cookies_from = impersonate_user(client, admin_cookies, entity_gen, from_uid)
    if cookies_from is None:
        return None
    propose_payload: dict[str, Any] = {
        "target_faction_id": target_fid,
        "mode": mode,
        "spans": spans,
    }
    if expected_core_count is not None:
        propose_payload["expected_core_count"] = expected_core_count
    prop_res, _ = client.request(
        "POST",
        "/api/diplomacy/cession/propose",
        payload=propose_payload,
        cookies=cookies_from,
        retry_network_errors=False,
    )
    proposal_id = int((prop_res or {}).get("id", 0))
    if proposal_id <= 0:
        return None

    try:
        cookies_to = impersonate_user(client, admin_cookies, entity_gen, to_uid)
        if cookies_to is None:
            raise RuntimeError("受取側代理ログイン失敗")
        detail, _ = client.request(
            "GET",
            f"/api/diplomacy/cession/{proposal_id}",
            cookies=cookies_to,
            retry_network_errors=False,
        )
        token = (detail or {}).get("confirmation_token")
        client.request(
            "POST",
            f"/api/diplomacy/cession/{proposal_id}/respond",
            payload={
                "accept": True,
                "confirmation_token": token,
            },
            cookies=cookies_to,
            retry_network_errors=False,
        )
        return {
            "proposal_id": proposal_id,
            "cell_count": int((prop_res or {}).get("cell_count", 0)),
        }
    except (ApiError, RuntimeError):
        try:
            client.request(
                "POST",
                f"/api/diplomacy/cession/{proposal_id}/cancel",
                payload={},
                cookies=cookies_from,
                retry_network_errors=False,
            )
        except (ApiError, RuntimeError):
            pass
        raise


def try_random_cession(
    client: HttpClient,
    admin_cookies: dict[str, str],
    rng: random.Random,
    *,
    cession_hints: list[dict[str, Any]] | None = None,
    expected_entity_gen: str | None = None,
    verbose: bool = False,
) -> dict[str, Any] | None:
    """
    サーバー Bot が返した隣接辺境（非中核）ヒントと戦況・同盟・保護関係から
    部分割譲（mode=partial）を正規 HTTP API 経由で実行する。
    """
    if not cession_hints:
        return None
    try:
        diplomacy, _ = client.request("GET", "/api/diplomacy")
        snapshot, _ = client.request("GET", "/api/admin/debug/accounts", cookies=admin_cookies)
    except (ApiError, RuntimeError) as e:
        if verbose:
            print(f"  [部分割譲デバッグ] 情報取得失敗: {e}")
        return None

    entity_gen = snapshot.get("entity_generation")
    if not _matches_expected_entity_gen(entity_gen, expected_entity_gen, verbose=verbose):
        return None
    leaders = _faction_leader_map(snapshot.get("accounts") or [])
    factions = snapshot.get("factions") or []
    faction_stats: dict[int, dict[str, Any]] = {}
    terr_vals: list[int] = []
    for f in factions:
        fid = int(f.get("id", 0))
        if fid > 0:
            faction_stats[fid] = f
            terr_vals.append(int(f.get("territory_count", 0)))
    avg_terr = (sum(terr_vals) / len(terr_vals)) if terr_vals else 0.0
    alliance_of, suzerain_of, active_war_pairs, war_counts = _diplomacy_relations_summary(diplomacy)

    candidates: list[tuple[float, int, int, list[list[int]]]] = []
    for hint in cession_hints:
        from_fid = int(hint.get("from_fid", 0))
        to_fid = int(hint.get("to_fid", 0))
        spans = hint.get("spans") or []
        if (
            from_fid <= 0
            or to_fid <= 0
            or from_fid == to_fid
            or not spans
            or from_fid not in leaders
            or to_fid not in leaders
        ):
            continue
        f_from = faction_stats.get(from_fid) or {}
        f_to = faction_stats.get(to_fid) or {}
        from_terr = int(f_from.get("territory_count", 0))
        to_terr = int(f_to.get("territory_count", 0))
        from_cores = int(f_from.get("core_count", 0))
        if from_terr < 6 or from_cores < 1:
            continue

        score = 0.0
        same_alliance = (
            from_fid in alliance_of and alliance_of.get(from_fid) == alliance_of.get(to_fid)
        )
        prot_rel = suzerain_of.get(from_fid) == to_fid or suzerain_of.get(to_fid) == from_fid
        at_war_pair = (min(from_fid, to_fid), max(from_fid, to_fid)) in active_war_pairs

        if same_alliance or prot_rel:
            score += 3.5
            if from_terr >= avg_terr and suzerain_of.get(to_fid) == from_fid:
                # 宗主国から保護国への領土支援
                score += 1.5
        if war_counts.get(from_fid, 0) >= 1 and not at_war_pair and to_terr >= from_terr:
            # 交戦中の勢力が隣接強国へ緩衝地帯を割譲
            score += 2.5
        if at_war_pair and from_terr < to_terr:
            # 劣勢側の講和的部分割譲
            score += 1.5

        if score > 0.5:
            candidates.append((score + rng.random() * 0.7, from_fid, to_fid, spans))

    if not candidates:
        return None

    candidates.sort(key=lambda item: item[0], reverse=True)
    for _score, from_fid, to_fid, spans in candidates[:5]:
        try:
            res = _execute_cession_offer_and_accept(
                client,
                admin_cookies,
                entity_gen,
                int(leaders[from_fid]["id"]),
                int(leaders[to_fid]["id"]),
                to_fid,
                "partial",
                spans,
                expected_core_count=0,
            )
            if res is not None:
                return {
                    "from_faction_name": str((faction_stats.get(from_fid) or {}).get("name", from_fid)),
                    "to_faction_name": str((faction_stats.get(to_fid) or {}).get("name", to_fid)),
                    "cell_count": res["cell_count"],
                }
        except (ApiError, RuntimeError) as e:
            if verbose:
                print(f"  [部分割譲デバッグ] ({from_fid} -> {to_fid}) 失敗: {e}")
            continue
    return None


def try_random_annexation(
    client: HttpClient,
    admin_cookies: dict[str, str],
    rng: random.Random,
    *,
    cession_hints: list[dict[str, Any]] | None = None,
    adjacent_pairs: list[list[int]] | None = None,
    faction_max_members: int = 0,
    expected_entity_gen: str | None = None,
    verbose: bool = False,
) -> dict[str, Any] | None:
    """
    瀕死・極小勢力の保護国吸収合併や同盟内統合を、全領土割譲（mode=all）の
    正規 HTTP API 経由で実行する。
    """
    try:
        diplomacy, _ = client.request("GET", "/api/diplomacy")
        snapshot, _ = client.request("GET", "/api/admin/debug/accounts", cookies=admin_cookies)
    except (ApiError, RuntimeError) as e:
        if verbose:
            print(f"  [併合デバッグ] 情報取得失敗: {e}")
        return None

    entity_gen = snapshot.get("entity_generation")
    if not _matches_expected_entity_gen(entity_gen, expected_entity_gen, verbose=verbose):
        return None
    strict_leaders = _strict_faction_leader_map(snapshot.get("accounts") or [])
    any_leaders = _faction_leader_map(snapshot.get("accounts") or [])
    factions = snapshot.get("factions") or []
    faction_stats: dict[int, dict[str, Any]] = {}
    terr_vals: list[int] = []
    for f in factions:
        fid = int(f.get("id", 0))
        if fid > 0:
            faction_stats[fid] = f
            terr_vals.append(int(f.get("territory_count", 0)))
    if len(faction_stats) < 2:
        return None

    avg_terr = (sum(terr_vals) / len(terr_vals)) if terr_vals else 0.0
    alliance_of, suzerain_of, active_war_pairs, war_counts = _diplomacy_relations_summary(diplomacy)
    adj_pair_set: set[tuple[int, int]] = set()
    if adjacent_pairs is not None:
        for pair in adjacent_pairs:
            if len(pair) >= 2:
                fa, fb = int(pair[0]), int(pair[1])
                if fa > 0 and fb > 0:
                    adj_pair_set.add((fa, fb))
    else:
        for hint in cession_hints or []:
            fa = int(hint.get("from_fid", 0))
            fb = int(hint.get("to_fid", 0))
            if fa > 0 and fb > 0:
                adj_pair_set.add((fa, fb))

    candidates: list[tuple[float, int, int]] = []
    fids = sorted(faction_stats.keys())
    for from_fid in fids:
        if from_fid not in strict_leaders:
            continue
        f_from = faction_stats[from_fid]
        from_terr = int(f_from.get("territory_count", 0))
        from_members = int(f_from.get("member_count", 0))
        if from_terr <= 0:
            continue

        for to_fid in fids:
            if to_fid == from_fid or to_fid not in any_leaders:
                continue
            f_to = faction_stats[to_fid]
            to_terr = int(f_to.get("territory_count", 0))
            to_members = int(f_to.get("member_count", 0))
            if to_terr <= from_terr:
                continue
            if faction_max_members > 0 and from_members + to_members > faction_max_members:
                continue
            # 盤面隣接情報がある場合は隣接ペアに限定して無駄な 400 試行を避ける
            if adj_pair_set and (from_fid, to_fid) not in adj_pair_set:
                continue

            ratio = to_terr / max(1, from_terr)
            if ratio < 2.0:
                continue

            score = 0.0
            if from_terr < avg_terr * 0.5:
                score += 3.0
            if ratio >= 4.0:
                score += 1.5
            if suzerain_of.get(from_fid) == to_fid:
                # 保護国が宗主国へ吸収合併
                score += 4.0
            elif from_fid in alliance_of and alliance_of.get(from_fid) == alliance_of.get(to_fid):
                # 同盟内の弱小国統合
                score += 3.5
            if war_counts.get(from_fid, 0) >= 1:
                score += 2.5
            if (min(from_fid, to_fid), max(from_fid, to_fid)) in active_war_pairs:
                score -= 2.0

            if score > 2.0:
                candidates.append((score + rng.random() * 0.7, from_fid, to_fid))

    if not candidates:
        return None

    candidates.sort(key=lambda item: item[0], reverse=True)
    for _score, from_fid, to_fid in candidates[:5]:
        try:
            res = _execute_cession_offer_and_accept(
                client,
                admin_cookies,
                entity_gen,
                int(strict_leaders[from_fid]["id"]),
                int(any_leaders[to_fid]["id"]),
                to_fid,
                "all",
                [],
            )
            if res is not None:
                return {
                    "from_faction_name": str(faction_stats[from_fid].get("name", from_fid)),
                    "to_faction_name": str(faction_stats[to_fid].get("name", to_fid)),
                    "cell_count": res["cell_count"],
                }
        except (ApiError, RuntimeError) as e:
            if verbose:
                print(f"  [併合デバッグ] ({from_fid} -> {to_fid}) 失敗: {e}")
            continue
    return None


def try_random_cession_request(
    client: HttpClient,
    admin_cookies: dict[str, str],
    rng: random.Random,
    *,
    cession_hints: list[dict[str, Any]] | None = None,
    adjacent_pairs: list[list[int]] | None = None,
    faction_max_members: int = 0,
    expected_entity_gen: str | None = None,
    verbose: bool = False,
) -> dict[str, Any] | None:
    """
    隣接ペア（全領土要求用）および非中核辺境ヒント（部分要求用）を用いて
    強国から弱小隣国への部分割譲・併合要求を送信し、実応答で失効・拒絶・成立を区別する。
    """
    if not cession_hints and not adjacent_pairs:
        return None
    try:
        diplomacy, _ = client.request("GET", "/api/diplomacy")
        snapshot, _ = client.request("GET", "/api/admin/debug/accounts", cookies=admin_cookies)
    except (ApiError, RuntimeError) as e:
        if verbose:
            print(f"  [割譲要求デバッグ] 情報取得失敗: {e}")
        return None

    entity_gen = snapshot.get("entity_generation")
    if not _matches_expected_entity_gen(entity_gen, expected_entity_gen, verbose=verbose):
        return None
    strict_leaders = _strict_faction_leader_map(snapshot.get("accounts") or [])
    any_leaders = _faction_leader_map(snapshot.get("accounts") or [])
    factions = snapshot.get("factions") or []
    faction_stats: dict[int, dict[str, Any]] = {}
    terr_vals: list[int] = []
    for f in factions:
        fid = int(f.get("id", 0))
        if fid > 0:
            faction_stats[fid] = f
            terr_vals.append(int(f.get("territory_count", 0)))
    if len(faction_stats) < 2:
        return None

    avg_terr = (sum(terr_vals) / len(terr_vals)) if terr_vals else 0.0
    alliance_of, suzerain_of, _active_war_pairs, war_counts = _diplomacy_relations_summary(diplomacy)

    partial_spans: dict[tuple[int, int], list[list[int]]] = {}
    for hint in cession_hints or []:
        tgt = int(hint.get("from_fid", 0))
        req = int(hint.get("to_fid", 0))
        spans = hint.get("spans") or []
        if tgt > 0 and req > 0 and spans:
            partial_spans[(tgt, req)] = spans

    all_pairs: set[tuple[int, int]] = set()
    if adjacent_pairs is not None:
        for pair in adjacent_pairs:
            if len(pair) >= 2:
                tgt, req = int(pair[0]), int(pair[1])
                if tgt > 0 and req > 0:
                    all_pairs.add((tgt, req))
    else:
        all_pairs.update(partial_spans.keys())

    candidates: list[tuple[float, int, int, str, list[list[int]], float, int]] = []
    for target_fid, requester_fid in sorted(all_pairs):
        spans = partial_spans.get((target_fid, requester_fid)) or []
        if (
            requester_fid <= 0
            or target_fid <= 0
            or requester_fid == target_fid
            or requester_fid not in any_leaders
            or target_fid not in any_leaders
        ):
            continue
        same_alliance = (
            requester_fid in alliance_of
            and alliance_of.get(requester_fid) == alliance_of.get(target_fid)
        )
        prot_rel = (
            suzerain_of.get(requester_fid) == target_fid
            or suzerain_of.get(target_fid) == requester_fid
        )
        if same_alliance or prot_rel:
            continue

        f_req = faction_stats.get(requester_fid) or {}
        f_tgt = faction_stats.get(target_fid) or {}
        req_terr = int(f_req.get("territory_count", 0))
        tgt_terr = int(f_tgt.get("territory_count", 0))
        req_members = int(f_req.get("member_count", 0))
        tgt_members = int(f_tgt.get("member_count", 0))
        tgt_cores = int(f_tgt.get("core_count", 0))
        if req_terr <= 0 or tgt_terr <= 0:
            continue
        ratio = req_terr / max(1, tgt_terr)
        if ratio < 1.8:
            continue

        if (
            tgt_terr < avg_terr * 0.5
            and target_fid in strict_leaders
            and (faction_max_members == 0 or req_members + tgt_members <= faction_max_members)
        ):
            mode = "all"
            use_spans: list[list[int]] = []
            target_uid = int(strict_leaders[target_fid]["id"])
            score = ratio + 1.5
        elif spans and tgt_terr >= 6 and tgt_cores >= 1:
            mode = "partial"
            use_spans = spans
            target_uid = int(any_leaders[target_fid]["id"])
            score = ratio
        else:
            continue

        if war_counts.get(target_fid, 0) >= 1:
            score += 2.0
        candidates.append(
            (score + rng.random() * 0.7, requester_fid, target_fid, mode, use_spans, ratio, target_uid)
        )

    if not candidates:
        return None

    candidates.sort(key=lambda item: item[0], reverse=True)
    for _score, req_fid, tgt_fid, mode, use_spans, ratio, tgt_uid in candidates[:5]:
        cookies_req = impersonate_user(
            client, admin_cookies, entity_gen, int(any_leaders[req_fid]["id"])
        )
        if cookies_req is None:
            continue
        proposal_id = 0
        try:
            prop_res, _ = client.request(
                "POST",
                "/api/diplomacy/cession/request",
                payload={
                    "from_faction_id": tgt_fid,
                    "mode": mode,
                    "spans": use_spans,
                },
                cookies=cookies_req,
                retry_network_errors=False,
            )
            proposal_id = int((prop_res or {}).get("id", 0))
            if proposal_id <= 0:
                continue

            cookies_tgt = impersonate_user(client, admin_cookies, entity_gen, tgt_uid)
            if cookies_tgt is None:
                raise RuntimeError("要求先代理ログイン失敗")
            detail, _ = client.request(
                "GET",
                f"/api/diplomacy/cession/{proposal_id}",
                cookies=cookies_tgt,
                retry_network_errors=False,
            )
            token = (detail or {}).get("confirmation_token")
            has_backing = (tgt_fid in alliance_of) or (tgt_fid in suzerain_of)
            target_at_war = war_counts.get(tgt_fid, 0) >= 1
            accept = (not has_backing) and (ratio >= 4.0 or (ratio >= 2.5 and target_at_war))
            resp_data, _ = client.request(
                "POST",
                f"/api/diplomacy/cession/{proposal_id}/respond",
                payload={
                    "accept": accept,
                    "confirmation_token": token,
                },
                cookies=cookies_tgt,
                retry_network_errors=False,
            )
            resp_obj = resp_data or {}
            expired = bool(resp_obj.get("expired", False))
            actual_accepted = (not expired) and bool(resp_obj.get("accepted", accept))
            actual_cells = int(resp_obj.get("ceded_cells", 0)) if actual_accepted else 0
            return {
                "accepted": actual_accepted,
                "expired": expired,
                "mode": mode,
                "requester_fid": req_fid,
                "target_fid": tgt_fid,
                "requester_name": str((faction_stats.get(req_fid) or {}).get("name", req_fid)),
                "target_name": str((faction_stats.get(tgt_fid) or {}).get("name", tgt_fid)),
                "cell_count": actual_cells,
            }
        except (ApiError, RuntimeError) as e:
            if proposal_id > 0:
                try:
                    client.request(
                        "POST",
                        f"/api/diplomacy/cession/{proposal_id}/cancel",
                        payload={},
                        cookies=cookies_req,
                        retry_network_errors=False,
                    )
                except (ApiError, RuntimeError):
                    pass
            if verbose:
                print(f"  [割譲要求デバッグ] ({req_fid} <- {tgt_fid}) 失敗: {e}")
            continue
    return None


def try_random_unaffiliated_action(
    client: HttpClient,
    admin_cookies: dict[str, str],
    rng: random.Random,
    *,
    unclaimed_land_hints: list[list[int]] | None = None,
    faction_max_members: int = 0,
    expected_entity_gen: str | None = None,
    verbose: bool = False,
) -> dict[str, Any] | None:
    """
    無所属ユーザーに状況に応じた建国（POST /api/factions）または
    開放勢力への参加（POST /api/factions/{fid}/join）を実行させる。
    """
    try:
        snapshot, _ = client.request("GET", "/api/admin/debug/accounts", cookies=admin_cookies)
    except (ApiError, RuntimeError) as e:
        if verbose:
            print(f"  [無所属デバッグ] アカウント取得失敗: {e}")
        return None

    entity_gen = snapshot.get("entity_generation")
    if not _matches_expected_entity_gen(entity_gen, expected_entity_gen, verbose=verbose):
        return None
    accounts = snapshot.get("accounts") or []
    factions = snapshot.get("factions") or []
    unaffiliated = [
        a for a in accounts if int(a.get("faction_id", 0)) == 0 and not _is_online(a)
    ]
    if not unaffiliated:
        return None

    used_names = {str(f.get("name", "")) for f in factions if f.get("name")}
    used_colors = {int(f.get("color_id", -1)) for f in factions if f.get("color_id") is not None}
    open_factions = [
        f
        for f in factions
        if int(f.get("id", 0)) > 0
        and int(f.get("territory_count", 0)) > 0
        and int(f.get("join_policy", 0)) == 0
        and (faction_max_members == 0 or int(f.get("member_count", 0)) < faction_max_members)
    ]

    want_create = bool(unclaimed_land_hints) and (
        not open_factions or len(factions) <= 4 or rng.random() < 0.30
    )
    actor = rng.choice(unaffiliated)
    try:
        cookies = impersonate_user(client, admin_cookies, entity_gen, int(actor["id"]))
    except (ApiError, RuntimeError) as e:
        if verbose:
            print(f"  [無所属デバッグ] 代理ログイン失敗 (uid={actor['id']}): {e}")
        return None
    if cookies is None:
        return None

    if want_create and unclaimed_land_hints:
        hints = list(unclaimed_land_hints)
        rng.shuffle(hints)
        name = pick_unused_faction_name(rng, used_names)
        color_id = pick_unused_color_id(rng, used_colors)
        if color_id is not None:
            for coord in hints[:4]:
                if len(coord) < 2:
                    continue
                x, y = int(coord[0]), int(coord[1])
                try:
                    client.request(
                        "POST",
                        "/api/factions",
                        payload={"name": name, "color_id": color_id, "x": x, "y": y},
                        cookies=cookies,
                        retry_network_errors=False,
                    )
                    return {
                        "action": "create",
                        "username": str(actor.get("username", actor["id"])),
                        "faction_name": name,
                    }
                except (ApiError, RuntimeError) as e:
                    if verbose:
                        print(f"  [無所属建国デバッグ] ({x}, {y}) 失敗: {e}")
                    continue

    if not open_factions:
        return None

    scored = sorted(
        open_factions,
        key=lambda f: (
            int(f.get("territory_count", 0)) / max(1, int(f.get("member_count", 0)) + 1)
            + rng.random() * 5.0
        ),
        reverse=True,
    )
    for target in scored[:3]:
        fid = int(target["id"])
        try:
            client.request(
                "POST",
                f"/api/factions/{fid}/join",
                payload={},
                cookies=cookies,
                retry_network_errors=False,
            )
            return {
                "action": "join",
                "username": str(actor.get("username", actor["id"])),
                "faction_name": str(target.get("name", fid)),
            }
        except (ApiError, RuntimeError) as e:
            if verbose:
                print(f"  [無所属参加デバッグ] fid={fid} 失敗: {e}")
            continue
    return None


def try_random_member_transfer(
    client: HttpClient,
    admin_cookies: dict[str, str],
    rng: random.Random,
    *,
    faction_max_members: int = 0,
    expected_entity_gen: str | None = None,
    verbose: bool = False,
) -> dict[str, Any] | None:
    """
    弱小または交戦中の勢力に所属する一般メンバー（非リーダー）が
    脱退し、より安定・有力な開放勢力へ移籍する。
    """
    try:
        diplomacy, _ = client.request("GET", "/api/diplomacy")
        snapshot, _ = client.request("GET", "/api/admin/debug/accounts", cookies=admin_cookies)
    except (ApiError, RuntimeError) as e:
        if verbose:
            print(f"  [移籍デバッグ] 情報取得失敗: {e}")
        return None

    entity_gen = snapshot.get("entity_generation")
    if not _matches_expected_entity_gen(entity_gen, expected_entity_gen, verbose=verbose):
        return None
    accounts = snapshot.get("accounts") or []
    factions = snapshot.get("factions") or []
    faction_stats: dict[int, dict[str, Any]] = {}
    terr_vals: list[int] = []
    for f in factions:
        fid = int(f.get("id", 0))
        if fid > 0:
            faction_stats[fid] = f
            terr = int(f.get("territory_count", 0))
            if terr > 0:
                terr_vals.append(terr)
    if len(faction_stats) < 2:
        return None

    avg_terr = (sum(terr_vals) / len(terr_vals)) if terr_vals else 0.0
    _alliance_of, _suzerain_of, _active_war_pairs, war_counts = _diplomacy_relations_summary(
        diplomacy
    )

    candidates: list[dict[str, Any]] = []
    for acc in accounts:
        old_fid = int(acc.get("faction_id", 0))
        if (
            old_fid <= 0
            or bool(acc.get("is_leader", False))
            or bool(acc.get("is_vice_leader", False))
            or _is_online(acc)
        ):
            continue
        old_f = faction_stats.get(old_fid)
        if old_f is None:
            continue
        old_terr = int(old_f.get("territory_count", 0))
        if old_terr < avg_terr * 0.6 or war_counts.get(old_fid, 0) >= 1:
            candidates.append(acc)
    if not candidates:
        return None

    rng.shuffle(candidates)
    for actor in candidates[:5]:
        old_fid = int(actor["faction_id"])
        old_f = faction_stats[old_fid]
        old_terr = int(old_f.get("territory_count", 0))
        old_wars = war_counts.get(old_fid, 0)

        dests = [
            f
            for fid, f in faction_stats.items()
            if fid != old_fid
            and int(f.get("join_policy", 0)) == 0
            and (faction_max_members == 0 or int(f.get("member_count", 0)) < faction_max_members)
            and int(f.get("territory_count", 0)) > old_terr
            and (war_counts.get(fid, 0) < old_wars or war_counts.get(fid, 0) == 0)
        ]
        if not dests:
            continue
        dests.sort(
            key=lambda f: (
                war_counts.get(int(f["id"]), 0),
                -int(f.get("territory_count", 0)),
            )
        )
        new_f = dests[0]
        new_fid = int(new_f["id"])

        cookies = impersonate_user(client, admin_cookies, entity_gen, int(actor["id"]))
        if cookies is None:
            continue
        try:
            client.request(
                "POST",
                f"/api/factions/{old_fid}/leave",
                payload={},
                cookies=cookies,
                retry_network_errors=False,
            )
        except (ApiError, RuntimeError) as e:
            if verbose:
                print(f"  [移籍デバッグ] 脱退失敗 old_fid={old_fid}: {e}")
            continue
        try:
            client.request(
                "POST",
                f"/api/factions/{new_fid}/join",
                payload={},
                cookies=cookies,
                retry_network_errors=False,
            )
            return {
                "username": str(actor.get("username", actor["id"])),
                "old_faction_name": str(old_f.get("name", old_fid)),
                "new_faction_name": str(new_f.get("name", new_fid)),
                "stranded": False,
            }
        except (ApiError, RuntimeError) as e:
            if verbose:
                print(f"  [移籍デバッグ] 再加入失敗 new_fid={new_fid}: {e}")
            # 脱退後の拒否・応答不明時は所属を再照合し、無所属化を隠さず報告する
            actual_fid: int | None = None
            try:
                check_snap, _ = client.request(
                    "GET", "/api/admin/debug/accounts", cookies=admin_cookies
                )
                for a in check_snap.get("accounts") or []:
                    if int(a.get("id", -1)) == int(actor["id"]):
                        actual_fid = int(a.get("faction_id", 0))
                        break
            except (ApiError, RuntimeError):
                actual_fid = None
            if actual_fid == new_fid:
                return {
                    "username": str(actor.get("username", actor["id"])),
                    "old_faction_name": str(old_f.get("name", old_fid)),
                    "new_faction_name": str(new_f.get("name", new_fid)),
                    "stranded": False,
                }
            if actual_fid == old_fid:
                return None
            return {
                "username": str(actor.get("username", actor["id"])),
                "old_faction_name": str(old_f.get("name", old_fid)),
                "new_faction_name": str(new_f.get("name", new_fid)),
                "stranded": True,
                "actual_faction_id": actual_fid,
            }
    return None


def try_random_vice_leader_promotion(
    client: HttpClient,
    admin_cookies: dict[str, str],
    rng: random.Random,
    *,
    expected_entity_gen: str | None = None,
    verbose: bool = False,
) -> dict[str, Any] | None:
    """
    副リーダーが不足している勢力（メンバー3人以上で副0人、または6人以上で副1人以下）で、
    リーダーが AP 最大の一般メンバーを副リーダーへ自動任命する。
    """
    try:
        snapshot, _ = client.request("GET", "/api/admin/debug/accounts", cookies=admin_cookies)
    except (ApiError, RuntimeError) as e:
        if verbose:
            print(f"  [副リーダー任命デバッグ] アカウント取得失敗: {e}")
        return None

    entity_gen = snapshot.get("entity_generation")
    if not _matches_expected_entity_gen(entity_gen, expected_entity_gen, verbose=verbose):
        return None
    accounts = snapshot.get("accounts") or []
    factions = snapshot.get("factions") or []
    faction_names = {
        int(f["id"]): str(f.get("name", f["id"])) for f in factions if int(f.get("id", 0)) > 0
    }

    members_by_fid: dict[int, list[dict[str, Any]]] = {}
    for acc in accounts:
        fid = int(acc.get("faction_id", 0))
        if fid > 0:
            members_by_fid.setdefault(fid, []).append(acc)

    candidates: list[tuple[int, dict[str, Any], dict[str, Any]]] = []
    for fid, members in members_by_fid.items():
        leaders = [m for m in members if bool(m.get("is_leader", False))]
        if not leaders or _is_online(leaders[0]):
            continue
        vices = [m for m in members if bool(m.get("is_vice_leader", False)) and not bool(m.get("is_leader", False))]
        regulars = [
            m
            for m in members
            if not bool(m.get("is_leader", False))
            and not bool(m.get("is_vice_leader", False))
            and not _is_online(m)
        ]
        if not regulars:
            continue
        member_count = len(members)
        need_vice = (member_count >= 3 and len(vices) == 0) or (
            member_count >= 6 and len(vices) <= 1
        )
        if not need_vice:
            continue
        target = max(regulars, key=lambda m: (int(m.get("ap", 0)), -int(m.get("id", 0))))
        candidates.append((fid, leaders[0], target))

    if not candidates:
        return None

    rng.shuffle(candidates)
    for fid, leader, target in candidates[:5]:
        cookies = impersonate_user(client, admin_cookies, entity_gen, int(leader["id"]))
        if cookies is None:
            continue
        target_uid = int(target["id"])
        try:
            client.request(
                "PATCH",
                f"/api/factions/{fid}/members/{target_uid}/permissions",
                payload={"is_vice_leader": True},
                cookies=cookies,
                retry_network_errors=False,
            )
            return {
                "faction_name": faction_names.get(fid, str(fid)),
                "username": str(target.get("username", target_uid)),
            }
        except ApiError as e:
            if e.status < 500:
                if verbose:
                    print(f"  [副リーダー任命デバッグ] fid={fid}, uid={target_uid} 拒否: {e}")
                continue
            # 5xx は結果不明のため役職を再照合し、確認できない場合は次候補へ進まない
            try:
                check_snap, _ = client.request(
                    "GET", "/api/admin/debug/accounts", cookies=admin_cookies
                )
                for a in check_snap.get("accounts") or []:
                    if int(a.get("id", -1)) == target_uid and bool(a.get("is_vice_leader", False)):
                        return {
                            "faction_name": faction_names.get(fid, str(fid)),
                            "username": str(target.get("username", target_uid)),
                        }
            except (ApiError, RuntimeError):
                pass
            return None
        except RuntimeError as e:
            if verbose:
                print(f"  [副リーダー任命デバッグ] fid={fid}, uid={target_uid} 応答不明: {e}")
            try:
                check_snap, _ = client.request(
                    "GET", "/api/admin/debug/accounts", cookies=admin_cookies
                )
                for a in check_snap.get("accounts") or []:
                    if int(a.get("id", -1)) == target_uid and bool(a.get("is_vice_leader", False)):
                        return {
                            "faction_name": faction_names.get(fid, str(fid)),
                            "username": str(target.get("username", target_uid)),
                        }
            except (ApiError, RuntimeError):
                pass
            return None
    return None
