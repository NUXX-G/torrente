//! SAM text protocol: reply parsing, value quoting and bounded line reading.

use std::collections::HashMap;

use tokio::io::{AsyncBufRead, AsyncBufReadExt};

use crate::error::{Error, Result};

/// Maximum accepted length of one SAM line (private keys with offline signatures
/// are the longest legitimate lines, well under 4 KiB).
pub(crate) const MAX_LINE: usize = 16 * 1024;

/// A parsed SAM reply line such as `SESSION STATUS RESULT=OK DESTINATION=...`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub topic: String,
    pub kind: String,
    pub args: HashMap<String, String>,
}

impl Reply {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.args.get(key).map(String::as_str)
    }

    /// Checks `TOPIC KIND` and `RESULT=OK`, mapping anything else to an error.
    pub fn expect_ok(self, topic: &str, kind: &str) -> Result<Reply> {
        if self.topic != topic || self.kind != kind {
            return Err(Error::Protocol(format!(
                "expected {topic} {kind}, got {} {}",
                self.topic, self.kind
            )));
        }
        match self.get("RESULT") {
            Some("OK") => Ok(self),
            Some(r) => Err(Error::Sam {
                result: r.to_owned(),
                message: self.get("MESSAGE").unwrap_or_default().to_owned(),
            }),
            None => Err(Error::Protocol(format!("{topic} {kind} without RESULT"))),
        }
    }
}

/// Parses one SAM reply line. Quoted values (`KEY="a b"`) and `\"`/`\\` escapes are supported.
pub fn parse_reply(line: &str) -> Result<Reply> {
    let line = line.trim_end_matches(['\r', '\n']);
    let mut tokens = tokenize(line)?.into_iter();
    let topic = tokens
        .next()
        .ok_or_else(|| Error::Protocol("empty SAM line".into()))?;
    let kind = tokens.next().unwrap_or_default();
    let mut args = HashMap::new();
    for t in tokens {
        match t.split_once('=') {
            Some((k, v)) => args.insert(k.to_owned(), v.to_owned()),
            None => args.insert(t, String::new()),
        };
    }
    Ok(Reply { topic, kind, args })
}

fn tokenize(line: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars();
    let mut has_token = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
                has_token = true;
            }
            '\\' if in_quotes => match chars.next() {
                Some(n) => cur.push(n),
                None => return Err(Error::Protocol("dangling escape".into())),
            },
            ' ' | '\t' if !in_quotes => {
                if has_token {
                    out.push(std::mem::take(&mut cur));
                    has_token = false;
                }
            }
            c => {
                cur.push(c);
                has_token = true;
            }
        }
    }
    if in_quotes {
        return Err(Error::Protocol("unterminated quote".into()));
    }
    if has_token {
        out.push(cur);
    }
    Ok(out)
}

/// Quotes a value for a SAM command if it contains spaces, quotes or backslashes.
pub fn quote_value(v: &str) -> String {
    if v.is_empty() || v.contains([' ', '"', '\\', '\t']) {
        let mut s = String::with_capacity(v.len() + 2);
        s.push('"');
        for c in v.chars() {
            if c == '"' || c == '\\' {
                s.push('\\');
            }
            s.push(c);
        }
        s.push('"');
        s
    } else {
        v.to_owned()
    }
}

/// Rejects characters that could inject extra SAM commands or options.
pub(crate) fn check_token(v: &str) -> Result<()> {
    if v.is_empty() || v.contains(['\n', '\r', ' ', '\t', '\0', '"', '=']) {
        return Err(Error::Protocol("invalid SAM token".into()));
    }
    Ok(())
}

/// Validates a destination or host argument: base64 (with `=` padding), `.b32.i2p` or
/// `.i2p` names. The value itself is never echoed in errors (it identifies peers).
pub(crate) fn check_dest(v: &str) -> Result<()> {
    let ok = !v.is_empty()
        && v.len() <= 4096
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'~' | b'=' | b'.' | b'_'));
    if ok {
        Ok(())
    } else {
        Err(Error::Protocol("invalid destination".into()))
    }
}

/// Reads one `\n`-terminated line, refusing lines longer than [`MAX_LINE`].
/// Returns `Ok(None)` at EOF.
pub(crate) async fn read_line<R: AsyncBufRead + Unpin>(r: &mut R) -> Result<Option<String>> {
    let mut buf = Vec::with_capacity(128);
    loop {
        let available = r.fill_buf().await?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            buf.extend_from_slice(&available[..pos]);
            r.consume(pos + 1);
            break;
        }
        let n = available.len();
        buf.extend_from_slice(available);
        r.consume(n);
        if buf.len() > MAX_LINE {
            return Err(Error::Protocol("SAM line too long".into()));
        }
    }
    if buf.len() > MAX_LINE {
        return Err(Error::Protocol("SAM line too long".into()));
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    String::from_utf8(buf)
        .map(Some)
        .map_err(|_| Error::Protocol("SAM line is not UTF-8".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_simple_reply() {
        let r = parse_reply("HELLO REPLY RESULT=OK VERSION=3.3\n").unwrap();
        assert_eq!(r.topic, "HELLO");
        assert_eq!(r.kind, "REPLY");
        assert_eq!(r.get("RESULT"), Some("OK"));
        assert_eq!(r.get("VERSION"), Some("3.3"));
    }

    #[test]
    fn parses_quoted_message() {
        let r = parse_reply(r#"SESSION STATUS  RESULT=I2P_ERROR MESSAGE="bad \"thing\" here""#)
            .unwrap();
        assert_eq!(r.get("MESSAGE"), Some(r#"bad "thing" here"#));
        let err = r.expect_ok("SESSION", "STATUS").unwrap_err();
        assert_eq!(err.result_code(), Some("I2P_ERROR"));
    }

    #[test]
    fn rejects_unterminated_quote() {
        assert!(parse_reply(r#"A B MESSAGE="oops"#).is_err());
    }

    #[test]
    fn quoting_roundtrip() {
        let q = quote_value(r#"a "b" \c"#);
        let r = parse_reply(&format!("X Y K={q}")).unwrap();
        assert_eq!(r.get("K"), Some(r#"a "b" \c"#));
        assert_eq!(quote_value("plain"), "plain");
    }

    #[test]
    fn token_check_blocks_injection() {
        assert!(check_token("abc").is_ok());
        assert!(check_token("abc\nSESSION CREATE").is_err());
        assert!(check_token("a b").is_err());
        assert!(check_token("").is_err());
        assert!(check_dest("abc~-==").is_ok());
        assert!(check_dest("host.b32.i2p").is_ok());
        assert!(check_dest("a b").is_err());
        assert!(check_dest("x\nQUIT").is_err());
    }

    #[tokio::test]
    async fn bounded_line_reader() {
        let data = b"first\r\nsecond\nlast".to_vec();
        let mut r = tokio::io::BufReader::new(&data[..]);
        assert_eq!(read_line(&mut r).await.unwrap().as_deref(), Some("first"));
        assert_eq!(read_line(&mut r).await.unwrap().as_deref(), Some("second"));
        assert_eq!(read_line(&mut r).await.unwrap().as_deref(), Some("last"));
        assert_eq!(read_line(&mut r).await.unwrap(), None);

        let huge = vec![b'a'; MAX_LINE + 10];
        let mut r = tokio::io::BufReader::new(&huge[..]);
        assert!(read_line(&mut r).await.is_err());
    }
}
