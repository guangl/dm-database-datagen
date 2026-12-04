use std::io::{self, Write};

/// Write the standalone executable's v1 metadata for a dameng-cli install probe.
pub fn write_info(mut output: impl Write) -> io::Result<()> {
    let metadata = toml::toml! {
        api_version = 1
        id = "@guangl/dm-database-datagen"
        command = "datagen"
        name = "达梦测试数据生成器"
        description = (env!("CARGO_PKG_DESCRIPTION"))
        version = (env!("CARGO_PKG_VERSION"))
        example = "--help"
    };
    write!(output, "{metadata}")
}
