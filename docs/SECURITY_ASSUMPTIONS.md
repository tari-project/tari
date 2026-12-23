# Security assumptions

This file records the trust assumptions the code in this repository is built on. It exists so that people and
automated tools reviewing the code can tell a deliberate design choice from a defect.

It complements [SECURITY.md](../SECURITY.md), which describes how to report an issue and what is in scope.

## How to use this file

**If you are reviewing or scanning the code:**

- Read the entries below before you report a security finding.
- A finding that only works by breaking a listed assumption is expected behaviour, not a defect. Do not report it
  as one.
- A finding is still valid if it falls under an entry's **Not covered** line, or if you can show that the assumption
  itself is wrong or no longer matches the code. In that case cite the entry id and say why.
- If you rely on an assumption that is not listed here, say so in your report so it can be added or rejected.

**If you are changing the code:**

- A change that weakens or removes a listed assumption must update this file in the same pull request.
- A change that introduces a new trust relationship (one component accepting another's data or instructions without
  checking them) should add an entry.

## Adding or changing an entry

- Entries are added by pull request and count as decided once merged. Do not add an entry for behaviour that is still
  under discussion or has a fix in progress.
- Each entry has a stable id (`A-<AREA>-<NN>`). Ids are never reused; a withdrawn entry is moved to
  [Withdrawn entries](#withdrawn-entries) with the reason.
- Keep the fields below. **Not covered** is required: it states what the assumption does not excuse.

```
### A-<AREA>-<NN>: <one-line statement>

- **Assumption:** what is trusted, and by whom.
- **What that means:** what the trusted party can do as a result.
- **Not covered:** what the trusted party must still not be able to do.
- **Where:** the crates or modules it applies to.
- **Recorded:** date, and the pull request or issue where it was decided.
```

## Entries

### A-WALLET-01: The wallet trusts the base node it connects to for chain data

- **Assumption:** A wallet relies on its configured base node for the state of the chain: which outputs exist, which
  transactions are mined, the tip height and fee information. It does not validate the chain itself.
- **What that means:** A base node that lies can hide outputs or transactions from the wallet, report wrong
  confirmation status or balances, withhold submitted transactions, and learn which outputs the wallet asks about.
  Users who need stronger guarantees run their own base node.
- **Not covered:** The base node must not be able to obtain key material, make the wallet sign or broadcast a
  transaction the user did not ask for, crash the wallet, exhaust its memory or disk, or corrupt its database. Data
  from the base node is still untrusted input for parsing and size limits.
- **Where:** `base_layer/wallet`, `base_layer/transaction_components` (scanning and transaction submission clients),
  `applications/minotari_console_wallet`.
- **Recorded:** 2026-11-17.

### A-WALLET-02: The wallet only credits outputs it can spend on its own

- **Assumption:** The wallet counts an output as received funds only if it can spend it with its own keys alone. The
  wallet's own outputs are recognised by opening their encrypted data with its private view key, but a holder of that
  view key is not trusted to build outputs for it. Outputs opened with the private view key may have any script and
  type, except that a Nop script is refused unless the output is a burn, and they get the covenant check; the scanners
  still only store the script shapes they recognise. Outputs the user imports together with their keys are trusted as
  described in A-GRPC-01.
- **What that means:** Received outputs with a covenant, with a script that does not end in a key the wallet holds, or
  of a type other than standard or coinbase, are not stored. Multisig deposits are stored for the multisig flows but are
  not counted as spendable funds or recorded as received. Outputs stored by earlier versions are checked once against
  the script, type, covenant and provenance rules; those that fail are marked invalid and their receive records
  cancelled.
- **Not covered:** Anyone other than the user being able to get an output counted in the balance, selected for
  spending, or shown as received funds when the wallet cannot spend it alone, including through the scanners, recovery,
  or an output put back to unspent by TXO validation.
- **Where:** `base_layer/wallet` (`output_manager_service`, `utxo_scanner_service`, `transaction_service`),
  `base_layer/wallet_ffi`, `applications/minotari_console_wallet`.
- **Recorded:** 2026-12-01.

### A-SIGNER-01: Running the offline signer without a prompt is the operator's choice

- **Assumption:** The offline signer can run interactively, where a person confirms each request, or
  non-interactively, where it signs without asking. Choosing the non-interactive mode is a deployment decision, and
  the operator is then responsible for controlling what is delivered to the signer.
- **What that means:** In non-interactive mode there is no per-request human approval. The signer signs every
  request that passes its own checks. The console wallet's offline-payload signing commands and
  `sign-script-message` follow the same rule, and treat stdin that is not a terminal as non-interactive.
- **Not covered:** The checks the signer applies in either mode must hold, the summary shown in interactive mode must
  describe everything that is signed, and the interactive mode must not be bypassable without the operator selecting
  the non-interactive mode.
- **Where:** `applications/minotari_offline_signer`, `base_layer/transaction_components` (`offline_signing`),
  `applications/minotari_console_wallet` (offline-payload signing commands, `sign-script-message`).
- **Recorded:** 2026-11-17.

### A-SIGNER-02: The online wallet relies on the signature over a signed result

- **Assumption:** The online wallet records and broadcasts what a signed result file says (the recipients it shows in
  its history, the change output, the transaction) once the file passes `verify_signed_result` and the checks against
  the wallet's own records. For a version 7 request the offline signer signs the result, including its receipt, with
  the key that signed the request: the payload key the request names, otherwise the view key. The wallet verifies
  both signatures with a key it holds. A view-only wallet with an imported payload key accepts no other key; a wallet
  that holds the spend key derives every payload key and accepts a request under any of them. Results for version 5
  and 6 requests carry no signature and are accepted for a request the wallet signed.
- **What that means:** The signature detects a change made in transit by anyone without that key. It does not show
  who produced the file: every holder of the view key can produce a view-key signature, and the online wallet itself
  holds its payload key. Such a party can make the wallet record a wrong recipient or change output; it cannot move
  funds, as the transaction still needs spend-key signatures. An unsigned version 5 or 6 result can be changed by
  anyone, and a version 7 result by a holder of the key that signed its request, within what the checks in "Not
  covered" allow. In such a result:
  - its `tx_id` (to one the wallet does not use yet), its receipt, the memo stored with the change output and its
    `outputs` list are not checked;
  - the signed transaction is not validated before its inputs are locked and it is recorded. A file can keep the
    inputs, the sent and change hashes and the change output, and carry a kernel signature or offset that was
    changed. It passes every check and is recorded as completed, and the base node rejects the transaction. The
    broadcast then cancels the record and releases the inputs, so the file releases the locks of the prepared
    payload it names. The genuine result for that request is refused afterwards, as its `tx_id` is in use. Closing
    this needs the transaction validated before anything is locked;
  - the change output can be left out. A result with no change output and no change hashes passes. Its transaction
    is broadcast, but the change is not stored, and the balance stays too low until the wallet scans for its outputs
    again;
  - which output is recorded as sent can be changed. With several recipients the sent hashes can be reordered. With
    one recipient and no listed change, the change output can be recorded as the sent output.

  The request's expiry limits when the signer may sign, and the signer enforces it. The wallet does not refuse a
  result because it comes back after the request has expired: while the request's inputs are locked under its
  `tx_id`, the result is accepted, and refusing it would leave those inputs locked. Releasing a prepared payload's
  locks does not revoke a copy that was already signed: the result of a cancelled payload is still accepted while
  its inputs are `Unspent` and it has not expired (a version 5 payload never expires), and locks them again.
- **Not covered:** The file must not decide whether it is checked: a version 7 request is only answered by a signed
  result of the same version, and the request's version is covered by its own signature. Without the signing key it
  must not be possible to change any field of a version 7 result, its receipt included, or the request inside a
  result of any version, and have the wallet accept it. In every version, and before the wallet writes anything:
  - the transaction must spend exactly the request's inputs, each of them once;
  - there must be one distinct sent output per recipient, no output may be both sent and change, and every recorded
    hash must be an output of the transaction;
  - a result that lists change must carry the change output, and the change output must match its own contents: its
    hash recomputed from its fields, its commitment opening to its value under its mask key, its script paying to
    its script key, and its `script_lock_height` and `input_data`, which the hash does not cover, as the signer
    writes them (`0` and empty). No change output is stored whose commitment does not open to its stated value;
  - no record is created under a `tx_id` the wallet already has a record or outputs for;
  - if outputs are locked under the request's `tx_id`, the signed inputs must be exactly those outputs and all of
    them still locked; if none are, the request must not have expired (version 6 or later) and every input must be
    `Unspent`.

  A file that fails a check locks nothing, and releases nothing except in one case: the request is one the wallet
  signed and one of its own inputs is gone, and then only the outputs locked under that request's `tx_id` are
  released.
- **Where:** `base_layer/transaction_components` (`offline_signing`), `base_layer/wallet` (`transaction_service`,
  `output_manager_service`), `applications/minotari_offline_signer`, `applications/minotari_console_wallet`.
- **Recorded:** 2026-11-25.

### A-MULTISIG-01: Multisig co-signers trust the party that builds the spending transaction

- **Assumption:** A co-signer's signature covers the message fixed in the output's script when the output was
  created. It does not cover the recipient, amount or fee of the transaction that later spends the output.
  Co-signers trust whoever assembles that transaction.
- **What that means:** Once the required number of signatures exists, the party building the transaction decides
  where the funds go. A signature is valid for every output whose script has the same message and key, so
  co-signers should take the message from an output they know independently, not only from the party asking.
  With `--output-hash`, the console wallet's `sign-script-message` refuses unless its base node has that output
  unspent with this message and key; that does not tie the signature to it.
- **Not covered:** Spending with fewer signatures than the threshold, using a signature for a different output's
  script message, or a non-member producing an accepted signature.
- **Where:** `base_layer/transaction_components` (`multisig`, `key_manager`), `base_layer/wallet`,
  `applications/minotari_console_wallet`.
- **Recorded:** 2026-11-17.

### A-NET-01: One process serves one network

- **Assumption:** The network (mainnet, nextnet, a testnet, and so on) is set once when the process starts. Consensus
  hashing and domain separation read that process-wide value.
- **What that means:** Code that hashes or verifies consensus data without passing a network explicitly uses the
  network of the running process. Using data from another network in the same process is not supported.
- **Not covered:** Data from a remote peer on a different network being accepted as valid on this one.
- **Where:** `base_layer/transaction_components` (consensus hashers), `common`, `hashing`.
- **Recorded:** 2026-11-17.

### A-NET-02: An honest peer does not keep sending RPC requests the server rejects before a handler runs

- **Assumption:** A peer running a compatible version sends RPC requests that decode within the method's decode budget
  and fit the request size limit. A version mismatch or a client bug may cause a few rejections, but the client gives
  up or succeeds well before 10 within 10 minutes.
- **What that means:** An RPC server bans a peer for 10 minutes once 10 of its requests, across all its sessions on
  that RPC server, were rejected before a handler ran within 10 minutes (an oversized request, a request that does not
  decode, or a payload over its decode budget); a request that succeeds clears the count. A peer on an incompatible
  version that keeps calling can be banned for that time. The limits are set with
  `RpcServerBuilder::with_pre_handler_rejection_ban`.
  Messages over the request size limit that arrive while a response is streaming are ignored unread and do not count.
  A frame whose length prefix exceeds the codec's hard frame limit is a framing error: nothing is allocated for it, it
  ends the session, and it does not count.
- **Not covered:** A handler's own `BadRequest` (a semantically invalid request) and an admission refusal (`Busy`, see
  A-P2PRPC-01) must not count, and one peer must not be able to get another banned. A peer that sends a valid request
  between its bad ones (for example 9 bad to 1 valid) is never banned; each bad request still costs the server only a
  bounded decode-budget scan. The count is kept per RPC server: a base node runs more than one (the base node RPC server
  and the DHT one in `base_layer/p2p`), so a peer can reach one short of the limit on each without a ban. The limits are
  only set in code: node and wallet configuration cannot tune or disable the ban without a rebuild. The ban is keyed on
  the peer's node id, so a peer that rotates fresh identities (each under the limit) is never banned; the server keeps
  an entry for each such identity for up to one window, with no hard cap (each identity costs the peer a full Noise
  handshake).
- **Where:** `comms/core` (`protocol/rpc/server`, `protocol/rpc/status.rs`, `protocol/rpc/message.rs`).
- **Recorded:** 2026-12-17.

### A-GRPC-01: A gRPC client with valid credentials is trusted with the methods it can reach

- **Assumption:** The base node and wallet gRPC interfaces are administrative interfaces. Whoever can connect with
  valid credentials, to the methods the operator enabled, is acting for the operator. The operator is responsible
  for the bind address, authentication, TLS and the list of enabled methods. When self-signed TLS certificates are
  generated with `create-tls-certs`, the 10-year CA signing key (`node_ca.key` or `wallet_ca.key`) is retained in the
  application's config directory (mode `0600` on Unix) so the 2-year leaf certificates (`server.pem` / `server.key`) can be
  renewed via `create-tls-certs --renew-leaf` before expiry (an expired `server.pem` prevents startup while
  `grpc_tls_enabled = true`) without re-distributing the CA certificate to clients. The operator is
  responsible for the confidentiality of the config directory.
- **What that means:** An authenticated wallet gRPC client can spend funds, and can release the inputs locked by a
  prepared offline-signing payload with `CancelTransaction`. An authenticated base node gRPC client
  can call every enabled method, including expensive ones. Every entry in `grpc_credentials` grants the same full
  access to the enabled methods. When two or more credentials are configured and multiple clients share a non-loopback
  source IP (such as behind NAT or a Docker bridge), repeated authentication failures on one username can keep a
  healthy client on another username backed off until the failure window expires, because per-IP backoff only clears on
  login when every failure in the window targeted that same username. Loopback gRPC listeners (`127.0.0.1`, `::1`,
  `localhost`) are exempt from the plaintext Basic authentication check and rely on local host isolation. Because the local CA
  certificate has no name constraints, anyone who reads `node_ca.key` or `wallet_ca.key` from the config directory can
  mint leaf certificates accepted by any client that pins `node_ca.pem` or `wallet_ca.pem`. Running
  `create-tls-certs --renew-leaf` only rotates the leaf certificate and key (`server.pem` / `server.key`) under the same
  CA; if the config directory or CA key is leaked, the operator must delete the CA and leaf files, run
  `create-tls-certs` to generate a new CA, and re-distribute the new CA certificate to every client.
- **Not covered:** Reaching a method without the configured credentials, reaching a method the operator disabled,
  and anything an unauthenticated or remote peer-to-peer party can cause through these interfaces. Read-only methods
  the operator exposes publicly must stay bounded in cost. Private key files written by `create-tls-certs` must not be
  created world- or group-readable on Unix.
- **Where:** `applications/minotari_app_grpc`, `applications/minotari_node`, `applications/minotari_console_wallet`.
- **Recorded:** 2026-11-17; updated 2026-11-27 (#8417).

### A-GRPC-02: The miner, merge-mining proxy and node MCP server trust the base node they connect to

- **Assumption:** The base node a miner, merge-mining proxy or node MCP server connects to over gRPC is the operator's
  own, and so is the network path to it unless TLS is configured. These clients do not re-verify the block templates
  and blocks the node returns, including the coinbase and the merge-mining hash.
- **What that means:** A node the operator does not control, or anyone on a plaintext network path, can redirect
  mining rewards and read Basic credentials. Plaintext to a non-loopback host is allowed and logs a warning on each
  connect; it is never refused. Only `http://`, `https://` and `unix:` socket addresses are accepted. An `https://`
  address with no CA configured is verified against whichever tonic root features are compiled into the binary: the
  system store always, plus the bundled Mozilla (webpki) roots where `tls-webpki-roots` is enabled (the merge-mining
  proxy, and possibly other binaries in a workspace-wide build through Cargo feature unification). Any of those
  authorities can vouch for the node.
- **Not covered:** Sending credentials to a party they were not configured for: the merge-mining proxy's p2pool node
  receives only the `p2pool_grpc_*` credentials and TLS settings, never the base node's. The miner's p2pool
  connection gets the base node's credentials and TLS settings only when it reuses `base_node_grpc_address`; a
  prompted or default p2pool address gets none. Connecting in plaintext when
  TLS is configured. Unbounded memory from node responses (messages are capped at 8 MiB by default). Blocks returned
  by a p2pool node, which are still checked for the configured coinbase address.
- **Where:** `clients/rust/base_node_grpc_client`, `applications/minotari_miner`,
  `applications/minotari_merge_mining_proxy`, `applications/minotari_mcp_node`, `applications/minotari_app_utilities`.
- **Recorded:** 2026-11-25, in the pull request that added the base node gRPC client constructor.

### A-HTTP-01: The base node wallet query HTTP service is a public, unauthenticated service

- **Assumption:** The base node's wallet query HTTP service exists so that wallets can query a base node over the
  network. It is meant to be reachable by anyone, so it has no authentication and listens on all interfaces
  (`0.0.0.0`) unless `listen_ip` is set under `[base_node.http_wallet_query_service]`. Whether the port is reachable
  from outside the host is the operator's decision, made through `listen_ip`, firewall and router configuration.
- **What that means:** Anyone who can reach the port can read what the service returns (tip and header data, UTXO
  mined and spent status, transaction status, mempool fee statistics, burn output proofs) and can submit
  transactions through `/json_rpc`. All of this is public chain data or something any peer can already do over the
  peer-to-peer RPC interface, so unauthenticated access is not a privilege boundary. A node that is only reachable
  over Tor does not expose this port. The default `external_address` (`http://127.0.0.1:<port>`) is only the URL
  advertised to peers; it does not limit the bind address.
- **Not covered:** A caller must not be able to crash the node, exhaust its memory, CPU or disk, get a transaction
  into the mempool without full validation, or read anything that is not public chain or mempool data. Request
  bodies, query parameters and response sizes must stay bounded.
- **Where:** `applications/minotari_node` (`http`, `bootstrap.rs`, `config.rs`).
- **Recorded:** 2026-11-17, issue #7998.

### A-P2PRPC-01: A peer's Busy reply is taken at its word, and RPC decode-rate limits are per node id

- **Assumption:** A peer-to-peer RPC client accepts a `Busy` status that is the first reply to a request without
  checking it, and does not ban the peer for it: an honest server sends `Busy` when its admission hook refuses a
  request before decoding it. The base node's admission hook is a decode-bytes token bucket keyed by the requesting
  peer's node id.
- **What that means:** `Busy` is benign per request: a sync or discovery peer can answer some requests and decline
  any of them, including a later one in the same sync, with `Busy`, and is only dropped for that round, without a
  ban. A first-reply `Busy` also makes header, block and horizon sync try that peer after the others for 30 minutes;
  it never counts towards a ban. Horizon sync keeps the outputs already synced up to its checkpoint when a peer answers
  `Busy`, as it does on a timeout. Outputs are only verified once the set is complete, so a peer that streamed bad
  outputs and then answers a later request with `Busy` is tried last rather than short-banned; the next attempt's final
  check fails and restarts from height 1. A peer with many node ids gets one bucket per id; there is no global limit
  across peers.
- **Not covered:** A `Busy` status after the server has sent any response data for the request: the client turns it
  into a protocol error, which is banned as before. Decode memory per request, which the decode budget and session
  limits still bound. The bucket charges only the bytes and items admitted, or scanned for the decode budget; the
  cost of handling a request or streaming its reply (e.g. `sync_blocks`, `sync_utxos`) and requests for unsupported
  method ids are not charged. A handshake refusal for lack of sessions does not demote a peer, because a third party
  can cause it. Peers running older releases decode `Busy` as an unknown status and may short-ban a node that rate
  limits them; this is accepted.
- **Where:** `comms/core` (`protocol/rpc`: `admission.rs`, `client`), `comms/dht` (`network_discovery`),
  `base_layer/core` (`base_node/sync`), `applications/minotari_node` (`bootstrap.rs`).
- **Recorded:** 2026-12-14, in the pull request that added the RPC admission hook.

### A-MCP-01: The MCP caller acts for the operator within the tools the server exposes

- **Assumption:** The client of the base node and wallet MCP servers (normally an AI agent) is acting for the
  operator, within the tools the server exposes. Read-only tools are always exposed. Control tools (submitting
  blocks and transactions, transfers, atomic swaps, coin splits, claims and refunds) are exposed only when the
  operator starts the server with control operations enabled (`control_enabled`). The operator is responsible for
  who can talk to the server's stdio and for deciding whether to enable control operations.
- **What that means:** With control operations enabled, the agent can submit blocks and transactions through the node,
  and can move wallet funds, without a per-call human confirmation (the wallet server refuses to start with
  `require_confirmation` and control operations both set). The agent may be prompt-injected, including by text that
  reaches it through tool results. Text that comes from upstream (gRPC error messages, peer user agents, ban reasons,
  addresses and protocols, wallet failure messages) is cleaned of control and invisible format characters, capped in
  length, and quoted or labelled as untrusted (`upstream: "..."`, `untrusted_peer_claims`); it is not neutralised and
  can still carry instructions. On the wallet side, the damage is limited by a cumulative spend budget per server
  process (default 1,000,000 Tari) and a `fee_per_gram` ceiling (default 10,000 µT/g) on every fund-moving call, both
  configurable. Transfers, atomic swaps and coin splits are charged their amount plus an upper-bound estimate of their
  fee; claims and refunds are charged their fee estimate. A call that fails after funds may have left the wallet is
  still charged, as is a call the wallet accepts but reports as failed, so failed or unconfirmed attempts can also use
  up the budget. The budget is held in memory and a server restart resets it. It only limits calls made through the MCP
  server: an agent or process that can reach the wallet's gRPC interface directly (with the wallet's gRPC credentials if
  Basic authentication is enabled; see A-GRPC-01), or that can restart the MCP server, can bypass or reset it. When the
  wallet MCP server auto-launches a wallet, it connects only to the port that wallet reports, over TLS pinned to a CA
  generated for that run (the CA stays in memory; the server certificate and key are rewritten owner-only each run to
  `config/mcp_wallet` under the base path, a dir only the launched wallet uses; with an operator-configured CA nothing
  is generated and the wallet uses its own files), with Basic credentials generated for that run (never the configured
  ones, which other clients may know or an earlier run may have sent to an unverified listener), passed to the wallet
  only through its environment; the launched wallet must also refuse a call without credentials, or it is stopped, and
  if it exits the MCP server stops rather than reconnect to whatever binds its port next. Its per-request timeout
  applies only to read-only calls; streams and calls that move funds or change wallet state have none. For a wallet that
  is already listening or run separately, it uses the configured CA (refused unless the file is owned by the user or
  root and not writable by group or others; only owner and mode bits are checked, not macOS or Windows ACLs; the pin
  relies on the wallet's `server.key` being readable only by the wallet's user) and Basic credentials (a failed
  handshake or authentication is an error, with no plaintext fallback) and refuses plaintext to a non-loopback host
  unless `allow_insecure` is set. Without a configured CA, the wallet's identity is not verified: with the defaults it
  adopts an existing unauthenticated wallet on the configured loopback port, and configured Basic credentials are sent
  unencrypted to whatever holds that port (both with a warning), so any local process that binds the port first is
  trusted as the wallet. The node MCP server can authenticate to its base node (Basic credentials from the environment
  or a password file, and TLS); see A-GRPC-02.
- **Not covered:** Reaching a control tool when control operations are disabled, calling a gRPC method the server does
  not list as a tool, passing a discovered tool arguments its input schema does not accept, moving more than the
  configured spend budget or paying more than the fee ceiling through the MCP server, the wallet MCP server (when it
  launches the wallet itself) connecting or sending its credentials to anything but that wallet's pinned identity,
  connecting to a wallet that fails a configured CA or falling back to plaintext when a CA is configured, and making
  the server use unbounded memory through upstream data (stream results and peer text must stay bounded). A single
  request line from the client itself is not yet bounded by the stdio transport.
- **Where:** `applications/minotari_mcp_common`, `applications/minotari_mcp_node`, `applications/minotari_mcp_wallet`.
- **Recorded:** 2026-11-23.

### A-MMPROXY-01: The merge-mining proxy treats upstream monerod nodes as untrusted, and its listener as trusted miners only

- **Assumption:** The `monerod_url` entries, including the public defaults (many of them plain `http://`), are
  untrusted third parties. TLS to monerod deliberately skips certificate checks (PR #7060) so the proxy can fall back
  to raw IP addresses. The Tari coinbase and reward come over gRPC from the operator-configured base node, or from the
  p2pool node when `p2pool_enabled` is set (the proxy checks that its coinbase pays the configured wallet address),
  never from monerod. The listener (loopback by default) serves trusted miners; exposing it is the operator's choice.
- **What that means:** A monerod node can serve bad or stale templates or withhold responses, which costs
  merge-mining availability. The proxy moves on to another configured monerod when a request times out or fails, or
  when the response body is too large or not valid JSON (including empty or HTML error pages); a monerod that
  returns an error status with a JSON body, or a template the proxy rejects, stays selected. The client that
  forwards requests to monerod does not follow redirects, so monerod cannot point it at other hosts. Monerod cannot
  change the Tari coinbase or reward destination, but with `submit_to_origin` on (the default) a found block goes to
  monerod first, so a selected monerod can stop found Tari blocks from being submitted; running your own monerod
  avoids this, and setting `submit_to_origin = false` keeps the block from being sent to monerod (submission still
  waits for, and can fail on, monerod selection). The Monero side is exposed: monerod builds the Monero block
  template, so an untrusted or on-path monerod can pay the Monero block reward to someone else, and it sees
  `monerod_username`/`monerod_password` when `monerod_use_auth` is set (in cleartext over `http://`, and over
  `https://` too because certificates are not checked). Operators who care should run their own monerod (see the
  SECURITY note in `common/config/presets/f_merge_mining_proxy.toml`). Requests the proxy does not recognise are
  forwarded to monerod, which should run with `--restricted-rpc`.
- **Not covered:** A monerod response must not be able to crash the proxy. Each response body is read under a fixed
  raw-byte limit (`MAX_MONEROD_RESPONSE_BYTES`, 8 MiB) and the per-request monerod timeout; the parsed JSON tree for
  a body within the limit can be many times larger per in-flight request, which is accepted. Upstream data must not
  change the Tari coinbase or the reward destination.
- **Where:** `applications/minotari_merge_mining_proxy` (`proxy/inner.rs`, `proxy/utils.rs`, `run_merge_miner.rs`,
  `config.rs`).
- **Recorded:** 2026-11-25, PR #8434.

### A-BUILDER-01: Callers keep the key ids of builder-made recipient outputs to themselves

- **Assumption:** `TransactionBuilder` treats the sender offset key it reserves for a recipient spec as one the view
  key holder cannot learn, and counts it toward the rule that a transaction spending a spend-key-derived input keeps
  at least one sender offset key with the signer. That key's id (wrapped under the view key) still reaches the
  returned `FinalizedTransaction`: in every `RecipientKeys` mode it is each `sent_outputs` entry's
  `sender_offset_key_id` (crate private; `OutputPair` has no serde), and with `RecipientKeys::DiffieHellman` it is also
  embedded in that entry's `custom_recovery_key_id` and in the output's `commitment_mask_key_id` in `sent_outputs` and
  `spec_outputs`. When no change key stays inside the builder, the calling flow is trusted not to persist or export
  those key ids.
- **What that means:** A flow that stores those key ids, or hands them to a party holding only the view key, gives that
  party every sender offset key of a transaction without change, and with the published script offset, the spend key.
  The offline signer hands its recipients' key ids back to the online wallet; that is safe only because
  `with_change_required` keeps the change key with the signer, and dropping that requirement there would be unsafe.
- **Not covered:** The builder must still refuse such a transaction when every sender offset key was handed back by
  `reserve_sender_offset_keys` or derived by the host (`with_host_derived_partial_script_offset`), whatever the caller
  does with them.
- **Where:** `base_layer/transaction_components` (`transaction_builder`, `multisig`), `base_layer/wallet`.
- **Recorded:** 2026-11-25.

### A-CLOCK-01: A base node's clock is within one future time limit of honest peers

- **Assumption:** A base node measures the future time limit (FTL) for block timestamps from its own clock, and its
  ban decisions for that check rely on the clock being no more than one FTL offset (540 s on mainnet) behind the
  clocks of honest peers. Keeping the clock right is the operator's responsibility.
- **What that means:** A block that is beyond the limit by at most one more FTL offset is put down to clock skew: it
  is refused but not recorded as bad, a peer that relayed it once is not banned, and a sync peer that served its
  header is banned for the short period only. A node whose clock is further behind than that refuses blocks the network
  accepts, issues the long ban to the peers that send them, and falls out of sync until its clock is corrected.
- **Not covered:** A peer must not be able to change a node's view of the time. A block that is refused and not
  recorded as bad must not be resent without cost. A timestamp further ahead than the margin keeps the long ban.
  Inside the margin the node remembers the refused hash until the timestamp is within the limit (at most one FTL
  offset): in that time a copy from any peer is dropped before the proof of work check, reconciliation and
  `add_block`. The memory is bounded (32 hashes, 64 senders each), and its bounds are part of this entry:
  - Nothing is evicted. A hash is only forgotten once its timestamp is within the limit.
  - While 32 hashes are held, a further block within the margin is not remembered. It is dropped after the
    minimum-difficulty proof of work check, without being validated and without a ban, however often it is sent. Each
    copy costs the node that check; a block below the minimum difficulty keeps the long ban. This includes a block
    whose parent the node does not hold, which would otherwise have been kept as an orphan.
  - Resends are only tracked for the first 64 senders of a hash. One of them that sends the hash a second time gets
    the short ban. A later sender is not remembered and is never banned for resending; its copies are dropped before
    the proof of work check like any other.

  The check itself is not relaxed: a block beyond the limit on the local clock is never accepted.
- **Where:** `base_layer/core` (`validation/header`, `base_node/comms_interface`, `base_node/sync/header_sync`),
  `base_layer/transaction_components` (`ConsensusConstants::ftl`, `ftl_clock_skew_limit`).
- **Recorded:** 2026-11-24, pull request #8383.

### A-CONSENSUS-01: Nodes trust the pre-fork checkpoints and target caps shipped with the release

- **Assumption:** On MainNet and Esmeralda, the base node accepts a chain below the derived Monero coinbase activation
  height only if it has the block hashes listed in `base_layer/core/src/consensus/checkpoints/` (every 2,000 blocks on
  MainNet and every 200 on Esmeralda, plus the last block below the activation height), and only if no block between
  checkpoints has a RandomXM or Cuckaroo target above the pre-fork caps in the consensus constants. The lists and caps
  are generated from the canonical chain by `base_layer/core/examples/generate_pre_fork_checkpoints.rs` and are
  trusted as shipped. A node whose stored chain does not match is rewound to the last checkpoint it matches when it
  starts.
- **What that means:** Whoever controls the release decides which pre-fork history is valid. A wrong hash or a cap
  below a canonical block's target would make every upgraded node reject the canonical chain, so both are checked
  against a synced node's database, and the hashes against public nodes, before a release.
- **Not covered:** A peer must not be able to get a chain that misses a checkpoint, or exceeds a cap between
  checkpoints, accepted; nor get a header with no proof of work recorded as a bad block for missing a checkpoint.
  LocalNet, Igor, StageNet and NextNet have no checkpoints and no caps, so this protection does not extend to them.
- **Where:** `base_layer/core` (`consensus::checkpoints`, `validation::header`, `chain_storage` startup),
  `base_layer/transaction_components` (`consensus_constants`).
- **Recorded:** 2026-12-14.

### A-IDENTITY-01: The account that runs the node, and whoever can write above the identity directory, are trusted

- **Assumption:** The node and Tor identity files hold secret keys. On Unix the node only accepts an identity file that
  is a regular file, owned by the process's effective user or by root, with no other hard link and no group or other
  permissions. A symlink is followed: the checks apply to its target, and saves write next to the target so the link
  stays. A process running as root accepts an identity file of any owner, and rewriting it keeps that owner. A process that writes the identity (the node, not
  `minotari_peer_sync`) makes a directory holding it that is owned by that user owner-only (0700, keeping any setgid or
  sticky bit where the OS allows), including an operator-chosen shared directory such as `$HOME`; if the directory was
  writable by group or other it logs a louder warning asking the operator to verify the identity. A directory that is
  not tightened (owned by root, on a fixed-mode filesystem, or loaded by a process that does not write the identity) is
  accepted if it is owned by that user or root (any owner when running as root) and not writable by group or other.
  One that stays writable, or is owned by another non-root user, only gets a warning, so existing shared setups keep
  starting. Saving an identity is refused when the new file's reported mode is not
  owner-only after it is set to 0600. Every account that runs as that user, and every account that can rename or replace
  the directories above the identity directory, is trusted. On Windows none of this is checked: the node logs a warning
  and relies on the operator's file ACLs.
- **What that means:** Another process running as the same user, or one that can swap an ancestor directory, can read
  or replace the identity. So can another user who can write the identity directory, or a directory that a symlink to
  the identity passes through: the node only warns about such a directory. A node running as root trusts the
  identity files and directory of whichever user owns them. Running several applications as one user (as the Docker image does with uid 1000) puts
  them all inside this boundary. On Windows any account the ACLs allow can read or replace the identity. The Unix
  checks look only at the owner and mode bits: on macOS, extended ACLs (for example inherited from an ancestor
  directory) are not checked and can give other users access despite 0600/0700 modes, so the base path must not be
  under a directory with inheritable ACLs. Linux POSIX ACLs show up in the group bits through the mask, so such a
  file is refused and such a directory is tightened. When a root-owned or fixed-mode directory is accepted, other
  users can still list it and, on platforms without hard-link protection (macOS, BSD), hard-link the file, which
  makes startup refuse it (`HardLinked`). On network or fixed-mode filesystems (NFS with AUTH_SYS, CIFS, sshfs and
  other FUSE mounts, 9p/virtiofs) the owner and mode the node checks come from the server or mount options, not from
  a check the node can trust, so anyone with server-side access to the share is trusted too. Changes other users
  made to a previously writable directory before the first start that tightened it are not detected; the warning
  asks the operator to verify the identity files in it (the node id and onion service id are logged on load).
- **Not covered:** On Unix, another non-root user who cannot write the identity directory, or any directory a symlink
  to the identity passes through, must not be able to read the identity, make the node load an identity they chose,
  or make it truncate or replace some other file.
- **Where:** `applications/minotari_app_utilities` (`identity_management`), `applications/minotari_node`,
  `applications/minotari_peer_sync`.
- **Recorded:** 2026-12-14.

### A-IDENTITY-02: Rotating an identity is local, and nothing revokes the old key or onion on the network

- **Assumption:** Rotating an identity means moving its file aside so the node creates a new one on its next start. When
  a key may have leaked (for example a file that was readable by other users, which the node refuses with an error that
  leads with this advice; the Tor identity is only loaded, and so only refused, on a Tor hidden-service transport), the
  operator is trusted to rotate it and to tell anyone who pinned the old address or key.
- **What that means:** A leaked node secret key cannot be revoked across the network: moving the file aside gives the
  node a new key, but operators who pinned the old public key (in seed, forced-sync or monitored-peer lists) must be
  told separately. After a Tor rotation, seed, forced-sync and monitored-peer entries configured with the old onion keep
  pointing at it until they are updated; the Noise handshake still rejects anyone without the node key. Under a Tor
  hidden-service transport the node replaces every onion address in its claim with the one its hidden service hosts once
  the service is up, and configured onion addresses are ignored. If the node identity file is read-only (0400 or on a
  read-only filesystem) or mounted as a single file in a writable directory, the new onion address is advertised from
  memory only, with a warning, and is not persisted; a directory the node cannot write is a persist failure and the node
  exits. Under SOCKS5 the Tor identity file is unused and stored onion addresses are never removed, so a stale or leaked
  onion must be removed from the node identity file by hand.
- **Not covered:** Once its hidden service is up, the node must not advertise an onion other than the one it hosts.
  `minotari_peer_sync` with `--use-node-identity` must not advertise a wrong or stripped onion, and never rewrites the
  node's onion: over a Tor hidden-service transport it refuses to start unless the node's Tor identity file exists and
  the node identity's onion addresses are exactly the one Tor will host (the Tor identity's service id on the configured
  onion port); over plain TCP it refuses to start if the stored node identity holds an onion address, because loading it
  for TCP strips the onion and re-signs. If the node identity file is read-only or mounted as a single file in a
  writable directory, a Tor rotation leaves its stored onion stale, so that `minotari_peer_sync` setup stays refused
  until the file is made writable and the base node saves the new onion.
- **Where:** `applications/minotari_app_utilities` (`identity_management`), `applications/minotari_node` (`bootstrap`),
  `applications/minotari_peer_sync`.
- **Recorded:** 2026-12-18, PR #8501.

### A-TOR-01: The Tor control port the node is configured with is the operator's Tor

- **Assumption:** The Tor control server at `tor.control_address` is the operator's own Tor, normally reached over
  loopback TCP. (`/unix` addresses pass the loopback check, but the control client cannot dial them yet.) The node
  sends it `ADD_ONION` with the onion service private key in plaintext and, at startup, takes the SOCKS address from
  it. Whenever the control address is not loopback (for example Tor in a separate container), the operator also
  vouches for the network path to it: such addresses are allowed by default and log a warning at startup, and
  `tor.allow_non_loopback_control_address = false` refuses them. The node only authenticates the server with
  SAFECOOKIE against a cookie the server cannot choose: `cookie=@<path>` or `cookie=<hex>`.
- **What that means:** In every other mode, whoever answers on the control port is trusted: password authentication
  (including the libtor default on unix, a password on a loopback TCP port that is probed and then bound, so another
  process can take the port in between), `none`, and the first contact under `auto`. That party learns the onion
  private key, can supply the SOCKS address at startup, and on a first run (no persisted Tor identity) the key it
  generates through `ADD_ONION` is the one the node persists. `auto` is trust on first use at every process start,
  because the pinned method is held in memory only. A pinned `none` (configured, or `auto` detecting `NULL`) also
  trusts whoever answers on every reconnect: the node sends a bare `AUTHENTICATE` and then `ADD_ONION` with the
  persisted key. Even with the cookie path checks below, a process holding the port can name the legitimate cookie of
  another Tor instance that the node user can read and relay the SAFECOOKIE exchange to that Tor, since SAFECOOKIE has
  no channel binding. The same relay works against an explicit `cookie=@<path>` if the real Tor is reachable on
  another control endpoint at the same time. Operators who need the server authenticated should set `cookie=@<path>`
  and make sure the configured control port is the only one the matching Tor exposes. On Windows only the cookie path
  as given is checked: there are no directory checks and intermediate directory symlinks are followed, so Windows
  operators who need this should also set `cookie=@<path>`. Moving libtor to a unix-socket control port with cookie
  authentication is a known follow-up; it also needs the control client to support unix sockets.
- **Not covered:** Cookie bytes are never sent over the control connection: cookie authentication is SAFECOOKIE only,
  and a server whose `SERVERHASH` does not prove it knows the cookie is refused before `AUTHENTICATE`. `auto` does
  not fall back to plain `COOKIE` or `HASHEDPASSWORD`, and reads a server-named cookie file only if the path is
  absolute (not a Windows UNC or device path), is not a symlink, is named `control_auth_cookie` or
  `control.authcookie`, and is a regular file of exactly 32 bytes. On unix the path is canonicalised and the canonical
  path is what is read and pinned, so a later change to an intermediate symlink cannot redirect it. The cookie's
  directory must not be writable by group or others, and every ancestor directory must be owned by root or by the
  cookie file's owner and may be writable by group or others only if it is sticky (like `/tmp`). After the first
  successful authentication the detected method is pinned; when it is SAFECOOKIE, a process that takes over the port
  after a Tor restart cannot make the node re-detect, read a new path or send `ADD_ONION` to it. Startup gives up if
  the control port does not complete authentication within 60 seconds. Control-port replies are bounded: 64 KiB per
  line and 1 MiB per reply, whether a `250+` body or a run of `250-` lines, with every line (empty ones included)
  charged a fixed overhead. A reply over the limit drops the connection. At most 4 replies are queued for the client
  (reading pauses when the queue is full), and events keep only a short name, so one connection holds a few MiB of
  reply data at most (the queued replies, one being assembled and the one the client is reading) and the server
  cannot exhaust memory before it is authenticated. Malformed lines are logged truncated. Credentials and onion keys
  are redacted from trace logs. A control password containing CR or LF is rejected, so it cannot inject control
  commands.
- **Where:** `comms/core/src/tor`, `base_layer/p2p` (`tor_authentication.rs`, `transport.rs`, `initialization.rs`),
  `infrastructure/libtor`.
- **Recorded:** 2026-12-14, in the pull request that added SAFECOOKIE and pinned Tor control authentication.

### A-SIDECHAIN-01: A sidechain id proof shows knowledge of the sidechain key, not consent to one output

- **Assumption:** The knowledge proof in a sidechain feature's `SideChainId` shows that whoever made it knew the
  sidechain private key, for that feature's message: the validator node public key for a registration or exit, the
  claim public key for a burn, and the template's signature message for a template registration. For registrations,
  exits and template registrations the proof is also bound to the feature type and the network. Base layer consensus
  checks only that. Sidechains that need consent to a particular output are trusted to check it themselves.
- **What that means:** A proof can be copied, unchanged, onto another output with the same feature type, network and
  message: a new registration or exit by the same validator node key, or a new burn to the same claim key. In this
  release a burn's proof is the legacy form, a Schnorr signature over the claim public key bytes that is bound to
  neither the feature type nor the network. Any legacy-format proof over the same key bytes therefore verifies on a
  burn, as it did before the bound proof was introduced: for example an old-format registration or exit proof for a
  validator node key equal to the burn's claim key, or a burn proof from another network. Burns move to the bound
  proof at a scheduled fork, because nodes of earlier releases reject it.
- **Not covered:** For registrations, exits and template registrations: a proof made for one feature type verifying
  for another, a proof verifying on a network it was not made for, or a legacy-format proof being accepted. For all
  feature types: anyone without the sidechain private key producing a proof that verifies.
- **Where:** `base_layer/transaction_components` (`side_chain/sidechain_feature.rs`, `output_features.rs`,
  `validation/aggregate_body`).
- **Recorded:** 2026-12-15.

## Withdrawn entries

None.
