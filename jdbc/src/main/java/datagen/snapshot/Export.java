package datagen.snapshot;

import datagen.query.QueryTables;
import java.io.IOException;
import java.math.BigInteger;
import java.sql.Connection;
import java.sql.PreparedStatement;
import java.sql.ResultSet;
import java.sql.ResultSetMetaData;
import java.sql.SQLException;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Set;

/**
 * Captures the optimizer metadata and schema needed to generate data without a source connection.
 */
public final class Export {
  private Export() {}

  private static final String COLUMNS =
      "SELECT c.COLUMN_NAME, c.DATA_TYPE, COALESCE(NULLIF(c.CHAR_LENGTH,0),c.DATA_LENGTH), "
          + "c.DATA_PRECISION,c.DATA_SCALE,c.NULLABLE, "
          + "v.VIRTUAL_COLUMN FROM SYS.ALL_TAB_COLUMNS c JOIN SYS.ALL_TAB_COLS v ON "
          + "v.OWNER=c.OWNER AND v.TABLE_NAME=c.TABLE_NAME AND v.COLUMN_NAME=c.COLUMN_NAME "
          + "JOIN SYS.ALL_OBJECTS o ON o.OWNER=c.OWNER AND o.OBJECT_NAME=c.TABLE_NAME "
          + "AND o.OBJECT_TYPE='TABLE' WHERE c.OWNER=? AND c.TABLE_NAME=?";
  private static final String INDEXES =
      "SELECT i.INDEX_NAME,i.UNIQUENESS,c.COLUMN_NAME,c.DESCEND, "
          + "CASE WHEN i.GENERATED='Y' OR EXISTS(SELECT 1 FROM SYS.ALL_CONSTRAINTS k "
          + "WHERE k.INDEX_OWNER=i.OWNER AND k.INDEX_NAME=i.INDEX_NAME "
          + "AND k.CONSTRAINT_TYPE IN ('P','U')) THEN 0 ELSE 1 END "
          + "FROM SYS.ALL_INDEXES i LEFT JOIN SYS.ALL_IND_COLUMNS c ON c.INDEX_OWNER=i.OWNER "
          + "AND c.INDEX_NAME=i.INDEX_NAME AND c.TABLE_OWNER=i.TABLE_OWNER AND c.TABLE_NAME=i.TABLE_NAME "
          + "WHERE i.TABLE_OWNER=? AND i.TABLE_NAME=? ORDER BY i.INDEX_NAME,c.COLUMN_POSITION";
  private static final String KEYS =
      "SELECT k.CONSTRAINT_NAME,k.CONSTRAINT_TYPE,c.COLUMN_NAME,p.OWNER,p.TABLE_NAME,pc.COLUMN_NAME "
          + "FROM SYS.ALL_CONSTRAINTS k LEFT JOIN SYS.ALL_CONS_COLUMNS c ON c.OWNER=k.OWNER "
          + "AND c.TABLE_NAME=k.TABLE_NAME AND c.CONSTRAINT_NAME=k.CONSTRAINT_NAME "
          + "LEFT JOIN SYS.ALL_CONSTRAINTS p ON p.OWNER=k.R_OWNER AND p.CONSTRAINT_NAME=k.R_CONSTRAINT_NAME "
          + "LEFT JOIN SYS.ALL_CONS_COLUMNS pc ON pc.OWNER=p.OWNER AND pc.TABLE_NAME=p.TABLE_NAME "
          + "AND pc.CONSTRAINT_NAME=p.CONSTRAINT_NAME AND pc.POSITION=c.POSITION "
          + "WHERE k.OWNER=? AND k.TABLE_NAME=? AND k.CONSTRAINT_TYPE IN ('P','U','R') "
          + "ORDER BY k.CONSTRAINT_NAME,c.POSITION";

  public static Map<String, Object> capture(Connection db, String sql, String layoutPath)
      throws SQLException, IOException {
    Map<Name, List<String>> reproColumns = ReproLayout.read(layoutPath);
    String schema = one(db, "SELECT SF_GET_SCHEMA_NAME_BY_ID(CURRENT_SCHID)").get(0);
    QueryTables query = QueryTables.parse(sql, schema);
    List<Name> roots = new ArrayList<>();
    for (String[] parts : query.names()) {
      Name name = new Name(parts[0], parts[1]);
      if (name.schema.equals(schema)
          && name.name.equals("DUAL")
          && "1"
              .equals(
                  one(
                          db,
                          "SELECT COUNT(*) FROM SYS.ALL_SYNONYMS WHERE OWNER='PUBLIC' "
                              + "AND SYNONYM_NAME='DUAL' AND TABLE_OWNER='SYS' AND TABLE_NAME='SYSDUAL2' "
                              + "AND NOT EXISTS(SELECT 1 FROM SYS.ALL_OBJECTS WHERE OWNER=? AND OBJECT_NAME='DUAL')",
                          schema)
                      .get(0))) continue;
      roots.add(name);
    }
    if (roots.isEmpty()) throw new IllegalArgumentException("SQL 没有引用可生成数据的基表");
    Map<String, Object> plan = explain(db, query.executable());
    Map<Name, TableInfo> tables = new LinkedHashMap<>();
    ArrayDeque<Name> pending = new ArrayDeque<>(roots);
    while (!pending.isEmpty()) {
      Name name = pending.removeFirst();
      if (tables.containsKey(name)) continue;
      TableInfo table;
      try {
        if (reproColumns != null && !reproColumns.containsKey(name))
          throw new IllegalArgumentException("查询引用布局以外的基表");
        table = table(db, name, reproColumns == null ? null : reproColumns.get(name));
      } catch (SQLException ex) {
        throw new SQLException(
            "读取 " + name.schema + "." + name.name + " 的定义或统计信息失败: " + ex.getMessage(), ex);
      }
      tables.put(name, table);
      if (reproColumns == null)
        for (ForeignKey key : table.foreign_keys) pending.addLast(key.parent);
    }
    Map<String, Object> snapshot = new LinkedHashMap<>();
    snapshot.put("format_version", 1);
    snapshot.put(
        "source_db_id",
        one(
                db,
                "SELECT CAST(PERMANENT_MAGIC AS VARCHAR(48)) || '/' || "
                    + "CAST(DB_MAGIC AS VARCHAR(48)) FROM DUAL")
            .get(0));
    snapshot.put("default_schema", schema);
    snapshot.put("sql", sql);
    snapshot.put("roots", roots);
    snapshot.put("tables", tables.values());
    snapshot.put("source_plan", plan);
    return snapshot;
  }

  static Map<String, Object> explain(Connection db, String validatedSql) throws SQLException {
    Data plan = first(query(db, "EXPLAIN FOR " + validatedSql));
    if (plan.rows.isEmpty()) throw new SQLException("EXPLAIN FOR 没有返回执行计划");
    Map<String, Object> result = new LinkedHashMap<>();
    result.put("columns", plan.columns);
    result.put("rows", plan.rows);
    return result;
  }

  private static TableInfo table(Connection db, Name name, List<String> selected) throws SQLException {
    TableInfo t = new TableInfo();
    t.name = name;
    t.ddl = ddl(db, "TABLE", name.schema, name.name);
    List<String> stats =
        statsRow(stats(db, "CALL DBMS_STATS.TABLE_STATS_SHOW(?,?)", name.schema, name.name));
    if (stats != null) {
      t.rows = number(stats, 0);
      t.blocks = number(stats, 1);
    }
    Set<String> identities = new HashSet<>();
    String qualified = Apply.quote(name.schema) + "." + Apply.quote(name.name);
    try (PreparedStatement stmt = db.prepareStatement("SELECT * FROM " + qualified + " WHERE 1=0");
        ResultSet rs = stmt.executeQuery()) {
      ResultSetMetaData md = rs.getMetaData();
      for (int i = 1; i <= md.getColumnCount(); i++) {
        if (md.isAutoIncrement(i)) identities.add(md.getColumnName(i));
      }
    }
    String columnSql = COLUMNS;
    List<String> params = new ArrayList<>();
    Collections.addAll(params, name.schema, name.name);
    if (selected != null) {
      columnSql += " AND c.COLUMN_NAME IN (" + String.join(",", Collections.nCopies(selected.size(), "?")) + ")";
      params.addAll(selected);
    }
    for (List<String> r : first(query(db, columnSql + " ORDER BY c.COLUMN_ID", params.toArray(new String[0]))).rows) {
      ColumnInfo c = new ColumnInfo();
      c.name = required(r, 0);
      c.data_type = required(r, 1).trim();
      c.length = number(r, 2);
      c.precision = number(r, 3);
      c.scale = number(r, 4);
      c.nullable = "Y".equals(r.get(5));
      c.identity = identities.contains(c.name);
      c.virtual_column = "YES".equals(r.get(6));
      List<Data> sets =
          stats(db, "CALL DBMS_STATS.COLUMN_STATS_SHOW(?,?,?)", name.schema, name.name, c.name);
      List<String> range = statsRow(sets);
      if (range != null) {
        c.sample_distinct = number(range, 0);
        c.sample_nulls = number(range, 3);
        c.sample_rows = number(range, 5);
        c.nulls = estimateNulls(t.rows, c.sample_rows, c.sample_nulls);
        c.distinct =
            estimateDistinct(t.rows, c.sample_rows, c.sample_nulls, c.nulls, c.sample_distinct);
        c.low = range.get(1);
        c.high = range.get(2);
        if ("FREQUENCY".equals(range.get(6)) && sets.size() > 1) {
          c.histogram = frequencies(c, sets.get(1));
        }
      }
      t.columns.add(c);
    }
    if (t.columns.isEmpty()) throw new SQLException("基表没有可见列");
    t.indexes.addAll(indexes(db, name).values());
    Map<String, List<String>> unique = new LinkedHashMap<>();
    Map<String, ForeignKey> foreign = new LinkedHashMap<>();
    for (List<String> r : first(query(db, KEYS, name.schema, name.name)).rows) {
      String key = required(r, 0), kind = required(r, 1), column = required(r, 2);
      switch (kind) {
        case "P":
          t.primary_key.add(column);
          break;
        case "U":
          unique.computeIfAbsent(key, k -> new ArrayList<>()).add(column);
          break;
        case "R":
          ForeignKey fk = foreign.computeIfAbsent(key, k -> new ForeignKey());
          fk.parent = new Name(required(r, 3), required(r, 4));
          fk.columns.add(column);
          fk.parent_columns.add(required(r, 5));
          break;
        default:
          throw new SQLException("未知键类型 " + kind);
      }
    }
    t.unique_keys.addAll(unique.values());
    t.foreign_keys.addAll(foreign.values());
    return t;
  }

  private static Map<String, IndexInfo> indexes(Connection db, Name name) throws SQLException {
    Map<String, IndexInfo> indexes = new LinkedHashMap<>();
    for (List<String> r : first(query(db, INDEXES, name.schema, name.name)).rows) {
      String key = required(r, 0);
      IndexInfo idx = indexes.get(key);
      if (idx == null) {
        idx = new IndexInfo();
        idx.name = key;
        idx.unique = "UNIQUE".equals(r.get(1));
        if ("1".equals(r.get(4))) idx.ddl = ddl(db, "INDEX", name.schema, key);
        List<String> s =
            statsRow(stats(db, "CALL DBMS_STATS.INDEX_STATS_SHOW(?,?)", name.schema, key));
        if (s != null) {
          idx.blevel = number(s, 0);
          idx.leaf_blocks = number(s, 1);
          idx.sample_distinct = number(s, 2);
          idx.sample_rows = number(s, 5);
          idx.distinct =
              estimateDistinct(number(s, 4), idx.sample_rows, 0L, 0L, idx.sample_distinct);
        }
        indexes.put(key, idx);
      }
      if (r.get(2) != null) {
        idx.columns.add(r.get(2));
        idx.descending.add("DESC".equals(r.get(3)));
      }
    }
    return indexes;
  }

  static String ddl(Connection db, String kind, String schema, String name) throws SQLException {
    try {
      return required(one(db, "SELECT DBMS_METADATA.GET_DDL(?,?,?)", kind, name, schema), 0);
    } catch (SQLException ex) {
      throw new SQLException(
          "DBMS_METADATA.GET_DDL 读取 " + kind + " " + schema + "." + name + " 失败: " + ex.getMessage(),
          ex);
    }
  }

  private static List<Data> stats(Connection db, String sql, String... params) throws SQLException {
    try {
      return query(db, sql, params);
    } catch (SQLException ex) {
      // DM8 reports unsupported statistics for objects such as virtual foreign-key indexes.
      if (ex.getErrorCode() == -7090) return Collections.emptyList();
      throw ex;
    }
  }

  private static List<String> statsRow(List<Data> sets) throws SQLException {
    return sets.isEmpty() || first(sets).rows.isEmpty() ? null : single(first(sets));
  }

  private static Long estimateNulls(Long total, Long sample, Long observed) {
    if (total == null
        || sample == null
        || observed == null
        || sample == 0
        || sample >= total
        || observed > sample) return observed;
    return BigInteger.valueOf(total)
        .multiply(BigInteger.valueOf(observed))
        .add(BigInteger.valueOf(sample / 2))
        .divide(BigInteger.valueOf(sample))
        .longValueExact();
  }

  private static Long estimateDistinct(
      Long total, Long sample, Long observedNulls, Long nulls, Long distinct) {
    if (total != null
        && sample != null
        && observedNulls != null
        && nulls != null
        && distinct != null
        && sample > 0
        && sample < total
        && distinct > 0
        && distinct == sample - observedNulls) {
      return total - nulls;
    }
    return distinct;
  }

  private static List<Bucket> frequencies(ColumnInfo c, Data set) throws SQLException {
    if (c.sample_rows == null
        || c.sample_nulls == null
        || c.sample_distinct == null
        || c.sample_nulls > c.sample_rows
        || c.sample_distinct != (long) set.rows.size()) {
      return Collections.emptyList();
    }
    List<Bucket> result = new ArrayList<>();
    Set<String> seen = new HashSet<>();
    long remaining = c.sample_rows - c.sample_nulls;
    for (List<String> row : set.rows) {
      String value = row.get(4);
      Long count = number(row, 5);
      if (!"FREQUENCY".equals(row.get(3))
          || value == null
          || !seen.add(value)
          || count == null
          || count <= 0
          || count > remaining) return Collections.emptyList();
      result.add(new Bucket(value, count));
      remaining -= count;
    }
    return remaining == 0 ? result : Collections.<Bucket>emptyList();
  }

  private static Long number(List<String> row, int column) throws SQLException {
    String value = row.get(column);
    if (value == null) return null;
    try {
      return Long.valueOf(value.trim());
    } catch (NumberFormatException ex) {
      throw new SQLException("无效的目录数字 " + value, ex);
    }
  }

  private static String required(List<String> row, int column) throws SQLException {
    String value = row.get(column);
    if (value == null || value.isEmpty()) throw new SQLException("缺少第 " + (column + 1) + " 列目录信息");
    return value;
  }

  private static Data first(List<Data> sets) throws SQLException {
    if (sets.isEmpty()) throw new SQLException("达梦没有返回结果集");
    return sets.get(0);
  }

  private static List<String> single(Data data) throws SQLException {
    if (data.rows.size() != 1) throw new SQLException("预期一行目录信息，实际 " + data.rows.size() + " 行");
    return data.rows.get(0);
  }

  private static List<String> one(Connection db, String sql, String... params) throws SQLException {
    return single(first(query(db, sql, params)));
  }

  private static List<Data> query(Connection db, String sql, String... params) throws SQLException {
    List<Data> sets = new ArrayList<>();
    try (PreparedStatement stmt = db.prepareStatement(sql)) {
      for (int i = 0; i < params.length; i++) stmt.setString(i + 1, params[i]);
      boolean result = stmt.execute();
      while (result || stmt.getUpdateCount() != -1) {
        if (result) {
          try (ResultSet rs = stmt.getResultSet()) {
            ResultSetMetaData md = rs.getMetaData();
            Data set = new Data();
            for (int i = 1; i <= md.getColumnCount(); i++) set.columns.add(md.getColumnLabel(i));
            while (rs.next()) {
              List<String> row = new ArrayList<>(set.columns.size());
              for (int i = 1; i <= set.columns.size(); i++) row.add(rs.getString(i));
              set.rows.add(row);
            }
            sets.add(set);
          }
        }
        result = stmt.getMoreResults();
      }
    }
    return sets;
  }

  private static final class Data {
    final List<String> columns = new ArrayList<>();
    final List<List<String>> rows = new ArrayList<>();
  }

  static final class Name {
    public final String schema, name;

    Name(String schema, String name) {
      this.schema = schema;
      this.name = name;
    }

    @Override
    public boolean equals(Object o) {
      if (!(o instanceof Name)) return false;
      Name other = (Name) o;
      return schema.equals(other.schema) && name.equals(other.name);
    }

    @Override
    public int hashCode() {
      return Objects.hash(schema, name);
    }
  }

  static final class TableInfo {
    public Name name;
    public String ddl;
    public Long rows, blocks;
    public List<ColumnInfo> columns = new ArrayList<>();
    public List<IndexInfo> indexes = new ArrayList<>();
    public List<String> primary_key = new ArrayList<>();
    public List<List<String>> unique_keys = new ArrayList<>();
    public List<ForeignKey> foreign_keys = new ArrayList<>();
  }

  static final class ColumnInfo {
    public String name, data_type, low, high;
    public Long length,
        precision,
        scale,
        sample_rows,
        sample_nulls,
        sample_distinct,
        nulls,
        distinct;
    public boolean nullable, identity, virtual_column;
    public List<Bucket> histogram = new ArrayList<>();
  }

  static final class IndexInfo {
    public String name, ddl;
    public boolean unique;
    public List<String> columns = new ArrayList<>();
    public List<Boolean> descending = new ArrayList<>();
    public Long sample_rows, sample_distinct, distinct, leaf_blocks, blevel;
  }

  static final class ForeignKey {
    public Name parent;
    public List<String> columns = new ArrayList<>(), parent_columns = new ArrayList<>();
  }

  static final class Bucket {
    public final String value;
    public final long count;

    Bucket(String value, long count) {
      this.value = value;
      this.count = count;
    }
  }
}
