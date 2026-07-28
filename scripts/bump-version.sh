#!/usr/bin/env bash
set -euo pipefail

PROJECT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
readonly PROJECT_ROOT
readonly CARGO_BIN="${CARGO:-cargo}"

usage() {
    echo "用法：scripts/bump-version.sh <版本号，例如 0.1.5>" >&2
}

fail() {
    echo "错误：$*" >&2
    exit 1
}

package_version() {
    sed -n '/^\[package\]/,/^\[/s/^version = "\([^"]*\)"$/\1/p' "$1" | head -n 1
}

lockfile_package_version() {
    awk '
        /^\[\[package\]\]$/ { in_package = 1; name = ""; next }
        in_package && /^name = "pulse"$/ { name = "pulse"; next }
        in_package && name == "pulse" && /^version = "/ {
            gsub(/^version = "|"$/, "")
            print
            exit
        }
    ' Cargo.lock
}

if (( $# != 1 )); then
    usage
    exit 1
fi

readonly NEW_VERSION="$1"
readonly SEMVER_PATTERN='^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?(\+[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$'

[[ "${NEW_VERSION}" =~ ${SEMVER_PATTERN} ]] || fail "版本必须是语义化版本（例如 0.1.5 或 0.2.0-rc.1）"

cd "${PROJECT_ROOT}"
[[ -z "$(git status --porcelain)" ]] || fail "工作区不干净，请先提交或暂存现有变更"

CURRENT_VERSION="$(package_version Cargo.toml)"
readonly CURRENT_VERSION
[[ -n "${CURRENT_VERSION}" ]] || fail "无法读取 Cargo.toml 中的包版本"
[[ "${NEW_VERSION}" != "${CURRENT_VERSION}" ]] || fail "目标版本已是 ${NEW_VERSION}"

backup_dir="$(mktemp -d)"
cleanup() {
    local exit_code=$?
    if (( exit_code != 0 )); then
        cp "${backup_dir}/Cargo.toml" Cargo.toml
        cp "${backup_dir}/Cargo.lock" Cargo.lock
    fi
    rm -rf "${backup_dir}"
}
trap cleanup EXIT

cp Cargo.toml Cargo.lock "${backup_dir}/"
sed -i '/^\[package\]/,/^\[/s/^version = "[^"]*"$/version = "'"${NEW_VERSION}"'"/' Cargo.toml

# Cargo 会仅同步根包版本到现有锁文件；随后强制以 --locked 校验。
"${CARGO_BIN}" check --quiet
"${CARGO_BIN}" check --locked --quiet

LOCKED_VERSION="$(lockfile_package_version)"
readonly LOCKED_VERSION
[[ "${LOCKED_VERSION}" == "${NEW_VERSION}" ]] || fail "Cargo.lock 中的 Pulse 版本未同步"

echo "版本已从 ${CURRENT_VERSION} 更新至 ${NEW_VERSION}（Cargo.toml 与 Cargo.lock 已同步）"
