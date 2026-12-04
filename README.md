# dm-database-datagen

达梦数据库测试数据生成工具。Cargo 包名为 `dm-database-datagen`，安装后的命令为 `datagen`，也可以通过 `dameng-cli` 调用。

[使用文档](https://guangl.github.io/dm-database-datagen/) · [GitHub Actions](https://github.com/guangl/dm-database-datagen/actions/workflows/ci.yml) · [GitHub Releases](https://github.com/guangl/dm-database-datagen/releases) · [crates.io](https://crates.io/crates/dm-database-datagen) · [Apache-2.0 许可证](LICENSE)

[更新日志](CHANGELOG.md) · [贡献指南](CONTRIBUTING.md) · [安全报告](SECURITY.md) · [社区行为准则](CODE_OF_CONDUCT.md) · [JDBC 第三方声明](jdbc/THIRD-PARTY.txt)

## 从一条 SQL 开始造数

安装 `datagen` 并准备 Java 8+，将带具体过滤值的 SELECT 保存为 `query.sql`。先设置源库的 `DM_SOURCE_JDBC_URL`（如 `jdbc:dm://source-host:5236`）、`DM_SOURCE_JDBC_USER`、`DM_SOURCE_JDBC_PASSWORD`，预览每张表预计生成的行数：

```sh
datagen from-sql --sql-file query.sql
```

确认预览后，在能访问两端的机器上再设置独立测试库的 `DM_TARGET_JDBC_URL`、`DM_TARGET_JDBC_USER` 和 `DM_TARGET_JDBC_PASSWORD`，执行写入。已有目标表须为空，默认每表最多生成 10,000 行。

```sh
datagen from-sql --sql-file query.sql --apply
```

预览和写入报告可能含业务原值。生产数据须留在域内时，符合条件的双表查询可使用下文的 [repro capture 流程](#生产数据留在域内的双表查询复现)。

## 从当前源码开始

在仓库根目录用 Rust 构建和安装。查询采集与测试库写入通过 Java 8+ 和内嵌 JDBC JAR 完成。

```sh
cargo install --locked --path .
datagen --help
```

首次发布至 crates.io 后，可以使用 `cargo install --locked dm-database-datagen` 安装同一个命令。

## 查询与输出

离线生成器使用固定的 `ID`、`NAME` 两列，适合生成小样本或检查管道。默认生成 10 行，ID 从 1 开始。表名可写为 `SCHEMA.TABLE`，每段使用 ASCII 字母、数字或下划线，首字符为字母或下划线。输出中的标识符会转换为大写并加双引号。

```sh
datagen generate --table app.demo --rows 2 > sample.sql
# 第一行：INSERT INTO "APP"."DEMO" (ID, NAME) VALUES (1, 'row_1');
```

需要在生产数据留在域内的条件下复现双表查询时，请使用 [`datagen repro` 工作流](#生产数据留在域内的双表查询复现)。如果要估算普通 SELECT 涉及的表行数或生成测试数据，可使用下文的 JDBC 快照流程。

### 查看运行日志

`generate` 和 `from-sql` 默认以 `info` 级别向标准错误输出带时间戳的阶段和耗时。用 `--log-level debug` 可查看长时间生成 SQL 时的行数进度，以及快照中每张表的计划行数。用 `2>` 可将日志单独保存。

```sh
datagen from-sql --snapshot snapshot.json --log-level debug -o preview.json 2> datagen.log
```

也可用环境变量 `DATAGEN_LOG_LEVEL` 设置默认级别，命令行参数优先。支持 `off`、`error`、`warn`、`info`、`debug` 和 `trace`。使用 `off` 时，命令失败仍会给出诊断和非零退出码。

SQL 和用于 JDBC 导入的测试行分批异步写出，保留生成顺序。CLI 异步等待 JDBC 子进程，每等待 30 秒报告一次当前动作和已用时间。

### 用 JDBC 导出快照，再由 Rust 生成测试数据

在源库能访问的机器上，使用 Java 8 或更高版本运行 [datagen-jdbc.jar](jdbc/datagen-jdbc.jar)。包内包含达梦 JDBC 驱动。只有 Rust 可执行文件时，也可用 `datagen jdbc-jar -o datagen-jdbc.jar` 导出同一份 JAR。

```powershell
$env:DM_SOURCE_JDBC_URL = 'jdbc:dm://source-host:5236'
$env:DM_SOURCE_JDBC_USER = 'source_user'
$env:DM_SOURCE_JDBC_PASSWORD = 'source_password'
java -jar datagen-jdbc.jar export --sql-file query.sql --out snapshot.json
```

将 `snapshot.json` 交给 Rust。这个 UTF-8 文件包含版本、原始 SQL、默认模式、源库标识、基表及其依赖的 DDL、统计信息和源执行计划。该文件可能含业务原值。生产数据禁止出域时请在生产域内保管，并使用下文的 `repro pack`。在允许访问原始快照的环境可用 `datagen` 在本地预览预计生成的行数。仓库附有一份从示例数据实际导出的[订单快照](tests/fixtures/orders.snapshot.json)。

```powershell
datagen from-sql --snapshot snapshot.json --scale 0.1 --max-rows 5000 -o preview.json
```

在测试环境配置目标连接后，加上 `--apply`。Rust 生成各表的测试行，自动调用内嵌 JAR 批量写入，并在报告中返回目标执行计划。表数据量较大时，临时目录需能容纳一次生成的行文件，程序结束时会清理。

```powershell
$env:DM_TARGET_JDBC_URL = 'jdbc:dm://test-host:5236'
$env:DM_TARGET_JDBC_USER = 'test_user'
$env:DM_TARGET_JDBC_PASSWORD = 'test_password'
datagen from-sql --snapshot snapshot.json --scale 0.1 --max-rows 5000 --apply -o result.json
```

源库和测试库可从同一台机器访问时，也可一步执行。Rust 会调用 JAR 生成临时快照，再走同一套读取和写入流程。Java 从 `JAVA_HOME` 或 `PATH` 查找。数据库地址、账号和密码使用上例中的环境变量，示例值均为占位符。

```powershell
datagen from-sql --sql-file query.sql --scale 0.1 --max-rows 5000 --apply -o result.json
```

- **采集。** 支持单条只读 SELECT，包括 JOIN、WITH 和子查询。未限定的表名使用源连接的当前模式。程序也会沿外键找到查询未直接引用的父表。
- **规模和分布。** 默认每表最多 10,000 行。`--scale` 调整行数，`--seed` 控制可重复生成的顺序。生成器利用列的不同值数、空值数、值域和索引组合基数，并按主外键构造关联。有完整频率直方图的普通列会按桶频数分配值，例如保留冷热状态码的比例。报告包含查询常量和统计端点，可出现真实业务值。源表缺少行数统计时，预览仍输出定义及计划，并在 `generation_error` 中说明原因。可用 `--fallback-rows 1000` 指定该表缩放前的估计行数。
- **写入。** 程序验证源库与目标库的数据库标识，按源 DDL 建立缺少的对象，复用定义匹配的空表。源 DDL 引用的自定义表空间需已在测试库配置。已有数据的表会使写入停止。
- **结果。** 数据在同一事务内写入，提交前逐表核对行数。数据写入失败会回滚该事务，已经创建的空对象可在修正问题后复用。成功后重新收集目标统计，并用同一条 SQL 获取目标预估执行计划。`source_plan` 与 `target_plan` 都包含列名和计划节点，方便核对连接方式、索引和估算行数。

当前生成器支持普通基表的常用数值、字符、日期和时间类型。有绑定参数的 SQL 需填入本次测试的具体值。虚拟列、自引用或循环外键等暂不支持的结构会在预览报告中说明。CHECK 条件由测试库在写入时校验。统计拟合、行数缩放和测试库配置都会影响执行计划。

### 源端和目的端需要什么权限

从 SQL 采集或预览时使用源端账号。用已有快照运行 `from-sql --snapshot` 预览时，两端均无需连接。加上 `--apply` 后才连接目的端；用快照写入时只需目的端账号。两端均无需直接查询 `SYS.ALL_TABLES`。

| 场景 | 账号需要具备的权限或能力 |
| --- | --- |
| 源端采集 | 可登录，对 SQL 涉及的基表和沿外键引用的父表有整表 `SELECT` 权限，能对原 SQL 执行 `EXPLAIN FOR`。能调用 `DBMS_METADATA.GET_DDL` 读取这些表和独立索引的定义，并调用 `DBMS_STATS.TABLE_STATS_SHOW`、`COLUMN_STATS_SHOW`、`INDEX_STATS_SHOW` 读取已有统计。 |
| 目的端复用已有空表和索引 | 可登录，能查看相关对象并用 `DBMS_METADATA.GET_DDL` 核对定义；对每张目标表有 `SELECT`、`INSERT` 权限，能执行 `LOCK TABLE … IN EXCLUSIVE MODE NOWAIT`。有自增列时还要能执行 `SET IDENTITY_INSERT`。 |
| 目的端自动补建对象 | 模式缺失时需要 `CREATE SCHEMA`。在账号自己的模式下，缺表时需要 `CREATE TABLE`，缺独立索引时需要 `CREATE INDEX`。跨用户模式建对象时须具备该模式的相应建对象权限；涉及其他所有者的外键父表时，还要核对父表上的 `REFERENCES` 权限。 |
| 目的端写入后 | 能对目标表执行 `DBMS_STATS.GATHER_TABLE_STATS` 并对原 SQL 执行 `EXPLAIN FOR`；需要切换到源 SQL 的默认模式时，能执行 `SET SCHEMA`。统计收集和执行计划在数据提交后运行。 |

**目录视图。** 源端需能查询 `SYS.ALL_TAB_COLUMNS`、`SYS.ALL_TAB_COLS`、`SYS.ALL_INDEXES`、`SYS.ALL_IND_COLUMNS`、`SYS.ALL_CONSTRAINTS` 和 `SYS.ALL_CONS_COLUMNS`。解析当前模式下的 `DUAL` 时还会查询 `SYS.ALL_SYNONYMS` 和 `SYS.ALL_OBJECTS`。目的端使用 `SYS.ALL_OBJECTS` 和 `SYS.ALL_INDEXES` 检查对象是否存在。

**跨模式 DDL。** 建议用表所有者账号采集。用其他账号时，可先以该账号执行 `SELECT DBMS_METADATA.GET_DDL('TABLE','表名','模式名')`，有独立索引时再用 `'INDEX'` 和索引名核对。DM8 实测中，仅获跨模式表 `SELECT` 的账号能读取统计，但读取 DDL 返回权限不足。[达梦 DBMS_METADATA 文档](https://eco.dameng.com/document/dm/zh-cn/pm/dbms_metadata-package)、[DBMS_STATS 文档](https://eco.dameng.com/document/dm/zh-cn/pm/dbms_stats-package)、[权限管理文档](https://eco.dameng.com/document/dm/zh-cn/pm/discretionary-access-control)

## 使用 dameng-cli

在仓库根目录构建原生程序，再将文件交给 `dm`。插件信息内嵌在可执行文件中，安装和查看帮助均可离线完成。

```sh
cargo build --release --locked
dm install ./target/release/datagen
dm show @guangl/dm-database-datagen
dm datagen --help
```

Windows 的本地文件为 `target\release\datagen.exe`。推送源码后，可使用 `dm install --github guangl/dm-database-datagen` 从 GitHub 构建安装。首次 GitHub Release 发布后，使用 `dm install --release guangl/dm-database-datagen` 下载匹配本机的二进制。插件接口遵循 [dameng-cli 插件协议](https://github.com/guangl/dameng-cli/blob/main/docs/guide.md)。

## Windows 安装与终端用法

首次 Release 发布后，Windows PowerShell 5.1 和 PowerShell 7 均可运行以下命令。安装器校验 SHA-256 和可执行文件架构，默认安装到当前用户目录。

```powershell
Invoke-WebRequest -UseBasicParsing https://guangl.github.io/dm-database-datagen/install.ps1 -OutFile install.ps1
.\install.ps1
$env:Path = "$env:LOCALAPPDATA\Programs\datagen\bin;$env:Path"
datagen --version
```

安装器支持 `-Architecture x64|x86|arm64`、`-Version v0.1.0` 和 `-BinDir`。离线安装时，将目标架构的 `.exe` 和同一版本的 `SHA256SUMS` 放在一个文件夹，再运行 `.\install.ps1 -ReleaseDir 'D:\release files'`。从源码安装可直接运行 `cargo install --locked --path .`。

PowerShell 和 cmd.exe 都可直接调用 `datagen.exe`。使用 `-o` 可在两种终端中保存相同的 UTF-8 文件。SQL 输入支持带 BOM 的 UTF-16，包括 Windows PowerShell 5.1 默认的 `Out-File` 文件。通过 PowerShell 管道发送中文 SQL 时，可先把当前会话的 `$OutputEncoding` 设为 UTF-8。

```powershell
$OutputEncoding = [Text.UTF8Encoding]::new($false)
datagen generate --table app.demo --rows 2 -o '示例 数据.sql'
datagen completions powershell | Out-String | Invoke-Expression
```

```bat
datagen.exe generate --table app.demo --rows 2 > "sample data.sql"
datagen.exe from-sql --snapshot "snapshot.json" -o "preview.json"
```

要作为本地插件运行，在仓库根目录执行 `cargo build --locked --release`、`dm install .\target\release\datagen.exe`，然后调用 `dm datagen --help`。连接 DM8 时配置与上文相同的 JDBC 环境变量；离线预览已有快照只需 Rust 可执行文件。

## GNU/Linux 安装与 Shell 补全

发布包提供 x86_64 和 ARM64 两种 GNU/Linux 二进制，构建环境为 Ubuntu 24.04。安装器需要 `curl` 和 `sha256sum`。首次发布后，以下命令将校验下载文件的 SHA-256 并安装到当前用户目录。

```sh
curl -fsSLo install.sh https://guangl.github.io/dm-database-datagen/install.sh
sh install.sh
export PATH="$HOME/.local/bin:$PATH"
datagen --version
```

可用 `sh install.sh --version v0.1.0 --bin-dir "$HOME/bin"` 指定标签和安装目录。当前 Bash 会话执行 `source <(datagen completions bash)` 即可加载补全，Zsh 和 Fish 用户可分别运行 `datagen completions zsh` 和 `datagen completions fish` 生成脚本。

## 验证与发布

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
sh tests/platform/test-shell.sh target/release/datagen
cargo package --locked
```

要从 Java 源码重新打包，在仓库根目录配置 JDK 和 Python 3 后执行 `python jdbc/build.py`。构建脚本校验依赖的 SHA-256，生成 `jdbc/datagen-jdbc.jar`。

安装 JDK 并为两个专用 DM8 测试库配置好 `DM_SOURCE_JDBC_*`、`DM_TARGET_JDBC_*` 后，可运行 `cargo test --locked --test from_sql_live -- --ignored` 验证真实双库流程。测试使用各自新建的临时模式准备样本并在结束时清理，两端账号均需相应的建模和写入权限。

GitHub Actions 覆盖 GNU/Linux x86_64 和 ARM64、macOS Apple Silicon，以及 Windows x64、x86 和 ARM64。Windows 验证 cmd.exe、Windows PowerShell 5.1、PowerShell 7 和安装器；Linux 验证 Shell 与安装器，x86_64 Linux 还使用真实的 `dm` 安装并调用插件。

首次发布前，在 GitHub 仓库 **Settings → Pages → Source** 选择 **GitHub Actions**，并设置仓库 Actions secret `CARGO_REGISTRY_TOKEN`，供发布任务访问 crates.io。推送与 Cargo 版本匹配的标签（如 `v0.1.0`）后，工作流会将六个平台的二进制、JDBC JAR 和 `SHA256SUMS` 上传到 GitHub Releases，并发布 crate。默认分支的 `docs/` 更新会触发 Pages 部署。维护步骤见[贡献指南](CONTRIBUTING.md)。

## 生产数据留在域内的双表查询复现

`datagen repro` 首版适用于父表上两个类别列的等值过滤，以及单列主键到明细外键的一对多连接。父键必须唯一且非空，明细全部关联父记录。生产侧的配置和测试侧的布局按相同顺序列出对应索引。

1. 在生产域内的工作目录首次运行 `datagen init`，编辑生成的 [datagen.toml 配置样例](examples/datagen.toml)。把 SELECT 写在 `sql` 中，在 `[source]` 填源库连接，在 `[layout]` 填父子表、列和索引，在 `[params]` 填与 SQL 等值条件相同的两个过滤值。配置文件保存在生产域内；连接字段省略时沿用对应的 `DM_SOURCE_JDBC_*` 环境变量。

   编辑完成后，每次采集只需运行：

   ```sh
   datagen capture
   ```

   默认生成配置文件旁的 `case.json`。可以在配置中修改 `output`（相对路径以配置文件目录为准），也可用 `-o` 临时覆盖。用 `-c` 可指定另一份配置。当前目录没有 `datagen.toml` 时，原有的 `query.sql`、`private-layout.json` 和 `params.json` 三文件用法仍可使用。自定义分步输入和历史计划参数见 `datagen repro capture --help`。

   已有原始采集材料时，也可沿用分步流程。生产和测试侧分别给 JDBC export 指定本侧布局，仅查询父表关联键、明细外键和两个过滤列的列统计。明细主键用于生成测试行。执行以下命令生成分布查询，再用故障参数绑定 `:a` 和 `:b`，将结果保存为 JSON 对象数组，例如 `[{"a":1,"b":1,"fanout":5,"parents":20}]`。这行表示两个条件都命中的父记录有 20 条，每条关联 5 条明细。类别 0 表示 NULL，1 表示命中，其余编号按各列非命中值的顺序分配。查询需要聚合明细和排序，可在同一时点的生产域内副本采集。出现负计数表示存在孤立或空外键，打包会失败。

   ```sh
   java -jar datagen-jdbc.jar export --sql-file query.sql --repro-layout private-layout.json --out private-snapshot.json
   datagen repro profile --layout private-layout.json -o profile.sql
   datagen repro pack --layout private-layout.json --snapshot private-snapshot.json --groups groups.json -o case.json
   ```

2. 有历史执行计划时给 `repro capture` 或 `repro pack` 加 `--incident-plan plan.json`，格式与快照的 `source_plan` 相同。默认使用采集时的 EXPLAIN。可选的 `--runtime metrics.json` 接受按该执行计划节点顺序排列的对象数组，每个对象支持 `actual_rows`、`elapsed_us`、`spill_bytes`，未知值留空。历史计划与采集时统计可能来自不同时间，应在事故记录中注明。仅将经过出域审查的 case.json 交给测试侧；复现包保留精确计数，包括小分组和热点频次。SQL、DDL、端点、参数、连接信息、计划谓词和对象原名留在域内。未知算子会终止打包。

3. 测试侧按经审查的结构建立空表和索引，核对 DM 构建、会话参数、数据类型及分区。脚本仅写布局中的五个列角色，键从 1 开始，类别写入合成整数或 NULL。目标列应能容纳这些数值，其他必填列需要默认值。当前按数值顺序验证编码，仅适合相应的数值型测试列。执行时在专用空库启用遇错即停；DM 收集统计可提交事务，失败重试前需重新准备空表。

   测试侧的 `test-layout.json` 示例：

   ```json
   {
     "parent": {"schema":"LAB","name":"ORDERS"},
     "child": {"schema":"LAB","name":"ITEMS"},
     "parent_id":"ID", "child_id":"ID", "foreign_key":"ORDER_ID",
     "filter_a":"TENANT", "filter_b":"STATUS",
     "indexes":["IX_TENANT_STATUS","IX_ORDER_ID"]
   }
   ```

   ```sh
   datagen repro sql --case case.json --layout test-layout.json -o load.sql
   datagen repro profile --layout test-layout.json -o verify-distribution.sql
   ```

   默认在装载完成后收集表级统计，然后仅对布局指定的关联列和过滤列逐列调用 `SP_COL_STAT_INIT`。可在 sql 命令加 `--stats-after 1000`，在前 1000 条父记录及其明细装入后收集一次，再装载剩余数据。该方式用于模拟旧统计，装载顺序由分组决定。测试期间控制自动统计刷新，并用快照回读检验。它不能自动还原历史采样结果或物理页布局。

4. 在测试库执行 load.sql，用两个合成参数 `1` 执行 verify-distribution.sql 并导出 test-groups.json。将原查询和绑定参数在域内改写为经审查的测试等价版本，保持投影、谓词、索引与参数类型。用 JDBC export 加 `--repro-layout test-layout.json` 采集测试查询的快照。按需把测试运行指标传给 compare。

   ```sh
   datagen repro compare --case case.json --layout test-layout.json --snapshot test-snapshot.json --groups test-groups.json -o comparison.json
   ```

先看 `groups_equal` 判断组合分布是否一致，再看 `compared_stats_equal` 判断采集的统计是否一致。`operator_differences` 按节点位置列出计划差异；提供运行指标时，`baseline_runtime` 与 `target_runtime` 分别列出两侧实测值。

报告比较组合分布、表行数和块数、两个关联列和两个过滤列的不同值数、空值数和桶频数，以及映射索引的不同键数、叶块数和层数。桶频数按大小比较；两个未知值也可能相等。计划按位置对照层级、算子、表和索引角色、扫描方向及估算行数。报告中的空差异仅覆盖这些字段；仍需核对谓词、分区裁剪和故障时的运行证据。范围条件、多表链、绑定敏感游标的自动重放，以及宕机根因判定均超出当前版本范围。

离线回归可运行 `cargo build --locked` 和 `python3 tests/repro/roundtrip.py target/debug/datagen`。回归使用 SQLite 验证分布 SQL 往返，达梦专用统计过程需另在 DM 测试实例验收。
