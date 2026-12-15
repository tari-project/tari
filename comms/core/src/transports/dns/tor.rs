//  Copyright 2020, The Tari Project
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

use std::{io, net::SocketAddr};

use futures::future::BoxFuture;
use log::*;

use super::{DnsResolver, DnsResolverError};
use crate::{
    multiaddr::{Multiaddr, Protocol},
    socks::Socks5Client,
    transports::{SocksConfig, SocksTransport, TcpTransport, Transport, dns::common},
};

const LOG_TARGET: &str = "comms::dns::tor_resolver";

/// Resolves DNS addresses using the tor proxy
#[derive(Clone)]
pub struct TorDnsResolver {
    socks_config: SocksConfig,
}

type TcpSocks5Client = Socks5Client<<TcpTransport as Transport>::Output>;

impl TorDnsResolver {
    pub fn new(socks_config: SocksConfig) -> Self {
        Self { socks_config }
    }

    pub async fn connect(self) -> Result<TcpSocks5Client, DnsResolverError> {
        let mut client = connect_inner(&self.socks_config.proxy_address)
            .await
            .map_err(DnsResolverError::ProxyConnectFailed)?;
        client.with_authentication(self.socks_config.authentication)?;
        Ok(client)
    }
}

async fn connect_inner(addr: &Multiaddr) -> io::Result<TcpSocks5Client> {
    let socket = SocksTransport::create_socks_tcp_transport().dial(addr).await?;
    Ok(Socks5Client::new(socket))
}

impl DnsResolver for TorDnsResolver {
    fn resolve(&self, addr: Multiaddr) -> BoxFuture<'static, Result<SocketAddr, DnsResolverError>> {
        let resolver = self.clone();
        Box::pin(async move {
            #[derive(Clone, Copy)]
            enum ExpectedFamily {
                Any,
                Ipv4,
                Ipv6,
            }

            let expected_family = match common::extract_protocols(&addr)? {
                (Protocol::Ip4(host), Protocol::Tcp(port)) => return Ok((host, port).into()),
                (Protocol::Ip6(host), Protocol::Tcp(port)) => return Ok((host, port).into()),
                (Protocol::Dns(_), Protocol::Tcp(_)) => ExpectedFamily::Any,
                (Protocol::Dns4(_), Protocol::Tcp(_)) => ExpectedFamily::Ipv4,
                (Protocol::Dns6(_), Protocol::Tcp(_)) => ExpectedFamily::Ipv6,
                (_, Protocol::Tcp(_)) => return Err(DnsResolverError::UnsupportedAddress(addr)),
                _ => return Err(DnsResolverError::ExpectedTcpIpAddress(addr)),
            };

            let mut client = resolver.connect().await?;
            debug!(target: LOG_TARGET, "Resolving address `{addr}` using tor" );
            let resolved_address = match client.tor_resolve(&addr).await {
                Ok(address) => address,
                Err(err) => {
                    error!(target: LOG_TARGET, "Error resolving address: {err}");
                    return Err(err.into());
                },
            };
            debug!(target: LOG_TARGET, "Resolved address `{resolved_address}` using tor");
            let sock_addr = common::convert_tcpip_multiaddr_to_socketaddr(&resolved_address)?;
            let matches_family = match expected_family {
                ExpectedFamily::Any => true,
                ExpectedFamily::Ipv4 => sock_addr.is_ipv4(),
                ExpectedFamily::Ipv6 => sock_addr.is_ipv6(),
            };
            if matches_family {
                Ok(sock_addr)
            } else {
                Err(DnsResolverError::DnsAddressNotFound)
            }
        })
    }
}

#[cfg(test)]
mod test {
    use std::sync::Arc;

    use super::*;
    use crate::transports::predicate::FalsePredicate;

    // This only works when a tor proxy is running
    #[ignore]
    #[tokio::test]
    async fn resolve() {
        let resolver = TorDnsResolver::new(SocksConfig {
            proxy_address: "/ip4/127.0.0.1/tcp/9050".parse().unwrap(),
            authentication: Default::default(),
            proxy_bypass_predicate: Arc::new(FalsePredicate::new()),
        });

        let addr = resolver
            .resolve("/dns4/tari.com/tcp/443".parse().unwrap())
            .await
            .unwrap();
        assert_eq!(addr.port(), 443);

        let addr = resolver
            .resolve("/dns/tari.com/tcp/443".parse().unwrap())
            .await
            .unwrap();
        assert_eq!(addr.port(), 443);
    }

    #[tokio::test]
    async fn resolves_dns4_and_dns6_via_proxy_and_rejects_malformed_or_wrong_family() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };

        use crate::utils::multiaddr::socketaddr_to_multiaddr;

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let proxy_addr = socketaddr_to_multiaddr(&listener.local_addr().unwrap());
        let accepted = Arc::new(AtomicUsize::new(0));
        let accepted_clone = Arc::clone(&accepted);

        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                accepted_clone.fetch_add(1, Ordering::SeqCst);
                let mut greeting = [0u8; 3];
                if stream.read_exact(&mut greeting).await.is_err() {
                    continue;
                }
                stream.write_all(&[0x05, 0x00]).await.unwrap();

                let mut header = [0u8; 5];
                stream.read_exact(&mut header).await.unwrap();
                assert_eq!(header.get(..4), Some(&[0x05, 0xf0, 0x00, 0x03][..]));
                let domain_len = usize::from(*header.get(4).unwrap());
                let mut rest = vec![0u8; domain_len.saturating_add(2)];
                stream.read_exact(&mut rest).await.unwrap();

                // Reply with an IPv6 address [2001:db8::1]:0
                let ipv6: std::net::Ipv6Addr = "2001:db8::1".parse().unwrap();
                let mut reply = vec![0x05, 0x00, 0x00, 0x04];
                reply.extend_from_slice(&ipv6.octets());
                reply.extend_from_slice(&0u16.to_be_bytes());
                stream.write_all(&reply).await.unwrap();
            }
        });

        let resolver = TorDnsResolver::new(SocksConfig {
            proxy_address: proxy_addr,
            authentication: Default::default(),
            proxy_bypass_predicate: Arc::new(FalsePredicate::new()),
        });

        // Malformed addresses must fail locally without dialing the SOCKS proxy
        for malformed in ["/dns4/example.com", "/dns4/example.com/tcp/443/http"] {
            let err = resolver.resolve(malformed.parse().unwrap()).await.unwrap_err();
            assert!(matches!(err, DnsResolverError::InvalidAddress { .. }), "{err:?}");
        }
        assert_eq!(accepted.load(Ordering::SeqCst), 0);

        // /dns6 resolves through Tor to the IPv6 address with the original TCP port preserved
        let resolved_v6 = resolver
            .resolve("/dns6/example.com/tcp/443".parse().unwrap())
            .await
            .unwrap();
        assert_eq!(resolved_v6, "[2001:db8::1]:443".parse().unwrap());

        // /dns4 must reject an IPv6 answer from the proxy
        let wrong_family = resolver
            .resolve("/dns4/example.com/tcp/443".parse().unwrap())
            .await
            .unwrap_err();
        assert!(
            matches!(wrong_family, DnsResolverError::DnsAddressNotFound),
            "{wrong_family:?}"
        );
    }
}
