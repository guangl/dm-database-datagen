# 贡献指南

复现问题时，请提供 `datagen --version`、操作系统及架构、实际命令、退出码、预期结果和实际结果。涉及数据库时，请使用可分享的最小建表语句或合成快照，并附上 DM8 版本。安全问题见[安全报告方式](SECURITY.md)。

## 目录导航

| 目录 | 内容 |
| --- | --- |
| `src/cli/` | 参数解析、命令分发、配置与插件入口。`output.rs` 负责输入保护和文件替换，`from_sql/report.rs` 输出预览与 NDJSON |
| `src/model.rs`、`src/files.rs` | 共享的表、列、索引和外键模型，以及 JSON 和 CSV 读取函数 |
| `src/query/` | SQL 解码与解析、CTE 作用域、表和列的名称解析、连接条件与字面量提取 |
| `src/snapshot/` | 读取 TOML 和 JSON 快照、解析执行计划、校验基表和外键依赖 |
| `src/synthesize/` | `plan/` 规划行数与键约束，`domain/` 处理各列类型的值域，`workload.rs` 和 `histogram.rs` 结合查询条件与直方图调整生成值 |
| `src/repro/` | 双表复现包的生成与比较、计划和统计信息脱敏、分组查询与装载 SQL |
| `examples/` | 内置 TOML 和 CSV 样例，以及[订单 Demo](examples/README.md) |
| `tests/` | 顶层为 Cargo 集成测试，`platform/` 验证 Shell 和安装器，`repro/` 验证文件复现流程，`fixtures/` 存放共享样例 |
| `scripts/` | 覆盖率采集与阈值检查 |
| `docs/` | GitHub Pages 站点和公开安装脚本 |

维护时请留意两处兼容性约定。

- `from-sql` 预览会将规划错误写入 `generation_error`。带 `--rows` 时，同一错误会导致命令失败，已有输出文件应保留。
- `capture` 和 `repro pack` 使用同一个打包入口。`repro compare` 用相同规则处理测试侧数据。增加复现包字段时，检查旧版兼容性，并验证包中没有原始表名、SQL 或直方图取值。

## 本地开发

使用 Rust 1.89 或更新版本。

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo run --locked -- generate --table app.demo --rows 2
```

修改样例或复现包格式后，运行以下回归命令。它会在临时目录执行 `init` 和 `capture`，核对订单 Demo 的三条 INSERT，并比较两种输入格式生成的结果。

```sh
cargo build --locked
python3 tests/repro/roundtrip.py target/debug/datagen
```

## 提交变更

从 `main` 创建分支，提交范围聚焦在要解决的问题。Pull Request 请描述使用者可观察到的行为、验证命令和实际测试过的平台。涉及 CLI 参数、快照格式或安装方式的改动，请同步更新[使用说明](README.md)、[GitHub Pages 使用指南](docs/index.html)和[更新日志](CHANGELOG.md)的 `Unreleased` 段。

## 维护者发布

1. 将本次发布的 `Unreleased` 条目移到形如 `## [0.1.0] - YYYY-MM-DD` 的段落，填入实际版本和日期，保留新的 `Unreleased` 段，并补上版本标签链接。
2. 对齐 `Cargo.toml` 和 `Cargo.lock` 的版本，运行上述测试及 `cargo publish --locked --dry-run`，确认 crate 能重新构建。
3. 推送与 Cargo 版本匹配的 `v<版本>` 标签。工作流构建二进制和校验清单，发布 GitHub Release 与 crate。发布配置见[工作流](https://github.com/guangl/dm-database-datagen/blob/main/.github/workflows/ci.yml)。

### 行覆盖率与函数覆盖率

在 Linux 或 macOS 上运行 `scripts/coverage.sh`，需要 Python 3、Rust 的 llvm-tools 和 cargo-llvm-cov。脚本验证 Rust 单元测试、CLI 文件输入、SQLite 分布往返和 Shell 入口，报告输出至 `target/coverage/rust.info`。

CI 在 Linux x86_64 上要求 `src/` 下 Rust 生产代码的行覆盖率和函数覆盖率均达到 100%，不计单元测试文件 `tests.rs`。检查器同时核对 LCOV 的逐行执行次数和 LLVM 汇总数据。缺少源文件、未执行的行或未覆盖的函数都会使检查失败。
