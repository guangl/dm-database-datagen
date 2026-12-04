package datagen;

import com.fasterxml.jackson.databind.DeserializationFeature;
import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.ObjectMapper;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.io.PrintStream;
import java.nio.ByteBuffer;
import java.nio.charset.Charset;
import java.nio.charset.StandardCharsets;
import java.nio.file.AtomicMoveNotSupportedException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.nio.file.StandardCopyOption;
import java.sql.Connection;
import java.sql.DriverManager;
import java.util.Arrays;
import java.util.HashMap;
import java.util.Map;
import java.util.List;
import java.util.Collections;
import java.util.Properties;

public final class Main {
  static final ObjectMapper JSON =
      new ObjectMapper().enable(DeserializationFeature.FAIL_ON_TRAILING_TOKENS);
  private static final String USAGE =
      "java -jar datagen-jdbc.jar export (--sql-file FILE|- | --sql SQL) [--repro-layout FILE] [--out FILE|-]\n"
          + "java -jar datagen-jdbc.jar apply --manifest FILE --rows FILE [--out FILE|-]\n"
          + "Connections: DM_SOURCE_JDBC_URL, DM_SOURCE_JDBC_USER, DM_SOURCE_JDBC_PASSWORD\n"
          + "             DM_TARGET_JDBC_URL, DM_TARGET_JDBC_USER, DM_TARGET_JDBC_PASSWORD";

  private Main() {}

  public static void main(String[] args) throws Exception {
    try {
      run(args);
    } catch (Exception failure) {
      // Child processes and remote launchers always receive UTF-8 diagnostics.
      PrintStream err = new PrintStream(System.err, true, "UTF-8");
      StringBuilder message = new StringBuilder();
      for (Throwable cause = failure; cause != null; cause = cause.getCause()) {
        if (message.length() > 0) message.append("\n");
        message.append(
            cause.getMessage() == null ? cause.getClass().getSimpleName() : cause.getMessage());
      }
      err.println("datagen-jdbc: " + redact(message.toString()));
      System.exit(1);
    }
  }

  private static String redact(String text) {
    for (String side : Arrays.asList("SOURCE", "TARGET")) {
      for (String field : Arrays.asList("URL", "PASSWORD", "USER")) {
        String value = System.getenv("DM_" + side + "_JDBC_" + field);
        if (value != null && !value.isEmpty()) text = text.replace(value, "[redacted]");
      }
    }
    return text;
  }

  private static void run(String[] args) throws Exception {
    if (args.length == 0
        || "--help".equals(args[0])
        || "-h".equals(args[0])
        || (args.length == 2 && "--help".equals(args[1]))) {
      System.out.println(USAGE);
      return;
    }
    boolean export = "export".equals(args[0]);
    if (!export && !"apply".equals(args[0])) throw new IllegalArgumentException(USAGE);
    String[] names =
        export
            ? new String[] {"--out", "--sql", "--sql-file", "--repro-layout"}
            : new String[] {"--out", "--manifest", "--rows"};
    Map<String, String> options = new HashMap<>();
    for (int i = 1; i < args.length; i += 2) {
      String key = args[i];
      if (!Arrays.asList(names).contains(key)
          || i + 1 >= args.length
          || options.put(key, args[i + 1]) != null) {
        throw new IllegalArgumentException(USAGE);
      }
    }
    String sql = null;
    JsonNode manifest = null;
    Path rows = null;
    if (export) {
      if (options.containsKey("--sql") == options.containsKey("--sql-file")) {
        throw new IllegalArgumentException("export requires one of --sql-file and --sql");
      }
      sql =
          options.containsKey("--sql") ? options.get("--sql") : readSql(options.get("--sql-file"));
    } else {
      if (!options.containsKey("--manifest") || !options.containsKey("--rows")) {
        throw new IllegalArgumentException("apply requires --manifest and --rows");
      }
      manifest = JSON.readTree(Paths.get(options.get("--manifest")).toFile());
      if (manifest == null || !manifest.isObject())
        throw new IllegalArgumentException("invalid manifest");
      rows = Paths.get(options.get("--rows"));
      if (!Files.isRegularFile(rows)) throw new IOException("rows file does not exist: " + rows);
    }
    String output = options.getOrDefault("--out", "-");
    Path file = "-".equals(output) ? null : Paths.get(output).toAbsolutePath().normalize();
    for (String input : Arrays.asList("--sql-file", "--manifest", "--rows", "--repro-layout")) {
      if (file != null && options.containsKey(input) && !"-".equals(options.get(input))) {
        Path other = Paths.get(options.get(input)).toAbsolutePath().normalize();
        if (file.equals(other) || (Files.exists(file) && Files.isSameFile(file, other))) {
          throw new IllegalArgumentException("--out would overwrite an input file");
        }
      }
    }
    Path temp = file == null ? null : Files.createTempFile(file.getParent(), ".datagen-", ".tmp");
    try {
      Object result;
      try (Connection c = connect(export ? "SOURCE" : "TARGET")) {
        result = export ? Export.capture(c, sql, reproColumns(options.get("--repro-layout"))) : Apply.run(c, manifest, rows);
      }
      if (temp == null) {
        JSON.writerWithDefaultPrettyPrinter().writeValue(System.out, result);
      } else {
        try (OutputStream out = Files.newOutputStream(temp)) {
          JSON.writerWithDefaultPrettyPrinter().writeValue(out, result);
        }
        try {
          Files.move(
              temp, file, StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
        } catch (AtomicMoveNotSupportedException ex) {
          Files.move(temp, file, StandardCopyOption.REPLACE_EXISTING);
        }
      }
    } finally {
      if (temp != null) Files.deleteIfExists(temp);
    }
  }

  private static String field(JsonNode node, String name) {
    JsonNode value = node.path(name);
    if (!value.isTextual() || value.textValue().isEmpty())
      throw new IllegalArgumentException("Invalid repro layout field: " + name);
    return value.textValue();
  }

  private static Map<Export.Name, List<String>> reproColumns(String path) throws IOException {
    if (path == null) return null;
    JsonNode layout = JSON.readTree(Paths.get(path).toFile());
    if (layout == null || !layout.isObject()) throw new IllegalArgumentException("Invalid repro layout");
    Map<Export.Name, List<String>> columns = new HashMap<>();
    for (String role : Arrays.asList("parent", "child")) {
      JsonNode table = layout.path(role);
      Export.Name name = new Export.Name(field(table, "schema"), field(table, "name"));
      List<String> selected = role.equals("parent")
          ? Arrays.asList(field(layout, "parent_id"), field(layout, "filter_a"), field(layout, "filter_b"))
          : Collections.singletonList(field(layout, "foreign_key"));
      if (columns.put(name, selected) != null) throw new IllegalArgumentException("Duplicate repro table");
    }
    return columns;
  }

  static Connection connect(String side) throws Exception {
    String prefix = "DM_" + side + "_JDBC_";
    String url = required(prefix + "URL");
    if (!url.startsWith("jdbc:dm:"))
      throw new IllegalArgumentException(prefix + "URL must start with jdbc:dm:");
    Properties props = new Properties();
    props.setProperty("user", required(prefix + "USER"));
    props.setProperty("password", required(prefix + "PASSWORD"));
    Class.forName("dm.jdbc.driver.DmDriver");
    DriverManager.setLoginTimeout(15);
    return DriverManager.getConnection(url, props);
  }

  private static String required(String name) {
    String value = System.getenv(name);
    if (value == null || value.isEmpty()) throw new IllegalArgumentException("Set " + name);
    return value;
  }

  private static String readSql(String source) throws IOException {
    byte[] bytes;
    if ("-".equals(source)) {
      ByteArrayOutputStream buf = new ByteArrayOutputStream();
      byte[] chunk = new byte[8192];
      InputStream in = System.in;
      int count;
      while ((count = in.read(chunk)) != -1) buf.write(chunk, 0, count);
      bytes = buf.toByteArray();
    } else {
      bytes = Files.readAllBytes(Paths.get(source));
    }
    Charset charset = StandardCharsets.UTF_8;
    int offset = 0;
    if (bytes.length >= 2 && bytes[0] == (byte) 0xff && bytes[1] == (byte) 0xfe) {
      charset = StandardCharsets.UTF_16LE;
      offset = 2;
    } else if (bytes.length >= 2 && bytes[0] == (byte) 0xfe && bytes[1] == (byte) 0xff) {
      charset = StandardCharsets.UTF_16BE;
      offset = 2;
    } else if (bytes.length >= 3
        && bytes[0] == (byte) 0xef
        && bytes[1] == (byte) 0xbb
        && bytes[2] == (byte) 0xbf) {
      offset = 3;
    }
    return charset
        .newDecoder()
        .decode(ByteBuffer.wrap(bytes, offset, bytes.length - offset))
        .toString();
  }
}
