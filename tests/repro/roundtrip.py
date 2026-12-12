"""Offline SQL round-trip regression. Run after cargo build with the binary as argv[1]."""
import json
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile

BIN = Path(sys.argv[1]).resolve()
FIXTURE = Path(__file__).resolve().parents[1] / "fixtures/orders.snapshot.json"


def run(*args):
    return subprocess.check_output([BIN, "repro", *args], text=True)


with tempfile.TemporaryDirectory() as directory:
    root = Path(directory)
    subprocess.run([BIN, "init"], cwd=root, check=True)
    config = root / "datagen.toml"
    initial = config.read_bytes()
    assert subprocess.run([BIN, "init"], cwd=root, capture_output=True).returncode
    assert config.read_bytes() == initial
    subprocess.run([BIN, "capture"], cwd=root, check=True)
    new_case = (root / "case.json").read_bytes()
    load = root / "load.sql"
    run("sql", "--case", root / "case.json", "--layout", config, "-o", load)
    inserts = [line for line in load.read_text().splitlines() if line.startswith("INSERT")]
    assert inserts == [
        'INSERT INTO "APP"."ORDERS" ("ID","TENANT","STATUS") VALUES (1,1,1);',
        'INSERT INTO "APP"."ITEMS" ("ID","ORDER_ID") VALUES (1,1);',
        'INSERT INTO "APP"."ITEMS" ("ID","ORDER_ID") VALUES (2,1);',
    ]
    snapshot_toml = root / "snapshot.toml"
    groups_csv = root / "groups.csv"
    file_args = ["--layout", config, "--groups", groups_csv, "--snapshot", snapshot_toml]
    assert json.loads(run("compare", *file_args, "--case", root / "case.json"))["groups_equal"]
    groups_csv.write_text('\ufeff"PARENTS",B,FANOUT,A\r\n1,1,2,1\r\n', encoding="utf-8")
    assert run("pack", *file_args).encode() == new_case
    groups_csv.write_text("a,b,fanout,parents\n")
    assert json.loads(run("pack", *file_args))["groups"] == []
    for bad in ["a,b,fanout,a\n", "a,b,fanout,parents\n1,1,-1,2\n", "a,b,fanout,parents\n1,1,2\n"]:
        groups_csv.write_text(bad)
        failure = subprocess.run([BIN, "capture"], cwd=root, capture_output=True)
        assert failure.returncode and b"groups.csv" in failure.stderr and (root / "case.json").read_bytes() == new_case
    groups_csv.write_text("a,b,fanout,parents\n1,1,2,1\n")
    plan_csv = root / "plan.csv"
    plan_csv.write_text('LEVEL_ID,OPERATION,TAB_NAME,IDX_NAME,SCAN_TYPE,ROW_NUMS\n0,CSCN2,ORDERS,,,1\n')
    metrics_csv = root / "metrics.csv"
    metrics_csv.write_text('actual_rows,elapsed_us,spill_bytes\n1,20,\n')
    historical = json.loads(run("pack", *file_args, "--incident-plan", plan_csv, "--runtime", metrics_csv))
    assert historical["incident_plan"] and historical["runtime"] == [{"actual_rows":1,"elapsed_us":20,"spill_bytes":None}]
    examples = FIXTURE.parents[2] / "examples"
    for filename in ["snapshot.json", "groups.json"]:
        (root / filename).write_bytes((examples / filename).read_bytes())
    subprocess.run([BIN, "capture"], cwd=root, check=True)
    sample = root / "case.json"
    expected = run("pack", "--layout", config, "--groups", root / "groups.json", "--snapshot", root / "snapshot.json")
    assert sample.read_bytes() == new_case == expected.encode()
    for fmt in ["toml","json"]:
        preview = subprocess.check_output([BIN,"from-sql","--snapshot",root / ("snapshot."+fmt)])
        rows = subprocess.check_output([BIN,"from-sql","--rows","--snapshot",root / ("snapshot."+fmt)])
        preview = json.loads(preview)
        del preview["query"]["sql"]  # The TOML example formats the query across several lines.
        if fmt == "toml":
            new_preview, new_rows = preview, rows
        else:
            assert preview == new_preview and rows == new_rows
    for protected in [config, snapshot_toml, groups_csv]:
        assert subprocess.run([BIN, "capture", "-c", config, "-o", protected], capture_output=True).returncode
    assert "DENSE_RANK" in run("profile", "--layout", config)
    config.write_text('[source]\npassword = "obsolete-password"')
    obsolete = subprocess.run([BIN, "capture"], cwd=root, capture_output=True, text=True)
    assert obsolete.returncode and "配置无效" in obsolete.stderr and "obsolete-password" not in obsolete.stderr
    assert sample.read_text() == expected
    config.write_bytes(initial)
    layout = {
        "parent": {"schema": "main", "name": "P"},
        "child": {"schema": "main", "name": "C"},
        "parent_id": "ID", "child_id": "ID", "foreign_key": "PID",
        "filter_a": "TENANT", "filter_b": "STATUS", "indexes": ["IX_STATUS"]
    }
    layout_file = root / "layout.json"
    layout_file.write_text(json.dumps(layout))
    profile = run("profile", "--layout", layout_file)
    ddl = """CREATE TABLE dual(x); INSERT INTO dual VALUES(1);
             CREATE TABLE p(id INTEGER PRIMARY KEY,tenant INTEGER,status INTEGER);
             CREATE TABLE c(id INTEGER PRIMARY KEY,pid INTEGER REFERENCES p(id));"""

    def database():
        db = sqlite3.connect(":memory:")
        db.row_factory = sqlite3.Row
        db.executescript(ddl)
        return db

    def measure(db, a, b):
        return [dict(row) for row in db.execute(profile, {"a": a, "b": b})]

    # The sentinel for an invalid relationship must also catch parents whose
    # IDs are duplicated or NULL when the source has no declared primary key.
    for values in ["(1,74,55),(1,8,66)", "(NULL,74,55)"]:
        invalid = database()
        invalid.executescript("DROP TABLE p; CREATE TABLE p(id,tenant,status); INSERT INTO p VALUES " + values)
        assert any(row["parents"] == -1 for row in measure(invalid, 74, 55))
        invalid.close()

    source = database()
    source.executescript("""INSERT INTO p VALUES(41,74,55),(52,74,55),(63,8,NULL),(64,9,66);
                            INSERT INTO c VALUES(12,41),(15,41),(18,52);""")
    groups = root / "groups.json"
    groups.write_text(json.dumps(measure(source, 74, 55)))
    raw = json.loads(FIXTURE.read_text())
    child, parent = raw["tables"]
    for table, name, cols in [(parent, "P", ["ID", "OTHER", "TENANT", "STATUS"]),
                              (child, "C", ["ID", "PID"])]:
        table["name"] = {"schema": "main", "name": name}
        for col, new_name in zip(table["columns"], cols):
            col["name"] = new_name
    # Keep the exported SQL, roots and foreign key consistent with the renamed fixture.
    raw["sql"] = 'SELECT * FROM "main".P p JOIN "main".C c ON p.ID=c.PID'
    raw["roots"] = [parent["name"], child["name"]]
    parent["foreign_keys"] = []
    child["foreign_keys"] = [{"columns": ["PID"], "parent": parent["name"], "parent_columns": ["ID"]}]
    plan = raw["source_plan"]
    for row in plan["rows"]:
        if row[5] == "ORDERS":
            row[5] = "P"
    snapshot = root / "snapshot.json"
    snapshot.write_text(json.dumps(raw))
    case = root / "case.json"
    shared = ["--layout", layout_file, "--groups", groups, "--snapshot", snapshot]
    run("pack", *shared, "-o", case)
    payload = case.read_text()
    for secret in ["已付", "IX_STATUS", "JDBC_DEMO", "TENANT", "395121306", "CREATE TABLE"]:
        assert secret not in payload
    sql = run("sql", "--case", case, "--layout", layout_file, "--stats-after", "2")
    assert [line for line in sql.splitlines() if line.startswith("CALL SP_COL")] == [
        "CALL SP_COL_STAT_INIT('main','P','ID');",
        "CALL SP_COL_STAT_INIT('main','P','TENANT');",
        "CALL SP_COL_STAT_INIT('main','P','STATUS');",
        "CALL SP_COL_STAT_INIT('main','C','PID');",
    ]
    assert [len(t["columns"]) for t in json.loads(payload)["stats"]] == [3, 1]
    child["columns"][0]["distinct"] = 99999
    parent["columns"][1]["distinct"] = 88888
    snapshot.write_text(json.dumps(raw))
    target = database()
    target.executescript("BEGIN;\n" + "\n".join(line for line in sql.splitlines()
                                                if not line.startswith("CALL ")))
    assert measure(target, 1, 1) == measure(source, 74, 55)
    report = json.loads(run("compare", "--case", case, *shared))
    assert report["compared_stats_equal"] and report["groups_equal"] and not report["operator_differences"]
    # Sparse codes in a hand-written file and an older case must round-trip
    # through the same independent DENSE_RANK expressions as a fresh profile.
    sparse = [
        dict(a=9, b=5, parents=2, fanout=1),
        dict(a=5, b=99, parents=1, fanout=0),
        dict(a=5, b=1, parents=1, fanout=2),
        dict(a=0, b=5, parents=1, fanout=1),
    ]
    groups.write_text(json.dumps(sparse))
    dense = json.loads(run("pack", *shared))["groups"]
    assert [(g["a"], g["b"]) for g in dense] == [(0, 2), (2, 1), (2, 3), (3, 2)]
    old_case = root / "sparse.json"
    old_case.write_text(json.dumps(dict(json.loads(payload), groups=sparse)))
    sparse_sql = run("sql", "--case", old_case, "--layout", layout_file)
    restored = database()
    restored.executescript("\n".join(line for line in sparse_sql.splitlines()
                                     if line.startswith("INSERT")))
    measured = measure(restored, 1, 1)
    assert measured == dense
    groups.write_text(json.dumps(measured))
    assert json.loads(run("compare", "--case", old_case, *shared))["groups_equal"]
    groups.write_text(json.dumps(measure(source, 74, 55)))

    legacy = json.loads(payload)
    legacy["version"] = 1
    legacy["stats"][1]["columns"].insert(0, {"distinct": 123, "nulls": 0, "bucket_counts": []})
    legacy_file = root / "legacy.json"
    legacy_file.write_text(json.dumps(legacy))
    assert json.loads(run("compare", "--case", legacy_file, *shared))["compared_stats_equal"]
    assert run("sql", "--case", legacy_file, "--layout", layout_file, "--stats-after", "2") == sql
    plan["rows"][0][9] = "999"
    snapshot.write_text(json.dumps(raw))
    report = json.loads(run("compare", "--case", case, *shared))
    assert report["operator_differences"][0]["target"]["estimate"] == 999
    source.execute("INSERT INTO c VALUES(99,999)")
    groups.write_text(json.dumps(measure(source, 74, 55)))
    assert subprocess.run([BIN, "repro", "pack", *shared, "-o", case],
                          capture_output=True).returncode != 0
    assert case.read_text() == payload
    def reject(*args, message):
        result = subprocess.run([BIN, "repro", *args], capture_output=True)
        assert result.returncode != 0 and message in result.stderr.decode(), result.stderr.decode()

    groups.write_text(json.dumps(measure(target, 1, 1)))
    metrics = root / "metrics.json"
    metrics.write_text(json.dumps([{"actual_rows": i} for i in range(len(plan["rows"]))]))
    incident = root / "incident.json"
    incident.write_text(json.dumps(plan))
    run("pack", *shared, "--incident-plan", incident, "--runtime", metrics, "-o", case)
    comparison = json.loads(run("compare", "--case", case, *shared, "--runtime", metrics))
    assert comparison["incident_plan"] and comparison["target_runtime"] == comparison["baseline_runtime"]
    metrics.write_text("[]")
    reject("compare", "--case", case, *shared, "--runtime", metrics, message="节点数不同")
    reject("compare", "--case", case, *shared, "-o", case, message="覆盖输入")
    reject("profile", "--layout", layout_file, "-o", layout_file, message="覆盖输入")
    reject("sql", "--case", case, "--layout", layout_file, "-o", case, message="覆盖输入")
    reject("sql", "--case", case, "--layout", layout_file, "--stats-after", "200", message="超出父表行数")
    assert run("sql", "--case", case, "--layout", layout_file, "--stats-after", "0").startswith("CALL SP_TAB_STAT")
    for field, value, expected in [
        ("OPERATION","unrecognized","未收录的算子"), ("SCAN_TYPE","sideways","扫描类型"),
        ("IDX_NAME","missing","索引未映射"), ("TAB_NAME","missing","计划表未映射")
    ]:
        bad = json.loads(incident.read_text())
        bad["rows"][0][bad["columns"].index(field)] = value
        raw["source_plan"] = bad
        snapshot.write_text(json.dumps(raw))
        reject("pack", *shared, message=expected)
    raw["source_plan"] = plan
    snapshot.write_text(json.dumps(raw))
    group = dict(a=1,b=1,parents=1,fanout=0)
    for rows,expected in [([group,group],"重复分组"),([dict(group,parents=0)],"无效分组"),
                          ([dict(group,parents=2**63)],"BIGINT")]:
        groups.write_text(json.dumps(rows))
        reject("pack", *shared, message=expected)
    for changes, expected in [({"indexes":["I","I"]},"重复索引"),({"filter_a":"STATUS"},"不同的表和列")]:
        layout_file.write_text(json.dumps({**layout,**changes}))
        reject("profile", "--layout", layout_file, message=expected)
