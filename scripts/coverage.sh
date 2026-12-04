#!/usr/bin/env bash
# Run both production-code line gates with fresh instrumentation data.
set -euo pipefail
cd "$(dirname "$0")/.."
out="$PWD/target/coverage"
mkdir -p "$out/tools"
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

java_bin=${JAVA_HOME:+"${JAVA_HOME}/bin/"}
mkdir -p "$run/classes" "$run/fixtures"
jar="$PWD/jdbc/datagen-jdbc.jar"
find jdbc/src/main/java -name '*.java' -print > "$run/java-sources"
"${java_bin}javac" --release 8 -g -cp "$jar" -d "$run/classes" "@$run/java-sources"
"${java_bin}javac" --release 8 -cp "$run/classes:$jar" -d "$run/fixtures" tests/fixtures/jdbc/FixtureDriver.java

fetch_jacoco() {
  local id=$1 classifier=$2 hash=$3 file="$out/tools/$1.jar"
  if [[ ! -f "$file" ]]; then
    curl -fsSL --retry 3 "https://repo.maven.apache.org/maven2/org/jacoco/org.jacoco.$id/0.8.14/org.jacoco.$id-0.8.14-$classifier.jar" -o "$run/$id.jar"
    mv "$run/$id.jar" "$file"
  fi
  python3 -c 'import hashlib, pathlib, sys; sys.exit(hashlib.sha256(pathlib.Path(sys.argv[1]).read_bytes()).hexdigest() != sys.argv[2])' "$file" "$hash"
}
fetch_jacoco agent runtime 3fb76eea65f81bd9415202bab34b6571728841dff1ab8e6bbe81adc2e299face
fetch_jacoco cli nodeps 811c7f8c6b358c5d68a8973cfa867f6892be7a671b697a4b13c4b447e6daf75c
java=$(command -v "${java_bin}java")
python3 tests/jdbc/contract.py "$binary" "$java" "$run/classes" "$run/fixtures" "$jar" "$out/tools/agent.jar" "$run/java.exec"
"$java" -jar "$out/tools/cli.jar" report "$run/java.exec" --classfiles "$run/classes" --xml "$out/java.xml"
cargo llvm-cov report --lcov --output-path "$out/rust.info"
python3 scripts/check-coverage.py "$out/rust.info" "$out/java.xml"
