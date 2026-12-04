"""Run JDBC/CLI contract tests against an isolated catalog and transaction fixture."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

binary, java, classes, fixtures, jar, agent, dest = [Path(arg).resolve() for arg in sys.argv[1:]]
env = dict(os.environ)
for side in ("SOURCE", "TARGET"):
    for field, value in [("URL", "jdbc:dm://fixture"), ("USER", "test_" + side.lower()), ("PASSWORD", "fixture")]:
        env[f"DM_{side}_JDBC_{field}"] = value
env.update(FIXTURE_JAVA=str(java), FIXTURE_CP=os.pathsep.join(map(str, [fixtures, classes, jar])),
           FIXTURE_AGENT=f"-javaagent:{agent}=destfile={dest},includes=datagen.*")


def execute(args, *, input=None, failure=None, cwd=None, **options):
    result = subprocess.run(args, env={**env, **options}, input=input, cwd=cwd, capture_output=True)
    if failure is None:
        assert result.returncode == 0, result.stderr.decode()
    else:
        assert result.returncode and failure in result.stderr.decode(), result.stderr.decode()
    return result.stdout


with tempfile.TemporaryDirectory() as work:
    root = Path(work)
    wrapper = root / "bin" / "java"
    wrapper.parent.mkdir()
    wrapper.write_text('#!/bin/sh\nshift 3\nexec "$FIXTURE_JAVA" "$FIXTURE_AGENT" -cp "$FIXTURE_CP" datagen.FixtureDriver "$@"\n')
    wrapper.chmod(0o755)
    env["JAVA_HOME"] = str(root)
    jdbc = [str(java), env["FIXTURE_AGENT"], "-cp", env["FIXTURE_CP"], "datagen.FixtureDriver"]
    cli = [str(binary), "from-sql"]
    sql = "WITH r AS (SELECT * FROM APP.T) SELECT t.* FROM (APP.T t JOIN r ON r.ID=t.ID) WHERE t.K=1;"
    sqlfile = root / "query.sql"
    sqlfile.write_bytes(sql.encode("utf-16"))
    audit = root / "audit"
    for mode in ("", "existing"):
        result = json.loads(execute(cli + ["--sql-file", str(sqlfile), "--apply"],
                                    FIXTURE_MODE=mode, FIXTURE_AUDIT=str(audit)))
        assert result["target_plan"]["rows"] == [["SCAN"]]
        events = audit.read_text().splitlines()
        assert "inserted 10" in events and "commitnull" in events
        assert any("CREATE TABLE" in e for e in events) == (not mode)
    assert json.loads(execute(cli + ["--sql-file", "-"], input=sql.encode()))["mode"] == "preview"
    snapshot = root / "snapshot.json"
    layout = root / "layout.json"
    layout.write_text(json.dumps({"parent":{"schema":"APP","name":"T"},"child":{"schema":"APP","name":"P"},
                                  "parent_id":"ID","filter_a":"K","filter_b":"V","foreign_key":"ID"}))
    execute(jdbc + ["export", "--sql-file", "-", "--repro-layout", str(layout), "--out", str(snapshot)],
            input=b'\xef\xbb\xbfSELECT * FROM "APP"."T"')
    source = json.loads(snapshot.read_text())
    assert [c["name"] for c in source["tables"][0]["columns"]] == ["ID","K","V"]
    assert source["tables"][0]["columns"][0]["histogram"][1]["value"] == "10"
    layout_data = json.loads(layout.read_text())
    layout_data.update(child_id="K", indexes=["IX"])
    layout.write_text(json.dumps(layout_data))
    sqlfile.write_text("SELECT * FROM APP.T t JOIN APP.P p ON t.ID=p.ID WHERE t.K=42.1234567890123456789 AND t.V='客户''A'")
    params = root / "params.json"
    params.write_text("""{"a":42.1234567890123456789,"b":"客户'A"}""")
    case = root / "case.json"
    repro = [str(binary), "repro"]
    capture = repro + ["capture", "--layout", str(layout), "--sql-file", str(sqlfile), "--params", str(params)]
    execute(capture + ["-o", str(case)], FIXTURE_MODE="capture")
    execute(jdbc + ["export", "--sql-file", str(sqlfile), "--repro-layout", str(layout), "--out", str(snapshot)],
            FIXTURE_MODE="capture")
    groups = root / "groups.json"
    groups.write_text('[{"a":1,"b":1,"fanout":2,"parents":3}]')
    expected = execute(repro + ["pack", "--layout", str(layout), "--groups", str(groups), "--snapshot", str(snapshot)])
    assert case.read_bytes() == expected and json.loads(expected)["groups"] == json.loads(groups.read_text())
    (root / "private-layout.json").write_bytes(layout.read_bytes())
    case.unlink()
    execute([str(binary.resolve()), "capture"], cwd=root, FIXTURE_MODE="capture")
    assert case.read_bytes() == expected
    single = root / "single"
    single.mkdir()
    config = single / "datagen.toml"
    execute([binary, "init"], cwd=single)
    template = config.read_text()
    execute([binary, "init"], cwd=single, failure="无法新建")
    assert config.read_text() == template
    # Use the shipped template, retaining its structure while selecting fixture objects.
    settings = template.replace("source-host:5236", "fixture").replace("source_user", "test_source")
    settings = settings.replace('# password = "..."', 'password = "fixture"')
    start, end = settings.index('sql = """'), settings.index('output =')
    settings = settings[:start] + "sql = " + json.dumps(sqlfile.read_text(), ensure_ascii=False) + "\n" + settings[end:]
    settings = settings.replace('a = 42', 'a = 42.1234567890123456789').replace('b = "已付"', """b = "客户'A" """)
    for old, new in [("ORDERS", "T"), ("ITEMS", "P"), ('"ORDER_ID"', '"ID"'),
                     ('child_id = "ID"', 'child_id = "K"'), ('"TENANT"', '"K"'),
                     ('"STATUS"', '"V"'), ('"IX_TENANT_STATUS", "IX_ORDER_ID"', '"IX"')]:
        settings = settings.replace(old, new)
    config.write_text(settings)
    execute([binary, "capture"], cwd=single, FIXTURE_MODE="capture", DM_SOURCE_JDBC_URL="invalid")
    assert (single / "case.json").read_bytes() == expected
    execute([binary, "capture", "-c", config, "-o", config], cwd=root, failure="覆盖输入配置")
    config.write_text(settings.replace('output = "case.json"', 'output = "alternative.json"'))
    execute([binary, "capture", "-c", config], cwd=root, FIXTURE_MODE="capture")
    assert (single / "alternative.json").read_bytes() == expected
    config.write_text(settings.replace('a = 42.1234567890123456789', 'a = true'))
    execute([binary, "capture"], cwd=single, failure="有限数字")
    config.write_text("password = [")
    execute([binary, "capture"], cwd=single, failure="配置无效")
    execute(capture + ["-o", str(params)], failure="覆盖输入")
    params.write_text('{"a":null,"b":1}')
    execute(capture + ["-o", str(case)], failure="参数 a")
    assert case.read_bytes() == expected
    for mode, detail in [("ddl","创建目标对象失败"),("batch","本次数据写入已回滚"),("rollback","回滚时出错"),
                         ("cleanup","恢复目标会话设置失败"),("commit","提交测试数据失败"),("stats","测试数据已提交")]:
        execute(cli + ["--sql","SELECT * FROM T","--apply"], failure=detail, FIXTURE_MODE=mode)
    result = json.loads(execute(jdbc + ["export", "--sql","SELECT * FROM T"], FIXTURE_MODE="foreign"))
    assert len(result["tables"]) == 2 and result["tables"][0]["foreign_keys"][0]["columns"] == ["K"]
    result = json.loads(execute(jdbc + ["export", "--sql", "SELECT * FROM T"],
                                FIXTURE_MODE="unsupported-index-stats"))
    index = result["tables"][0]["indexes"][0]
    assert index["name"] == "IX" and index.get("sample_rows") is None
    execute(jdbc + ["export", "--sql", "SELECT * FROM T"], failure="APP.T 失败: permission denied",
            FIXTURE_MODE="denied-ddl")
    for query, message in [("SELECT * FROM T WHERE K=?", "查询参数"),("update T set K=1","SELECT"),
                           ("SELECT * FROM T FOR UPDATE","只读"),("SELECT FROM","解析")]:
        execute(jdbc + ["export","--sql",query], failure=message)
    execute(jdbc + ["export","--sql","SELECT * FROM T","--sql-file","-"], failure="requires one")
    execute(jdbc + ["apply"], failure="requires --manifest")
    assert b"--repro-layout" in execute(jdbc + ["--help"])
    execute(jdbc + ["unknown"], failure="datagen-jdbc.jar")
    execute(jdbc + ["export", "--sql", sql, "--out", str(sqlfile), "--sql-file", str(sqlfile)], failure="requires one")
    execute(jdbc + ["export","--sql-file",str(sqlfile),"--out",str(sqlfile)], failure="overwrite")
    execute(jdbc + ["export","--sql","SELECT * FROM T"], failure="must start", DM_SOURCE_JDBC_URL="private-url")
    execute(jdbc + ["export","--sql","SELECT * FROM T /*! comment */"], failure="注释")
    # Force several NDJSON write buffers and full JDBC batches.
    big = json.loads(execute(jdbc + ["export","--sql",sql]))
    big["tables"][0]["rows"] = 8000
    big["tables"][0]["columns"][0]["high"] = "8000"
    big["tables"][0]["columns"][0]["distinct"] = 8000
    snapshot.write_text(json.dumps(big))
    report = json.loads(execute(cli + ["--snapshot",str(snapshot),"--apply"], FIXTURE_AUDIT=str(audit)))
    assert report["planned_rows"][0]["rows"] == 8000
    assert audit.read_text().splitlines().count("inserted 256") == 31
