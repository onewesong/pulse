#!/usr/bin/env bash
set -Eeuo pipefail

readonly RUNTIME_COMMAND="${RUNTIME_COMMAND:-podman}"
TEST_DIR="$(mktemp -d)"
readonly TEST_DIR
readonly RUNTIME_SOCKET="${TEST_DIR}/runtime.sock"
readonly RUNTIME_URL="unix://${RUNTIME_SOCKET}"
readonly LISTEN="127.0.0.1:18080"
readonly BASE_URL="http://${LISTEN}"
RUNTIME_PID=""
PULSE_PID=""

cleanup() {
    if [[ -n "${PULSE_PID}" ]]; then
        kill "${PULSE_PID}" 2>/dev/null || true
        wait "${PULSE_PID}" 2>/dev/null || true
    fi
    "${RUNTIME_COMMAND}" --url "${RUNTIME_URL}" rm --force pulse-runtime-test >/dev/null 2>&1 || true
    if [[ -n "${RUNTIME_PID}" ]]; then
        kill "${RUNTIME_PID}" 2>/dev/null || true
        wait "${RUNTIME_PID}" 2>/dev/null || true
    fi
    rm -rf "${TEST_DIR}"
}
trap cleanup EXIT

"${RUNTIME_COMMAND}" system service --time=0 "${RUNTIME_URL}" >"${TEST_DIR}/runtime.log" 2>&1 &
RUNTIME_PID=$!
for _ in {1..100}; do
    [[ -S "${RUNTIME_SOCKET}" ]] && break
    sleep 0.1
done
[[ -S "${RUNTIME_SOCKET}" ]] || { cat "${TEST_DIR}/runtime.log" >&2; exit 1; }

# 变量由测试容器内的 shell 展开。
# shellcheck disable=SC2016
"${RUNTIME_COMMAND}" --url "${RUNTIME_URL}" run --detach --name pulse-runtime-test \
    quay.io/libpod/alpine:latest sh -c \
    'echo pulse-stdout; echo pulse-stderr >&2; i=0; while true; do echo "pulse-live-${i}"; i=$((i + 1)); sleep 1; done' \
    >/dev/null

cargo build --locked
PULSE_DOCKER__SOCKET="${RUNTIME_SOCKET}" \
PULSE_DATABASE__PATH="${TEST_DIR}/pulse.db" \
PULSE_WEB__LISTEN="${LISTEN}" \
PULSE_COLLECTOR__INTERVAL_SECONDS=1 \
    ./target/debug/pulse serve >"${TEST_DIR}/pulse.log" 2>&1 &
PULSE_PID=$!

container_id=""
for _ in {1..100}; do
    if response="$(curl --fail --silent "${BASE_URL}/api/v1/containers" 2>/dev/null)"; then
        container_id="$(python3 -c 'import json,sys; data=json.load(sys.stdin); print(next((item["docker_id"] for item in data["containers"] if item["name"] == "pulse-runtime-test"), ""))' <<<"${response}")"
        [[ -n "${container_id}" ]] && break
    fi
    sleep 0.2
done
[[ -n "${container_id}" ]] || { cat "${TEST_DIR}/pulse.log" >&2; exit 1; }

curl --fail --silent \
    "${BASE_URL}/api/v1/containers/${container_id}/logs?tail=100&follow=false" \
    >"${TEST_DIR}/history.ndjson"
grep -Fq 'pulse-stdout' "${TEST_DIR}/history.ndjson"
grep -Fq 'pulse-stderr' "${TEST_DIR}/history.ndjson"

stream_status=0
timeout 4s curl --fail --no-buffer --silent \
    "${BASE_URL}/api/v1/containers/${container_id}/logs?tail=1&follow=true" \
    >"${TEST_DIR}/follow.ndjson" || stream_status=$?
[[ "${stream_status}" == 0 || "${stream_status}" == 124 ]]
grep -Fq 'pulse-live-' "${TEST_DIR}/follow.ndjson"

curl --fail --silent "${BASE_URL}/api/v1/containers/${container_id}/metrics" \
    | python3 -c 'import json,sys; assert json.load(sys.stdin)["container"]["name"] == "pulse-runtime-test"'
curl --fail --silent "${BASE_URL}/api/v1/containers/${container_id}/events" \
    | python3 -c 'import json,sys; assert "events" in json.load(sys.stdin)'

printf 'Podman Docker-compatible API 测试通过\n'
