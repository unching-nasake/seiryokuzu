#!/usr/bin/env bash
# ビルド側が記録した SHA-256 と一致する配布候補だけを検査する。
set -euo pipefail
bin=$(realpath -- "${1:?release ELF required}")
expected=${2:?build SHA-256 required}
[[ $expected =~ ^[[:xdigit:]]{64}$ ]]
check_hash() {
    printf '%s  %s\n' "${expected,,}" "$bin" | sha256sum -c -
}
check_hash
deps=$(ldd "$bin")
printf '%s\n' "$deps"
if grep -Eqi 'sqlite|not found' <<< "$deps"; then exit 1; fi
actual=$("$bin" --sqlite-version)
printf '%s\n' "$actual"
[[ "$actual" == 'SQLite 3.54.1 link_feature=sqlite-bundled source_id=2026-10-16 14:45:20 555e07ef33f69a0957d24d8e555b702464a131d6f1607f4c3c1e4551e8e6ca76' ]]
check_hash
