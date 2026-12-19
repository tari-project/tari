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
//! Stdio-based MCP transport following JSON-RPC 2.0 specification
//!
//! This module implements the Model Context Protocol (MCP) stdio transport
//! which uses standard input/output streams for communication. All messages
//! are JSON-RPC 2.0 formatted and line-delimited. Logs go to stderr only.

use std::{
    iter::Peekable,
    str::Chars,
    sync::{Arc, LazyLock},
    time::Duration,
};

use serde_json::Value;
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufWriter},
    sync::mpsc,
};

use crate::{
    error::{McpError, McpResult},
    transport::{
        BoundedLine,
        BoundedLineReader,
        MAX_MCP_LINE_BYTES,
        McpMessage,
        McpResponse,
        MessageHandler,
        check_duplicate_keys,
        extract_top_level_request_id,
    },
};

/// Upper bound on malformed JSON inputs eligible for heuristic repair. Larger payloads (such as 8 MiB hex-encoded
/// blocks) are machine-serialized JSON that parse on the first `serde_json` pass without multi-pass repair allocations.
const MAX_JSON_REPAIR_BYTES: usize = 64 * 1024;

static UNQUOTED_KEY_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r#"([{,]\s*)([A-Za-z_]\w*)(\s*:)"#).expect("valid unquoted key regex"));

static TRAILING_COMMA_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r#",\s*([}\]])"#).expect("valid trailing comma regex"));

/// Stdio transport implementation for MCP
pub struct StdioTransport {
    message_handler: Arc<dyn MessageHandler>,
}

impl StdioTransport {
    pub fn new(message_handler: Arc<dyn MessageHandler>) -> Self {
        Self { message_handler }
    }

    /// Start the stdio transport
    pub async fn start(&self) -> McpResult<()> {
        // Setup graceful shutdown
        let (shutdown_tx, mut shutdown_rx) = mpsc::unbounded_channel();

        // Handle platform-specific signals
        let shutdown_tx_clone = shutdown_tx.clone();
        #[cfg(unix)]
        {
            use tokio::signal;
            tokio::spawn(async move {
                let mut sigint = signal::unix::signal(signal::unix::SignalKind::interrupt())
                    .expect("Failed to install SIGINT handler");
                let mut sigterm = signal::unix::signal(signal::unix::SignalKind::terminate())
                    .expect("Failed to install SIGTERM handler");

                tokio::select! {
                    _ = sigint.recv() => {
                        log::info!("Received SIGINT, shutting down gracefully");
                    }
                    _ = sigterm.recv() => {
                        log::info!("Received SIGTERM, shutting down gracefully");
                    }
                }
                let _ = shutdown_tx_clone.send(());
            });
        }

        #[cfg(windows)]
        {
            tokio::spawn(async move {
                if let Err(e) = tokio::signal::ctrl_c().await {
                    log::error!("Failed to install Ctrl+C handler: {e}");
                    return;
                }
                log::info!("Received Ctrl+C, shutting down gracefully");
                let _ = shutdown_tx_clone.send(());
            });
        }

        self.run(
            tokio::io::stdin(),
            tokio::io::stdout(),
            &mut shutdown_rx,
            Duration::from_secs(10),
        )
        .await;

        log::info!("MCP stdio transport stopped");
        Ok(())
    }

    /// Serve line-delimited JSON-RPC from `reader` to `writer` until EOF, a write error or a shutdown signal
    async fn run<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
        &self,
        reader: R,
        writer: W,
        shutdown_rx: &mut mpsc::UnboundedReceiver<()>,
        heartbeat: Duration,
    ) {
        self.run_with_max_line_bytes(reader, writer, shutdown_rx, heartbeat, MAX_MCP_LINE_BYTES)
            .await;
    }

    async fn run_with_max_line_bytes<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
        &self,
        reader: R,
        writer: W,
        shutdown_rx: &mut mpsc::UnboundedReceiver<()>,
        heartbeat: Duration,
        max_line_bytes: usize,
    ) {
        // `BoundedLineReader::next_line` only awaits `BufReader::fill_buf`, so a heartbeat tick mid-line preserves
        // every byte read so far while capping per-line memory to `max_line_bytes` before JSON parsing.
        let mut lines = BoundedLineReader::new(reader, max_line_bytes);
        let mut writer = BufWriter::new(writer);

        log::info!("MCP stdio transport started");

        // Send a keepalive/heartbeat every 10 seconds to prevent client timeout
        let mut heartbeat_interval = tokio::time::interval(heartbeat);
        heartbeat_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = shutdown_rx.recv() => {
                    log::info!("Shutdown signal received, terminating");
                    break;
                }
                _ = heartbeat_interval.tick() => {
                    log::debug!("Heartbeat tick - connection alive");
                    continue;
                }
                result = lines.next_line() => {
                    if !self.process_read_result(result, max_line_bytes, &mut writer).await {
                        break;
                    }
                }
            }
        }
    }

    async fn process_read_result<W: AsyncWrite + Unpin>(
        &self,
        result: std::io::Result<BoundedLine>,
        max_line_bytes: usize,
        writer: &mut BufWriter<W>,
    ) -> bool {
        let response = match result {
            Ok(BoundedLine::Eof) => {
                log::info!("Client disconnected (EOF)");
                return false;
            },
            Ok(BoundedLine::TooLong { max_bytes }) => {
                log::warn!("Rejected oversized MCP stdio line (> {max_bytes} bytes)");
                Some(self.serialize_mcp_error(
                    &McpError::invalid_request(format!("Request line exceeds maximum length of {max_bytes} bytes")),
                    None,
                ))
            },
            Ok(BoundedLine::InvalidUtf8) => {
                log::warn!("Rejected invalid UTF-8 MCP stdio line");
                Some(self.serialize_mcp_error(&McpError::invalid_request("Request line is not valid UTF-8"), None))
            },
            Ok(BoundedLine::Line(line)) => {
                let line_content = line.trim();
                if line_content.is_empty() {
                    return true;
                }
                log::debug!("Received message: {line_content}");
                self.handle_json_message_with_limit(line_content, max_line_bytes).await
            },
            Err(e) => {
                log::error!("Failed to read from stdin: {e}");
                return false;
            },
        };

        if let Some(response_json) = response {
            Self::write_response_frame(writer, &response_json).await
        } else {
            true
        }
    }

    async fn write_response_frame<W: AsyncWrite + Unpin>(writer: &mut BufWriter<W>, response_json: &str) -> bool {
        if let Err(e) = writer.write_all(response_json.as_bytes()).await {
            log::error!("Failed to write response: {e}");
            return false;
        }
        if let Err(e) = writer.write_all(b"\n").await {
            log::error!("Failed to write newline: {e}");
            return false;
        }
        if let Err(e) = writer.flush().await {
            log::error!("Failed to flush output: {e}");
            return false;
        }
        log::debug!("Sent response: {response_json}");
        log::info!("Response sent successfully to client");
        true
    }

    /// Handle a JSON message with robust parsing and error recovery
    #[cfg(test)]
    async fn handle_json_message(&self, line: &str) -> Option<String> {
        self.handle_json_message_with_limit(line, MAX_MCP_LINE_BYTES).await
    }

    async fn handle_json_message_with_limit(&self, line: &str, max_line_bytes: usize) -> Option<String> {
        if line.len() > max_line_bytes {
            let err =
                McpError::invalid_request(format!("Request line exceeds maximum length of {max_line_bytes} bytes"));
            return Some(self.serialize_mcp_error(&err, None));
        }

        // Extract top-level ID as fallback when parsing fails, without matching nested argument keys
        let mut request_id = extract_top_level_request_id(line);
        let message_result = match check_duplicate_keys(line).map(|()| serde_json::from_str::<McpMessage>(line)) {
            Err(duplicate_key) => Err(duplicate_key),
            Ok(Ok(message)) => Ok(message),
            Ok(Err(_)) => {
                log::debug!("Initial JSON parse failed, attempting repair");
                match self.repair_and_parse_json(line) {
                    Some(repaired) => {
                        log::debug!("JSON repair successful: {repaired}");
                        request_id = extract_top_level_request_id(&repaired).or(request_id);
                        check_duplicate_keys(&repaired).and_then(|()| {
                            serde_json::from_str::<McpMessage>(&repaired)
                                .map_err(|e| McpError::invalid_request(format!("JSON repair failed: {e}")))
                        })
                    },
                    None => Err(McpError::invalid_request("Unable to repair malformed JSON")),
                }
            },
        };

        let response = match message_result {
            Ok(message) => {
                request_id = Some(message.id().clone());
                self.message_handler.handle_message(message).await
            },
            Err(e) => {
                log::warn!("Message parsing failed: {e}");
                Err(e)
            },
        };

        let response_json = match response {
            Ok(resp) => match serde_json::to_string(&resp) {
                Ok(json) => json,
                Err(e) => {
                    log::error!("Failed to serialize response: {e}");
                    self.create_error_response(Value::Null, -32603, "Internal error: serialization failed")
                },
            },
            Err(e) => {
                log::warn!("Request failed: {} ({})", e, e.error_type_name());
                self.serialize_mcp_error(&e, request_id)
            },
        };

        Some(response_json)
    }

    fn serialize_mcp_error(&self, err: &McpError, request_id: Option<Value>) -> String {
        match serde_json::to_string(&err.to_json_rpc_error(request_id.clone())) {
            Ok(json) => json,
            Err(ser_err) => {
                log::error!("Failed to serialize error response: {ser_err}");
                self.create_error_response(
                    request_id.unwrap_or(Value::Null),
                    -32603,
                    "Internal error: error serialization failed",
                )
            },
        }
    }

    /// Attempt to repair common JSON malformations from AI agents without mutating URLs, fractional numbers, booleans,
    /// `null`, or leading zeros inside quoted string literals.
    fn repair_and_parse_json(&self, input: &str) -> Option<String> {
        if input.len() > MAX_JSON_REPAIR_BYTES {
            return None;
        }

        let stripped = strip_comments_and_normalize_single_quotes(input);
        let segments = split_into_segments_with_html_quotes(&stripped);

        let mut repaired = String::with_capacity(stripped.len());
        let mut iter = segments.into_iter().peekable();
        while let Some(segment) = iter.next() {
            match segment {
                JsonSegment::Quoted(quoted) => {
                    repaired.push_str(&decode_quoted_html_entities(&quoted));
                },
                JsonSegment::Plain(plain) => {
                    let followed_by_quoted = matches!(iter.peek(), Some(JsonSegment::Quoted(_)));
                    repaired.push_str(&repair_plain_segment(&plain, followed_by_quoted));
                },
            }
        }

        if repaired == input { None } else { Some(repaired) }
    }

    /// Create a JSON-RPC error response
    fn create_error_response(&self, id: Value, code: i32, message: &str) -> String {
        let error_response = McpResponse {
            id,
            result: None,
            error: Some(crate::transport::McpErrorResponse {
                code,
                message: message.to_string(),
                data: None,
            }),
        };

        serde_json::to_string(&error_response).unwrap_or_else(|_| {
            r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"Internal error"}}"#.to_string()
        })
    }
}

enum JsonSegment {
    Plain(String),
    Quoted(String),
}

fn strip_comments_and_normalize_single_quotes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '"' => copy_double_quoted_literal(&mut chars, &mut out),
            '/' if chars.peek() == Some(&'/') => skip_line_comment(&mut chars, &mut out),
            '/' if chars.peek() == Some(&'*') => skip_block_comment(&mut chars),
            '\'' => convert_or_keep_single_quoted(&mut chars, &mut out),
            other => out.push(other),
        }
    }

    out
}

fn copy_double_quoted_literal(chars: &mut Peekable<Chars<'_>>, out: &mut String) {
    out.push('"');
    let mut escaped = false;
    for inner in chars.by_ref() {
        out.push(inner);
        if escaped {
            escaped = false;
        } else if inner == '\\' {
            escaped = true;
        } else if inner == '"' {
            break;
        } else {
            // Normal character inside double-quoted literal
        }
    }
}

fn skip_line_comment(chars: &mut Peekable<Chars<'_>>, out: &mut String) {
    let _ = chars.next();
    for ch in chars.by_ref() {
        if ch == '\n' {
            out.push('\n');
            break;
        }
    }
}

fn skip_block_comment(chars: &mut Peekable<Chars<'_>>) {
    let _ = chars.next();
    while let Some(ch) = chars.next() {
        if ch == '*' && chars.peek() == Some(&'/') {
            let _ = chars.next();
            break;
        }
    }
}

fn convert_or_keep_single_quoted(chars: &mut Peekable<Chars<'_>>, out: &mut String) {
    let mut probe = chars.clone();
    let mut converted = String::new();
    let mut escaped = false;
    let mut closed = false;

    for inner in probe.by_ref() {
        if escaped {
            escaped = false;
            if inner == '\'' {
                converted.push('\'');
            } else {
                converted.push('\\');
                converted.push(inner);
            }
        } else if inner == '\\' {
            escaped = true;
        } else if inner == '\'' {
            closed = true;
            break;
        } else if inner == '"' {
            converted.push('\\');
            converted.push('"');
        } else {
            converted.push(inner);
        }
    }

    if closed {
        *chars = probe;
        out.push('"');
        out.push_str(&converted);
        out.push('"');
    } else {
        out.push('\'');
    }
}

fn split_into_segments_with_html_quotes(input: &str) -> Vec<JsonSegment> {
    let initial = split_double_quoted_segments(input);
    let has_plain_html_quote = initial
        .iter()
        .any(|seg| matches!(seg, JsonSegment::Plain(p) if p.contains("&quot;")));
    if has_plain_html_quote {
        let mut expanded = String::with_capacity(input.len());
        for seg in initial {
            match seg {
                JsonSegment::Plain(p) => expanded.push_str(&p.replace("&quot;", "\"")),
                JsonSegment::Quoted(q) => expanded.push_str(&q),
            }
        }
        split_double_quoted_segments(&expanded)
    } else {
        initial
    }
}

fn split_double_quoted_segments(input: &str) -> Vec<JsonSegment> {
    let mut segments = Vec::new();
    let mut plain = String::new();
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '"' {
            if !plain.is_empty() {
                segments.push(JsonSegment::Plain(std::mem::take(&mut plain)));
            }
            let mut quoted = String::new();
            copy_double_quoted_literal(&mut chars, &mut quoted);
            segments.push(JsonSegment::Quoted(quoted));
        } else {
            plain.push(ch);
        }
    }

    if !plain.is_empty() {
        segments.push(JsonSegment::Plain(plain));
    }

    segments
}

fn decode_quoted_html_entities(quoted: &str) -> String {
    if let Some(inner) = quoted.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        // Decode `&quot;` to an escaped `\"` inside JSON strings and decode `&amp;` last so `&amp;lt;` stays `&lt;`.
        let decoded = inner
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\\\"")
            .replace("&#39;", "'")
            .replace("&apos;", "'")
            .replace("&amp;", "&");
        format!("\"{decoded}\"")
    } else {
        quoted.to_string()
    }
}

fn repair_plain_segment(plain: &str, followed_by_quoted: bool) -> String {
    let decoded = plain
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    let numbers_fixed = normalize_leading_zero_integers(&decoded);
    let keys_quoted = UNQUOTED_KEY_RE.replace_all(&numbers_fixed, r#"$1"$2"$3"#);
    let commas_removed = TRAILING_COMMA_RE.replace_all(&keys_quoted, "$1");
    quote_unquoted_values(&commas_removed, followed_by_quoted)
}

fn normalize_leading_zero_integers(plain: &str) -> String {
    let mut out = String::with_capacity(plain.len());
    let mut chars = plain.chars().peekable();
    let mut prev: Option<char> = None;

    while let Some(ch) = chars.next() {
        let starts_padded_int = ch == '0' &&
            chars.peek().is_some_and(char::is_ascii_digit) &&
            !prev.is_some_and(|p| p == '.' || p.is_ascii_alphanumeric() || p == '_');
        if starts_padded_int {
            let mut digits = String::from('0');
            while let Some(&d) = chars.peek() {
                if d.is_ascii_digit() {
                    digits.push(d);
                    let _ = chars.next();
                } else {
                    break;
                }
            }
            let normalized = digits.trim_start_matches('0');
            let emit = if normalized.is_empty() { "0" } else { normalized };
            out.push_str(emit);
            prev = emit.chars().last();
        } else {
            out.push(ch);
            prev = Some(ch);
        }
    }

    out
}

fn quote_unquoted_values(plain: &str, followed_by_quoted: bool) -> String {
    let mut out = String::with_capacity(plain.len());
    let mut chars = plain.char_indices().peekable();
    let mut in_quotes = false;
    let mut escaped = false;

    while let Some((_, ch)) = chars.next() {
        out.push(ch);
        if in_quotes {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quotes = false;
            } else {
                // Inside quoted key
            }
            continue;
        }
        if ch == '"' {
            in_quotes = true;
            continue;
        }
        if ch == ':' {
            rewrite_value_after_colon(plain, &mut chars, followed_by_quoted, &mut out);
        }
    }

    out
}

fn rewrite_value_after_colon(
    plain: &str,
    chars: &mut Peekable<std::str::CharIndices<'_>>,
    followed_by_quoted: bool,
    out: &mut String,
) {
    while let Some(&(_, ws)) = chars.peek() {
        if ws.is_whitespace() {
            out.push(ws);
            let _ = chars.next();
        } else {
            break;
        }
    }
    let Some(&(val_start, first_ch)) = chars.peek() else {
        return;
    };
    if matches!(first_ch, '{' | '[' | '"' | ',' | '}' | ']') {
        return;
    }

    let mut val_end = plain.len();
    while let Some(&(i, ch)) = chars.peek() {
        if matches!(ch, ',' | '}' | ']') {
            val_end = i;
            break;
        }
        let _ = chars.next();
    }

    let raw_span = plain.get(val_start..val_end).unwrap_or_default();
    if val_end == plain.len() && followed_by_quoted {
        out.push_str(raw_span);
        return;
    }

    let trimmed = raw_span.trim_end();
    let trailing_ws = raw_span.get(trimmed.len()..).unwrap_or_default();
    let is_json_primitive = matches!(trimmed, "" | "true" | "false" | "null") ||
        serde_json::from_str::<serde_json::Number>(trimmed).is_ok();
    if is_json_primitive {
        out.push_str(raw_span);
    } else {
        let escaped = trimmed.replace('\\', "\\\\").replace('"', "\\\"");
        out.push('"');
        out.push_str(&escaped);
        out.push('"');
        out.push_str(trailing_ws);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]

    use async_trait::async_trait;
    use tokio::io::AsyncBufReadExt;

    use super::*;
    use crate::transport::{McpMessage, MessageHandler};

    struct TestMessageHandler;

    #[async_trait]
    impl MessageHandler for TestMessageHandler {
        async fn handle_message(&self, message: McpMessage) -> McpResult<McpResponse> {
            Ok(McpResponse {
                id: message.id().clone(),
                result: Some(serde_json::json!({"test": "response"})),
                error: None,
            })
        }
    }

    /// Records the length of each tools/call `block_hex` argument it receives
    #[derive(Default)]
    struct RecordingHandler {
        block_hex_lens: std::sync::Mutex<Vec<usize>>,
    }

    #[async_trait]
    impl MessageHandler for RecordingHandler {
        async fn handle_message(&self, message: McpMessage) -> McpResult<McpResponse> {
            let id = message.id().clone();
            if let McpMessage::CallTool { params, .. } = message {
                let len = params
                    .arguments
                    .as_ref()
                    .and_then(|a| a.get("block_hex"))
                    .and_then(|v| v.as_str())
                    .map_or(0, str::len);
                self.block_hex_lens.lock().unwrap().push(len);
            }
            TestMessageHandler.handle_message(McpMessage::ListTools { id }).await
        }
    }

    #[tokio::test]
    async fn a_line_with_a_repeated_key_is_refused_before_the_handler() {
        let handler = Arc::new(RecordingHandler::default());
        let transport = StdioTransport::new(handler.clone());

        let repeated = r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"Transfer","arguments":{"recipients":[{"address":"A","address":"B","amount":1}]}}}"#;
        let response = transport.handle_json_message(repeated).await.unwrap();
        assert!(response.contains(r#"duplicate key \"address\""#), "{response}");
        assert!(response.contains(r#""id":7"#), "{response}");
        assert!(handler.block_hex_lens.lock().unwrap().is_empty());

        // The same key in two sibling objects is fine
        let siblings = r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"Transfer","arguments":{"recipients":[{"address":"A","amount":1},{"address":"B","amount":2}]}}}"#;
        transport.handle_json_message(siblings).await.unwrap();
        assert_eq!(handler.block_hex_lens.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_line_split_across_heartbeats_arrives_whole() {
        let handler = Arc::new(RecordingHandler::default());
        let transport = StdioTransport::new(handler.clone());
        let (mut client, server) = tokio::io::duplex(4096);
        let (_shutdown_tx, mut shutdown_rx) = mpsc::unbounded_channel();

        let block_hex = "ab".repeat(100_000);
        let line = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"SubmitBlock","arguments":{{"block_hex":"{block_hex}"}}}}}}"#
        ) + "\n";
        let writer = async move {
            for chunk in line.as_bytes().chunks(line.len() / 10 + 1) {
                client.write_all(chunk).await.unwrap();
                // Longer than the heartbeat, so ticks fire while the line is part read
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            // Dropping the client end closes the stream, which ends `run`
        };

        tokio::join!(
            transport.run(server, tokio::io::sink(), &mut shutdown_rx, Duration::from_millis(5)),
            writer
        );
        assert_eq!(*handler.block_hex_lens.lock().unwrap(), vec![block_hex.len()]);
    }

    #[tokio::test]
    async fn oversized_line_across_heartbeats_is_rejected_and_next_line_still_succeeds() {
        let handler = Arc::new(RecordingHandler::default());
        let transport = StdioTransport::new(handler.clone());
        let (client_in, server_in) = tokio::io::duplex(128);
        let (server_out, client_out) = tokio::io::duplex(4096);
        let (_shutdown_tx, mut shutdown_rx) = mpsc::unbounded_channel();

        let writer = async move {
            let mut client_in = client_in;
            let oversized = format!(
                "{}\n",
                format_args!(
                    r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"SubmitBlock","arguments":{{"block_hex":"{}"}}}}}}"#,
                    "ab".repeat(600)
                )
            );
            for chunk in oversized.as_bytes().chunks(90) {
                client_in.write_all(chunk).await.unwrap();
                tokio::time::sleep(Duration::from_millis(6)).await;
            }
            let valid = format!(
                "{}\n",
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"SubmitBlock","arguments":{"block_hex":"abcd"}}}"#
            );
            client_in.write_all(valid.as_bytes()).await.unwrap();
        };

        let (_, responses) = tokio::join!(
            transport.run_with_max_line_bytes(server_in, server_out, &mut shutdown_rx, Duration::from_millis(3), 512,),
            async move {
                writer.await;
                let mut reader = tokio::io::BufReader::new(client_out).lines();
                let first: Value = serde_json::from_str(&reader.next_line().await.unwrap().unwrap()).unwrap();
                let second: Value = serde_json::from_str(&reader.next_line().await.unwrap().unwrap()).unwrap();
                (first, second)
            }
        );

        assert_eq!(responses.0["error"]["code"], -32600);
        assert!(
            responses.0["error"]["message"]
                .as_str()
                .unwrap()
                .contains("exceeds maximum length of 512 bytes")
        );
        assert_eq!(responses.1["id"], 2);
        assert_eq!(responses.1["result"]["test"], "response");
        assert_eq!(*handler.block_hex_lens.lock().unwrap(), vec![4]);
    }

    #[tokio::test]
    async fn test_json_repair_unquoted_keys() {
        let transport = StdioTransport::new(Arc::new(TestMessageHandler));

        let malformed = r#"{name: "test", id: 123}"#;
        let repaired = transport.repair_and_parse_json(malformed).unwrap();
        assert_eq!(repaired, r#"{"name": "test", "id": 123}"#);
    }

    #[tokio::test]
    async fn test_json_repair_trailing_commas() {
        let transport = StdioTransport::new(Arc::new(TestMessageHandler));

        let malformed = r#"{"name": "test", "id": 123,}"#;
        let repaired = transport.repair_and_parse_json(malformed).unwrap();
        assert_eq!(repaired, r#"{"name": "test", "id": 123}"#);
    }

    #[tokio::test]
    async fn test_json_repair_html_entities() {
        let transport = StdioTransport::new(Arc::new(TestMessageHandler));

        let malformed = r#"{"message": "AT&amp;T &lt;test&gt;"}"#;
        let repaired = transport.repair_and_parse_json(malformed).unwrap();
        assert_eq!(repaired, r#"{"message": "AT&T <test>"}"#);
    }

    #[tokio::test]
    async fn test_valid_json_unchanged() {
        let transport = StdioTransport::new(Arc::new(TestMessageHandler));

        let valid = r#"{"jsonrpc": "2.0", "id": 1, "method": "test"}"#;
        let result = transport.repair_and_parse_json(valid);
        assert!(result.is_none()); // Valid JSON should not be "repaired"
    }

    #[test]
    fn json_repair_preserves_urls_decimals_booleans_null_and_zero_prefixed_strings() {
        let transport = StdioTransport::new(Arc::new(TestMessageHandler));

        let malformed = r#"{
            uri: "http://127.0.0.1:18142/status", // trailing comment
            resource: "tari://node/chain_metadata",
            block_comment_in_str: "keep /* this */ intact",
            amount: 0.05,
            padded_int: 007,
            enabled: true,
            disabled: false,
            optional: null,
            hex_id: "001234",
            status: active,
        }"#;
        let repaired = transport.repair_and_parse_json(malformed).unwrap();
        let parsed: Value = serde_json::from_str(&repaired).unwrap();

        assert_eq!(parsed["uri"], "http://127.0.0.1:18142/status");
        assert_eq!(parsed["resource"], "tari://node/chain_metadata");
        assert_eq!(parsed["block_comment_in_str"], "keep /* this */ intact");
        assert_eq!(parsed["amount"], 0.05);
        assert_eq!(parsed["padded_int"], 7);
        assert_eq!(parsed["enabled"], true);
        assert_eq!(parsed["disabled"], false);
        assert!(parsed["optional"].is_null());
        assert_eq!(parsed["hex_id"], "001234");
        assert_eq!(parsed["status"], "active");
    }

    #[test]
    fn json_repair_skips_inputs_above_repair_byte_cap() {
        let transport = StdioTransport::new(Arc::new(TestMessageHandler));
        let huge_malformed = format!(r#"{{"data": "{}",}}"#, "a".repeat(MAX_JSON_REPAIR_BYTES));
        assert!(transport.repair_and_parse_json(&huge_malformed).is_none());
    }
}
