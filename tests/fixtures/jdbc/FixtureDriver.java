package datagen;

import java.lang.reflect.*;
import java.sql.*;
import java.util.*;
import java.nio.file.*;
import java.nio.charset.StandardCharsets;

/** A two-row DM catalog fixture. Unknown queries and JDBC methods fail the test immediately. */
public final class FixtureDriver implements Driver {
  public boolean acceptsURL(String url) { return url.equals("jdbc:dm://fixture"); }
  public int getMajorVersion() { return 1; }
  public int getMinorVersion() { return 0; }
  public boolean jdbcCompliant() { return false; }
  public DriverPropertyInfo[] getPropertyInfo(String url, Properties p) { return new DriverPropertyInfo[0]; }
  public java.util.logging.Logger getParentLogger() { return java.util.logging.Logger.getGlobal(); }

  private final String mode = System.getenv().getOrDefault("FIXTURE_MODE", "");
  private final List<String> mutations = new ArrayList<>();
  private int inserted;
  private boolean existing() { return mode.equals("existing"); }

  public static void main(String[] args) throws Exception {
    // Replace the driver's automatic registration so fixture tests never reach a network.
    Enumeration<Driver> drivers = DriverManager.getDrivers();
    while (drivers.hasMoreElements()) DriverManager.deregisterDriver(drivers.nextElement());
    DriverManager.registerDriver(new FixtureDriver());
    Main.main(args);
  }

  interface Call { Object invoke(String method, Object[] args) throws Throwable; }
  static <T> T proxy(Class<T> type, Call call) {
    return type.cast(Proxy.newProxyInstance(type.getClassLoader(), new Class<?>[]{type},
        (obj, method, args) -> call.invoke(method.getName(), args)));
  }

  public Connection connect(String url, Properties props) throws SQLException {
    if (!url.equals("jdbc:dm://fixture")) throw new SQLException("fixture URL required");
    boolean target = props.getProperty("user").equals("test_target");
    return proxy(Connection.class, (method, a) -> {
      switch (method) {
        case "prepareStatement": return statement((String)a[0], target);
        case "createStatement": return statement("", target);
        case "commit": case "rollback": case "setAutoCommit":
          mutations.add(method + Arrays.toString(a));
          if (mode.equals(method) || (mode.equals("cleanup") && method.equals("setAutoCommit") && (boolean)a[0]))
            throw new SQLException("fixture " + method);
          return null;
        case "close":
          String audit = System.getenv("FIXTURE_AUDIT");
          if (audit != null) Files.write(Paths.get(audit), mutations, StandardCharsets.UTF_8);
          return null;
        default: throw new AssertionError(method);
      }
    });
  }

  static final String TABLE = "CREATE /* fixture */ TABLE T -- columns\n(ID INT, K INT, V INT, LABEL VARCHAR(12) DEFAULT 'it''s ok');";
  static final String INDEX = "CREATE OR REPLACE UNIQUE INDEX IX ON T (ID)";
  private static String[][] scalar(String value) { return new String[][]{{value}}; }

  private String[][] data(String sql, Map<Integer,String> params, boolean target) {
    if (sql.startsWith("SELECT SF_GET_SCHEMA")) return scalar(target ? "USER1" : "APP");
    if (sql.contains("PERMANENT_MAGIC")) return scalar(target ? "2/2" : "1/1");
    if (sql.startsWith("SELECT a,b,fanout")) {
      if (target || params.size() != 4 || !"42.1234567890123456789".equals(params.get(1))
          || !params.get(1).equals(params.get(2)) || !"客户'A".equals(params.get(3))
          || !params.get(3).equals(params.get(4))) throw new AssertionError("unexpected profile bindings");
      return new String[][]{{"1","1","2","3"}};
    }
    if (sql.startsWith("EXPLAIN FOR") && mode.equals("capture"))
      return new String[][]{{"1","CSCN2","T",null,null,"10"}};
    if (sql.startsWith("EXPLAIN FOR")) return scalar("SCAN");
    if (sql.contains("TABLE_STATS_SHOW")) return new String[][]{{"10","1"}};
    if (sql.startsWith("SELECT DBMS_METADATA.GET_DDL")) {
      if ("TABLE".equals(params.get(1))) return scalar(TABLE);
      if ("INDEX".equals(params.get(1))) return scalar(INDEX);
      throw new AssertionError(params);
    }
    if (sql.startsWith("SELECT c.COLUMN_NAME")) {
      List<String[]> rows = new ArrayList<>();
      for (String col : Arrays.asList("ID","K","V","LABEL")) {
        if (!sql.contains(" IN (") || params.containsValue(col))
          rows.add(new String[]{col,col.equals("LABEL")?"VARCHAR":"INT","12",null,null,"Y","NO"});
      }
      return rows.toArray(new String[0][]);
    }
    if (sql.contains("COLUMN_STATS_SHOW")) return new String[][]{{"2","1","10","0",null,"2","FREQUENCY"}};
    if (sql.startsWith("SELECT i.INDEX_NAME")) return new String[][]{{"IX","UNIQUE","ID","ASC","1"}};
    if (sql.contains("INDEX_STATS_SHOW")) return new String[][]{{"1","1","2",null,"10","2"}};
    if (sql.startsWith("SELECT k.CONSTRAINT_NAME")) {
      if (mode.equals("foreign")) return new String[][]{{"FK","R","K","APP","P","ID"}};
      return new String[][]{{"PK","P","ID",null,null,null},{"UK","U","ID",null,null,null}};
    }
    if (sql.startsWith("SELECT COUNT(*) FROM SYS.")) return scalar(existing() ? "1":"0");
    if (sql.startsWith("SELECT TOP 1")) return new String[0][];
    if (sql.startsWith("SELECT COUNT(*) FROM \"")) return scalar(Integer.toString(inserted));
    if (sql.startsWith("SELECT USER")) return scalar("TEST");
    throw new AssertionError("unknown fixture query: " + sql);
  }

  private PreparedStatement statement(String prepared, boolean target) {
    Map<Integer,String> params = new HashMap<>();
    return proxy(PreparedStatement.class, new Call() {
      int batch, resultNumber;
      String sql = prepared;
      public Object invoke(String method, Object[] args) throws SQLException {
        switch (method) {
          case "setBigDecimal": params.put((int)args[0], ((java.math.BigDecimal)args[1]).toPlainString()); return null;
          case "setString": params.put((int)args[0], (String)args[1]); return null;
          case "setNull": params.put((int)args[0], null); return null;
          case "execute":
            if (args != null) sql = (String)args[0];
            resultNumber = 0;
            if (mode.equals("unsupported-index-stats") && sql.contains("INDEX_STATS_SHOW"))
              throw new SQLException("unsupported statistics", "", -7090);
            if (mode.equals("denied-ddl") && sql.contains("DBMS_METADATA.GET_DDL"))
              throw new SQLException("permission denied");
            if (sql.startsWith("SELECT") || sql.startsWith("EXPLAIN") || sql.contains("STATS_SHOW")) return true;
            mutations.add(sql);
            if ((mode.equals("ddl") && sql.startsWith("CREATE")) ||
                (mode.equals("stats") && sql.contains("GATHER_TABLE"))) throw new SQLException("fixture statement failure");
            return false;
          case "executeQuery":
            if (sql.startsWith("SELECT * FROM") && sql.endsWith(" WHERE 1=0")) {
              List<String> columns = Arrays.asList("ID", "K", "V", "LABEL");
              return proxy(ResultSet.class, (m, a) -> {
                if (m.equals("close")) return null;
                if (!m.equals("getMetaData")) throw new AssertionError(m);
                return proxy(ResultSetMetaData.class, (key, arg) -> {
                  if (key.equals("getColumnCount")) return columns.size();
                  if (key.equals("getColumnName")) return columns.get((int)arg[0] - 1);
                  if (key.equals("isAutoIncrement")) return (int)arg[0] == 1;
                  throw new AssertionError(key);
                });
              });
            }
            return rows(data(args == null ? sql : (String)args[0], params, target));
          case "getResultSet":
            if (resultNumber == 1) return rows(new String[][]{
                {null,null,null,"FREQUENCY","1","1"}, {null,null,null,"FREQUENCY","10","1"}});
            if (mode.equals("capture") && sql.startsWith("EXPLAIN FOR"))
              return rows(data(sql, params, target), "LEVEL_ID","OPERATION","TAB_NAME","IDX_NAME","SCAN_TYPE","ROW_NUMS");
            return rows(data(sql, params, target));
          case "getMoreResults": return ++resultNumber == 1 && sql.contains("COLUMN_STATS_SHOW");
          case "getUpdateCount": return -1;
          case "addBatch": batch++; return null;
          case "executeBatch":
            if (Arrays.asList("batch","rollback","cleanup").contains(mode)) throw new SQLException("fixture batch failure");
            int[] counts = new int[batch];
            Arrays.fill(counts, 1);
            inserted += batch;
            mutations.add("inserted " + batch);
            return counts;
          case "clearBatch": batch = 0; return null;
          case "close": return null;
          default: throw new AssertionError(method);
        }
      }
    });
  }

  private static ResultSet rows(String[][] data, String... labels) {
    int[] index = {-1};
    return proxy(ResultSet.class, (method, args) -> {
      switch (method) {
        case "next": return ++index[0] < data.length;
        case "getString": return data[index[0]][(int)args[0]-1];
        case "getMetaData": return proxy(ResultSetMetaData.class, (m,a) -> {
          if (m.equals("getColumnCount")) return data.length == 0 ? 1 : data[0].length;
          if (m.equals("getColumnLabel")) return labels.length == 0 ? "C" + a[0] : labels[(int)a[0]-1];
          throw new AssertionError(m);
        });
        case "close": return null;
        default: throw new AssertionError(method);
      }
    });
  }
}
