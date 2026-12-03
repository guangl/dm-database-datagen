# 贡献指南

复现问题时，请提供 `datagen --version`、操作系统及架构、实际命令、退出码、预期结果和实际结果。涉及数据库时，请使用可分享的最小建表语句或合成快照，并附上 DM8 和 Java 版本。安全问题见[安全报告方式](SECURITY.md)。

## 本地开发

使用 Rust 1.89 或更新版本。仓库包含已构建的 JDBC JAR，修改 Rust 代码或运行离线测试可以直接使用 Cargo。

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo run --locked -- generate --table app.demo --rows 2
```

修改 `jdbc/src/` 或 Java 依赖时，使用 Python 3.8+ 和 JDK 8+ 在仓库根目录运行 `python jdbc/build.py`，把重新生成的 `jdbc/datagen-jdbc.jar` 与对应源码一并提交。更新打包依赖时，应同步检查固定版本、SHA-256 和[第三方声明](jdbc/THIRD-PARTY.txt)。

双库测试会创建临时模式、建表和写入数据。使用两个独立的专用 DM8 实例，分别设置 `DM_SOURCE_JDBC_URL`、`DM_SOURCE_JDBC_USER`、`DM_SOURCE_JDBC_PASSWORD` 和对应的 `DM_TARGET_JDBC_*`，再执行：

```sh
cargo test --locked --test from_sql_live -- --ignored
```

## 提交变更

从 `main` 创建分支，提交范围聚焦在要解决的问题。Pull Request 请描述使用者可观察到的行为、验证命令和实际测试过的平台。涉及 CLI 参数、快照格式或安装方式的改动，请同步更新[使用说明](README.md)和[更新日志](CHANGELOG.md)的 `Unreleased` 段。

## 维护者发布

1. 将本次发布的 `Unreleased` 条目移到形如 `## [0.1.0] - YYYY-MM-DD` 的段落，填入实际版本和日期，保留新的 `Unreleased` 段，并补上版本标签链接。
2. 对齐 `Cargo.toml` 和 `Cargo.lock` 的版本，运行上述测试及 `cargo publish --locked --dry-run`，确认 crate 能重新构建。
3. 推送与 Cargo 版本匹配的 `v<版本>` 标签。工作流构建二进制、JDBC JAR 和校验清单，发布 GitHub Release 与 crate。发布配置见[工作流](https://github.com/guangl/dm-database-datagen/blob/main/.github/workflows/ci.yml)。
