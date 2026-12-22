#!/usr/bin/env bash
# Codified mechanical guardrail for RevCraft Studio's `revcraft-engineering` WASM plugin
# and RevCraft -> BIMCraft IFC4X3 swept-solid round-trip.
set -euo pipefail

STUDIO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PLUGIN_DIR="$STUDIO_ROOT/plugins/revcraft-engineering"
CLI="$STUDIO_ROOT/target/release/bimcraft-cli"
REVCRAFT_ROOT="${REVCRAFT_ROOT:-/home/joelmayer/workspace/revcraft}"
TMP_DIR="/tmp/revcraft_studio_guardrail"
mkdir -p "$TMP_DIR"

echo ">> [1/6] Checking upstream crates/core isolation (git diff upstream/main -- crates/core)..."
cd "$STUDIO_ROOT"
if git rev-parse --verify upstream/main >/dev/null 2>&1; then
  CORE_DIFF="$(git diff upstream/main -- crates/core)"
  if [[ -n "$CORE_DIFF" ]]; then
    echo "GUARDRAIL VIOLATION: upstream crates/core was modified!"
    git diff --stat upstream/main -- crates/core
    exit 1
  fi
  echo "OK: crates/core has 0 diff against upstream/main."
else
  echo "WARN: upstream/main ref not present; skipping upstream diff check."
fi

echo ">> [2/6] Checking upstream Apache-2.0/MIT attribution & NOTICE files..."
for f in LICENSE-APACHE LICENSE-MIT NOTICE; do
  if [[ ! -f "$STUDIO_ROOT/$f" ]]; then
    echo "GUARDRAIL VIOLATION: missing upstream attribution file $f"
    exit 1
  fi
done
echo "OK: upstream LICENSE-APACHE, LICENSE-MIT, and NOTICE preserved."

echo ">> [3/6] Running plugin unit tests & building wasm32-unknown-unknown..."
cd "$PLUGIN_DIR"
cargo test --quiet
cargo build --release --target wasm32-unknown-unknown --quiet
cp target/wasm32-unknown-unknown/release/revcraft_engineering.wasm revcraft_engineering.wasm
if command -v wasm-opt >/dev/null 2>&1; then
  wasm-opt -Os revcraft_engineering.wasm -o revcraft_engineering.wasm
fi

python3 - << 'EOF'
MAX_WASM_BYTES = 1280 * 1024  # 1.25 MiB size budget (keeps opt-level="s" fuel-safe)
with open("revcraft_engineering.wasm", "rb") as f:
    data = f.read()
size = len(data)
assert size > 16384, f"Unexpectedly small wasm: {size} bytes"
assert size <= MAX_WASM_BYTES, f"GUARDRAIL VIOLATION: revcraft_engineering.wasm ({size/1024:.1f} KiB) exceeds {MAX_WASM_BYTES/1024:.0f} KiB budget!"
assert b"wasi_snapshot_preview1" not in data, "GUARDRAIL VIOLATION: WASI import found in plugin wasm!"
print(f"OK: revcraft_engineering.wasm verified ({size/1024:.1f} KiB / {MAX_WASM_BYTES/1024:.0f} KiB budget [{size*100.0/MAX_WASM_BYTES:.1f}%], 0 WASI imports).")
EOF

echo ">> [4/6] Verifying RevCraft -> BIMCraft IFC4X3 swept-solid round-trip..."
IFC_OUT="$TMP_DIR/two_story_office.ifc"
GLB_OUT="$TMP_DIR/two_story_office.glb"
if [[ -d "$REVCRAFT_ROOT" ]]; then
  (cd "$REVCRAFT_ROOT" && cargo run -p revcraft-cli --quiet -- eval examples/two_story_office.rcp --out "$IFC_OUT")
else
  echo "GUARDRAIL VIOLATION: REVCRAFT_ROOT not found at $REVCRAFT_ROOT"
  exit 1
fi
INFO_JSON="$("$CLI" info "$IFC_OUT")"
python3 - "$INFO_JSON" << 'EOF'
import json, sys
info = json.loads(sys.argv[1])
elems = info.get("counts") or info.get("elements") or {}
for cat in ["wall", "window", "door", "floor", "roof", "column", "beam", "footing", "room", "duct", "pipe", "level"]:
    assert elems.get(cat, 0) > 0, f"GUARDRAIL VIOLATION: IFC round-trip missing category '{cat}': {elems}"
print(f"OK: bimcraft-cli info imported all 12 categories ({sum(elems.values())} elements).")
EOF
CONV_JSON="$("$CLI" convert "$IFC_OUT" "$GLB_OUT")"
python3 - "$CONV_JSON" << 'EOF'
import json, sys
conv = json.loads(sys.argv[1])
assert conv.get("elements", 0) >= 20, f"Too few 3D GLB elements: {conv}"
assert conv.get("triangles", 0) >= 500, f"Too few 3D GLB triangles: {conv}"
print(f"OK: bimcraft-cli convert produced GLB ({conv['elements']} elements, {conv['triangles']} triangles).")
EOF

echo ">> [5/6] Running 34/34 live bimcraft-cli plugin command matrix..."
export BIMCRAFT_PLUGINS="$STUDIO_ROOT/plugins"
for MODEL_LABEL in "sample:--sample" "ifc:$IFC_OUT"; do
  LABEL="${MODEL_LABEL%%:*}"
  ARG="${MODEL_LABEL#*:}"
  for CMD in \
    'plugin:revcraft-engineering:fea_check {}' \
    'plugin:revcraft-engineering:bem_daylight {"preset":"nycecc2020"}' \
    'plugin:revcraft-engineering:schedule_4d5d {"cci":1.0}' \
    'plugin:revcraft-engineering:rebar_schedule {"rounding":"ceil25","strict_bs8666":true}' \
    'plugin:revcraft-engineering:structural_code_check {"code":"both","grade":"C30/37"}' \
    'plugin:revcraft-engineering:mep_network_analysis {"reservoir_head_m":30.0,"target_friction_pa_m":0.8}' \
    'plugin:revcraft-engineering:code_compliance {"strict_metric_815mm":false,"format":"sarif"}' \
    'plugin:revcraft-engineering:quantity_takeoff {"cci":1.0,"format":"csv"}' \
    'plugin:revcraft-engineering:saf_analytical_export {"snap_tol_m":0.05,"format":"csv_bundle"}' \
    'plugin:revcraft-engineering:thermal_envelope_check {"preset":"ashrae90_1"}' \
    'plugin:revcraft-engineering:plan_svg_export {"view":"plan"}' \
    'plugin:revcraft-engineering:parametric_formula_solver {"variables":{"span_m":6.0},"formulas":{"depth_mm":"round(span_m * 1000 / 12)","openings":"window_count + door_count"}}' \
    'plugin:revcraft-engineering:dxf_plan_export {}' \
    'plugin:revcraft-engineering:mep_segment_sizer {"medium":"air","shape":"round","diameter_mm":400,"flow_l_s":500}' \
    'plugin:revcraft-engineering:clash_lint_audit {"include_mep":true}' \
    'plugin:revcraft-engineering:pdf_sheet_export {"sheet_size":"a3","include_base64":true}' \
    'plugin:revcraft-engineering:engineering_audit {"preset":"nycecc2020","cci":1.0}'; do
    CNAME=$(echo "$CMD" | awk '{print $1}')
    OUT="$("$CLI" run $ARG --cmd "$CMD" 2>&1)"
    if echo "$OUT" | grep -q "it failed:"; then
      echo "GUARDRAIL VIOLATION [$LABEL / $CNAME]: $OUT"
      exit 1
    fi
  done
done
echo "OK: 34/34 live bimcraft-cli plugin commands PASS."

echo ">> [6/6] Running live bimcraft-cli MCP stdio discovery & execution smoke..."
python3 - "$CLI" "$IFC_OUT" "$BIMCRAFT_PLUGINS" << 'EOF'
import json, os, subprocess, sys

cli, ifc, pdir = sys.argv[1], sys.argv[2], sys.argv[3]
env = os.environ.copy()
env["BIMCRAFT_PLUGINS"] = pdir
proc = subprocess.Popen(
    [cli, "mcp", "--read-only", ifc],
    stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=env
)
def rpc(req):
    proc.stdin.write(json.dumps(req) + "\n")
    proc.stdin.flush()
    return json.loads(proc.stdout.readline())

rpc({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "guardrail", "version": "1.0"}}})
proc.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
proc.stdin.flush()

lc = rpc({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "list_commands", "arguments": {"query": "revcraft-engineering"}}})
lc_text = lc["result"]["content"][0]["text"]
for cid in ["fea_check", "bem_daylight", "schedule_4d5d", "rebar_schedule", "structural_code_check", "mep_network_analysis", "code_compliance", "quantity_takeoff", "saf_analytical_export", "thermal_envelope_check", "plan_svg_export", "parametric_formula_solver", "dxf_plan_export", "mep_segment_sizer", "clash_lint_audit", "pdf_sheet_export", "engineering_audit"]:
    assert f"plugin:revcraft-engineering:{cid}" in lc_text, f"Missing {cid} in MCP list_commands"

ex = rpc({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "execute", "arguments": {"command": "plugin:revcraft-engineering:engineering_audit", "params": {"preset": "nycecc2020", "cci": 1.0}}}})
assert not ex["result"].get("isError"), ex
assert "revcraft_engineering_audit" in ex["result"]["content"][0]["text"]
assert "rebar_schedule" in ex["result"]["content"][0]["text"]
assert "structural_code" in ex["result"]["content"][0]["text"]
assert "mep_network" in ex["result"]["content"][0]["text"]
assert "code_compliance" in ex["result"]["content"][0]["text"]
assert "quantity_takeoff" in ex["result"]["content"][0]["text"]
proc.terminate()
proc.wait(timeout=5)
print("OK: live bimcraft-cli MCP discovered all 17 commands & executed engineering_audit.")
EOF

echo "ALL 6/6 REVCRAFT-STUDIO PLUGIN & IFC ROUND-TRIP GUARDRAILS PASSED."
