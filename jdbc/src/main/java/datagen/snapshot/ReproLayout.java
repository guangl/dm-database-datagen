package datagen.snapshot;

import com.fasterxml.jackson.databind.JsonNode;
import datagen.io.Json;
import java.io.IOException;
import java.nio.file.Paths;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

final class ReproLayout {
  private ReproLayout() {}

  private static String field(JsonNode node, String name) {
    JsonNode value = node.path(name);
    if (!value.isTextual() || value.textValue().isEmpty())
      throw new IllegalArgumentException("Invalid repro layout field: " + name);
    return value.textValue();
  }

  static Map<Export.Name, List<String>> read(String path) throws IOException {
    if (path == null) return null;
    JsonNode layout = Json.MAPPER.readTree(Paths.get(path).toFile());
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
}
