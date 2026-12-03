package datagen;

import com.fasterxml.jackson.databind.JsonNode;
import java.io.BufferedReader;
import java.math.BigDecimal;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.sql.*;
import java.util.*;

/**
 * Replay synthetic rows into a separate DM database. The manifest and spool are never SQL scripts.
 */
final class Apply {
  private static final int BATCH_SIZE = 256;

  private static String quote(String s) {
    check(s.indexOf('\0') < 0, "标识符包含无效的空字符");
    return "\"" + s.replace("\"", "\"\"") + "\"";
  }

  private static void check(boolean ok, String message) {
    if (!ok) throw new IllegalArgumentException(message);
  }

  private static String text(JsonNode o, String key) {
    JsonNode v = o.path(key);
    check(v.isTextual() && !v.asText().isEmpty(), "缺少文本字段 " + key);
    return v.textValue();
  }

  private static String scalar(Connection c, String sql, String... args) throws SQLException {
    try (PreparedStatement s = c.prepareStatement(sql)) {
      for (int i = 0; i < args.length; i++) s.setString(i + 1, args[i]);
      try (ResultSet r = s.executeQuery()) {
        if (!r.next()) throw new SQLException("查询未返回预期的标量");
        String v = r.getString(1);
        if (v == null || r.next()) throw new SQLException("查询未返回唯一的非空标量");
        return v;
      }
    }
  }

  private static boolean exists(Connection c, String sql, String... args) throws SQLException {
    return new BigDecimal(scalar(c, sql, args).trim()).signum() > 0;
  }

  private static boolean schemaExists(Connection c, String schema) throws SQLException {
    return exists(
        c,
        "SELECT COUNT(*) FROM SYS.ALL_OBJECTS WHERE OBJECT_TYPE='SCH' AND OBJECT_NAME=?",
        schema);
  }

  private static void execute(Connection c, String sql) throws SQLException {
    try (Statement stmt = c.createStatement()) {
      stmt.execute(sql);
    }
  }

  private static void empty(Connection c, Table t) throws SQLException {
    try (Statement s = c.createStatement();
        ResultSet r = s.executeQuery("SELECT TOP 1 1 FROM " + t.qualified)) {
      check(!r.next(), "目标表 " + t.qualified + " 已有数据，已停止写入");
    }
  }

  private static final class Table {
    final String schema, name, qualified, ddl;
    final JsonNode columns, indexes;
    final long rows;
    final boolean identity;

    Table(JsonNode raw, JsonNode count) {
      schema = text(raw.path("name"), "schema");
      name = text(raw.path("name"), "name");
      qualified = quote(schema) + "." + quote(name);
      ddl = tableDdl(text(raw, "ddl"), this);
      columns = raw.path("columns");
      indexes = raw.path("indexes");
      check(columns.isArray() && columns.size() > 0 && indexes.isArray(), "无效的表定义 " + qualified);
      Set<String> names = new HashSet<>();
      boolean ident = false;
      for (JsonNode col : columns) {
        check(names.add(text(col, "name")), "重复列 " + qualified);
        text(col, "data_type");
        check(!col.path("virtual_column").asBoolean(), "暂不支持虚拟列 " + qualified);
        ident |= col.path("identity").asBoolean();
      }
      identity = ident;
      check(
          count.isIntegralNumber() && count.canConvertToLong() && count.longValue() >= 0,
          "行数无效 " + qualified);
      rows = count.longValue();
    }
  }

  /**
   * The lexer retains token positions so the checked CREATE can preserve type/default expressions.
   */
  private static final class Token {
    final String value;
    final int start, end;
    final boolean quoted, word;

    Token(String v, int a, int b, boolean quoted, boolean word) {
      value = v;
      start = a;
      end = b;
      this.quoted = quoted;
      this.word = word;
    }

    boolean keyword(String k) {
      return word && !quoted && value.equalsIgnoreCase(k);
    }

    boolean symbol(String s) {
      return !word && !quoted && value.equals(s);
    }
  }

  private static final class Ddl {
    final String sql;
    final List<Token> tokens = new ArrayList<>();
    int pos;

    Ddl(String ddl) {
      String s = ddl.trim();
      int depth = 0;
      for (int i = 0; i < s.length(); ) {
        char ch = s.charAt(i);
        if (Character.isWhitespace(ch)) {
          i++;
          continue;
        }
        if (s.startsWith("--", i)) {
          i += 2;
          while (i < s.length() && s.charAt(i) != '\n' && s.charAt(i) != '\r') i++;
          continue;
        }
        if (s.startsWith("/*", i)) {
          int end = s.indexOf("*/", i + 2);
          check(end >= 0 && !s.substring(i + 2, end).contains("/*"), "DDL 含未闭合或嵌套的块注释");
          i = end + 2;
          continue;
        }
        int start = i++;
        if (ch == '\'' || ch == '"') {
          boolean closed = false;
          StringBuilder value = new StringBuilder();
          while (i < s.length()) {
            char cur = s.charAt(i++);
            if (cur == ch) {
              if (i == s.length() || s.charAt(i) != ch) {
                closed = true;
                break;
              }
              i++;
            }
            value.append(cur);
          }
          check(closed, "DDL 含未闭合的引号");
          tokens.add(new Token(value.toString(), start, i, true, ch == '"'));
        } else if (Character.isLetterOrDigit(ch) || ch == '_' || ch == '$' || ch == '#') {
          while (i < s.length()) {
            char next = s.charAt(i);
            if (!Character.isLetterOrDigit(next) && next != '_' && next != '$' && next != '#')
              break;
            i++;
          }
          tokens.add(new Token(s.substring(start, i), start, i, false, true));
        } else {
          if (ch == '(') depth++;
          if (ch == ')') check(--depth >= 0, "DDL 括号不匹配");
          tokens.add(new Token(String.valueOf(ch), start, i, false, false));
        }
      }
      check(depth == 0 && !tokens.isEmpty(), "DDL 为空或括号不匹配");
      if (tokens.get(tokens.size() - 1).symbol(";")) tokens.remove(tokens.size() - 1);
      check(!tokens.isEmpty(), "DDL 为空");
      for (Token t : tokens) {
        check(!t.symbol(";"), "DDL 包含多条语句");
        check(
            !t.keyword("SELECT")
                && !t.keyword("BEGIN")
                && !t.keyword("EXECUTE")
                && !t.keyword("CALL"),
            "只支持普通表和索引定义");
      }
      sql = s.substring(0, tokens.get(tokens.size() - 1).end);
    }

    boolean take(String k) {
      if (pos < tokens.size() && tokens.get(pos).keyword(k)) {
        pos++;
        return true;
      }
      return false;
    }

    void require(String k) {
      check(take(k), "DDL 需要 " + k);
    }

    boolean symbol(String s) {
      return pos < tokens.size() && tokens.get(pos).symbol(s);
    }

    String ident() {
      check(pos < tokens.size() && tokens.get(pos).word, "DDL 缺少标识符");
      Token t = tokens.get(pos++);
      return t.quoted ? t.value : t.value.toUpperCase(Locale.ROOT);
    }

    void matchName(String schema, String name) {
      String first = ident();
      if (symbol(".")) {
        pos++;
        check(
            schema.equals(first) && name.equals(ident()),
            "DDL 对象与清单不一致：" + quote(schema) + "." + quote(name));
      } else {
        check(name.equals(first), "DDL 对象名与清单不一致：" + quote(name));
      }
    }

    String body() {
      check(symbol("("), "需要明确的列或索引键定义");
      int depth = 0;
      for (int i = pos; i < tokens.size(); i++) {
        Token t = tokens.get(i);
        if (t.symbol("(")) depth++;
        else if (t.symbol(")")) depth--;
        else if (depth == 0 && t.keyword("AS")) throw new IllegalArgumentException("不支持由查询创建表");
      }
      return sql.substring(tokens.get(pos).start);
    }
  }

  private static String tableDdl(String sql, Table t) {
    Ddl ddl = new Ddl(sql);
    ddl.require("CREATE");
    ddl.require("TABLE");
    ddl.matchName(t.schema, t.name);
    return "CREATE TABLE " + t.qualified + " " + ddl.body();
  }

  private static String indexDdl(String sql, String name, Table t) {
    Ddl ddl = new Ddl(sql);
    ddl.require("CREATE");
    if (ddl.take("OR")) ddl.require("REPLACE");
    StringBuilder create = new StringBuilder("CREATE ");
    while (ddl.pos < ddl.tokens.size()) {
      Token token = ddl.tokens.get(ddl.pos);
      if (!token.keyword("UNIQUE") && !token.keyword("BITMAP") && !token.keyword("CLUSTER")) break;
      create.append(token.value.toUpperCase(Locale.ROOT)).append(' ');
      ddl.pos++;
    }
    ddl.require("INDEX");
    ddl.matchName(t.schema, name);
    ddl.require("ON");
    ddl.matchName(t.schema, t.name);
    return create
        + "INDEX "
        + quote(t.schema)
        + "."
        + quote(name)
        + " ON "
        + t.qualified
        + " "
        + ddl.body();
  }

  static JsonNode run(Connection target, JsonNode manifest, Path rowsFile) throws Exception {
    JsonNode version = manifest.path("format_version");
    check(
        version.isIntegralNumber() && version.canConvertToInt() && version.intValue() == 1,
        "不支持的清单版本");
    String sourceId = text(manifest, "source_db_id").trim();
    String schema = text(manifest, "default_schema");
    String sql = text(manifest, "sql");
    String validatedSql = QueryTables.parse(sql, schema).executable();
    String targetId =
        scalar(
                target,
                "SELECT CAST(PERMANENT_MAGIC AS VARCHAR(48)) || '/' || CAST(DB_MAGIC AS VARCHAR(48))")
            .trim();
    check(!sourceId.isEmpty() && !sourceId.equals(targetId), "源与目标指向同一达梦库，已停止写入");
    JsonNode tables = manifest.path("tables"),
        counts = manifest.path("row_counts"),
        order = manifest.path("order");
    check(
        tables.isArray()
            && tables.size() > 0
            && counts.isArray()
            && counts.size() == tables.size()
            && order.isArray()
            && order.size() == tables.size(),
        "清单表和行数不一致");
    List<Table> ordered = new ArrayList<>();
    Set<String> names = new HashSet<>();
    Set<Integer> indices = new HashSet<>();
    for (JsonNode n : order) {
      check(
          n.isIntegralNumber()
              && n.canConvertToInt()
              && n.intValue() >= 0
              && n.intValue() < tables.size()
              && indices.add(n.intValue()),
          "清单表顺序无效");
      Table t = new Table(tables.get(n.intValue()), counts.get(n.intValue()));
      check(names.add(t.qualified), "重复表 " + t.qualified);
      ordered.add(t);
    }
    try (BufferedReader rows = Files.newBufferedReader(rowsFile, StandardCharsets.UTF_8)) {
      prepare(target, ordered);
      load(target, ordered, rows);
    }
    try {
      for (Table t : ordered) {
        try (PreparedStatement s =
            target.prepareStatement(
                "CALL DBMS_STATS.GATHER_TABLE_STATS(?, ?, NULL, 100, FALSE, 'FOR ALL COLUMNS SIZE AUTO', 1, 'ALL', TRUE)")) {
          s.setString(1, t.schema);
          s.setString(2, t.name);
          s.execute();
        }
      }
      if (!schema.equals(scalar(target, "SELECT SF_GET_SCHEMA_NAME_BY_ID(CURRENT_SCHID)"))
          && schemaExists(target, schema)) {
        execute(target, "SET SCHEMA " + quote(schema));
      }
      return Main.JSON.valueToTree(Export.explain(target, validatedSql));
    } catch (Exception e) {
      throw new SQLException("测试数据已提交，但收集统计信息或获取执行计划失败", e);
    }
  }

  private static void prepare(Connection c, List<Table> tables) throws SQLException {
    List<String> statements = new ArrayList<>();
    Set<String> schemas = new TreeSet<>();
    for (Table t : tables) schemas.add(t.schema);
    for (String schema : schemas) {
      if (!schemaExists(c, schema))
        statements.add(
            "CREATE SCHEMA "
                + quote(schema)
                + " AUTHORIZATION "
                + quote(scalar(c, "SELECT USER FROM DUAL")));
    }
    for (Table t : tables) {
      if (exists(
          c,
          "SELECT COUNT(*) FROM SYS.ALL_TABLES WHERE OWNER=? AND TABLE_NAME=?",
          t.schema,
          t.name)) {
        empty(c, t);
        check(
            t.ddl.equals(
                tableDdl(scalar(c, "SELECT TABLEDEF(?,?) FROM DUAL", t.schema, t.name), t)),
            "目标表 " + t.qualified + " 的定义与源库不一致");
      } else {
        statements.add(t.ddl);
      }
      for (JsonNode index : t.indexes) {
        if (!index.hasNonNull("ddl")) continue;
        String name = text(index, "name");
        String ddl = indexDdl(text(index, "ddl"), name, t);
        if (exists(
            c,
            "SELECT COUNT(*) FROM SYS.ALL_INDEXES WHERE OWNER=? AND INDEX_NAME=?",
            t.schema,
            name)) {
          String actual =
              scalar(
                  c,
                  "SELECT INDEXDEF(OBJECT_ID,1) FROM SYS.ALL_OBJECTS WHERE OWNER=? AND OBJECT_NAME=? AND OBJECT_TYPE='INDEX'",
                  t.schema,
                  name);
          check(ddl.equals(indexDdl(actual, name, t)), "目标索引 " + name + " 的定义与源库不一致");
        } else {
          statements.add(ddl);
        }
      }
    }
    for (String ddl : statements) {
      try {
        execute(c, ddl);
      } catch (SQLException e) {
        throw new SQLException("创建目标对象失败，先前创建的空对象可复用", e);
      }
    }
  }

  private static void load(Connection c, List<Table> tables, BufferedReader rows) throws Exception {
    c.setAutoCommit(false);
    Table enabledIdentity = null;
    try {
      List<Table> locks = new ArrayList<>(tables);
      locks.sort(Comparator.comparing((Table t) -> t.schema).thenComparing(t -> t.name));
      for (Table t : locks) {
        execute(c, "LOCK TABLE " + t.qualified + " IN EXCLUSIVE MODE NOWAIT");
        empty(c, t);
      }
      for (Table t : tables) {
        if (t.identity) {
          execute(c, "SET IDENTITY_INSERT " + t.qualified + " ON");
          enabledIdentity = t;
        }
        insert(c, t, rows);
        if (t.identity) {
          execute(c, "SET IDENTITY_INSERT " + t.qualified + " OFF");
          enabledIdentity = null;
        }
      }
      check(rows.readLine() == null, "行文件包含超出计划的数据");
      for (Table t : tables) {
        check(
            new BigDecimal(scalar(c, "SELECT COUNT(*) FROM " + t.qualified)).longValueExact()
                == t.rows,
            "写入后行数与清单不符 " + t.qualified);
      }
    } catch (Exception e) {
      try {
        c.rollback();
      } catch (SQLException rollback) {
        e.addSuppressed(rollback);
        throw new SQLException("生成失败，回滚时出错", e);
      }
      try {
        if (enabledIdentity != null)
          execute(c, "SET IDENTITY_INSERT " + enabledIdentity.qualified + " OFF");
        c.setAutoCommit(true);
      } catch (SQLException cleanup) {
        throw new SQLException("已回滚，但恢复目标会话设置失败", cleanup);
      }
      throw new SQLException("本次数据写入已回滚", e);
    }
    try {
      c.commit();
    } catch (SQLException e) {
      throw new SQLException("提交测试数据失败，请核实目标库事务状态", e);
    }
    try {
      c.setAutoCommit(true);
    } catch (SQLException e) {
      throw new SQLException("测试数据已提交，恢复自动提交失败", e);
    }
  }

  private static void insert(Connection c, Table t, BufferedReader rows) throws Exception {
    StringJoiner cols = new StringJoiner(", "), slots = new StringJoiner(", ");
    for (JsonNode col : t.columns) {
      cols.add(quote(text(col, "name")));
      slots.add("?");
    }
    String sql = "INSERT INTO " + t.qualified + " (" + cols + ") VALUES (" + slots + ")";
    try (PreparedStatement stmt = c.prepareStatement(sql)) {
      int buffered = 0;
      for (long i = 0; i < t.rows; i++) {
        String line = rows.readLine();
        check(line != null, "行文件提前结束：" + t.qualified + " 第 " + (i + 1) + " 行");
        JsonNode values = Main.JSON.readTree(line);
        check(
            values != null && values.isArray() && values.size() == t.columns.size(),
            "行宽与表定义不符：" + t.qualified + " 第 " + (i + 1) + " 行");
        for (int j = 0; j < values.size(); j++) {
          JsonNode v = values.get(j);
          check(v.isNull() || v.isTextual(), "行值必须为文本或 NULL");
          if (v.isNull()) stmt.setNull(j + 1, Types.VARCHAR);
          else stmt.setString(j + 1, v.textValue());
        }
        stmt.addBatch();
        buffered++;
        if (buffered == BATCH_SIZE || i + 1 == t.rows) {
          try {
            int[] counts = stmt.executeBatch();
            check(counts.length == buffered, "JDBC 未返回完整的批量写入结果");
            for (int count : counts)
              check(count == 1 || count == Statement.SUCCESS_NO_INFO, "JDBC 批量写入未完成");
          } catch (SQLException e) {
            throw new SQLException(
                "写入 " + t.qualified + " 第 " + (i + 2 - buffered) + " 至 " + (i + 1) + " 行失败", e);
          }
          stmt.clearBatch();
          buffered = 0;
        }
      }
    }
  }
}
