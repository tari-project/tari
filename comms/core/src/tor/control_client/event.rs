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

use thiserror::Error;

use super::response::ResponseLine;

#[derive(Debug, Error)]
pub enum ControlEventError {
    #[error("Received an empty response")]
    EmptyResponse,
    #[error("Received invalid event data")]
    InvalidEventData,
}

#[derive(Debug, Clone)]
pub enum TorControlEvent {
    NetworkLivenessUp,
    NetworkLivenessDown,
    TorControlDisconnected,
    Unsupported(String),
}

impl TorControlEvent {
    pub fn try_from_response(resp: &ResponseLine) -> Result<Self, ControlEventError> {
        debug_assert!(resp.is_event());

        let mut parts = resp.value.splitn(2, char::is_whitespace);
        let event_type = parts.next().ok_or(ControlEventError::EmptyResponse)?;

        match event_type {
            "NETWORK_LIVENESS" => {
                let up_or_down = parts.next().ok_or(ControlEventError::InvalidEventData)?;

                match up_or_down.trim() {
                    "UP" => Ok(TorControlEvent::NetworkLivenessUp),
                    "DOWN" => Ok(TorControlEvent::NetworkLivenessDown),
                    _ => Err(ControlEventError::InvalidEventData),
                }
            },
            // Only the (truncated) name is kept, so a large event body cannot pile up in event channels.
            s => Ok(TorControlEvent::Unsupported(s.chars().take(64).collect())),
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::tor::control_client::response::EVENT_CODE;

    #[test]
    fn unsupported_event_keeps_only_a_short_name() {
        let resp = ResponseLine {
            value: format!("{}\n{}", "A".repeat(512 * 1024), "B".repeat(512 * 1024)),
            code: EVENT_CODE,
            has_more: false,
            is_multiline: true,
        };
        let event = TorControlEvent::try_from_response(&resp).unwrap();
        assert!(matches!(event, TorControlEvent::Unsupported(name) if name == "A".repeat(64)));
    }

    #[test]
    fn network_liveness_events_are_parsed() {
        let resp = ResponseLine {
            value: "NETWORK_LIVENESS UP".to_string(),
            code: EVENT_CODE,
            has_more: false,
            is_multiline: false,
        };
        assert!(matches!(
            TorControlEvent::try_from_response(&resp).unwrap(),
            TorControlEvent::NetworkLivenessUp
        ));
    }
}
