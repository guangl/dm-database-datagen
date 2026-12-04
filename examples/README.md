# 订单与明细离线 Demo

这个例子用一笔订单和两条明细演示双表复现。源查询筛选租户 42、状态 1 的订单，再按订单 ID 关联明细。安装 datagen 后，在一个空目录运行以下三条命令。整个过程只读写本地文件。

```sh
datagen init
datagen capture
datagen repro sql --case case.json --layout datagen.toml -o load.sql
```

## 输入

`init` 生成三份可编辑的文件：

| 文件 | 示例内容 |
| --- | --- |
| [datagen.toml](datagen.toml) | 映射订单表、明细表、主外键和两个过滤列，指定输入与输出路径 |
| [snapshot.toml](snapshot.toml) | 原 SELECT、表定义、表行数，以及带表头的执行计划 |
| [groups.csv](groups.csv) | 两个条件的命中情况、每笔订单的明细数和该组订单数 |

分组文件可以用表格软件打开，也可以由数据库客户端直接导出：

```csv
a,b,fanout,parents
1,1,2,1
```

两个 `1` 表示同时命中两个过滤条件，`fanout=2` 表示每笔订单有两条明细，`parents=1` 表示该组有一笔订单。

## 核对结果

`capture` 生成 `case.json`。第三条命令读入这个复现包，生成 `load.sql`。打开脚本，前三行应为：

```sql
INSERT INTO "APP"."ORDERS" ("ID","TENANT","STATUS") VALUES (1,1,1);
INSERT INTO "APP"."ITEMS" ("ID","ORDER_ID") VALUES (1,1);
INSERT INTO "APP"."ITEMS" ("ID","ORDER_ID") VALUES (2,1);
```

订单的合成 ID 为 1，两条明细的 `ORDER_ID` 都指向它。合成订单使用类别编码 1 表示过滤条件命中。脚本末尾还有收集统计信息的语句和 `COMMIT`。如需在达梦测试库执行脚本，请先准备与测试布局对应的空表。

使用自己的文件时，在 TOML 中替换布局、SQL、计划和表统计，再将同一次采集的四列计数保存为 CSV。复现包保留精确计数，分享前请按数据出域要求审查。
