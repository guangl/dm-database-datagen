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
        assert_eq!(decode_sql(bytes).unwrap(), sql);
    }
}

#[test]
fn rejects_truncated_utf16_unpaired_surrogates_and_invalid_utf8() {
    for bytes in [&[0xff, 0xfe, 0][..], &[0xfe, 0xff, 0xd8, 0], &[0xff]] {
        assert!(decode_sql(bytes.to_vec()).is_err());
    }
}

#[test]
fn utf8_is_preserved_for_the_sql_parser() {
    let sql = "\u{feff}SELECT '中文' FROM t";
    assert_eq!(decode_sql(sql.as_bytes().to_vec()).unwrap(), sql);
}
