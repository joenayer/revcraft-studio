#!/usr/bin/env bash
# Mechanical guardrails for RevCraft Studio proprietary crates
# (revcraft-rvt-writer + revcraft-cloud-workshare + revcraft-engineering + revcraft-studio-ui).
# Enforces:
#   1. Upstream isolation: 0 diff in crates/core, crates/rvt, crates/cowork, root Cargo.toml vs upstream/main
#   2. Clean-room hygiene: zero binary .rvt/.rfa files committed anywhere in proprietary/ or docs/
#   3. Unsafe code ban: #![forbid(unsafe_code)] present in every proprietary crate lib.rs
#   4. Formatting: cargo fmt --all --check
#   5. Static analysis: cargo clippy --workspace --all-targets --no-deps -- -D warnings
#   6. Unit & round-trip tests: cargo test --workspace
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
export RUST_MIN_STACK="${RUST_MIN_STACK:-16777216}"

echo "==> [1/6] Upstream isolation check (crates/core, crates/rvt, crates/cowork, Cargo.toml)"
if git -C "$REPO_ROOT" rev-parse --verify upstream/main >/dev/null 2>&1; then
  UPSTREAM_BASE="$(git -C "$REPO_ROOT" merge-base HEAD upstream/main)"
  for p in crates/core crates/rvt crates/cowork Cargo.toml; do
    diff_lines="$(git -C "$REPO_ROOT" diff "$UPSTREAM_BASE" -- "$p" | wc -l)"
    untracked_lines="$(git -C "$REPO_ROOT" status --porcelain -- "$p" | wc -l)"
    if [[ "$diff_lines" -ne 0 || "$untracked_lines" -ne 0 ]]; then
      echo "FAIL: $p diverges from upstream merge-base $UPSTREAM_BASE (diff=$diff_lines, untracked=$untracked_lines)" >&2
      exit 1
    fi
  done
  echo "PASS: 0 diff and 0 untracked files vs upstream merge-base $UPSTREAM_BASE across crates/core, crates/rvt, crates/cowork, Cargo.toml"
else
  echo "FAIL: upstream/main remote ref not present (cannot verify upstream isolation)" >&2
  exit 1
fi

echo "==> [2/6] Clean-room binary asset check"
bad_bins="$(find "$REPO_ROOT/proprietary" "$REPO_ROOT/docs" -type f \( -iname '*.rvt' -o -iname '*.rfa' -o -iname '*.rte' -o -iname '*.rft' -o -iname '*.adsklib' \) 2>/dev/null || true)"
if [[ -n "$bad_bins" ]]; then
  echo "FAIL: committed Revit binary assets found (clean-room policy violation):" >&2
  echo "$bad_bins" >&2
  exit 1
fi
echo "PASS: 0 committed .rvt/.rfa/.rte/.rft/.adsklib binary assets"

echo "==> [3/6] #![forbid(unsafe_code)] enforcement"
for entry in "$REPO_ROOT"/proprietary/*/src/lib.rs "$REPO_ROOT"/proprietary/*/src/main.rs "$REPO_ROOT"/proprietary/*/src/bin/*.rs; do
  [[ -f "$entry" ]] || continue
  if ! grep -Eq '^#!\[forbid\(unsafe_code\)\]' "$entry"; then
    echo "FAIL: missing un-commented #![forbid(unsafe_code)] in $entry" >&2
    exit 1
  fi
done
echo "PASS: all proprietary crate entrypoints enforce #![forbid(unsafe_code)]"

echo "==> [4/6] cargo fmt --all --check"
(cd "$REPO_ROOT/proprietary" && cargo fmt --all --check)
echo "PASS: formatting clean"

echo "==> [5/6] cargo clippy --workspace --all-targets --no-deps -j 4 -- -D warnings"
(cd "$REPO_ROOT/proprietary" && nice -n 15 cargo clippy --workspace --all-targets --no-deps -j 4 -- -D warnings)
echo "PASS: 0 clippy warnings"

echo "==> [6/6] cargo test --workspace -j 4"
(cd "$REPO_ROOT/proprietary" && nice -n 15 cargo test --workspace -j 4)
echo "PASS: all proprietary unit & round-trip tests passed"

echo "ALL_PROPRIETARY_GUARDRAILS_PASS"
