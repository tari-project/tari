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

use std::{borrow::Cow, fmt};

use futures::{SinkExt, Stream, StreamExt, future::Either};
use log::*;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{broadcast, mpsc},
};
use tokio_util::codec::{Framed, LinesCodec};

use super::{LOG_TARGET, event::TorControlEvent, parsers, response::ResponseLine};

/// Longest control line accepted. Real replies (ADD_ONION keys, GETINFO values) are a few KiB at most; the server is
/// not authenticated yet when it first replies, so lines are bounded.
const MAX_LINE_LENGTH: usize = 64 * 1024;
/// Most bytes one reply may take, whether a `250+` body or a run of `250-` lines. Every line is charged its length
/// plus the size of the value holding it, so empty lines still count.
pub(super) const MAX_REPLY_BYTES: usize = 1024 * 1024;
/// Replies queued for the client. Kept small because each can be up to [MAX_REPLY_BYTES]; when it is full the monitor
/// stops reading the socket until the client catches up.
const RESPONSE_CHANNEL_CAPACITY: usize = 4;

pub fn spawn_monitor<TSocket>(
    mut cmd_rx: mpsc::Receiver<String>,
    socket: TSocket,
    event_tx: broadcast::Sender<TorControlEvent>,
) -> mpsc::Receiver<ResponseLine>
where
    TSocket: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (responses_tx, responses_rx) = mpsc::channel(RESPONSE_CHANNEL_CAPACITY);

    tokio::spawn(async move {
        let framed = Framed::new(socket, LinesCodec::new_with_max_length(MAX_LINE_LENGTH));
        let (mut sink, mut stream) = framed.split();
        loop {
            let either = tokio::select! {
                next = cmd_rx.recv() => Either::Left(next),
                next = stream.next() => Either::Right(next),
            };
            match either {
                // Received a command to send to the control server
                Either::Left(Some(line)) => {
                    trace!(target: LOG_TARGET, "Tor send: {}", redact(&line));
                    if let Err(err) = sink.send(line).await {
                        error!(
                            target: LOG_TARGET,
                            "Error when sending to Tor control server: {err:?}. Monitor is shutting down."
                        );
                        break;
                    }
                },
                // Command stream ended
                Either::Left(None) => {
                    warn!(
                        target: LOG_TARGET,
                        "Tor control server command receiver closed. Monitor is exiting."
                    );
                    break;
                },

                // Received a line from the control server
                Either::Right(Some(Ok(line))) => {
                    trace!(target: LOG_TARGET, "Tor recv: {}", redact(&line));
                    match parsers::response_line(&line) {
                        Ok(mut line) => {
                            if line.is_multiline {
                                match read_until(&mut stream, ".").await {
                                    Ok(lines) => line.value = format!("{}\n{}", line.value, lines.join("\n")),
                                    Err(err) => {
                                        cmd_rx.close();
                                        error!(
                                            target: LOG_TARGET,
                                            "Failed to read multiline reply from tor control server: {err}. Monitor \
                                             is exiting."
                                        );
                                        let _result = event_tx.send(TorControlEvent::TorControlDisconnected);
                                        break;
                                    },
                                }
                            }

                            if line.is_event() {
                                match TorControlEvent::try_from_response(&line) {
                                    Ok(event) => {
                                        let _result = event_tx.send(event);
                                    },
                                    Err(err) => {
                                        log_server_response_error(err);
                                    },
                                }
                            } else if responses_tx.send(line).await.is_err() {
                                // The client stopped reading (dropped, or gave up on an oversized reply), so the
                                // connection can no longer be kept in step with it.
                                cmd_rx.close();
                                warn!(
                                    target: LOG_TARGET,
                                    "Tor control client stopped reading responses. Monitor is exiting."
                                );
                                let _result = event_tx.send(TorControlEvent::TorControlDisconnected);
                                break;
                            } else {
                                // sent response
                            }
                        },
                        Err(err) => log_server_response_error(err),
                    }
                },

                // Error receiving a line from the control server
                Either::Right(Some(Err(err))) => {
                    cmd_rx.close();
                    error!(
                        target: LOG_TARGET,
                        "Line framing error when reading from tor control server: '{err:?}'. Monitor is exiting."
                    );
                    let _result = event_tx.send(TorControlEvent::TorControlDisconnected);
                    break;
                },
                // The control server disconnected
                Either::Right(None) => {
                    cmd_rx.close();
                    warn!(
                        target: LOG_TARGET,
                        "Connection to tor control port closed. Monitor is exiting."
                    );
                    let _result = event_tx.send(TorControlEvent::TorControlDisconnected);
                    break;
                },
            }
        }
    });

    responses_rx
}

/// Collects lines until `pat`. A stream error, end of stream or a body over [MAX_REPLY_BYTES] is an error, so a
/// server cannot hold the reply open and grow it without bound.
async fn read_until<E: fmt::Debug, S: Stream<Item = Result<String, E>> + Unpin>(
    stream: &mut S,
    pat: &str,
) -> Result<Vec<String>, String> {
    let mut items = Vec::new();
    let mut total_len = 0usize;
    loop {
        match stream.next().await {
            Some(Ok(item)) => {
                if item.trim() == pat {
                    break Ok(items);
                }
                total_len = total_len.saturating_add(item.len()).saturating_add(size_of::<String>());
                if total_len > MAX_REPLY_BYTES {
                    break Err(format!("reply exceeded {MAX_REPLY_BYTES} bytes"));
                }
                items.push(item);
            },
            Some(Err(err)) => break Err(format!("{err:?}")),
            None => break Err("connection closed before the end of the reply".to_string()),
        }
    }
}

/// Hides credentials and onion keys: the arguments of AUTHENTICATE and ADD_ONION, and `PrivateKey=` values.
fn redact(line: &str) -> Cow<'_, str> {
    if line.starts_with("AUTHENTICATE") || line.starts_with("ADD_ONION") {
        let verb = line.split(' ').next().unwrap_or_default();
        return Cow::Owned(format!("{verb} [redacted]"));
    }
    match line.find("PrivateKey=") {
        Some(pos) => Cow::Owned(format!("{}PrivateKey=[redacted]", &line[..pos])),
        None => Cow::Borrowed(line),
    }
}

fn log_server_response_error<E: fmt::Debug>(err: E) {
    // The error can carry the rest of the server's line (up to 64 KiB), so only a short prefix is logged.
    let err: String = format!("{err:?}").chars().take(128).collect();
    warn!(
        target: LOG_TARGET,
        "Error processing response from tor control server: '{err}'"
    );
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn redact_hides_credentials_and_keys() {
        assert_eq!(redact("AUTHENTICATE \"hunter2\""), "AUTHENTICATE [redacted]");
        assert_eq!(redact("AUTHENTICATE"), "AUTHENTICATE [redacted]");
        assert_eq!(
            redact("ADD_ONION ED25519-V3:secretkey Port=18141,127.0.0.1:18142"),
            "ADD_ONION [redacted]"
        );
        assert_eq!(
            redact("250-PrivateKey=ED25519-V3:secretkey"),
            "250-PrivateKey=[redacted]"
        );
        assert_eq!(redact("250-ServiceID=abc"), "250-ServiceID=abc");
        assert_eq!(redact("GETINFO net/listeners/socks"), "GETINFO net/listeners/socks");
    }
}
