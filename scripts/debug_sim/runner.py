"""
シミュレーション実行オーケストレーション（tick 進行・冪等照合・イベント実行・サマリー出力）。
"""

from __future__ import annotations

import argparse
import contextlib
import hashlib
import json
import math
import random
import secrets
import signal
import sqlite3
import subprocess
import time
from pathlib import Path
from typing import Any, Callable

from .events import (
    try_random_alliance,
    try_random_ally_join,
    try_random_annexation,
    try_random_ceasefire,
    try_random_cession,
    try_random_cession_request,
    try_random_member_transfer,
    try_random_secession,
    try_random_unaffiliated_action,
    try_random_vice_leader_promotion,
)
from .http_client import ApiError, HttpClient, admin_login, fetch_admin_board_state
from .presets import BOT_PRESETS, resolve_effective_probs
from .safety import (
    REPO_ROOT,
    InstanceLock,
    SafetyError,
    existing_db_files,
    load_source_db_config,
    lock_path_for,
    make_default_target_db,
    marker_path_for,
    reject_symlink_db_paths,
    remove_db_files_safely,
    validate_db_target,
    validate_loopback_bind,
    write_managed_marker,
)
from .server_proc import (
    ManagedServer,
    build_server_command,
    build_server_env,
    resolve_server_binary,
)
from .world_seed import populate_world_in_db


def _ensure_same_board(
    expected_season_id: int,
    expected_entity_gen: str,
    actual_season_id: int,
    actual_entity_gen: str,
) -> None:
    if actual_season_id != expected_season_id or actual_entity_gen != expected_entity_gen:
        raise SafetyError(
            f"盤面またはシーズンが変更されたため tick 進行を中止しました "
            f"(expected={expected_season_id}/{expected_entity_gen}, actual={actual_season_id}/{actual_entity_gen})"
        )


def _lookup_manual_tick_outcome(
    server: ManagedServer,
    client: HttpClient,
    admin_cookies: dict[str, str],
    *,
    op_id: str,
    season_id: int,
    entity_gen: str,
    expected_tick_number: int,
    max_ticks: int,
    pending_timeout_secs: float,
    pending_poll_secs: float,
) -> dict[str, Any] | None:
    """
    応答が不明だった手動 Tick について、同一 X-Idempotency-Key + lookup_only=True で確定結果を照合する。
    確定結果が見つかった場合はレスポンス dict、未実行 (tick_not_found) が確定した場合は None を返す。
    """
    deadline = time.monotonic() + pending_timeout_secs
    while True:
        server.ensure_alive()
        try:
            res, _ = client.request(
                "POST",
                "/api/admin/tick",
                payload={
                    "expected_season_id": season_id,
                    "entity_generation": entity_gen,
                    "expected_tick_number": expected_tick_number,
                    "expected_max_ticks": max_ticks,
                    "lookup_only": True,
                },
                cookies=admin_cookies,
                headers={"X-Idempotency-Key": op_id},
                retry_network_errors=False,
            )
            return res
        except ApiError as e:
            if e.code == "tick_not_found":
                return None
            if e.code == "scheduled_tick_pending":
                if time.monotonic() >= deadline:
                    raise SafetyError(
                        f"定期 Tick の確定待ちがタイムアウトしました (lookup op_id={op_id})"
                    ) from e
                time.sleep(pending_poll_secs)
                continue
            raise
        except RuntimeError:
            if time.monotonic() >= deadline:
                raise
            time.sleep(pending_poll_secs)


def _read_resume_faction_max_members(db_path: Path) -> int:
    """再開対象 DB の現在の game_rules.faction_max_members を読み取り専用で取得する。"""
    try:
        conn = sqlite3.connect(f"file:{db_path.as_posix()}?mode=ro", uri=True)
        try:
            row = conn.execute(
                "SELECT value FROM game_settings WHERE key = 'game_rules'"
            ).fetchone()
            if not row or not row[0]:
                return 0
            rules = json.loads(str(row[0]))
            return max(0, int(rules.get("faction_max_members", 0)))
        finally:
            conn.close()
    except (sqlite3.Error, ValueError, TypeError):
        return 0


def derive_bot_seed_u64(seed: int) -> int:
    """任意の Python 整数シードから Rust Bot 用の決定論的 u64 シードを派生する。"""
    digest = hashlib.blake2b(str(seed).encode("utf-8"), digest_size=8).digest()
    return int.from_bytes(digest, "big", signed=False)


def format_event_stats(event_stats: dict[str, int]) -> str:
    """実行終了時（新規起動・再開共通）のイベント集計行を整形する。"""
    return (
        f"イベント数: 戦術={event_stats.get('tactical_actions', 0)} / "
        f"開発={event_stats.get('developments', 0)} / "
        f"AP均等配布={event_stats.get('ap_refills', 0)} / "
        f"宣戦={event_stats.get('wars_declared', 0)} / "
        f"分離独立={event_stats.get('secessions', 0)} / "
        f"途中参戦={event_stats.get('ally_joins', 0)} / "
        f"停戦={event_stats.get('ceasefires', 0)} / "
        f"停戦拒否={event_stats.get('ceasefires_rejected', 0)} / "
        f"新規同盟={event_stats.get('alliances_formed', 0)} / "
        f"同盟参加={event_stats.get('alliances_joined', 0)} / "
        f"同盟離反={event_stats.get('alliances_left', 0)} / "
        f"盟主委譲={event_stats.get('alliances_transferred', 0)} / "
        f"同盟除名={event_stats.get('alliances_kicked', 0)} / "
        f"保護国={event_stats.get('protectorates_formed', 0)} / "
        f"保護解除={event_stats.get('protectorates_released', 0)} / "
        f"独立戦={event_stats.get('protectorate_revolts', 0)} / "
        f"部分割譲={event_stats.get('cessions', 0)} / "
        f"併合={event_stats.get('annexations', 0)} / "
        f"要求受諾={event_stats.get('cession_requests_accepted', 0)} / "
        f"要求却下={event_stats.get('cession_requests_rejected', 0)} / "
        f"建国={event_stats.get('factions_founded', 0)} / "
        f"無所属参加={event_stats.get('unaffiliated_joins', 0)} / "
        f"移籍={event_stats.get('member_transfers', 0)} / "
        f"副任命={event_stats.get('vice_promotions', 0)}"
    )


def configure_server_bot(
    client: HttpClient,
    admin_cookies: dict[str, str],
    args: argparse.Namespace,
    used_seed: int,
    effective_probs: dict[str, float] | None = None,
    bot_seed: int | None = None,
) -> bool:
    """
    サーバー側 dev_mode 限定 debug_bot を設定する。
    `bot_mode` が off / auto_only の場合や、旧サーバー/テスト用モックで 404 が返った場合は False を返す。
    """
    bot_mode = getattr(args, "bot_mode", "off")
    if bot_mode in ("off", "auto_only"):
        return False
    probs = effective_probs if effective_probs is not None else resolve_effective_probs(args)
    resolved_bot_seed = derive_bot_seed_u64(used_seed) if bot_seed is None else bot_seed
    preset_name = getattr(args, "bot_preset", "balanced")
    preset = BOT_PRESETS.get(preset_name, BOT_PRESETS["balanced"])
    bot_interval = max(1, int(getattr(args, "bot_interval", 5)))
    diplomacy_interval = int(getattr(args, "diplomacy_interval", 50))
    diplomacy_interval_steps = (
        max(1, diplomacy_interval // bot_interval) if diplomacy_interval > 0 else 0
    )
    payload: dict[str, Any] = {
        "mode": bot_mode,
        "seed": int(resolved_bot_seed),
        "war_declare_prob": float(preset["war_declare_prob"]),
        "ally_join_prob": float(probs["ally_join_prob"]),
        "ceasefire_prob": float(probs["ceasefire_prob"]),
        "alliance_prob": float(probs["alliance_prob"]),
        "alliance_join_prob": float(probs.get("alliance_join_prob", 0.0)),
        "alliance_leave_prob": float(probs.get("alliance_leave_prob", 0.0)),
        "alliance_manage_prob": float(probs.get("alliance_manage_prob", 0.0)),
        "protectorate_prob": float(probs.get("protectorate_prob", 0.0)),
        "protectorate_release_prob": float(probs.get("protectorate_release_prob", 0.0)),
        "max_alliances": getattr(args, "max_alliances", None),
        "step_budget_ms": int(getattr(args, "bot_budget_ms", 30)),
        "max_tactical_actions_per_step": int(preset["max_tactical_actions_per_step"]),
        "diplomacy_interval_steps": diplomacy_interval_steps,
    }
    try:
        client.request(
            "POST",
            "/api/admin/debug/bot/config",
            payload=payload,
            cookies=admin_cookies,
            retry_network_errors=False,
        )
        print(
            f"  [Bot] サーバー側 debug_bot を有効化しました "
            f"(mode={bot_mode}, preset={preset_name}, interval={bot_interval} tick, budget={payload['step_budget_ms']}ms)"
        )
        return True
    except ApiError as e:
        if e.status == 404:
            if (
                float(payload.get("alliance_join_prob", 0.0)) > 0.0
                or float(payload.get("alliance_leave_prob", 0.0)) > 0.0
                or float(payload.get("alliance_manage_prob", 0.0)) > 0.0
                or float(payload.get("protectorate_prob", 0.0)) > 0.0
                or float(payload.get("protectorate_release_prob", 0.0)) > 0.0
            ):
                print(
                    "  [注意] 接続先サーバーが /api/admin/debug/bot/config に未対応 (404) のため、"
                    "--alliance-join-prob / --alliance-leave-prob / --alliance-manage-prob / --protectorate-prob / --protectorate-release-prob は適用されません。"
                )
            return False
        raise


def advance_ticks(
    server: ManagedServer,
    client: HttpClient,
    admin_cookies: dict[str, str],
    *,
    target_ticks: int,
    season_id: int,
    entity_gen: str,
    cur_tick: int,
    max_ticks: int,
    tick_interval_secs: float = 2.0,
    pending_timeout_secs: float = 30.0,
    pending_poll_secs: float = 0.15,
    rng: random.Random | None = None,
    secession_prob: float = 0.0,
    secession_interval: int = 50,
    ally_join_prob: float = 0.0,
    ceasefire_prob: float = 0.0,
    alliance_prob: float = 0.0,
    cession_prob: float = 0.0,
    annex_prob: float = 0.0,
    cession_request_prob: float = 0.0,
    unaffiliated_prob: float = 0.0,
    transfer_prob: float = 0.0,
    vice_leader_prob: float = 0.0,
    diplomacy_interval: int = 50,
    max_alliances: int | None = None,
    faction_max_members: int = 0,
    verbose: bool = False,
    event_stats: dict[str, int] | None = None,
    bot_enabled: bool = False,
    bot_interval: int = 5,
    bot_mode: str = "off",
    carryover_state: dict[str, Any] | None = None,
    secession_fn: Callable[..., dict[str, Any] | None] | None = None,
    ally_join_fn: Callable[..., dict[str, Any] | None] | None = None,
    ceasefire_fn: Callable[..., dict[str, Any] | None] | None = None,
    alliance_fn: Callable[..., dict[str, Any] | None] | None = None,
    cession_fn: Callable[..., dict[str, Any] | None] | None = None,
    annexation_fn: Callable[..., dict[str, Any] | None] | None = None,
    cession_request_fn: Callable[..., dict[str, Any] | None] | None = None,
    unaffiliated_fn: Callable[..., dict[str, Any] | None] | None = None,
    transfer_fn: Callable[..., dict[str, Any] | None] | None = None,
    vice_leader_fn: Callable[..., dict[str, Any] | None] | None = None,
) -> int:
    if target_ticks <= 0:
        print("[tick] 手動 tick 送りは無効（--ticks 0）のためスキップし、ゲームルールでの進行に委ねます。")
        return cur_tick

    run_secession = secession_fn or try_random_secession
    run_ally_join = ally_join_fn or try_random_ally_join
    run_ceasefire = ceasefire_fn or try_random_ceasefire
    run_alliance = alliance_fn or try_random_alliance
    run_cession = cession_fn or try_random_cession
    run_annexation = annexation_fn or try_random_annexation
    run_cession_request = cession_request_fn or try_random_cession_request
    run_unaffiliated = unaffiliated_fn or try_random_unaffiliated_action
    run_transfer = transfer_fn or try_random_member_transfer
    run_vice_leader = vice_leader_fn or try_random_vice_leader_promotion

    print(
        f"[tick] {target_ticks} tick 進めます "
        f"(間隔 {tick_interval_secs}s, 上限 max_ticks={max_ticks})..."
    )
    started_at = time.monotonic()
    advanced = 0
    latest_cession_hints: list[dict[str, Any]] = []
    latest_adjacent_pairs: list[list[int]] = []
    latest_unclaimed_land_hints: list[list[int]] = []
    pending_war_grudges: list[list[int]] = []
    stats = event_stats if event_stats is not None else {}
    stats.setdefault("secessions", 0)
    stats.setdefault("wars_declared", 0)
    stats.setdefault("ally_joins", 0)
    stats.setdefault("ceasefires", 0)
    stats.setdefault("ceasefires_rejected", 0)
    stats.setdefault("alliances_formed", 0)
    stats.setdefault("alliances_joined", 0)
    stats.setdefault("alliances_left", 0)
    stats.setdefault("alliances_transferred", 0)
    stats.setdefault("alliances_kicked", 0)
    stats.setdefault("protectorates_formed", 0)
    stats.setdefault("protectorates_released", 0)
    stats.setdefault("protectorate_revolts", 0)
    stats.setdefault("cessions", 0)
    stats.setdefault("annexations", 0)
    stats.setdefault("cession_requests_accepted", 0)
    stats.setdefault("cession_requests_rejected", 0)
    stats.setdefault("cession_requests_expired", 0)
    stats.setdefault("factions_founded", 0)
    stats.setdefault("unaffiliated_joins", 0)
    stats.setdefault("member_transfers", 0)
    stats.setdefault("member_transfers_stranded", 0)
    stats.setdefault("vice_promotions", 0)
    stats.setdefault("tactical_actions", 0)
    stats.setdefault("developments", 0)
    stats.setdefault("ap_refills", 0)
    op_seq = 0
    run_nonce = secrets.token_hex(6)
    base_season_id = season_id
    base_entity_gen = entity_gen
    pending_deadline: float | None = None

    while advanced < target_ticks and cur_tick < max_ticks:
        server.ensure_alive()
        loop_start = time.monotonic()
        op_seq += 1
        op_id = f"sim-{run_nonce}-{op_seq}"
        expected_tick_for_op = cur_tick

        try:
            tick_res, _ = client.request(
                "POST",
                "/api/admin/tick",
                payload={
                    "expected_season_id": season_id,
                    "entity_generation": entity_gen,
                    "expected_tick_number": expected_tick_for_op,
                    "expected_max_ticks": max_ticks,
                    "lookup_only": False,
                },
                cookies=admin_cookies,
                headers={"X-Idempotency-Key": op_id},
                retry_network_errors=False,
            )
            pending_deadline = None
            cur_tick = int(tick_res["tick_number"])
            advanced += 1
        except ApiError as e:
            if e.code == "scheduled_tick_pending":
                if pending_deadline is None:
                    pending_deadline = time.monotonic() + pending_timeout_secs
                elif time.monotonic() >= pending_deadline:
                    raise SafetyError(
                        f"定期 Tick の確定待ちがタイムアウトしました (timeout={pending_timeout_secs}s)"
                    ) from e
                time.sleep(pending_poll_secs)
                next_sid, next_gen, cur_tick, max_ticks = fetch_admin_board_state(
                    client, admin_cookies
                )
                _ensure_same_board(base_season_id, base_entity_gen, next_sid, next_gen)
                season_id, entity_gen = next_sid, next_gen
                continue
            if e.code in ("entity_generation_mismatch", "tick_changed"):
                pending_deadline = None
                next_sid, next_gen, cur_tick, max_ticks = fetch_admin_board_state(
                    client, admin_cookies
                )
                _ensure_same_board(base_season_id, base_entity_gen, next_sid, next_gen)
                season_id, entity_gen = next_sid, next_gen
                continue
            if e.status >= 500:
                resolved = _lookup_manual_tick_outcome(
                    server,
                    client,
                    admin_cookies,
                    op_id=op_id,
                    season_id=season_id,
                    entity_gen=entity_gen,
                    expected_tick_number=expected_tick_for_op,
                    max_ticks=max_ticks,
                    pending_timeout_secs=pending_timeout_secs,
                    pending_poll_secs=pending_poll_secs,
                )
                if resolved is not None:
                    pending_deadline = None
                    cur_tick = int(resolved["tick_number"])
                    advanced += 1
                else:
                    next_sid, next_gen, cur_tick, max_ticks = fetch_admin_board_state(
                        client, admin_cookies
                    )
                    _ensure_same_board(base_season_id, base_entity_gen, next_sid, next_gen)
                    season_id, entity_gen = next_sid, next_gen
                    continue
            else:
                raise
        except RuntimeError:
            resolved = _lookup_manual_tick_outcome(
                server,
                client,
                admin_cookies,
                op_id=op_id,
                season_id=season_id,
                entity_gen=entity_gen,
                expected_tick_number=expected_tick_for_op,
                max_ticks=max_ticks,
                pending_timeout_secs=pending_timeout_secs,
                pending_poll_secs=pending_poll_secs,
            )
            if resolved is not None:
                pending_deadline = None
                cur_tick = int(resolved["tick_number"])
                advanced += 1
            else:
                next_sid, next_gen, cur_tick, max_ticks = fetch_admin_board_state(
                    client, admin_cookies
                )
                _ensure_same_board(base_season_id, base_entity_gen, next_sid, next_gen)
                season_id, entity_gen = next_sid, next_gen
                continue

        # 最終 Tick 到達後は Bot ステップを実行しない（間隔が最終 Tick と一致しても適用しない）
        if (
            bot_enabled
            and bot_interval > 0
            and advanced > 0
            and advanced % bot_interval == 0
            and cur_tick < max_ticks
        ):
            try:
                step_payload: dict[str, Any] = {
                    "expected_season_id": season_id,
                    "entity_generation": entity_gen,
                    "expected_tick_number": cur_tick,
                }
                if pending_war_grudges:
                    step_payload["war_grudges"] = list(pending_war_grudges)
                bot_res, _ = client.request(
                    "POST",
                    "/api/admin/debug/bot/step",
                    payload=step_payload,
                    cookies=admin_cookies,
                    retry_network_errors=False,
                )
                rep = (bot_res or {}).get("report") or {}
                # 実際に外交処理が走った成功応答でのみ因縁を消化する
                if bool(rep.get("diplomacy_ran", False)):
                    pending_war_grudges.clear()
                if "cession_hints" in rep:
                    latest_cession_hints = list(rep.get("cession_hints") or [])
                latest_adjacent_pairs = list(rep.get("adjacent_pairs") or [])
                latest_unclaimed_land_hints = list(rep.get("unclaimed_land_hints") or [])
                strat = rep.get("strategy") or {}
                tactics = rep.get("tactics") or {}
                tact = int(rep.get("tactical_actions", 0))
                dev_cnt = int(tactics.get("developments", 0))
                ap_refill_cnt = int(strat.get("ap_refills_triggered", 0))
                w_dec = int(strat.get("wars_declared", 0))
                a_join = int(strat.get("ally_joins", 0))
                cf_cnt = int(strat.get("ceasefires_scheduled", 0)) + int(
                    strat.get("campaign_ceasefires_scheduled", 0)
                )
                cf_rej_cnt = int(strat.get("ceasefires_rejected", 0))
                al_cnt = int(strat.get("alliances_formed", 0))
                al_join_cnt = int(strat.get("alliances_joined", 0))
                al_leave_cnt = int(strat.get("alliances_left", 0))
                al_trans_cnt = int(strat.get("alliances_transferred", 0))
                al_kick_cnt = int(strat.get("alliances_kicked", 0))
                pr_form_cnt = int(strat.get("protectorates_formed", 0))
                pr_rel_cnt = int(strat.get("protectorates_released", 0))
                pr_rev_cnt = int(strat.get("protectorate_revolts", 0))
                stats["tactical_actions"] += tact
                stats["developments"] += dev_cnt
                stats["ap_refills"] += ap_refill_cnt
                stats["wars_declared"] += w_dec
                stats["ally_joins"] += a_join
                stats["ceasefires"] += cf_cnt
                stats["ceasefires_rejected"] += cf_rej_cnt
                stats["alliances_formed"] += al_cnt
                stats["alliances_joined"] += al_join_cnt
                stats["alliances_left"] += al_leave_cnt
                stats["alliances_transferred"] += al_trans_cnt
                stats["alliances_kicked"] += al_kick_cnt
                stats["protectorates_formed"] += pr_form_cnt
                stats["protectorates_released"] += pr_rel_cnt
                stats["protectorate_revolts"] += pr_rev_cnt
                if verbose and (
                    tact > 0
                    or dev_cnt > 0
                    or ap_refill_cnt > 0
                    or w_dec > 0
                    or a_join > 0
                    or cf_cnt > 0
                    or cf_rej_cnt > 0
                    or al_cnt > 0
                    or al_join_cnt > 0
                    or al_leave_cnt > 0
                    or al_trans_cnt > 0
                    or al_kick_cnt > 0
                    or pr_form_cnt > 0
                    or pr_rel_cnt > 0
                    or pr_rev_cnt > 0
                ):
                    print(
                        f"  [Bot] tick={cur_tick}: 戦術={tact}, 開発={dev_cnt}, AP均等配布={ap_refill_cnt}, 宣戦={w_dec}, "
                        f"参戦={a_join}, 停戦={cf_cnt}, 停戦拒否={cf_rej_cnt}, 同盟結成={al_cnt}, "
                        f"同盟参加={al_join_cnt}, 同盟離反={al_leave_cnt}, "
                        f"盟主委譲={al_trans_cnt}, 同盟除名={al_kick_cnt}, "
                        f"保護国={pr_form_cnt}, 保護解除={pr_rel_cnt}, 独立戦={pr_rev_cnt} ({rep.get('elapsed_ms', 0)}ms)"
                    )
            except ApiError as e:
                if e.status == 409:
                    if verbose:
                        print(f"  [Botデバッグ] 盤面/フェーズ不一致のため step スキップ: {e}")
                    next_sid, next_gen, cur_tick, max_ticks = fetch_admin_board_state(
                        client, admin_cookies
                    )
                    if next_sid != base_season_id or next_gen != base_entity_gen:
                        pending_war_grudges.clear()
                    _ensure_same_board(base_season_id, base_entity_gen, next_sid, next_gen)
                    season_id, entity_gen = next_sid, next_gen
                elif verbose:
                    print(f"  [Botデバッグ] step 実行スキップ: {e}")
            except RuntimeError as e:
                if verbose:
                    print(f"  [Botデバッグ] step 実行スキップ: {e}")

        if (
            rng is not None
            and secession_prob > 0.0
            and secession_interval > 0
            and advanced > 0
            and advanced % secession_interval == 0
            and rng.random() < secession_prob
        ):
            seceded = run_secession(client, admin_cookies, rng, verbose=verbose)
            if seceded is not None:
                stats["secessions"] += 1
                print(
                    f"  [分離独立] tick={cur_tick}: {seceded['username']} が "
                    f"{seceded['old_faction_name']} から {seceded['new_faction_name']} として分離独立しました"
                )

        if (
            rng is not None
            and diplomacy_interval > 0
            and advanced > 0
            and advanced % diplomacy_interval == 0
        ):
            if cession_prob > 0.0 and rng.random() < cession_prob:
                ces = run_cession(
                    client,
                    admin_cookies,
                    rng,
                    cession_hints=latest_cession_hints,
                    verbose=verbose,
                )
                if ces is not None:
                    stats["cessions"] += 1
                    print(
                        f"  [部分割譲] tick={cur_tick}: {ces['from_faction_name']} が "
                        f"{ces['to_faction_name']} へ {ces['cell_count']} マスを割譲しました"
                    )
            if annex_prob > 0.0 and rng.random() < annex_prob:
                anx = run_annexation(
                    client,
                    admin_cookies,
                    rng,
                    cession_hints=latest_cession_hints,
                    adjacent_pairs=latest_adjacent_pairs,
                    faction_max_members=faction_max_members,
                    verbose=verbose,
                )
                if anx is not None:
                    stats["annexations"] += 1
                    print(
                        f"  [併合] tick={cur_tick}: {anx['from_faction_name']} が "
                        f"{anx['to_faction_name']} へ全領土割譲（併合）されました"
                    )
            if cession_request_prob > 0.0 and rng.random() < cession_request_prob:
                creq = run_cession_request(
                    client,
                    admin_cookies,
                    rng,
                    cession_hints=latest_cession_hints,
                    adjacent_pairs=latest_adjacent_pairs,
                    faction_max_members=faction_max_members,
                    verbose=verbose,
                )
                if creq is not None:
                    mode_label = "併合" if creq["mode"] == "all" else "部分割譲"
                    if creq.get("expired"):
                        stats["cession_requests_expired"] += 1
                        print(
                            f"  [{mode_label}要求失効] tick={cur_tick}: {creq['target_name']} への "
                            f"{creq['requester_name']} の要求は失効しました"
                        )
                    elif creq["accepted"]:
                        stats["cession_requests_accepted"] += 1
                        print(
                            f"  [{mode_label}要求受諾] tick={cur_tick}: {creq['target_name']} が "
                            f"{creq['requester_name']} の要求を受諾しました ({creq['cell_count']} マス)"
                        )
                    else:
                        stats["cession_requests_rejected"] += 1
                        pair = [int(creq["requester_fid"]), int(creq["target_fid"])]
                        if pair not in pending_war_grudges:
                            pending_war_grudges.append(pair)
                        print(
                            f"  [{mode_label}要求却下] tick={cur_tick}: {creq['target_name']} が "
                            f"{creq['requester_name']} の要求を却下しました"
                        )
            if unaffiliated_prob > 0.0 and rng.random() < unaffiliated_prob:
                uact = run_unaffiliated(
                    client,
                    admin_cookies,
                    rng,
                    unclaimed_land_hints=latest_unclaimed_land_hints,
                    faction_max_members=faction_max_members,
                    verbose=verbose,
                )
                if uact is not None:
                    if uact["action"] == "create":
                        stats["factions_founded"] += 1
                        print(
                            f"  [建国] tick={cur_tick}: 無所属の {uact['username']} が "
                            f"{uact['faction_name']} を建国しました"
                        )
                    else:
                        stats["unaffiliated_joins"] += 1
                        print(
                            f"  [参加] tick={cur_tick}: 無所属の {uact['username']} が "
                            f"{uact['faction_name']} に参加しました"
                        )
            if transfer_prob > 0.0 and rng.random() < transfer_prob:
                tr = run_transfer(
                    client,
                    admin_cookies,
                    rng,
                    faction_max_members=faction_max_members,
                    verbose=verbose,
                )
                if tr is not None:
                    if tr.get("stranded"):
                        stats["member_transfers_stranded"] += 1
                        print(
                            f"  [移籍失敗・無所属化] tick={cur_tick}: {tr['username']} が "
                            f"{tr['old_faction_name']} を脱退後 {tr['new_faction_name']} への加入を確認できませんでした"
                        )
                    else:
                        stats["member_transfers"] += 1
                        print(
                            f"  [移籍] tick={cur_tick}: {tr['username']} が "
                            f"{tr['old_faction_name']} から {tr['new_faction_name']} へ移籍しました"
                        )
            if vice_leader_prob > 0.0 and rng.random() < vice_leader_prob:
                vp = run_vice_leader(
                    client,
                    admin_cookies,
                    rng,
                    verbose=verbose,
                )
                if vp is not None:
                    stats["vice_promotions"] += 1
                    print(
                        f"  [副リーダー任命] tick={cur_tick}: {vp['faction_name']} で "
                        f"{vp['username']} が副リーダーに任命されました"
                    )

        if (
            not (bot_enabled and bot_mode == "full")
            and rng is not None
            and diplomacy_interval > 0
            and advanced > 0
            and advanced % diplomacy_interval == 0
        ):
            if ally_join_prob > 0.0 and rng.random() < ally_join_prob:
                joined = run_ally_join(client, admin_cookies, rng, verbose=verbose)
                if joined is not None:
                    stats["ally_joins"] += 1
                    print(
                        f"  [途中参戦] tick={cur_tick}: {joined['faction_name']} が "
                        f"戦役#{joined['war_id']} の侵略側に参戦しました"
                    )
            if ceasefire_prob > 0.0 and rng.random() < ceasefire_prob:
                cf = run_ceasefire(client, admin_cookies, rng, verbose=verbose)
                if cf is not None:
                    stats["ceasefires"] += 1
                    print(
                        f"  [停戦] tick={cur_tick}: {cf['faction_a']} と {cf['faction_b']} が停戦を受諾しました"
                    )
            if alliance_prob > 0.0 and rng.random() < alliance_prob:
                al = run_alliance(
                    client,
                    admin_cookies,
                    rng,
                    max_alliances=max_alliances,
                    verbose=verbose,
                )
                if al is not None:
                    stats["alliances_formed"] += 1
                    print(
                        f"  [同盟結成] tick={cur_tick}: {al['alliance_name']} ({', '.join(al['members'])}) が結成されました"
                    )

        if advanced % 100 == 0 or advanced == target_ticks or cur_tick >= max_ticks:
            elapsed = time.monotonic() - started_at
            extras: list[str] = []
            if bot_enabled:
                extras.append(f"戦術={stats['tactical_actions']}")
                if stats["developments"] > 0:
                    extras.append(f"開発={stats['developments']}")
                if stats["ap_refills"] > 0:
                    extras.append(f"AP均等配布={stats['ap_refills']}")
                extras.append(f"宣戦={stats['wars_declared']}")
            if secession_prob > 0.0:
                extras.append(f"分離独立={stats['secessions']}")
            if ally_join_prob > 0.0 or (bot_enabled and bot_mode == "full"):
                extras.append(f"途中参戦={stats['ally_joins']}")
            if ceasefire_prob > 0.0 or (bot_enabled and bot_mode == "full"):
                extras.append(f"停戦={stats['ceasefires']}")
                if bot_enabled and bot_mode == "full":
                    extras.append(f"停戦拒否={stats['ceasefires_rejected']}")
            if alliance_prob > 0.0 or (bot_enabled and bot_mode == "full"):
                extras.append(f"新規同盟={stats['alliances_formed']}")
            if bot_enabled and bot_mode == "full":
                extras.append(f"同盟参加={stats['alliances_joined']}")
                extras.append(f"同盟離反={stats['alliances_left']}")
                extras.append(f"盟主委譲={stats['alliances_transferred']}")
                extras.append(f"同盟除名={stats['alliances_kicked']}")
                extras.append(f"保護国={stats['protectorates_formed']}")
                extras.append(f"保護解除={stats['protectorates_released']}")
                extras.append(f"独立戦={stats['protectorate_revolts']}")
            if cession_prob > 0.0:
                extras.append(f"部分割譲={stats['cessions']}")
            if annex_prob > 0.0:
                extras.append(f"併合={stats['annexations']}")
            if cession_request_prob > 0.0:
                extras.append(f"要求受諾={stats['cession_requests_accepted']}")
                extras.append(f"要求却下={stats['cession_requests_rejected']}")
                if stats["cession_requests_expired"] > 0:
                    extras.append(f"要求失効={stats['cession_requests_expired']}")
            if unaffiliated_prob > 0.0:
                extras.append(f"建国={stats['factions_founded']}")
                extras.append(f"無所属参加={stats['unaffiliated_joins']}")
            if transfer_prob > 0.0:
                extras.append(f"移籍={stats['member_transfers']}")
            if vice_leader_prob > 0.0:
                extras.append(f"副任命={stats['vice_promotions']}")
            extra_str = (", " + ", ".join(extras)) if extras else ""
            print(
                f"  tick 進捗: {advanced}/{target_ticks} "
                f"(現在 tick={cur_tick}/{max_ticks}, 経過 {elapsed:.1f}s{extra_str})"
            )
        if advanced < target_ticks and cur_tick < max_ticks:
            elapsed_step = time.monotonic() - loop_start
            sleep_time = tick_interval_secs - elapsed_step
            if sleep_time > 0:
                time.sleep(sleep_time)
    if carryover_state is not None:
        carryover_state["season_id"] = season_id
        carryover_state["entity_gen"] = entity_gen
        carryover_state["pending_war_grudges"] = list(pending_war_grudges)
        carryover_state["latest_cession_hints"] = list(latest_cession_hints)
        carryover_state["latest_adjacent_pairs"] = list(latest_adjacent_pairs)
        carryover_state["latest_unclaimed_land_hints"] = list(latest_unclaimed_land_hints)
    return cur_tick


def _has_any_live_automation(
    *,
    bot_enabled: bool,
    secession_prob: float,
    secession_interval: int,
    ally_join_prob: float,
    ceasefire_prob: float,
    alliance_prob: float,
    cession_prob: float,
    annex_prob: float,
    cession_request_prob: float,
    unaffiliated_prob: float,
    transfer_prob: float,
    vice_leader_prob: float,
    diplomacy_interval: int,
) -> bool:
    """自然進行中に定期実行する Bot / イベントが 1 つ以上有効かを返す。"""
    if bot_enabled:
        return True
    if secession_prob > 0.0 and secession_interval > 0:
        return True
    if diplomacy_interval > 0 and any(
        p > 0.0
        for p in (
            ally_join_prob,
            ceasefire_prob,
            alliance_prob,
            cession_prob,
            annex_prob,
            cession_request_prob,
            unaffiliated_prob,
            transfer_prob,
            vice_leader_prob,
        )
    ):
        return True
    return False


def run_live_bot_loop(
    server: ManagedServer,
    client: HttpClient,
    admin_cookies: dict[str, str],
    *,
    season_id: int,
    entity_gen: str,
    cur_tick: int,
    max_ticks: int,
    rng: random.Random | None = None,
    secession_prob: float = 0.0,
    secession_interval: int = 50,
    ally_join_prob: float = 0.0,
    ceasefire_prob: float = 0.0,
    alliance_prob: float = 0.0,
    cession_prob: float = 0.0,
    annex_prob: float = 0.0,
    cession_request_prob: float = 0.0,
    unaffiliated_prob: float = 0.0,
    transfer_prob: float = 0.0,
    vice_leader_prob: float = 0.0,
    diplomacy_interval: int = 50,
    max_alliances: int | None = None,
    faction_max_members: int = 0,
    verbose: bool = False,
    event_stats: dict[str, int] | None = None,
    bot_enabled: bool = False,
    bot_interval: int = 5,
    bot_mode: str = "off",
    admin_id: str | None = None,
    admin_pass: str | None = None,
    initial_state: dict[str, Any] | None = None,
    poll_interval_secs: float = 0.5,
    max_polls: int | None = None,
    relogin_fn: Callable[[HttpClient, str, str], dict[str, str]] | None = None,
    secession_fn: Callable[..., dict[str, Any] | None] | None = None,
    ally_join_fn: Callable[..., dict[str, Any] | None] | None = None,
    ceasefire_fn: Callable[..., dict[str, Any] | None] | None = None,
    alliance_fn: Callable[..., dict[str, Any] | None] | None = None,
    cession_fn: Callable[..., dict[str, Any] | None] | None = None,
    annexation_fn: Callable[..., dict[str, Any] | None] | None = None,
    cession_request_fn: Callable[..., dict[str, Any] | None] | None = None,
    unaffiliated_fn: Callable[..., dict[str, Any] | None] | None = None,
    transfer_fn: Callable[..., dict[str, Any] | None] | None = None,
    vice_leader_fn: Callable[..., dict[str, Any] | None] | None = None,
) -> int:
    """
    サーバー待受中、ゲームの自然進行（tick 増加）を監視して Bot ステップとイベントを継続実行する。
    `max_polls` はテスト用の終了上限（通常運用では None）。
    """
    assert server.proc is not None
    if not _has_any_live_automation(
        bot_enabled=bot_enabled,
        secession_prob=secession_prob,
        secession_interval=secession_interval,
        ally_join_prob=ally_join_prob,
        ceasefire_prob=ceasefire_prob,
        alliance_prob=alliance_prob,
        cession_prob=cession_prob,
        annex_prob=annex_prob,
        cession_request_prob=cession_request_prob,
        unaffiliated_prob=unaffiliated_prob,
        transfer_prob=transfer_prob,
        vice_leader_prob=vice_leader_prob,
        diplomacy_interval=diplomacy_interval,
    ):
        return _wait_for_server_exit(server.proc)

    run_secession = secession_fn or try_random_secession
    run_ally_join = ally_join_fn or try_random_ally_join
    run_ceasefire = ceasefire_fn or try_random_ceasefire
    run_alliance = alliance_fn or try_random_alliance
    run_cession = cession_fn or try_random_cession
    run_annexation = annexation_fn or try_random_annexation
    run_cession_request = cession_request_fn or try_random_cession_request
    run_unaffiliated = unaffiliated_fn or try_random_unaffiliated_action
    run_transfer = transfer_fn or try_random_member_transfer
    run_vice_leader = vice_leader_fn or try_random_vice_leader_promotion

    stats = event_stats if event_stats is not None else {}
    for key in (
        "secessions",
        "wars_declared",
        "ally_joins",
        "ceasefires",
        "ceasefires_rejected",
        "alliances_formed",
        "alliances_joined",
        "alliances_left",
        "alliances_transferred",
        "alliances_kicked",
        "protectorates_formed",
        "protectorates_released",
        "protectorate_revolts",
        "cessions",
        "annexations",
        "cession_requests_accepted",
        "cession_requests_rejected",
        "cession_requests_expired",
        "factions_founded",
        "unaffiliated_joins",
        "member_transfers",
        "member_transfers_stranded",
        "vice_promotions",
        "tactical_actions",
        "developments",
        "ap_refills",
    ):
        stats.setdefault(key, 0)

    latest_cession_hints: list[dict[str, Any]] = []
    latest_adjacent_pairs: list[list[int]] = []
    latest_unclaimed_land_hints: list[list[int]] = []
    pending_war_grudges: list[list[int]] = []
    if (
        initial_state is not None
        and initial_state.get("season_id") == season_id
        and initial_state.get("entity_gen") == entity_gen
    ):
        latest_cession_hints = list(initial_state.get("latest_cession_hints") or [])
        latest_adjacent_pairs = list(initial_state.get("latest_adjacent_pairs") or [])
        latest_unclaimed_land_hints = list(initial_state.get("latest_unclaimed_land_hints") or [])
        pending_war_grudges = list(initial_state.get("pending_war_grudges") or [])

    do_relogin = relogin_fn or admin_login

    def _safe_run_event(label: str, fn: Callable[..., dict[str, Any] | None], *a: Any, **kw: Any) -> dict[str, Any] | None:
        try:
            return fn(*a, **kw)
        except (ApiError, RuntimeError) as e:
            print(f"  [{label}] 自然進行イベントをスキップしました: {e}")
            return None

    print(
        f"[自然進行] tick 監視ループを開始します "
        f"(現在 tick={cur_tick}/{max_ticks}, bot={'ON' if bot_enabled else 'OFF'}, poll={poll_interval_secs:.1f}s)"
    )

    last_tick = cur_tick
    cur_season_id = season_id
    cur_entity_gen = entity_gen
    cur_max_ticks = max_ticks
    cur_cookies = dict(admin_cookies)
    auth_failures = 0
    polls = 0

    while True:
        rc = server.proc.poll()
        if rc is not None:
            return rc
        if max_polls is not None and polls >= max_polls:
            return 0
        polls += 1

        try:
            next_sid, next_gen, next_tick, next_max = fetch_admin_board_state(
                client, cur_cookies
            )
            auth_failures = 0
        except ApiError as e:
            if e.status == 401:
                if admin_id is not None and admin_pass is not None:
                    try:
                        cur_cookies = do_relogin(client, admin_id, admin_pass)
                        auth_failures = 0
                        next_sid, next_gen, next_tick, next_max = fetch_admin_board_state(
                            client, cur_cookies
                        )
                        print("  [自然進行] 管理者セッション期限切れを再認証で回復しました。")
                    except (ApiError, RuntimeError) as relogin_err:
                        auth_failures += 1
                        backoff = min(30.0, max(poll_interval_secs, 0.5) * (2 ** min(auth_failures, 6)))
                        print(
                            f"  [自然進行] 管理者再認証に失敗しました (backoff={backoff:.1f}s): {relogin_err}"
                        )
                        time.sleep(backoff)
                        continue
                else:
                    auth_failures += 1
                    backoff = min(30.0, max(poll_interval_secs, 0.5) * (2 ** min(auth_failures, 6)))
                    print(
                        f"  [自然進行] 管理者セッション期限切れ (401)、資格情報未指定のため待機 (backoff={backoff:.1f}s)"
                    )
                    time.sleep(backoff)
                    continue
            else:
                if verbose:
                    print(f"  [自然進行デバッグ] 状態取得スキップ: {e}")
                time.sleep(poll_interval_secs)
                continue
        except RuntimeError as e:
            if verbose:
                print(f"  [自然進行デバッグ] 状態取得スキップ: {e}")
            time.sleep(poll_interval_secs)
            continue

        if next_sid != cur_season_id or next_gen != cur_entity_gen:
            if verbose:
                print(
                    f"  [自然進行] 盤面/シーズン変更を検知しました "
                    f"({cur_season_id}/{cur_entity_gen} -> {next_sid}/{next_gen})"
                )
            cur_season_id = next_sid
            cur_entity_gen = next_gen
            cur_max_ticks = next_max
            last_tick = next_tick
            latest_cession_hints.clear()
            latest_adjacent_pairs.clear()
            latest_unclaimed_land_hints.clear()
            pending_war_grudges.clear()
            time.sleep(poll_interval_secs)
            continue

        cur_max_ticks = next_max
        if next_tick > last_tick:
            crossed = range(last_tick + 1, next_tick + 1)
            last_tick = next_tick
            cycle_gen = cur_entity_gen
            cycle_aborted_for_gen = False
            if next_tick < cur_max_ticks:
                if bot_enabled and bot_interval > 0 and any(t % bot_interval == 0 for t in crossed):
                    try:
                        step_payload: dict[str, Any] = {
                            "expected_season_id": cur_season_id,
                            "entity_generation": cycle_gen,
                            "expected_tick_number": next_tick,
                        }
                        if pending_war_grudges:
                            step_payload["war_grudges"] = list(pending_war_grudges)
                        bot_res, _ = client.request(
                            "POST",
                            "/api/admin/debug/bot/step",
                            payload=step_payload,
                            cookies=cur_cookies,
                            retry_network_errors=False,
                        )
                        rep = (bot_res or {}).get("report") or {}
                        if bool(rep.get("diplomacy_ran", False)):
                            pending_war_grudges.clear()
                        if "cession_hints" in rep:
                            latest_cession_hints = list(rep.get("cession_hints") or [])
                        latest_adjacent_pairs = list(rep.get("adjacent_pairs") or [])
                        latest_unclaimed_land_hints = list(rep.get("unclaimed_land_hints") or [])
                        strat = rep.get("strategy") or {}
                        tactics = rep.get("tactics") or {}
                        stats["tactical_actions"] += int(rep.get("tactical_actions", 0))
                        stats["developments"] += int(tactics.get("developments", 0))
                        stats["ap_refills"] += int(strat.get("ap_refills_triggered", 0))
                        stats["wars_declared"] += int(strat.get("wars_declared", 0))
                        stats["ally_joins"] += int(strat.get("ally_joins", 0))
                        stats["ceasefires"] += int(strat.get("ceasefires_scheduled", 0)) + int(
                            strat.get("campaign_ceasefires_scheduled", 0)
                        )
                        stats["ceasefires_rejected"] += int(strat.get("ceasefires_rejected", 0))
                        stats["alliances_formed"] += int(strat.get("alliances_formed", 0))
                        stats["alliances_joined"] += int(strat.get("alliances_joined", 0))
                        stats["alliances_left"] += int(strat.get("alliances_left", 0))
                        stats["alliances_transferred"] += int(strat.get("alliances_transferred", 0))
                        stats["alliances_kicked"] += int(strat.get("alliances_kicked", 0))
                        stats["protectorates_formed"] += int(strat.get("protectorates_formed", 0))
                        stats["protectorates_released"] += int(
                            strat.get("protectorates_released", 0)
                        )
                        stats["protectorate_revolts"] += int(strat.get("protectorate_revolts", 0))
                    except ApiError as e:
                        if e.status == 409:
                            cycle_aborted_for_gen = True
                            latest_cession_hints.clear()
                            latest_adjacent_pairs.clear()
                            latest_unclaimed_land_hints.clear()
                            pending_war_grudges.clear()
                        print(f"  [Bot] 自然進行 step をスキップしました: {e}")
                    except RuntimeError as e:
                        print(f"  [Bot] 自然進行 step をスキップしました: {e}")

                if (
                    not cycle_aborted_for_gen
                    and rng is not None
                    and secession_prob > 0.0
                    and secession_interval > 0
                    and any(t % secession_interval == 0 for t in crossed)
                    and rng.random() < secession_prob
                ):
                    seceded = _safe_run_event(
                        "分離独立",
                        run_secession,
                        client,
                        cur_cookies,
                        rng,
                        expected_entity_gen=cycle_gen,
                        verbose=verbose,
                    )
                    if seceded is not None:
                        stats["secessions"] += 1
                        print(
                            f"  [分離独立] tick={next_tick}: {seceded['username']} が "
                            f"{seceded['old_faction_name']} から {seceded['new_faction_name']} として分離独立しました"
                        )

                if (
                    not cycle_aborted_for_gen
                    and rng is not None
                    and diplomacy_interval > 0
                    and any(t % diplomacy_interval == 0 for t in crossed)
                ):
                    if cession_prob > 0.0 and rng.random() < cession_prob:
                        ces = _safe_run_event(
                            "部分割譲",
                            run_cession,
                            client,
                            cur_cookies,
                            rng,
                            cession_hints=latest_cession_hints,
                            expected_entity_gen=cycle_gen,
                            verbose=verbose,
                        )
                        if ces is not None:
                            stats["cessions"] += 1
                            print(
                                f"  [部分割譲] tick={next_tick}: {ces['from_faction_name']} が "
                                f"{ces['to_faction_name']} へ {ces['cell_count']} マスを割譲しました"
                            )
                    if annex_prob > 0.0 and rng.random() < annex_prob:
                        anx = _safe_run_event(
                            "併合",
                            run_annexation,
                            client,
                            cur_cookies,
                            rng,
                            cession_hints=latest_cession_hints,
                            adjacent_pairs=latest_adjacent_pairs,
                            faction_max_members=faction_max_members,
                            expected_entity_gen=cycle_gen,
                            verbose=verbose,
                        )
                        if anx is not None:
                            stats["annexations"] += 1
                            print(
                                f"  [併合] tick={next_tick}: {anx['from_faction_name']} が "
                                f"{anx['to_faction_name']} へ全領土割譲（併合）されました"
                            )
                    if cession_request_prob > 0.0 and rng.random() < cession_request_prob:
                        creq = _safe_run_event(
                            "割譲要求",
                            run_cession_request,
                            client,
                            cur_cookies,
                            rng,
                            cession_hints=latest_cession_hints,
                            adjacent_pairs=latest_adjacent_pairs,
                            faction_max_members=faction_max_members,
                            expected_entity_gen=cycle_gen,
                            verbose=verbose,
                        )
                        if creq is not None:
                            mode_label = "併合" if creq["mode"] == "all" else "部分割譲"
                            if creq.get("expired"):
                                stats["cession_requests_expired"] += 1
                            elif creq["accepted"]:
                                stats["cession_requests_accepted"] += 1
                                print(
                                    f"  [{mode_label}要求受諾] tick={next_tick}: {creq['target_name']} が "
                                    f"{creq['requester_name']} の要求を受諾しました ({creq['cell_count']} マス)"
                                )
                            else:
                                stats["cession_requests_rejected"] += 1
                                pair = [int(creq["requester_fid"]), int(creq["target_fid"])]
                                if pair not in pending_war_grudges:
                                    pending_war_grudges.append(pair)
                                print(
                                    f"  [{mode_label}要求却下] tick={next_tick}: {creq['target_name']} が "
                                    f"{creq['requester_name']} の要求を却下しました"
                                )
                    if unaffiliated_prob > 0.0 and rng.random() < unaffiliated_prob:
                        uact = _safe_run_event(
                            "無所属",
                            run_unaffiliated,
                            client,
                            cur_cookies,
                            rng,
                            unclaimed_land_hints=latest_unclaimed_land_hints,
                            faction_max_members=faction_max_members,
                            expected_entity_gen=cycle_gen,
                            verbose=verbose,
                        )
                        if uact is not None:
                            if uact["action"] == "create":
                                stats["factions_founded"] += 1
                                print(
                                    f"  [建国] tick={next_tick}: 無所属の {uact['username']} が "
                                    f"{uact['faction_name']} を建国しました"
                                )
                            else:
                                stats["unaffiliated_joins"] += 1
                                print(
                                    f"  [参加] tick={next_tick}: 無所属の {uact['username']} が "
                                    f"{uact['faction_name']} に参加しました"
                                )
                    if transfer_prob > 0.0 and rng.random() < transfer_prob:
                        tr = _safe_run_event(
                            "移籍",
                            run_transfer,
                            client,
                            cur_cookies,
                            rng,
                            faction_max_members=faction_max_members,
                            expected_entity_gen=cycle_gen,
                            verbose=verbose,
                        )
                        if tr is not None:
                            if tr.get("stranded"):
                                stats["member_transfers_stranded"] += 1
                            else:
                                stats["member_transfers"] += 1
                                print(
                                    f"  [移籍] tick={next_tick}: {tr['username']} が "
                                    f"{tr['old_faction_name']} から {tr['new_faction_name']} へ移籍しました"
                                )
                    if vice_leader_prob > 0.0 and rng.random() < vice_leader_prob:
                        vp = _safe_run_event(
                            "副リーダー任命",
                            run_vice_leader,
                            client,
                            cur_cookies,
                            rng,
                            expected_entity_gen=cycle_gen,
                            verbose=verbose,
                        )
                        if vp is not None:
                            stats["vice_promotions"] += 1
                            print(
                                f"  [副リーダー任命] tick={next_tick}: {vp['faction_name']} で "
                                f"{vp['username']} が副リーダーに任命されました"
                            )

                    if not (bot_enabled and bot_mode == "full"):
                        if ally_join_prob > 0.0 and rng.random() < ally_join_prob:
                            joined = _safe_run_event(
                                "途中参戦",
                                run_ally_join,
                                client,
                                cur_cookies,
                                rng,
                                expected_entity_gen=cycle_gen,
                                verbose=verbose,
                            )
                            if joined is not None:
                                stats["ally_joins"] += 1
                                print(
                                    f"  [途中参戦] tick={next_tick}: {joined['faction_name']} が "
                                    f"戦役#{joined['war_id']} の侵略側に参戦しました"
                                )
                        if ceasefire_prob > 0.0 and rng.random() < ceasefire_prob:
                            cf = _safe_run_event(
                                "停戦",
                                run_ceasefire,
                                client,
                                cur_cookies,
                                rng,
                                expected_entity_gen=cycle_gen,
                                verbose=verbose,
                            )
                            if cf is not None:
                                stats["ceasefires"] += 1
                                print(
                                    f"  [停戦] tick={next_tick}: {cf['faction_a']} と {cf['faction_b']} が停戦を受諾しました"
                                )
                        if alliance_prob > 0.0 and rng.random() < alliance_prob:
                            al = _safe_run_event(
                                "同盟結成",
                                run_alliance,
                                client,
                                cur_cookies,
                                rng,
                                max_alliances=max_alliances,
                                expected_entity_gen=cycle_gen,
                                verbose=verbose,
                            )
                            if al is not None:
                                stats["alliances_formed"] += 1
                                print(
                                    f"  [同盟結成] tick={next_tick}: {al['alliance_name']} ({', '.join(al['members'])}) が結成されました"
                                )

        time.sleep(poll_interval_secs)


def _wait_for_server_exit(proc: Any, poll_interval_secs: float = 0.2) -> int:
    """
    Windows ではタイムアウト無しの Popen.wait() が WaitForSingleObject(INFINITE) でブロックし
    SIGINT (Ctrl+C) ハンドラが実行されないため、短いタイムアウトで待機してシグナルを受け付ける。
    """
    while True:
        try:
            return proc.wait(timeout=poll_interval_secs)
        except subprocess.TimeoutExpired:
            continue


def run_simulation(
    args: argparse.Namespace,
    *,
    populate_world_fn: Callable[..., dict[str, Any]] | None = None,
    advance_ticks_fn: Callable[..., int] | None = None,
) -> int:
    run_populate = populate_world_fn or populate_world_in_db
    run_advance = advance_ticks_fn or advance_ticks

    used_seed = args.seed if args.seed is not None else secrets.randbits(32)
    bot_seed = derive_bot_seed_u64(used_seed)
    rng = random.Random(used_seed)

    _, _, normalized_bind = validate_loopback_bind(args.bind)
    expected_base_url = f"http://{normalized_bind}"

    raw_target_db = args.db_path or make_default_target_db()
    reject_symlink_db_paths(raw_target_db, "--db-path")
    source_db = args.source_db.resolve()
    target_db = raw_target_db.resolve()

    if args.no_reset and args.db_path is None:
        raise SafetyError("--no-reset を使用する場合は再開対象の --db-path を明示指定してください。")
    if args.users < 1 or args.min_factions < 1:
        raise ValueError("--users, --min-factions は 1 以上を指定してください。")
    if args.max_factions is not None and args.max_factions < 1:
        raise ValueError("--max-factions は 1 以上を指定してください。")
    if args.max_factions is not None and args.min_factions > args.max_factions:
        raise ValueError("--min-factions は --max-factions 以下にしてください。")
    if args.min_alliances < 0:
        raise ValueError("--min-alliances は 0 以上を指定してください。")
    if args.max_alliances is not None and args.max_alliances < 0:
        raise ValueError("--max-alliances は 0 以上を指定してください。")
    if args.max_alliances is not None and args.min_alliances > args.max_alliances:
        raise ValueError("--min-alliances は --max-alliances 以下にしてください。")
    if args.min_wars is not None and args.min_wars < 0:
        raise ValueError("--min-wars は 0 以上を指定してください。")
    if args.max_wars is not None and args.max_wars < 0:
        raise ValueError("--max-wars は 0 以上を指定してください。")
    if args.min_wars is not None and args.max_wars is not None and args.min_wars > args.max_wars:
        raise ValueError("--min-wars は --max-wars 以下にしてください。")
    effective_probs = resolve_effective_probs(args)
    bot_mode = getattr(args, "bot_mode", "off")
    if bot_mode != "full":
        for opt_name, attr_name in (
            ("--alliance-join-prob", "alliance_join_prob"),
            ("--alliance-leave-prob", "alliance_leave_prob"),
            ("--alliance-manage-prob", "alliance_manage_prob"),
            ("--protectorate-prob", "protectorate_prob"),
            ("--protectorate-release-prob", "protectorate_release_prob"),
        ):
            raw_val = getattr(args, attr_name, None)
            if raw_val is not None and float(raw_val) > 0.0:
                raise ValueError(
                    f"{opt_name} は --bot-mode full 限定です (現在の --bot-mode={bot_mode})。"
                    "無効化する場合は 0 を指定するか、--bot-mode full を使用してください。"
                )
    for opt_name, val in (
        ("--attacker-ally-join-prob", args.attacker_ally_join_prob),
        ("--secession-prob", effective_probs["secession_prob"]),
        ("--ally-join-prob", effective_probs["ally_join_prob"]),
        ("--ceasefire-prob", effective_probs["ceasefire_prob"]),
        ("--alliance-prob", effective_probs["alliance_prob"]),
        ("--alliance-join-prob", effective_probs["alliance_join_prob"]),
        ("--alliance-leave-prob", effective_probs["alliance_leave_prob"]),
        ("--alliance-manage-prob", effective_probs["alliance_manage_prob"]),
        ("--protectorate-prob", effective_probs["protectorate_prob"]),
        ("--protectorate-release-prob", effective_probs["protectorate_release_prob"]),
        ("--cession-prob", effective_probs["cession_prob"]),
        ("--annex-prob", effective_probs["annex_prob"]),
        ("--cession-request-prob", effective_probs["cession_request_prob"]),
        ("--unaffiliated-prob", effective_probs["unaffiliated_prob"]),
        ("--transfer-prob", effective_probs["transfer_prob"]),
        ("--vice-leader-prob", effective_probs["vice_leader_prob"]),
    ):
        if not (0.0 <= val <= 1.0):
            raise ValueError(f"{opt_name} は 0.0 から 1.0 の範囲で指定してください。")
    if args.secession_interval < 0:
        raise ValueError("--secession-interval は 0 以上を指定してください。")
    if args.diplomacy_interval < 0:
        raise ValueError("--diplomacy-interval は 0 以上を指定してください。")
    if getattr(args, "bot_interval", 5) < 1:
        raise ValueError("--bot-interval は 1 以上を指定してください。")
    if getattr(args, "bot_budget_ms", 30) < 1:
        raise ValueError("--bot-budget-ms は 1 以上を指定してください。")
    if args.ticks < 0:
        raise ValueError("--ticks は 0 以上を指定してください。")
    tick_interval = float(getattr(args, "tick_interval", 2.0))
    if not math.isfinite(tick_interval) or tick_interval < 0.0:
        raise ValueError("--tick-interval は 0 以上の有限数値を指定してください。")

    static_dir = args.static_dir
    if static_dir is None:
        candidate_dist = REPO_ROOT / "client" / "dist"
        if candidate_dist.is_dir():
            static_dir = candidate_dist
    backup_dir = target_db.parent / "debug-sim-backups"

    with InstanceLock(lock_path_for(target_db)):
        validate_db_target(
            source_db,
            target_db,
            reset=args.reset,
            no_reset=args.no_reset,
            raw_target_db=raw_target_db,
        )

        server_bin = resolve_server_binary(args.server_bin, auto_build=not args.no_build)
        server_cmd = build_server_command(server_bin)
        server_env = build_server_env(
            db_path=target_db,
            bind_addr=normalized_bind,
            admin_id=args.admin_id,
            admin_pass=args.admin_pass,
            static_dir=static_dir,
            backup_dir=backup_dir,
        )

        active_server: ManagedServer | None = None
        prev_sigint = signal.getsignal(signal.SIGINT)
        prev_sigterm = signal.getsignal(signal.SIGTERM) if hasattr(signal, "SIGTERM") else None

        def handle_signal(signum: int, _frame: Any) -> None:
            print(f"\n[終了] シグナル ({signum}) を受信したため子サーバーを安全に停止します...")
            raise KeyboardInterrupt(f"signal {signum}")

        signal.signal(signal.SIGINT, handle_signal)
        if hasattr(signal, "SIGTERM"):
            signal.signal(signal.SIGTERM, handle_signal)

        try:
            if args.no_reset:
                print(f"[resume] 管理下 DB を非破壊で再開します: {target_db}")
                resume_faction_max_members = _read_resume_faction_max_members(target_db)
                backup_dir.mkdir(parents=True, exist_ok=True)
                active_server = ManagedServer(
                    server_cmd,
                    cwd=REPO_ROOT / "server",
                    env=server_env,
                    expected_base_url=expected_base_url,
                    stop_timeout_secs=args.stop_timeout,
                    startup_timeout_secs=args.startup_timeout,
                )
                active_server.start()
                client = HttpClient(active_server.actual_base_url or expected_base_url)
                active_server.ensure_alive()
                admin_cookies = admin_login(client, args.admin_id, args.admin_pass)
                season_id, entity_gen, cur_tick, max_ticks = fetch_admin_board_state(
                    client, admin_cookies
                )
                target_ticks = args.ticks
                if max_ticks > 0 and target_ticks > max_ticks - cur_tick:
                    target_ticks = max(0, max_ticks - cur_tick)
                    print(
                        f"  [注意] --ticks {args.ticks} は残り上限 ({max_ticks - cur_tick}) を超えるため "
                        f"{target_ticks} にクランプします。"
                    )
                bot_enabled = configure_server_bot(
                    client,
                    admin_cookies,
                    args,
                    used_seed,
                    effective_probs=effective_probs,
                    bot_seed=bot_seed,
                )
                event_stats: dict[str, int] = {}
                carryover_state: dict[str, Any] = {}
                cur_tick = run_advance(
                    active_server,
                    client,
                    admin_cookies,
                    target_ticks=target_ticks,
                    season_id=season_id,
                    entity_gen=entity_gen,
                    cur_tick=cur_tick,
                    max_ticks=max_ticks,
                    tick_interval_secs=tick_interval,
                    rng=rng,
                    secession_prob=effective_probs["secession_prob"],
                    secession_interval=args.secession_interval,
                    ally_join_prob=effective_probs["ally_join_prob"],
                    ceasefire_prob=effective_probs["ceasefire_prob"],
                    alliance_prob=effective_probs["alliance_prob"],
                    cession_prob=effective_probs["cession_prob"],
                    annex_prob=effective_probs["annex_prob"],
                    cession_request_prob=effective_probs["cession_request_prob"],
                    unaffiliated_prob=effective_probs["unaffiliated_prob"],
                    transfer_prob=effective_probs["transfer_prob"],
                    vice_leader_prob=effective_probs["vice_leader_prob"],
                    diplomacy_interval=args.diplomacy_interval,
                    max_alliances=args.max_alliances,
                    faction_max_members=resume_faction_max_members,
                    verbose=args.verbose,
                    event_stats=event_stats,
                    bot_enabled=bot_enabled,
                    bot_interval=getattr(args, "bot_interval", 5),
                    bot_mode=getattr(args, "bot_mode", "off"),
                    carryover_state=carryover_state,
                )
                live_faction_max_members = resume_faction_max_members
                print("\n=== シミュレーション再開完了 ===")
                print(f"URL:        {active_server.actual_base_url}")
                print(f"DB:         {target_db}")
                print(f"管理者ID:   {args.admin_id}")
                print(f"シード値:   {used_seed}")
                print(f"現在 tick:  {cur_tick}/{max_ticks}")
                print(format_event_stats(event_stats))
            else:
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
                    print(
                        f"  [注意] --ticks {target_ticks} は max_ticks ({max_ticks_rule}) を超えるため "
                        f"{max_ticks_rule} にクランプします。"
                    )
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

                if args.min_alliances > 0:
                    if 0 < alliance_max_members < 2:
                        raise ValueError(
                            f"同盟加盟上限 ({alliance_max_members}) のため "
                            f"--min-alliances {args.min_alliances} を満たせません。"
                        )
                    auto_max_factions_check = max(args.min_factions, args.users // 3)
                    check_upper = (
                        min(args.users, auto_max_factions_check)
                        if args.max_factions is None
                        else min(args.max_factions, args.users)
                    )
                    if check_upper < args.min_alliances * 2:
                        raise ValueError(
                            f"勢力数上限 ({check_upper}) では最低 {args.min_alliances} 同盟 "
                            f"(必要勢力数: {args.min_alliances * 2}) を結成できません。"
                        )

                marker_existed_before = marker_path_for(target_db).exists()
                backup_dir_existed_before = backup_dir.exists()
                target_db.parent.mkdir(parents=True, exist_ok=True)
                backup_dir.mkdir(parents=True, exist_ok=True)
                backup_dir_created_fresh = not backup_dir_existed_before
                if args.reset:
                    remove_db_files_safely(target_db)
                write_managed_marker(target_db)
                marker_created_fresh = not marker_existed_before

                print(
                    f"[2/6] デバッグモードでサーバーを起動します: {expected_base_url} (db={target_db})"
                )
                active_server = ManagedServer(
                    server_cmd,
                    cwd=REPO_ROOT / "server",
                    env=server_env,
                    expected_base_url=expected_base_url,
                    stop_timeout_secs=args.stop_timeout,
                    startup_timeout_secs=args.startup_timeout,
                )
                try:
                    active_server.start()
                except BaseException:
                    child_stopped = False
                    try:
                        stop_outcome = active_server.stop_gracefully()
                        child_stopped = (
                            stop_outcome is not None
                            and (
                                active_server.proc is None
                                or (
                                    stop_outcome.returncode is not None
                                    and active_server.proc.poll() is not None
                                )
                            )
                        )
                    except Exception as stop_exc:
                        print(
                            f"[警告] 起動失敗後の子サーバー停止確認に失敗したため管理マーカーを保持します: {stop_exc}"
                        )
                    if marker_created_fresh:
                        if not child_stopped:
                            print(
                                f"[警告] 子サーバーの停止を確認できなかったため DB・管理マーカーを保持します: {target_db}"
                            )
                        else:
                            db_cleanup_ok = False
                            try:
                                remove_db_files_safely(target_db)
                                remaining = existing_db_files(target_db)
                                if remaining:
                                    print(
                                        "[警告] DB 関連ファイルの削除が完了していないため管理マーカーを保持します: "
                                        f"{[str(p) for p in remaining]}"
                                    )
                                else:
                                    db_cleanup_ok = True
                            except OSError as rm_exc:
                                print(
                                    f"[警告] DB 関連ファイルの削除に失敗したため管理マーカーを保持します: {rm_exc}"
                                )
                            if db_cleanup_ok:
                                with contextlib.suppress(OSError):
                                    marker_path_for(target_db).unlink(missing_ok=True)
                                if backup_dir_created_fresh:
                                    with contextlib.suppress(OSError):
                                        backup_dir.rmdir()
                    raise
                first_boot_epoch = active_server.boot_epoch
                client = HttpClient(active_server.actual_base_url or expected_base_url)
                active_server.ensure_alive()
                admin_cookies = admin_login(client, args.admin_id, args.admin_pass)

                print("[3/6] マップ・ルール設定を適用し、0 tick の開催フェーズへ切り替えます...")
                _, entity_gen, _, _ = fetch_admin_board_state(client, admin_cookies)
                client.request(
                    "POST", "/api/admin/phase",
                    payload={"phase": "active", "entity_generation": entity_gen},
                    cookies=admin_cookies,
                )
                if ap_config:
                    client.request(
                        "POST", "/api/admin/ap_config", payload=ap_config, cookies=admin_cookies
                    )
                if cost_config:
                    client.request(
                        "POST", "/api/admin/cost_config", payload=cost_config, cookies=admin_cookies
                    )
                if game_rules:
                    client.request(
                        "POST",
                        "/api/admin/rules_config",
                        payload=game_rules,
                        cookies=admin_cookies,
                    )
                client.request(
                    "POST",
                    "/api/admin/map/regenerate",
                    payload={
                        **map_params,
                        "entity_generation": entity_gen,
                        "require_empty_users": False,
                    },
                    cookies=admin_cookies,
                )
                _, entity_gen, _, _ = fetch_admin_board_state(client, admin_cookies)
                client.request(
                    "POST", "/api/admin/phase",
                    payload={"phase": "active", "entity_generation": entity_gen},
                    cookies=admin_cookies,
                )
                season_id, checked_generation, cur_tick, max_ticks = fetch_admin_board_state(
                    client, admin_cookies
                )
                if checked_generation != entity_gen:
                    raise RuntimeError("開催後に盤面世代が変更されました")
                print(f"  開始状態確認: season_id={season_id}, tick={cur_tick}/{max_ticks}")

                auto_max_factions = max(args.min_factions, args.users // 3)
                faction_upper = (
                    min(args.users, auto_max_factions)
                    if args.max_factions is None
                    else min(args.max_factions, args.users)
                )
                faction_lower = min(args.min_factions, faction_upper)
                if args.min_alliances > 0:
                    faction_lower = max(faction_lower, args.min_alliances * 2)
                faction_count = rng.randint(faction_lower, faction_upper)
                print(
                    f"[4/6] 初期中核付き {faction_count} 勢力 ({faction_lower}..={faction_upper}, seed={used_seed}) を生成し、"
                    f"{args.users} 人・同盟・戦争を構築します..."
                )
                seed_res, _ = client.request(
                    "POST",
                    "/api/admin/debug/seed_factions",
                    payload={
                        "entity_generation": entity_gen,
                        "faction_count": faction_count,
                        "members_per_faction": 1,
                        "initial_ap": initial_ap,
                        "place_initial_core": True,
                    },
                    cookies=admin_cookies,
                )
                generated_user_pass = seed_res.get(
                    "generated_password",
                    "(管理画面の代理ログインを利用してください)",
                )

                active_server.require_clean_stop()
                active_server = None

                summary = run_populate(
                    db_path=target_db,
                    season_id=season_id,
                    total_users=args.users,
                    faction_max_members=faction_max_members,
                    alliance_max_members=alliance_max_members,
                    initial_ap=initial_ap,
                    enable_auto_paint=not args.no_auto_paint,
                    rng=rng,
                    attacker_ally_join_prob=args.attacker_ally_join_prob,
                    max_alliances=args.max_alliances,
                    min_alliances=args.min_alliances,
                    min_wars=args.min_wars,
                    max_wars=args.max_wars,
                )
                print(
                    f"  勢力構成: {summary['faction_count']} 勢力 "
                    f"(構成人数={summary['member_counts']}, 無所属={summary['unassigned_count']})"
                )
                print(f"  同盟結成: {len(summary['alliances'])} 同盟")
                for a in summary["alliances"]:
                    print(
                        f"    - {a['name']} ({len(a['members'])} 勢力): {', '.join(a['members'])}"
                    )
                print(f"  戦争開戦: {len(summary['wars'])} 件")
                war_attacker_allies = summary.get("war_attacker_allies", [])
                for idx, (att_name, def_name) in enumerate(summary["wars"]):
                    allies = war_attacker_allies[idx] if idx < len(war_attacker_allies) else []
                    if allies:
                        print(f"    - {att_name} vs {def_name} (侵略側参戦: {', '.join(allies)})")
                    else:
                        print(f"    - {att_name} vs {def_name}")

                print("[5/6] サーバーを再起動して 0 tick 状態を読み込みます...")
                active_server = ManagedServer(
                    server_cmd,
                    cwd=REPO_ROOT / "server",
                    env=server_env,
                    expected_base_url=expected_base_url,
                    previous_boot_epoch=first_boot_epoch,
                    stop_timeout_secs=args.stop_timeout,
                    startup_timeout_secs=args.startup_timeout,
                )
                active_server.start()
                client = HttpClient(active_server.actual_base_url or expected_base_url)
                active_server.ensure_alive()
                admin_cookies = admin_login(client, args.admin_id, args.admin_pass)
                season_id, entity_gen, cur_tick, max_ticks = fetch_admin_board_state(
                    client, admin_cookies
                )
                print(f"  再起動確認: season_id={season_id}, tick={cur_tick}/{max_ticks}")

                bot_enabled = configure_server_bot(
                    client,
                    admin_cookies,
                    args,
                    used_seed,
                    effective_probs=effective_probs,
                    bot_seed=bot_seed,
                )
                event_stats = {}
                carryover_state = {}
                cur_tick = run_advance(
                    active_server,
                    client,
                    admin_cookies,
                    target_ticks=target_ticks,
                    season_id=season_id,
                    entity_gen=entity_gen,
                    cur_tick=cur_tick,
                    max_ticks=max_ticks,
                    tick_interval_secs=tick_interval,
                    rng=rng,
                    secession_prob=effective_probs["secession_prob"],
                    secession_interval=args.secession_interval,
                    ally_join_prob=effective_probs["ally_join_prob"],
                    ceasefire_prob=effective_probs["ceasefire_prob"],
                    alliance_prob=effective_probs["alliance_prob"],
                    cession_prob=effective_probs["cession_prob"],
                    annex_prob=effective_probs["annex_prob"],
                    cession_request_prob=effective_probs["cession_request_prob"],
                    unaffiliated_prob=effective_probs["unaffiliated_prob"],
                    transfer_prob=effective_probs["transfer_prob"],
                    vice_leader_prob=effective_probs["vice_leader_prob"],
                    diplomacy_interval=args.diplomacy_interval,
                    max_alliances=args.max_alliances,
                    faction_max_members=faction_max_members,
                    verbose=args.verbose,
                    event_stats=event_stats,
                    bot_enabled=bot_enabled,
                    bot_interval=getattr(args, "bot_interval", 5),
                    bot_mode=getattr(args, "bot_mode", "off"),
                    carryover_state=carryover_state,
                )

                live_faction_max_members = faction_max_members
                print("\n=== シミュレーション準備完了 ===")
                print(f"URL:        {active_server.actual_base_url}")
                print(f"DB:         {target_db}")
                print(f"管理者ID:   {args.admin_id}")
                print(f"管理者PW:   {args.admin_pass}")
                print(f"一般共通PW: {generated_user_pass}")
                print(f"シード値:   {used_seed}")
                print(f"現在 tick:  {cur_tick}/{max_ticks}")
                print(
                    f"ユーザー数: {summary['total_users']} 人 / 勢力数: {summary['faction_count']} / "
                    f"同盟数: {len(summary['alliances'])} / 戦争数: {len(summary['wars'])}"
                )
                print(format_event_stats(event_stats))

            if args.no_serve:
                active_server.require_clean_stop()
                active_server = None
                print("--no-serve が指定されたためサーバーを正常停止して終了しました。")
                return 0

            print("サーバーを実行中です。終了するには Ctrl+C を押してください。")
            assert active_server is not None and active_server.proc is not None
            rc = run_live_bot_loop(
                active_server,
                client,
                admin_cookies,
                season_id=season_id,
                entity_gen=entity_gen,
                cur_tick=cur_tick,
                max_ticks=max_ticks,
                rng=rng,
                secession_prob=effective_probs["secession_prob"],
                secession_interval=args.secession_interval,
                ally_join_prob=effective_probs["ally_join_prob"],
                ceasefire_prob=effective_probs["ceasefire_prob"],
                alliance_prob=effective_probs["alliance_prob"],
                cession_prob=effective_probs["cession_prob"],
                annex_prob=effective_probs["annex_prob"],
                cession_request_prob=effective_probs["cession_request_prob"],
                unaffiliated_prob=effective_probs["unaffiliated_prob"],
                transfer_prob=effective_probs["transfer_prob"],
                vice_leader_prob=effective_probs["vice_leader_prob"],
                diplomacy_interval=args.diplomacy_interval,
                max_alliances=args.max_alliances,
                faction_max_members=live_faction_max_members,
                verbose=args.verbose,
                event_stats=event_stats,
                bot_enabled=bot_enabled,
                bot_interval=getattr(args, "bot_interval", 5),
                bot_mode=getattr(args, "bot_mode", "off"),
                admin_id=args.admin_id,
                admin_pass=args.admin_pass,
                initial_state=carryover_state,
            )
            active_server.stop_gracefully()
            active_server = None
            return rc
        finally:
            if active_server is not None:
                active_server.stop_gracefully()
            signal.signal(signal.SIGINT, prev_sigint)
            if prev_sigterm is not None and hasattr(signal, "SIGTERM"):
                signal.signal(signal.SIGTERM, prev_sigterm)
