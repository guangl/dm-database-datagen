use std::{char, io::Read};

use anyhow::{Context, Result, ensure};

/// Read the Unicode formats emitted by SQL editors and PowerShell's Out-File.
pub fn read_sql(mut input: impl Read) -> Result<String> {
    let mut bytes = Vec::new();
    input.read_to_end(&mut bytes)?;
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
    let units = bytes[2..].chunks_exact(2);
    ensure!(units.remainder().is_empty(), "UTF-16 SQL 末尾缺少一个字节");
    char::decode_utf16(units.map(|pair| decode_unit([pair[0], pair[1]])))
        .collect::<Result<String, _>>()
        .context("UTF-16 SQL 含有无效的代理对")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_both_utf16_byte_orders_including_surrogate_pairs() {
        let sql = "SELECT '达梦🚀' FROM t\r\n";
        for (bom, encode) in [
            ([0xff, 0xfe], u16::to_le_bytes as fn(u16) -> [u8; 2]),
            ([0xfe, 0xff], u16::to_be_bytes),
        ] {
            let bytes: Vec<_> = bom
                .into_iter()
                .chain(sql.encode_utf16().flat_map(encode))
                .collect();
            assert_eq!(read_sql(bytes.as_slice()).unwrap(), sql);
        }
    }

    #[test]
    fn rejects_truncated_utf16_unpaired_surrogates_and_invalid_utf8() {
        for bytes in [&[0xff, 0xfe, 0][..], &[0xfe, 0xff, 0xd8, 0], &[0xff]] {
            assert!(read_sql(bytes).is_err());
        }
    }
}
