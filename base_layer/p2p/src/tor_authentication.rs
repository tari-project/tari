//  Copyright 2022. The Tari Project
//
//  Redistribution and use in source and binary forms, with or without modification, are permitted provided that the
//  following conditions are met:
//
//  1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following
//  disclaimer.
//
//  2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the
//  following disclaimer in the documentation and/or other materials provided with the distribution.
//
//  3. Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote
//  products derived from this software without specific prior written permission.
//
//  THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES,
//  INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
//  DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
//  SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
//  SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY,
//  WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE
//  USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

use std::{
    convert::TryFrom,
    fmt,
    fmt::Formatter,
    io::{Error, ErrorKind},
    path::PathBuf,
    str::FromStr,
};

use anyhow::anyhow;
use serde::{Deserialize, Serialize};
use tari_comms::tor;
use tari_utilities::{SafePassword, hex::from_hex};

use crate::socks_authentication::{reveal_password, serialize_safe_password};

const DEFAULT_TOR_COOKIE_PATH: &str = "/run/tor/control.authcookie";

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum TorCookie {
    Hex(String),
    FilePath(String),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub enum TorControlAuthentication {
    Auto,
    None,
    Password(#[serde(serialize_with = "serialize_safe_password")] SafePassword),
    /// Cookie authentication using either hex-encoded cookie bytes or a cookie file path
    Cookie(TorCookie),
}

impl TorControlAuthentication {
    pub fn hex(data: String) -> Self {
        Self::Cookie(TorCookie::Hex(data))
    }

    pub fn make_tor_auth(self) -> Result<tor::Authentication, Error> {
        match self {
            TorControlAuthentication::Auto => Ok(tor::Authentication::Auto),
            TorControlAuthentication::None => Ok(tor::Authentication::None),
            TorControlAuthentication::Password(passwd) => Ok(tor::Authentication::HashedPassword(
                reveal_password(&passwd).into_owned(),
            )),
            TorControlAuthentication::Cookie(cookie) => match cookie {
                TorCookie::Hex(hex) => from_hex(&hex)
                    .ok()
                    .and_then(|bytes| bytes.try_into().ok())
                    .map(tor::Authentication::CookieBytes)
                    .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "tor control cookie must be 32 bytes of hex")),
                // The file is read (and its length checked) by comms on every authentication.
                TorCookie::FilePath(path) => Ok(tor::Authentication::CookieFile(PathBuf::from(path))),
            },
        }
    }
}

impl PartialEq for TorControlAuthentication {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Auto, Self::Auto) | (Self::None, Self::None) => true,
            (Self::Password(a), Self::Password(b)) => a.reveal() == b.reveal(),
            (Self::Cookie(a), Self::Cookie(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for TorControlAuthentication {}

fn parse_key_value(s: &str, split_chr: char) -> (String, Option<&str>) {
    let mut parts = s.splitn(2, split_chr);
    (
        parts
            .next()
            .map(|s| s.trim())
            .expect("splitn always emits at least one part")
            .to_lowercase(),
        parts.next().map(|s| s.trim()),
    )
}

// Used by serde
impl TryFrom<String> for TorControlAuthentication {
    type Error = anyhow::Error;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.as_str().parse()
    }
}

impl FromStr for TorControlAuthentication {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (auth_type, maybe_value) = parse_key_value(s, '=');
        match auth_type.as_str() {
            "auto" => {
                if maybe_value.is_some() {
                    return Err(anyhow!(
                        "Invalid format for 'auto' tor authentication type. It should be in the format 'auto'."
                    ));
                }
                Ok(TorControlAuthentication::Auto)
            },
            "none" => {
                if maybe_value.is_some() {
                    return Err(anyhow!(
                        "Invalid format for 'none' tor authentication type. It should be in the format 'none'."
                    ));
                }
                Ok(TorControlAuthentication::None)
            },
            "password" => {
                let password = maybe_value.ok_or_else(|| {
                    anyhow!(
                        "Invalid format for 'password' tor authentication type. It should be in the format \
                         'password=xxxxxx'."
                    )
                })?;
                if password.contains(['\r', '\n']) {
                    return Err(anyhow!("tor control password must not contain CR or LF"));
                }
                Ok(TorControlAuthentication::Password(password.into()))
            },
            "cookie" => {
                if let Some(value) = maybe_value {
                    if let Some(mut path) = value.strip_prefix('@') {
                        if path.is_empty() {
                            path = DEFAULT_TOR_COOKIE_PATH;
                        }
                        Ok(TorControlAuthentication::Cookie(TorCookie::FilePath(path.to_string())))
                    } else if value.len() == 64 && value.chars().all(|c| c.is_ascii_hexdigit()) {
                        Ok(TorControlAuthentication::Cookie(TorCookie::Hex(value.to_string())))
                    } else {
                        Err(anyhow!(
                            "'cookie=<hex>' must be exactly 64 hex characters (32 bytes); use 'cookie=@<path>' to \
                             read the cookie file"
                        ))
                    }
                } else {
                    Err(anyhow!(
                        "Invalid format for 'cookie' tor authentication type. It should be in the format \
                         'cookie=xxxxxx'."
                    ))
                }
            },
            s => Err(anyhow!("Invalid tor auth type '{}'", s)),
        }
    }
}

impl fmt::Debug for TorControlAuthentication {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        #[allow(clippy::enum_glob_use)]
        use TorControlAuthentication::*;
        match self {
            Auto => write!(f, "Auto"),
            None => write!(f, "None"),
            Password(_) => write!(f, "Password(...)"),
            Cookie(_) => write!(f, "Cookie(...)"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SocksAuthentication;

    const COOKIE_HEX: &str = "8b6f8b6f8b6f8b6f8b6f8b6f8b6f8b6f8b6f8b6f8b6f8b6f8b6f8b6f8b6f8b6f";

    #[test]
    fn tor_parser_valid_case() {
        let auth = TorControlAuthentication::from_str("auto").unwrap();
        assert_eq!(auth, TorControlAuthentication::Auto);

        let auth = TorControlAuthentication::from_str("none").unwrap();
        assert_eq!(auth, TorControlAuthentication::None);

        let auth = TorControlAuthentication::from_str("password=").unwrap();
        assert_eq!(auth, TorControlAuthentication::Password("".into()));

        let auth = TorControlAuthentication::from_str("password     =     123         ").unwrap();
        assert_eq!(auth, TorControlAuthentication::Password("123".into()));

        let auth = TorControlAuthentication::from_str("password=123").unwrap();
        assert_eq!(auth, TorControlAuthentication::Password("123".into()));

        let auth = TorControlAuthentication::from_str(&format!("cookie={COOKIE_HEX}")).unwrap();
        assert_eq!(auth, TorControlAuthentication::hex(COOKIE_HEX.into()));

        let auth = TorControlAuthentication::from_str("cookie=@").unwrap();
        assert_eq!(
            auth,
            TorControlAuthentication::Cookie(TorCookie::FilePath(DEFAULT_TOR_COOKIE_PATH.into()))
        );

        let auth = TorControlAuthentication::from_str("cookie=@/path/to/file").unwrap();
        assert_eq!(
            auth,
            TorControlAuthentication::Cookie(TorCookie::FilePath("/path/to/file".into()))
        );
    }

    #[test]
    fn tor_parser_invalid_case() {
        TorControlAuthentication::from_str("").unwrap_err();
        TorControlAuthentication::from_str("not_valid").unwrap_err();
        TorControlAuthentication::from_str("cookie abcd").unwrap_err();
        TorControlAuthentication::from_str("auto=extra").unwrap_err();
        TorControlAuthentication::from_str("none=extra").unwrap_err();
        TorControlAuthentication::from_str("password").unwrap_err();
        TorControlAuthentication::from_str("cookie").unwrap_err();
    }

    #[test]
    fn cookie_hex_must_be_64_hex_chars() {
        TorControlAuthentication::from_str("cookie=8b6f").unwrap_err();
        TorControlAuthentication::from_str("cookie=").unwrap_err();
        TorControlAuthentication::from_str(&format!("cookie={COOKIE_HEX}00")).unwrap_err();
        TorControlAuthentication::from_str(&format!("cookie={}zz", &COOKIE_HEX[..62])).unwrap_err();

        let upper = COOKIE_HEX.to_uppercase();
        let auth = TorControlAuthentication::from_str(&format!("cookie={upper}")).unwrap();
        assert_eq!(auth, TorControlAuthentication::hex(upper));
        assert_eq!(
            auth.make_tor_auth().unwrap(),
            tor::Authentication::CookieBytes([0x8b, 0x6f].repeat(16).try_into().unwrap())
        );
    }

    #[test]
    fn cookie_file_path_is_passed_not_read() {
        let auth = TorControlAuthentication::from_str("cookie=@/nonexistent/path").unwrap();
        assert_eq!(
            auth.make_tor_auth().unwrap(),
            tor::Authentication::CookieFile(PathBuf::from("/nonexistent/path"))
        );
    }

    #[test]
    fn password_rejects_cr_lf() {
        TorControlAuthentication::from_str("password=abc\rdef").unwrap_err();
        TorControlAuthentication::from_str("password=abc\ndef").unwrap_err();
    }

    #[test]
    fn password_debug_output_is_redacted() {
        let tor_auth = TorControlAuthentication::from_str("password=hunter2").unwrap();
        assert_eq!(format!("{tor_auth:?}"), "Password(...)");
        assert_eq!(
            tor_auth.make_tor_auth().unwrap(),
            tor::Authentication::HashedPassword("hunter2".to_string())
        );

        let socks_auth = SocksAuthentication::from_str("username_password=alice:hunter2").unwrap();
        assert!(!format!("{socks_auth:?}").contains("hunter2"));
    }
}
