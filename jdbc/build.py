"""Build datagen-jdbc.jar with Python 3.8+ and a Java 8+ JDK on PATH or in JAVA_HOME."""

import argparse
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import urllib.request
import zipfile


ROOT = Path(__file__).resolve().parent
CACHE = ROOT.parent / "target" / "jdbc-build" / "deps"
CENTRAL = "https://repo.maven.apache.org/maven2/"
# Maven Central release coordinates and SHA-256 of each unmodified binary.
DEPS = [
    ("com.dameng", "DmJdbcDriver8", "8.1.5.45", "551cbdb59142af00841828a8737cbeae29bcb306db8e026686b580ae01b240db"),
    ("com.github.jsqlparser", "jsqlparser", "4.9", "54bd92662fbc084f4fc6d46728d066841cac3a8a2fae4a82925c9caeac19f754"),
    ("com.fasterxml.jackson.core", "jackson-core", "2.21.9", "755ce7fe06e54a8d61ce52f91d39324da17a854ff8debbb0c553912a8c304a00"),
    ("com.fasterxml.jackson.core", "jackson-databind", "2.21.9", "ab80cc1fca4635a0bfc2406b0abe147cf2407f94fbba9d2d1e04827c96721904"),
    ("com.fasterxml.jackson.core", "jackson-annotations", "2.21", "53ca085f4a150f703f49e1aabd935bd03b43e1ea3d55d135438292af22cef56b"),
]


def dependency(group, artifact, version, digest):
    name = f"{artifact}-{version}.jar"
    path = CACHE / name
    if not path.is_file():
        url = f"{CENTRAL}{group.replace('.', '/')}/{artifact}/{version}/{name}"
        with urllib.request.urlopen(url, timeout=60) as response:
            data = response.read()
        if hashlib.sha256(data).hexdigest() != digest:
            raise ValueError(f"download failed SHA-256 verification: {url}")
        with tempfile.NamedTemporaryFile(dir=CACHE, delete=False) as temp:
            temp.write(data)
        os.replace(temp.name, path)
    elif hashlib.sha256(path.read_bytes()).hexdigest() != digest:
        raise ValueError(f"invalid cached SHA-256: {path}")
    return path


def pack(output, classes, jars):
    entries = {
        "META-INF/MANIFEST.MF": (
            "Manifest-Version: 1.0\r\nMain-Class: datagen.Main\r\n\r\n"
        ).encode("ascii"),
        "META-INF/LICENSE": (ROOT.parent / "LICENSE").read_text(encoding="utf-8").encode(),
        "META-INF/THIRD-PARTY.txt": (ROOT / "THIRD-PARTY.txt").read_text(encoding="utf-8").encode(),
    }
    for resource in (ROOT / "src/main/resources").glob("*.sql"):
        entries[resource.name] = resource.read_bytes()
    services = {}
    for jar in jars:
        with zipfile.ZipFile(jar) as archive:
            for name in archive.namelist():
                upper = name.upper()
                if (name.endswith("/") or name.endswith("module-info.class")
                    or upper.startswith("META-INF/VERSIONS/") or upper in
                    {"META-INF/MANIFEST.MF", "META-INF/INDEX.LIST"}
                    or upper.endswith((".SF", ".RSA", ".DSA"))):
                    continue
                data = archive.read(name)
                if name.startswith("META-INF/services/"):
                    services.setdefault(name, set()).update(data.decode().splitlines())
                    continue
                # Keep each distribution's notices, license texts, manifests and Maven/SBOM
                # metadata. Only its Java 8 implementation is needed in the bundled bridge.
                if upper.startswith("META-INF/") and (
                    upper.split("/")[-1].startswith(("LICENSE", "NOTICE", "DEPENDENCIES"))
                    or upper.startswith("META-INF/SBOM/")
                ):
                    name = f"META-INF/upstream/{jar.stem}/{name[9:]}"
                if name in entries and entries[name] != data:
                    raise ValueError(f"conflicting JAR entry: {name} from {jar}")
                entries[name] = data
            entries[f"META-INF/upstream/{jar.stem}/MANIFEST.MF"] = archive.read("META-INF/MANIFEST.MF")
    for name, lines in services.items():
        entries[name] = ("\n".join(sorted(lines)) + "\n").encode()
    for path in classes.rglob("*.class"):
        entries[path.relative_to(classes).as_posix()] = path.read_bytes()

    with zipfile.ZipFile(output, "w") as archive:
        for name in sorted(entries, key=lambda n: (n != "META-INF/MANIFEST.MF", n)):
            entry = zipfile.ZipInfo(name, (1980, 1, 1, 0, 0, 0))
            entry.create_system = 3
            entry.external_attr = 0o100644 << 16
            archive.writestr(entry, entries[name], zipfile.ZIP_DEFLATED, compresslevel=9)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=ROOT / "datagen-jdbc.jar",
                        help="destination JAR (default: jdbc/datagen-jdbc.jar)")
    destination = parser.parse_args().out.resolve()
    destination.parent.mkdir(parents=True, exist_ok=True)
    CACHE.mkdir(parents=True, exist_ok=True)
    jars = [dependency(*spec) for spec in DEPS]
    javac = str(Path(os.environ["JAVA_HOME"]) / "bin" / "javac") if os.environ.get("JAVA_HOME") else shutil.which("javac")
    if not javac:
        raise SystemExit("Set JAVA_HOME to a Java 8+ JDK or add javac to PATH")
    version = subprocess.check_output([javac, "-version"], stderr=subprocess.STDOUT, text=True)
    level = ["-source", "8", "-target", "8"] if "1.8." in version else ["--release", "8"]
    sources = sorted((ROOT / "src/main/java").rglob("*.java"))
    with tempfile.TemporaryDirectory(dir=destination.parent) as temp:
        classes = Path(temp) / "classes"
        classes.mkdir()
        subprocess.run([javac, *level, "-encoding", "UTF-8", "-g:none", "-proc:none",
                        "-d", str(classes), "-classpath", os.pathsep.join(map(str, jars)),
                        *map(str, sources)], check=True)
        output = Path(temp) / "datagen-jdbc.jar"
        pack(output, classes, jars)
        output.replace(destination)
    print(destination)


if __name__ == "__main__":
    main()
