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
        let mut current = String::new();
        let mut closed = false;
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
                        '\\' => current.push('\\'),
                        '"' => current.push('"'),
                        'n' => current.push('\n'),
                        'r' => current.push('\r'),
                        't' => current.push('\t'),
                        other => current.push(other),
                    }
                },
                other => current.push(other),
            }
        }
        if !closed {
            return Err(ParseError("Unterminated quoted value".to_string()));
        }
        if !current.is_empty() {
            values.push(Cow::Owned(current));
        }
    }

    Ok(values)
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
}
