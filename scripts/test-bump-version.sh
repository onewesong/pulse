#!/usr/bin/env bash
set -Eeuo pipefail

PROJECT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
readonly PROJECT_ROOT
TEST_ROOT="$(mktemp -d)"
readonly TEST_ROOT
readonly TEST_PROJECT="${TEST_ROOT}/pulse"

cleanup() {
    rm -rf "${TEST_ROOT}"
}
trap cleanup EXIT

fail() {
    printf '版本更新脚本测试失败：%s\n' "$*" >&2
    exit 1
}

toml_version() {
    sed -n '/^\[package\]/,/^\[/s/^version = "\([^"]*\)"$/\1/p' "$1/Cargo.toml" | head -n 1
}

lockfile_version() {
    awk '
        /^\[\[package\]\]$/ { in_package = 1; name = ""; next }
        in_package && /^name = "pulse"$/ { name = "pulse"; next }
        in_package && name == "pulse" && /^version = "/ {
            gsub(/^version = "|"$/, "")
            print
            exit
        }
    ' "$1/Cargo.lock"
}

mkdir -p "${TEST_PROJECT}"
git -C "${PROJECT_ROOT}" archive HEAD | tar -x -C "${TEST_PROJECT}"
mkdir -p "${TEST_PROJECT}/scripts"
cp "${PROJECT_ROOT}/scripts/bump-version.sh" "${TEST_PROJECT}/scripts/"
chmod 755 "${TEST_PROJECT}/scripts/bump-version.sh"

git -C "${TEST_PROJECT}" init --quiet
git -C "${TEST_PROJECT}" config user.name "Pulse Test"
git -C "${TEST_PROJECT}" config user.email "pulse-test@example.invalid"
git -C "${TEST_PROJECT}" add .
git -C "${TEST_PROJECT}" commit --quiet -m "test fixture"

CARGO_TARGET_DIR="${PROJECT_ROOT}/target" CARGO="${CARGO:-cargo}" \
    "${TEST_PROJECT}/scripts/bump-version.sh" 0.1.5
[[ "$(toml_version "${TEST_PROJECT}")" == "0.1.5" ]] || fail "Cargo.toml 未更新"
[[ "$(lockfile_version "${TEST_PROJECT}")" == "0.1.5" ]] || fail "Cargo.lock 未更新"

if CARGO_TARGET_DIR="${PROJECT_ROOT}/target" CARGO="${CARGO:-cargo}" \
    "${TEST_PROJECT}/scripts/bump-version.sh" 0.1.5 >/dev/null 2>&1; then
    fail "重复版本未被拒绝"
fi

printf '版本更新脚本测试通过\n'
