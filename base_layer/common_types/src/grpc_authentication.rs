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

use std::{collections::HashSet, fmt};

use serde::{
    Deserialize,
    Deserializer,
    Serialize,
    de::{self, MapAccess, SeqAccess, Visitor},
};
use tari_utilities::SafePassword;

/// Maximum length in bytes of a gRPC HTTP Basic authentication username.
pub const MAX_GRPC_USERNAME_LEN: usize = 256;

/// gRPC authentication settings.
///
/// Serializing `Basic` writes the password as a `<redacted>` placeholder, so serialized output is not re-loadable.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(untagged)]
pub enum GrpcAuthentication {
    #[default]
    None,
    Basic {
        username: String,
        #[serde(
            serialize_with = "serialize_redacted_password",
            deserialize_with = "deserialize_safe_password"
        )]
        password: SafePassword,
    },
}

impl GrpcAuthentication {
    pub fn username_password(&self) -> Option<(&str, &SafePassword)> {
        match self {
            GrpcAuthentication::Basic { username, password } => Some((username, password)),
            GrpcAuthentication::None => None,
        }
    }

    pub fn to_credentials(&self) -> Vec<GrpcCredential> {
        match self {
            GrpcAuthentication::None => Vec::new(),
            GrpcAuthentication::Basic { username, password } => vec![GrpcCredential {
                username: username.clone(),
                password: password.clone(),
            }],
        }
    }
}

/// A single gRPC Basic authentication credential (`username` and `password`).
///
/// Serializing `GrpcCredential` writes the password as a `<redacted>` placeholder, so serialized output is not
/// re-loadable.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrpcCredential {
    pub username: String,
    #[serde(
        serialize_with = "serialize_redacted_password",
        deserialize_with = "deserialize_safe_password"
    )]
    pub password: SafePassword,
}

impl GrpcCredential {
    pub fn new<U: Into<String>, P: Into<SafePassword>>(username: U, password: P) -> Self {
        Self {
            username: username.into(),
            password: password.into(),
        }
    }
}

const REDACTED_PASSWORD_PLACEHOLDER: &str = "<redacted>";

fn serialize_redacted_password<S>(_password: &SafePassword, serializer: S) -> Result<S::Ok, S::Error>
where S: serde::Serializer {
    serializer.serialize_str(REDACTED_PASSWORD_PLACEHOLDER)
}

fn deserialize_safe_password<'de, D>(deserializer: D) -> Result<SafePassword, D::Error>
where D: serde::Deserializer<'de> {
    let password: String = Deserialize::deserialize(deserializer)?;
    if password == REDACTED_PASSWORD_PLACEHOLDER {
        return Err(serde::de::Error::custom(
            "password cannot be the '<redacted>' placeholder",
        ));
    }
    Ok(SafePassword::from(password))
}

/// Validates a list of `grpc_credentials` entries at configuration load time.
///
/// Rejects entries with an empty username, a username exceeding [`MAX_GRPC_USERNAME_LEN`] bytes, an empty password, a
/// `:` in the username (which is invalid in HTTP Basic authentication), or a duplicate username. Error messages
/// identify only the offending entry index so accidentally pasted secrets are never echoed to logs or stderr.
pub fn validate_grpc_credentials(creds: &[GrpcCredential]) -> Result<(), String> {
    let mut seen_usernames = HashSet::with_capacity(creds.len());
    for (idx, cred) in creds.iter().enumerate() {
        if cred.username.is_empty() {
            return Err(format!("grpc_credentials[{idx}] has an empty username"));
        }
        if cred.username.len() > MAX_GRPC_USERNAME_LEN {
            return Err(format!(
                "grpc_credentials[{idx}] exceeds maximum username length of {MAX_GRPC_USERNAME_LEN} bytes"
            ));
        }
        if cred.password.reveal().is_empty() {
            return Err(format!("grpc_credentials[{idx}] has an empty password"));
        }
        if cred.username.contains(':') {
            return Err(format!(
                "grpc_credentials[{idx}] contains ':', which is not allowed in HTTP Basic authentication usernames"
            ));
        }
        if !seen_usernames.insert(cred.username.as_str()) {
            return Err(format!("grpc_credentials[{idx}] has a duplicate username"));
        }
    }
    Ok(())
}

/// Deserializes `grpc_credentials` from a sequence of `{ username, password }` tables, a single
/// `{ username, password }` table, `"none"` / `"[]"` (empty list), or a JSON array string from `-p` / environment
/// variable overrides.
pub fn deserialize_grpc_credentials<'de, D>(deserializer: D) -> Result<Vec<GrpcCredential>, D::Error>
where D: Deserializer<'de> {
    struct GrpcCredentialsVisitor;

    impl<'de> Visitor<'de> for GrpcCredentialsVisitor {
        type Value = Vec<GrpcCredential>;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("a list of { username, password } tables, a JSON array string, or 'none'")
        }

        fn visit_none<E>(self) -> Result<Self::Value, E>
        where E: de::Error {
            Ok(Vec::new())
        }

        fn visit_some<D2>(self, deserializer: D2) -> Result<Self::Value, D2::Error>
        where D2: Deserializer<'de> {
            deserializer.deserialize_any(GrpcCredentialsVisitor)
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E>
        where E: de::Error {
            Ok(Vec::new())
        }

        fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
        where A: SeqAccess<'de> {
            let mut creds = Vec::new();
            loop {
                let idx = creds.len();
                match seq.next_element::<GrpcCredential>() {
                    Ok(Some(cred)) => creds.push(cred),
                    Ok(None) => break,
                    Err(_) => {
                        return Err(de::Error::custom(format!(
                            "grpc_credentials[{idx}] must be a {{ username, password }} table"
                        )));
                    },
                }
            }
            Ok(creds)
        }

        fn visit_map<M>(self, map: M) -> Result<Self::Value, M::Error>
        where M: MapAccess<'de> {
            let cred = GrpcCredential::deserialize(de::value::MapAccessDeserializer::new(map))
                .map_err(|_| de::Error::custom("grpc_credentials[0] must be a { username, password } table"))?;
            Ok(vec![cred])
        }

        fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
        where E: de::Error {
            let trimmed = v.trim();
            if trimmed.is_empty() {
                return Err(de::Error::custom(
                    "grpc_credentials must not be an empty string; use 'none' or '[]' to clear the list (a legacy \
                     grpc_authentication setting still applies if configured)",
                ));
            }
            if trimmed.eq_ignore_ascii_case("none") {
                return Ok(Vec::new());
            }
            serde_json::from_str::<Vec<GrpcCredential>>(trimmed).map_err(|e| {
                de::Error::custom(format!(
                    "invalid grpc_credentials JSON array at line {}, column {}; expected \
                     [{{\"username\":\"...\",\"password\":\"...\"}}]",
                    e.line(),
                    e.column(),
                ))
            })
        }
    }

    let creds = deserializer.deserialize_any(GrpcCredentialsVisitor)?;
    validate_grpc_credentials(&creds).map_err(de::Error::custom)?;
    Ok(creds)
}

/// Deserializes legacy `grpc_authentication` from `null` / `"none"`, a `{ username, password }` map, or a JSON
/// object string, rejecting empty or malformed strings without echoing potentially secret values.
pub fn deserialize_grpc_authentication<'de, D>(deserializer: D) -> Result<GrpcAuthentication, D::Error>
where D: Deserializer<'de> {
    #[derive(Deserialize)]
    struct BasicFields {
        username: String,
        #[serde(deserialize_with = "deserialize_safe_password")]
        password: SafePassword,
    }

    struct GrpcAuthVisitor;

    impl<'de> Visitor<'de> for GrpcAuthVisitor {
        type Value = GrpcAuthentication;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("'none', a map with 'username' and 'password' fields, or a JSON object string")
        }

        fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
        where E: de::Error {
            let trimmed = v.trim();
            if trimmed.is_empty() {
                return Err(de::Error::custom(
                    "grpc_authentication must not be an empty string; use 'none' for no authentication",
                ));
            }
            if trimmed.eq_ignore_ascii_case("none") {
                return Ok(GrpcAuthentication::None);
            }
            if trimmed.starts_with('{') {
                let basic = serde_json::from_str::<BasicFields>(trimmed).map_err(|e| {
                    de::Error::custom(format!(
                        "invalid grpc_authentication JSON object at line {}, column {}",
                        e.line(),
                        e.column(),
                    ))
                })?;
                return Ok(GrpcAuthentication::Basic {
                    username: basic.username,
                    password: basic.password,
                });
            }
            Err(de::Error::custom(
                "invalid choice for grpc_authentication; expected 'none' or a { username, password } table",
            ))
        }

        fn visit_none<E>(self) -> Result<Self::Value, E>
        where E: de::Error {
            Ok(GrpcAuthentication::None)
        }

        fn visit_some<D2>(self, deserializer: D2) -> Result<Self::Value, D2::Error>
        where D2: Deserializer<'de> {
            deserializer.deserialize_any(GrpcAuthVisitor)
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E>
        where E: de::Error {
            Ok(GrpcAuthentication::None)
        }

        fn visit_map<M>(self, access: M) -> Result<Self::Value, M::Error>
        where M: MapAccess<'de> {
            let basic = BasicFields::deserialize(de::value::MapAccessDeserializer::new(access))?;
            Ok(GrpcAuthentication::Basic {
                username: basic.username,
                password: basic.password,
            })
        }
    }

    deserializer.deserialize_any(GrpcAuthVisitor)
}

/// Resolves the effective gRPC credentials from the primary `grpc_credentials` list and the deprecated
/// `grpc_authentication` setting.
///
/// Returns the resolved credentials along with an optional deprecation warning message that callers should log at
/// `WARN` level.
pub fn resolve_grpc_credentials(
    grpc_credentials: &[GrpcCredential],
    legacy_auth: &GrpcAuthentication,
) -> (Vec<GrpcCredential>, Option<&'static str>) {
    if !grpc_credentials.is_empty() {
        let warning = match legacy_auth {
            GrpcAuthentication::None => None,
            GrpcAuthentication::Basic { .. } => Some(
                "Both 'grpc_credentials' and deprecated 'grpc_authentication' are configured; using \
                 'grpc_credentials' and ignoring 'grpc_authentication'",
            ),
        };
        return (grpc_credentials.to_vec(), warning);
    }

    match legacy_auth {
        GrpcAuthentication::None => (Vec::new(), None),
        GrpcAuthentication::Basic { username, password } => {
            let warning = if username.is_empty() || password.reveal().is_empty() {
                r#"Config key 'grpc_authentication' is deprecated and has an empty username or password; please migrate to 'grpc_credentials = [{ username = "...", password = "..." }]'"#
            } else {
                r#"Config key 'grpc_authentication' is deprecated and will be removed in a future release; please migrate to 'grpc_credentials = [{ username = "...", password = "..." }]'"#
            };
            (
                vec![GrpcCredential {
                    username: username.clone(),
                    password: password.clone(),
                }],
                Some(warning),
            )
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Deserialize)]
    struct Wrapper {
        #[serde(default, deserialize_with = "deserialize_grpc_credentials")]
        grpc_credentials: Vec<GrpcCredential>,
        #[serde(default, deserialize_with = "deserialize_grpc_authentication")]
        grpc_authentication: GrpcAuthentication,
    }

    #[test]
    fn serializing_grpc_authentication_redacts_password_and_rejects_placeholder_round_trip() {
        let secret = "super_secret_grpc_password_123";
        let auth = GrpcAuthentication::Basic {
            username: "admin".to_string(),
            password: SafePassword::from(secret),
        };

        let json_out = serde_json::to_string(&auth).unwrap();
        assert!(!json_out.contains(secret));
        assert!(json_out.contains(REDACTED_PASSWORD_PLACEHOLDER));

        // Deserializing the redacted output back into GrpcAuthentication must fail rather than
        // silently authenticating against the literal "<redacted>" placeholder.
        assert!(serde_json::from_str::<GrpcAuthentication>(&json_out).is_err());

        let cred = GrpcCredential::new("admin", secret);
        let cred_json = serde_json::to_string(&cred).unwrap();
        assert!(!cred_json.contains(secret));
        assert!(cred_json.contains(REDACTED_PASSWORD_PLACEHOLDER));
        assert!(serde_json::from_str::<GrpcCredential>(&cred_json).is_err());

        let valid: GrpcAuthentication =
            serde_json::from_str(r#"{"username":"admin","password":"real_password"}"#).unwrap();
        let (user, pass) = valid.username_password().unwrap();
        assert_eq!(user, "admin");
        assert_eq!(pass.reveal(), b"real_password");
        let creds = valid.to_credentials();
        assert_eq!(creds.len(), 1);
        assert_eq!(creds.first().unwrap().username, "admin");
        assert_eq!(creds.first().unwrap().password.reveal().as_slice(), b"real_password");
    }

    #[test]
    fn serializing_none_is_unchanged() {
        assert_eq!(serde_json::to_string(&GrpcAuthentication::None).unwrap(), "null");
        assert!(GrpcAuthentication::None.to_credentials().is_empty());
    }

    #[test]
    fn deserializes_multiple_credentials_from_array_and_json_string_override() {
        let w: Wrapper = serde_json::from_str(
            r#"{
                "grpc_credentials": [
                    { "username": "alice", "password": "pw1" },
                    { "username": "bob", "password": "pw2" }
                ]
            }"#,
        )
        .unwrap();
        assert_eq!(w.grpc_credentials.len(), 2);
        assert_eq!(w.grpc_credentials.first().unwrap().username, "alice");
        assert_eq!(w.grpc_credentials.first().unwrap().password.reveal().as_slice(), b"pw1");
        assert_eq!(w.grpc_credentials.get(1).unwrap().username, "bob");
        assert_eq!(w.grpc_credentials.get(1).unwrap().password.reveal().as_slice(), b"pw2");

        let from_str_override: Wrapper =
            serde_json::from_str(r#"{"grpc_credentials": "[{\"username\":\"cli\",\"password\":\"secret\"}]"}"#)
                .unwrap();
        assert_eq!(from_str_override.grpc_credentials.len(), 1);
        assert_eq!(from_str_override.grpc_credentials.first().unwrap().username, "cli");
        assert_eq!(
            from_str_override
                .grpc_credentials
                .first()
                .unwrap()
                .password
                .reveal()
                .as_slice(),
            b"secret"
        );

        let w_none: Wrapper = serde_json::from_str(r#"{"grpc_credentials": "none"}"#).unwrap();
        assert!(w_none.grpc_credentials.is_empty());

        assert!(serde_json::from_str::<Wrapper>(r#"{"grpc_credentials": "   "}"#).is_err());
    }

    #[test]
    fn rejects_invalid_entries_and_redacts_secrets_from_errors() {
        let err = serde_json::from_str::<Wrapper>(r#"{"grpc_credentials": [{"username": "", "password": "pw1"}]}"#)
            .unwrap_err()
            .to_string();
        assert!(err.contains("grpc_credentials[0] has an empty username"), "{err}");

        let overlong_user = "u".repeat(MAX_GRPC_USERNAME_LEN.saturating_add(1));
        let overlong_json =
            format!(r#"{{"grpc_credentials": [{{"username": "{overlong_user}", "password": "pw1"}}]}}"#);
        let err = serde_json::from_str::<Wrapper>(&overlong_json).unwrap_err().to_string();
        assert!(
            err.contains("grpc_credentials[0] exceeds maximum username length of 256 bytes"),
            "{err}"
        );
        assert!(!err.contains(&overlong_user), "{err}");

        let err = serde_json::from_str::<Wrapper>(r#"{"grpc_credentials": [{"username": "alice", "password": ""}]}"#)
            .unwrap_err()
            .to_string();
        assert!(err.contains("grpc_credentials[0] has an empty password"), "{err}");

        let err =
            serde_json::from_str::<Wrapper>(r#"{"grpc_credentials": [{"username": "ad:min", "password": "pw1"}]}"#)
                .unwrap_err()
                .to_string();
        assert!(err.contains("grpc_credentials[0] contains ':'"), "{err}");
        assert!(!err.contains("ad:min"), "error leaked username value: {err}");

        let err = serde_json::from_str::<Wrapper>(
            r#"{"grpc_credentials": [{"username": "admin", "password": "pw1"}, {"username": "admin", "password": "pw2"}]}"#,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("grpc_credentials[1] has a duplicate username"), "{err}");

        let err =
            serde_json::from_str::<Wrapper>(r#"{"grpc_credentials": [{"username": "admin", "passwrod": "pw1"}]}"#)
                .unwrap_err()
                .to_string();
        assert!(
            err.contains("grpc_credentials[0] must be a { username, password } table"),
            "{err}"
        );
        assert!(!err.contains("pw1"), "{err}");

        // A string entry such as `["admin:secret"]` (or malformed map) must report only the offending index and never
        // echo the pasted secret.
        let err = serde_json::from_str::<Wrapper>(r#"{"grpc_credentials": ["admin:secret"]}"#)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("grpc_credentials[0] must be a { username, password } table"),
            "{err}"
        );
        assert!(!err.contains("secret"), "error leaked secret: {err}");

        let err = serde_json::from_str::<Wrapper>(r#"{"grpc_credentials": {"admin:secret": "secret"}}"#)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("grpc_credentials[0] must be a { username, password } table"),
            "{err}"
        );
        assert!(!err.contains("secret"), "map error leaked secret: {err}");

        let empty_str_err = serde_json::from_str::<Wrapper>(r#"{"grpc_credentials": "   "}"#)
            .unwrap_err()
            .to_string();
        assert!(empty_str_err.contains("legacy grpc_authentication"), "{empty_str_err}");

        // Malformed JSON override with a numeric password must report only line/column and never echo the value.
        let err =
            serde_json::from_str::<Wrapper>(r#"{"grpc_credentials": "[{\"username\":\"admin\",\"password\":123}]"}"#)
                .unwrap_err()
                .to_string();
        assert!(err.contains("line 1, column"), "{err}");
        assert!(!err.contains("123"), "JSON error leaked value: {err}");

        // Malformed legacy string override must never echo the raw value.
        let err = serde_json::from_str::<Wrapper>(r#"{"grpc_authentication": "not-a-valid-table"}"#)
            .unwrap_err()
            .to_string();
        assert!(!err.contains("not-a-valid-table"), "legacy error leaked value: {err}");
    }

    #[test]
    fn legacy_grpc_authentication_falls_back_and_new_credentials_take_precedence() {
        let legacy_only: Wrapper =
            serde_json::from_str(r#"{"grpc_authentication": {"username": "legacy", "password": "old"}}"#).unwrap();
        let (resolved, warning) =
            resolve_grpc_credentials(&legacy_only.grpc_credentials, &legacy_only.grpc_authentication);
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved.first().unwrap().username, "legacy");
        assert_eq!(resolved.first().unwrap().password.reveal().as_slice(), b"old");
        assert!(warning.is_some());

        let legacy_json_str: Wrapper =
            serde_json::from_str(r#"{"grpc_authentication": "{\"username\":\"alice\",\"password\":\"pw1\"}"}"#)
                .unwrap();
        let (resolved_env, _) =
            resolve_grpc_credentials(&legacy_json_str.grpc_credentials, &legacy_json_str.grpc_authentication);
        assert_eq!(resolved_env.len(), 1);
        assert_eq!(resolved_env.first().unwrap().username, "alice");
        assert_eq!(resolved_env.first().unwrap().password.reveal().as_slice(), b"pw1");

        let legacy_empty_pass: Wrapper =
            serde_json::from_str(r#"{"grpc_authentication": {"username": "legacy", "password": ""}}"#).unwrap();
        let (resolved_empty, warning_empty) = resolve_grpc_credentials(
            &legacy_empty_pass.grpc_credentials,
            &legacy_empty_pass.grpc_authentication,
        );
        assert_eq!(resolved_empty.len(), 1);
        assert!(warning_empty.unwrap().contains("empty username or password"));

        let both: Wrapper = serde_json::from_str(
            r#"{
                "grpc_credentials": [{"username": "modern", "password": "new"}],
                "grpc_authentication": {"username": "legacy", "password": "old"}
            }"#,
        )
        .unwrap();
        let (resolved_both, warning_both) = resolve_grpc_credentials(&both.grpc_credentials, &both.grpc_authentication);
        assert_eq!(resolved_both.len(), 1);
        assert_eq!(resolved_both.first().unwrap().username, "modern");
        assert!(warning_both.is_some());
    }
}
