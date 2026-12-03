package datagen;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashSet;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Set;
import net.sf.jsqlparser.expression.JdbcNamedParameter;
import net.sf.jsqlparser.expression.JdbcParameter;
import net.sf.jsqlparser.expression.NumericBind;
import net.sf.jsqlparser.parser.CCJSqlParser;
import net.sf.jsqlparser.parser.CCJSqlParserUtil;
import net.sf.jsqlparser.parser.ParseException;
import net.sf.jsqlparser.parser.SimpleNode;
import net.sf.jsqlparser.parser.Token;
import net.sf.jsqlparser.parser.TokenMgrException;
import net.sf.jsqlparser.schema.Table;
import net.sf.jsqlparser.statement.Statement;
import net.sf.jsqlparser.statement.select.FromItem;
import net.sf.jsqlparser.statement.select.Join;
import net.sf.jsqlparser.statement.select.ParenthesedFromItem;
import net.sf.jsqlparser.statement.select.ParenthesedSelect;
import net.sf.jsqlparser.statement.select.PlainSelect;
import net.sf.jsqlparser.statement.select.Select;

/** Finds base relations in a single DM query while retaining its source spelling for EXPLAIN. */
final class QueryTables {
    private final String schema;
    private final Set<List<String>> roots = new LinkedHashSet<>();
    private String executable;

    private QueryTables(String schema) {
        this.schema = schema;
    }

    static List<String[]> identify(String sql, String schema) {
        return parse(sql, schema).names();
    }

    List<String[]> names() {
        List<String[]> result = new ArrayList<>();
        for (List<String> name : roots) result.add(name.toArray(new String[2]));
        return result;
    }

    String executable() {
        return executable;
    }

    static QueryTables parse(String sql, String schema) {
        if (sql == null || sql.indexOf('\0') >= 0) throw new IllegalArgumentException("SQL 为空或包含空字符");
        try {
            CCJSqlParser parser = CCJSqlParserUtil.newParser(sql).withAllowComplexParsing(true);
            Statement statement = parser.Statement(); // consumes EOF, rejecting another statement
            if (!(statement instanceof Select)) throw new IllegalArgumentException("需要一条 SELECT 查询");
            QueryTables result = new QueryTables(schema);
            SimpleNode root = (SimpleNode) parser.getASTRoot();
            result.walk(root, new HashSet<String>());
            result.executable = sql;
            // The lexer distinguishes a statement terminator from semicolons in literals or comments.
            for (Token token = root.jjtGetFirstToken(); token != null; token = token.next) {
                for (Token trivia = token.specialToken; trivia != null; trivia = trivia.specialToken) {
                    if (trivia.image.startsWith("/*!") || (trivia.image.startsWith("/*")
                            && trivia.image.indexOf("/*", 2) >= 0)) {
                        throw new IllegalArgumentException("不支持嵌套或可执行注释");
                    }
                }
                if (";".equals(token.image)) {
                    result.executable = sql.substring(0, token.absoluteBegin - 1);
                    break;
                }
            }
            return result;
        } catch (ParseException | TokenMgrException ex) {
            throw new IllegalArgumentException("无法解析单条 SELECT 查询", ex);
        }
    }

    // Walking the full syntax tree includes subqueries in expressions, ORDER BY and JOIN ON.
    // Use FromItem nodes to collect relations: a qualified projection such as t.* also has a
    // Table node in JSqlParser, but its qualifier can be an alias.
    private void walk(SimpleNode node, Set<String> outer) {
        Object value = node.jjtGetValue();
        if (value instanceof JdbcNamedParameter || value instanceof JdbcParameter || value instanceof NumericBind) {
            throw new IllegalArgumentException("请先为查询参数提供实际值");
        }
        if ("PlainSelect".equals(node.toString()) && value instanceof PlainSelect) {
            PlainSelect select = (PlainSelect) value;
            if (select.getIntoTables() != null || select.getIntoTempTable() != null
                    || select.getForMode() != null || select.getForClause() != null) {
                throw new IllegalArgumentException("仅支持只读 SELECT，查询包含 INTO 或 FOR 子句");
            }
            from(select.getFromItem(), outer);
            joins(select.getJoins(), outer);
        }
        Set<String> scope = outer;
        for (int i = 0; i < node.jjtGetNumChildren(); i++) {
            SimpleNode child = (SimpleNode) node.jjtGetChild(i);
            if ("WithItem".equals(child.toString())) {
                if (scope == outer) scope = new HashSet<>(outer);
                Token alias = child.jjtGetFirstToken();
                boolean recursive = "RECURSIVE".equalsIgnoreCase(alias.image);
                String name = identifier(recursive ? alias.next.image : alias.image);
                // DM also permits recursive CTEs without the RECURSIVE keyword.
                scope.add(name);
                walk(child, scope);
            } else {
                walk(child, scope);
            }
        }
    }

    private void joins(List<Join> joins, Set<String> scope) {
        if (joins != null) for (Join join : joins) from(join.getRightItem(), scope);
    }

    private void from(FromItem item, Set<String> scope) {
        if (item == null || item instanceof ParenthesedSelect) return;
        if (item instanceof ParenthesedFromItem) {
            ParenthesedFromItem group = (ParenthesedFromItem) item;
            from(group.getFromItem(), scope);
            joins(group.getJoins(), scope);
            return;
        }
        if (!(item instanceof Table)) throw new IllegalArgumentException("不支持的查询表来源 " + item);
        List<String> parts = ((Table) item).getNameParts(); // table first, then its schema
        if (parts.size() < 1 || parts.size() > 2) throw new IllegalArgumentException("仅支持 [模式.]表名");
        String name = identifier(parts.get(0));
        if (parts.size() == 1 && scope.contains(name)) return;
        roots.add(Arrays.asList(parts.size() == 1 ? schema : identifier(parts.get(1)), name));
    }

    private static String identifier(String id) {
        if (id != null && id.length() >= 2 && id.startsWith("\"") && id.endsWith("\"")) {
            return id.substring(1, id.length() - 1).replace("\"\"", "\"");
        }
        if (id == null || !id.matches("[\\p{L}_][\\p{L}\\p{N}_$#]*")) {
            throw new IllegalArgumentException("不支持的达梦标识符 " + id);
        }
        return id.toUpperCase(Locale.ROOT);
    }
}
