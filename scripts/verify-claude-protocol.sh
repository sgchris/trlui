#!/usr/bin/env bash
# Live check of the Spec §15 protocol assumptions against the installed `claude`.
# Makes a few real, billed turns (cheap model, no MCP servers). Needs claude >= 2.1.352.
#   PROBE_MODEL      model alias for the probe (default: haiku)
#   PROBE_EXTRA_ARGS extra claude flags (default: --strict-mcp-config)
#   PROBE_RAW_LOG    where to write the raw stdout lines
#   PROBE_TOOLCHAIN  rustup toolchain for cargo (e.g. 1.100.1)
set -euo pipefail
cd "$(dirname "$0")/.."

if ! command -v claude >/dev/null 2>&1; then
  echo "claude not found on PATH" >&2
  exit 2
fi
echo "claude: $(claude --version)"
exec cargo ${PROBE_TOOLCHAIN:+"+$PROBE_TOOLCHAIN"} run --quiet -p trlui-core --example protocol_probe
