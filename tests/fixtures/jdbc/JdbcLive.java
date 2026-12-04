package datagen;

import datagen.io.Json;

import com.fasterxml.jackson.databind.JsonNode;
import java.io.File;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.sql.Connection;
import java.sql.ResultSet;
import java.sql.Statement;
import java.util.Arrays;
import java.util.UUID;

/** Invoked only by the explicit Rust live tests. Fixture setup and assertions use JDBC. */
public final class JdbcLive {
  private final Path work;
  private final String cli;
  private final String jar;

  private JdbcLive(String[] args) {
    cli = args[1];
    jar = args[2];
    work = Paths.get(args[3]);
  }

  static String scalar(Connection c, String sql) throws Exception {
    try (Statement s = c.createStatement();
        ResultSet r = s.executeQuery(sql)) {
      if (!r.next()) throw new AssertionError("missing result: " + sql);
      return r.getString(1);
    }
  }

  static void exec(Connection c, String sql) throws Exception {
    try (Statement s = c.createStatement()) {
      s.execute(sql);
    }
  }

  private static final class Schema implements AutoCloseable {
    final Connection db;
    final String name;
    // A failed CREATE cannot transfer ownership of a preexisting schema to this fixture.
    Schema(Connection db, String name) throws Exception {
      this.db = db;
      this.name = name;
      String owner = scalar(db, "SELECT USER FROM DUAL").replace("\"", "\"\"");
      exec(db, "CREATE SCHEMA " + name + " AUTHORIZATION \"" + owner + "\"");
    }

    void run(String sql) throws Exception {
      exec(db, sql.replace("{s}", name));
    }

    void count(String sql, int expected) throws Exception {
      int actual = Integer.parseInt(scalar(db, sql.replace("{s}", name)));
      check(actual == expected, sql + " expected " + expected + ", got " + actual);
    }

    void analyze(String table) throws Exception {
      run(
          "CALL DBMS_STATS.GATHER_TABLE_STATS('{s}', '"
              + table
              + "', NULL, 100, FALSE, 'FOR ALL COLUMNS SIZE AUTO', 1, 'ALL', TRUE)");
    }

    public void close() throws Exception {
      run("DROP SCHEMA {s} CASCADE");
    }
  }

  static void check(boolean ok, String message) {
    if (!ok) throw new AssertionError(message);
  }

  private String process(boolean offline, boolean success, String... args) throws Exception {
    return process(new ProcessBuilder(args), offline, success);
  }

  private String process(ProcessBuilder p, boolean offline, boolean success) throws Exception {
    Path out = work.resolve("stdout.txt");
    Path err = work.resolve("stderr.txt");
    p.redirectOutput(out.toFile()).redirectError(err.toFile());
    for (String field : Arrays.asList("URL", "USER", "PASSWORD")) {
      if (offline) p.environment().remove("DM_SOURCE_JDBC_" + field);
      if (!p.command().contains("--apply")) p.environment().remove("DM_TARGET_JDBC_" + field);
    }
    int status = p.start().waitFor();
    String stderr = new String(Files.readAllBytes(err), StandardCharsets.UTF_8);
    check((status == 0) == success, p.command().get(0) + " exit=" + status + " " + stderr);
    return success ? new String(Files.readAllBytes(out), StandardCharsets.UTF_8) : stderr;
  }

  private void windowsSqlFile(String sql) throws Exception {
    Path input = work.resolve("中文 查询.sql");
    Path json = work.resolve("中文 预览.json");
    ProcessBuilder ps =
        new ProcessBuilder(
            "powershell.exe",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$env:DG_SQL_TEXT | Out-File -LiteralPath $env:DG_SQL_PATH");
    ps.environment().put("DG_SQL_TEXT", sql);
    ps.environment().put("DG_SQL_PATH", input.toString());
    process(ps, true, true);
    byte[] bytes = Files.readAllBytes(input);
    check(
        bytes.length > 2 && bytes[0] == (byte) 0xff && bytes[1] == (byte) 0xfe,
        "Windows PowerShell Out-File should produce UTF-16LE with a BOM");
    String console =
        process(
            false,
            true,
            cli,
            "from-sql",
            "--sql-file",
            input.toString(),
            "--output",
            json.toString());
    byte[] output = Files.readAllBytes(json);
    check(
        console.isEmpty() && output.length > 0 && output[0] == '{', "expected BOM-free JSON file");
    JsonNode report = Json.MAPPER.readTree(output);
    check(
        report.path("mode").asText().equals("preview")
            && report.path("generation_error").isNull()
            && report.path("query").path("sql").asText().contains("编号"),
        "Chinese SQL preview");
  }

  private void load(Schema src, Schema dst) throws Exception {
    src.run("CREATE TABLE {s}.P (ID INT IDENTITY PRIMARY KEY)");
    src.run(
        "CREATE TABLE {s}.C (ID INT PRIMARY KEY, PID INT NOT NULL REFERENCES {s}.P(ID), CODE INT NOT NULL, GRP INT)");
    src.run("CREATE UNIQUE INDEX {s}.C_CODE ON {s}.C(CODE)");
    for (int i = 1; i <= 6; i++) src.run("INSERT INTO {s}.P DEFAULT VALUES");
    for (int i = 1; i <= 24; i++) {
      src.run(
          "INSERT INTO {s}.C VALUES ("
              + i
              + ","
              + (1 + (i - 1) % 6)
              + ","
              + (100 + i)
              + ","
              + (i % 3 == 0 ? "NULL" : "7")
              + ")");
    }
    src.analyze("P");
    src.analyze("C");
    String sql = "SELECT c.ID FROM " + src.name + ".C c JOIN " + src.name + ".P p ON c.PID=p.ID";
    Path queryFile = work.resolve("input.sql");
    Files.write(queryFile, sql.getBytes(StandardCharsets.UTF_8));
    String snapshot = work.resolve("snapshot.json").toString();
    String java = new File(new File(System.getProperty("java.home"), "bin"), "java").toString();
    process(
        false,
        true,
        java,
        "-jar",
        jar,
        "export",
        "--sql-file",
        queryFile.toString(),
        "--out",
        snapshot);
    JsonNode exported = Json.MAPPER.readTree(new File(snapshot));
    for (JsonNode table : exported.path("tables")) {
      if (table.path("name").path("name").asText().equals("P")) {
        JsonNode id = table.path("columns").get(0);
        check(id.path("identity").asBoolean() && id.path("sample_distinct").asInt() == 6,
            "identity and column statistics for P.ID");
      }
    }
    JsonNode preview =
        Json.MAPPER.readTree(
            process(true, true, cli, "from-sql", "--snapshot", snapshot, "--scale", "0.5"));
    check(
        preview.path("mode").asText().equals("preview")
            && preview.path("generation_error").isNull(),
        preview.toString());
    check(
        preview.path("source_plan").path("rows").size() > 0 && preview.path("target_plan").isNull(),
        "execution plans at preview");
    JsonNode rows = preview.path("planned_rows");
    check(
        rows.size() == 2
            && rows.get(0).path("table").path("name").asText().equals("P")
            && rows.get(0).path("rows").asInt() == 3
            && rows.get(1).path("rows").asInt() == 12,
        rows.toString());
    dst.count("SELECT COUNT(*) FROM SYS.ALL_OBJECTS WHERE OWNER='{s}' AND OBJECT_TYPE='TABLE'", 0);
    if (File.separatorChar == '\\') {
      windowsSqlFile("SELECT ID AS \"编号\" FROM " + src.name + ".C");
    }
    ProcessBuilder sameDatabase =
        new ProcessBuilder(cli, "from-sql", "--snapshot", snapshot, "--apply");
    for (String field : Arrays.asList("URL", "USER", "PASSWORD")) {
      sameDatabase
          .environment()
          .put("DM_TARGET_JDBC_" + field, System.getenv("DM_SOURCE_JDBC_" + field));
    }
    String refusal = process(sameDatabase, true, false);
    check(refusal.contains("同一达梦库"), refusal);
    src.count("SELECT COUNT(*) FROM {s}.C", 24);
    JsonNode applied =
        Json.MAPPER.readTree(
            process(
                true, true, cli, "from-sql", "--snapshot", snapshot, "--scale", "0.5", "--apply"));
    check(
        applied.path("mode").asText().equals("applied")
            && applied.path("target_plan").path("rows").size() > 0,
        "post-load execution plan");
    dst.count("SELECT COUNT(*) FROM {s}.P", 3);
    dst.count("SELECT COUNT(*) FROM {s}.C", 12);
    dst.count("SELECT COUNT(*) FROM (" + sql + ") X", 12);
    dst.count("SELECT COUNT(DISTINCT CODE) FROM {s}.C", 12);
    dst.count("SELECT COUNT(*) FROM {s}.C WHERE GRP IS NULL", 4);
    String repeated = process(true, false, cli, "from-sql", "--snapshot", snapshot, "--apply");
    check(repeated.contains("已有数据") || repeated.contains("not empty"), repeated);
    dst.count("SELECT COUNT(*) FROM {s}.C", 12);
    src.count("SELECT COUNT(*) FROM {s}.C", 24);
  }

  private void rollback(Schema src, Schema dst) throws Exception {
    for (Schema schema : Arrays.asList(src, dst)) {
      schema.run("CREATE TABLE {s}.P (ID INT NOT NULL, CONSTRAINT P_PK PRIMARY KEY(ID))");
      schema.run(
          "CREATE TABLE {s}.C (ID INT NOT NULL, PID INT NOT NULL, TAG INT NOT NULL, CONSTRAINT C_PK PRIMARY KEY(ID), CONSTRAINT C_FK FOREIGN KEY(PID) REFERENCES {s}.P(ID), CONSTRAINT GOOD_TAG CHECK (TAG>=0))");
    }
    dst.run(
        "CREATE TRIGGER {s}.INJECT_BAD_TAG BEFORE INSERT ON {s}.C FOR EACH ROW BEGIN :NEW.TAG := -1; END;");
    src.run("INSERT INTO {s}.P VALUES (1)");
    for (int i = 1; i <= 4; i++) src.run("INSERT INTO {s}.C VALUES (" + i + ",1," + i + ")");
    src.analyze("P");
    src.analyze("C");
    String message =
        process(
            false, false, cli, "from-sql", "--sql", "SELECT * FROM " + src.name + ".C", "--apply");
    check(message.contains("回滚") || message.contains("rolled back"), message);
    dst.count("SELECT COUNT(*) FROM {s}.P", 0);
    dst.count("SELECT COUNT(*) FROM {s}.C", 0);
    src.count("SELECT COUNT(*) FROM {s}.C", 4);
  }

  public static void main(String[] args) throws Exception {
    JdbcLive test = new JdbcLive(args);
    String name =
        "DG_JT_" + UUID.randomUUID().toString().replace("-", "").toUpperCase(java.util.Locale.ROOT);
    try (Connection source = Main.connect("SOURCE");
        Connection target = Main.connect("TARGET")) {
      String magic =
          "SELECT CAST(PERMANENT_MAGIC AS VARCHAR(48)) || '/' || CAST(DB_MAGIC AS VARCHAR(48)) FROM V$RLOG";
      check(
          !scalar(source, magic).equals(scalar(target, magic)),
          "need distinct source and target databases");
      try (Schema src = new Schema(source, name);
          Schema dst = new Schema(target, name)) {
        if ("load".equals(args[0])) test.load(src, dst);
        else if ("rollback".equals(args[0])) test.rollback(src, dst);
        else throw new IllegalArgumentException(args[0]);
      }
    }
  }
}
