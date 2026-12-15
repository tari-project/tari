// Copyright 2020, The Tari Project
//
// Redistribution and use in source and binary forms, with or without modification, are permitted provided that the
// following conditions are met:
//
// 1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following
// disclaimer.
//
// 2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the
// following disclaimer in the documentation and/or other materials provided with the distribution.
//
// 3. Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote
// products derived from this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES,
// INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
// DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
// SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY,
// WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE
// USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

use std::{borrow::Cow, collections::HashMap, fmt, num::ParseIntError};

use nom::{
    character::complete::{anychar, digit1},
    combinator::map_res,
    error::ErrorKind,
};

use super::response::ResponseLine;

type NomErr<'a> = nom::Err<(&'a str, ErrorKind)>;

#[derive(Debug, Clone)]
pub struct ParseError(pub String);

impl From<NomErr<'_>> for ParseError {
    fn from(err: NomErr<'_>) -> Self {
        ParseError(err.to_string())
    }
}

impl From<ParseIntError> for ParseError {
    fn from(err: ParseIntError) -> Self {
        ParseError(err.to_string())
    }
}

impl std::error::Error for ParseError {}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> Result<(), fmt::Error> {
        write!(f, "ParseError({})", self.0)
    }
}

pub fn response_line(line: &str) -> Result<ResponseLine, ParseError> {
    let mut parser = map_res(digit1, |code: &str| code.parse::<u16>());
    let (rest, code) = parser(line)?;
    let (rest, ch) = anychar(rest)?;
    if ![' ', '-', '+'].contains(&ch) {
        return Err(ParseError(format!(
            "Unexpected response character '{ch}'. Expected ' ', '-' or '+'."
        )));
    }

    Ok(ResponseLine {
        has_more: ['-', '+'].contains(&ch),
        is_multiline: ch == '+',
        code,
        value: rest.to_owned(),
    })
}

pub fn multi_key_value(line: &str) -> Result<HashMap<Cow<'_, str>, Vec<Cow<'_, str>>>, ParseError> {
    let parts = split_unquoted_spaces(line)?;
    let mut kv = HashMap::new();
    for part in parts {
        let (identifier, value) = key_value(part)?;
        kv.insert(identifier, value);
    }

    Ok(kv)
}

pub fn key_value(line: &str) -> Result<(Cow<'_, str>, Vec<Cow<'_, str>>), ParseError> {
    let (identifier, rest) = line
        .split_once('=')
        .ok_or_else(|| ParseError("Missing '=' in key-value line".to_string()))?;
    let identifier = identifier.trim();
    if identifier.is_empty() {
        return Err(ParseError("Empty key identifier".to_string()));
    }

    if rest.contains('\n') {
        let mut parts = Vec::new();
        for item in rest.lines().filter(|s| !s.is_empty()) {
            if item.trim_start().starts_with('"') {
                parts.extend(parse_quoted_values(item)?);
            } else {
                parts.push(Cow::Borrowed(item));
            }
        }
        return Ok((identifier.into(), parts));
    }

    let parts = if rest.trim_start().starts_with('"') {
        parse_quoted_values(rest)?
    } else if rest.is_empty() {
        Vec::new()
    } else {
        vec![Cow::Borrowed(rest)]
    };

    Ok((identifier.into(), parts))
}

fn split_unquoted_spaces(line: &str) -> Result<Vec<&str>, ParseError> {
    let mut parts = Vec::new();
    let mut token_start: Option<usize> = None;
    let mut in_quotes = false;
    let mut escaped = false;

    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_quotes {
            match ch {
                '\\' => escaped = true,
                '"' => in_quotes = false,
                _ => {},
            }
            continue;
        }
        if ch == ' ' {
            if let Some(start) = token_start.take() &&
                let Some(part) = line.get(start..idx)
            {
                parts.push(part);
            }
        } else {
            if token_start.is_none() {
                token_start = Some(idx);
            }
            if ch == '"' {
                in_quotes = true;
            }
        }
    }

    if in_quotes || escaped {
        return Err(ParseError("Unterminated quoted string in key-value line".to_string()));
    }

    if let Some(start) = token_start &&
        let Some(part) = line.get(start..)
    {
        parts.push(part);
    }

    Ok(parts)
}

fn parse_quoted_values(input: &str) -> Result<Vec<Cow<'_, str>>, ParseError> {
    let mut values = Vec::new();
    let mut chars = input.chars().peekable();

    while let Some(&ch) = chars.peek() {
        if ch.is_whitespace() {
            chars.next();
            continue;
        }
        if ch != '"' {
            return Err(ParseError(format!("Expected '\"' in quoted value, got '{ch}'")));
        }
        chars.next();
        let current = decode_quoted_string(&mut chars)?;
        if !current.is_empty() {
            values.push(Cow::Owned(current));
        }
    }

    Ok(values)
}

fn decode_quoted_string(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Result<String, ParseError> {
    let mut current_bytes = Vec::new();
    let mut closed = false;
    let mut utf8_buf = [0u8; 4];

    while let Some(inner) = chars.next() {
        match inner {
            '"' => {
                closed = true;
                break;
            },
            '\\' => {
                let esc = chars
                    .next()
                    .ok_or_else(|| ParseError("Trailing escape in quoted value".to_string()))?;
                match esc {
                    '\\' => current_bytes.push(b'\\'),
                    '"' => current_bytes.push(b'"'),
                    'n' => current_bytes.push(b'\n'),
                    'r' => current_bytes.push(b'\r'),
                    't' => current_bytes.push(b'\t'),
                    '0'..='7' => {
                        let mut val = esc.to_digit(8).expect("checked octal digit");
                        for _ in 0..2 {
                            let Some(&next_ch) = chars.peek() else {
                                break;
                            };
                            let Some(digit) = next_ch.to_digit(8) else {
                                break;
                            };
                            chars.next();
                            val = val.saturating_mul(8).saturating_add(digit);
                        }
                        let byte = u8::try_from(val)
                            .map_err(|_| ParseError(format!("Octal escape out of u8 range: \\{val:o}")))?;
                        current_bytes.push(byte);
                    },
                    other => current_bytes.extend_from_slice(other.encode_utf8(&mut utf8_buf).as_bytes()),
                }
            },
            other => current_bytes.extend_from_slice(other.encode_utf8(&mut utf8_buf).as_bytes()),
        }
    }

    if !closed {
        return Err(ParseError("Unterminated quoted value".to_string()));
    }

    String::from_utf8(current_bytes).map_err(|err| ParseError(format!("Invalid UTF-8 in quoted value: {err}")))
}

#[cfg(test)]
mod test {
    #[test]
    fn key_value() {
        let (key, values) = super::key_value("greeting=\"hello\" \"world 🌎\"").unwrap();
        assert_eq!(key, "greeting");
        assert_eq!(values, &["hello", "world 🌎"]);
    }

    #[test]
    fn multi_key_value_handles_spaces_and_escapes_in_quoted_values() {
        let line = r#"METHODS=COOKIE,SAFECOOKIE COOKIEFILE="/Users/alice/Library/Application Support/tor/control_auth_cookie""#;
        let kv = super::multi_key_value(line).unwrap();
        assert_eq!(
            kv.get("METHODS").and_then(|v| v.first()).map(AsRef::as_ref),
            Some("COOKIE,SAFECOOKIE")
        );
        assert_eq!(
            kv.get("COOKIEFILE").and_then(|v| v.first()).map(AsRef::as_ref),
            Some("/Users/alice/Library/Application Support/tor/control_auth_cookie")
        );

        let win_line =
            r#"METHODS=COOKIE COOKIEFILE="C:\\Users\\Alice \"A\" Smith\\AppData\\Roaming\\tor\\control_auth_cookie""#;
        let win_kv = super::multi_key_value(win_line).unwrap();
        assert_eq!(
            win_kv.get("COOKIEFILE").and_then(|v| v.first()).map(AsRef::as_ref),
            Some(r#"C:\Users\Alice "A" Smith\AppData\Roaming\tor\control_auth_cookie"#)
        );
    }

    #[test]
    fn multi_key_value_decodes_octal_and_utf8_byte_escapes_in_cookiefile() {
        // Tor CString octal escapes: \040 -> ' ', \303\251 -> 'é', \360\237\224\221 -> '🔑'
        let line = r#"METHODS=COOKIE,SAFECOOKIE COOKIEFILE="/var/lib/tor\040data/caf\303\251-\360\237\224\221/control_auth_cookie""#;
        let kv = super::multi_key_value(line).unwrap();
        assert_eq!(
            kv.get("COOKIEFILE").and_then(|v| v.first()).map(AsRef::as_ref),
            Some("/var/lib/tor data/café-🔑/control_auth_cookie")
        );

        // Short octal escape followed by a non-octal digit ('8') stops at 1-2 octal digits
        let short_octal = r#"COOKIEFILE="/tmp/\408/cookie""#;
        let (_, vals) = super::key_value(short_octal).unwrap();
        assert_eq!(vals, &["/tmp/ 8/cookie"]);

        // Out-of-range octal (> \377) and invalid UTF-8 byte sequences must fail with ParseError
        assert!(super::key_value(r#"COOKIEFILE="/tmp/\400/cookie""#).is_err());
        assert!(super::key_value(r#"COOKIEFILE="/tmp/\377/cookie""#).is_err());
    }
}
