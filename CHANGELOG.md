# Changelog

这里记录使用者升级时需要了解的命令、数据格式、兼容性和安装方式变化。

## [Unreleased]

### 数据生成

- `datagen generate` 可将指定行数的 `INSERT` 语句写到标准输出或文件，支持 `SCHEMA.TABLE` 表名。
- `datagen from-sql` 可根据 SELECT 查询采集源库的表、列、索引统计与执行计划，并以 JSON 预览各表的生成行数。指定 `--apply` 后，程序按外键依赖顺序向独立测试库写入数据。
- 新增 JDBC 快照工作流。可用 `datagen jdbc-jar -o datagen-jdbc.jar` 导出内嵌工具，在源库侧运行 `java -jar datagen-jdbc.jar export`，再用 `datagen from-sql --snapshot` 在另一台机器上预览或写入。
- 当报告输出和输入快照指向同一文件时，`from-sql` 会在写入前报错，保留原始快照。此检查也适用于同一文件的不同路径。

### JDBC 采集与权限

- 源端通过 `DBMS_METADATA.GET_DDL` 读取表和独立索引定义，通过 `DBMS_STATS` 的统计展示接口读取已有统计。测试端同样使用 `GET_DDL` 核对已有对象。跨模式采集时，表上的 `SELECT` 权限可能不足以读取 DDL。[源端和目的端权限清单](README.md#源端和目的端需要什么权限)

### 双表查询复现

- 运行 `datagen init` 生成单文件配置 `datagen.toml`，填写源库连接、SQL、布局和参数后可直接运行 `datagen capture`。

- 新增当前目录快捷命令 `datagen capture` 及完整命令 `datagen repro capture`，读取生产布局、SQL 和过滤参数，在源端采集快照与分组计数，一次生成可审查的复现包。

- 新增 `datagen repro profile/pack/sql/compare`，支持父表两个等值条件与明细表单列外键连接的查询。可在生产域内按过滤值和明细数采集分组，在独立测试库生成合成数据，再比较分布、统计与执行计划。
- JDBC 导出新增 `--repro-layout`，将列统计采集限定在关联列和过滤列。新生成的复现包为 v2，装载和比较仍支持 v1。复现包保留精确分组计数，分享前需审查。[双表复现指南](README.md#生产数据留在域内的双表查询复现)

### 命令行与分发

- `generate` 和 `from-sql` 支持用 `--log-level` 或 `DATAGEN_LOG_LEVEL` 调节标准错误日志。SQL 和测试行分批异步写出，长时间等待 JDBC 时会定时报告进度。
- 支持作为 `dameng-cli` 插件安装并通过 `dm datagen` 调用。独立 CLI 可为 Bash、Zsh、Fish 和 PowerShell 生成补全脚本。
- `--sql-file` 支持 UTF-8 和带 BOM 的 UTF-16，传入 `-` 时从标准输入读取。两个生成命令均可用 `-o` 保存无 BOM 的 UTF-8 文件。
- 提供 GNU/Linux 和 Windows 安装脚本、按架构命名的 Release 资产及 SHA-256 校验清单。Windows 安装器支持从本地发布文件夹离线安装。
- Windows 发布目标包括 x64、x86 和 ARM64。对三种架构均运行 cmd.exe、Windows PowerShell 5.1 和 PowerShell 7 的验收，发布程序静态链接 MSVC C 运行库。

[Unreleased]: https://github.com/guangl/dm-database-datagen/commits/main/
