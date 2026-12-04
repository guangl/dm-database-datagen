"""Enforce the line coverage threshold for production Rust."""
from pathlib import Path
import sys

src = Path("src").resolve()
files = {}
for record in Path(sys.argv[1]).read_text().split("end_of_record"):
    lines = record.splitlines()
    name = next((line[3:] for line in lines if line.startswith("SF:")), None)
    if name is None:
        continue
    path = Path(name).resolve()
    if src not in path.parents or path.name == "tests.rs":
        continue
    data = [int(line.split(",")[1]) for line in lines if line.startswith("DA:")]
    files[path] = sum(n > 0 for n in data), len(data)
missing = set(src.rglob("*.rs")) - set(src.rglob("tests.rs")) - files.keys()
if missing:
    sys.exit(f"Missing Rust coverage for {missing}")
hits = sum(h for h, _ in files.values())
total = sum(n for _, n in files.values())
print(f"Rust: {hits}/{total} lines ({100 * hits / total:.2f}%)")
sys.exit(0 if hits * 100 >= total * 95 else "Rust coverage must reach 95%")
