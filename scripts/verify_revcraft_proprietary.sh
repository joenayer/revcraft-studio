#!/usr/bin/env bash
# Mechanical guardrails for the RevCraft Studio proprietary crates (every member of proprietary/Cargo.toml).
# Enforces:
#   1. Upstream isolation: 0 diff in crates/core, crates/rvt, crates/cowork, root Cargo.toml vs the last merged upstream commit
#   2. Clean-room hygiene: zero Revit binary files anywhere in the repository
#   3. Unsafe code ban: #![forbid(unsafe_code)] present in every proprietary crate entrypoint
#   4. Formatting: cargo fmt --all --check
#   5. Static analysis: cargo clippy --workspace --all-targets --no-deps -- -D warnings
#   6. Unit & round-trip tests: cargo test --workspace
# Checks 5 and 6 run side by side on a machine with 8 threads or more.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"

echo "==> [1/6] Upstream isolation check (crates/core, crates/rvt, crates/cowork, Cargo.toml)"
if ! git -C "$REPO_ROOT" rev-parse --verify --quiet upstream/main >/dev/null; then
  echo "FAIL: upstream/main remote ref not present (cannot verify upstream isolation)" >&2
  exit 1
fi
# The merge base, not upstream's tip: upstream moves on by itself, and that is not a change made here.
if ! base="$(git -C "$REPO_ROOT" merge-base HEAD upstream/main)"; then
  echo "FAIL: no common commit with upstream/main (a shallow clone? fetch the full history)" >&2
  exit 1
fi
for p in crates/core crates/rvt crates/cowork Cargo.toml; do
  diff_lines="$(git -C "$REPO_ROOT" diff "$base" -- "$p" | wc -l)"
  untracked_lines="$(git -C "$REPO_ROOT" status --porcelain -- "$p" | wc -l)"
  if [[ "$diff_lines" -ne 0 || "$untracked_lines" -ne 0 ]]; then
    echo "FAIL: $p diverges from upstream ${base:0:8} (diff=$diff_lines, untracked=$untracked_lines)" >&2
    exit 1
  fi
done
echo "PASS: 0 diff and 0 untracked files vs upstream ${base:0:8} across crates/core, crates/rvt, crates/cowork, Cargo.toml"

echo "==> [2/6] Clean-room binary asset check"
bad_bins="$(git -C "$REPO_ROOT" ls-files --cached --others --exclude-standard | grep -iE '\.(rvt|rfa|rte|rft|adsklib)"?$' || true)"
if [[ -n "$bad_bins" ]]; then
  echo "FAIL: Revit binary assets found (clean-room policy violation):" >&2
  echo "$bad_bins" >&2
  exit 1
fi
echo "PASS: 0 .rvt/.rfa/.rte/.rft/.adsklib files in the repository"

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

# Runs one cargo command with its output in a log, shown whole when it fails. A build folder of its own for each, since cargo
# locks the folder it builds in.
part() {
  local name="$1" dir="$2" log
  shift 2
  mkdir -p "$dir"
  log="$dir/gate-$name.log"
  if (cd "$REPO_ROOT/proprietary" && CARGO_TARGET_DIR="$dir" nice -n 15 cargo "$@") >"$log" 2>&1; then
    grep -E '^test result' "$log" || true
    echo "PASS: cargo $*"
  else
    cat "$log" >&2
    echo "FAIL: cargo $*" >&2
    return 1
  fi
}

failed=0
echo "==> [5/6] cargo clippy --workspace --all-targets --no-deps -j 4 -- -D warnings"
part clippy "$CARGO_TARGET_DIR" clippy --workspace --all-targets --no-deps -j 4 -- -D warnings &
clippy=$!
if (( $(nproc 2>/dev/null || echo 1) < 8 )); then
  wait "$clippy" || failed=1
fi
echo "==> [6/6] cargo test --workspace -j 4"
part test "$CARGO_TARGET_DIR/gate-test" test --workspace -j 4 || failed=1
wait "$clippy" || failed=1
if (( failed )); then
  echo "PROPRIETARY_GUARDRAILS_FAIL" >&2
  exit 1
fi

echo "ALL_PROPRIETARY_GUARDRAILS_PASS"
