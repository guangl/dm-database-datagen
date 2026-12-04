"""Enforce independent exact line-coverage thresholds for production Rust and Java."""
from pathlib import Path
import sys
import xml.etree.ElementTree as ET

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
report = ET.parse(sys.argv[2])
java_root = Path("jdbc/src/main/java")
java_sources = {p.relative_to(java_root).as_posix() for p in java_root.rglob("*.java")}
reported_sources = {
    f"{package.attrib['name']}/{source.attrib['name']}"
    for package in report.findall("package")
    for source in package.findall("sourcefile")
}
if java_sources != reported_sources:
    sys.exit("Missing Java source coverage")
counter = report.find("counter[@type='LINE']")
covered, missed = int(counter.get("covered")), int(counter.get("missed"))
passed = True
for language, hits, total in [
    ("Rust", sum(h for h, _ in files.values()), sum(n for _, n in files.values())),
    ("Java JDBC", covered, covered + missed),
]:
    print(f"{language}: {hits}/{total} lines ({100 * hits / total:.2f}%)")
    passed &= hits * 100 >= total * 95
sys.exit(0 if passed else "Each language must cover at least 95% of production lines")
