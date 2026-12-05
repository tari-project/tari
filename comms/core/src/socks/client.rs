// Copyright 2019, The Tari Project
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

// Acknowledgement to @sticnarf for tokio-socks on which this code is based
use std::{
    borrow::Cow,
    convert::TryFrom,
    fmt,
    fmt::Formatter,
    net::{Ipv4Addr, Ipv6Addr},
};

use data_encoding::BASE32;
use multiaddr::{Multiaddr, Protocol};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::error::SocksError;

pub type Result<T> = std::result::Result<T, SocksError>;

/// Authentication methods
#[derive(Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Authentication {
    /// No auth
    #[default]
    None,
    /// Password auth (username, password)
    Password { username: String, password: String },
}

impl Authentication {
    fn id(&self) -> u8 {
        match self {
            Authentication::Password { .. } => 0x02,
            Authentication::None => 0x00,
        }
    }
}

impl fmt::Debug for Authentication {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        use Authentication::{None, Password};
        match self {
            None => write!(f, "None"),
            Password { username, .. } => write!(f, "Password({username}, ...)"),
        }
    }
}

#[repr(u8)]
#[derive(Clone, Debug, Copy)]
#[allow(dead_code)]
enum Command {
    Connect = 0x01,
    Bind = 0x02,
    // UDP Associate command not supported
    // Associate = 0x03,
    TorResolve = 0xF0,
    TorResolvePtr = 0xF1,
}

/// A SOCKS5 socket connection.
pub struct Socks5Client<TSocket> {
    protocol: SocksProtocol<TSocket>,
    is_authenticated: bool,
}

impl<TSocket> Socks5Client<TSocket>
where TSocket: AsyncRead + AsyncWrite + Unpin
{
    /// Create a new socks5 client with a socket already connected to the target proxy
    pub fn new(socket: TSocket) -> Self {
        Self {
            protocol: SocksProtocol::new(socket),
            is_authenticated: false,
        }
    }

    pub fn with_authentication(&mut self, auth: Authentication) -> Result<&mut Self> {
        Self::validate_auth(&auth)?;
        self.protocol.set_authentication(auth);
        Ok(self)
    }

    /// Connects to a address through a SOCKS5 proxy and returns the 'upgraded' socket. This consumes the
    /// `Socks5Client` as once connected, the socks protocol does not recognise any further commands.
    pub async fn connect(mut self, address: &Multiaddr) -> Result<(TSocket, Multiaddr)> {
        let address = self.execute_command(Command::Connect, address).await?;
        Ok((self.protocol.socket, address))
    }

    /// Requests the tor proxy to resolve a DNS address is resolved into an IP address.
    /// This operation only works with the tor SOCKS proxy.
    pub async fn tor_resolve(&mut self, address: &Multiaddr) -> Result<Multiaddr> {
        // Tor resolve does not return the port back
        let (dns, rest) = multiaddr_split_first(address)?;
        if !matches!(dns, Protocol::Dns(_) | Protocol::Dns4(_) | Protocol::Dns6(_)) {
            return Err(SocksError::AddressTypeNotSupported);
        }
        let mut resolved = self.execute_command(Command::TorResolve, &dns.into()).await?;
        resolved.pop();
        for r in rest {
            resolved.push(r);
        }
        Ok(resolved)
    }

    /// Requests the tor proxy to reverse resolve an IP address into a DNS address if it is able.
    /// This operation only works with the tor SOCKS proxy.
    pub async fn tor_resolve_ptr(&mut self, address: &Multiaddr) -> Result<Multiaddr> {
        self.execute_command(Command::TorResolvePtr, address).await
    }

    async fn execute_command(&mut self, command: Command, address: &Multiaddr) -> Result<Multiaddr> {
        if !self.is_authenticated {
            self.protocol.authenticate().await?;
            self.is_authenticated = true;
        }

        let address = self.protocol.send_command(command, address).await?;

        Ok(address)
    }

    fn validate_auth(auth: &Authentication) -> Result<()> {
        match auth {
            Authentication::None => {},
            Authentication::Password { username, password } => {
                let username_len = username.len();
                if !(1..=255).contains(&username_len) {
                    return Err(SocksError::InvalidAuthValues(
                        "username length should between 1 to 255".to_string(),
                    ));
                }
                let password_len = password.len();
                if !(1..=255).contains(&password_len) {
                    return Err(SocksError::InvalidAuthValues(
                        "password length should between 1 to 255".to_string(),
                    ));
                }
            },
        }
        Ok(())
    }
}

/// Split the first Protocol from the rest of the address
fn multiaddr_split_first(addr: &Multiaddr) -> Result<(Protocol<'_>, Vec<Protocol<'_>>)> {
    let mut iter = addr.iter();
    let proto = iter
        .next()
        .ok_or(SocksError::InvalidTargetAddress("Address contained no components"))?;
    let rest = iter.collect();
    Ok((proto, rest))
}

const SOCKS_BUFFER_LENGTH: usize = 513;

struct SocksProtocol<TSocket> {
    socket: TSocket,
    authentication: Authentication,
    buf: Box<[u8; SOCKS_BUFFER_LENGTH]>,
    ptr: usize,
    len: usize,
}

impl<TSocket> SocksProtocol<TSocket>
where TSocket: AsyncRead + AsyncWrite + Unpin
{
    fn new(socket: TSocket) -> Self {
        SocksProtocol {
            socket,
            authentication: Default::default(),
            buf: Box::new([0; 513]),
            ptr: 0,
            len: 0,
        }
    }

    pub async fn authenticate(&mut self) -> Result<()> {
        // Write request to connect/authenticate
        self.prepare_send_auth_method_selection()?;
        self.write().await?;

        // Receive authentication method
        self.prepare_recv_auth_method_selection();
        self.read().await?;
        if *self.buf.first().ok_or(SocksError::InvalidAmountOfBytesRead)? != 0x05 {
            return Err(SocksError::InvalidResponseVersion);
        }
        let method = *self.buf.get(1).ok_or(SocksError::InvalidAmountOfBytesRead)?;
        if method == 0xff {
            return Err(SocksError::NoAcceptableAuthMethods);
        }
        if method != self.authentication.id() {
            return Err(SocksError::UnknownAuthMethod);
        }
        match method {
            0x00 => {
                // No auth
            },
            0x02 => {
                self.password_authentication_protocol().await?;
            },
            _ => return Err(SocksError::UnknownAuthMethod),
        }

        Ok(())
    }

    pub fn set_authentication(&mut self, authentication: Authentication) {
        self.authentication = authentication;
    }

    pub async fn send_command(&mut self, command: Command, address: &Multiaddr) -> Result<Multiaddr> {
        self.prepare_send_request(command, address)?;
        self.write().await?;
        self.receive_reply().await
    }

    async fn password_authentication_protocol(&mut self) -> Result<()> {
        self.prepare_send_password_auth()?;
        self.write().await?;

        self.prepare_recv_password_auth();
        self.read().await?;

        if *self.buf.first().ok_or(SocksError::InvalidAmountOfBytesRead)? != 0x01 {
            return Err(SocksError::InvalidResponseVersion);
        }
        if *self.buf.get(1).ok_or(SocksError::InvalidAmountOfBytesRead)? != 0x00 {
            return Err(SocksError::PasswordAuthFailure(
                *self.buf.get(1).expect("Already checked"),
            ));
        }

        Ok(())
    }

    async fn receive_reply(&mut self) -> Result<Multiaddr> {
        self.prepare_recv_reply();
        self.ptr = self.ptr.saturating_add(self.read().await?);
        if *self.buf.first().ok_or(SocksError::InvalidAmountOfBytesRead)? != 0x05 {
            return Err(SocksError::InvalidResponseVersion);
        }
        if *self.buf.get(2).ok_or(SocksError::InvalidAmountOfBytesRead)? != 0x00 {
            return Err(SocksError::InvalidReservedByte);
        }

        let auth_byte = *self.buf.get(1).ok_or(SocksError::InvalidAmountOfBytesRead)?;
        if auth_byte != 0x00 {
            return match auth_byte {
                0x00 => unreachable!(),
                0x01 => Err(SocksError::GeneralSocksServerFailure),
                0x02 => Err(SocksError::ConnectionNotAllowedByRuleset),
                0x03 => Err(SocksError::NetworkUnreachable),
                0x04 => Err(SocksError::HostUnreachable),
                0x05 => Err(SocksError::ConnectionRefused),
                0x06 => Err(SocksError::TtlExpired),
                0x07 => Err(SocksError::CommandNotSupported),
                0x08 => Err(SocksError::AddressTypeNotSupported),
                _ => Err(SocksError::UnknownAuthMethod),
            };
        }

        match *self.buf.get(3).ok_or(SocksError::InvalidAmountOfBytesRead)? {
            // IPv4
            0x01 => {
                self.len = 10;
            },
            // IPv6
            0x04 => {
                self.len = 22;
            },
            // Domain
            0x03 => {
                self.len = 5;
                self.ptr = self.ptr.saturating_add(self.read().await?);
                let domain_len = usize::from(*self.buf.get(4).ok_or(SocksError::InvalidAmountOfBytesRead)?);
                if domain_len == 0 {
                    return Err(SocksError::InvalidTargetAddress("domain name is empty"));
                }
                self.len = self.len.saturating_add(domain_len).saturating_add(2);
            },
            _ => return Err(SocksError::UnknownAddressType),
        }

        self.ptr = self.ptr.saturating_add(self.read().await?);
        let address = match *self.buf.get(3).ok_or(SocksError::InvalidAmountOfBytesRead)? {
            // IPv4
            0x01 => {
                let mut ip = [0; 4];
                ip[..].copy_from_slice(self.buf.get(4..8).ok_or(SocksError::InvalidAmountOfBytesRead)?);
                let ip = Ipv4Addr::from(ip);
                let port = u16::from_be_bytes([
                    *self.buf.get(8).ok_or(SocksError::InvalidAmountOfBytesRead)?,
                    *self.buf.get(9).ok_or(SocksError::InvalidAmountOfBytesRead)?,
                ]);
                let mut addr: Multiaddr = Protocol::Ip4(ip).into();
                addr.push(Protocol::Tcp(port));
                addr
            },
            // IPv6
            0x04 => {
                let mut ip = [0; 16];
                ip[..].copy_from_slice(self.buf.get(4..20).ok_or(SocksError::InvalidAmountOfBytesRead)?);
                let ip = Ipv6Addr::from(ip);
                let port = u16::from_be_bytes([
                    *self.buf.get(20).ok_or(SocksError::InvalidAmountOfBytesRead)?,
                    *self.buf.get(21).ok_or(SocksError::InvalidAmountOfBytesRead)?,
                ]);
                let mut addr: Multiaddr = Protocol::Ip6(ip).into();
                addr.push(Protocol::Tcp(port));
                addr
            },
            // Domain
            0x03 => {
                let domain_bytes = (self
                    .buf
                    .get(5..self.len.saturating_sub(2))
                    .ok_or(SocksError::InvalidAmountOfBytesRead)?)
                .to_vec();
                let domain = String::from_utf8(domain_bytes)
                    .map_err(|_| SocksError::InvalidTargetAddress("domain bytes are not a valid UTF-8 string"))?;
                let mut addr: Multiaddr = Protocol::Dns4(Cow::Owned(domain)).into();
                let port = u16::from_be_bytes([
                    *self
                        .buf
                        .get(self.len.saturating_sub(2))
                        .ok_or(SocksError::InvalidAmountOfBytesRead)?,
                    *self
                        .buf
                        .get(self.len.saturating_sub(1))
                        .ok_or(SocksError::InvalidAmountOfBytesRead)?,
                ]);
                addr.push(Protocol::Tcp(port));
                addr
            },
            _ => unreachable!(),
        };

        Ok(address)
    }

    fn prepare_send_auth_method_selection(&mut self) -> Result<()> {
        self.ptr = 0;
        let auth_id = self.authentication.id();
        self.buf
            .get_mut(..3)
            .ok_or(SocksError::InvalidAmountOfBytesRead)?
            .copy_from_slice(&[0x05, 1, auth_id]);
        self.len = 3;
        Ok(())
    }

    fn prepare_recv_auth_method_selection(&mut self) {
        self.ptr = 0;
        self.len = 2;
    }

    fn prepare_send_password_auth(&mut self) -> Result<()> {
        match &self.authentication {
            Authentication::Password { username, password } => {
                self.ptr = 0;
                *self.buf.get_mut(0).ok_or(SocksError::InvalidAmountOfBytesRead)? = 0x01;
                let username_bytes = username.as_bytes();
                let username_len = username_bytes.len();
                *self.buf.get_mut(1).ok_or(SocksError::InvalidAmountOfBytesRead)? = u8::try_from(username_len)
                    .map_err(|_| {
                        SocksError::InvalidAuthValues("username length should between 1 to 255".to_string())
                    })?;
                self.buf
                    .get_mut(2..username_len.saturating_add(2))
                    .ok_or(SocksError::InvalidAmountOfBytesRead)?
                    .copy_from_slice(username_bytes);
                let password_bytes = password.as_bytes();
                let password_len = password_bytes.len();
                self.len = username_len.saturating_add(password_len).saturating_add(3);
                *self
                    .buf
                    .get_mut(username_len.saturating_add(2))
                    .ok_or(SocksError::InvalidAmountOfBytesRead)? = u8::try_from(password_len).map_err(|_| {
                    SocksError::InvalidAuthValues("password length should between 1 to 255".to_string())
                })?;
                self.buf
                    .get_mut(username_len.saturating_add(3)..self.len)
                    .ok_or(SocksError::InvalidAmountOfBytesRead)?
                    .copy_from_slice(password_bytes);
            },
            Authentication::None => return Err(SocksError::UnknownAuthMethod),
        };
        Ok(())
    }

    fn prepare_recv_password_auth(&mut self) {
        self.ptr = 0;
        self.len = 2;
    }

    /// Writes a SOCKS5 domain-type target (address type 0x03) plus its port into the request buffer.
    fn write_domain_request(&mut self, domain: &[u8], port: u16) -> Result<()> {
        if domain.is_empty() {
            return Err(SocksError::InvalidTargetAddress("domain name is empty"));
        }
        *self.buf.get_mut(3).ok_or(SocksError::InvalidAmountOfBytesRead)? = 0x03;
        let len = domain.len();
        *self.buf.get_mut(4).ok_or(SocksError::InvalidAmountOfBytesRead)? =
            u8::try_from(len).map_err(|_| SocksError::InvalidTargetAddress("domain name is too long"))?;
        self.buf
            .get_mut(5..len.saturating_add(5))
            .ok_or(SocksError::InvalidAmountOfBytesRead)?
            .copy_from_slice(domain);
        self.buf
            .get_mut(len.saturating_add(5)..len.saturating_add(7))
            .ok_or(SocksError::InvalidAmountOfBytesRead)?
            .copy_from_slice(&port.to_be_bytes());
        self.len = len.saturating_add(7);
        Ok(())
    }

    fn prepare_send_request(&mut self, command: Command, address: &Multiaddr) -> Result<()> {
        self.ptr = 0;
        self.buf
            .get_mut(..3)
            .ok_or(SocksError::InvalidAmountOfBytesRead)?
            .copy_from_slice(&[0x05, command as u8, 0x00]);
        let mut addr_iter = address.iter();
        let part1 = addr_iter
            .next()
            .ok_or(SocksError::InvalidTargetAddress("Address contained no components"))?;

        let part2 = addr_iter.next();

        match (part1, part2) {
            (Protocol::Ip4(ip), Some(Protocol::Tcp(port))) => {
                if addr_iter.next().is_some() {
                    return Err(SocksError::AddressTypeNotSupported);
                }
                *self.buf.get_mut(3).ok_or(SocksError::InvalidAmountOfBytesRead)? = 0x01;
                self.buf
                    .get_mut(4..8)
                    .ok_or(SocksError::InvalidAmountOfBytesRead)?
                    .copy_from_slice(&ip.octets());
                self.buf
                    .get_mut(8..10)
                    .ok_or(SocksError::InvalidAmountOfBytesRead)?
                    .copy_from_slice(&port.to_be_bytes());
                self.len = 10;
            },
            (Protocol::Ip6(ip), Some(Protocol::Tcp(port))) => {
                if addr_iter.next().is_some() {
                    return Err(SocksError::AddressTypeNotSupported);
                }
                *self.buf.get_mut(3).ok_or(SocksError::InvalidAmountOfBytesRead)? = 0x04;
                self.buf
                    .get_mut(4..20)
                    .ok_or(SocksError::InvalidAmountOfBytesRead)?
                    .copy_from_slice(&ip.octets());
                self.buf
                    .get_mut(20..22)
                    .ok_or(SocksError::InvalidAmountOfBytesRead)?
                    .copy_from_slice(&port.to_be_bytes());
                self.len = 22;
            },
            (Protocol::Dns(domain), Some(Protocol::Tcp(port))) |
            (Protocol::Dns4(domain), Some(Protocol::Tcp(port))) |
            (Protocol::Dns6(domain), Some(Protocol::Tcp(port))) => {
                if addr_iter.next().is_some() {
                    return Err(SocksError::AddressTypeNotSupported);
                }
                self.write_domain_request(domain.as_bytes(), port)?;
            },
            // Special case for Tor resolve: a zero port
            (Protocol::Dns(domain), None) | (Protocol::Dns4(domain), None) | (Protocol::Dns6(domain), None) => {
                self.write_domain_request(domain.as_bytes(), 0)?;
            },
            (p @ Protocol::Onion(_, _), None) => {
                let (domain, port) = Self::extract_onion_address(&p)?;
                self.write_domain_request(domain.as_bytes(), port)?;
            },
            (Protocol::Onion3(addr), None) => {
                let domain = format!("{}.onion", BASE32.encode(addr.hash()));
                self.write_domain_request(domain.as_bytes(), addr.port())?;
            },
            _ => return Err(SocksError::AddressTypeNotSupported),
        }
        Ok(())
    }

    fn extract_onion_address(p: &Protocol<'_>) -> Result<(String, u16)> {
        let onion_addr = p.to_string();
        let mut parts = onion_addr.split('/').nth(2).expect("already checked").split(':');
        let domain = format!("{}.onion", parts.next().expect("already checked"),);
        let port = parts
            .next()
            .expect("already checked")
            .parse::<u16>()
            .map_err(|_| SocksError::InvalidTargetAddress("Invalid onion address port"))?;
        Ok((domain, port))
    }

    fn prepare_recv_reply(&mut self) {
        self.ptr = 0;
        self.len = 4;
    }

    async fn write(&mut self) -> Result<()> {
        self.socket
            .write_all(
                self.buf
                    .get(self.ptr..self.len)
                    .ok_or(SocksError::InvalidAmountOfBytesRead)?,
            )
            .await
            .map_err(Into::into)
    }

    async fn read(&mut self) -> Result<usize> {
        self.socket
            .read_exact(
                self.buf
                    .get_mut(self.ptr..self.len)
                    .ok_or(SocksError::InvalidAmountOfBytesRead)?,
            )
            .await?;
        Ok(self.len.saturating_sub(self.ptr))
    }
}

#[cfg(test)]
mod test {
    use tokio::io::duplex;

    use super::*;

    #[test]
    fn prepare_send_request_supports_dns_dns4_dns6_and_rejects_extra_components() {
        for addr_str in [
            "/dns/tari.com/tcp/443",
            "/dns4/tari.com/tcp/443",
            "/dns6/tari.com/tcp/443",
        ] {
            let (sock, _peer) = duplex(64);
            let mut proto = SocksProtocol::new(sock);
            let addr: Multiaddr = addr_str.parse().unwrap();
            proto.prepare_send_request(Command::Connect, &addr).unwrap();
            assert_eq!(proto.buf.get(..5), Some(&[0x05, 0x01, 0x00, 0x03, 8u8][..]));
            assert_eq!(proto.buf.get(5..13), Some(&b"tari.com"[..]));
            assert_eq!(proto.buf.get(13..15), Some(&443u16.to_be_bytes()[..]));
        }

        for invalid in [
            "/ip4/1.2.3.4/tcp/443/http",
            "/dns4/tari.com/tcp/443/http",
            "/dnsaddr/tari.com/tcp/443",
        ] {
            let (sock, _peer) = duplex(64);
            let mut proto = SocksProtocol::new(sock);
            let addr: Multiaddr = invalid.parse().unwrap();
            assert!(matches!(
                proto.prepare_send_request(Command::Connect, &addr),
                Err(SocksError::AddressTypeNotSupported)
            ));
        }
    }

    #[tokio::test]
    async fn unsolicited_password_method_when_no_auth_configured_errors_without_panicking() {
        let (client_io, mut proxy_io) = duplex(64);
        let server = tokio::spawn(async move {
            let mut greeting = [0u8; 3];
            proxy_io.read_exact(&mut greeting).await.unwrap();
            assert_eq!(greeting, [0x05, 0x01, 0x00]);
            proxy_io.write_all(&[0x05, 0x02]).await.unwrap();
        });

        let client = Socks5Client::new(client_io);
        let addr: Multiaddr = "/ip4/1.2.3.4/tcp/443".parse().unwrap();
        let err = client.connect(&addr).await.expect_err("must reject unsolicited 0x02");
        assert!(
            matches!(err, SocksError::UnknownAuthMethod),
            "unexpected error: {err:?}"
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn password_auth_offers_only_password_method_and_requires_matching_reply() {
        let (client_io, mut proxy_io) = duplex(64);
        let server = tokio::spawn(async move {
            let mut greeting = [0u8; 3];
            proxy_io.read_exact(&mut greeting).await.unwrap();
            assert_eq!(greeting, [0x05, 0x01, 0x02]);
            // Proxy replies with NO AUTH (0x00) instead of the requested 0x02 method
            proxy_io.write_all(&[0x05, 0x00]).await.unwrap();
        });

        let mut client = Socks5Client::new(client_io);
        client
            .with_authentication(Authentication::Password {
                username: "alice".to_string(),
                password: "secret".to_string(),
            })
            .unwrap();
        let addr: Multiaddr = "/ip4/1.2.3.4/tcp/443".parse().unwrap();
        let err = client
            .connect(&addr)
            .await
            .expect_err("must reject mismatched 0x00 reply");
        assert!(
            matches!(err, SocksError::UnknownAuthMethod),
            "unexpected error: {err:?}"
        );
        server.await.unwrap();

        // When proxy selects 0x02, full RFC 1929 subnegotiation and CONNECT succeed
        let (client_io, mut proxy_io) = duplex(128);
        let server = tokio::spawn(async move {
            let mut greeting = [0u8; 3];
            proxy_io.read_exact(&mut greeting).await.unwrap();
            assert_eq!(greeting, [0x05, 0x01, 0x02]);
            proxy_io.write_all(&[0x05, 0x02]).await.unwrap();

            let mut auth_req = [0u8; 14];
            proxy_io.read_exact(&mut auth_req).await.unwrap();
            assert_eq!(&auth_req, b"\x01\x05alice\x06secret");
            proxy_io.write_all(&[0x01, 0x00]).await.unwrap();

            let mut connect_req = [0u8; 10];
            proxy_io.read_exact(&mut connect_req).await.unwrap();
            assert_eq!(connect_req, [0x05, 0x01, 0x00, 0x01, 1, 2, 3, 4, 0x01, 0xbb]);
            proxy_io
                .write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0x1f, 0x90])
                .await
                .unwrap();
        });

        let mut client = Socks5Client::new(client_io);
        client
            .with_authentication(Authentication::Password {
                username: "alice".to_string(),
                password: "secret".to_string(),
            })
            .unwrap();
        let (_sock, bound_addr) = client.connect(&addr).await.unwrap();
        assert_eq!(bound_addr, "/ip4/127.0.0.1/tcp/8080".parse::<Multiaddr>().unwrap());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn tor_resolve_empty_multiaddr_and_empty_domain_return_errors() {
        let (client_io, _proxy_io) = duplex(64);
        let mut client = Socks5Client::new(client_io);
        let err = client.tor_resolve(&Multiaddr::empty()).await.unwrap_err();
        assert!(matches!(err, SocksError::InvalidTargetAddress(_)), "{err:?}");

        let (sock, _peer) = duplex(64);
        let mut proto = SocksProtocol::new(sock);
        let empty_dns = Multiaddr::from(Protocol::Dns(Cow::Borrowed("")));
        let err = proto.prepare_send_request(Command::TorResolve, &empty_dns).unwrap_err();
        assert!(matches!(err, SocksError::InvalidTargetAddress(_)), "{err:?}");

        // Proxy returning a 0-length domain in a reply (ATYP=0x03, LEN=0x00) must be rejected
        let (client_io, mut proxy_io) = duplex(64);
        tokio::spawn(async move {
            let mut greeting = [0u8; 3];
            proxy_io.read_exact(&mut greeting).await.unwrap();
            proxy_io.write_all(&[0x05, 0x00]).await.unwrap();
            let mut req = [0u8; 10];
            proxy_io.read_exact(&mut req).await.unwrap();
            proxy_io
                .write_all(&[0x05, 0x00, 0x00, 0x03, 0x00, 0x01, 0xbb])
                .await
                .unwrap();
        });
        let client = Socks5Client::new(client_io);
        let addr: Multiaddr = "/ip4/1.2.3.4/tcp/443".parse().unwrap();
        let err = client.connect(&addr).await.expect_err("must reject empty reply domain");
        assert!(matches!(err, SocksError::InvalidTargetAddress(_)), "{err:?}");
    }
}
