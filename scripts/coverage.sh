#!/usr/bin/env bash
# Run the Rust line coverage check with fresh instrumentation data.
set -euo pipefail
cd "$(dirname "$0")/.."
out="$PWD/target/coverage"
mkdir -p "$out"
run=$(mktemp -d "$out/run.XXXXXX")
trap 'rm -rf "$run"' EXIT
export CARGO_TARGET_DIR="$run/rust"
if [[ -z ${LLVM_COV:-} && $(uname) == Darwin ]] && command -v brew >/dev/null; then
  llvm_major=$(rustc -vV | awk '/LLVM version:/ {split($3,a,"."); print a[1]}')
  prefix=$(brew --prefix "llvm@$llvm_major" 2>/dev/null || true)
  if [[ -x "$prefix/bin/llvm-cov" ]]; then
    export LLVM_COV="$prefix/bin/llvm-cov" LLVM_PROFDATA="$prefix/bin/llvm-profdata"
  fi
fi
env_setup=$(cargo llvm-cov show-env --sh)
eval "$env_setup"
cargo test --locked
cargo build --locked
binary="$CARGO_TARGET_DIR/debug/datagen"
python3 tests/repro/roundtrip.py "$binary"
sh tests/platform/test-shell.sh "$binary"

cargo llvm-cov report --lcov --output-path "$out/rust.info"
python3 scripts/check-coverage.py "$out/rust.info"
