"""
デバッグシミュレーション用 Bot プリセット定義。
"""

from __future__ import annotations

from typing import Any

BOT_PRESETS: dict[str, dict[str, Any]] = {
    "balanced": {
        "war_declare_prob": 0.04,
        "ally_join_prob": 0.08,
        "ceasefire_prob": 0.03,
        "alliance_prob": 0.03,
        "secession_prob": 0.02,
        "max_tactical_actions_per_step": 30,
    },
    "total_war": {
        "war_declare_prob": 0.15,
        "ally_join_prob": 0.25,
        "ceasefire_prob": 0.01,
        "alliance_prob": 0.05,
        "secession_prob": 0.02,
        "max_tactical_actions_per_step": 50,
    },
    "defensive": {
        "war_declare_prob": 0.01,
        "ally_join_prob": 0.05,
        "ceasefire_prob": 0.08,
        "alliance_prob": 0.06,
        "secession_prob": 0.01,
        "max_tactical_actions_per_step": 25,
    },
    "chaos": {
        "war_declare_prob": 0.20,
        "ally_join_prob": 0.30,
        "ceasefire_prob": 0.10,
        "alliance_prob": 0.10,
        "secession_prob": 0.08,
        "max_tactical_actions_per_step": 60,
    },
}
