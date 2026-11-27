#!/usr/bin/env bash
set -euo pipefail

PROFILE_DIR="${HOME}/.config/autobot-chrome-test"
HOST_SRC="${HOME}/.config/google-chrome/NativeMessagingHosts/com.autobot.native.json"

mkdir -p "${PROFILE_DIR}/NativeMessagingHosts"
if [[ -f "${HOST_SRC}" ]]; then
  cp "${HOST_SRC}" "${PROFILE_DIR}/NativeMessagingHosts/com.autobot.native.json"
fi

exec google-chrome \
  --user-data-dir="${PROFILE_DIR}" \
  --no-first-run \
  --no-default-browser-check \
  "$@"
