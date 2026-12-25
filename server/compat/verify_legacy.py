"""旧サーバーで生成した一時 DB を現行サーバーで復元する。リポジトリルートから実行可能。"""
import os
from pathlib import Path
import subprocess
import tempfile
import zipfile

HERE = Path(__file__).resolve().parent
SERVER = HERE.parent
BASE = "1afa198bf5eb8af26eaf0308fb2c8f5f7e785cb4"


def main():
    with tempfile.TemporaryDirectory(prefix="wal-compat-") as tmp:
        root = Path(tmp)
        fixture = root / "fixture"
        fixture.mkdir()
        archive = root / "old.zip"
        subprocess.run(["git", "archive", "--format=zip", "-o", archive, BASE,
                        "server/src", "server/Cargo.toml", "server/Cargo.lock",
                        "client/src/shared/protocol.ts", "scripts/debug_sim/world_seed.py"],
                       check=True, cwd=SERVER.parent)
        with zipfile.ZipFile(archive) as src:
            src.extractall(root)
        old = root / "server"
        with (old / "src/runtime/tests/startup.rs").open("ab") as out:
            out.write(b"\n" + (HERE / "export.rs").read_bytes())
        env = dict(os.environ, WAL_GAME_FIXTURE=str(fixture), SEIRYOKUZU_DISABLE_PUSH="1")
        for directory, test, flags in [
            (old, "export_legacy_game", []),
            (SERVER, "restore_legacy_game", ["--ignored"]),
        ]:
            result = subprocess.run(
                ["cargo", "test", "--locked", "runtime::tests::startup::" + test,
                 "--", "--exact", *flags], cwd=directory, env=env,
                stdout=subprocess.PIPE)
            print(result.stdout.decode(errors="replace"))
            result.check_returncode()
            if b"1 passed;" not in result.stdout:
                raise RuntimeError(f"{test} did not run")


if __name__ == "__main__":
    main()
