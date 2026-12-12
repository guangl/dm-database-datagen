//! DM token rules and single-statement validation. Keep the original SQL text,
//! including optimizer hints, instead of printing a normalized AST.
use anyhow::{Context, Result, bail, ensure};
use sqlparser::{
    ast::{Query, Statement},
    dialect::Dialect,
    parser::Parser,
    tokenizer::{Token, TokenWithSpan, Tokenizer, Whitespace},
};

#[derive(Debug)]
pub(super) struct DmDialect;

impl Dialect for DmDialect {
    fn is_identifier_start(&self, ch: char) -> bool {
        ch.is_alphabetic() || ch == '_'
    }

    fn is_identifier_part(&self, ch: char) -> bool {
        self.is_identifier_start(ch) || ch.is_ascii_digit() || matches!(ch, '$' | '#')
    }

    fn is_delimited_identifier_start(&self, ch: char) -> bool {
        ch == '"'
    }

    fn supports_connect_by(&self) -> bool {
        true
    }
}

pub(super) fn parse(sql: &str) -> Result<(&str, Box<Query>)> {
    let sql = sql.trim_start_matches('\u{feff}').trim();
    ensure!(!sql.contains('\0'), "SQL 包含空字符");
    let tokens = Tokenizer::new(&DmDialect, sql).tokenize_with_location()?;
    let text = statement_text(sql, &tokens)?;
    let mut statements = Parser::new(&DmDialect)
        .with_tokens_with_locations(tokens)
        .parse_statements()
        .context("无法解析 SQL")?
        .into_iter();
    match (statements.next(), statements.next()) {
        (Some(Statement::Query(query)), None) => Ok((text, query)),
        _ => bail!("仅支持一条只读 SELECT 或 WITH … SELECT 查询"),
    }
}

fn statement_text<'a>(sql: &'a str, tokens: &[TokenWithSpan]) -> Result<&'a str> {
    let mut end = sql.len();
    for token in tokens {
        match &token.token {
            Token::Whitespace(Whitespace::MultiLineComment(s)) => {
                ensure!(
                    !s.contains("/*") && !s.starts_with('!'),
                    "不支持嵌套或可执行注释"
                );
            }
            Token::Whitespace(_) => (),
            _ if end != sql.len() => bail!("仅支持一条 SELECT 查询"),
            Token::SemiColon => {
                // Token spans count Unicode characters, whereas Rust slices count bytes.
                let start = token.span.start;
                let line_start = sql
                    .split_inclusive('\n')
                    .take(start.line as usize - 1)
                    .map(str::len)
                    .sum::<usize>();
                end = line_start
                    + sql[line_start..]
                        .char_indices()
                        .nth(start.column as usize - 1)
                        .context("无法定位 SQL 终结符")?
                        .0;
            }
            Token::DollarQuotedString(_) | Token::EscapedStringLiteral(_) => {
                bail!("不支持该方言的字符串语法，请使用单引号字符串");
            }
            _ => (),
        }
    }

    Ok(sql[..end].trim_end())
}
