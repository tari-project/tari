// Copyright 2020. The Tari Project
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

use std::fmt::{Display, Error, Formatter};

use randomx_rs::RandomXFlag;
use tari_common_types::chain_metadata::ChainMetadata;

use crate::base_node::{
    state_machine_service::states::{
        BlockSync,
        DecideNextSync,
        HeaderSyncState,
        HorizonStateSync,
        Listening,
        Shutdown,
        Starting,
        Waiting,
    },
    sync::{AttemptSyncResult, HorizonSyncInfo, SyncPeer},
};

#[derive(Debug)]
pub enum BaseNodeState {
    Starting(Starting),
    HeaderSync(HeaderSyncState),
    DecideNextSync(DecideNextSync),
    HorizonStateSync(HorizonStateSync),
    BlockSync(BlockSync),
    // The best network chain metadata
    Listening(Listening, bool),
    // We're in a paused state, and will return to Listening after a timeout
    Waiting(Waiting),
    Shutdown(Shutdown),
}

#[derive(Debug, Clone, PartialEq)]
pub enum StateEvent {
    Initialized(bool), // Initialized with or without network silence
    HeadersSynchronized(SyncPeer, AttemptSyncResult),
    HeaderSyncFailed(String),
    ProceedToHorizonSync(Vec<SyncPeer>),
    ProceedToBlockSync(Vec<SyncPeer>),
    HorizonStateSynchronized,
    HorizonStateSyncFailure(String),
    BlocksSynchronized,
    BlockSyncFailed,
    FallenBehind(SyncStatus),
    NetworkSilence,
    FatalError(String),
    Continue,
    UserQuit,
}

impl<E: std::error::Error> From<E> for StateEvent {
    fn from(err: E) -> Self {
        Self::FatalError(err.to_string())
    }
}

/// Some state transition functions must return `SyncStatus`. The sync status indicates how far behind the network's
/// blockchain the local node is. It can either be very far behind (`LaggingBehindHorizon`), in which case we will just
/// synchronise against the pruning horizon; we're somewhat behind (`Lagging`) and need to download the missing
/// blocks to catch up, or we are `UpToDate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncStatus {
    // We are behind the chain tip.
    Lagging {
        local: ChainMetadata,
        network: ChainMetadata,
        sync_peers: Vec<SyncPeer>,
    },
    // There is a stronger chain but we are less the `blocks_before_considered_lagging` blocks behind it.
    BehindButNotYetLagging {
        local: ChainMetadata,
        network: ChainMetadata,
        sync_peers: Vec<SyncPeer>,
    },
    UpToDate,
    SyncNotPossible {
        peers: Vec<SyncPeer>,
    },
}

impl SyncStatus {
    pub fn is_lagging(&self) -> bool {
        matches!(self, SyncStatus::Lagging { .. })
    }

    pub fn is_sync_not_possible(&self) -> bool {
        matches!(self, SyncStatus::SyncNotPossible { .. })
    }

    pub fn is_up_to_date(&self) -> bool {
        matches!(self, SyncStatus::UpToDate)
    }
}

impl Display for SyncStatus {
    fn fmt(&self, f: &mut Formatter<'_>) -> Result<(), Error> {
        use SyncStatus::{Lagging, UpToDate};
        match self {
            Lagging {
                network, sync_peers, ..
            } => write!(
                f,
                "Lagging behind {} peers (#{}, Difficulty: {})",
                sync_peers.len(),
                network.best_block_height(),
                network.accumulated_difficulty(),
            ),
            UpToDate => f.write_str("UpToDate"),
            SyncStatus::BehindButNotYetLagging { .. } => f.write_str("Behind but not yet lagging"),
            SyncStatus::SyncNotPossible { .. } => {
                f.write_str("Behind but we cannot sync as we have no viable peers to sync to")
            },
        }
    }
}

impl Display for StateEvent {
    fn fmt(&self, f: &mut Formatter<'_>) -> Result<(), Error> {
        #[allow(clippy::enum_glob_use)]
        use StateEvent::*;
        match self {
            Initialized(..) => write!(f, "Initialized"),
            BlocksSynchronized => write!(f, "Synchronised Blocks"),
            HeadersSynchronized(peer, result) => write!(f, "Headers Synchronized from peer `{peer}` ({result:?})"),
            HeaderSyncFailed(err) => write!(f, "Header Synchronization Failed ({err})"),
            ProceedToHorizonSync(_) => write!(f, "Proceed to horizon sync"),
            ProceedToBlockSync(_) => write!(f, "Proceed to block sync"),
            HorizonStateSynchronized => write!(f, "Horizon State Synchronized"),
            HorizonStateSyncFailure(err) => write!(f, "Horizon State Synchronization Failed ({err})"),
            BlockSyncFailed => write!(f, "Block Synchronization Failed"),
            FallenBehind(s) => write!(f, "Fallen behind main chain - {s}"),
            NetworkSilence => write!(f, "Network Silence"),
            Continue => write!(f, "Continuing"),
            FatalError(e) => write!(f, "Fatal Error - {e}"),
            UserQuit => write!(f, "User Termination"),
        }
    }
}

impl Display for BaseNodeState {
    fn fmt(&self, f: &mut Formatter<'_>) -> Result<(), Error> {
        #[allow(clippy::enum_glob_use)]
        use BaseNodeState::*;
        let s = match self {
            Starting(_) => "Initializing",
            HeaderSync(_) => "Synchronizing block headers",
            DecideNextSync(_) => "Deciding next sync",
            HorizonStateSync(_) => "Synchronizing horizon state",
            BlockSync(_) => "Synchronizing blocks",
            Listening(..) => "Listening",
            Shutdown(_) => "Shutting down",
            Waiting(_) => "Waiting",
        };
        f.write_str(s)
    }
}

// Add BootstrapPhaseInfo struct
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootstrapPhaseInfo {
    pub current_round: usize,
    pub total_rounds: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
/// This struct contains info that is useful for external viewing of state info
pub struct ListeningInfo {
    pub synced: bool,
    pub initial_delay_connected_count: u64,
    pub initial_sync_peer_wait_count: u64,
    pub bootstrap_phase: Option<BootstrapPhaseInfo>,
    pub network_silence: bool,
}
impl Display for ListeningInfo {
    fn fmt(&self, fmt: &mut Formatter<'_>) -> Result<(), std::fmt::Error> {
        if self.network_silence {
            fmt.write_str("Node in listening state (Network Silence)\n")
        } else {
            fmt.write_str("Node in listening state\n")
        }
    }
}

impl ListeningInfo {
    /// Creates a new ListeningInfo
    pub const fn new(
        is_synced: bool,
        initial_delay_connected_count: u64,
        initial_sync_peer_wait_count: u64,
        network_silence: bool,
    ) -> Self {
        Self {
            synced: is_synced,
            initial_delay_connected_count,
            initial_sync_peer_wait_count,
            bootstrap_phase: None,
            network_silence,
        }
    }

    pub fn is_synced(&self) -> bool {
        self.synced
    }

    pub fn is_bootstrapping(&self) -> bool {
        self.bootstrap_phase.is_some()
    }

    pub fn initial_delay_connected_count(&self) -> u64 {
        self.initial_delay_connected_count
    }

    pub fn initial_sync_peer_wait_count(&self) -> u64 {
        self.initial_sync_peer_wait_count
    }

    pub fn is_network_silence(&self) -> bool {
        self.network_silence
    }
}

/// This enum will display all info inside of the state engine
#[derive(Debug, Clone, PartialEq)]
pub enum StateInfo {
    StartUp,
    Connecting(SyncPeer),
    HeaderSync(Option<BlockSyncInfo>),
    HorizonSync(HorizonSyncInfo),
    BlockSync(BlockSyncInfo),
    SyncFailed(String),
    Listening(ListeningInfo),
}

impl StateInfo {
    pub fn short_desc(&self) -> String {
        #[allow(clippy::enum_glob_use)]
        use StateInfo::*;
        match self {
            StartUp => "Starting up".to_string(),
            Connecting(sync_peer) => format!(
                "Connecting to {}{}",
                sync_peer.node_id().short_str(),
                sync_peer
                    .latency()
                    .map(|l| format!(", Latency: {l:.2?}"))
                    .unwrap_or_else(|| "".to_string())
            ),
            HeaderSync(None) => "Starting header sync".to_string(),
            HeaderSync(Some(info)) => format!("Syncing headers: {}", info.sync_progress_string_headers()),
            HorizonSync(info) => info.to_progress_string(),

            BlockSync(info) => format!("Syncing blocks: {}", info.sync_progress_string_blocks()),
            Listening(info) => {
                // NEW: Prioritize bootstrap display if active
                if let Some(bootstrap_info) = info.bootstrap_phase {
                    format!(
                        "Bootstrapping via seeds (Round {}/{})",
                        bootstrap_info.current_round, bootstrap_info.total_rounds
                    )
                } else if info.is_synced() {
                    if info.is_network_silence() {
                        "Listening (Network Silence)".to_string()
                    } else {
                        "Listening".to_string()
                    }
                } else {
                    format!(
                        "Waiting for peer data: {}/{}",
                        info.initial_delay_connected_count(),
                        info.initial_sync_peer_wait_count()
                    )
                }
            },
            SyncFailed(details) => format!("Sync failed: {details}"),
        }
    }

    pub fn get_block_sync_info(&self) -> Option<BlockSyncInfo> {
        match self {
            Self::BlockSync(info) => Some(info.clone()),
            _ => None,
        }
    }

    pub fn is_synced(&self) -> bool {
        #[allow(clippy::enum_glob_use)]
        use StateInfo::*;
        match self {
            StartUp | Connecting(_) | HeaderSync(_) | HorizonSync(_) | BlockSync(_) | SyncFailed(_) => false,
            Listening(info) => info.is_synced(),
        }
    }

    pub fn get_initial_connected_peers(&self) -> u64 {
        match self {
            StateInfo::Listening(info) => info.initial_delay_connected_count(),
            _ => 0,
        }
    }
}

impl Display for StateInfo {
    fn fmt(&self, f: &mut Formatter<'_>) -> Result<(), Error> {
        #[allow(clippy::enum_glob_use)]
        use StateInfo::*;
        match self {
            StartUp => write!(f, "Node starting up"),
            Connecting(sync_peer) => write!(f, "Connecting to {sync_peer}"),
            HeaderSync(Some(info)) => write!(f, "Synchronizing block headers: {info}"),
            HeaderSync(None) => write!(f, "Synchronizing block headers: Starting"),
            HorizonSync(info) => write!(f, "Synchronizing horizon state: {info}"),
            BlockSync(info) => write!(f, "Synchronizing blocks: {info}"),
            Listening(info) => write!(f, "Listening: {info}"),
            SyncFailed(details) => write!(f, "Sync failed: {details}"),
        }
    }
}

/// This struct contains global state machine state and the info specific to the current State
#[derive(Debug, Clone, PartialEq)]
pub struct StatusInfo {
    pub bootstrapped: bool,
    pub state_info: StateInfo,
    pub randomx_vm_cnt: usize,
    pub randomx_vm_flags: RandomXFlag,
}

impl StatusInfo {
    pub fn new() -> Self {
        Self {
            bootstrapped: false,
            state_info: StateInfo::StartUp,
            randomx_vm_cnt: 0,
            randomx_vm_flags: RandomXFlag::FLAG_DEFAULT,
        }
    }
}

impl Default for StatusInfo {
    fn default() -> Self {
        Self::new()
    }
}

impl Display for StatusInfo {
    fn fmt(&self, f: &mut Formatter<'_>) -> Result<(), Error> {
        write!(f, "Bootstrapped: {}, {}", self.bootstrapped, self.state_info)
    }
}

/// This struct contains info that is use full for external viewing of state info
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockSyncInfo {
    pub tip_height: u64,
    pub local_height: u64,
    pub sync_peer: SyncPeer,
}

impl BlockSyncInfo {
    /// Creates a new BlockSyncInfo
    pub fn new(tip_height: u64, local_height: u64, sync_peer: SyncPeer) -> Self {
        Self {
            tip_height,
            local_height,
            sync_peer,
        }
    }

    pub fn sync_progress_string_headers(&self) -> String {
        self.sync_progress("hdrs")
    }

    pub fn sync_progress_string_blocks(&self) -> String {
        self.sync_progress("blks")
    }

    fn sync_progress(&self, item: &str) -> String {
        let pct = if self.tip_height == 0 {
            0.0
        } else {
            (self.local_height.min(self.tip_height) as f64 / self.tip_height as f64 * 100.0).floor()
        };
        format!(
            "({}) {}/{} ({:.0}%){}{}",
            self.sync_peer.node_id().short_str(),
            self.local_height,
            self.tip_height,
            pct,
            self.sync_peer
                .items_per_second()
                .map(|bps| format!(" {bps:.2?} {item}/s"))
                .unwrap_or_default(),
            self.sync_peer
                .calc_avg_latency()
                .map(|avg| format!(", latency: {avg:.2?}"))
                .unwrap_or_default(),
        )
    }
}

impl Display for BlockSyncInfo {
    fn fmt(&self, f: &mut Formatter<'_>) -> Result<(), std::fmt::Error> {
        writeln!(f, "Syncing {}", self.sync_progress_string_blocks())
    }
}

#[cfg(test)]
mod tests {
    use primitive_types::U512;
    use tari_common_types::{chain_metadata::ChainMetadata, types::FixedHash};
    use tari_comms::peer_manager::NodeId;

    use super::*;
    use crate::base_node::chain_metadata_service::PeerChainMetadata;

    #[test]
    fn zero_tip_height_progress_is_finite() {
        let cm = ChainMetadata::new(0, FixedHash::zero(), 0, 0, U512::from(1), 0).unwrap();
        let peer = SyncPeer::from(PeerChainMetadata::new(NodeId::new(), cm, None));
        let info = BlockSyncInfo::new(0, 0, peer.clone());
        let progress = info.sync_progress_string_headers();
        assert!(!progress.contains("NaN") && !progress.contains("inf"), "{progress}");

        let overshoot = BlockSyncInfo::new(0, 1, peer);
        let overshoot_str = overshoot.sync_progress_string_blocks();
        assert!(
            !overshoot_str.contains("NaN") && !overshoot_str.contains("inf"),
            "{overshoot_str}"
        );
    }
}
