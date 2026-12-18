# Minotari Wallet MCP Server

A Model Context Protocol (MCP) server that provides AI agents with secure access to Tari wallet functionality.

## Features

### Security-First Design
- **Local-only binding**: Server only binds to loopback addresses (127.0.0.1) for security
- **Permission levels**: Separate read-only and control operations with explicit user consent
- **Rate limiting**: Configurable request rate limits per process
- **Audit logging**: Optional comprehensive logging of all operations

### Wallet Operations

#### Tools (Direct Actions)
- **balance_check**: Get current wallet balance and status
- **transaction_history**: Retrieve transaction history with filtering
- **transfer**: Send Tari to another address (requires control permission)
- **burn_transaction**: Create burn transactions (requires control permission)
- **coin_split**: Split coins for better UTXO management (requires control permission)
- **address_info**: Get detailed address information

#### Resources (Data Access)
- **simple_balance**: Current balance information
- **transaction_list**: Recent transactions

#### Prompts (AI Guidance)
- **balance_check**: Complete wallet overview guidance
- **send_transaction**: Step-by-step transaction guidance
- **transaction_troubleshooting**: Help with transaction issues
- **wallet_recovery**: Wallet recovery procedures

## Installation

Build from source:

```bash
cargo build --release -p minotari_mcp_wallet
```

## Configuration

### Command Line Options

```bash
minotari_mcp_wallet --help
```

### Environment Variables

- `MINOTARI_WALLET_MCP_ENABLED`: Enable MCP server
- `MINOTARI_WALLET_MCP_CONTROL_ENABLED`: Enable control operations (dangerous)
- `MINOTARI_WALLET_MCP_BIND_ADDRESS`: Server bind address (default: 127.0.0.1)
- `MINOTARI_WALLET_MCP_PORT`: Server port (default: 8081)
- `MINOTARI_WALLET_MCP_MAX_CONNECTIONS`: Max concurrent connections (default: 5)
- `MINOTARI_WALLET_MCP_TIMEOUT`: Request timeout in seconds (default: 60)
- `MINOTARI_WALLET_MCP_RATE_LIMIT`: Max requests per minute per process (default: 30)
- `MINOTARI_WALLET_MCP_AUDIT_LOGGING`: Enable audit logging
- `MINOTARI_WALLET_MCP_AUDIT_LOG_PATH`: Audit log file path
- `MINOTARI_WALLET_GRPC_ADDRESS`: Wallet gRPC endpoint (default: 127.0.0.1:18143)
- `MINOTARI_WALLET_GRPC_TIMEOUT` / `--wallet-grpc-timeout`: Per-request timeout in seconds for read-only wallet calls
  (default: 10). Streams and calls that move funds or change wallet state have none
- `MINOTARI_WALLET_GRPC_USERNAME` / `--wallet-grpc-username`: Wallet gRPC Basic authentication username
- `MINOTARI_WALLET_GRPC_PASSWORD` / `--wallet-grpc-password-file`: Wallet gRPC Basic authentication password (from env
  or an owner-only file)
- `MINOTARI_WALLET_GRPC_TLS_CA_PATH` / `--wallet-grpc-tls-ca-path`: PEM CA certificate pinned for the wallet's gRPC TLS
  (connects over `https://`); the file must be owned by you (or root) and not writable by group or others. An
  auto-launched wallet otherwise gets a fresh TLS identity pinned for each run, written owner-only to
  `config/mcp_wallet` under the base path (the wallet's own `config/wallet` is not touched). With auto-launch and this
  CA set, the wallet's `server.pem` must list `127.0.0.1` as a subject alternative name (the wallet's `create-tls-certs`
  command does unless `--san` replaces the defaults). The pin is only as strong as the wallet's `server.key` is
  private: `create-tls-certs` now writes it `0600`, but releases before that wrote it world-readable
  (GHSA-69jv-q76h-hw8f), so `chmod 600` an older key and keep `config/wallet` at `0700`
- `MINOTARI_WALLET_GRPC_ALLOW_INSECURE` / `--wallet-grpc-allow-insecure`: Allow plaintext `http://` to a non-loopback
  wallet host
- `MINOTARI_MCP_WALLET_PASSWORD` / `--wallet-password-file`: Console wallet password for auto-launch (from env or an
  owner-only file)
- `MINOTARI_WALLET_MCP_SPEND_BUDGET` / `--mcp-spend-budget`: Most µT the server may move out of the wallet in total
  per process, fees included (default: 1000000000000, i.e. 1,000,000 Tari)
- `MINOTARI_WALLET_MCP_MAX_FEE_PER_GRAM` / `--mcp-max-fee-per-gram`: Highest fee per gram, in µT, any fund-moving call
  may use (default: 10000)
- `MINOTARI_WALLET_MCP_REQUIRE_CONFIRMATION`: Not supported. The server cannot ask a person to confirm a call, so it
  refuses to start when this is set together with control operations

## Usage

### Basic Setup

1. **Start your Tari wallet with gRPC enabled**:
   ```bash
   minotari_console_wallet --enable-grpc
   ```

2. **Start the MCP server in read-only mode** (safe):
   ```bash
   minotari_mcp_wallet --mcp-enabled
   ```

3. **For control operations** (allows spending - use with caution):
   ```bash
   minotari_mcp_wallet --mcp-enabled --mcp-control-enabled --mcp-spend-budget 10000000
   ```

### AI Integration

Connect your AI agent to the MCP server at `http://127.0.0.1:8081` using the Model Context Protocol.

Example MCP client configuration:
```json
{
  "servers": {
    "tari-wallet": {
      "command": "minotari_mcp_wallet",
      "args": ["--mcp-enabled"],
      "env": {
        "MINOTARI_WALLET_MCP_ENABLED": "true"
      }
    }
  }
}
```

## Security Considerations

### ⚠️ IMPORTANT SECURITY NOTES

1. **Control Operations**: When `--mcp-control-enabled` is set, AI agents can spend your funds. Only enable this in fully trusted environments.

2. **Network Binding**: The server only binds to localhost (127.0.0.1) for security. Do not modify this unless you understand the risks.

3. **Spend Limits**: There is no per-call confirmation. Every transfer, atomic swap, coin split, claim and refund
   counts against a spend budget for the life of the server process (`--mcp-spend-budget`, default 1,000,000 Tari).
   Each call is charged its amount plus an upper-bound estimate of its fee, and the server refuses calls the remaining
   budget cannot cover. `--mcp-max-fee-per-gram` (default 10,000 µT) caps the fee rate of every such call. Set the
   budget to what you are prepared to lose. Failed or unconfirmed attempts can also use up the budget, and restarting
   the server resets it. The budget only limits calls made through the MCP server: an agent or process that can reach
   the wallet's gRPC interface directly (with the wallet's gRPC credentials if Basic authentication is enabled), or
   that can restart the MCP server, can bypass or reset it.

4. **gRPC Authentication & Auto-Launched Wallets**: Provide credentials via `MINOTARI_WALLET_GRPC_USERNAME` and `MINOTARI_WALLET_GRPC_PASSWORD` (or `--wallet-grpc-password-file`), and `MINOTARI_MCP_WALLET_PASSWORD` (or `--wallet-password-file`) for the console wallet password, so secrets are never exposed in process argument lists (`--wallet-password` is deprecated). An auto-launched wallet always gets a per-run random gRPC password from the MCP server; configured credentials are only used for a wallet that is already running or run separately. Graceful termination (`SIGINT` / `SIGTERM`) stops the auto-launched wallet process; if the MCP server is killed with an untrappable signal (`SIGKILL`), the orphaned wallet keeps running with that per-run password and holds the wallet SQLite database lock, so subsequent MCP server restarts will fail (`exited before passing identify check` or authentication mismatch on the configured port) until the orphaned wallet process is stopped manually.

5. **Audit Logging**: Enable audit logging in production environments to track all operations.

### Recommended Settings

**For Development/Testing**:
```bash
minotari_mcp_wallet --mcp-enabled --mcp-audit-logging
```

**For AI Integration (Read-Only)**:
```bash
minotari_mcp_wallet --mcp-enabled --mcp-audit-logging --mcp-rate-limit 10
```

**For Trusted AI Control** (use with extreme caution):
```bash
minotari_mcp_wallet --mcp-enabled --mcp-control-enabled --mcp-spend-budget 10000000 --mcp-audit-logging
```

## Development

### Architecture

The server is built on the `minotari_mcp_common` framework and integrates with the Tari wallet via gRPC.

```
┌─────────────────┐    ┌──────────────────┐    ┌─────────────────┐
│   AI Agent      │───▶│   MCP Server     │───▶│  Tari Wallet    │
│   (Claude, etc) │    │   (This App)     │    │   (gRPC API)    │
└─────────────────┘    └──────────────────┘    └─────────────────┘
```

### Adding New Tools

1. Create a new tool in `src/tools/`
2. Implement the `McpTool` trait
3. Register it in `src/tools/mod.rs`
4. Add appropriate tests

### Testing

```bash
cargo test -p minotari_mcp_wallet
```

## Troubleshooting

### Common Issues

1. **Connection refused**: Ensure the Tari wallet is running with gRPC enabled
2. **Permission denied**: Check that control operations are enabled if needed
3. **Rate limited**: Adjust `--mcp-rate-limit` if hitting limits
4. **Timeout errors**: Increase `--mcp-timeout` for slow operations

### Logs

Check logs in `log/application.log` for detailed operation information.

## License

BSD-3-Clause - see LICENSE file for details.
