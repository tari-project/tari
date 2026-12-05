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

use std::io;

use multiaddr::Multiaddr;
use tokio::net::TcpStream;

use super::Transport;
use crate::{
    net_address::DialAddressPolicy,
    transports::{SocksConfig, SocksTransport, TcpTransport, dns::TorDnsResolver, predicate::is_onion_address},
    types::TransportProtocol,
    utils::network::supports_ipv6,
};

/// Transport implementation for TCP with Tor support
#[derive(Clone)]
pub struct TcpWithTorTransport {
    socks_transport: Option<SocksTransport>,
    tcp_transport: TcpTransport,
    supported_protocols: Vec<TransportProtocol>,
}

impl Default for TcpWithTorTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl TcpWithTorTransport {
    /// Sets the SOCKS address to the Tor proxy to use for onion and DNS address resolution
    pub fn set_tor_socks_proxy(&mut self, socks_config: SocksConfig) -> &mut Self {
        self.socks_transport = Some(SocksTransport::new(socks_config.clone()));
        // Resolve DNS using the tor proxy
        self.tcp_transport.set_dns_resolver(TorDnsResolver::new(socks_config));
        if !self.supported_protocols.contains(&TransportProtocol::Onion) {
            self.supported_protocols.push(TransportProtocol::Onion);
        }
        self
    }

    /// Create a new TcpTransport with the Tor socks proxy enabled
    pub fn with_tor_socks_proxy(socks_config: SocksConfig) -> Self {
        let mut transport = Self::new();
        transport.set_tor_socks_proxy(socks_config);
        transport
    }

    /// Create a new TcpTransport
    pub fn new() -> Self {
        let mut supported_protocols = vec![TransportProtocol::Ipv4];
        if supports_ipv6() {
            supported_protocols.push(TransportProtocol::Ipv6);
        }
        Self {
            socks_transport: None,
            tcp_transport: TcpTransport::new(),
            supported_protocols,
        }
    }

    pub fn tcp_transport_mut(&mut self) -> &mut TcpTransport {
        &mut self.tcp_transport
    }

    pub fn set_supported_protocols(&mut self, supported_protocols: Vec<TransportProtocol>) -> &mut Self {
        self.supported_protocols = supported_protocols;
        self
    }
}

#[crate::async_trait]
impl Transport for TcpWithTorTransport {
    type Error = io::Error;
    type Listener = <TcpTransport as Transport>::Listener;
    type Output = TcpStream;

    async fn listen(&self, addr: &Multiaddr) -> Result<(Self::Listener, Multiaddr), Self::Error> {
        self.tcp_transport.listen(addr).await
    }

    async fn dial(&self, addr: &Multiaddr) -> Result<Self::Output, Self::Error> {
        if addr.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Invalid address '{addr}'"),
            ));
        }

        if is_onion_address(addr) {
            match self.socks_transport {
                Some(ref transport) => {
                    let socket = transport.dial(addr).await?;
                    Ok(socket)
                },
                None => Err(io::Error::other(
                    "Tor SOCKS proxy is not set for TCP transport. Cannot dial peer with onion addresses.".to_owned(),
                )),
            }
        } else {
            let socket = self.tcp_transport.dial(addr).await?;
            Ok(socket)
        }
    }

    async fn dial_with_policy(
        &self,
        addr: &Multiaddr,
        policy: &DialAddressPolicy,
    ) -> Result<Self::Output, Self::Error> {
        if addr.is_empty() || is_onion_address(addr) {
            return self.dial(addr).await;
        }
        // DNS names are resolved locally (through the Tor resolver if set) and connected to directly
        self.tcp_transport.dial_with_policy(addr, policy).await
    }

    fn supported_protocols(&self) -> Vec<TransportProtocol> {
        self.supported_protocols.clone()
    }
}

#[cfg(test)]
mod test {
    use std::sync::Arc;

    use super::*;
    use crate::{socks::Authentication, transports::predicate::FalsePredicate};

    #[test]
    fn default_and_with_tor_socks_proxy_advertise_tcp_and_onion_protocols() {
        let default_transport = TcpWithTorTransport::default();
        assert!(
            default_transport
                .supported_protocols()
                .contains(&TransportProtocol::Ipv4),
            "default TcpWithTorTransport must advertise IPv4: {:?}",
            default_transport.supported_protocols()
        );

        let tor_transport = TcpWithTorTransport::with_tor_socks_proxy(SocksConfig {
            proxy_address: "/ip4/127.0.0.1/tcp/9050".parse().unwrap(),
            authentication: Authentication::None,
            proxy_bypass_predicate: Arc::new(FalsePredicate::new()),
        });
        let protocols = tor_transport.supported_protocols();
        assert!(
            protocols.contains(&TransportProtocol::Ipv4),
            "with_tor_socks_proxy must advertise IPv4: {protocols:?}"
        );
        assert!(
            protocols.contains(&TransportProtocol::Onion),
            "with_tor_socks_proxy must advertise Onion: {protocols:?}"
        );
        if supports_ipv6() {
            assert!(
                protocols.contains(&TransportProtocol::Ipv6),
                "with_tor_socks_proxy must advertise IPv6 when host supports IPv6: {protocols:?}"
            );
        }
    }
}
