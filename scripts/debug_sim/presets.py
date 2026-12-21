"""
デバッグシミュレーション用 Bot プリセット定義。
"""

from __future__ import annotations

from typing import Any

# Bot なし (off / auto_only) のときに維持する既存の既定確率
LEGACY_DEFAULT_PROBS: dict[str, float] = {
    "secession_prob": 0.02,
    "ally_join_prob": 0.05,
    "ceasefire_prob": 0.03,
    "alliance_prob": 0.02,
    "alliance_join_prob": 0.0,
    "alliance_leave_prob": 0.0,
    "alliance_manage_prob": 0.0,
    "protectorate_prob": 0.0,
    "protectorate_release_prob": 0.0,
    "cession_prob": 0.0,
    "annex_prob": 0.0,
    "cession_request_prob": 0.0,
    "unaffiliated_prob": 0.0,
    "transfer_prob": 0.0,
    "vice_leader_prob": 0.0,
}

BOT_PRESETS: dict[str, dict[str, Any]] = {
    "balanced": {
        "war_declare_prob": 0.04,
        "ally_join_prob": 0.08,
        "ceasefire_prob": 0.03,
        "alliance_prob": 0.03,
        "alliance_join_prob": 0.04,
        "alliance_leave_prob": 0.03,
        "alliance_manage_prob": 0.03,
        "protectorate_prob": 0.03,
        "protectorate_release_prob": 0.02,
        "cession_prob": 0.02,
        "annex_prob": 0.02,
        "cession_request_prob": 0.02,
        "unaffiliated_prob": 0.25,
        "transfer_prob": 0.02,
        "vice_leader_prob": 0.10,
        "secession_prob": 0.02,
        "max_tactical_actions_per_step": 30,
    },
    "total_war": {
        "war_declare_prob": 0.15,
        "ally_join_prob": 0.25,
        "ceasefire_prob": 0.01,
        "alliance_prob": 0.05,
        "alliance_join_prob": 0.06,
        "alliance_leave_prob": 0.05,
        "alliance_manage_prob": 0.04,
        "protectorate_prob": 0.05,
        "protectorate_release_prob": 0.05,
        "cession_prob": 0.01,
        "annex_prob": 0.03,
        "cession_request_prob": 0.05,
        "unaffiliated_prob": 0.30,
        "transfer_prob": 0.04,
        "vice_leader_prob": 0.10,
        "secession_prob": 0.02,
        "max_tactical_actions_per_step": 50,
    },
    "defensive": {
        "war_declare_prob": 0.01,
        "ally_join_prob": 0.05,
        "ceasefire_prob": 0.08,
        "alliance_prob": 0.06,
        "alliance_join_prob": 0.08,
        "alliance_leave_prob": 0.01,
        "alliance_manage_prob": 0.02,
        "protectorate_prob": 0.06,
        "protectorate_release_prob": 0.01,
        "cession_prob": 0.04,
        "annex_prob": 0.02,
        "cession_request_prob": 0.01,
        "unaffiliated_prob": 0.25,
        "transfer_prob": 0.01,
        "vice_leader_prob": 0.10,
        "secession_prob": 0.01,
        "max_tactical_actions_per_step": 25,
    },
    "chaos": {
        "war_declare_prob": 0.20,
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
        "secession_prob": 0.08,
        "max_tactical_actions_per_step": 60,
    },
}


def resolve_effective_probs(args: Any) -> dict[str, float]:
    """
    未指定 (None) の確率オプションは bot_mode / bot_preset の既定値で補い、
    明示指定された値 (0.0 を含む) は最優先で採用する。
    """
    bot_mode = getattr(args, "bot_mode", "off")
    if bot_mode in ("off", "auto_only"):
        base: dict[str, Any] = LEGACY_DEFAULT_PROBS
    else:
        preset_name = getattr(args, "bot_preset", "balanced")
        base = BOT_PRESETS.get(preset_name, BOT_PRESETS["balanced"])
    return {
        key: float(getattr(args, key))
        if getattr(args, key, None) is not None
        else float(base[key])
        for key in LEGACY_DEFAULT_PROBS
    }
