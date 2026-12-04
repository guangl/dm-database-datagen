use std::char;

use anyhow::{Context, Result, ensure};

/// Decode the Unicode formats emitted by SQL editors and PowerShell's Out-File.
pub fn decode_sql(bytes: Vec<u8>) -> Result<String> {
    let decode_unit = match bytes.as_slice() {
        [0xff, 0xfe, ..] => u16::from_le_bytes,
        [0xfe, 0xff, ..] => u16::from_be_bytes,
        _ => {
            let text =
                String::from_utf8(bytes).context("SQL 需要 UTF-8 或带 BOM 的 UTF-16 编码")?;
            // The SQL parser also accepts the optional UTF-8 BOM on --sql arguments.
            return Ok(text);
        }
    };
    let (units, trailing) = bytes[2..].as_chunks::<2>();
    ensure!(trailing.is_empty(), "UTF-16 SQL 末尾缺少一个字节");
    char::decode_utf16(units.iter().copied().map(decode_unit))
        .collect::<Result<String, _>>()
        .context("UTF-16 SQL 含有无效的代理对")
}

#[cfg(test)]
mod tests;
