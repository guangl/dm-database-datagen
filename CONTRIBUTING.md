# 贡献指南

复现问题时，请提供 `datagen --version`、操作系统及架构、实际命令、退出码、预期结果和实际结果。涉及数据库时，请使用可分享的最小建表语句或合成快照，并附上 DM8 版本。安全问题见[安全报告方式](SECURITY.md)。

## 目录导航

| 目录 | 内容 |
| --- | --- |
| `src/cli/` | 命令行参数、子命令实现和插件入口 |
| `src/query/` | SQL 文件解码和查询分析 |
| `src/snapshot/`、`src/synthesize/` | 快照格式、表结构模型和测试数据合成 |
| `examples/` | 内置 TOML 和 CSV 样例，以及[订单 Demo](examples/README.md) |
| `tests/` | 顶层为 Cargo 集成测试，`platform/` 验证 Shell 和安装器，`repro/` 验证文件复现流程，`fixtures/` 存放共享样例 |
| `scripts/` | 覆盖率采集与阈值检查 |
| `docs/` | GitHub Pages 站点和公开安装脚本 |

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
