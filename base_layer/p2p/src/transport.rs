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
use std::{num::NonZeroU16, sync::Arc};

use serde::{Deserialize, Serialize};
use tari_common::configuration::MultiaddrList;
use tari_comms::{
    multiaddr::{Multiaddr, Protocol},
    socks,
    tor::{self, TorIdentity},
    transports::{SocksConfig, predicate::FalsePredicate},
    types::TransportProtocol,
    utils::multiaddr::multiaddr_to_socketaddr,
};

use crate::{SocksAuthentication, TorControlAuthentication, initialization::CommsInitializationError};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct TransportConfig {
    #[serde(rename = "type")]
    pub transport_type: TransportType,
    pub tcp: TcpTransportConfig,
    pub tor: TorTransportConfig,
    pub socks: Socks5TransportConfig,
    pub memory: MemoryTransportConfig,
}

impl TransportConfig {
    pub fn new_memory(config: MemoryTransportConfig) -> Self {
        Self {
            transport_type: TransportType::Memory,
            memory: config,
            ..Default::default()
        }
    }

    pub fn new_tcp(config: TcpTransportConfig) -> Self {
        Self {
            transport_type: TransportType::Tcp,
            tcp: config,
            ..Default::default()
        }
    }

    pub fn new_tor(config: TorTransportConfig) -> Self {
        Self {
            transport_type: TransportType::Tor,
            tor: config,
            ..Default::default()
        }
    }

    pub fn new_socks5(forward_address: Multiaddr, config: Socks5TransportConfig) -> Self {
        Self {
            transport_type: TransportType::Socks5,
            socks: config,
            tcp: TcpTransportConfig {
                listener_address: forward_address,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    pub fn is_tor(&self) -> bool {
        self.transport_type.uses_tor_hidden_service()
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum TransportType {
    /// Memory transport. Supports a single address type in the form '/memory/x' and can only communicate in-process.
    Memory,
    /// Use only TCP peer addresses when selecting peers and dial addresses.
    Tcp,
    /// Use only Tor onion peer addresses when selecting peers and dial addresses.
    Tor,
    /// Enables both Tor and TCP peer addresses, preferring Tor when selecting dial addresses.
    TorTcp,
    /// Enables both TCP and Tor peer addresses, preferring TCP when selecting dial addresses.
    #[default]
    TcpTor,
    /// Use a SOCKS5 proxy transport. This transport allows any addresses supported by the proxy.
    Socks5,
}

impl TransportType {
    pub fn uses_tor_hidden_service(&self) -> bool {
        matches!(self, TransportType::Tor | TransportType::TorTcp | TransportType::TcpTor)
    }

    pub fn get_supported_protocols(&self) -> Vec<TransportProtocol> {
        match self {
            TransportType::Memory => vec![TransportProtocol::Memory],
            TransportType::Tcp => vec![TransportProtocol::Ipv4, TransportProtocol::Ipv6],
            TransportType::Tor => vec![TransportProtocol::Onion],
            TransportType::TorTcp => vec![
                TransportProtocol::Onion,
                TransportProtocol::Ipv4,
                TransportProtocol::Ipv6,
            ],
            TransportType::TcpTor => vec![
                TransportProtocol::Ipv4,
                TransportProtocol::Ipv6,
                TransportProtocol::Onion,
            ],
            TransportType::Socks5 => vec![
                TransportProtocol::Onion,
                TransportProtocol::Ipv4,
                TransportProtocol::Ipv6,
            ],
        }
    }
}

#[cfg(test)]
mod test {
    use super::{TransportProtocol, TransportType};

    #[test]
    fn tcp_tor_is_the_default_peer_transport_mode() {
        assert_eq!(TransportType::default(), TransportType::TcpTor);
    }

    #[test]
    fn transport_modes_expose_expected_protocol_availability_and_order() {
        assert_eq!(TransportType::Tor.get_supported_protocols(), vec![
            TransportProtocol::Onion
        ]);
        assert_eq!(TransportType::Tcp.get_supported_protocols(), vec![
            TransportProtocol::Ipv4,
            TransportProtocol::Ipv6
        ]);
        assert_eq!(TransportType::TorTcp.get_supported_protocols(), vec![
            TransportProtocol::Onion,
            TransportProtocol::Ipv4,
            TransportProtocol::Ipv6
        ]);
        assert_eq!(TransportType::TcpTor.get_supported_protocols(), vec![
            TransportProtocol::Ipv4,
            TransportProtocol::Ipv6,
            TransportProtocol::Onion
        ]);
    }

    #[test]
    fn hidden_service_modes_are_tor_backed() {
        assert!(TransportType::Tor.uses_tor_hidden_service());
        assert!(TransportType::TorTcp.uses_tor_hidden_service());
        assert!(TransportType::TcpTor.uses_tor_hidden_service());
        assert!(!TransportType::Tcp.uses_tor_hidden_service());
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TcpTransportConfig {
    /// Socket to bind the TCP listener
    pub listener_address: Multiaddr,
    /// Optional socket address of the tor SOCKS proxy, enabling the node to communicate with Tor nodes
    pub tor_socks_address: Option<Multiaddr>,
    /// Optional tor SOCKS proxy authentication
    pub tor_socks_auth: SocksAuthentication,
}

impl Default for TcpTransportConfig {
    fn default() -> Self {
        Self {
            listener_address: "/ip4/0.0.0.0/tcp/18189".parse().unwrap(),
            tor_socks_address: None,
            tor_socks_auth: SocksAuthentication::None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TorTransportConfig {
    /// The address of the control server
    pub control_address: Multiaddr,
    /// SOCKS proxy auth
    pub socks_auth: SocksAuthentication,
    /// Use this socks address instead of getting it from the tor proxy.
    pub socks_address_override: Option<Multiaddr>,
    pub control_auth: TorControlAuthentication,
    pub onion_port: NonZeroU16,
    /// When these peer addresses are encountered when dialing another peer, the tor proxy is bypassed and the
    /// connection is made directly over TCP. /ip4, /ip6, /dns, /dns4 and /dns6 are supported.
    pub proxy_bypass_addresses: MultiaddrList,
    /// When set to true, outbound TCP connections bypass the tor proxy. Defaults to 'true' for better network
    /// performance for TCP nodes; set it to 'false' for better privacy.
    pub proxy_bypass_for_outbound_tcp: bool,
    /// If set, instructs tor to forward traffic the provided address. Otherwise, an OS-assigned port on 127.0.0.1
    /// is used.
    pub forward_address: Option<Multiaddr>,
    /// If set, the listener will bind to this address instead of the forward_address.
    pub listener_address_override: Option<Multiaddr>,
    /// The tor identity to use to create the hidden service. If None, a new one will be generated.
    #[serde(skip)]
    pub identity: Option<TorIdentity>,
    /// Allow a `control_address` that is not loopback or a unix socket (logged as a warning at startup). The control
    /// protocol is plaintext and `ADD_ONION` carries the onion private key; set to false to refuse such addresses.
    /// Defaults to true so setups with Tor in a separate container keep working.
    #[serde(default = "default_allow_non_loopback_control_address")]
    pub allow_non_loopback_control_address: bool,
}

impl TorTransportConfig {
    /// Returns a [self::tor::PortMapping] struct that maps the [onion_port] to an address that is listening for
    /// traffic. If [forward_address] is set, that address is used, otherwise 127.0.0.1:[onion_port] is used.
    ///
    /// [onion_port]: TorTransportConfig::onion_port
    /// [forward_address]: TorTransportConfig::forward_address
    pub fn to_port_mapping(&self) -> Result<tor::PortMapping, CommsInitializationError> {
        let forward_addr = self
            .forward_address
            .as_ref()
            .map(multiaddr_to_socketaddr)
            .transpose()
            .map_err(CommsInitializationError::InvalidTorForwardAddress)?
            .unwrap_or_else(|| ([127, 0, 0, 1], 0).into());

        Ok(tor::PortMapping::new(self.onion_port.get(), forward_addr))
    }

    pub fn to_control_auth(&self) -> Result<tor::Authentication, CommsInitializationError> {
        self.control_auth
            .clone()
            .make_tor_auth()
            .map_err(CommsInitializationError::InvalidTorControlAuth)
    }

    pub fn to_socks_auth(&self) -> socks::Authentication {
        self.socks_auth.clone().into()
    }
}

impl Default for TorTransportConfig {
    fn default() -> Self {
        Self {
            control_address: "/ip4/127.0.0.1/tcp/9051".parse().unwrap(),
            socks_auth: SocksAuthentication::None,
            socks_address_override: None,
            control_auth: TorControlAuthentication::Auto,
            onion_port: NonZeroU16::new(18141).unwrap(),
            proxy_bypass_addresses: MultiaddrList::new(),
            proxy_bypass_for_outbound_tcp: true,
            forward_address: None,
            listener_address_override: None,
            identity: None,
            allow_non_loopback_control_address: default_allow_non_loopback_control_address(),
        }
    }
}

fn default_allow_non_loopback_control_address() -> bool {
    true
}

/// True for `/ip4/127.0.0.0/8/tcp/*`, `/ip6/::1/tcp/*` and `/unix/*`. DNS names, `localhost` included, are not
/// loopback: their resolution is not under the node's control, and operators can write the literal IP.
pub(crate) fn is_loopback_control_address(addr: &Multiaddr) -> bool {
    let mut iter = addr.iter();
    match (iter.next(), iter.next(), iter.next()) {
        (Some(Protocol::Ip4(ip)), Some(Protocol::Tcp(_)), None) => ip.is_loopback(),
        (Some(Protocol::Ip6(ip)), Some(Protocol::Tcp(_)), None) => ip.is_loopback(),
        (Some(Protocol::Unix(_)), None, None) => true,
        _ => false,
    }
}

#[cfg(test)]
mod control_address_test {
    use super::*;

    fn is_loopback(addr: &str) -> bool {
        is_loopback_control_address(&addr.parse().unwrap())
    }

    #[test]
    fn loopback_control_address_forms() {
        assert!(is_loopback("/ip4/127.0.0.1/tcp/9051"));
        assert!(is_loopback("/ip4/127.10.0.1/tcp/9051"));
        assert!(is_loopback("/ip6/::1/tcp/9051"));
        assert!(!is_loopback("/ip4/10.0.0.5/tcp/9051"));
        assert!(!is_loopback("/ip6/fe80::1/tcp/9051"));
        assert!(!is_loopback("/dns4/localhost/tcp/9051"));
        assert!(!is_loopback("/ip4/127.0.0.1/udp/9051"));
    }

    #[test]
    fn non_loopback_control_address_is_allowed_when_the_key_is_absent() {
        let toml = toml::to_string(&TorTransportConfig::default()).unwrap();
        let toml: String = toml
            .lines()
            .filter(|line| !line.starts_with("allow_non_loopback_control_address"))
            .map(|line| format!("{line}\n"))
            .collect();
        let config: TorTransportConfig = toml::from_str(&toml).unwrap();
        assert!(config.allow_non_loopback_control_address);
    }

    #[test]
    fn unix_socket_control_address_is_loopback() {
        assert!(is_loopback("/unix/run%2Ftor%2Fcontrol"));
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Socks5TransportConfig {
    pub proxy_address: Multiaddr,
    pub auth: SocksAuthentication,
}

impl From<Socks5TransportConfig> for SocksConfig {
    fn from(config: Socks5TransportConfig) -> Self {
        Self {
            proxy_address: config.proxy_address,
            authentication: config.auth.into(),
            proxy_bypass_predicate: Arc::new(FalsePredicate::new()),
        }
    }
}

impl Default for Socks5TransportConfig {
    fn default() -> Self {
        Self {
            proxy_address: "/ip4/127.0.0.1/tcp/8080".parse().unwrap(),
            auth: SocksAuthentication::None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryTransportConfig {
    pub listener_address: Multiaddr,
}

impl Default for MemoryTransportConfig {
    fn default() -> Self {
        Self {
            listener_address: "/memory/0".parse().unwrap(),
        }
    }
}
