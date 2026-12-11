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

use std::fmt;

use futures::{SinkExt, Stream, StreamExt, future::Either};
use log::*;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{broadcast, mpsc},
};
use tokio_util::codec::{Framed, LinesCodec};

use super::{LOG_TARGET, event::TorControlEvent, parsers, response::ResponseLine};

const MAX_CONTROL_LINE_LENGTH: usize = 64 * 1024;

pub fn spawn_monitor<TSocket>(
    mut cmd_rx: mpsc::Receiver<String>,
    socket: TSocket,
    event_tx: broadcast::Sender<TorControlEvent>,
) -> mpsc::Receiver<ResponseLine>
where
    TSocket: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (responses_tx, responses_rx) = mpsc::channel(100);

    tokio::spawn(async move {
        let framed = Framed::new(socket, LinesCodec::new_with_max_length(MAX_CONTROL_LINE_LENGTH));
        let (mut sink, mut stream) = framed.split();
        loop {
            let either = tokio::select! {
                next = cmd_rx.recv() => Either::Left(next),
                next = stream.next() => Either::Right(next),
            };
            match either {
                // Received a command to send to the control server
                Either::Left(Some(line)) => {
                    trace!(target: LOG_TARGET, "Tor send: {line}");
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
                    if !handle_server_line(line, &mut stream, &event_tx, &responses_tx).await {
                        cmd_rx.close();
                        let _result = event_tx.send(TorControlEvent::TorControlDisconnected);
                        break;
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

async fn handle_server_line<E: fmt::Debug, S: Stream<Item = Result<String, E>> + Unpin>(
    raw_line: String,
    stream: &mut S,
    event_tx: &broadcast::Sender<TorControlEvent>,
    responses_tx: &mpsc::Sender<ResponseLine>,
) -> bool {
    trace!(target: LOG_TARGET, "Tor recv: {raw_line}");
    let mut line = match parsers::response_line(&raw_line) {
        Ok(line) => line,
        Err(err) => {
            log_server_response_error(err);
            return true;
        },
    };

    if line.is_multiline {
        match read_multiline_data(stream).await {
            Ok(lines) => {
                if line.value.is_empty() {
                    line.value = lines.join("\n");
                } else if !lines.is_empty() {
                    line.value = format!("{}\n{}", line.value, lines.join("\n"));
                } else {
                    // Multiline block contained no body lines
                }
            },
            Err(Some(err)) => {
                error!(
                    target: LOG_TARGET,
                    "Line framing error while reading multiline response from tor control server: '{err:?}'. Monitor \
                     is exiting."
                );
                return false;
            },
            Err(None) => {
                warn!(
                    target: LOG_TARGET,
                    "Connection to tor control port closed mid-multiline response. Monitor is exiting."
                );
                return false;
            },
        }
    }

    if line.is_event() {
        match TorControlEvent::try_from_response(&line) {
            Ok(event) => {
                let _result = event_tx.send(event);
            },
            Err(err) => log_server_response_error(err),
        }
    } else if let Err(err) = responses_tx.send(line).await {
        warn!(target: LOG_TARGET, "Failed to send response on internal channel: {err:?}");
    } else {
        // sent response
    }

    true
}

async fn read_multiline_data<E, S>(stream: &mut S) -> Result<Vec<String>, Option<E>>
where S: Stream<Item = Result<String, E>> + Unpin {
    let mut items = Vec::new();
    loop {
        match stream.next().await {
            Some(Ok(item)) => {
                if item == "." {
                    return Ok(items);
                }
                let unstuffed = match item.strip_prefix('.') {
                    Some(rest) => rest.to_owned(),
                    None => item,
                };
                items.push(unstuffed);
            },
            Some(Err(err)) => return Err(Some(err)),
            None => return Err(None),
        }
    }
}

fn log_server_response_error<E: fmt::Debug>(err: E) {
    error!(
        target: LOG_TARGET,
        "Error processing response from tor control server: '{err:?}'"
    );
}
