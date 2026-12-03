# dm-database-datagen

达梦数据库测试数据生成工具。Cargo 包名为 `dm-database-datagen`，安装后的命令为 `datagen`，也可以通过 `dameng-cli` 调用。

[使用文档](https://guangl.github.io/dm-database-datagen/) · [GitHub Actions](https://github.com/guangl/dm-database-datagen/actions/workflows/ci.yml) · [GitHub Releases](https://github.com/guangl/dm-database-datagen/releases) · [crates.io](https://crates.io/crates/dm-database-datagen) · [Apache-2.0 许可证](LICENSE)

## 从当前源码开始

在 GNU/Linux 上先安装 Rust 和 unixODBC 开发库。例如 Ubuntu 24.04 可用 `sudo apt-get install unixodbc-dev`。连接达梦时还需要注册与系统架构匹配的达梦 ODBC 驱动。macOS 可通过 `brew install unixodbc` 安装驱动管理器，Windows 使用系统 ODBC 管理器。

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

要按实际查询和源库统计生成数据，将源库 ODBC 连接串放入 `DM_SOURCE_ODBC`（下例使用占位符）。以下命令从标准输入读取一条查询，将执行计划、表定义、统计和预计行数输出为 JSON。也可传入查询文件路径。

```sh
export DM_SOURCE_ODBC='DSN=DM_SOURCE;UID=source_user;PWD=source_password'
printf '%s\n' 'SELECT * FROM APP.ORDERS' | datagen from-sql --sql-file - > plan.json
datagen from-sql --sql-file query.sql --max-rows 1000 > plan.json
```

默认执行预览。设置独立测试库的连接串 `DM_TARGET_ODBC` 并显式传入 `--apply` 后，命令才会创建目标对象并写数据。诊断信息写入标准错误，脚本可以用退出码判断命令是否成功。

### 从一条查询生成测试数据

在 PowerShell 中配置两个达梦 ODBC 数据源。下面的 DSN、用户名和口令均为占位符。`query.sql` 是 UTF-8 文件，也可以用 `--sql "SELECT ..."` 直接传入查询。

```powershell
$env:DM_SOURCE_ODBC = 'DSN=DM_SOURCE;UID=source_user;PWD=source_password'
$env:DM_TARGET_ODBC = 'DSN=DM_TEST;UID=test_user;PWD=test_password'
datagen from-sql --sql-file query.sql --scale 0.1 --max-rows 5000 > preview.json
datagen from-sql --sql-file query.sql --scale 0.1 --max-rows 5000 --apply > result.json
```

- **采集。** 支持单条只读 SELECT，包括 JOIN、WITH 和子查询。未限定的表名使用源连接的当前模式。源账号需要能解释查询，读取相关表的目录视图和已有统计，并调用达梦的 `TABLEDEF`、`INDEXDEF` 及 `DBMS_STATS` 统计展示接口。程序也会沿外键找到查询未直接引用的父表。
- **规模和分布。** 默认每表最多 10,000 行。`--scale` 调整行数，`--seed` 控制可重复生成的顺序。生成器利用列的不同值数、空值数、值域和索引组合基数，并按主外键构造关联。有完整频率直方图的普通列会按桶频数分配值，例如保留冷热状态码的比例。报告包含查询常量和统计端点，可出现真实业务值。源表缺少行数统计时，预览仍输出定义及计划，并在 `generation_error` 中说明原因。可用 `--fallback-rows 1000` 指定该表缩放前的估计行数。
- **写入。** 测试账号需能创建或访问同名模式、创建表和索引、写入数据并收集统计。程序验证源库与目标库的数据库标识，按源 DDL 建立缺少的对象，复用定义匹配的空表。源 DDL 引用的自定义表空间需已在测试库配置。已有数据的表会使写入停止。
- **结果。** 数据在同一事务内写入，提交前逐表核对行数。数据写入失败会回滚该事务，已经创建的空对象可在修正问题后复用。成功后重新收集目标统计，并用同一条 SQL 获取目标预估执行计划。`source_plan` 与 `target_plan` 都包含列名和计划节点，方便核对连接方式、索引和估算行数。

当前生成器支持普通基表的常用数值、字符、日期和时间类型。有绑定参数的 SQL 需填入本次测试的具体值。虚拟列、自引用或循环外键等暂不支持的结构会在预览报告中说明。CHECK 条件由测试库在写入时校验。统计拟合、行数缩放和测试库配置都会影响执行计划。

## 使用 dameng-cli

在仓库根目录构建原生程序，再将文件交给 `dm`。插件信息内嵌在可执行文件中，安装和查看帮助均可离线完成。

```sh
cargo build --release --locked
dm install ./target/release/datagen
dm show @guangl/dm-database-datagen
dm datagen --help
```

Windows 的本地文件为 `target\release\datagen.exe`。推送源码后，可使用 `dm install --github guangl/dm-database-datagen` 从 GitHub 构建安装。首次 GitHub Release 发布后，使用 `dm install --release guangl/dm-database-datagen` 下载匹配本机的二进制。插件接口遵循 [dameng-cli 插件协议](https://github.com/guangl/dameng-cli/blob/main/docs/guide.md)。

## GNU/Linux 安装与 Shell 补全

发布包提供 x86_64 和 ARM64 两种 GNU/Linux 二进制，构建环境为 Ubuntu 24.04。安装器需要 `curl`、`sha256sum` 及 unixODBC 运行库（Ubuntu 24.04 对应 `libodbc2`）。首次发布后，以下命令将校验下载文件的 SHA-256 并安装到当前用户目录。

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
sh scripts/test-shell.sh target/release/datagen
cargo package --locked
```

在两个专用 DM8 测试库配置好 `DM_SOURCE_ODBC`、`DM_TARGET_ODBC` 后，可运行 `cargo test --locked --test from_sql_live -- --ignored` 验证真实双库流程。测试使用各自新建的临时模式准备样本并在结束时清理，两端账号均需相应的建模和写入权限。

GitHub Actions 在 Linux x86_64、Linux ARM64、Apple Silicon 和 Windows x86_64 上编译并测试。Linux 还运行 Shell 冒烟测试，x86_64 Linux 会用真实的 `dm` 安装并调用插件。

首次发布前，在 GitHub 仓库 **Settings → Pages → Source** 选择 **GitHub Actions**，并设置仓库 Actions secret `CARGO_REGISTRY_TOKEN`，供发布任务访问 crates.io。将 `Cargo.toml` 和 `Cargo.lock` 的版本一起提交后，推送匹配版本的标签（如 `v0.1.0`）即可触发发布。通过检查后，工作流将四个平台的二进制和 `SHA256SUMS` 上传到 GitHub Releases，并发布 crate。默认分支的 `docs/` 更新会触发 Pages 部署。
