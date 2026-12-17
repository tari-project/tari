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

use tari_shutdown::ShutdownSignal;

use crate::peer_manager::Peer;

/// The state of the dial request
pub struct DialState {
    /// Monotonic identifier distinguishing this dial attempt from later dials to the same peer
    dial_id: u64,
    /// Number of dial attempts
    attempts: usize,
    /// This peer being dialed
    peer: Box<Peer>,
    /// Cancel signal
    cancel_signal: ShutdownSignal,
}

impl DialState {
    /// Create a new DialState for the given NodeId
    pub fn new(dial_id: u64, peer: Box<Peer>, cancel_signal: ShutdownSignal) -> Self {
        Self {
            dial_id,
            peer,
            attempts: 0,
            cancel_signal,
        }
    }

    /// The identifier of this dial attempt
    pub fn id(&self) -> u64 {
        self.dial_id
    }

    /// Take ownership of the cancel receiver if this DialState has ownership of one
    pub fn get_cancel_signal(&self) -> ShutdownSignal {
        self.cancel_signal.clone()
    }

    /// Increment the number of attempts
    pub fn inc_attempts(&mut self) -> &mut Self {
        self.attempts = self.attempts.saturating_add(1);
        self
    }

    /// The number of attempts
    pub fn num_attempts(&self) -> usize {
        self.attempts
    }

    /// Returns a reference to the Peer that is currently being dialed.
    pub fn peer(&self) -> &Peer {
        &self.peer
    }

    pub fn peer_mut(&mut self) -> &mut Peer {
        &mut self.peer
    }
}
