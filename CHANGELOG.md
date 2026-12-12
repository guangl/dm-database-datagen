# Changelog

这里记录使用者升级时需要了解的命令、数据格式、兼容性和安装方式变化。

## [Unreleased]

### 文件输入

- 增加[订单与明细 Demo](examples/README.md)，提供从初始化到生成装载脚本的命令和预期结果。

- 默认手写输入采用 TOML 快照与 CSV 分组，历史执行计划和运行指标也支持 CSV。`datagen init` 生成可立即运行的三个样例文件。原有 JSON 输入兼容。

- 移除 JDBC 驱动、Java 桥接程序、`jdbc-jar` 和在线写入选项 `--apply`。已有 v1 快照和 v1/v2 复现包继续可用。
- `from-sql --sql-file` 离线分析 SELECT；`--snapshot` 预览计划行数，搭配 `--rows` 可将合成测试行导出为 NDJSON。
- 双表复现使用快照和分组计数文件。`datagen init` 生成输入路径和布局配置，`datagen capture` 生成复现包。旧的连接配置请按新样例迁移。分步命令为 `repro profile/pack/sql/compare`。

### 离线生成与复现修复

- 解析快照类型声明中的长度、精度和小数位，检查与单独配置的冲突。时间精度统一限制为 0 到 6 位，未指定长度的大对象文本列不再受 256 字节限制。
- 生成前检查外键值的宽度、范围和精度，拒绝复合外键中重复的列名。修复超大数字文本范围计算溢出和闰秒直方图导致的崩溃。
- 数值桶校验复用列的取值范围。合并转换后相同的直方图值并累加频数，避免丢失其他类别。
- 打包、装载和比较时分别整理两个过滤列的非命中编号，保留 0 和 1，修复手填编号跳号导致的分布误报。

### 命令行与分发

- `generate` 和 `from-sql` 支持用 `--log-level` 或 `DATAGEN_LOG_LEVEL` 调节标准错误日志。
- 支持作为 `dameng-cli` 插件安装并通过 `dm datagen` 调用。独立 CLI 可为 Bash、Zsh、Fish 和 PowerShell 生成补全脚本。
- `--sql-file` 支持 UTF-8 和带 BOM 的 UTF-16，传入 `-` 时从标准输入读取。两个生成命令均可用 `-o` 保存无 BOM 的 UTF-8 文件。
- 提供 GNU/Linux 和 Windows 安装脚本、按架构命名的 Release 资产及 SHA-256 校验清单。Windows 安装器支持从本地发布文件夹离线安装。
- Windows 发布目标包括 x64、x86 和 ARM64。对三种架构均运行 cmd.exe、Windows PowerShell 5.1 和 PowerShell 7 的验收，发布程序静态链接 MSVC C 运行库。

[Unreleased]: https://github.com/guangl/dm-database-datagen/commits/main/
