"""
DB 保護・ループバック待受検証・排他ロック・元 DB 読み取り専用ロード。
"""

from __future__ import annotations

import contextlib
import ipaddress
import json
import os
import secrets
import sqlite3
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

if os.name == "nt":
    import msvcrt
else:
    import fcntl

# リポジトリルート（scripts/debug_sim/ の 2 つ上）
REPO_ROOT = Path(__file__).resolve().parent.parent.parent
DEFAULT_SOURCE_DB = REPO_ROOT / "server" / "data" / "seiryokuzu.db"
DEFAULT_SIM_ROOT = REPO_ROOT / "server" / "data" / "debug-sim"
MARKER_FILENAME = ".seiryokuzu-debug-sim-marker.json"
LOCK_FILENAME = ".seiryokuzu-debug-sim.lock"
MARKER_SCHEMA_VERSION = 1


class SafetyError(RuntimeError):
    """DB 保護・待受安全性・プロセス同一性などの安全性違反エラー。"""


class InstanceLock:
    """シミュレーション用 DB ディレクトリ単位の排他ロック（並行起動・削除競合を防止）。"""

    def __init__(self, lock_path: Path):
        self.lock_path = lock_path
        self._fh: Any = None

    def acquire(self) -> None:
        self.lock_path.parent.mkdir(parents=True, exist_ok=True)
        fh = open(self.lock_path, "a+b")
        try:
            fh.seek(0, os.SEEK_END)
            if fh.tell() == 0:
                fh.write(b"\0")
                fh.flush()
            fh.seek(0)
            if os.name == "nt":
                msvcrt.locking(fh.fileno(), msvcrt.LK_NBLCK, 1)
            else:
                fcntl.flock(fh.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError as e:
            fh.close()
            raise SafetyError(
                f"別のプロセスがこの DB ディレクトリを使用中です ({self.lock_path}): {e}"
            ) from e
        self._fh = fh

    def release(self) -> None:
        if self._fh is None:
            return
        fh = self._fh
        self._fh = None
        try:
            fh.seek(0)
            if os.name == "nt":
                with contextlib.suppress(OSError):
                    msvcrt.locking(fh.fileno(), msvcrt.LK_UNLCK, 1)
            else:
                with contextlib.suppress(OSError):
                    fcntl.flock(fh.fileno(), fcntl.LOCK_UN)
        finally:
            fh.close()

    def __enter__(self) -> "InstanceLock":
        self.acquire()
        return self

    def __exit__(self, _exc_type: Any, _exc: Any, _tb: Any) -> None:
        self.release()


def validate_loopback_bind(bind_addr: str) -> tuple[str, int, str]:
    """
    待受アドレスをループバック (127.0.0.1 / ::1 / localhost) のみに限定して検証する。
    (normalized_host, port, formatted_bind_addr) を返す。
    """
    raw = bind_addr.strip()
    if not raw:
        raise SafetyError("--bind が空です。")

    if raw.startswith("["):
        if "]:" not in raw:
            raise SafetyError(f"--bind の形式が不正です: {bind_addr}")
        host_part, port_part = raw[1:].split("]:", 1)
        is_v6_bracket = True
    else:
        if raw.count(":") != 1:
            raise SafetyError(
                f"--bind の形式が不正です（IPv6 は [::1]:3001 形式を使用してください）: {bind_addr}"
            )
        host_part, port_part = raw.split(":", 1)
        is_v6_bracket = False

    if not port_part.isdigit():
        raise SafetyError(f"--bind のポート番号が不正です: {bind_addr}")
    port = int(port_part)
    if port < 0 or port > 65535:
        raise SafetyError(f"--bind のポート番号が範囲外です (0..=65535): {port}")

    host_clean = host_part.strip()
    if host_clean.lower() == "localhost":
        normalized_host = "127.0.0.1"
        formatted = f"{normalized_host}:{port}"
        return normalized_host, port, formatted

    try:
        ip = ipaddress.ip_address(host_clean)
    except ValueError as e:
        raise SafetyError(
            f"デバッグ待受はループバックアドレスのみ許可されています: {bind_addr}"
        ) from e

    if not ip.is_loopback:
        raise SafetyError(
            f"デバッグ待受はループバックアドレス (127.0.0.1 / ::1 / localhost) のみ許可されています: {bind_addr}"
        )

    normalized_host = str(ip)
    formatted = (
        f"[{normalized_host}]:{port}"
        if (ip.version == 6 or is_v6_bracket)
        else f"{normalized_host}:{port}"
    )
    return normalized_host, port, formatted


def paths_refer_to_same_file(a: Path, b: Path) -> bool:
    """パス文字列の正規化および実体ファイル同一性 (inode/file index) で同一性を判定する。"""
    try:
        if a.resolve() == b.resolve():
            return True
    except OSError:
        pass
    if a.exists() and b.exists():
        try:
            if os.path.samefile(a, b):
                return True
        except OSError:
            pass
    return False


def db_related_files(db_path: Path) -> list[Path]:
    return [Path(f"{db_path}{suffix}") for suffix in ("", "-wal", "-shm")]


def existing_db_files(db_path: Path) -> list[Path]:
    return [p for p in db_related_files(db_path) if p.exists() or p.is_symlink()]


def marker_path_for(db_path: Path) -> Path:
    return db_path.parent / MARKER_FILENAME


def lock_path_for(db_path: Path) -> Path:
    return db_path.parent / LOCK_FILENAME


def write_managed_marker(db_path: Path) -> None:
    marker_file = marker_path_for(db_path)
    data = {
        "schema_version": MARKER_SCHEMA_VERSION,
        "managed_by": "scripts/start_debug_sim.py",
        "db_filename": db_path.name,
        "created_at": datetime.now(timezone.utc).isoformat(),
    }
    marker_file.parent.mkdir(parents=True, exist_ok=True)
    tmp_path = marker_file.with_suffix(".tmp")
    tmp_path.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding="utf-8")
    os.replace(tmp_path, marker_file)


def verify_managed_marker(db_path: Path) -> bool:
    """対象 DB がこのスクリプト管理下の専用 DB であることをマーカーで検証する。"""
    marker_file = marker_path_for(db_path)
    if not marker_file.exists():
        return False
    try:
        data = json.loads(marker_file.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return False
    return (
        isinstance(data, dict)
        and data.get("managed_by") == "scripts/start_debug_sim.py"
        and data.get("db_filename") == db_path.name
    )


def reject_symlink_db_paths(db_path: Path, label: str = "--db-path") -> None:
    """resolve() でリンク情報が失われる前に DB 本体および関連ファイルのシンボリックリンクを拒否する。"""
    for target_file in db_related_files(db_path):
        if target_file.is_symlink() or os.path.islink(os.fspath(target_file)):
            raise SafetyError(
                f"{label} 関連ファイルにシンボリックリンクは指定できません: {target_file}"
            )


def validate_db_target(
    source_db: Path,
    target_db: Path,
    *,
    reset: bool,
    no_reset: bool,
    raw_target_db: Path | None = None,
) -> None:
    """ロック取得後に、対象 DB パスへの操作 (新規作成 / --reset / --no-reset) が安全か検証する。"""
    if raw_target_db is not None:
        reject_symlink_db_paths(raw_target_db, "--db-path")
    reject_symlink_db_paths(target_db, "--db-path")
    for candidate in db_related_files(source_db):
        if paths_refer_to_same_file(candidate, target_db):
            raise SafetyError(
                f"--db-path に --source-db と同一のファイルは指定できません: {target_db}"
            )
    for target_file in db_related_files(target_db):
        if paths_refer_to_same_file(source_db, target_file):
            raise SafetyError(
                f"--db-path 関連ファイルが --source-db と衝突しています: {target_file}"
            )

    existing = existing_db_files(target_db)
    is_managed = verify_managed_marker(target_db)

    if no_reset:
        if not target_db.exists():
            raise SafetyError(
                f"--no-reset が指定されましたが、再開対象の DB が見つかりません: {target_db}"
            )
        if not is_managed:
            raise SafetyError(
                f"--no-reset は管理マーカー一致の専用 DB のみ許可されます（所有不明のため拒否）: {target_db}"
            )
        return

    if reset:
        if existing and not is_managed:
            raise SafetyError(
                f"--reset は管理マーカー一致の専用 DB のみ許可されます（所有不明 DB の破壊防止のため拒否）: {target_db}"
            )
        return

    if existing:
        names = ", ".join(p.name for p in existing)
        raise SafetyError(
            f"既存の DB ファイルが存在するため無変更で中止しました ({names})。"
            "新規起動する場合は別パス/既定パスを使い、管理下 DB の再開は --no-reset、"
            "管理下 DB の初期化は --reset を明示してください。"
        )


def remove_db_files_safely(db_path: Path) -> None:
    """必ず InstanceLock 保持下かつ verify_managed_marker 検証済みの対象のみ削除する。"""
    for p in db_related_files(db_path):
        if p.exists():
            p.unlink()


def load_source_db_config(source_db: Path) -> dict[str, Any]:
    """
    元の DB を読み取り専用 (?mode=ro) で開き、単一の読み取りトランザクション内で
    現在のシーズン ID・そのシーズンの盤面設定・ルール設定を同一時点から取得する。
    """
    if not source_db.exists():
        raise FileNotFoundError(f"設定読み取り元 DB が見つかりません: {source_db}")

    ro_uri = f"file:{source_db.resolve().as_posix()}?mode=ro"
    conn = sqlite3.connect(ro_uri, uri=True, isolation_level=None)
    conn.row_factory = sqlite3.Row
    try:
        conn.execute("BEGIN")
        try:
            cur = conn.cursor()
            cur.execute(
                """
                SELECT key, value FROM game_settings
                WHERE key IN ('last_active_season_id', 'ap_config', 'cost_config', 'game_rules')
                """
            )
            raw_settings = {row["key"]: row["value"] for row in cur.fetchall()}

            season_id: int | None = None
            raw_sid = raw_settings.get("last_active_season_id")
            if raw_sid is not None:
                try:
                    parsed_sid = int(str(raw_sid).strip())
                    if parsed_sid > 0:
                        season_id = parsed_sid
                except ValueError:
                    season_id = None

            if season_id is not None:
                cur.execute(
                    """
                    SELECT season_id, board_width, board_height, land_ratio_pct,
                           continent_ratio_pct, max_island_count, max_lake_count,
                           seed, max_lake_area_pct
                    FROM season_map_meta
                    WHERE season_id = ?
                    """,
                    (season_id,),
                )
                meta = cur.fetchone()
            else:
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
                if season_id is not None:
                    raise RuntimeError(
                        f"現在シーズン (season_id={season_id}) の season_map_meta が見つかりません: {source_db}"
                    )
                raise RuntimeError(f"season_map_meta が空です: {source_db}")

            map_params = {
                "width": int(meta["board_width"]),
                "height": int(meta["board_height"]),
                "land_ratio_pct": int(meta["land_ratio_pct"]),
                "continent_ratio_pct": int(meta["continent_ratio_pct"]),
                "max_island_count": meta["max_island_count"],
                "max_lake_count": meta["max_lake_count"],
                "max_lake_area_pct": int(meta["max_lake_area_pct"])
                if meta["max_lake_area_pct"] is not None
                else 20,
                "seed": int(meta["seed"]),
            }
            result = {
                "season_id": int(meta["season_id"]),
                "map_params": map_params,
                "ap_config": json.loads(raw_settings["ap_config"])
                if "ap_config" in raw_settings
                else None,
                "cost_config": json.loads(raw_settings["cost_config"])
                if "cost_config" in raw_settings
                else None,
                "game_rules": json.loads(raw_settings["game_rules"])
                if "game_rules" in raw_settings
                else None,
            }
            conn.execute("COMMIT")
            return result
        except Exception:
            with contextlib.suppress(sqlite3.Error):
                conn.execute("ROLLBACK")
            raise
    finally:
        conn.close()


def make_default_target_db() -> Path:
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    run_id = f"{stamp}-{secrets.token_hex(4)}"
    return DEFAULT_SIM_ROOT / run_id / "debug-sim.db"
