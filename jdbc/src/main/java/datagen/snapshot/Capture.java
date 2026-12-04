package datagen.snapshot;

import com.fasterxml.jackson.databind.DeserializationFeature;
import com.fasterxml.jackson.databind.JsonNode;
import datagen.io.Json;
import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.math.BigInteger;
import java.nio.charset.StandardCharsets;
import java.nio.file.Paths;
import java.sql.Connection;
import java.sql.PreparedStatement;
import java.sql.ResultSet;
import java.sql.SQLException;
import java.text.MessageFormat;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.stream.Collectors;

/** Captures private inputs for the Rust case packer on one source connection. */
public final class Capture {
  private Capture() {}

  private static String template(String name) throws IOException {
    try (InputStream stream = Capture.class.getResourceAsStream("/" + name)) {
      if (stream == null) throw new IOException("Missing profile template: " + name);
      BufferedReader reader = new BufferedReader(new InputStreamReader(stream, StandardCharsets.UTF_8));
      return reader.lines().collect(Collectors.joining("\n"));
    }
  }

  private static String identifier(JsonNode obj, String key) {
    String value = ReproLayout.field(obj, key);
    return "\"" + value.replace("\"", "\"\"") + "\"";
  }

  private static String table(JsonNode layout, String role) {
    JsonNode obj = layout.path(role);
    return identifier(obj, "schema") + "." + identifier(obj, "name");
  }

  private static void bind(PreparedStatement statement, int position, JsonNode value) throws SQLException {
    if (value.isTextual()) statement.setString(position, value.textValue());
    else statement.setBigDecimal(position, value.decimalValue());
  }

  public static Map<String, Object> run(Connection db, String sql, String layoutPath, String paramsPath)
      throws IOException, SQLException {
    JsonNode params = Json.MAPPER.readerFor(JsonNode.class).with(DeserializationFeature.USE_BIG_DECIMAL_FOR_FLOATS)
        .readValue(Paths.get(paramsPath).toFile());
    if (params == null || !params.isObject() || params.size() != 2)
      throw new IllegalArgumentException("--params 需要包含 a 和 b 的 JSON 对象");
    for (String key : new String[]{"a", "b"}) {
      JsonNode value = params.path(key);
      if (!value.isTextual() && !value.isNumber())
        throw new IllegalArgumentException("参数 " + key + " 须为字符串或数字");
    }

    JsonNode layout = Json.MAPPER.readTree(Paths.get(layoutPath).toFile());
    Map<String, Object> result = new LinkedHashMap<>();
    result.put("snapshot", Export.capture(db, sql, layoutPath));
    String rank = template("profile-rank.sql");
    String profile = MessageFormat.format(template("profile.sql"),
        MessageFormat.format(rank, identifier(layout, "filter_a"), "?"),
        MessageFormat.format(rank, identifier(layout, "filter_b"), "?"),
        table(layout, "parent"), identifier(layout, "foreign_key"),
        table(layout, "child"), identifier(layout, "parent_id"));
    List<Map<String, BigInteger>> groups = new ArrayList<>();
    try (PreparedStatement statement = db.prepareStatement(profile)) {
      // Each rank expression compares its filter value twice.
      for (int i = 1; i <= 4; i++) bind(statement, i, params.get(i <= 2 ? "a" : "b"));
      try (ResultSet rows = statement.executeQuery()) {
        while (rows.next()) {
          Map<String, BigInteger> group = new LinkedHashMap<>();
          int column = 1;
          for (String label : new String[]{"a", "b", "fanout", "parents"})
            group.put(label, new BigInteger(rows.getString(column++)));
          groups.add(group);
        }
      }
    }
    result.put("groups", groups);
    return result;
  }
}
