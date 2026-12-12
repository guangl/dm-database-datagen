"""Require full production Rust coverage in cargo-llvm-cov's LCOV report."""
from pathlib import Path
import sys

src = Path("src").resolve()
expected = set(src.rglob("*.rs")) - set(src.rglob("tests.rs"))
seen = set()
errors = []
lines = functions = 0
for record in Path(sys.argv[1]).read_text().split("end_of_record"):
    entries = record.splitlines()
    name = next((s[3:] for s in entries if s.startswith("SF:")), None)
    if name is None:
        continue
    path = Path(name).resolve()
    if path not in expected:
        continue
    label = path.relative_to(src.parent)
    if path in seen:
        errors.append(f"{label}: duplicate source record")
    seen.add(path)
    counts = {}
    summary = {}
    for entry in entries:
        key, _, value = entry.partition(":")
        if key == "DA":
            number, hits, *_ = value.split(",")
            counts[int(number)] = int(hits)
        elif key in {"LF", "LH", "FNF", "FNH"}:
            summary[key] = int(value)

    if not counts or len(summary) != 4:
        errors.append(f"{label}: missing line or function data")
        continue
    # LLVM may count several instantiations at the same source location.
    # Check both per-line counts and summary totals without rounding.
    missed = sorted(n for n, hits in counts.items() if hits <= 0)
    if missed:
        errors.append(f"{label}: uncovered lines {missed}")
    for found, hit, kind in [("LF", "LH", "lines"), ("FNF", "FNH", "functions")]:
        if summary[found] <= 0 or summary[hit] != summary[found]:
            errors.append(f"{label}: {summary[hit]}/{summary[found]} {kind} covered")
    lines += len(counts)
    functions += summary["FNF"]

for path in sorted(expected - seen):
    errors.append(f"{path.relative_to(src.parent)}: missing Rust coverage")
if not seen or errors:
    sys.exit("\n".join(["Rust line and function coverage must reach 100%", *errors]))
print(f"Rust: {lines}/{lines} lines, {functions}/{functions} functions (100.00%)")
