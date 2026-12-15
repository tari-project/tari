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

use std::{
    borrow::Cow,
    fmt,
    fmt::Display,
    fs::File,
    io,
    io::Read,
    num::NonZeroU16,
    path::{Path, PathBuf},
};

use hmac::{Hmac, Mac};
use log::*;
use rand::{TryRng, rngs::SysRng};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use tari_utilities::hex::{from_hex, to_hex};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{broadcast, mpsc},
};
use tokio_stream::wrappers::BroadcastStream;

use super::{
    LOG_TARGET,
    PrivateKey,
    commands,
    commands::{AddOnionFlag, AddOnionResponse, TorCommand},
    error::TorClientError,
    response::ResponseLine,
    types::{KeyBlob, KeyType, PortMapping},
};
use crate::{
    multiaddr::Multiaddr,
    tor::control_client::{
        commands::ProtocolInfoResponse,
        event::TorControlEvent,
        monitor::{MAX_REPLY_BYTES, spawn_monitor},
    },
    transports::{TcpTransport, Transport},
};

/// Client for the Tor control port.
///
/// See the [Tor Control Port Spec](https://gitweb.torproject.org/torspec.git/tree/control-spec.txt) for more details.
pub struct TorControlPortClient {
    cmd_tx: mpsc::Sender<String>,
    output_stream: mpsc::Receiver<ResponseLine>,
    event_tx: broadcast::Sender<TorControlEvent>,
}

impl TorControlPortClient {
    /// Connect using TCP to the given address.
    pub async fn connect(
        addr: Multiaddr,
        event_tx: broadcast::Sender<TorControlEvent>,
    ) -> Result<Self, TorClientError> {
        let tcp = TcpTransport::new();
        let socket = tcp.dial(&addr).await?;
        Ok(Self::new(socket, event_tx))
    }

    /// Create a new TorControlPortClient using the given socket
    pub fn new<TSocket>(socket: TSocket, event_tx: broadcast::Sender<TorControlEvent>) -> Self
    where TSocket: AsyncRead + AsyncWrite + Unpin + Send + 'static {
        let (cmd_tx, cmd_rx) = mpsc::channel(10);
        let output_stream = spawn_monitor(cmd_rx, socket, event_tx.clone());
        Self {
            cmd_tx,
            output_stream,
            event_tx,
        }
    }

    pub fn is_connected(&self) -> bool {
        !self.cmd_tx.is_closed()
    }

    pub fn get_event_stream(&self) -> BroadcastStream<TorControlEvent> {
        BroadcastStream::new(self.event_tx.subscribe())
    }

    /// Authenticate with the tor control port
    pub async fn authenticate(&mut self, authentication: &Authentication) -> Result<(), TorClientError> {
        match authentication {
            Authentication::Auto | Authentication::None => {
                self.send_line("AUTHENTICATE".to_string()).await?;
            },
            Authentication::HashedPassword(passwd) => {
                self.send_line(format!("AUTHENTICATE {}", quoted_string(passwd)?))
                    .await?;
            },
            Authentication::CookieBytes(cookie) => {
                self.send_safecookie_authenticate(cookie).await?;
            },
            Authentication::CookieFile(path) => {
                self.send_safecookie_authenticate(&read_cookie_file(path).await?)
                    .await?;
            },
        }

        self.recv_ok().await.map_err(|err| match err {
            TorClientError::TorCommandFailed(reply) => TorClientError::AuthenticationRejected(reply),
            err => err,
        })
    }

    /// Runs the SAFECOOKIE challenge (control-spec 3.24) and sends the resulting AUTHENTICATE line. The cookie is only
    /// used as HMAC key material; a server whose SERVERHASH does not prove knowledge of the cookie is rejected.
    async fn send_safecookie_authenticate(&mut self, cookie: &[u8; 32]) -> Result<(), TorClientError> {
        let mut client_nonce = [0u8; 32];
        SysRng.try_fill_bytes(&mut client_nonce).map_err(io::Error::from)?;
        self.send_line(format!("AUTHCHALLENGE SAFECOOKIE {}", to_hex(&client_nonce)))
            .await?;
        let resp = self.receive_line().await?;
        if resp.is_err() {
            return Err(TorClientError::TorCommandFailed(resp.value));
        }
        let (server_hash, server_nonce) = parse_auth_challenge(&resp.value)?;
        safecookie_hmac(SAFECOOKIE_SERVER_KEY, cookie, &client_nonce, &server_nonce)
            .verify_slice(&server_hash)
            .map_err(|_| TorClientError::SafeCookieServerHashMismatch)?;
        let client_hash = safecookie_hmac(SAFECOOKIE_CLIENT_KEY, cookie, &client_nonce, &server_nonce).finalize();
        self.send_line(format!("AUTHENTICATE {}", to_hex(&client_hash.into_bytes())))
            .await
    }

    /// The PROTOCOLINFO command.
    pub async fn protocol_info(&mut self) -> Result<ProtocolInfoResponse, TorClientError> {
        let command = commands::ProtocolInfo::new();
        self.request_response(command).await
    }

    /// The GETCONF command. Returns configuration keys matching the `conf_name`.
    pub async fn get_conf(&mut self, conf_name: &'static str) -> Result<Vec<Cow<'_, str>>, TorClientError> {
        let command = commands::get_conf(conf_name);
        self.request_response(command).await
    }

    /// The GETINFO command. Returns configuration keys matching the `conf_name`.
    pub async fn get_info(&mut self, key_name: &'static str) -> Result<Vec<Cow<'_, str>>, TorClientError> {
        let command = commands::get_info(key_name);
        let response = self.request_response(command).await?;
        Ok(response)
    }

    /// The SETEVENTS command.
    pub async fn set_events(&mut self, events: &[&str]) -> Result<(), TorClientError> {
        let command = commands::set_events(events);
        let _result = self.request_response(command).await?;
        Ok(())
    }

    /// The ADD_ONION command, used to create onion hidden services.
    pub async fn add_onion_custom<P: Into<PortMapping>>(
        &mut self,
        key_type: KeyType,
        key_blob: KeyBlob<'_>,
        flags: Vec<AddOnionFlag>,
        port: P,
        num_streams: Option<NonZeroU16>,
    ) -> Result<AddOnionResponse, TorClientError> {
        let command = commands::AddOnion::new(key_type, key_blob, flags, port.into(), num_streams);
        self.request_response(command).await
    }

    /// The ADD_ONION command using a v2 key
    pub async fn add_onion_v2<P: Into<PortMapping>>(
        &mut self,
        flags: Vec<AddOnionFlag>,
        port: P,
        num_streams: Option<NonZeroU16>,
    ) -> Result<AddOnionResponse, TorClientError> {
        self.add_onion_custom(KeyType::New, KeyBlob::Rsa1024, flags, port, num_streams)
            .await
    }

    /// The ADD_ONION command using the 'best' key. The 'best' key is determined by the tor proxy. At the time of
    /// writing tor will select a Ed25519 key.
    pub async fn add_onion<P: Into<PortMapping>>(
        &mut self,
        flags: Vec<AddOnionFlag>,
        port: P,
        num_streams: Option<NonZeroU16>,
    ) -> Result<AddOnionResponse, TorClientError> {
        self.add_onion_custom(KeyType::New, KeyBlob::Best, flags, port, num_streams)
            .await
    }

    /// The ADD_ONION command using the given `PrivateKey`.
    pub async fn add_onion_from_private_key<P: Into<PortMapping>>(
        &mut self,
        private_key: &PrivateKey,
        flags: Vec<AddOnionFlag>,
        port: P,
        num_streams: Option<NonZeroU16>,
    ) -> Result<AddOnionResponse, TorClientError> {
        let (key_type, key_blob) = match private_key {
            PrivateKey::Rsa1024(key) => (KeyType::Rsa1024, KeyBlob::String(key)),
            PrivateKey::Ed25519V3(key) => (KeyType::Ed25519V3, KeyBlob::String(key)),
        };
        self.add_onion_custom(key_type, key_blob, flags, port, num_streams)
            .await
    }

    /// The DEL_ONION command.
    pub async fn del_onion(&mut self, service_id: &str) -> Result<(), TorClientError> {
        let command = commands::DelOnion::new(service_id);
        self.request_response(command).await
    }

    async fn request_response<T: TorCommand + Display>(&mut self, command: T) -> Result<T::Output, TorClientError>
    where T::Error: Into<TorClientError> {
        trace!(target: LOG_TARGET, "Sent command: {command}");
        let cmd_str = command.to_command_string().map_err(Into::into)?;
        self.send_line(cmd_str).await?;
        let responses = self.recv_next_responses().await?;
        if responses.is_empty() {
            return Err(TorClientError::ServerNoResponse);
        }
        let response = command.parse_responses(responses).map_err(Into::into)?;
        Ok(response)
    }

    async fn send_line(&mut self, line: String) -> Result<(), TorClientError> {
        self.cmd_tx
            .send(line)
            .await
            .map_err(|_| TorClientError::CommandSenderDisconnected)
    }

    async fn recv_ok(&mut self) -> Result<(), TorClientError> {
        let resp = self.receive_line().await?;
        if resp.is_ok() {
            Ok(())
        } else {
            Err(TorClientError::TorCommandFailed(resp.value))
        }
    }

    async fn recv_next_responses(&mut self) -> Result<Vec<ResponseLine>, TorClientError> {
        let mut msgs = Vec::new();
        let mut total_len = 0usize;
        loop {
            let msg = self.receive_line().await?;
            total_len = total_len
                .saturating_add(msg.value.len())
                .saturating_add(size_of::<ResponseLine>());
            if total_len > MAX_REPLY_BYTES {
                // The rest of this reply is unread, so the connection is out of step. Closing both channels makes the
                // monitor drop it now, even if the server goes quiet.
                self.output_stream.close();
                self.cmd_tx = mpsc::channel(1).0;
                return Err(TorClientError::ServerInvalidResponse(format!(
                    "reply exceeded {MAX_REPLY_BYTES} bytes"
                )));
            }
            let has_more = msg.has_more();
            msgs.push(msg.into_owned());
            if !has_more {
                break;
            }
        }

        Ok(msgs)
    }

    async fn receive_line(&mut self) -> Result<ResponseLine, TorClientError> {
        let line = self.output_stream.recv().await.ok_or(TorClientError::UnexpectedEof)?;
        Ok(line)
    }
}

pub(in crate::tor) const SAFECOOKIE_SERVER_KEY: &[u8] = b"Tor safe cookie authentication server-to-controller hash";
pub(in crate::tor) const SAFECOOKIE_CLIENT_KEY: &[u8] = b"Tor safe cookie authentication controller-to-server hash";

/// HMAC-SHA256(key, cookie | client_nonce | server_nonce) as defined for SAFECOOKIE in control-spec 3.24.
pub(in crate::tor) fn safecookie_hmac(
    key: &[u8],
    cookie: &[u8; 32],
    client_nonce: &[u8; 32],
    server_nonce: &[u8; 32],
) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts keys of any length");
    mac.update(cookie);
    mac.update(client_nonce);
    mac.update(server_nonce);
    mac
}

/// Parses `AUTHCHALLENGE SERVERHASH=<64 hex> SERVERNONCE=<64 hex>` into (server hash, server nonce).
fn parse_auth_challenge(line: &str) -> Result<([u8; 32], [u8; 32]), TorClientError> {
    let invalid = || TorClientError::ServerInvalidResponse(format!("AUTHCHALLENGE: unexpected reply '{line}'"));
    let decode = |value: &str| -> Result<[u8; 32], TorClientError> {
        from_hex(value)
            .ok()
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or_else(invalid)
    };
    let mut parts = line.split(' ');
    if parts.next() != Some("AUTHCHALLENGE") {
        return Err(invalid());
    }
    let server_hash = parts
        .next()
        .and_then(|p| p.strip_prefix("SERVERHASH="))
        .ok_or_else(invalid)?;
    let server_nonce = parts
        .next()
        .and_then(|p| p.strip_prefix("SERVERNONCE="))
        .ok_or_else(invalid)?;
    if parts.next().is_some() {
        return Err(invalid());
    }
    Ok((decode(server_hash)?, decode(server_nonce)?))
}

/// Encodes `value` as a control-spec QuotedString. CR and LF are rejected rather than escaped so a credential can never
/// end the command line.
fn quoted_string(value: &str) -> Result<String, TorClientError> {
    if value.contains(['\r', '\n']) {
        return Err(TorClientError::PasswordContainsLineBreak);
    }
    Ok(format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\"")))
}

/// Reads a Tor control auth cookie, which must be a regular file of exactly 32 bytes.
pub(in crate::tor) async fn read_cookie_file(path: &Path) -> Result<[u8; 32], io::Error> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || read_cookie_file_blocking(&path))
        .await
        .map_err(io::Error::other)?
}

fn read_cookie_file_blocking(path: &Path) -> Result<[u8; 32], io::Error> {
    // Opening a FIFO blocks until a writer appears, so anything but a regular file is refused before it is opened.
    // shortcut: the path can be swapped between this check and the open; open with O_NONBLOCK if comms gains libc.
    if !std::fs::metadata(path)?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("tor control auth cookie '{}' is not a regular file", path.display()),
        ));
    }
    let mut data = Vec::with_capacity(33);
    // Read at most one byte more than a cookie so an oversized file is rejected without reading it all.
    File::open(path)?.take(33).read_to_end(&mut data)?;
    data.try_into().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "tor control auth cookie file '{}' is not exactly 32 bytes",
                path.display()
            ),
        )
    })
}

/// Represents tor control port authentication mechanisms
#[derive(Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Authentication {
    /// Attempt to configure authentication automatically. This only works for no auth, or cookie auth.
    /// The cookie must be readable by the current process user.
    Auto,
    /// No control port authentication required
    #[default]
    None,
    /// A hashed password will be sent to authenticate
    HashedPassword(String),
    /// SAFECOOKIE authentication keyed with these cookie bytes. The cookie itself is never sent to the server.
    CookieBytes([u8; 32]),
    /// SAFECOOKIE authentication keyed with the contents of this file (exactly 32 bytes). The file is re-read on each
    /// authentication attempt so rotated cookies are picked up after a Tor restart.
    CookieFile(PathBuf),
}

impl fmt::Debug for Authentication {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use Authentication::{Auto, CookieBytes, CookieFile, HashedPassword, None};
        match self {
            Auto => write!(f, "Auto"),
            None => write!(f, "None"),
            HashedPassword(_) => write!(f, "HashedPassword(...)"),
            CookieBytes(_) => write!(f, "CookieBytes(...)"),
            CookieFile(path) => f.debug_tuple("CookieFile").field(path).finish(),
        }
    }
}

impl fmt::Display for Authentication {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use Authentication::{Auto, CookieBytes, CookieFile, HashedPassword, None};
        match self {
            Auto => write!(f, "Auto"),
            None => write!(f, "None"),
            HashedPassword(_) => write!(f, "HashedPassword"),
            CookieBytes(_) => write!(f, "CookieBytes"),
            CookieFile(_) => write!(f, "CookieFile"),
        }
    }
}

#[cfg(test)]
mod test {
    #![allow(clippy::indexing_slicing)]
    use std::net::SocketAddr;

    use futures::future;
    use tari_test_utils::unpack_enum;
    use tokio::io::AsyncWriteExt;
    use tokio_stream::StreamExt;

    use super::*;
    use crate::tor::control_client::{test_server, test_server::canned_responses};

    async fn setup_test() -> (TorControlPortClient, test_server::State) {
        let (_, mock_state, socket) = test_server::spawn().await;
        let (event_tx, _) = broadcast::channel(1);
        let tor = TorControlPortClient::new(socket, event_tx);
        (tor, mock_state)
    }

    #[tokio::test]
    async fn connect() {
        let (mut listener, addr) = TcpTransport::default()
            .listen(&"/ip4/127.0.0.1/tcp/0".parse().unwrap())
            .await
            .unwrap();
        let (event_tx, _) = broadcast::channel(1);
        let (result_out, result_in) =
            future::join(TorControlPortClient::connect(addr, event_tx), listener.next()).await;

        // Check that the connection is successfully made
        let _out_sock = result_out.unwrap();
        let (mut in_sock, _) = result_in.unwrap().unwrap();
        in_sock.write_all(b"test123").await.unwrap();
        in_sock.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn authenticate() {
        let (mut tor, mock_state) = setup_test().await;

        tor.authenticate(&Authentication::None).await.unwrap();
        let mut req = mock_state.take_requests().await;
        assert_eq!(req.len(), 1);
        assert_eq!(req.remove(0), "AUTHENTICATE");

        tor.authenticate(&Authentication::HashedPassword("ab\"cde".to_string()))
            .await
            .unwrap();
        let mut req = mock_state.take_requests().await;
        assert_eq!(req.len(), 1);
        assert_eq!(req.remove(0), "AUTHENTICATE \"ab\\\"cde\"");
    }

    #[tokio::test]
    async fn hashed_password_is_quoted_string_escaped() {
        let (mut tor, mock_state) = setup_test().await;

        tor.authenticate(&Authentication::HashedPassword(r#"a\b"c"#.to_string()))
            .await
            .unwrap();
        assert_eq!(mock_state.take_requests().await, vec![r#"AUTHENTICATE "a\\b\"c""#]);

        for passwd in ["a\rb", "a\nb"] {
            let err = tor
                .authenticate(&Authentication::HashedPassword(passwd.to_string()))
                .await
                .unwrap_err();
            unpack_enum!(TorClientError::PasswordContainsLineBreak = err);
        }
        assert!(mock_state.take_requests().await.is_empty());
    }

    /// Returns the client nonce of an `AUTHCHALLENGE SAFECOOKIE` request.
    fn client_nonce_of(request: &str) -> [u8; 32] {
        let nonce = request.strip_prefix("AUTHCHALLENGE SAFECOOKIE ").unwrap();
        from_hex(nonce).unwrap().try_into().unwrap()
    }

    #[tokio::test]
    async fn safecookie_authenticates_without_sending_cookie() {
        let (mut tor, mock_state) = setup_test().await;
        let cookie = [0x42u8; 32];
        mock_state.set_safecookie(cookie).await;

        tor.authenticate(&Authentication::CookieBytes(cookie)).await.unwrap();
        let req = mock_state.take_requests().await;
        assert_eq!(req.len(), 2);
        let client_nonce = client_nonce_of(&req[0]);
        let expected = safecookie_hmac(
            SAFECOOKIE_CLIENT_KEY,
            &cookie,
            &client_nonce,
            &test_server::SERVER_NONCE,
        )
        .finalize()
        .into_bytes();
        assert_eq!(req[1], format!("AUTHENTICATE {}", to_hex(&expected)));
        assert!(req.iter().all(|r| !r.contains(&to_hex(&cookie))));
    }

    #[tokio::test]
    async fn safecookie_cookie_file_rereads_rotated_bytes() {
        let (mut tor, mock_state) = setup_test().await;
        let temp_dir = tempfile::tempdir().unwrap();
        let cookie_path = temp_dir.path().join("control_auth_cookie");
        let auth = Authentication::CookieFile(cookie_path.clone());

        for cookie in [[0x12u8; 32], [0xfeu8; 32]] {
            std::fs::write(&cookie_path, cookie).unwrap();
            mock_state.set_safecookie(cookie).await;
            tor.authenticate(&auth).await.unwrap();
            assert_eq!(mock_state.take_requests().await.len(), 2);
        }
    }

    #[tokio::test]
    async fn safecookie_rejects_server_hash_mismatch() {
        let (mut tor, mock_state) = setup_test().await;
        mock_state.set_safecookie([0x01u8; 32]).await;

        let err = tor
            .authenticate(&Authentication::CookieBytes([0x02u8; 32]))
            .await
            .unwrap_err();
        unpack_enum!(TorClientError::SafeCookieServerHashMismatch = err);
        // Only the challenge went out; no AUTHENTICATE was sent to a server that does not know the cookie.
        let req = mock_state.take_requests().await;
        assert_eq!(req.len(), 1);
        assert!(req[0].starts_with("AUTHCHALLENGE SAFECOOKIE "));
    }

    #[tokio::test]
    async fn safecookie_rejects_malformed_challenge_reply() {
        let (mut tor, mock_state) = setup_test().await;
        mock_state
            .set_canned_response(&["250 AUTHCHALLENGE SERVERHASH=abcd SERVERNONCE=abcd"])
            .await;

        let err = tor
            .authenticate(&Authentication::CookieBytes([0x02u8; 32]))
            .await
            .unwrap_err();
        unpack_enum!(TorClientError::ServerInvalidResponse(_s) = err);
    }

    #[tokio::test]
    async fn cookie_must_be_exactly_32_bytes() {
        let (mut tor, mock_state) = setup_test().await;
        let temp_dir = tempfile::tempdir().unwrap();
        let cookie_path = temp_dir.path().join("control_auth_cookie");
        let auth = Authentication::CookieFile(cookie_path.clone());

        for len in [0usize, 31, 33] {
            std::fs::write(&cookie_path, vec![0xab; len]).unwrap();
            let err = tor.authenticate(&auth).await.unwrap_err();
            unpack_enum!(TorClientError::Io(io_err) = err);
            assert_eq!(io_err.kind(), io::ErrorKind::InvalidData);
        }
        assert!(mock_state.take_requests().await.is_empty());
    }

    #[tokio::test]
    async fn cookie_must_be_a_regular_file() {
        let temp_dir = tempfile::tempdir().unwrap();
        let dir_path = temp_dir.path().join("control_auth_cookie");
        std::fs::create_dir_all(&dir_path).unwrap();
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut non_regular = vec![dir_path];
        #[cfg(unix)]
        {
            let fifo_path = temp_dir.path().join("fifo").join("control_auth_cookie");
            std::fs::create_dir_all(fifo_path.parent().unwrap()).unwrap();
            let status = std::process::Command::new("mkfifo").arg(&fifo_path).status().unwrap();
            assert!(status.success());
            non_regular.push(fifo_path);
        }

        for path in non_regular {
            let err = tokio::time::timeout(std::time::Duration::from_secs(5), read_cookie_file(&path))
                .await
                .expect("reading a non-regular cookie file must not block")
                .unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{}", path.display());
        }
    }

    /// A client whose control server writes `junk` after receiving the first command, then keeps the socket open.
    async fn client_with_server_writing(junk: Vec<u8>) -> TorControlPortClient {
        let (client_io, mut server_io) = tokio::io::duplex(1024);
        tokio::spawn(async move {
            let mut buf = [0u8; 64];
            let _ignored = tokio::io::AsyncReadExt::read(&mut server_io, &mut buf).await;
            let _ignored = server_io.write_all(&junk).await;
            futures::future::pending::<()>().await;
        });
        let (event_tx, _) = broadcast::channel(1);
        TorControlPortClient::new(client_io, event_tx)
    }

    #[tokio::test]
    async fn overlong_line_fails_the_request() {
        let mut tor = client_with_server_writing(vec![b'a'; 70 * 1024]).await;
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), tor.get_info("version"))
            .await
            .expect("an overlong line must fail the request rather than wait for more");
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn unterminated_multiline_reply_is_capped() {
        let mut junk = b"250+onions/detached=\r\n".to_vec();
        let line = [vec![b'x'; 1000], b"\r\n".to_vec()].concat();
        for _ in 0..1100 {
            junk.extend_from_slice(&line);
        }
        let mut tor = client_with_server_writing(junk).await;
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), tor.get_info("onions/detached"))
            .await
            .expect("an unterminated multiline reply must fail once it exceeds the cap");
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn blank_lines_count_toward_the_multiline_cap() {
        let mut junk = b"250+onions/detached=\r\n".to_vec();
        junk.extend_from_slice(&b"\r\n".repeat(50_000));
        let mut tor = client_with_server_writing(junk).await;
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), tor.get_info("onions/detached"))
            .await
            .expect("blank lines must count toward the multiline cap");
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn endless_mid_reply_lines_fail_the_request_and_drop_the_connection() {
        // Just enough `250-x` lines to cross the reply budget; the server then goes quiet and waits for the close.
        let lines = MAX_REPLY_BYTES / (1 + size_of::<ResponseLine>()) + 1;
        let (client_io, mut server_io) = tokio::io::duplex(1024);
        let (closed_tx, closed_rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let mut buf = [0u8; 64];
            let _ignored = tokio::io::AsyncReadExt::read(&mut server_io, &mut buf).await;
            server_io.write_all(&b"250-x\r\n".repeat(lines)).await.unwrap();
            while tokio::io::AsyncReadExt::read(&mut server_io, &mut buf)
                .await
                .unwrap_or(0) >
                0
            {}
            let _ignored = closed_tx.send(());
        });
        let (event_tx, _) = broadcast::channel(1);
        let mut tor = TorControlPortClient::new(client_io, event_tx);

        let err = tokio::time::timeout(std::time::Duration::from_secs(5), tor.protocol_info())
            .await
            .expect("an endless 250- reply must fail once it exceeds the cap")
            .unwrap_err();
        unpack_enum!(TorClientError::ServerInvalidResponse(_s) = err);
        assert!(!tor.is_connected());
        tokio::time::timeout(std::time::Duration::from_secs(5), closed_rx)
            .await
            .expect("the desynced connection must be closed")
            .unwrap();
    }

    #[tokio::test]
    async fn rejected_authenticate_is_an_authentication_error() {
        let (mut tor, mock_state) = setup_test().await;
        mock_state
            .set_canned_response(&["515 Authentication failed: Password did not match HashedControlPassword"])
            .await;

        let err = tor
            .authenticate(&Authentication::HashedPassword("wrong".to_string()))
            .await
            .unwrap_err();
        unpack_enum!(TorClientError::AuthenticationRejected(_reply) = err);
    }

    /// Computed independently (Python `hmac`/`hashlib`) to pin the key strings and the cookie | client nonce |
    /// server nonce order.
    #[test]
    fn safecookie_hmac_matches_independent_vector() {
        let cookie: [u8; 32] = core::array::from_fn(|i| u8::try_from(i).unwrap());
        let client_nonce = [0xaa; 32];
        let server_nonce = [0x55; 32];
        let hash = |key| {
            to_hex(
                &safecookie_hmac(key, &cookie, &client_nonce, &server_nonce)
                    .finalize()
                    .into_bytes(),
            )
        };
        assert_eq!(
            hash(SAFECOOKIE_SERVER_KEY),
            "5f7cb5569957c99373e329258545940f029af175da225f4a3125eebf30c24bba"
        );
        assert_eq!(
            hash(SAFECOOKIE_CLIENT_KEY),
            "9f99f2c4b75c91123ca5c6c6e3f76a9ef7fbd9471053cbe34454a4269cc39f7c"
        );
    }

    #[test]
    fn authentication_debug_and_display_redact_secrets() {
        let passwd = Authentication::HashedPassword("super-secret-password".to_string());
        assert_eq!(format!("{passwd:?}"), "HashedPassword(...)");
        assert_eq!(format!("{passwd}"), "HashedPassword");

        let cookie = Authentication::CookieBytes([0xde; 32]);
        assert_eq!(format!("{cookie:?}"), "CookieBytes(...)");
        assert_eq!(format!("{cookie}"), "CookieBytes");

        let cookie_file = Authentication::CookieFile(PathBuf::from("/run/tor/control.authcookie"));
        assert!(format!("{cookie_file:?}").contains("CookieFile"));
        assert!(format!("{cookie_file:?}").contains("/run/tor/control.authcookie"));
        assert_eq!(format!("{cookie_file}"), "CookieFile");
    }

    #[tokio::test]
    async fn get_conf_ok() {
        let (mut tor, mock_state) = setup_test().await;

        mock_state
            .set_canned_response(canned_responses::GET_CONF_HIDDEN_SERVICE_PORT_OK)
            .await;

        let results = tor.get_conf("HiddenServicePort").await.unwrap();
        assert_eq!(results.len(), 3);
        assert_eq!(results[0], "8080");
        assert_eq!(results[1], "8081 127.0.0.1:9000");
        assert_eq!(results[2], "8082 127.0.0.1:9001");
    }

    #[tokio::test]
    async fn get_conf_err() {
        let (mut tor, mock_state) = setup_test().await;

        mock_state.set_canned_response(canned_responses::ERR_552).await;

        let err = tor.get_conf("HiddenServicePort").await.unwrap_err();
        unpack_enum!(TorClientError::TorCommandFailed(_s) = err);
    }

    #[tokio::test]
    async fn get_info_multiline_kv_ok() {
        let (mut tor, mock_state) = setup_test().await;

        mock_state
            .set_canned_response(canned_responses::GET_INFO_NET_LISTENERS_OK)
            .await;

        let values = tor.get_info("net/listeners/socks").await.unwrap();
        assert_eq!(values, &["127.0.0.1:9050", "unix:/run/tor/socks"]);
    }

    #[tokio::test]
    async fn get_info_kv_multiline_value_ok() {
        let (mut tor, mock_state) = setup_test().await;

        mock_state
            .set_canned_response(canned_responses::GET_INFO_ONIONS_DETACHED_OK)
            .await;

        let values = tor.get_info("onions/detached").await.unwrap();
        assert_eq!(values, [
            "mochz2xppfziim5olr5f6q27poc4vfob2xxxxxxxxxxxxxxxxxxxxxxx",
            "nhqdqym6j35rk7tdou4cdj4gjjqagimutxxxxxxxxxxxxxxxxxxxxxxx"
        ]);
    }

    #[tokio::test]
    async fn get_info_err() {
        let (mut tor, mock_state) = setup_test().await;

        mock_state.set_canned_response(canned_responses::ERR_552).await;

        let err = tor.get_info("net/listeners/socks").await.unwrap_err();
        unpack_enum!(TorClientError::TorCommandFailed(_s) = err);
    }

    #[tokio::test]
    async fn add_onion_from_private_key_ok() {
        let (mut tor, mock_state) = setup_test().await;

        mock_state
            .set_canned_response(canned_responses::ADD_ONION_RSA1024_OK)
            .await;

        let private_key = PrivateKey::Rsa1024("dummy-key".into());
        let response = tor
            .add_onion_from_private_key(&private_key, vec![], 8080, None)
            .await
            .unwrap();

        assert_eq!(response.service_id, "62q4tswkxp74dtn7");
        assert!(response.private_key.is_none());

        let request = mock_state.take_requests().await.pop().unwrap();
        assert_eq!(request, "ADD_ONION RSA1024:dummy-key Port=8080,127.0.0.1:8080");
    }

    #[tokio::test]
    async fn add_onion_ok() {
        let (mut tor, mock_state) = setup_test().await;

        mock_state.set_canned_response(canned_responses::ADD_ONION_OK).await;

        let response = tor
            .add_onion_custom(
                KeyType::New,
                KeyBlob::Best,
                vec![],
                8080,
                Some(NonZeroU16::new(10u16).unwrap()),
            )
            .await
            .unwrap();

        assert_eq!(
            response.service_id,
            "qigbgbs4ue3ghbupsotgh73cmmkjrin2aprlyxsrnrvpmcmzy3g4wbid"
        );
        assert_eq!(
            response.private_key,
            Some(PrivateKey::Ed25519V3(
                "Pg3GEyssauPRW3jP6mHwKOxvl_fMsF0QsZC3DvQ8jZ9AxmfRvSP35m9l0vOYyOxkOqWM6ufjdYuM8Ae6cR2UdreG6".to_string()
            ))
        );

        let request = mock_state.take_requests().await.pop().unwrap();
        assert_eq!(request, "ADD_ONION NEW:BEST NumStreams=10 Port=8080,127.0.0.1:8080");
    }

    #[tokio::test]
    async fn add_onion_discard_pk_ok() {
        let (mut tor, mock_state) = setup_test().await;

        mock_state
            .set_canned_response(canned_responses::ADD_ONION_DISCARDPK_OK)
            .await;

        let response = tor
            .add_onion_custom(
                KeyType::Rsa1024,
                KeyBlob::Rsa1024,
                vec![
                    AddOnionFlag::DiscardPK,
                    AddOnionFlag::Detach,
                    AddOnionFlag::BasicAuth,
                    AddOnionFlag::MaxStreamsCloseCircuit,
                    AddOnionFlag::NonAnonymous,
                ],
                PortMapping::new(8080, SocketAddr::from(([127u8, 0, 0, 1], 8081u16))),
                None,
            )
            .await
            .unwrap();

        assert_eq!(
            response.service_id,
            "qigbgbs4ue3ghbupsotgh73cmmkjrin2aprlyxsrnrvpmcmzy3g4wbid"
        );
        assert_eq!(response.private_key, None);

        let request = mock_state.take_requests().await.pop().unwrap();
        assert_eq!(
            request,
            "ADD_ONION RSA1024:RSA1024 Flags=DiscardPK,Detach,BasicAuth,MaxStreamsCloseCircuit,NonAnonymous \
             Port=8080,127.0.0.1:8081"
        );
    }

    #[tokio::test]
    async fn add_onion_err() {
        let (mut tor, mock_state) = setup_test().await;

        mock_state.set_canned_response(canned_responses::ERR_552).await;

        let err = tor
            .add_onion_custom(KeyType::Ed25519V3, KeyBlob::Ed25519V3, vec![], 8080, None)
            .await
            .unwrap_err();

        unpack_enum!(TorClientError::TorCommandFailed(_s) = err);
    }

    #[tokio::test]
    async fn del_onion_ok() {
        let (mut tor, mock_state) = setup_test().await;

        mock_state.set_canned_response(canned_responses::OK).await;

        tor.del_onion("some-fake-id").await.unwrap();

        let request = mock_state.take_requests().await.pop().unwrap();
        assert_eq!(request, "DEL_ONION some-fake-id");
    }

    #[tokio::test]
    async fn del_onion_err() {
        let (mut tor, mock_state) = setup_test().await;

        mock_state.set_canned_response(canned_responses::ERR_552).await;

        tor.del_onion("some-fake-id").await.unwrap_err();

        let request = mock_state.take_requests().await.pop().unwrap();
        assert_eq!(request, "DEL_ONION some-fake-id");
    }

    #[tokio::test]
    async fn protocol_info_cookie_ok() {
        let (mut tor, mock_state) = setup_test().await;

        mock_state
            .set_canned_response(canned_responses::PROTOCOL_INFO_COOKIE_AUTH_OK)
            .await;

        let info = tor.protocol_info().await.unwrap();

        let request = mock_state.take_requests().await.pop().unwrap();
        assert_eq!(request, "PROTOCOLINFO");

        assert_eq!(info.protocol_info_version, 1);
        assert_eq!(info.auth_methods.methods, vec!["COOKIE", "SAFECOOKIE"]);
        assert_eq!(
            info.auth_methods.cookie_file,
            Some("/home/user/.tor/control_auth_cookie".to_string())
        );
    }

    #[tokio::test]
    async fn protocol_info_no_auth_ok() {
        let (mut tor, mock_state) = setup_test().await;

        mock_state
            .set_canned_response(canned_responses::PROTOCOL_INFO_NO_AUTH_OK)
            .await;

        let info = tor.protocol_info().await.unwrap();

        let request = mock_state.take_requests().await.pop().unwrap();
        assert_eq!(request, "PROTOCOLINFO");

        assert_eq!(info.protocol_info_version, 1);
        assert_eq!(info.auth_methods.methods, vec!["NULL"]);
        assert_eq!(info.auth_methods.cookie_file, None);
    }

    #[tokio::test]
    async fn protocol_info_err() {
        let (mut tor, mock_state) = setup_test().await;

        mock_state.set_canned_response(canned_responses::ERR_552).await;

        tor.protocol_info().await.unwrap_err();

        let request = mock_state.take_requests().await.pop().unwrap();
        assert_eq!(request, "PROTOCOLINFO");
    }
}
