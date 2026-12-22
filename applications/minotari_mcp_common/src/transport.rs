// Copyright 2025, The Tari Project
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
// USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.//! Common MCP (Model Context Protocol)
// infrastructure for Tari applications
//! Transport layer for MCP communication

use std::{collections::HashSet, fmt, iter::Peekable, net::SocketAddr, str::CharIndices, sync::Arc};

use serde::{
    Deserialize,
    Deserializer,
    Serialize,
    de::{DeserializeSeed, Error as _, MapAccess, SeqAccess, Visitor},
};
use serde_json::Value;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, BufWriter},
    net::{TcpListener, TcpStream},
};

use crate::{
    error::{McpError, McpResult},
    input_sanitizer::MAX_ENCODED_BLOCK_HEX_LEN,
};

/// Maximum byte length accepted for a single newline-delimited JSON-RPC frame (excluding the line terminator).
/// Sized to accommodate a maximal `MAX_ENCODED_BLOCK_HEX_LEN` (8 MiB) hex argument plus JSON-RPC envelope overhead.
pub const MAX_MCP_LINE_BYTES: usize = MAX_ENCODED_BLOCK_HEX_LEN.saturating_add(64 * 1024);

/// Refuse a JSON text in which any object repeats a key. serde_json keeps only the last value, so someone reviewing the
/// first could approve a call that does something else. Malformed JSON is left for the parser to report.
pub fn check_duplicate_keys(text: &str) -> McpResult<()> {
    let mut deserializer = serde_json::Deserializer::from_str(text);
    match NoDuplicateKeys.deserialize(&mut deserializer) {
        Err(e) if e.is_data() => Err(McpError::invalid_request(e.to_string())),
        _ => Ok(()),
    }
}

/// Walks a JSON value once, keeping only the keys of the object being read
struct NoDuplicateKeys;

impl<'de> DeserializeSeed<'de> for NoDuplicateKeys {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for NoDuplicateKeys {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E>(self, _: bool) -> Result<(), E> {
        Ok(())
    }

    fn visit_i64<E>(self, _: i64) -> Result<(), E> {
        Ok(())
    }

    fn visit_u64<E>(self, _: u64) -> Result<(), E> {
        Ok(())
    }

    fn visit_f64<E>(self, _: f64) -> Result<(), E> {
        Ok(())
    }

    fn visit_str<E>(self, _: &str) -> Result<(), E> {
        Ok(())
    }

    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while seq.next_element_seed(NoDuplicateKeys)?.is_some() {}
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut keys = HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if keys.contains(&key) {
                return Err(A::Error::custom(format!("duplicate key {key:?}")));
            }
            map.next_value_seed(NoDuplicateKeys)?;
            keys.insert(key);
        }
        Ok(())
    }
}

/// Result of reading a single bounded newline-delimited frame.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BoundedLine {
    Eof,
    Line(String),
    TooLong { max_bytes: usize },
    InvalidUtf8,
}

/// Cancellation-safe newline-delimited frame reader that bounds per-line memory to `max_line_bytes`.
///
/// The only `.await` inside [`BoundedLineReader::next_line`] is [`BufReader::fill_buf`], so dropping the future on a
/// `tokio::select!` branch wakeup preserves every byte buffered so far. Once an in-progress line exceeds
/// `max_line_bytes`, its buffer is freed immediately and remaining bytes are drained through the next `\n` (or EOF)
/// without further allocation.
pub(crate) struct BoundedLineReader<R> {
    reader: BufReader<R>,
    buf: Vec<u8>,
    discarding_oversized: bool,
    max_line_bytes: usize,
}

impl<R: AsyncRead + Unpin> BoundedLineReader<R> {
    pub(crate) fn new(reader: R, max_line_bytes: usize) -> Self {
        Self {
            reader: BufReader::new(reader),
            buf: Vec::new(),
            discarding_oversized: false,
            max_line_bytes,
        }
    }

    pub(crate) async fn next_line(&mut self) -> std::io::Result<BoundedLine> {
        loop {
            let available = self.reader.fill_buf().await?;
            if available.is_empty() {
                return Ok(self.finish_eof());
            }
            if let Some(pos) = available.iter().position(|&b| b == b'\n') {
                let before_nl = available.get(..pos).unwrap_or_default();
                let outcome = finish_line_bytes(
                    &mut self.buf,
                    &mut self.discarding_oversized,
                    self.max_line_bytes,
                    before_nl,
                );
                let consumed = pos.saturating_add(1);
                self.reader.consume(consumed);
                return Ok(outcome);
            }
            let chunk_len = available.len();
            buffer_partial_bytes(
                &mut self.buf,
                &mut self.discarding_oversized,
                self.max_line_bytes,
                available,
            );
            self.reader.consume(chunk_len);
        }
    }

    fn finish_eof(&mut self) -> BoundedLine {
        if self.discarding_oversized {
            self.discarding_oversized = false;
            return BoundedLine::TooLong {
                max_bytes: self.max_line_bytes,
            };
        }
        if self.buf.is_empty() {
            return BoundedLine::Eof;
        }
        if self.buf.last().copied() == Some(b'\r') {
            self.buf.pop();
        }
        let raw = std::mem::take(&mut self.buf);
        if raw.len() > self.max_line_bytes {
            BoundedLine::TooLong {
                max_bytes: self.max_line_bytes,
            }
        } else {
            String::from_utf8(raw).map_or(BoundedLine::InvalidUtf8, BoundedLine::Line)
        }
    }
}

fn finish_line_bytes(
    buf: &mut Vec<u8>,
    discarding_oversized: &mut bool,
    max_line_bytes: usize,
    before_nl: &[u8],
) -> BoundedLine {
    if *discarding_oversized {
        *discarding_oversized = false;
        return BoundedLine::TooLong {
            max_bytes: max_line_bytes,
        };
    }
    if before_nl.is_empty() && buf.last().copied() == Some(b'\r') {
        buf.pop();
    }
    let trimmed_chunk = before_nl.strip_suffix(b"\r").unwrap_or(before_nl);
    let total_len = buf.len().saturating_add(trimmed_chunk.len());
    if total_len > max_line_bytes {
        *buf = Vec::new();
        BoundedLine::TooLong {
            max_bytes: max_line_bytes,
        }
    } else {
        buf.extend_from_slice(trimmed_chunk);
        let raw = std::mem::take(buf);
        String::from_utf8(raw).map_or(BoundedLine::InvalidUtf8, BoundedLine::Line)
    }
}

fn buffer_partial_bytes(buf: &mut Vec<u8>, discarding_oversized: &mut bool, max_line_bytes: usize, available: &[u8]) {
    if *discarding_oversized {
        return;
    }
    let new_len = buf.len().saturating_add(available.len());
    // Allow one trailing `\r` byte in case `\r\n` straddles a buffer boundary right at `max_line_bytes`.
    let limit_with_cr = max_line_bytes.saturating_add(1);
    let exceeds_limit =
        new_len > limit_with_cr || (new_len == limit_with_cr && available.last().copied() != Some(b'\r'));
    if exceeds_limit {
        *buf = Vec::new();
        *discarding_oversized = true;
    } else {
        buf.extend_from_slice(available);
    }
}

/// Extract the top-level JSON-RPC `"id"` scalar (`null`, number, or string) without matching nested `"id"` keys inside
/// `"params"` / `"arguments"` or `"id"` text inside string literals.
pub(crate) fn extract_top_level_request_id(line: &str) -> Option<Value> {
    let rest = line.trim_start().strip_prefix('{')?;
    let mut depth: usize = 1;
    let mut expecting_top_key = true;
    let mut chars = rest.char_indices().peekable();

    while let Some((idx, ch)) = chars.next() {
        match ch {
            '"' | '\'' => {
                let raw_key = skip_quoted_token(rest, idx, ch, &mut chars)?;
                if depth == 1 && expecting_top_key {
                    expecting_top_key = false;
                    if raw_key == "id" {
                        return parse_id_after_colon(rest, &mut chars);
                    }
                }
            },
            '{' | '[' => {
                depth = depth.saturating_add(1);
                expecting_top_key = false;
            },
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    break;
                }
            },
            ',' if depth == 1 => {
                expecting_top_key = true;
            },
            c if c.is_whitespace() => {},
            c if depth == 1 && expecting_top_key && (c.is_ascii_alphabetic() || c == '_') => {
                expecting_top_key = false;
                if read_ident_token(rest, idx, &mut chars) == "id" {
                    return parse_id_after_colon(rest, &mut chars);
                }
            },
            _ => {
                if depth == 1 {
                    expecting_top_key = false;
                }
            },
        }
    }
    None
}

fn skip_quoted_token<'a>(
    src: &'a str,
    quote_start: usize,
    quote: char,
    chars: &mut Peekable<CharIndices<'a>>,
) -> Option<&'a str> {
    let content_start = quote_start.saturating_add(quote.len_utf8());
    let mut escaped = false;
    for (i, ch) in chars.by_ref() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == quote {
            return src.get(content_start..i);
        } else {
            // Normal character inside string literal
        }
    }
    None
}

fn read_ident_token<'a>(src: &'a str, start: usize, chars: &mut Peekable<CharIndices<'a>>) -> &'a str {
    let mut end = src.len();
    while let Some(&(i, ch)) = chars.peek() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            let _ = chars.next();
        } else {
            end = i;
            break;
        }
    }
    src.get(start..end).unwrap_or_default()
}

fn parse_id_after_colon<'a>(src: &'a str, chars: &mut Peekable<CharIndices<'a>>) -> Option<Value> {
    while let Some(&(_, ch)) = chars.peek() {
        if ch.is_whitespace() {
            let _ = chars.next();
        } else {
            break;
        }
    }
    let (_, colon) = chars.next()?;
    if colon != ':' {
        return None;
    }
    while let Some(&(_, ch)) = chars.peek() {
        if ch.is_whitespace() {
            let _ = chars.next();
        } else {
            break;
        }
    }
    let &(val_start, first_ch) = chars.peek()?;
    let val_end = scan_value_end(src.len(), chars);
    let id_raw = src.get(val_start..val_end)?.trim();
    if id_raw == "null" {
        return Some(Value::Null);
    }
    if first_ch == '\'' {
        return id_raw
            .strip_prefix('\'')
            .and_then(|s| s.strip_suffix('\''))
            .map(|s| Value::String(s.replace("\\'", "'")));
    }
    match serde_json::from_str::<Value>(id_raw) {
        Ok(v) if v.is_null() || v.is_number() || v.is_string() => Some(v),
        _ => None,
    }
}

fn scan_value_end(default_end: usize, chars: &mut Peekable<CharIndices<'_>>) -> usize {
    let mut in_quote: Option<char> = None;
    let mut escaped = false;
    let mut inner_depth: usize = 0;
    for (i, ch) in chars.by_ref() {
        if let Some(q) = in_quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                in_quote = None;
            } else {
                // Inside quoted value
            }
        } else {
            match ch {
                '"' | '\'' => in_quote = Some(ch),
                '{' | '[' => inner_depth = inner_depth.saturating_add(1),
                '}' | ']' if inner_depth > 0 => inner_depth = inner_depth.saturating_sub(1),
                ',' | '}' | ']' => return i,
                _ => {},
            }
        }
    }
    default_end
}

/// MCP message types
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method")]
pub enum McpMessage {
    #[serde(rename = "tools/list")]
    ListTools { id: Value },

    #[serde(rename = "tools/call")]
    CallTool { id: Value, params: ToolCallParams },

    #[serde(rename = "resources/list")]
    ListResources { id: Value },

    #[serde(rename = "resources/read")]
    ReadResource { id: Value, params: ResourceReadParams },

    #[serde(rename = "prompts/list")]
    ListPrompts { id: Value },

    #[serde(rename = "prompts/get")]
    GetPrompt { id: Value, params: PromptGetParams },

    #[serde(rename = "ping")]
    Ping { id: Value },

    #[serde(rename = "initialize")]
    Initialize { id: Value, params: InitializeParams },
}

impl McpMessage {
    /// Return the JSON-RPC request `id` of this message.
    pub fn id(&self) -> &Value {
        match self {
            Self::ListTools { id } |
            Self::CallTool { id, .. } |
            Self::ListResources { id } |
            Self::ReadResource { id, .. } |
            Self::ListPrompts { id } |
            Self::GetPrompt { id, .. } |
            Self::Ping { id } |
            Self::Initialize { id, .. } => id,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallParams {
    pub name: String,
    pub arguments: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceReadParams {
    pub uri: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptGetParams {
    pub name: String,
    pub arguments: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InitializeParams {
    #[serde(rename = "protocolVersion")]
    pub protocol_version: String,
    pub capabilities: ClientCapabilities,
    #[serde(rename = "clientInfo")]
    pub client_info: ClientInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientCapabilities {
    pub roots: Option<RootsCapability>,
    pub sampling: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RootsCapability {
    #[serde(rename = "listChanged")]
    pub list_changed: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientInfo {
    pub name: String,
    pub version: String,
}

/// MCP response message
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpResponse {
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<McpErrorResponse>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpErrorResponse {
    pub code: i32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// Transport handler trait
#[async_trait::async_trait]
pub trait Transport: Send + Sync {
    async fn listen(&self, addr: SocketAddr) -> McpResult<()>;
    async fn handle_connection(&self, stream: TcpStream) -> McpResult<()>;
}

/// JSON-RPC over TCP transport
pub struct JsonRpcTransport {
    message_handler: Arc<dyn MessageHandler>,
}

/// Message handler trait
#[async_trait::async_trait]
pub trait MessageHandler: Send + Sync {
    async fn handle_message(&self, message: McpMessage) -> McpResult<McpResponse>;
}

impl JsonRpcTransport {
    pub fn new(message_handler: Arc<dyn MessageHandler>) -> Self {
        Self { message_handler }
    }
}

#[async_trait::async_trait]
impl Transport for JsonRpcTransport {
    async fn listen(&self, addr: SocketAddr) -> McpResult<()> {
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|e| McpError::transport_error(format!("Failed to bind to {addr}: {e}")))?;

        log::info!("MCP server listening on {addr}");

        loop {
            match listener.accept().await {
                Ok((stream, peer_addr)) => {
                    log::debug!("New connection from {peer_addr}");

                    // Verify connection is from localhost
                    if !peer_addr.ip().is_loopback() {
                        log::warn!("Rejected non-localhost connection from {peer_addr}");
                        continue;
                    }

                    let handler_clone = Arc::clone(&self.message_handler);
                    tokio::spawn(async move {
                        if let Err(e) = Self::handle_connection_static(handler_clone.as_ref(), stream).await {
                            log::error!("Connection error: {e}");
                        }
                    });
                },
                Err(e) => {
                    log::error!("Failed to accept connection: {e}");
                },
            }
        }
    }

    async fn handle_connection(&self, stream: TcpStream) -> McpResult<()> {
        Self::handle_connection_static(self.message_handler.as_ref(), stream).await
    }
}

impl JsonRpcTransport {
    async fn handle_connection_static(handler: &dyn MessageHandler, mut stream: TcpStream) -> McpResult<()> {
        let (reader, writer) = stream.split();
        Self::handle_stream_with_limit(handler, reader, writer, MAX_MCP_LINE_BYTES).await
    }

    async fn handle_stream_with_limit<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
        handler: &dyn MessageHandler,
        reader: R,
        writer: W,
        max_line_bytes: usize,
    ) -> McpResult<()> {
        let mut lines = BoundedLineReader::new(reader, max_line_bytes);
        let mut writer = BufWriter::new(writer);

        loop {
            let response_json = match lines.next_line().await {
                Ok(BoundedLine::Eof) => {
                    log::debug!("Connection closed by client");
                    break;
                },
                Ok(BoundedLine::TooLong { max_bytes }) => {
                    let err =
                        McpError::invalid_request(format!("Request line exceeds maximum length of {max_bytes} bytes"));
                    log::warn!("Rejected oversized MCP TCP line (> {max_bytes} bytes)");
                    serde_json::to_string(&err.to_json_rpc_error(None)).map_err(McpError::serialization_error)?
                },
                Ok(BoundedLine::InvalidUtf8) => {
                    let err = McpError::invalid_request("Request line is not valid UTF-8");
                    log::warn!("Rejected invalid UTF-8 MCP TCP line");
                    serde_json::to_string(&err.to_json_rpc_error(None)).map_err(McpError::serialization_error)?
                },
                Ok(BoundedLine::Line(raw_line)) => {
                    let line = raw_line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    Self::dispatch_line(handler, line).await?
                },
                Err(e) => {
                    log::error!("Read error: {e}");
                    return Err(McpError::transport_error(format!("Read failed: {e}")));
                },
            };

            Self::write_response_line(&mut writer, &response_json).await?;
        }

        Ok(())
    }

    async fn dispatch_line(handler: &dyn MessageHandler, line: &str) -> McpResult<String> {
        log::debug!("Received message: {line}");
        let mut request_id = extract_top_level_request_id(line);
        let parsed =
            check_duplicate_keys(line).and_then(|()| serde_json::from_str::<McpMessage>(line).map_err(McpError::from));
        let response = match parsed {
            Ok(message) => {
                request_id = Some(message.id().clone());
                handler.handle_message(message).await
            },
            Err(e) => {
                log::warn!("Failed to parse message: {e}");
                Err(McpError::invalid_request(format!("Invalid JSON-RPC: {e}")))
            },
        };

        match response {
            Ok(resp) => serde_json::to_string(&resp).map_err(McpError::serialization_error),
            Err(e) => serde_json::to_string(&e.to_json_rpc_error(request_id)).map_err(McpError::serialization_error),
        }
    }

    async fn write_response_line<W: AsyncWrite + Unpin>(
        writer: &mut BufWriter<W>,
        response_json: &str,
    ) -> McpResult<()> {
        writer
            .write_all(response_json.as_bytes())
            .await
            .map_err(|e| McpError::transport_error(format!("Write failed: {e}")))?;
        writer
            .write_all(b"\n")
            .await
            .map_err(|e| McpError::transport_error(format!("Write failed: {e}")))?;
        writer
            .flush()
            .await
            .map_err(|e| McpError::transport_error(format!("Flush failed: {e}")))?;
        log::debug!("Sent response: {response_json}");
        Ok(())
    }
}

impl McpError {
    pub fn transport_error(msg: impl Into<String>) -> Self {
        Self::TransportError(msg.into())
    }

    pub fn serialization_error(err: serde_json::Error) -> Self {
        Self::SerializationError(err)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]

    use serde_json::json;

    use super::*;

    struct RejectingHandler;

    #[async_trait::async_trait]
    impl MessageHandler for RejectingHandler {
        async fn handle_message(&self, message: McpMessage) -> McpResult<McpResponse> {
            match message {
                McpMessage::Ping { id } => Ok(McpResponse {
                    id,
                    result: Some(json!({ "pong": true })),
                    error: None,
                }),
                _ => Err(McpError::RateLimitExceeded),
            }
        }
    }

    #[test]
    fn extract_top_level_request_id_ignores_nested_and_quoted_ids() {
        let nested_before_top =
            r#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"GetTx","arguments":{"id":999}},"id":42}"#;
        assert_eq!(extract_top_level_request_id(nested_before_top), Some(json!(42)));

        let quoted_spoof = r#"{"note":"fake \"id\": 999","id":"req-7", malformed"#;
        assert_eq!(extract_top_level_request_id(quoted_spoof), Some(json!("req-7")));

        let unquoted_key = r#"{id: 123, broken"#;
        assert_eq!(extract_top_level_request_id(unquoted_key), Some(json!(123)));

        let non_scalar_id = r#"{"id":{"bad":1}}"#;
        assert_eq!(extract_top_level_request_id(non_scalar_id), None);
    }

    #[tokio::test]
    async fn tcp_stream_rejects_oversized_line_preserves_request_id_and_recovers() {
        let (mut client_in, server_in) = tokio::io::duplex(128);
        let (server_out, client_out) = tokio::io::duplex(4096);

        let server_task = tokio::spawn(async move {
            JsonRpcTransport::handle_stream_with_limit(&RejectingHandler, server_in, server_out, 256).await
        });

        // 1. Stream an oversized line (> 256 bytes) across multiple small writes, followed by valid requests.
        let oversized = format!("{}\n", "x".repeat(1024));
        client_in.write_all(oversized.as_bytes()).await.unwrap();

        let rate_limited = format!("{}\n", r#"{"jsonrpc":"2.0","method":"tools/list","id":77}"#);
        client_in.write_all(rate_limited.as_bytes()).await.unwrap();

        let ping = format!("{}\n", r#"{"jsonrpc":"2.0","method":"ping","id":78}"#);
        client_in.write_all(ping.as_bytes()).await.unwrap();
        drop(client_in);

        let mut reader = BufReader::new(client_out).lines();
        let first: Value = serde_json::from_str(&reader.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(first["error"]["code"], -32600);
        assert!(
            first["error"]["message"]
                .as_str()
                .unwrap()
                .contains("exceeds maximum length")
        );

        let second: Value = serde_json::from_str(&reader.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(second["id"], 77);
        assert_eq!(second["error"]["data"]["error_type"], "rate_limit_exceeded");

        let third: Value = serde_json::from_str(&reader.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(third["id"], 78);
        assert_eq!(third["result"]["pong"], true);

        server_task.await.unwrap().unwrap();
    }
}
