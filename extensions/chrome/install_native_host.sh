#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 1 ]]; then
  echo "Usage: $0 <CHROME_EXTENSION_ID> [PATH_TO_UI_BINARY]"
  echo "Find the extension ID at chrome://extensions after loading extensions/chrome/ unpacked."
  exit 1
fi

EXT_ID="$1"
UI_BIN="${2:-$(cd "$(dirname "$0")/../.." && pwd)/target/release/ui}"
HOST_DIR="${HOME}/.config/google-chrome/NativeMessagingHosts"
WRAPPER_PATH="${HOME}/.local/bin/autobot-chrome-host"
MANIFEST_PATH="${HOST_DIR}/com.autobot.native.json"

mkdir -p "${HOST_DIR}" "${HOME}/.local/bin"

cat > "${WRAPPER_PATH}" <<EOF
#!/usr/bin/env bash
exec "${UI_BIN}" native-host --allowed-origin "chrome-extension://${EXT_ID}/" "\$@"
EOF
chmod 0755 "${WRAPPER_PATH}"

cat > "${MANIFEST_PATH}" <<EOF
{
  "name": "com.autobot.native",
  "description": "AutoBot v2 Chrome Native Messaging Bridge",
  "path": "${WRAPPER_PATH}",
  "type": "stdio",
  "allowed_origins": [
    "chrome-extension://${EXT_ID}/"
  ]
}
EOF
chmod 0644 "${MANIFEST_PATH}"

echo "Registered Chrome Native Messaging host at: ${MANIFEST_PATH}"
echo "Wrapper: ${WRAPPER_PATH} -> ${UI_BIN}"
