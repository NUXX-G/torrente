//! Bencode decoding and encoding with strict limits for untrusted input.

use std::collections::BTreeMap;
use std::fmt;

/// Decoding limits. Everything read from the network or from a user-supplied file is
/// parsed with limits so malicious input cannot exhaust memory or the stack.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_depth: usize,
    pub max_items: usize,
    pub max_string: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_depth: 32,
            max_items: 1_000_000,
            max_string: 64 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("unexpected end of input")]
    Eof,
    #[error("invalid bencode at byte {0}")]
    Invalid(usize),
    #[error("nesting deeper than {0}")]
    TooDeep(usize),
    #[error("too many items")]
    TooManyItems,
    #[error("string longer than the limit")]
    StringTooLong,
    #[error("trailing data after the value")]
    Trailing,
}

/// A bencoded value.
#[derive(Clone, PartialEq, Eq)]
pub enum Value {
    Int(i64),
    Bytes(Vec<u8>),
    List(Vec<Value>),
    Dict(BTreeMap<Vec<u8>, Value>),
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Int(i) => write!(f, "{i}"),
            Value::Bytes(b) => match std::str::from_utf8(b) {
                Ok(s) if s.len() <= 64 => write!(f, "{s:?}"),
                _ => write!(f, "<{} bytes>", b.len()),
            },
            Value::List(l) => f.debug_list().entries(l).finish(),
            Value::Dict(d) => f
                .debug_map()
                .entries(d.iter().map(|(k, v)| (String::from_utf8_lossy(k), v)))
                .finish(),
        }
    }
}

impl Value {
    pub fn as_int(&self) -> Option<i64> {
        match self {
            Value::Int(i) => Some(*i),
            _ => None,
        }
    }
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Value::Bytes(b) => Some(b),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        self.as_bytes().and_then(|b| std::str::from_utf8(b).ok())
    }
    pub fn as_list(&self) -> Option<&[Value]> {
        match self {
            Value::List(l) => Some(l),
            _ => None,
        }
    }
    pub fn as_dict(&self) -> Option<&BTreeMap<Vec<u8>, Value>> {
        match self {
            Value::Dict(d) => Some(d),
            _ => None,
        }
    }
    /// Dictionary lookup by string key.
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.as_dict()?.get(key.as_bytes())
    }

    pub fn bytes(b: impl Into<Vec<u8>>) -> Value {
        Value::Bytes(b.into())
    }

    /// Builds a dictionary from `(key, value)` pairs.
    pub fn dict<I, K>(items: I) -> Value
    where
        I: IntoIterator<Item = (K, Value)>,
        K: Into<Vec<u8>>,
    {
        Value::Dict(items.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }

    /// Encodes the value (dictionary keys are sorted, as bencode requires).
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.encode_into(&mut out);
        out
    }

    pub fn encode_into(&self, out: &mut Vec<u8>) {
        match self {
            Value::Int(i) => {
                out.push(b'i');
                out.extend_from_slice(i.to_string().as_bytes());
                out.push(b'e');
            }
            Value::Bytes(b) => {
                out.extend_from_slice(b.len().to_string().as_bytes());
                out.push(b':');
                out.extend_from_slice(b);
            }
            Value::List(l) => {
                out.push(b'l');
                for v in l {
                    v.encode_into(out);
                }
                out.push(b'e');
            }
            Value::Dict(d) => {
                out.push(b'd');
                for (k, v) in d {
                    out.extend_from_slice(k.len().to_string().as_bytes());
                    out.push(b':');
                    out.extend_from_slice(k);
                    v.encode_into(out);
                }
                out.push(b'e');
            }
        }
    }
}

struct Decoder<'a> {
    data: &'a [u8],
    pos: usize,
    limits: Limits,
    items: usize,
    /// Byte span of the top-level "info" dictionary, if found.
    info_span: Option<(usize, usize)>,
}

impl<'a> Decoder<'a> {
    fn peek(&self) -> Result<u8, DecodeError> {
        self.data.get(self.pos).copied().ok_or(DecodeError::Eof)
    }

    fn count(&mut self) -> Result<(), DecodeError> {
        self.items += 1;
        if self.items > self.limits.max_items {
            Err(DecodeError::TooManyItems)
        } else {
            Ok(())
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, DecodeError> {
        if depth > self.limits.max_depth {
            return Err(DecodeError::TooDeep(self.limits.max_depth));
        }
        self.count()?;
        match self.peek()? {
            b'i' => self.int(),
            b'0'..=b'9' => self.string().map(Value::Bytes),
            b'l' => {
                self.pos += 1;
                let mut l = Vec::new();
                while self.peek()? != b'e' {
                    l.push(self.value(depth + 1)?);
                }
                self.pos += 1;
                Ok(Value::List(l))
            }
            b'd' => {
                self.pos += 1;
                let mut d = BTreeMap::new();
                let mut last: Option<Vec<u8>> = None;
                while self.peek()? != b'e' {
                    let key = self.string()?;
                    // Keys must be sorted and unique; tolerate unsorted input but reject
                    // duplicates (they make the info-hash ambiguous).
                    if d.contains_key(&key) {
                        return Err(DecodeError::Invalid(self.pos));
                    }
                    let start = self.pos;
                    let v = self.value(depth + 1)?;
                    if depth == 0 && key == b"info" {
                        self.info_span = Some((start, self.pos));
                    }
                    last = Some(key.clone());
                    d.insert(key, v);
                }
                let _ = last;
                self.pos += 1;
                Ok(Value::Dict(d))
            }
            _ => Err(DecodeError::Invalid(self.pos)),
        }
    }

    fn int(&mut self) -> Result<Value, DecodeError> {
        let start = self.pos;
        self.pos += 1; // 'i'
        let end = self.data[self.pos..]
            .iter()
            .take(21)
            .position(|&b| b == b'e')
            .ok_or(if self.data.len() - self.pos < 21 {
                DecodeError::Eof
            } else {
                DecodeError::Invalid(start)
            })?;
        let digits = &self.data[self.pos..self.pos + end];
        let valid = match digits {
            [] => false,
            [b'-', b'0', ..] => false,
            [b'0', _, ..] => false,
            [b'-'] => false,
            [b'-', rest @ ..] => rest.iter().all(u8::is_ascii_digit),
            d => d.iter().all(u8::is_ascii_digit),
        };
        if !valid {
            return Err(DecodeError::Invalid(start));
        }
        let s = std::str::from_utf8(digits).map_err(|_| DecodeError::Invalid(start))?;
        let n: i64 = s.parse().map_err(|_| DecodeError::Invalid(start))?;
        self.pos += end + 1;
        Ok(Value::Int(n))
    }

    fn string(&mut self) -> Result<Vec<u8>, DecodeError> {
        let start = self.pos;
        let colon = self.data[self.pos..]
            .iter()
            .take(12)
            .position(|&b| b == b':')
            .ok_or(if self.data.len() - self.pos < 12 {
                DecodeError::Eof
            } else {
                DecodeError::Invalid(start)
            })?;
        let digits = &self.data[self.pos..self.pos + colon];
        if digits.is_empty()
            || !digits.iter().all(u8::is_ascii_digit)
            || (digits.len() > 1 && digits[0] == b'0')
        {
            return Err(DecodeError::Invalid(start));
        }
        let len: usize = std::str::from_utf8(digits)
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or(DecodeError::Invalid(start))?;
        if len > self.limits.max_string {
            return Err(DecodeError::StringTooLong);
        }
        self.pos += colon + 1;
        let end = self.pos.checked_add(len).ok_or(DecodeError::Eof)?;
        if end > self.data.len() {
            return Err(DecodeError::Eof);
        }
        let s = self.data[self.pos..end].to_vec();
        self.pos = end;
        Ok(s)
    }
}

/// Decodes exactly one value; trailing bytes are an error.
pub fn decode(data: &[u8]) -> Result<Value, DecodeError> {
    decode_with(data, Limits::default())
}

pub fn decode_with(data: &[u8], limits: Limits) -> Result<Value, DecodeError> {
    let (v, used) = decode_prefix(data, limits)?;
    if used != data.len() {
        return Err(DecodeError::Trailing);
    }
    Ok(v)
}

/// Decodes one value from the start of `data`, returning it and the bytes consumed.
/// Used for ut_metadata messages, where raw piece data follows the dictionary.
pub fn decode_prefix(data: &[u8], limits: Limits) -> Result<(Value, usize), DecodeError> {
    let mut d = Decoder {
        data,
        pos: 0,
        limits,
        items: 0,
        info_span: None,
    };
    let v = d.value(0)?;
    Ok((v, d.pos))
}

/// Decodes a top-level dictionary and returns the raw bytes of its `info` value
/// (needed to compute the info-hash over the exact original encoding).
pub fn decode_with_info(
    data: &[u8],
    limits: Limits,
) -> Result<(Value, Option<&[u8]>), DecodeError> {
    let mut d = Decoder {
        data,
        pos: 0,
        limits,
        items: 0,
        info_span: None,
    };
    let v = d.value(0)?;
    if d.pos != data.len() {
        return Err(DecodeError::Trailing);
    }
    Ok((v, d.info_span.map(|(s, e)| &data[s..e])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn decodes_basic_values() {
        assert_eq!(decode(b"i42e").unwrap(), Value::Int(42));
        assert_eq!(decode(b"i-7e").unwrap(), Value::Int(-7));
        assert_eq!(decode(b"4:spam").unwrap(), Value::bytes("spam"));
        assert_eq!(decode(b"0:").unwrap(), Value::bytes(""));
        let l = decode(b"l4:spami3ee").unwrap();
        assert_eq!(l.as_list().unwrap().len(), 2);
        let d = decode(b"d3:cow3:moo4:spaml1:a1:bee").unwrap();
        assert_eq!(d.get("cow").unwrap().as_str(), Some("moo"));
    }

    #[test]
    fn rejects_invalid() {
        for bad in [
            &b"i-0e"[..],
            b"i03e",
            b"ie",
            b"i-e",
            b"05:hello",
            b"5:abc",
            b"l",
            b"d3:keye",
            b"x",
            b"i1ei2e",
            b"d1:ai1e1:ai2ee",
            b"i99999999999999999999999e",
        ] {
            assert!(
                decode(bad).is_err(),
                "{:?} should fail",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn depth_limit() {
        let deep: Vec<u8> = std::iter::repeat_n(b'l', 100)
            .chain(std::iter::repeat_n(b'e', 100))
            .collect();
        assert!(matches!(decode(&deep), Err(DecodeError::TooDeep(_))));
    }

    #[test]
    fn string_limit() {
        let limits = Limits {
            max_string: 3,
            ..Limits::default()
        };
        assert_eq!(
            decode_with(b"4:abcd", limits),
            Err(DecodeError::StringTooLong)
        );
        // Huge declared length must not allocate.
        assert!(decode(b"99999999999:x").is_err());
    }

    #[test]
    fn info_span_is_exact() {
        let data = b"d8:announce3:url4:infod4:name1:x6:lengthi1eee";
        let (_, info) = decode_with_info(data, Limits::default()).unwrap();
        assert_eq!(info.unwrap(), b"d4:name1:x6:lengthi1ee");
    }

    #[test]
    fn prefix_decoding() {
        let (v, used) = decode_prefix(b"d1:ai1eeRAWDATA", Limits::default()).unwrap();
        assert_eq!(v.get("a").unwrap().as_int(), Some(1));
        assert_eq!(used, 8);
    }

    fn arb_value() -> impl Strategy<Value = Value> {
        let leaf = prop_oneof![
            any::<i64>().prop_map(Value::Int),
            proptest::collection::vec(any::<u8>(), 0..20).prop_map(Value::Bytes),
        ];
        leaf.prop_recursive(4, 32, 6, |inner| {
            prop_oneof![
                proptest::collection::vec(inner.clone(), 0..6).prop_map(Value::List),
                proptest::collection::btree_map(
                    proptest::collection::vec(any::<u8>(), 0..8),
                    inner,
                    0..6
                )
                .prop_map(Value::Dict),
            ]
        })
    }

    proptest! {
        #[test]
        fn roundtrip(v in arb_value()) {
            let enc = v.encode();
            prop_assert_eq!(decode(&enc).unwrap(), v);
        }

        #[test]
        fn never_panics(data in proptest::collection::vec(any::<u8>(), 0..256)) {
            let _ = decode(&data);
        }
    }
}
