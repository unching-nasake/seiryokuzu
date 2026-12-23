#!/usr/bin/env python3
"""
現在の DB からマップ・ルール設定を読み取り（読み取り専用）、
デバッグモード・0 tick 開始の再利用可能なシミュレーション環境を起動するスクリプト。

実体ロジックは `scripts/debug_sim/` パッケージに分割されており、
本ファイルは CLI エントリポイントおよび互換再エクスポートを提供する。
"""

from __future__ import annotations

import argparse
import random
import sys
from pathlib import Path
from typing import Any

# 直接実行時・テスト実行時のどちらでも scripts/debug_sim を参照できるようにする
_SCRIPTS_DIR = str(Path(__file__).resolve().parent)
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)

from debug_sim import runner as _runner
from debug_sim.events import (
    _faction_leader_map,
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
from debug_sim.http_client import (
    ApiError,
    HttpClient,
    admin_login,
    fetch_admin_board_state,
    impersonate_user,
)
from debug_sim.presets import BOT_PRESETS, LEGACY_DEFAULT_PROBS, resolve_effective_probs
from debug_sim.runner import configure_server_bot, derive_bot_seed_u64, format_event_stats
from debug_sim.safety import (
    DEFAULT_SIM_ROOT,
    DEFAULT_SOURCE_DB,
    LOCK_FILENAME,
    MARKER_FILENAME,
    MARKER_SCHEMA_VERSION,
    REPO_ROOT,
    InstanceLock,
    SafetyError,
    db_related_files,
    existing_db_files,
    load_source_db_config,
    lock_path_for,
    make_default_target_db,
    marker_path_for,
    paths_refer_to_same_file,
    remove_db_files_safely,
    validate_db_target,
    validate_loopback_bind,
    verify_managed_marker,
    write_managed_marker,
)
from debug_sim.server_proc import (
    BOOT_EPOCH_RE,
    READY_LINE_RE,
    ManagedServer,
    StopOutcome,
    build_server_command,
    build_server_env,
    resolve_server_binary,
)
from debug_sim.world_seed import (
    ALLIANCE_NAMES,
    FACTION_BASE_NAMES,
    FACTION_GOVERNMENT_TYPES,
    USER_NAME_POOL,
    build_faction_names,
    build_names,
    choose_alliance_groups,
    pick_random_war_pairs,
    pick_unused_color_id,
    pick_unused_faction_name,
    pick_unused_name,
    populate_world_in_db,
)


def advance_ticks(*args: Any, **kwargs: Any) -> int:
    """テストからの `mock.patch.object(sim, ...)` を透過させる互換ラッパー。"""
    kwargs.setdefault("secession_fn", try_random_secession)
    kwargs.setdefault("ally_join_fn", try_random_ally_join)
    kwargs.setdefault("ceasefire_fn", try_random_ceasefire)
    kwargs.setdefault("alliance_fn", try_random_alliance)
    kwargs.setdefault("cession_fn", try_random_cession)
    kwargs.setdefault("annexation_fn", try_random_annexation)
    kwargs.setdefault("cession_request_fn", try_random_cession_request)
    kwargs.setdefault("unaffiliated_fn", try_random_unaffiliated_action)
    kwargs.setdefault("transfer_fn", try_random_member_transfer)
    kwargs.setdefault("vice_leader_fn", try_random_vice_leader_promotion)
    return _runner.advance_ticks(*args, **kwargs)


def run_simulation(args: argparse.Namespace) -> int:
    """テストからの `mock.patch.object(sim, ...)` を透過させる互換ラッパー。"""
    return _runner.run_simulation(
        args,
        populate_world_fn=populate_world_in_db,
        advance_ticks_fn=advance_ticks,
    )


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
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
        default=None,
        help="使用するシミュレーション用 DB パス（未指定時は毎回新規の隔離ディレクトリを作成）",
    )
    parser.add_argument(
        "--bind",
        default="127.0.0.1:3001",
        help="サーバー待受アドレス（ループバック限定、既定: 127.0.0.1:3001）",
    )
    parser.add_argument("--admin-id", default="admin", help="管理者 ID（既定: admin）")
    parser.add_argument("--admin-pass", default="admin", help="管理者パスワード（既定: admin）")
    parser.add_argument("--users", type=int, default=50, help="作成するユーザー数（既定: 50）")
    parser.add_argument(
        "--min-factions",
        type=int,
        default=25,
        help="作成する勢力数の下限（既定: 25、1 以上）",
    )
    parser.add_argument(
        "--max-factions",
        type=int,
        default=None,
        help="作成する勢力数の上限（未指定時は自動: min(users, max(min_factions, users // 3))、1 以上）",
    )
    parser.add_argument(
        "--min-alliances",
        type=int,
        default=0,
        help="結成する同盟数の下限（既定: 0、0 以上）",
    )
    parser.add_argument(
        "--max-alliances",
        type=int,
        default=None,
        help="結成する同盟数の上限（未指定時は min_alliances..=max(1, 勢力数 // 3) でランダム、0 で同盟なし）",
    )
    parser.add_argument(
        "--min-wars",
        type=int,
        default=None,
        help="初期開戦する戦争数の下限（未指定時は自動: 1、0 以上）",
    )
    parser.add_argument(
        "--max-wars",
        type=int,
        default=None,
        help="初期開戦する戦争数の上限（未指定時は自動、0 で初期戦争なし）",
    )
    parser.add_argument(
        "--attacker-ally-join-prob",
        type=float,
        default=0.5,
        help="初期開戦時に侵略側の各同盟国が参戦する確率 (0.0..=1.0、既定: 0.5)",
    )
    parser.add_argument(
        "--secession-prob",
        type=float,
        default=None,
        help="--secession-interval ごとに 1 回、分離独立を試行する確率 (0.0..=1.0、未指定時はプリセット値 / Bot なしは 0.02)",
    )
    parser.add_argument(
        "--secession-interval",
        type=int,
        default=50,
        help="分離独立の抽選を行う tick 間隔（既定: 50、0 で無効）",
    )
    parser.add_argument(
        "--ally-join-prob",
        type=float,
        default=None,
        help="--diplomacy-interval ごとに 1 回、侵略側の途中参戦を試行する確率 (0.0..=1.0、未指定時はプリセット値 / Bot なしは 0.05)",
    )
    parser.add_argument(
        "--ceasefire-prob",
        type=float,
        default=None,
        help="--diplomacy-interval ごとに 1 回、停戦提案・受諾を試行する確率 (0.0..=1.0、未指定時はプリセット値 / Bot なしは 0.03)",
    )
    parser.add_argument(
        "--alliance-prob",
        type=float,
        default=None,
        help="--diplomacy-interval ごとに 1 回、新規同盟結成を試行する確率 (0.0..=1.0、未指定時はプリセット値 / Bot なしは 0.02)",
    )
    parser.add_argument(
        "--alliance-join-prob",
        type=float,
        default=None,
        help="--bot-mode full 限定: --diplomacy-interval ごとに既存同盟への途中参加を試行する確率 (0.0..=1.0、未指定時はプリセット値 / full 以外は 0.0)",
    )
    parser.add_argument(
        "--alliance-leave-prob",
        type=float,
        default=None,
        help="--bot-mode full 限定: --diplomacy-interval ごとに状況に応じた同盟離反・脱退を試行する確率 (0.0..=1.0、未指定時はプリセット値 / full 以外は 0.0)",
    )
    parser.add_argument(
        "--alliance-manage-prob",
        type=float,
        default=None,
        help="--bot-mode full 限定: --diplomacy-interval ごとに同盟の盟主委譲・メンバー除名を試行する確率 (0.0..=1.0、未指定時はプリセット値 / full 以外は 0.0)",
    )
    parser.add_argument(
        "--protectorate-prob",
        type=float,
        default=None,
        help="--bot-mode full 限定: --diplomacy-interval ごとに状況に応じた保護国関係の成立を試行する確率 (0.0..=1.0、未指定時はプリセット値 / full 以外は 0.0)",
    )
    parser.add_argument(
        "--protectorate-release-prob",
        type=float,
        default=None,
        help="--bot-mode full 限定: --diplomacy-interval ごとに状況に応じた保護解除・独立戦争を試行する確率 (0.0..=1.0、未指定時はプリセット値 / full 以外は 0.0)",
    )
    parser.add_argument(
        "--cession-prob",
        type=float,
        default=None,
        help="--diplomacy-interval ごとに 1 回、状況に応じた部分割譲を試行する確率 (0.0..=1.0、未指定時はプリセット値 / Bot なしは 0.0)",
    )
    parser.add_argument(
        "--annex-prob",
        type=float,
        default=None,
        help="--diplomacy-interval ごとに 1 回、状況に応じた全領土割譲（併合）を試行する確率 (0.0..=1.0、未指定時はプリセット値 / Bot なしは 0.0)",
    )
    parser.add_argument(
        "--cession-request-prob",
        type=float,
        default=None,
        help="--diplomacy-interval ごとに 1 回、強国からの割譲・併合要求（却下時は開戦因縁）を試行する確率 (0.0..=1.0、未指定時はプリセット値 / Bot なしは 0.0)",
    )
    parser.add_argument(
        "--unaffiliated-prob",
        type=float,
        default=None,
        help="--diplomacy-interval ごとに 1 回、無所属ユーザーの建国または開放勢力参加を試行する確率 (0.0..=1.0、未指定時はプリセット値 / Bot なしは 0.0)",
    )
    parser.add_argument(
        "--transfer-prob",
        type=float,
        default=None,
        help="--diplomacy-interval ごとに 1 回、弱小・交戦勢力からの一般メンバー移籍を試行する確率 (0.0..=1.0、未指定時はプリセット値 / Bot なしは 0.0)",
    )
    parser.add_argument(
        "--vice-leader-prob",
        type=float,
        default=None,
        help="--diplomacy-interval ごとに 1 回、副リーダー不足勢力での自動任命を試行する確率 (0.0..=1.0、未指定時はプリセット値 / Bot なしは 0.0)",
    )
    parser.add_argument(
        "--diplomacy-interval",
        type=int,
        default=50,
        help="途中外交イベント（途中参戦・停戦・同盟結成/参加/離反）の抽選間隔（既定: 50、0 で無効）",
    )
    parser.add_argument(
        "--bot-mode",
        choices=("off", "auto_only", "tactical", "full"),
        default="full",
        help="サーバー側デバッグ Bot モード（既定: full、off/auto_only で Bot 介入なし）",
    )
    parser.add_argument(
        "--bot-preset",
        choices=tuple(BOT_PRESETS.keys()),
        default="balanced",
        help="サーバー側デバッグ Bot プリセット（既定: balanced）",
    )
    parser.add_argument(
        "--bot-interval",
        type=int,
        default=5,
        help="サーバー側デバッグ Bot を実行する tick 間隔（既定: 5、1 以上）",
    )
    parser.add_argument(
        "--bot-budget-ms",
        type=int,
        default=30,
        help="サーバー側デバッグ Bot の 1 ステップあたり計算時間上限 ms（既定: 30）",
    )
    parser.add_argument(
        "--verbose", action="store_true", help="分離独立・外交イベント試行のデバッグ詳細を表示する"
    )
    parser.add_argument(
        "--ticks",
        type=int,
        default=0,
        help="起動直後に手動で進める tick 数（既定: 0。完了後も待受中はゲームの自然進行に合わせて Bot を継続実行）",
    )
    parser.add_argument(
        "--tick-interval",
        type=float,
        default=2.0,
        help="手動 tick 送りの間隔（秒、既定: 2.0、0 以上）",
    )
    parser.add_argument("--seed", type=int, default=None, help="ランダム構成用のシード値（任意）")
    parser.add_argument("--no-auto-paint", action="store_true", help="生成ユーザーの自動塗りを無効化する")

    mode_group = parser.add_mutually_exclusive_group()
    mode_group.add_argument(
        "--reset",
        action="store_true",
        help="管理マーカー一致の既存専用 DB のみを初期化して新規作成する",
    )
    mode_group.add_argument(
        "--no-reset",
        action="store_true",
        help="管理マーカー一致の既存専用 DB を非破壊で再開する（再シード・上書きなし）",
    )

    parser.add_argument(
        "--no-serve", action="store_true", help="セットアップ＋tick 進行完了後にサーバーを停止して終了する"
    )
    parser.add_argument(
        "--no-build", action="store_true", help="サーバーバイナリ不在・ソース更新時の自動 cargo build を無効化する"
    )
    parser.add_argument("--server-bin", type=Path, default=None, help="使用するサーバー実行ファイルのパス")
    parser.add_argument(
        "--static-dir",
        type=Path,
        default=None,
        help="静的ファイル配信ディレクトリ（未指定時は client/dist があれば使用）",
    )
    parser.add_argument(
        "--stop-timeout",
        type=float,
        default=15.0,
        help="子プロセス正常停止待機タイムアウト秒（既定: 15.0）",
    )
    parser.add_argument(
        "--startup-timeout",
        type=float,
        default=30.0,
        help="子プロセス起動待機タイムアウト秒（既定: 30.0）",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    try:
        args = parse_args(argv)
        return run_simulation(args)
    except (SafetyError, ValueError, FileNotFoundError) as e:
        print(f"エラー: {e}", file=sys.stderr)
        return 2
    except KeyboardInterrupt:
        print("中断しました。", file=sys.stderr)
        return 130


if __name__ == "__main__":
    raise SystemExit(main())
