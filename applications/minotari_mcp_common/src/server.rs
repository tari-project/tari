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
//! Core MCP server implementation

use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::RwLock;

use crate::{
    config::McpConfig,
    error::{McpError, McpResult},
    input_sanitizer::InputSanitizer,
    prompts::{PromptInfo, PromptRegistry},
    resources::{ResourceInfo, ResourceRegistry},
    security::{PermissionLevel, SecurityContext},
    stdio_transport::StdioTransport,
    tools::{ToolInfo, ToolRegistry},
    transport::{
        InitializeParams,
        McpMessage,
        McpResponse,
        MessageHandler,
        PromptGetParams,
        ResourceReadParams,
        ToolCallParams,
    },
};

const MAX_IDENTIFIER_LEN: usize = 256;
const MAX_RESOURCE_URI_LEN: usize = 2048;

/// Core MCP server trait
#[async_trait]
pub trait McpServer: Send + Sync {
    async fn start(&self) -> McpResult<()>;
    async fn stop(&self) -> McpResult<()>;
    fn is_running(&self) -> bool;
    fn config(&self) -> &McpConfig;
}

/// MCP server implementation
pub struct McpServerImpl {
    config: McpConfig,
    security_context: Arc<RwLock<SecurityContext>>,
    input_sanitizer: Arc<InputSanitizer>,
    tool_registry: Arc<ToolRegistry>,
    resource_registry: Arc<ResourceRegistry>,
    prompt_registry: Arc<PromptRegistry>,
    running: Arc<RwLock<bool>>,
}

/// Builder for MCP server
pub struct McpServerBuilder {
    config: McpConfig,
    tool_registry: ToolRegistry,
    resource_registry: ResourceRegistry,
    prompt_registry: PromptRegistry,
}

impl McpServerBuilder {
    pub fn new(config: McpConfig) -> Self {
        Self {
            config,
            tool_registry: ToolRegistry::new(),
            resource_registry: ResourceRegistry::new(),
            prompt_registry: PromptRegistry::new(),
        }
    }

    pub fn with_tool_registry(mut self, registry: ToolRegistry) -> Self {
        self.tool_registry = registry;
        self
    }

    pub fn with_resource_registry(mut self, registry: ResourceRegistry) -> Self {
        self.resource_registry = registry;
        self
    }

    pub fn with_prompt_registry(mut self, registry: PromptRegistry) -> Self {
        self.prompt_registry = registry;
        self
    }

    pub fn build(self) -> McpResult<McpServerImpl> {
        // Validate configuration
        self.config.validate().map_err(McpError::config_error)?;

        let security_context = Arc::new(RwLock::new(SecurityContext::new(
            self.config.are_control_operations_enabled(),
            self.config.rate_limit_per_minute,
            self.config
                .get_audit_log_path()
                .map(|p| p.to_string_lossy().to_string()),
        )));
        let input_sanitizer = Arc::new(InputSanitizer::from_config(&self.config.input_sanitization));

        Ok(McpServerImpl {
            config: self.config,
            security_context,
            input_sanitizer,
            tool_registry: Arc::new(self.tool_registry),
            resource_registry: Arc::new(self.resource_registry),
            prompt_registry: Arc::new(self.prompt_registry),
            running: Arc::new(RwLock::new(false)),
        })
    }
}

impl McpServerImpl {
    fn build_message_handler(&self) -> ServerMessageHandler {
        ServerMessageHandler {
            security_context: self.security_context.clone(),
            input_sanitizer: self.input_sanitizer.clone(),
            request_timeout: Duration::from_secs(self.config.request_timeout_secs),
            tool_registry: self.tool_registry.clone(),
            resource_registry: self.resource_registry.clone(),
            prompt_registry: self.prompt_registry.clone(),
        }
    }
}

#[async_trait]
impl McpServer for McpServerImpl {
    async fn start(&self) -> McpResult<()> {
        if !self.config.should_start_server() {
            log::info!("MCP server disabled in configuration");
            return Ok(());
        }

        let mut running = self.running.write().await;
        if *running {
            return Err(McpError::server_error("Server is already running"));
        }

        let handler = self.build_message_handler();
        let transport = StdioTransport::new(Arc::new(handler));

        log::info!("Starting MCP server with stdio transport");
        log::info!(
            "Control operations enabled: {}",
            self.config.are_control_operations_enabled()
        );

        *running = true;
        drop(running);

        // Start the stdio transport (this will block until shutdown)
        let transport_result = transport.start().await;

        // Always clear `running` when the transport exits
        let mut running = self.running.write().await;
        *running = false;
        drop(running);

        transport_result
    }

    async fn stop(&self) -> McpResult<()> {
        let mut running = self.running.write().await;
        if !*running {
            return Ok(());
        }

        log::info!("Stopping MCP server");
        *running = false;
        Ok(())
    }

    fn is_running(&self) -> bool {
        self.running.try_read().map(|guard| *guard).unwrap_or(true)
    }

    fn config(&self) -> &McpConfig {
        &self.config
    }
}

/// Message handler implementation
struct ServerMessageHandler {
    security_context: Arc<RwLock<SecurityContext>>,
    input_sanitizer: Arc<InputSanitizer>,
    request_timeout: Duration,
    tool_registry: Arc<ToolRegistry>,
    resource_registry: Arc<ResourceRegistry>,
    prompt_registry: Arc<PromptRegistry>,
}

#[async_trait]
impl MessageHandler for ServerMessageHandler {
    async fn handle_message(&self, message: McpMessage) -> McpResult<McpResponse> {
        match message {
            McpMessage::Initialize { id, params } => self.handle_initialize(id, params).await,
            McpMessage::Ping { id } => Ok(McpResponse {
                id,
                result: Some(json!({})),
                error: None,
            }),
            McpMessage::ListTools { id } => self.handle_list_tools(id).await,
            McpMessage::CallTool { id, params } => self.handle_call_tool(id, params).await,
            McpMessage::ListResources { id } => self.handle_list_resources(id).await,
            McpMessage::ReadResource { id, params } => self.handle_read_resource(id, params).await,
            McpMessage::ListPrompts { id } => self.handle_list_prompts(id).await,
            McpMessage::GetPrompt { id, params } => self.handle_get_prompt(id, params).await,
        }
    }
}

impl ServerMessageHandler {
    fn validate_identifier(kind: &str, value: &str, max_len: usize) -> McpResult<()> {
        if value.is_empty() {
            return Err(McpError::invalid_request(format!("{kind} cannot be empty")));
        }
        if value.len() > max_len {
            return Err(McpError::invalid_request(format!(
                "{kind} too long ({} chars, max {max_len})",
                value.len()
            )));
        }
        if value.chars().any(char::is_control) {
            return Err(McpError::invalid_request(format!(
                "{kind} must not contain control characters"
            )));
        }
        Ok(())
    }

    async fn check_permission(
        &self,
        operation: &str,
        permission_level: PermissionLevel,
        request_data: Value,
    ) -> McpResult<()> {
        let mut security_context = self.security_context.write().await;
        let _session_id = security_context.check_permission(operation, permission_level, request_data)?;
        Ok(())
    }

    async fn handle_initialize(&self, id: Value, _params: InitializeParams) -> McpResult<McpResponse> {
        Ok(McpResponse {
            id,
            result: Some(json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {
                    "tools": {},
                    "resources": {},
                    "prompts": {}
                },
                "serverInfo": {
                    "name": "Tari MCP Server",
                    "version": "1.0.0"
                }
            })),
            error: None,
        })
    }

    async fn handle_list_tools(&self, id: Value) -> McpResult<McpResponse> {
        let tools: Vec<ToolInfo> = self.tool_registry.list_tools();

        Ok(McpResponse {
            id,
            result: Some(json!({
                "tools": tools
            })),
            error: None,
        })
    }

    async fn handle_call_tool(&self, id: Value, params: ToolCallParams) -> McpResult<McpResponse> {
        Self::validate_identifier("Tool name", &params.name, MAX_IDENTIFIER_LEN)?;

        // Sanitize tool arguments with the server's configured sanitizer before processing
        let sanitized_arguments = if let Some(args) = params.arguments {
            Some(self.input_sanitizer.sanitize_input(&args)?)
        } else {
            None
        };

        // Charge rate limits before returning ToolNotFound so unknown-tool floods are still rate-limited
        let permission_level = self
            .tool_registry
            .get_permission_level(&params.name)
            .unwrap_or(PermissionLevel::ReadOnly);
        let request_data = json!({
            "tool": params.name,
            "arguments": sanitized_arguments
        });
        self.check_permission(&format!("tool:{}", params.name), permission_level, request_data)
            .await?;

        // Apply the server request timeout only to read-only calls; state-changing Control/Privileged calls
        // (such as hardware-wallet transfers or atomic swaps returning pre_image/output_hash) intentionally run to
        // completion so callers do not lose post-broadcast results.
        let exec_future = self
            .tool_registry
            .execute_tool(&params.name, sanitized_arguments.unwrap_or(Value::Null));
        let result = if self.request_timeout.is_zero() || permission_level != PermissionLevel::ReadOnly {
            exec_future.await?
        } else {
            tokio::time::timeout(self.request_timeout, exec_future)
                .await
                .map_err(|_| {
                    McpError::tool_execution_failed(format!(
                        "Tool '{}' timed out after {}s",
                        params.name,
                        self.request_timeout.as_secs()
                    ))
                })??
        };

        Ok(McpResponse {
            id,
            result: Some(json!({
                "content": [
                    {
                        "type": "text",
                        "text": result.to_string()
                    }
                ]
            })),
            error: None,
        })
    }

    async fn handle_list_resources(&self, id: Value) -> McpResult<McpResponse> {
        let resources: Vec<ResourceInfo> = self.resource_registry.list_resources();

        Ok(McpResponse {
            id,
            result: Some(json!({
                "resources": resources
            })),
            error: None,
        })
    }

    async fn handle_read_resource(&self, id: Value, params: ResourceReadParams) -> McpResult<McpResponse> {
        Self::validate_identifier("Resource URI", &params.uri, MAX_RESOURCE_URI_LEN)?;
        self.check_permission(
            &format!("resource:{}", params.uri),
            PermissionLevel::ReadOnly,
            json!({ "uri": params.uri }),
        )
        .await?;

        let read_future = self.resource_registry.read_resource(&params.uri);
        let content = if self.request_timeout.is_zero() {
            read_future.await?
        } else {
            tokio::time::timeout(self.request_timeout, read_future)
                .await
                .map_err(|_| {
                    McpError::resource_access_failed(format!(
                        "Resource '{}' read timed out after {}s",
                        params.uri,
                        self.request_timeout.as_secs()
                    ))
                })??
        };

        Ok(McpResponse {
            id,
            result: Some(json!({
                "contents": [
                    {
                        "uri": params.uri,
                        "mimeType": "application/json",
                        "text": content.to_string()
                    }
                ]
            })),
            error: None,
        })
    }

    async fn handle_list_prompts(&self, id: Value) -> McpResult<McpResponse> {
        let prompts: Vec<PromptInfo> = self.prompt_registry.list_prompts();

        Ok(McpResponse {
            id,
            result: Some(json!({
                "prompts": prompts
            })),
            error: None,
        })
    }

    async fn handle_get_prompt(&self, id: Value, params: PromptGetParams) -> McpResult<McpResponse> {
        Self::validate_identifier("Prompt name", &params.name, MAX_IDENTIFIER_LEN)?;
        let sanitized_arguments = if let Some(args) = params.arguments {
            Some(self.input_sanitizer.sanitize_input(&args)?)
        } else {
            None
        };
        self.check_permission(
            &format!("prompt:{}", params.name),
            PermissionLevel::ReadOnly,
            json!({ "prompt": params.name, "arguments": sanitized_arguments }),
        )
        .await?;

        let content = self.prompt_registry.get_prompt(&params.name, sanitized_arguments)?;

        Ok(McpResponse {
            id,
            result: Some(json!({
                "messages": content.messages
            })),
            error: None,
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]

    use super::*;
    use crate::{
        config::InputSanitizationConfig,
        prompts::{McpPrompt, MessageRole, PromptContent, text_message},
        resources::McpResource,
        tools::McpTool,
    };

    struct EchoTool;

    #[async_trait]
    impl McpTool for EchoTool {
        fn name(&self) -> &str {
            "echo"
        }

        fn description(&self) -> &str {
            "Echoes sanitized arguments"
        }

        fn permission_level(&self) -> PermissionLevel {
            PermissionLevel::ReadOnly
        }

        fn input_schema(&self) -> Value {
            json!({ "type": "object" })
        }

        async fn execute(&self, params: Value) -> McpResult<Value> {
            Ok(params)
        }
    }

    struct HangingTool;

    #[async_trait]
    impl McpTool for HangingTool {
        fn name(&self) -> &str {
            "hang"
        }

        fn description(&self) -> &str {
            "Never completes"
        }

        fn permission_level(&self) -> PermissionLevel {
            PermissionLevel::ReadOnly
        }

        fn input_schema(&self) -> Value {
            json!({ "type": "object" })
        }

        async fn execute(&self, _params: Value) -> McpResult<Value> {
            std::future::pending::<McpResult<Value>>().await
        }
    }

    struct SlowControlWriteTool;

    #[async_trait]
    impl McpTool for SlowControlWriteTool {
        fn name(&self) -> &str {
            "slow_swap"
        }

        fn description(&self) -> &str {
            "Simulates a slow state-changing wallet write"
        }

        fn permission_level(&self) -> PermissionLevel {
            PermissionLevel::Control
        }

        fn input_schema(&self) -> Value {
            json!({ "type": "object" })
        }

        async fn execute(&self, _params: Value) -> McpResult<Value> {
            tokio::time::sleep(Duration::from_secs(2)).await;
            Ok(json!({ "output_hash": "abcd" }))
        }
    }

    struct StaticJsonResource;

    #[async_trait]
    impl McpResource for StaticJsonResource {
        fn uri(&self) -> &str {
            "tari://status"
        }

        fn name(&self) -> &str {
            "status"
        }

        fn description(&self) -> &str {
            "Static test status"
        }

        fn mime_type(&self) -> &str {
            "application/json"
        }

        async fn read(&self) -> McpResult<Value> {
            Ok(json!({ "ok": true }))
        }
    }

    struct HangingResource;

    #[async_trait]
    impl McpResource for HangingResource {
        fn uri(&self) -> &str {
            "tari://hang"
        }

        fn name(&self) -> &str {
            "hang"
        }

        fn description(&self) -> &str {
            "Never completes"
        }

        fn mime_type(&self) -> &str {
            "application/json"
        }

        async fn read(&self) -> McpResult<Value> {
            std::future::pending::<McpResult<Value>>().await
        }
    }

    struct EchoPrompt;

    impl McpPrompt for EchoPrompt {
        fn name(&self) -> &str {
            "greet"
        }

        fn description(&self) -> &str {
            "Echoes prompt note"
        }

        fn arguments_schema(&self) -> Option<Value> {
            None
        }

        fn generate(&self, args: Option<Value>) -> McpResult<PromptContent> {
            let note = args
                .as_ref()
                .and_then(|v| v.get("note"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            Ok(PromptContent {
                messages: vec![text_message(MessageRole::User, note)],
            })
        }
    }

    fn build_test_handler(config: McpConfig) -> ServerMessageHandler {
        let mut tools = ToolRegistry::new();
        tools.register(Box::new(EchoTool));
        tools.register(Box::new(HangingTool));
        tools.register(Box::new(SlowControlWriteTool));

        let mut resources = ResourceRegistry::new();
        resources.register(Box::new(StaticJsonResource));
        resources.register(Box::new(HangingResource));

        let mut prompts = PromptRegistry::new();
        prompts.register(Box::new(EchoPrompt));

        McpServerBuilder::new(config)
            .with_tool_registry(tools)
            .with_resource_registry(resources)
            .with_prompt_registry(prompts)
            .build()
            .unwrap()
            .build_message_handler()
    }

    #[tokio::test]
    async fn configured_input_sanitization_limits_apply_to_tools_and_prompts() {
        let config = McpConfig {
            enabled: true,
            input_sanitization: InputSanitizationConfig {
                max_string_length: 16,
                ..Default::default()
            },
            ..Default::default()
        };
        let handler = build_test_handler(config);

        let too_long_tool = handler
            .handle_message(McpMessage::CallTool {
                id: json!(1),
                params: ToolCallParams {
                    name: "echo".to_string(),
                    arguments: Some(json!({ "note": "a".repeat(20) })),
                },
            })
            .await;
        assert!(matches!(too_long_tool, Err(McpError::InvalidRequest(_))));

        let too_long_prompt = handler
            .handle_message(McpMessage::GetPrompt {
                id: json!(2),
                params: PromptGetParams {
                    name: "greet".to_string(),
                    arguments: Some(json!({ "note": "b".repeat(20) })),
                },
            })
            .await;
        assert!(matches!(too_long_prompt, Err(McpError::InvalidRequest(_))));

        let ok_prompt = handler
            .handle_message(McpMessage::GetPrompt {
                id: json!(3),
                params: PromptGetParams {
                    name: "greet".to_string(),
                    arguments: Some(json!({ "note": "hi &amp; bye" })),
                },
            })
            .await
            .unwrap();
        assert_eq!(ok_prompt.result.unwrap()["messages"][0]["content"], "hi & bye");
    }

    #[tokio::test]
    async fn read_resource_get_prompt_and_unknown_tool_enforce_rate_limit_and_uri_validation() {
        let config = McpConfig {
            enabled: true,
            rate_limit_per_minute: 2,
            ..Default::default()
        };
        let handler = build_test_handler(config);

        // Control characters in resource URI are rejected before touching registries or rate quota.
        let bad_uri = handler
            .handle_message(McpMessage::ReadResource {
                id: json!(1),
                params: ResourceReadParams {
                    uri: "tari://status\u{0000}".to_string(),
                },
            })
            .await;
        assert!(matches!(bad_uri, Err(McpError::InvalidRequest(_))));

        handler
            .handle_message(McpMessage::ReadResource {
                id: json!(2),
                params: ResourceReadParams {
                    uri: "tari://status".to_string(),
                },
            })
            .await
            .unwrap();

        handler
            .handle_message(McpMessage::GetPrompt {
                id: json!(3),
                params: PromptGetParams {
                    name: "greet".to_string(),
                    arguments: None,
                },
            })
            .await
            .unwrap();

        let third_read = handler
            .handle_message(McpMessage::ReadResource {
                id: json!(4),
                params: ResourceReadParams {
                    uri: "tari://status".to_string(),
                },
            })
            .await;
        assert!(matches!(third_read, Err(McpError::RateLimitExceeded)));

        let unknown_tool_flood = handler
            .handle_message(McpMessage::CallTool {
                id: json!(5),
                params: ToolCallParams {
                    name: "nonexistent".to_string(),
                    arguments: None,
                },
            })
            .await;
        assert!(matches!(unknown_tool_flood, Err(McpError::RateLimitExceeded)));
    }

    #[tokio::test(start_paused = true)]
    async fn request_timeout_bounds_read_only_calls_without_dropping_control_writes() {
        let config = McpConfig {
            enabled: true,
            control_enabled: true,
            request_timeout_secs: 1,
            ..Default::default()
        };
        let handler = build_test_handler(config);

        let tool_err = handler
            .handle_message(McpMessage::CallTool {
                id: json!(1),
                params: ToolCallParams {
                    name: "hang".to_string(),
                    arguments: None,
                },
            })
            .await
            .unwrap_err();
        assert!(tool_err.to_string().contains("timed out after 1s"), "{tool_err}");

        let resource_err = handler
            .handle_message(McpMessage::ReadResource {
                id: json!(2),
                params: ResourceReadParams {
                    uri: "tari://hang".to_string(),
                },
            })
            .await
            .unwrap_err();
        assert!(
            resource_err.to_string().contains("timed out after 1s"),
            "{resource_err}"
        );

        // State-changing Control calls run past request_timeout_secs so post-broadcast results are preserved.
        let control_resp = handler
            .handle_message(McpMessage::CallTool {
                id: json!(3),
                params: ToolCallParams {
                    name: "slow_swap".to_string(),
                    arguments: None,
                },
            })
            .await
            .unwrap();
        let text = control_resp.result.unwrap()["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(text.contains("output_hash"), "{text}");
    }
}
