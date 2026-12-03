# Changelog

这里记录使用者升级时需要了解的命令、数据格式、兼容性和安装方式变化。

## [Unreleased]

### 数据生成

- `datagen generate` 可将指定行数的 `INSERT` 语句写到标准输出或文件，支持 `SCHEMA.TABLE` 表名。
- `datagen from-sql` 可根据 SELECT 查询采集源库的表、列、索引统计与执行计划，并以 JSON 预览各表的生成行数。指定 `--apply` 后，程序按外键依赖顺序向独立测试库写入数据。
- 新增 JDBC 快照工作流。可用 `datagen jdbc-jar -o datagen-jdbc.jar` 导出内嵌工具，在源库侧运行 `java -jar datagen-jdbc.jar export`，再用 `datagen from-sql --snapshot` 在另一台机器上预览或写入。
- 当报告输出和输入快照指向同一文件时，`from-sql` 会在写入前报错，保留原始快照。此检查也适用于同一文件的不同路径。

### 命令行与分发

- `generate` 和 `from-sql` 支持用 `--log-level` 或 `DATAGEN_LOG_LEVEL` 调节标准错误日志。SQL 和测试行分批异步写出，长时间等待 JDBC 时会定时报告进度。
- 支持作为 `dameng-cli` 插件安装并通过 `dm datagen` 调用。独立 CLI 可为 Bash、Zsh、Fish 和 PowerShell 生成补全脚本。
- `--sql-file` 支持 UTF-8 和带 BOM 的 UTF-16，传入 `-` 时从标准输入读取。两个生成命令均可用 `-o` 保存无 BOM 的 UTF-8 文件。
- 提供 GNU/Linux 和 Windows 安装脚本、按架构命名的 Release 资产及 SHA-256 校验清单。Windows 安装器支持从本地发布文件夹离线安装。
- Windows 发布目标包括 x64、x86 和 ARM64。对三种架构均运行 cmd.exe、Windows PowerShell 5.1 和 PowerShell 7 的验收，发布程序静态链接 MSVC C 运行库。

[Unreleased]: https://github.com/guangl/dm-database-datagen/commits/main/
