All notable changes to this project will be documented in this file. See [standard-version](https://github.com/conventional-changelog/standard-version) for commit guidelines.
## [6.3.0](https://github.com/tari-project/tari/compare/v6.2.0...v6.3.0) (2026-12-08)

### Features

* **wallet:** support SOCKS proxy ([#8437](https://github.com/tari-project/tari/issues/8437)) ([57766e7](https://github.com/tari-project/tari/commit/57766e700cd1784d73e2e7dd25fcfeb6a850f150))
* **node-grpc-client:** config constructor with safe defaults ([#8433](https://github.com/tari-project/tari/issues/8433)) ([4b1bd8d](https://github.com/tari-project/tari/commit/4b1bd8daf22cc3573f3f87a3dffb4563174d5213))
* **node:** log effective paths at startup and warn on unset HOME fallback ([#8039](https://github.com/tari-project/tari/issues/8039)) ([#8272](https://github.com/tari-project/tari/issues/8272)) ([43bfc3f](https://github.com/tari-project/tari/commit/43bfc3fc477c1f963ab34020ce83c103411b993c))
* **offline-signing:** dedicated payload signing key, strict mode and payload expiry ([#8399](https://github.com/tari-project/tari/issues/8399)) ([efdcd85](https://github.com/tari-project/tari/commit/efdcd8586f817bbc24338d1b4acf82d5dadec26d)), closes [#1](https://github.com/tari-project/tari/issues/1)
* **wallet:** add per-method allow-list for console wallet gRPC ([#8016](https://github.com/tari-project/tari/issues/8016)) ([#8418](https://github.com/tari-project/tari/issues/8418)) ([d48066d](https://github.com/tari-project/tari/commit/d48066d7aa698985868e778181db106ed69b0c4f))
* **header-sync:** refresh cached chain metadata after a rewind ([#8329](https://github.com/tari-project/tari/issues/8329)) ([86cd133](https://github.com/tari-project/tari/commit/86cd133d1d695d2b167c7c48295116317b950c12))
* **mmr:** validate leaf position and bounds in MerkleProof::verify and fix leaf index lookups ([#8294](https://github.com/tari-project/tari/issues/8294)) ([254f716](https://github.com/tari-project/tari/commit/254f716e08a42b42b92424ce2d2b36c80858fa17))

### Bug Fixes

* **core:** align pruned peer sync eligibility between Listening and DecideNextSync ([#8374](https://github.com/tari-project/tari/issues/8374)) ([22cab28](https://github.com/tari-project/tari/commit/22cab28e2586ce2c9119bd81995e0af38ca0120a))
* **core:** bound P2P wallet RPC reads to committed chain snapshots ([#8366](https://github.com/tari-project/tari/issues/8366)) ([4d41c65](https://github.com/tari-project/tari/commit/4d41c657bfe261d23080b4d4ceb6197b849611a8))
* **liveness:** drop relayed or encrypted ping-pong messages and harden chain metadata sync ([#8355](https://github.com/tari-project/tari/issues/8355)) ([a8bce82](https://github.com/tari-project/tari/commit/a8bce82cd305c5880d1df86606052d6513df3f95))
* **mempool:** exclude submitting peer from RPC propagation and reject kernel-less txs early ([#8376](https://github.com/tari-project/tari/issues/8376)) ([9519fdb](https://github.com/tari-project/tari/commit/9519fdbe1d0c0229b961bcce00f0f68164efbbc0)), closes [/github.com/tari-project/tari/pull/8376#discussion_r4694140297](https://github.com/tari-project//github.com/tari-project/tari/pull/8376/issues/discussion_r4694140297)
* **merge-mining-proxy:** bound HTTP ingress, sanitize framing, and cap template cache ([#8372](https://github.com/tari-project/tari/issues/8372)) ([59c2252](https://github.com/tari-project/tari/commit/59c225298c530807a6f8f475e9d3d2b089d6b882))
* **wallet:** verify the signed offline transaction before using it ([#8349](https://github.com/tari-project/tari/issues/8349)) ([ec378b3](https://github.com/tari-project/tari/commit/ec378b3d08369cce78ff1e853c1895a8f3885cef))
* **console-wallet:** avoid mpsc::channel(0) panic when make_it_rain computes zero transactions ([#8408](https://github.com/tari-project/tari/issues/8408)) ([17fefea](https://github.com/tari-project/tari/commit/17fefeab8ee2fdc196cf764377bb8d1ca9c54e6e))
* **grpc:** enforce exact range proof size and consensus body weight bounds at gRPC boundary ([#8413](https://github.com/tari-project/tari/issues/8413)) ([db55651](https://github.com/tari-project/tari/commit/db55651559d491bf3f1d9d59245b06090510a4a2))
* **transaction_components:** require exactly m multisig signatures and strict script parsing ([#8331](https://github.com/tari-project/tari/issues/8331)) ([e1eb873](https://github.com/tari-project/tari/commit/e1eb873c6f50db1b82bc328606d07d8277c21622))
* **wallet:** a one-off migration on first start marks previously stored outputs the wallet cannot spend on its own as invalid and cancels their transaction records
* **wallet:** harden which scanned and imported outputs the wallet credits, and keep outputs it cannot spend on its own out of the balance and coin selection
* **wallet:** keep unmined rejected transactions out of broadcast queue ([#8379](https://github.com/tari-project/tari/issues/8379)) ([5acb79f](https://github.com/tari-project/tari/commit/5acb79ffdd04952c320c5b92760c4ba9a595893d))
* **app_utilities:** write identity files atomically and only when changed ([#8423](https://github.com/tari-project/tari/issues/8423)) ([13bf382](https://github.com/tari-project/tari/commit/13bf382561c722cdf85af234c7c5d10074724c6d))
* **base-node:** rebuild the chain from the moved store, not the temp dir ([#8317](https://github.com/tari-project/tari/issues/8317)) ([0c03dd7](https://github.com/tari-project/tari/commit/0c03dd7074d318ead57adb42fc161eff46a73f4f))
* **base-node:** return 400 HashConversion error for invalid get_utxo hash length ([#8407](https://github.com/tari-project/tari/issues/8407)) ([dc71594](https://github.com/tari-project/tari/commit/dc715948b7441ff853eef6392857f3956c0adc64))
* **core:** classify pre-RPC horizon sync peer disconnect as SyncPeerUnavailable ([#8367](https://github.com/tari-project/tari/issues/8367)) ([4097c44](https://github.com/tari-project/tari/commit/4097c4417e6ca2911190112700991041332932c8))
* **core:** detect mid-stream header reorgs and validate sync_utxos before taking session ([#8365](https://github.com/tari-project/tari/issues/8365)) ([06dc3ed](https://github.com/tari-project/tari/commit/06dc3ed3767aeeffc74dda252c03ab49e1a8e9b2))
* **core:** link held orphans on any synced main-chain block ([#8409](https://github.com/tari-project/tari/issues/8409)) ([c16407d](https://github.com/tari-project/tari/commit/c16407daf125404da1ee0e3afa8bb7c926b370d6))
* **dht:** enforce per-origin cooldown on inbound Discovery ([#8368](https://github.com/tari-project/tari/issues/8368)) ([412b5b9](https://github.com/tari-project/tari/commit/412b5b9532413d0d7a2aeaa56aee6d035aa6da03))
* **dht:** enforce source budget, sync deadline, and stream offences in network discovery ([#8354](https://github.com/tari-project/tari/issues/8354)) ([838c9ff](https://github.com/tari-project/tari/commit/838c9ffbaea4e598c997276d5ebe635ecca3077c))
* **grpc:** bound GetSideChainUtxos block count and detect mid-stream reorgs ([#8364](https://github.com/tari-project/tari/issues/8364)) ([e3526cf](https://github.com/tari-project/tari/commit/e3526cf23e85b38456c4055d1e6ca688816f7584))
* **grpc:** keep client Basic auth credentials out of Debug output and memory ([#8412](https://github.com/tari-project/tari/issues/8412)) ([c644942](https://github.com/tari-project/tari/commit/c64494225169b198ce842b7b91b3bec34fce7962))
* **key-manager:** wipe intermediate key material and require a signer-held sender offset key ([#8436](https://github.com/tari-project/tari/issues/8436)) ([df670ef](https://github.com/tari-project/tari/commit/df670ef69c201cbdc3add8b50aa87a174182e348))
* **ledger:** build the device app at API_LEVEL 27 so current firmware accepts it ([#8439](https://github.com/tari-project/tari/issues/8439)) ([acc4dbe](https://github.com/tari-project/tari/commit/acc4dbed30e442e79b9f406c3f39cf966ef1795a))
* **mcp:** replace placeholder gRPC implementations and sanitise upstream text ([#8424](https://github.com/tari-project/tari/issues/8424)) ([37e7435](https://github.com/tari-project/tari/commit/37e7435c7372e6470399f78328cf501f1d0b0bcc))
* **mempool:** bound mempool sync to advertised items and local limits ([#8432](https://github.com/tari-project/tari/issues/8432)) ([a8b9b06](https://github.com/tari-project/tari/commit/a8b9b060193e3a70f54a743d218baa69172c8c5e))
* **mempool:** let mempool sync carry any transaction the mempool admits ([#8411](https://github.com/tari-project/tari/issues/8411)) ([7577b31](https://github.com/tari-project/tari/commit/7577b319dabb104e94ef99bbf0627dd547e5144f))
* **mempool:** reinsert reorg pool transactions before unconfirmed transactions ([#8267](https://github.com/tari-project/tari/issues/8267)) ([bac892a](https://github.com/tari-project/tari/commit/bac892afa1f87a306fd30b48234631f2bc726475))
* **merge_mining_proxy:** fix get_block method mapping ([#8287](https://github.com/tari-project/tari/issues/8287)) ([e9d012a](https://github.com/tari-project/tari/commit/e9d012a7e19650f7ef43079814261938a0b66bc1)), closes [/github.com/tari-project/tari/pull/8287#discussion_r4499083421](https://github.com/tari-project//github.com/tari-project/tari/pull/8287/issues/discussion_r4499083421)
* **merge-mining-proxy:** bound upstream monerod response bodies ([#8434](https://github.com/tari-project/tari/issues/8434)) ([28d48cb](https://github.com/tari-project/tari/commit/28d48cb92c235c2e5e1c322c9392cd79951bfbff)), closes [/github.com/tari-project/tari/pull/8434#discussion_r4695648982](https://github.com/tari-project//github.com/tari-project/tari/pull/8434/issues/discussion_r4695648982)
* **minotari_node:** widen hash rate moving average sum to u128 ([#8402](https://github.com/tari-project/tari/issues/8402)) ([02a9bc4](https://github.com/tari-project/tari/commit/02a9bc4a1f533f5d22131366238cf7cfddc8de3f))
* **node_components:** order timing_stats by height and report attempted len in MaxSizeVec ([#8304](https://github.com/tari-project/tari/issues/8304)) ([8cfb3c1](https://github.com/tari-project/tari/commit/8cfb3c1dfb17e675b66c031ed214f12c7ed8f8e9))
* **node:** distinguish DoubleSpend from AlreadyMined in HTTP/gRPC submit_transaction ([#8405](https://github.com/tari-project/tari/issues/8405)) ([e94d714](https://github.com/tari-project/tari/commit/e94d7142584bc36ec466a4648aeaa47fd7a6f88a))
* **offline-signing:** show output covenants in the payload summary and record what was signed ([#8425](https://github.com/tari-project/tari/issues/8425)) ([b91ac3f](https://github.com/tari-project/tari/commit/b91ac3f22a9cb532000a364b9d980316b0af0ea5))
* **p2p:** exit immediately on shutdown in MonitorPeersService::run ([#8286](https://github.com/tari-project/tari/issues/8286)) ([8949d39](https://github.com/tari-project/tari/commit/8949d39557d98217c706aecf91f8419334b3e742))
* **wallet_grpc_client:** add builder with transport defaults and refuse Basic over remote plaintext ([#8426](https://github.com/tari-project/tari/issues/8426)) ([0a57fae](https://github.com/tari-project/tari/commit/0a57faec628982f1dacfd67fbf0c88afd50ff124))
* **wallet:** enforce UTXO scanner retry_limit, end height-0 walkback, honor builder interval ([#8335](https://github.com/tari-project/tari/issues/8335)) ([4ca1c87](https://github.com/tari-project/tari/commit/4ca1c871687bad68360aae6d8a710488ae8566ad)), closes [/github.com/tari-project/tari/pull/8335#discussion_r4666023554](https://github.com/tari-project//github.com/tari-project/tari/pull/8335/issues/discussion_r4666023554)
* **wallet:** harden transaction broadcast query retry, sync check, and resubmission window ([#8375](https://github.com/tari-project/tari/issues/8375)) ([ff58cd1](https://github.com/tari-project/tari/commit/ff58cd1d30d5aadf7de14c641c3f1195f79bcc68))
* **wallet:** harden TXO validation response integrity and anchor header selection ([#8373](https://github.com/tari-project/tari/issues/8373)) ([68b2e8a](https://github.com/tari-project/tari/commit/68b2e8af6d748b89f4658ea11a1be080637e58ec))
* **wallet:** lock multisig inputs when spending them and size multisig deposits for the real script ([#8430](https://github.com/tari-project/tari/issues/8430)) ([f4ae287](https://github.com/tari-project/tari/commit/f4ae2876177d709b4a74b682dbcd2cd82865354f))
* **base-node:** drop encrypted or relayed responses and blocks before banning ([#8351](https://github.com/tari-project/tari/issues/8351)) ([9ee2b27](https://github.com/tari-project/tari/commit/9ee2b274e80f55575d1b2697b337bf1e19e7a40f))
* **base-node:** end kernel and UTXO sync streams cleanly when the chain reorgs ([#8400](https://github.com/tari-project/tari/issues/8400)) ([6de011a](https://github.com/tari-project/tari/commit/6de011a9e277b4ae4c6c2c4a5cec0045d095b8f7))
* **base-node:** limit P2P sync_utxos_by_block to one stream per peer ([#8352](https://github.com/tari-project/tari/issues/8352)) ([92e4919](https://github.com/tari-project/tari/commit/92e4919e28563a0f154813ebaa3e9049d778bc9f))
* **base-node:** point fetch_utxos cursor at the first unsent block ([#8332](https://github.com/tari-project/tari/issues/8332)) ([2d76399](https://github.com/tari-project/tari/commit/2d763998cae22f98efe354c6bc0f1e90d72eba95))
* **block-sync:** check block sync completion against the requested header tip ([#8350](https://github.com/tari-project/tari/issues/8350)) ([35fa6ba](https://github.com/tari-project/tari/commit/35fa6ba78dd748d5d3ac47e989dbfd18814544e5)), closes [/github.com/tari-project/tari/pull/8350#discussion_r4548042204](https://github.com/tari-project//github.com/tari-project/tari/pull/8350/issues/discussion_r4548042204)
* **burn-proof:** require a burn output in verify and cap gRPC MMR proof hashes ([#8358](https://github.com/tari-project/tari/issues/8358)) ([860b8bd](https://github.com/tari-project/tari/commit/860b8bdd7c8af490c3d3cd7e3886dbd71310a903))
* **chain-storage:** hold blocks built on synced-ahead headers as unlinked orphans ([#8334](https://github.com/tari-project/tari/issues/8334)) ([0d43b22](https://github.com/tari-project/tari/commit/0d43b2297c088d5523b4bedc780cfb629b7934b7))
* **chain-storage:** let header rewinds remove outputs left by a failed horizon sync ([#8385](https://github.com/tari-project/tari/issues/8385)) ([625af82](https://github.com/tari-project/tari/commit/625af822816ff134d5b76b15a25017dbd0e90ce3))
* **chain-storage:** reject wrong-height orphans before the VM key lookup ([#8333](https://github.com/tari-project/tari/issues/8333)) ([1654868](https://github.com/tari-project/tari/commit/165486896ef997043422427bd48e07a616d08b08))
* **ci:** fix CI for Rust 1.100 (clippy lints, Cargo build-dir layout) ([#8360](https://github.com/tari-project/tari/issues/8360)) ([2144965](https://github.com/tari-project/tari/commit/2144965a225374a1b265548751bbed43c5c149f8))
* **common_types:** map locked confirmed statuses in LegacyImportStatus and harden PayRef/SeedWords ([#8301](https://github.com/tari-project/tari/issues/8301)) ([9b6ac28](https://github.com/tari-project/tari/commit/9b6ac28bb26d9460ce2bb37d87e1120d6979948b))
* **common_types:** normalize address features, whitespace parsing, and payref formatting ([#8305](https://github.com/tari-project/tari/issues/8305)) ([f1c142f](https://github.com/tari-project/tari/commit/f1c142f8bfde105700679f3452a3b384863546b3))
* **common:** parse bracketed DNS list and clamp sub-sec durations ([#8302](https://github.com/tari-project/tari/issues/8302)) ([6e78db5](https://github.com/tari-project/tari/commit/6e78db5d2a15882294da676cbf965efceaf8d2e3))
* **comms:** reread Tor control cookie file on reconnect and retry reinit ([#8325](https://github.com/tari-project/tari/issues/8325)) ([34bd8cf](https://github.com/tari-project/tari/commit/34bd8cf21febde8941e9cb890de7029a79159505))
* **comms:** sanitize the rejected peer address before it reaches the log ([#8314](https://github.com/tari-project/tari/issues/8314)) ([9a2ac2b](https://github.com/tari-project/tari/commit/9a2ac2b50d6fee6f7506ac27811c759df226655a))
* **comms:** support Dns/Dns6 in multiaddr/SOCKS5/TorProxyOpts and harden Tor identity ([#8300](https://github.com/tari-project/tari/issues/8300)) ([58f76d8](https://github.com/tari-project/tari/commit/58f76d8de5471de7762742440d0f9b07c8796490))
* **console_wallet:** fix completed_txs removal, PartialRead skip order, and non-ledger build ([#8283](https://github.com/tari-project/tari/issues/8283)) ([f6f2802](https://github.com/tari-project/tari/commit/f6f280244e35a501b5357a81e94916a495eabad8))
* **console-wallet:** warn when seed words, view key or password are passed on the command line ([#8391](https://github.com/tari-project/tari/issues/8391)) ([00afcf6](https://github.com/tari-project/tari/commit/00afcf61f599ec05b23d2c76c66d3ee7f42e21ae))
* **core:** count empty-block placeholders towards fetch_utxos page chunk limit ([#8293](https://github.com/tari-project/tari/issues/8293)) ([22c7666](https://github.com/tari-project/tari/commit/22c7666e4863838940c777a069423162417edd9a)), closes [#8319](https://github.com/tari-project/tari/issues/8319) [#8332](https://github.com/tari-project/tari/issues/8332)
* **dht:** bind message type into unsigned dedup key and reject unsigned DHT protocol messages ([#8347](https://github.com/tari-project/tari/issues/8347)) ([dfddac6](https://github.com/tari-project/tari/commit/dfddac67489edbd7a9043b9ef6c5cd89420bb3c8))
* **dht:** charge Discovery for new peers against the per-source budget ([#8342](https://github.com/tari-project/tari/issues/8342)) ([89f1639](https://github.com/tari-project/tari/commit/89f1639cc75a557031dc6e5b0cc13297b9a8a13a))
* **dht:** ignore own identity in OnConnect peer sync and refuse self rows in peer storage ([#8393](https://github.com/tari-project/tari/issues/8393)) ([e1df121](https://github.com/tari-project/tari/commit/e1df1216780d3d703176f18f462e32cdfc1e4e82))
* **dht:** resolve every pending discovery request for the same peer ([#8337](https://github.com/tari-project/tari/issues/8337)) ([ad09dd8](https://github.com/tari-project/tari/commit/ad09dd85f5e2d103f0a4e07548d6e780ab942603))
* **dht:** serve and validate each peer identity claim once ([#8339](https://github.com/tari-project/tari/issues/8339)) ([97e05ea](https://github.com/tari-project/tari/commit/97e05ea877e7fcdc5f1aa734c5ec62741e350dd9))
* **docker:** set umask 077, validate mkdir, remove nonexistent --create_id flag ([#8141](https://github.com/tari-project/tari/issues/8141)) ([d8333bb](https://github.com/tari-project/tari/commit/d8333bb7c83b4b3a159510d0270fc4a2d7e82753)), closes [#8040](https://github.com/tari-project/tari/issues/8040) [#8040](https://github.com/tari-project/tari/issues/8040) [/github.com/tari-project/tari/pull/8141#discussion_r4320871257](https://github.com/tari-project//github.com/tari-project/tari/pull/8141/issues/discussion_r4320871257)
* **grpc:** bound GetBlockSize/GetBlockFees block range and fix range counting ([#8340](https://github.com/tari-project/tari/issues/8340)) ([5761332](https://github.com/tari-project/tari/commit/57613324af3f81dc11116c20b63b1cbdeee9fd9f))
* **header-sync:** check an empty chain-split reply against the split header ([#8344](https://github.com/tari-project/tari/issues/8344)) ([13958b3](https://github.com/tari-project/tari/commit/13958b3b71b5dd7eb60cceab4b200c33c3715fe4))
* **header-sync:** don't ban a peer whose claim held when our chain overtook it mid-round ([#8341](https://github.com/tari-project/tari/issues/8341)) ([0246035](https://github.com/tari-project/tari/commit/02460359fe0393df480c4d0e5b6023b27172ab3f))
* **horizon-sync:** check the synced output count against the target header ([#8389](https://github.com/tari-project/tari/issues/8389)) ([ea3119b](https://github.com/tari-project/tari/commit/ea3119b335062c2a15bb596f1b37318bd510ebf9))
* **mcp_common:** prevent double HTML entity decoding ([#8288](https://github.com/tari-project/tari/issues/8288)) ([341a6c6](https://github.com/tari-project/tari/commit/341a6c63d5597508da9bf7cbc5d1b476651c4dfc)), closes [/github.com/tari-project/tari/pull/8288#discussion_r4499115953](https://github.com/tari-project//github.com/tari-project/tari/pull/8288/issues/discussion_r4499115953) [/github.com/tari-project/tari/pull/8288#discussion_r4499115959](https://github.com/tari-project//github.com/tari-project/tari/pull/8288/issues/discussion_r4499115959)
* **mempool:** bound the pool transactions that spend one output ([#8361](https://github.com/tari-project/tari/issues/8361)) ([1d5a4d5](https://github.com/tari-project/tari/commit/1d5a4d58d88b9c931587384091e78f8edee1fbf4)), closes [#8343](https://github.com/tari-project/tari/issues/8343) [#8343](https://github.com/tari-project/tari/issues/8343)
* **mempool:** deduplicate only transactions with the same kernel set ([#8343](https://github.com/tari-project/tari/issues/8343)) ([d4f670a](https://github.com/tari-project/tari/commit/d4f670aa65dce6d951ca5177158032871b1caf5f))
* **mempool:** insert re-inserted batches parents-first ([#8403](https://github.com/tari-project/tari/issues/8403)) ([5ae8fcc](https://github.com/tari-project/tari/commit/5ae8fccbd2424284c4fa963e09e3a5284ca9939c))
* **mempool:** rebuild compact blocks from a disjoint kernel cover ([#8392](https://github.com/tari-project/tari/issues/8392)) ([4acc05d](https://github.com/tari-project/tari/commit/4acc05d351d5cd88c65a94d77ef17a446dfec7c4))
* **mempool:** reject transactions a full unconfirmed pool drops and evict their descendants ([#8386](https://github.com/tari-project/tari/issues/8386)) ([d648317](https://github.com/tari-project/tari/commit/d6483176b06b6f87dc920d571cf7287b20c7dccc))
* **merge-mining-proxy:** sanitize the unknown monerod RPC method name before logging it ([#8308](https://github.com/tari-project/tari/issues/8308)) ([3a38128](https://github.com/tari-project/tari/commit/3a381287777c17e192c6cea25cedc122875a0ce1))
* **miner:** exit stratum controller on Shutdown, preserve TLS hostname, and fix validate_tip ([#8282](https://github.com/tari-project/tari/issues/8282)) ([50e6332](https://github.com/tari-project/tari/commit/50e6332341a0fe46b67592db7c0db9a671bc5160))
* **miner:** validate p2pool block coinbase pays wallet_payment_address ([#8042](https://github.com/tari-project/tari/issues/8042)) ([#8142](https://github.com/tari-project/tari/issues/8142)) ([3c46abe](https://github.com/tari-project/tari/commit/3c46abe4db0726e29e4f58ce847033b2b80882c2)), closes [/github.com/tari-project/tari/pull/8142#discussion_r4321169605](https://github.com/tari-project//github.com/tari-project/tari/pull/8142/issues/discussion_r4321169605) [/github.com/tari-project/tari/pull/8142#discussion_r4321169614](https://github.com/tari-project//github.com/tari-project/tari/pull/8142/issues/discussion_r4321169614) [/github.com/tari-project/tari/pull/8142#discussion_r4321169621](https://github.com/tari-project//github.com/tari-project/tari/pull/8142/issues/discussion_r4321169621) [/github.com/tari-project/tari/pull/8142#discussion_r4321169625](https://github.com/tari-project//github.com/tari-project/tari/pull/8142/issues/discussion_r4321169625)
* **mmr:** bind node_index and bound cost in balanced binary merkle proofs ([#8404](https://github.com/tari-project/tari/issues/8404)) ([6727307](https://github.com/tari-project/tari/commit/67273070c604772de04d674bb328e65c4b2cdba9))
* **mmr:** harden sparse_merkle_tree against untrusted decoded data ([#8398](https://github.com/tari-project/tari/issues/8398)) ([9449b16](https://github.com/tari-project/tari/commit/9449b163e7fa94c314ae04c9cd2353502f0414ae))
* **mmr:** reject malformed MerkleProof shapes before verifying ([#8353](https://github.com/tari-project/tari/issues/8353)) ([d4dffe8](https://github.com/tari-project/tari/commit/d4dffe89646b94b1418666694d31c544752b870a))
* **mmr:** validate PrunedHashSet on deserialize and return errors instead of panicking ([#8363](https://github.com/tari-project/tari/issues/8363)) ([66bf6c7](https://github.com/tari-project/tari/commit/66bf6c7c3c7791bc928386ec034b1de5ecd56697)), closes [#39](https://github.com/tari-project/tari/issues/39)
* **node:** bound json_rpc decode and memory ([#8401](https://github.com/tari-project/tari/issues/8401)) ([d5035a9](https://github.com/tari-project/tari/commit/d5035a9ddc793e8d0c365067d85188ffcf4ef6f4))
* **node:** distinguish DoubleSpend from AlreadyMined in HTTP submit_transaction ([#8298](https://github.com/tari-project/tari/issues/8298)) ([ffaafed](https://github.com/tari-project/tari/commit/ffaafedea90d27372e7414af9c26f087770ccb32)), closes [#8332](https://github.com/tari-project/tari/issues/8332)
* **p2p:** preserve SOCKS username case, round-trip multi-address SeedPeer, and harden LivenessState ([#8306](https://github.com/tari-project/tari/issues/8306)) ([b01642b](https://github.com/tari-project/tari/commit/b01642be11fd49ff16bc964a543a2126cfe69fd8))
* **p2p:** sanitize the DNS seed record before it reaches the log ([#8316](https://github.com/tari-project/tari/issues/8316)) ([1d1a39f](https://github.com/tari-project/tari/commit/1d1a39f30a7d3262ad1479f7330d360231c19739))
* **pow:** ban peers sending non-canonical merge mining parameters ([#8357](https://github.com/tari-project/tari/issues/8357)) ([53afbcc](https://github.com/tari-project/tari/commit/53afbcc1852007d95e60b272f490bfecef6f7ce1))
* **pow:** enforce canonical Cuckaroo pow_data in cuckaroo_difficulty and the block gossip check ([#8336](https://github.com/tari-project/tari/issues/8336)) ([44ea4ac](https://github.com/tari-project/tari/commit/44ea4ac2f8064c7b1dc58cee307399a9b2157014))
* **rpc_macros:** unwrap Group-delimited types and reject zero method numbers ([#8312](https://github.com/tari-project/tari/issues/8312)) ([cb9add0](https://github.com/tari-project/tari/commit/cb9add08079db668649a628913d5fcb51b342e38))
* **shutdown:** handle poisoned mutex in OneshotTrigger and implement FusedFuture for Drain ([#8303](https://github.com/tari-project/tari/issues/8303)) ([2e71b9e](https://github.com/tari-project/tari/commit/2e71b9ea6c4903dee59693fa826598a63d972b12)), closes [/github.com/tari-project/tari/pull/8303#discussion_r4508592645](https://github.com/tari-project//github.com/tari-project/tari/pull/8303/issues/discussion_r4508592645)
* **storage:** fix filter_take(0), LMDBBuilder default max_dbs, and CachedStore consistency ([#8313](https://github.com/tari-project/tari/issues/8313)) ([adf7c39](https://github.com/tari-project/tari/commit/adf7c3921369830ac6c07247b347aae1759bc7ba))
* **storage:** fix inverted LMDBDatabase::is_empty and harden CachedStore consistency ([#8284](https://github.com/tari-project/tari/issues/8284)) ([2fd471e](https://github.com/tari-project/tari/commit/2fd471eb22624764d772508539c65d560a4ab393)), closes [/github.com/tari-project/tari/pull/8284#discussion_r4499011016](https://github.com/tari-project//github.com/tari-project/tari/pull/8284/issues/discussion_r4499011016) [/github.com/tari-project/tari/pull/8284#discussion_r4499011022](https://github.com/tari-project//github.com/tari-project/tari/pull/8284/issues/discussion_r4499011022)
* **transaction_components:** prevent u128 truncation before epoch division in tail emission ([#8295](https://github.com/tari-project/tari/issues/8295)) ([2e7442a](https://github.com/tari-project/tari/commit/2e7442ae0e36b3c651367906d3b08dd31b551ea5))
* **transaction_components:** tighten MemoField padding, preserve sender_one_sided, format_currency ([#8307](https://github.com/tari-project/tari/issues/8307)) ([398f2f3](https://github.com/tari-project/tari/commit/398f2f396ac482604580ceec996760925b837d4d))
* **transaction-components:** coinbase-aware kernel weight and per-output coinbase_extra check ([#8378](https://github.com/tari-project/tari/issues/8378)) ([7d4dc01](https://github.com/tari-project/tari/commit/7d4dc01f817f6530669b7fbe87ecf5254d081375))
* **transaction-components:** record final recipient output hashes in the change memo ([#8359](https://github.com/tari-project/tari/issues/8359)) ([4b98d55](https://github.com/tari-project/tari/commit/4b98d551b9611bd969a3d79502b2e72a30520156))
* **wallet_client:** check HTTP status in sync_utxos_by_block, ([#8285](https://github.com/tari-project/tari/issues/8285)) ([cdeb597](https://github.com/tari-project/tari/commit/cdeb597fa11feafc9fc833c77d83736db6c1a022))
* **wallet_ffi:** guard CStr/CString panics and null field pointers across FFI boundary ([#8297](https://github.com/tari-project/tari/issues/8297)) ([e1af667](https://github.com/tari-project/tari/commit/e1af667ca2d373712b2097e397c45a4a28d86e5d)), closes [/github.com/tari-project/tari/pull/8297#discussion_r4501910478](https://github.com/tari-project//github.com/tari-project/tari/pull/8297/issues/discussion_r4501910478)
* **wallet:** compute even coin split remainder modulo number_of_splits and persist change output ([#8269](https://github.com/tari-project/tari/issues/8269)) ([a04a464](https://github.com/tari-project/tari/commit/a04a4647a6bd9a26e45455f9118f0065c0b6bfd9))
* **wallet:** restore HTLC atomic swap claim and refund ([#8345](https://github.com/tari-project/tari/issues/8345)) ([308a62b](https://github.com/tari-project/tari/commit/308a62ba7dba70bd2b9cc6021f9ef9667ef093f7))
* **wallet:** unlock MinedConfirmedLocked txs once expired and clear cancelled atomically ([#8299](https://github.com/tari-project/tari/issues/8299)) ([c490ca5](https://github.com/tari-project/tari/commit/c490ca56d65213e1ef6b0d7e2799aea74099bf51)), closes [#8274](https://github.com/tari-project/tari/issues/8274)
* **base-node:** cache per-algorithm targets for the new-block difficulty check and bound the walk ([#8318](https://github.com/tari-project/tari/issues/8318)) ([b9d254e](https://github.com/tari-project/tari/commit/b9d254e1075943ca70fe1994ef41a50af3e1bb44)), closes [/github.com/tari-project/tari/pull/8318#discussion_r4510062106](https://github.com/tari-project//github.com/tari-project/tari/pull/8318/issues/discussion_r4510062106)
* **base-node:** derive the pruning target from validated headers ([#8257](https://github.com/tari-project/tari/issues/8257)) ([c41d3ae](https://github.com/tari-project/tari/commit/c41d3ae953423036199cd396faa9acff789e157c)), closes [/github.com/tari-project/tari/pull/8257#discussion_r4472203760](https://github.com/tari-project//github.com/tari-project/tari/pull/8257/issues/discussion_r4472203760)
* **base-node:** only disable block acceptance after a peer has proven a stronger chain ([#8258](https://github.com/tari-project/tari/issues/8258)) ([9c173dd](https://github.com/tari-project/tari/commit/9c173dd4e95e2eb7a43e54a693c6507eba569ee5)), closes [/github.com/tari-project/tari/pull/8258#discussion_r4477764191](https://github.com/tari-project//github.com/tari-project/tari/pull/8258/issues/discussion_r4477764191) [/github.com/tari-project/tari/pull/8258#discussion_r4477764201](https://github.com/tari-project//github.com/tari-project/tari/pull/8258/issues/discussion_r4477764201) [/github.com/tari-project/tari/pull/8258#discussion_r4477764208](https://github.com/tari-project//github.com/tari-project/tari/pull/8258/issues/discussion_r4477764208) [/github.com/tari-project/tari/pull/8258#discussion_r4477764215](https://github.com/tari-project//github.com/tari-project/tari/pull/8258/issues/discussion_r4477764215)
* **base-node:** wait for several peers before declaring initial sync ([#8320](https://github.com/tari-project/tari/issues/8320)) ([515c915](https://github.com/tari-project/tari/commit/515c91595645e37f5d26171c53f195f438e90110))
* **build:** emit check-cfg and warn on default testnet ([#8023](https://github.com/tari-project/tari/issues/8023)) ([#8150](https://github.com/tari-project/tari/issues/8150)) ([d04a298](https://github.com/tari-project/tari/commit/d04a2987929f259ba28e30a1f32c0c6bc3058927))
* **chain-storage:** inspect seeked cursor key in get_next_activation_epoch ([#8197](https://github.com/tari-project/tari/issues/8197)) ([ef917b0](https://github.com/tari-project/tari/commit/ef917b06d6b3c031fdee08798bd3529253a83a36))
* **chain-storage:** keep orphan chain tips consistent and bound the RandomX keys gossip can select ([#8246](https://github.com/tari-project/tari/issues/8246)) ([b3aeec5](https://github.com/tari-project/tari/commit/b3aeec59acc5a93118085758c142f68aba4e8014))
* **chain-storage:** make a rewind past the pruning horizon an atomic reset to genesis ([#8260](https://github.com/tari-project/tari/issues/8260)) ([35862b0](https://github.com/tari-project/tari/commit/35862b0c8a7e4211dc18c0815a668c831303f4dc)), closes [/github.com/tari-project/tari/pull/8260#discussion_r4479205906](https://github.com/tari-project//github.com/tari-project/tari/pull/8260/issues/discussion_r4479205906) [/github.com/tari-project/tari/pull/8260#discussion_r4479205914](https://github.com/tari-project//github.com/tari-project/tari/pull/8260/issues/discussion_r4479205914) [/github.com/tari-project/tari/pull/8260#discussion_r4479205920](https://github.com/tari-project//github.com/tari-project/tari/pull/8260/issues/discussion_r4479205920) [/github.com/tari-project/tari/pull/8260#discussion_r4479205931](https://github.com/tari-project//github.com/tari-project/tari/pull/8260/issues/discussion_r4479205931)
* **chain-storage:** only reset a pruned node for a chain stronger than everything it holds ([#8263](https://github.com/tari-project/tari/issues/8263)) ([e9c4dad](https://github.com/tari-project/tari/commit/e9c4dad9c0648622868408112200e1708d5c43b7)), closes [#8260](https://github.com/tari-project/tari/issues/8260) [/github.com/tari-project/tari/pull/8263#discussion_r4491402386](https://github.com/tari-project//github.com/tari-project/tari/pull/8263/issues/discussion_r4491402386)
* **chain-storage:** read the landed key when picking a validator node activation epoch ([#8203](https://github.com/tari-project/tari/issues/8203)) ([e18f0cb](https://github.com/tari-project/tari/commit/e18f0cb49e14199c485a74dfcee6d2da1b7395f1))
* **chain-storage:** stop the consistency check reporting healthy databases as corrupt ([#8245](https://github.com/tari-project/tari/issues/8245)) ([76ba068](https://github.com/tari-project/tari/commit/76ba068cd1bd386cadfceca66f03f401a82316f3)), closes [/github.com/tari-project/tari/pull/8245#discussion_r4451983130](https://github.com/tari-project//github.com/tari-project/tari/pull/8245/issues/discussion_r4451983130)
* **common-types:** split SeedWords::from_str on any whitespace ([#8310](https://github.com/tari-project/tari/issues/8310)) ([4a04fba](https://github.com/tari-project/tari/commit/4a04fbaaed845dd9addfe89ffd1fa2d2b08f2b30))
* **common:** harden config override loading, DNS server list parsing, and ApplicationType::from_str ([#8225](https://github.com/tari-project/tari/issues/8225)) ([f98f487](https://github.com/tari-project/tari/commit/f98f4872693c6427172b0405730d724d979d4f46))
* **comms-dht:** bound Join gossip and OnConnect peer sync admission ([#8266](https://github.com/tari-project/tari/issues/8266)) ([0a31d49](https://github.com/tari-project/tari/commit/0a31d4948f070bce498b82b50cd1151912a85096))
* **comms-dht:** fix flood-ban counting, peer log spam, config docs and GetPeers clients ([#8322](https://github.com/tari-project/tari/issues/8322)) ([05c4470](https://github.com/tari-project/tari/commit/05c447077411db994306be25174d5abc630b7478)), closes [/github.com/tari-project/tari/pull/8322#discussion_r4512132827](https://github.com/tari-project//github.com/tari-project/tari/pull/8322/issues/discussion_r4512132827) [/github.com/tari-project/tari/pull/8322#discussion_r4512132839](https://github.com/tari-project//github.com/tari-project/tari/pull/8322/issues/discussion_r4512132839)
* **comms:** apply the RPC client read deadline once per request ([#8261](https://github.com/tari-project/tari/issues/8261)) ([fca5dd3](https://github.com/tari-project/tari/commit/fca5dd3efe856ed16cbdbba0b93571b1c6e0b060))
* **comms:** log unsupported messaging protocol negotiation at debug ([#8321](https://github.com/tari-project/tari/issues/8321)) ([1f8cdf0](https://github.com/tari-project/tari/commit/1f8cdf0e057d921c5dec7a4ef14cf2083e947c38))
* **deps:** update libz-sys to 1.1.31 to mitigate RUSTSEC-2026-0418 ([#8202](https://github.com/tari-project/tari/issues/8202)) ([#8255](https://github.com/tari-project/tari/issues/8255)) ([8bad58e](https://github.com/tari-project/tari/commit/8bad58e7cf010b9b3907c203b9293085569ca683))
* **grpc,deps:** pin liblmdb-sys by rev, upgrade rcgen to 0.14, and drop argon2 rc pin ([#8022](https://github.com/tari-project/tari/issues/8022)) ([#8183](https://github.com/tari-project/tari/issues/8183)) ([3245c77](https://github.com/tari-project/tari/commit/3245c7763f22a2536c7b3230400e44378b1fd2de)), closes [#8053](https://github.com/tari-project/tari/issues/8053) [/github.com/tari-project/tari/pull/8183#discussion_r4383312380](https://github.com/tari-project//github.com/tari-project/tari/pull/8183/issues/discussion_r4383312380)
* **grpc:** harden auth scheme logging, credential validation, covenants, and conversions ([#8021](https://github.com/tari-project/tari/issues/8021)) ([#8169](https://github.com/tari-project/tari/issues/8169)) ([67442b7](https://github.com/tari-project/tari/commit/67442b7d4d3ceaa0e050d985e6e044bea6a5fa37)), closes [#8025](https://github.com/tari-project/tari/issues/8025)
* **header-sync:** do not record out-of-sequence headers as bad blocks ([#8204](https://github.com/tari-project/tari/issues/8204)) ([3994846](https://github.com/tari-project/tari/commit/39948469c0ffdccc8e36d4c23bb93dbcaaf20a0a))
* **libtor:** preserve case-sensitivity of log destination path ([#6888](https://github.com/tari-project/tari/issues/6888)) ([#8256](https://github.com/tari-project/tari/issues/8256)) ([4c549a6](https://github.com/tari-project/tari/commit/4c549a6a720add7084c89ac2761b4d64af63923b))
* **mempool:** keep height-expired spends out of block templates ([#8244](https://github.com/tari-project/tari/issues/8244)) ([e9e369a](https://github.com/tari-project/tari/commit/e9e369ad4eb12de19129cb2382f25979cc554430)), closes [/github.com/tari-project/tari/pull/8244#discussion_r4451389904](https://github.com/tari-project//github.com/tari-project/tari/pull/8244/issues/discussion_r4451389904)
* **mempool:** remove the unused get_state method from the peer mempool RPC ([#8265](https://github.com/tari-project/tari/issues/8265)) ([61b8a72](https://github.com/tari-project/tari/commit/61b8a72d23a10983ca962d64ea31bea0168d4ced))
* **metrics:** reuse HTTP client, check push status codes, and set Prometheus Content-Type ([#8232](https://github.com/tari-project/tari/issues/8232)) ([9f86a94](https://github.com/tari-project/tari/commit/9f86a94d56af691599906d175c64ef4b7c2179ff)), closes [/github.com/tari-project/tari/pull/8232#discussion_r4436451546](https://github.com/tari-project//github.com/tari-project/tari/pull/8232/issues/discussion_r4436451546)
* **sync:** horizon sync resume and peer handling improvements ([#8201](https://github.com/tari-project/tari/issues/8201)) ([9eb707c](https://github.com/tari-project/tari/commit/9eb707c5d29c14f7dcb24ea29b4f438d57549dff))
* **sync:** keep median timestamp windows in height order ([#8195](https://github.com/tari-project/tari/issues/8195)) ([1b0cdfe](https://github.com/tari-project/tari/commit/1b0cdfe104f42bec139f4b60dfa9411fe709b1a7))
* **utilities:** minotari_app_utilities hardening batch ([#8041](https://github.com/tari-project/tari/issues/8041)) ([#8149](https://github.com/tari-project/tari/issues/8149)) ([081c101](https://github.com/tari-project/tari/commit/081c101a813edda2bfcbd8fd19f13337f9a671ed))
* **validation:** check chain-linked timelocks at the height the body is mined at ([#8319](https://github.com/tari-project/tari/issues/8319)) ([6b1ed1b](https://github.com/tari-project/tari/commit/6b1ed1bc465e5d54d245b07d2ff8031ae2a06d39))
* **validation:** reject headers whose kernel MMR size does not grow ([#8262](https://github.com/tari-project/tari/issues/8262)) ([2790231](https://github.com/tari-project/tari/commit/279023172fed1864f5e4ca6f3d01e32896b8a339))
* **validation:** tighten kernel burn commitment checks ([#8323](https://github.com/tari-project/tari/issues/8323)) ([1f72367](https://github.com/tari-project/tari/commit/1f72367c5ba571d87ecdf09e040d1e4b0cab7f65))
* **wallet:** batch scrape_wallet transactions by TRANSACTION_INPUTS_LIMIT ([#8189](https://github.com/tari-project/tari/issues/8189)) ([78be428](https://github.com/tari-project/tari/commit/78be428e3cb1ae445ecde1876e65bdb8dbcd5d11)), closes [#6743](https://github.com/tari-project/tari/issues/6743) [/github.com/tari-project/tari/pull/8189#discussion_r4391752048](https://github.com/tari-project//github.com/tari-project/tari/pull/8189/issues/discussion_r4391752048) [/github.com/tari-project/tari/pull/8189#discussion_r4391752059](https://github.com/tari-project//github.com/tari-project/tari/pull/8189/issues/discussion_r4391752059)
* **chain-storage:** keep walking an orphan's ancestry above the main tip ([#8174](https://github.com/tari-project/tari/issues/8174)) ([a6e3231](https://github.com/tari-project/tari/commit/a6e323165e9fbd8fbe3ce42401435ca1cbdcebb6))
* **chain-storage:** output index consistency ([#8175](https://github.com/tari-project/tari/issues/8175)) ([ae03457](https://github.com/tari-project/tari/commit/ae03457d1291b8642f2ba0b2b30b9574ccbaee3a))
* **chain-storage:** require a sorted body before treating it as the one its header commits to ([#8193](https://github.com/tari-project/tari/issues/8193)) ([3dcd9e6](https://github.com/tari-project/tari/commit/3dcd9e667f3aafd608a6362cdd1d48fd2a2892b5))
* **core:** check claimed difficulty on short header batches ([#8160](https://github.com/tari-project/tari/issues/8160)) ([63e0560](https://github.com/tari-project/tari/commit/63e0560efa8835036038e865e2a64830aad82e95))
* **deps:** bump ctutils and tokio, ignore crypto-bigint 0.5 timing advisory ([#8186](https://github.com/tari-project/tari/issues/8186)) ([d3cdad7](https://github.com/tari-project/tari/commit/d3cdad71cadc9e3e79753104ad67ab3c80a5c7c4)), closes [#8155](https://github.com/tari-project/tari/issues/8155) [#8156](https://github.com/tari-project/tari/issues/8156) [#8157](https://github.com/tari-project/tari/issues/8157) [#8159](https://github.com/tari-project/tari/issues/8159) [#8161](https://github.com/tari-project/tari/issues/8161) [#8162](https://github.com/tari-project/tari/issues/8162)
* **grpc:** replace per-request Argon2id with constant-time Basic auth and per-IP backoff ([#8013](https://github.com/tari-project/tari/issues/8013)) ([#8170](https://github.com/tari-project/tari/issues/8170)) ([c7cc7c8](https://github.com/tari-project/tari/commit/c7cc7c841645a2fb1cf500f0ea5a6a99c2f806e8)), closes [#8025](https://github.com/tari-project/tari/issues/8025) [/github.com/tari-project/tari/pull/8170#discussion_r4368076430](https://github.com/tari-project//github.com/tari-project/tari/pull/8170/issues/discussion_r4368076430) [/github.com/tari-project/tari/pull/8170#discussion_r4368076433](https://github.com/tari-project//github.com/tari-project/tari/pull/8170/issues/discussion_r4368076433)
* **grpc:** zeroize UnblindedOutput keys on all exit paths and redact Debug ([#8020](https://github.com/tari-project/tari/issues/8020)) ([#8166](https://github.com/tari-project/tari/issues/8166)) ([5fcf039](https://github.com/tari-project/tari/commit/5fcf039ea2401fec1f48f69ed332e96016dcbff5)), closes [#8025](https://github.com/tari-project/tari/issues/8025) [/github.com/tari-project/tari/pull/8166#discussion_r4376983053](https://github.com/tari-project//github.com/tari-project/tari/pull/8166/issues/discussion_r4376983053)
* **identity:** back up corrupt identity files before regenerating ([#8030](https://github.com/tari-project/tari/issues/8030)) ([#8164](https://github.com/tari-project/tari/issues/8164)) ([94b2d27](https://github.com/tari-project/tari/commit/94b2d2786c2bd7421d84bb57f4388500515739f8))
* **libtor:** bundle Tor 0.4.9.15 so the base node no longer exits on the current Tor consensus ([#8194](https://github.com/tari-project/tari/issues/8194)) ([dea3790](https://github.com/tari-project/tari/commit/dea3790d6ee1c1d5a5b16d191eb84f424b200120))
* **mempool:** drop encrypted transaction gossip and always ban the clear-text source ([#8173](https://github.com/tari-project/tari/issues/8173)) ([b1a3562](https://github.com/tari-project/tari/commit/b1a35620f92e47eaff145452a8367cbcf7c12936))
* **mempool:** only exempt height-dependent input script failures from bans ([#8187](https://github.com/tari-project/tari/issues/8187)) ([4bd2211](https://github.com/tari-project/tari/commit/4bd2211af93cad7910cb2a2ba70bcce1e25f47ca))
* **miner:** handle stratum responses without a method field ([#8192](https://github.com/tari-project/tari/issues/8192)) ([37a7c1c](https://github.com/tari-project/tari/commit/37a7c1c89e3e7c8a31a1213a386b78f82cf42eb8)), closes [#7411](https://github.com/tari-project/tari/issues/7411) [#7411](https://github.com/tari-project/tari/issues/7411) [/github.com/tari-project/tari/pull/8192#discussion_r4398575369](https://github.com/tari-project//github.com/tari-project/tari/pull/8192/issues/discussion_r4398575369)
* **node:** log and document gRPC methods enabled by mining and second-layer flags ([#8024](https://github.com/tari-project/tari/issues/8024)) ([#8168](https://github.com/tari-project/tari/issues/8168)) ([f084371](https://github.com/tari-project/tari/commit/f0843718cb40dc8a4b6353eea0f904311050d14c)), closes [#8025](https://github.com/tari-project/tari/issues/8025) [/github.com/tari-project/tari/pull/8168#discussion_r4368073896](https://github.com/tari-project//github.com/tari-project/tari/pull/8168/issues/discussion_r4368073896) [/github.com/tari-project/tari/pull/8168#discussion_r4368073898](https://github.com/tari-project//github.com/tari-project/tari/pull/8168/issues/discussion_r4368073898)
* **utilities:** prevent prompt CPU spin on non-TTY and handle EOF/quit cleanly ([#8123](https://github.com/tari-project/tari/issues/8123)) ([8f39e5e](https://github.com/tari-project/tari/commit/8f39e5ebab405d4c253e52d23ba1c6794d828b13)), closes [#8036](https://github.com/tari-project/tari/issues/8036)
* **validation:** consistent verdicts for re-created outputs and validator node queries after exit ([#8191](https://github.com/tari-project/tari/issues/8191)) ([101ee59](https://github.com/tari-project/tari/commit/101ee5918e8091d9406150cb7cb7180c9c095a73))
* **common-types:** refuse identity and non-point address keys, harden seed and wallet storage ([#8154](https://github.com/tari-project/tari/issues/8154)) ([0736147](https://github.com/tari-project/tari/commit/073614732fc1fb9696df7969be6b69a1a650c7d5)), closes [tari-project/tari_utilities#78](https://github.com/tari-project/tari_utilities/issues/78) [/github.com/tari-project/tari/pull/8154#discussion_r4337247598](https://github.com/tari-project//github.com/tari-project/tari/pull/8154/issues/discussion_r4337247598)
* **comms-dht:** ban only the provably culpable party for invalid DHT messages ([#8139](https://github.com/tari-project/tari/issues/8139)) ([04133e2](https://github.com/tari-project/tari/commit/04133e24df2091070ac5a8d64393ff9f26f207ad)), closes [/github.com/tari-project/tari/pull/8139#discussion_r4313448056](https://github.com/tari-project//github.com/tari-project/tari/pull/8139/issues/discussion_r4313448056)
* **comms-dht:** canonical dedup key, non-blocking and flood-resistant dedup cache ([#8151](https://github.com/tari-project/tari/issues/8151)) ([87dd55a](https://github.com/tari-project/tari/commit/87dd55a8c29271ed914493f04211a4fecc0eb36e))
* **comms-dht:** relay received bytes verbatim, require canonical encodin ([#8146](https://github.com/tari-project/tari/issues/8146)) ([8ed6688](https://github.com/tari-project/tari/commit/8ed668857f0d6f8b16e74979e0214b7cce9e3aec)), closes [#8139](https://github.com/tari-project/tari/issues/8139)
* **comms:** check resolved dial addresses, per-address dialer failures, tokio-util 0.7 and tower 0.5 ([#8140](https://github.com/tari-project/tari/issues/8140)) ([bff7a15](https://github.com/tari-project/tari/commit/bff7a150f69382b8a7bac55e34324358792c2716)), closes [#8118](https://github.com/tari-project/tari/issues/8118) [#8119](https://github.com/tari-project/tari/issues/8119) [#8124](https://github.com/tari-project/tari/issues/8124) [#8125](https://github.com/tari-project/tari/issues/8125)
* **identity:** check 0600 permissions in load_from_json ([#8034](https://github.com/tari-project/tari/issues/8034)) ([#8144](https://github.com/tari-project/tari/issues/8144)) ([136010f](https://github.com/tari-project/tari/commit/136010fe83767f7a854838352e6c502ddd0ff963)), closes [/github.com/tari-project/tari/pull/8144#discussion_r4321858187](https://github.com/tari-project//github.com/tari-project/tari/pull/8144/issues/discussion_r4321858187)
* **offline-signing:** make multisig deposit and withdraw outputs recoverable by the recipient ([#8147](https://github.com/tari-project/tari/issues/8147)) ([2288684](https://github.com/tari-project/tari/commit/22886848eba3e67613e83e865b33103f1c8464fc))
* **transaction-components:** strict amount grammar, wider terminal escaping, hasher network docs ([#8138](https://github.com/tari-project/tari/issues/8138)) ([b4e2514](https://github.com/tari-project/tari/commit/b4e2514e9224b59442ee6b5060e880c94f79e2ae)), closes [/github.com/tari-project/tari/pull/8138#discussion_r4313417912](https://github.com/tari-project//github.com/tari-project/tari/pull/8138/issues/discussion_r4313417912)
* **wallet:** shut down non-interactive gRPC console wallet on SIGTERM or SIGINT ([#8122](https://github.com/tari-project/tari/issues/8122)) ([54b3a47](https://github.com/tari-project/tari/commit/54b3a475d93eeb38a6208410bb8411c651f9387d)), closes [#8063](https://github.com/tari-project/tari/issues/8063)
* **wallet:** skip undecodable rows in completed transaction lists ([#8145](https://github.com/tari-project/tari/issues/8145)) ([d75153e](https://github.com/tari-project/tari/commit/d75153e67d361eb7d316270400950acb051230d2))


### Notes

* A one-off migration on first start may mark some previously imported or very old outputs as invalid.
* Multisig deposits are no longer counted in the wallet balance or shown as received funds.
* Do not downgrade a wallet after upgrading: outputs imported from this version on are stored with a new output source, and transactions cancelled by the migration carry a new cancellation reason (11), neither of which older versions can read.

# Changelog## ## [6.2.0](https://github.com/tari-project/tari/compare/v6.1.0...v6.2.0) (2026-10-19)

### ⚠ BREAKING CHANGES

* **common_sqlite:** owner-only database files, WAL set in create_pool, per-database profiles (#8107)
* **jellyfish:** native minicbor encoding, inline NibblePath and bitmap InternalNode children (#8101)
* **wallet:** remove private-key UTXO export, which leaked the spend key (#8102)
* **jellyfish:** make the JMT hash scheme an explicit parameter (#8096)
* **jellyfish:** remove public-API panics, bound traversal, check store integrity (#8094)

### Features

* **mempool:** add bans for gossip transactions ([#8127](https://github.com/tari-project/tari/issues/8127)) ([71de518](https://github.com/tari-project/tari/commit/71de51850621f1d42871fe17e21305c2ea4ea45b))
* **offline-signing:** render payload summaries before signing and show recipient output features ([#8130](https://github.com/tari-project/tari/issues/8130)) ([9e34e1a](https://github.com/tari-project/tari/commit/9e34e1a9232e27a724c0b0b7977d17fe9dd224ba))
* **base_node:** use mimalloc as the global allocator ([#8111](https://github.com/tari-project/tari/issues/8111)) ([e2adb3c](https://github.com/tari-project/tari/commit/e2adb3c959a139832ea98ffa571db249269d1dc9))
* **jellyfish:** make the JMT hash scheme an explicit parameter ([#8096](https://github.com/tari-project/tari/issues/8096)) ([29c9caa](https://github.com/tari-project/tari/commit/29c9caac9813a7c88cc267ba7d53268a6e8e0b03))
* **jellyfish:** native minicbor encoding, inline NibblePath and bitmap InternalNode children ([#8101](https://github.com/tari-project/tari/issues/8101)) ([0f21a29](https://github.com/tari-project/tari/commit/0f21a29cb867cf665776862bba115966a4029136))


### Bug Fixes

* **cli:** merge duplicate test modules in common_cli_args ([#8121](https://github.com/tari-project/tari/issues/8121)) ([ea909aa](https://github.com/tari-project/tari/commit/ea909aae0faf5897cf9319842584ba619fdef5aa))
* **cli:** parse key-value overrides using split_once to preserve values with equals and whitespace ([#8114](https://github.com/tari-project/tari/issues/8114)) ([9d9c44d](https://github.com/tari-project/tari/commit/9d9c44d2087c47a1f350e9b90d36b337ea75d947)), closes [#8037](https://github.com/tari-project/tari/issues/8037)
* **cli:** use resolved network when computing common.base_path ([#8113](https://github.com/tari-project/tari/issues/8113)) ([8206dc2](https://github.com/tari-project/tari/commit/8206dc2bc839deebbda1de38d1474a77e6f22288)), closes [#8038](https://github.com/tari-project/tari/issues/8038)
* **common:** replace serde_yaml with serde-saphyr to drop unsafe-libyaml ([#8116](https://github.com/tari-project/tari/issues/8116)) ([5cc7a6e](https://github.com/tari-project/tari/commit/5cc7a6e6e8f12be1f5e5ea6900e6bd95c7cf6dca)), closes [/github.com/tari-project/tari/pull/8116#discussion_r4267570814](https://github.com/tari-project//github.com/tari-project/tari/pull/8116/issues/discussion_r4267570814)
* **comms:** admit liveness by token, bound inbound handshakes and cap inbound connections ([#8119](https://github.com/tari-project/tari/issues/8119)) ([0e2c368](https://github.com/tari-project/tari/commit/0e2c36871e54d455f34f1a989d9ac86d7824dcdd)), closes [#8118](https://github.com/tari-project/tari/issues/8118)
* **comms:** bound messaging queues, fair inbound delivery, yamux window cap ([#8125](https://github.com/tari-project/tari/issues/8125)) ([e61fdcc](https://github.com/tari-project/tari/commit/e61fdcc851f1fb5faca31ed5cd7428e0038755a6)), closes [#8124](https://github.com/tari-project/tari/issues/8124) [/github.com/tari-project/tari/pull/8125#discussion_r4286726269](https://github.com/tari-project//github.com/tari-project/tari/pull/8125/issues/discussion_r4286726269) [/github.com/tari-project/tari/pull/8125#discussion_r4286726280](https://github.com/tari-project//github.com/tari-project/tari/pull/8125/issues/discussion_r4286726280) [/github.com/tari-project/tari/pull/8125#discussion_r4286726294](https://github.com/tari-project//github.com/tari-project/tari/pull/8125/issues/discussion_r4286726294)
* **comms:** lossless peer DB addresses, row cap and GC, direction-aware reaper, persisted bans ([#8124](https://github.com/tari-project/tari/issues/8124)) ([5c0b764](https://github.com/tari-project/tari/commit/5c0b764ef83b665be0a1149418c17d59ffb38b23)), closes [/github.com/tari-project/tari/pull/8124#discussion_r4280261505](https://github.com/tari-project//github.com/tari-project/tari/pull/8124/issues/discussion_r4280261505) [/github.com/tari-project/tari/pull/8124#discussion_r4280261508](https://github.com/tari-project//github.com/tari-project/tari/pull/8124/issues/discussion_r4280261508)
* **comms:** stop culled and idle RPC sessions promptly and bound internal channel sends ([#8118](https://github.com/tari-project/tari/issues/8118)) ([30d1302](https://github.com/tari-project/tari/commit/30d1302c63c345178dd01903dd10ecf2e0bd0d47))
* harden validation ([#8132](https://github.com/tari-project/tari/issues/8132)) ([9943038](https://github.com/tari-project/tari/commit/9943038f023621956ec4da584e1db3b7ea987f52))
* **identity:** prevent secret key leakage from malformed identity errors ([#8115](https://github.com/tari-project/tari/issues/8115)) ([758a331](https://github.com/tari-project/tari/commit/758a33191cde57c4987976307cf0df137d23822a)), closes [#8032](https://github.com/tari-project/tari/issues/8032)
* **sidechain:** weigh quorum certificates by signer voting power ([#8128](https://github.com/tari-project/tari/issues/8128)) ([0947574](https://github.com/tari-project/tari/commit/094757422bc3606786cd7f982efea9f1c0231b89))
* **validation:** require the canonical script on side-chain claimable burns ([#8126](https://github.com/tari-project/tari/issues/8126)) ([53eb690](https://github.com/tari-project/tari/commit/53eb690eab46aed7df7dc374e8576315570f15b8))
* **wallet:** derive imported transaction details from recovered output data ([#8133](https://github.com/tari-project/tari/issues/8133)) ([a243e1e](https://github.com/tari-project/tari/commit/a243e1e26387cbeab24522944777735f942646ac))
* **wallet:** reject coin_split_even when fee exceeds total input value ([#8112](https://github.com/tari-project/tari/issues/8112)) ([6a8313b](https://github.com/tari-project/tari/commit/6a8313ba189593acb27301c0ed575e6e0c2d758a)), closes [#8073](https://github.com/tari-project/tari/issues/8073) [/github.com/tari-project/tari/pull/8112#discussion_r4266959504](https://github.com/tari-project//github.com/tari-project/tari/pull/8112/issues/discussion_r4266959504)
* **common_sqlite:** owner-only database files, WAL set in create_pool, per-database profiles ([#8107](https://github.com/tari-project/tari/issues/8107)) ([b3fe279](https://github.com/tari-project/tari/commit/b3fe279e2ce594a2832aedf465ffbe5435531ffc)), closes [/github.com/tari-project/tari/pull/8107#discussion_r4256061979](https://github.com/tari-project//github.com/tari-project/tari/pull/8107/issues/discussion_r4256061979) [/github.com/tari-project/tari/pull/8107#discussion_r4256061988](https://github.com/tari-project//github.com/tari-project/tari/pull/8107/issues/discussion_r4256061988)
* **comms/dht:** bound per-peer flood-ban metrics and drop stale entries ([#8110](https://github.com/tari-project/tari/issues/8110)) ([859cde7](https://github.com/tari-project/tari/commit/859cde7d332cf7b31088b2376ea15320e42efb0a))
* **comms:** bound memory held for stalled yamux peers, RPC/sync streams and gRPC GetBlocks ([#8108](https://github.com/tari-project/tari/issues/8108)) ([48babe2](https://github.com/tari-project/tari/commit/48babe28a68856402028cda419f3b4b99a67a5ed))
* **key_manager:** low-impact hardening from the key manager security analysis ([#8106](https://github.com/tari-project/tari/issues/8106)) ([42977a2](https://github.com/tari-project/tari/commit/42977a22f7a8f38e811672451c16875fc21de167)), closes [#8077](https://github.com/tari-project/tari/issues/8077) [#8104](https://github.com/tari-project/tari/issues/8104)
* **ledger:** sign device sender-offset keys only through the reviewed metadata instruction ([#8104](https://github.com/tari-project/tari/issues/8104)) ([897835c](https://github.com/tari-project/tari/commit/897835c76d19e3e6c24daa89a7328b119d9eae19)), closes [#8098](https://github.com/tari-project/tari/issues/8098)
* **node:** enable HTTP/2 and TCP keepalives on the base node gRPC server ([#8109](https://github.com/tari-project/tari/issues/8109)) ([3506c52](https://github.com/tari-project/tari/commit/3506c52460d73a8094ca031550b2156528ed10ff)), closes [#8108](https://github.com/tari-project/tari/issues/8108)
* bound protobuf decode on every peer-reachable path ([#8095](https://github.com/tari-project/tari/issues/8095)) ([89f9ebd](https://github.com/tari-project/tari/commit/89f9ebd61648e5a44059ad65ee9a1d195f61266f))
* **jellyfish:** reject non-monotonic versions in batch_put_value_set ([#8092](https://github.com/tari-project/tari/issues/8092)) ([109da2b](https://github.com/tari-project/tari/commit/109da2bf1fcd85fcf8405fb6d0567aff5c8da314))
* **jellyfish:** remove public-API panics, bound traversal, check store integrity ([#8094](https://github.com/tari-project/tari/issues/8094)) ([faa66c8](https://github.com/tari-project/tari/commit/faa66c89e4c24033302ede227df8fe96aa36531c))
* **key_manager:** refuse degenerate nonces ([#8103](https://github.com/tari-project/tari/issues/8103)) ([6495266](https://github.com/tari-project/tari/commit/649526689842ef2017a255f39d4dd4c386969e10)), closes [#8099](https://github.com/tari-project/tari/issues/8099)
* **ledger:** keep alpha out of reach of the legacy host-indexed nonce instruction ([#8098](https://github.com/tari-project/tari/issues/8098)) ([74d1bcb](https://github.com/tari-project/tari/commit/74d1bcb737a548d827ac908caf4d2fbd64216f60))
* refuse root-bearing key ids as commitment masks and in offline signing payloads ([#8099](https://github.com/tari-project/tari/issues/8099)) ([7cc4d55](https://github.com/tari-project/tari/commit/7cc4d551a218fc226fea79bd231cc6ddc0c9235f))
* refuse to sign offline transactions that leave no change output ([#8093](https://github.com/tari-project/tari/issues/8093)) ([b2e27cb](https://github.com/tari-project/tari/commit/b2e27cba0bb1518e50b8de1c7a7d52f1796ef432))
* **wallet:** remove private-key UTXO export, which leaked the spend key ([#8102](https://github.com/tari-project/tari/issues/8102)) ([d74e2b4](https://github.com/tari-project/tari/commit/d74e2b42c787db46c9f313162e8b3390c6d04636)), closes [/github.com/tari-project/tari/pull/8102#discussion_r4229267983](https://github.com/tari-project//github.com/tari-project/tari/pull/8102/issues/discussion_r4229267983) [/github.com/tari-project/tari/pull/8102#discussion_r4229267993](https://github.com/tari-project//github.com/tari-project/tari/pull/8102/issues/discussion_r4229267993)


[6.1.0](https://github.com/tari-project/tari/compare/v6.1.0...v6.1.0) (2026-10-07)


### ⚠ BREAKING CHANGES

* **sidechain:** transaction commands carry their atom bytes (#8072)
* consensus limit on block body bytes (#8079)
* **sidechain:** commit to a transaction merkle root from protocol version 1 (#8076)
* tari_common hardening (#8075)
* update tari_crypto to 0.24 and return errors instead of Ok(false) from verification functions (#8074)
* tari_hashing audit remediation (#8071)

### Features

* rebootstrap peers when the DHT connection pool is starved ([#8082](https://github.com/tari-project/tari/issues/8082)) ([3f1eaef](https://github.com/tari-project/tari/commit/3f1eaeffd00272e47d513ad6f875f18a9997e480))
* **sidechain:** transaction commands carry their atom bytes ([#8072](https://github.com/tari-project/tari/issues/8072)) ([7fae2c7](https://github.com/tari-project/tari/commit/7fae2c7eb5195e6aa61410afaf187a35fcde926f))
* display the TIP-004 backoff adjusted target difficulty ([#8070](https://github.com/tari-project/tari/issues/8070)) ([e943cd2](https://github.com/tari-project/tari/commit/e943cd2f3f570212263c16481986c6f789e9dcf3))
* **sidechain:** commit to a transaction merkle root from protocol version 1 ([#8076](https://github.com/tari-project/tari/issues/8076)) ([827b85d](https://github.com/tari-project/tari/commit/827b85d0887e746d66a6a22f585b950c1e1be240))


### Bug Fixes

* blame the block that failed in a reorg and keep the strongest valid chain ([#8091](https://github.com/tari-project/tari/issues/8091)) ([542ce32](https://github.com/tari-project/tari/commit/542ce32b7510f50d44800e5d155d8119a53aeb63))
* consensus limit on block body bytes ([#8079](https://github.com/tari-project/tari/issues/8079)) ([0f6b4ca](https://github.com/tari-project/tari/commit/0f6b4caba728440e12641494d8bd20f9efc61658))
* **grpc:** bound the cost of GetTokensInCirculation ([#8081](https://github.com/tari-project/tari/issues/8081)) ([3640622](https://github.com/tari-project/tari/commit/364062213b7a9e67ba17a712657a3b1dcbfab902))
* keep yamux connections moving when substreams back up ([#8089](https://github.com/tari-project/tari/issues/8089)) ([c66f7f8](https://github.com/tari-project/tari/commit/c66f7f84502fffa997ca39108da22c9ae04d51d7))
* **minotari-utils:** fix three dbstats bugs affecting Windows and legacy chains ([#7866](https://github.com/tari-project/tari/issues/7866)) ([95d1fc2](https://github.com/tari-project/tari/commit/95d1fc224566f8717bbcc682cd2440514261e33e))
* name the block, algorithm and peer when proof of work is rejected ([#8085](https://github.com/tari-project/tari/issues/8085)) ([55f0deb](https://github.com/tari-project/tari/commit/55f0deb7df1e91c7fd289fb5a386b565a05be30a))
* narrow RandomX factory lock scope ([#8080](https://github.com/tari-project/tari/issues/8080)) ([4f2744a](https://github.com/tari-project/tari/commit/4f2744ae541eeb30ecf9cd4e0f1cfad2c1990888))
* enforce decoder parity across serde, borsh and both protobuf families ([#8077](https://github.com/tari-project/tari/issues/8077)) ([bfda797](https://github.com/tari-project/tari/commit/bfda797d53f38b05a1bbdfd0f33cb67b4b4cb68f)), closes [#8058](https://github.com/tari-project/tari/issues/8058) [#6686](https://github.com/tari-project/tari/issues/6686) [/github.com/tari-project/tari/pull/8077#discussion_r4182090837](https://github.com/tari-project//github.com/tari-project/tari/pull/8077/issues/discussion_r4182090837)
* tari script hardening ([#8065](https://github.com/tari-project/tari/issues/8065)) ([bc8ab3c](https://github.com/tari-project/tari/commit/bc8ab3cc53634615c0b7124c661cedcf97bbdd57))
* tari_common hardening ([#8075](https://github.com/tari-project/tari/issues/8075)) ([22dbca2](https://github.com/tari-project/tari/commit/22dbca27fcab4c55683644012ae190e132f5883b)), closes [/github.com/tari-project/tari/pull/8075#discussion_r4166886971](https://github.com/tari-project//github.com/tari-project/tari/pull/8075/issues/discussion_r4166886971) [/github.com/tari-project/tari/pull/8075#discussion_r4166886981](https://github.com/tari-project//github.com/tari-project/tari/pull/8075/issues/discussion_r4166886981)
* tari_hashing audit remediation ([#8071](https://github.com/tari-project/tari/issues/8071)) ([ddc22a2](https://github.com/tari-project/tari/commit/ddc22a26ead57bfdce56213023af58451c9ed5bf))
* update tari_crypto to 0.24 and return errors instead of Ok(false) from verification functions ([#8074](https://github.com/tari-project/tari/issues/8074)) ([2907aa9](https://github.com/tari-project/tari/commit/2907aa95eecf4477ae033157503ab9113c5f457b))
* **wallet:** consistent address and memo sizing ([#8068](https://github.com/tari-project/tari/issues/8068)) ([44a6373](https://github.com/tari-project/tari/commit/44a6373ff371ddf111f803bc32690deb9dfc9c40)), closes [/github.com/tari-project/tari/pull/8068#discussion_r4153796636](https://github.com/tari-project//github.com/tari-project/tari/pull/8068/issues/discussion_r4153796636)


### [6.0.1](https://github.com/tari-project/tari/compare/v6.0.0...v6.0.1) (2026-10-05)


### ⚠ BREAKING CHANGES

* side-chain data consensus rules (#8067)
* remove code template registration support from the base node and wallet (#8064)
* remove validator eviction from the base layer (#8062)
* **jellyfish:** domain-separate leaf and internal node hashes (#8060)
* **shutdown:** make drop, trigger and flag state agree; add reason and a bounded drain (#8061)
* **core:** prove burn claims with a burn output proof instead of a kernel proof (#8054)
* **wallet:** encode burn claim merkle proof as JSON instead of bincode (#8051)
* 
### Features

* harden mempool ([#8055](https://github.com/tari-project/tari/issues/8055)) ([2a6170a](https://github.com/tari-project/tari/commit/2a6170aeb5a244e2285885d538c2a338d5db487a))
* side-chain data consensus rules ([#8067](https://github.com/tari-project/tari/issues/8067)) ([19164b1](https://github.com/tari-project/tari/commit/19164b10196781dbad4a41856c805a6383889a3f))
* **core:** prove burn claims with a burn output proof instead of a kernel proof ([#8054](https://github.com/tari-project/tari/issues/8054)) ([615b211](https://github.com/tari-project/tari/commit/615b21148b3259b9628bc31d05c0abae5ffc29cf))
* **wallet:** encode burn claim merkle proof as JSON instead of bincode ([#8051](https://github.com/tari-project/tari/issues/8051)) ([49e8b3f](https://github.com/tari-project/tari/commit/49e8b3fa2538dd262c9255d7e09b31e5f99a4d24))


### Bug Fixes

* enforce decoder parity for bounded transaction types and validate every submission path ([#8058](https://github.com/tari-project/tari/issues/8058)) ([2a220ef](https://github.com/tari-project/tari/commit/2a220ef417bb93e25fcd06354fce0ba27cd24de5)), closes [#8055](https://github.com/tari-project/tari/issues/8055) [#8055](https://github.com/tari-project/tari/issues/8055)
* **jellyfish:** domain-separate leaf and internal node hashes ([#8060](https://github.com/tari-project/tari/issues/8060)) ([bcf9ea9](https://github.com/tari-project/tari/commit/bcf9ea96e88d5e594da977a8c17a7c892d0a60f9))
* **jellyfish:** harden deserialization and remove reachable panics ([#8059](https://github.com/tari-project/tari/issues/8059)) ([83586fd](https://github.com/tari-project/tari/commit/83586fd8a9523e9e4eaff4069130f84286bcb472))
* **mempool:** match sync inventory in linear time ([#8057](https://github.com/tari-project/tari/issues/8057)) ([9c79982](https://github.com/tari-project/tari/commit/9c79982650840547d03ff32f60df2e86c01064ff)), closes [/github.com/tari-project/tari/pull/8057#discussion_r4131700817](https://github.com/tari-project//github.com/tari-project/tari/pull/8057/issues/discussion_r4131700817)
* **shutdown:** make drop, trigger and flag state agree; add reason and a bounded drain ([#8061](https://github.com/tari-project/tari/issues/8061)) ([beffd2e](https://github.com/tari-project/tari/commit/beffd2ec5e4e38d5ca08694589a2275a440fc8d0))
* **wallet:** wallet output state consistency ([#8066](https://github.com/tari-project/tari/issues/8066)) ([e485aaa](https://github.com/tari-project/tari/commit/e485aaa903c1f2b58d936a87683bccc6e4d2e7ef)), closes [/github.com/tari-project/tari/pull/8066#discussion_r4142979339](https://github.com/tari-project//github.com/tari-project/tari/pull/8066/issues/discussion_r4142979339) [/github.com/tari-project/tari/pull/8066#discussion_r4142979354](https://github.com/tari-project//github.com/tari-project/tari/pull/8066/issues/discussion_r4142979354) [/github.com/tari-project/tari/pull/8066#discussion_r4142979361](https://github.com/tari-project//github.com/tari-project/tari/pull/8066/issues/discussion_r4142979361)
* **console-wallet:** --burn-proof-out sets the correct config key ([#8048](https://github.com/tari-project/tari/issues/8048)) ([9ac11ed](https://github.com/tari-project/tari/commit/9ac11ed8fd6171440eebb2e9c5218b54c381a903))
* refresh ledger comms_testing lockfile ([#8047](https://github.com/tari-project/tari/issues/8047)) ([8b02895](https://github.com/tari-project/tari/commit/8b02895998ef928ae03a54a11520f0f0854fd17f))
* **wallet:** use the wallet output's own commitment mask key id when signing a multisig withdrawal ([#8010](https://github.com/tari-project/tari/issues/8010)) ([584394d](https://github.com/tari-project/tari/commit/584394d2a880be961e8c53db8683741d786eefc1)), closes [#8009](https://github.com/tari-project/tari/issues/8009) [#8009](https://github.com/tari-project/tari/issues/8009) [#39](https://github.com/tari-project/tari/issues/39)
* private builds ([#8045](https://github.com/tari-project/tari/issues/8045)) ([88bc501](https://github.com/tari-project/tari/commit/88bc501c52680aafa4f1565bf999a70ec37e8529))
* stored target difficulty ([#8046](https://github.com/tari-project/tari/issues/8046)) ([d88fd75](https://github.com/tari-project/tari/commit/d88fd758e774b42a81abea0599a83acd2a3250ac))


* remove code template registration support from the base node and wallet ([#8064](https://github.com/tari-project/tari/issues/8064)) ([5cd2364](https://github.com/tari-project/tari/commit/5cd236411905f2a6c84642254f9fff7a4ae13f93))
* remove validator eviction from the base layer ([#8062](https://github.com/tari-project/tari/issues/8062)) ([ada0dd1](https://github.com/tari-project/tari/commit/ada0dd1905fb2e0eb5a7fb2d802ed1e29c5281ac))


## [6.0.0](https://github.com/tari-project/tari/compare/v5.6.0...v6.0.0) (2026-09-22)

### Features

* esme increase max monero rx seed height
* esme new backoff ([02e290a](https://github.com/tari-project/tari/commit/02e290ab6996d32a1b5d2824a030180ab6e887b8))
* **sidechain:** add a protocol version to the sidechain block header ([#7983](https://github.com/tari-project/tari/issues/7983)) ([db5ef65](https://github.com/tari-project/tari/commit/db5ef65951036c5e0c4c8163f5206c9435030c48))
* **sidechain:** bind epoch and height into the proposal vote signature ([#7982](https://github.com/tari-project/tari/issues/7982)) ([ddbf585](https://github.com/tari-project/tari/commit/ddbf585510f38deee8bbc7281a9bdc65abfd2540)), closes [#7983](https://github.com/tari-project/tari/issues/7983)
* test peers app ([#7977](https://github.com/tari-project/tari/issues/7977)) ([2fb6c82](https://github.com/tari-project/tari/commit/2fb6c82d554b64117cd0b6135acb8e3065d103b7))
* **wallet:** support excluding commitments from gRPC transfers ([#7974](https://github.com/tari-project/tari/issues/7974)) ([7ce6bec](https://github.com/tari-project/tari/commit/7ce6becca07f84a6a86abd36280a586846a651cb)), closes [tari-project/special_contributions#20](https://github.com/tari-project/special_contributions/issues/20)
* rfc tip 004 ([#7960](https://github.com/tari-project/tari/issues/7960)) ([89ea795](https://github.com/tari-project/tari/commit/89ea795722a06a290279d267d87413fceba9f1b3))
* improve wallet tx resubmit ([#7954](https://github.com/tari-project/tari/issues/7954)) ([701b3a6](https://github.com/tari-project/tari/commit/701b3a6992be1a38e89674afa1dbcb604f0b47b7))

### Bug Fixes
* fixes C29 mining verification
* fixes critical bug in RxM mining by exploiting keccak sponge data
* Fixes Rxt header mutability
* Fixes merkle root decoding* 
* **base_node/grpc:** honour get_blocks cancellation a ([#7997](https://github.com/tari-project/tari/issues/7997)) ([59009d4](https://github.com/tari-project/tari/commit/59009d4868aa25fd2fa961968e86d8bd0dfa982b)), closes [/github.com/tari-project/tari/pull/7997#discussion_r3967875363](https://github.com/tari-project//github.com/tari-project/tari/pull/7997/issues/discussion_r3967875363)
* decouple liveness ping timeout from ping interval ([#7992](https://github.com/tari-project/tari/issues/7992)) ([6bfdb52](https://github.com/tari-project/tari/commit/6bfdb52e32f3c6871b1f8233f021602775c75005))
* ledger nonce handling ([#8002](https://github.com/tari-project/tari/issues/8002)) ([dcc5672](https://github.com/tari-project/tari/commit/dcc567274f3db286bc44571b12ccee483bd639f0))
* ledger wallet cannot sign a change output ([#8003](https://github.com/tari-project/tari/issues/8003)) ([e49cc8d](https://github.com/tari-project/tari/commit/e49cc8d073ae6bd6752671d6eeeacf8c9c05ff88)), closes [#8000](https://github.com/tari-project/tari/issues/8000)
* sender offset and script key should not leave key manager ([#8000](https://github.com/tari-project/tari/issues/8000)) ([27eb720](https://github.com/tari-project/tari/commit/27eb72080529efa5b5bed734031bd6a296eeb9e6))
* mcp apps ([#7985](https://github.com/tari-project/tari/issues/7985)) ([aba0f2e](https://github.com/tari-project/tari/commit/aba0f2eb2c50b4b7de3cd95ca59dfea069a67516))
* stop running peer-database SQLite on tokio worker threads ([#7981](https://github.com/tari-project/tari/issues/7981)) ([600b400](https://github.com/tari-project/tari/commit/600b40074f0ded6f39ad0164ffe6c1b5ed233fe5))
*  header sync ([#7976](https://github.com/tari-project/tari/issues/7976)) ([c1b0dce](https://github.com/tari-project/tari/commit/c1b0dcee0307cc348fd5d1e06901f8ace46d03b1))
* enforce safe limits on RPC request handling ([#7972](https://github.com/tari-project/tari/issues/7972)) ([26f5d97](https://github.com/tari-project/tari/commit/26f5d9742be8f736c3a5711608859dd4ea15e27c)), closes [#3](https://github.com/tari-project/tari/issues/3) [#3](https://github.com/tari-project/tari/issues/3)
* **mmr:** return an error instead of panicking on malformed merkle pr… ([#7968](https://github.com/tari-project/tari/issues/7968)) ([c7a3631](https://github.com/tari-project/tari/commit/c7a3631d06ec7ae31ccf93302372a291abcdd523))
* upgrade random x ([#7969](https://github.com/tari-project/tari/issues/7969)) ([bbcc7d1](https://github.com/tari-project/tari/commit/bbcc7d15ec0b4b4cfe34326ffb671385688968ba))
* **wallet_ffi:** make TariVector borrow instead of consume ([#7964](https://github.com/tari-project/tari/issues/7964)) ([#7967](https://github.com/tari-project/tari/issues/7967)) ([e6fe270](https://github.com/tari-project/tari/commit/e6fe270161061812ed95c2ce67f2ebcc691ca046))
* **comms:** filter private DHT peer addresses ([#7946](https://github.com/tari-project/tari/issues/7946)) ([1f8706e](https://github.com/tari-project/tari/commit/1f8706e05f17ed60af798738b5dc8e0a9223e18e))
* deserialze ([#7951](https://github.com/tari-project/tari/issues/7951)) ([871471b](https://github.com/tari-project/tari/commit/871471b5dc6b5f6f6c96fdf8cfddbff69d52c273))
* improve connection dials ([#7950](https://github.com/tari-project/tari/issues/7950)) ([5e58f1f](https://github.com/tari-project/tari/commit/5e58f1f9fcd0245e9c8e530961ecc8182db9248c))
* offline details ([#7955](https://github.com/tari-project/tari/issues/7955)) ([afa1e44](https://github.com/tari-project/tari/commit/afa1e448fff09ebaa0e1192ee2406e4b76e18a95))
* overflow base node rpc ([#7961](https://github.com/tari-project/tari/issues/7961)) ([43310ec](https://github.com/tari-project/tari/commit/43310ec8488ed535d628a122534e4bf4a5568851))
* premine spend in wallet ([#7962](https://github.com/tari-project/tari/issues/7962)) ([1d5f6a7](https://github.com/tari-project/tari/commit/1d5f6a700c7f997a704dbfd3987d8759abaa3b33))
* prune vs archival inconsistancies ([#7949](https://github.com/tari-project/tari/issues/7949)) ([76036ac](https://github.com/tari-project/tari/commit/76036aca0b31eb6084e36d342069834aed55bcb2))

## [5.6.0](https://github.com/tari-project/tari/compare/v5.6.0...v5.6.0) (2026-08-05)


### Features
* peer improvements ([#7927](https://github.com/tari-project/tari-ghsa-wh49-x9c8-7jc8/issues/7927)) ([1a41b53](https://github.com/tari-project/tari-ghsa-wh49-x9c8-7jc8/commit/1a41b538e6125938515c6f971a360df99eb9629d))
* extra warning for printing seed words ([#7948](https://github.com/tari-project/tari/issues/7948)) ([3882c24](https://github.com/tari-project/tari/commit/3882c245a98e288c6f21b1338c1b3ad9e83c7cba))
* optimize clones during validation ([#7923](https://github.com/tari-project/tari/issues/7923)) ([4cf88a7](https://github.com/tari-project/tari/commit/4cf88a79c352423c1c2286a070f466843e46f02f))


### Bug Fixes

* actually perform DNSSEC validation on DNS seed records ([#7941](https://github.com/tari-project/tari/issues/7941)) ([eb0998a](https://github.com/tari-project/tari/commit/eb0998aa72d5d98685cb1724ad7eb1bb56f5f915))
* bound the number of signatures in a sidechain quorum certificate ([#7944](https://github.com/tari-project/tari/issues/7944)) ([876e0cb](https://github.com/tari-project/tari/commit/876e0cba5707e36c5a6e6aee7b72bf03eb9b7dfa))
* enforce MAX_SIZE invariant when deserializing bounded types ([#7942](https://github.com/tari-project/tari/issues/7942)) ([49992d4](https://github.com/tari-project/tari/commit/49992d43c1439a34f5c7148c3f555cda27e6e811))
* ensure requests are clamped to max number ([#7938](https://github.com/tari-project/tari/issues/7938)) ([7362479](https://github.com/tari-project/tari/commit/736247902c6f141e6995c24a9f92d0e8cb0f7db0))
* env leaking in logs ([#7929](https://github.com/tari-project/tari/issues/7929)) ([292f675](https://github.com/tari-project/tari/commit/292f67527fb792f62d01b055e1524ca80f8d468f))
* file permissions ([#7931](https://github.com/tari-project/tari/issues/7931)) ([be124c3](https://github.com/tari-project/tari/commit/be124c3ed056304e490d70282b2198b51fc29435))
* gate grpc get_network_state behind the method allow-list ([#7939](https://github.com/tari-project/tari/issues/7939)) ([ffdb193](https://github.com/tari-project/tari/commit/ffdb193a5ccfb51c3ef8625eabb5b2738f645034))
* grpc auth max length ([#7934](https://github.com/tari-project/tari/issues/7934)) ([57baf9b](https://github.com/tari-project/tari/commit/57baf9b307d8f8e35257955056b4b09eab60b2e6))
* idle rpc timeout ([#7937](https://github.com/tari-project/tari/issues/7937)) ([31fb18b](https://github.com/tari-project/tari/commit/31fb18b72ecb2e0aa7ff285cbf3ebaafbe8a138a))
* leger logs ([#7932](https://github.com/tari-project/tari/issues/7932)) ([10226da](https://github.com/tari-project/tari/commit/10226dab0ecb2dd0eab505358800777d3dc80d8d))
* libtor ports and passwords ([#7933](https://github.com/tari-project/tari/issues/7933)) ([9c98e5f](https://github.com/tari-project/tari/commit/9c98e5fae4050e9d9e08985b8e7454893abd3664))
* protect the paper wallet import temporary database ([#7945](https://github.com/tari-project/tari/issues/7945)) ([24f9255](https://github.com/tari-project/tari/commit/24f9255ea0cce85eb505d6d6ff54b1bbd95d2361))
* tari transaction component security hardening ([#7940](https://github.com/tari-project/tari/issues/7940)) ([725748d](https://github.com/tari-project/tari/commit/725748d2e687955948d32ef357b52d43b1e9f87c))
* validate pre-mine session ID before using it as a path ([#7943](https://github.com/tari-project/tari/issues/7943)) ([26d253e](https://github.com/tari-project/tari/commit/26d253e9b8a5c7f32702936b62bd86aa7bf9a69f))
* risv builds ([#7928](https://github.com/tari-project/tari-ghsa-wh49-x9c8-7jc8/issues/7928)) ([6a1ee9c](https://github.com/tari-project/tari-ghsa-wh49-x9c8-7jc8/commit/6a1ee9c81b3f8c92adc079e747d49b346201235f))

## [5.5.0](https://github.com/tari-project/tari/compare/v5.4.0...v5.5.0) (2026-07-16)

### ⚠ BREAKING CHANGES

* enforce unique burn commtiments (#7910)

### Features

*  better logs ([#7924](https://github.com/tari-project/tari/issues/7924)) ([2c394a9](https://github.com/tari-project/tari/commit/2c394a9ded48067cd4383e345a877a7cfb272b97))
*  better resize management ([#7906](https://github.com/tari-project/tari/issues/7906)) ([45425cb](https://github.com/tari-project/tari/commit/45425cb325afeba28bfecb44e945d3c68f6b9d39))
* add mined_in_epoch to burn claim proof file ([#7919](https://github.com/tari-project/tari/issues/7919)) ([dd1cf1d](https://github.com/tari-project/tari/commit/dd1cf1d018a3876e949bf9c3b423ac3bdffd694d))
* enforce unique burn commtiments ([#7910](https://github.com/tari-project/tari/issues/7910)) ([8c10d94](https://github.com/tari-project/tari/commit/8c10d94184a2b8376c99a7c6c85dc1959b86ee8a))
* improve node pool management ([#7921](https://github.com/tari-project/tari/issues/7921)) ([9542ed2](https://github.com/tari-project/tari/commit/9542ed274e31dd759cdd65b084403e3cef6b7423))
* improve peer sync ([#7903](https://github.com/tari-project/tari/issues/7903)) ([1dbd6e0](https://github.com/tari-project/tari/commit/1dbd6e06e1ba3ad127daf5ad0e716901a4cf9208))
* improve template calls ([#7900](https://github.com/tari-project/tari/issues/7900)) ([a1845cc](https://github.com/tari-project/tari/commit/a1845ccb524a58a8399aa9534d152daa624c203d))
* **installer:** add unified Minotari Ledger installer ([#7864](https://github.com/tari-project/tari/issues/7864)) ([bad5a5f](https://github.com/tari-project/tari/commit/bad5a5fb3f077cf03d81d51362916b7bb4b46c2f)), closes [#7795](https://github.com/tari-project/tari/issues/7795)
* make taripulse optional ([#7897](https://github.com/tari-project/tari/issues/7897)) ([4223d34](https://github.com/tari-project/tari/commit/4223d34c2221a8c804fe971297696ac1c25935ac))
* use uv and not python directly ([#7922](https://github.com/tari-project/tari/issues/7922)) ([1c714ec](https://github.com/tari-project/tari/commit/1c714ecc5b374b70cec64e3576ac172e1168189a))


### Bug Fixes

* coinbase status ([#7911](https://github.com/tari-project/tari/issues/7911)) ([1739585](https://github.com/tari-project/tari/commit/173958528be1722e06d71ab936ca54da0c858dd4))
* **deps:** update crossbeam-epoch advisory ([#7918](https://github.com/tari-project/tari/issues/7918)) ([1c7c5ac](https://github.com/tari-project/tari/commit/1c7c5acba21112b735ed69f290cca75dc5433cb9))
* harden utxo scanner ([#7898](https://github.com/tari-project/tari/issues/7898)) ([4062b24](https://github.com/tari-project/tari/commit/4062b241fc24dabdb46965b79fe22a99d01dd285))
* prune  deleted_txo_hash_to_header_index ([#7894](https://github.com/tari-project/tari/issues/7894)) ([8871066](https://github.com/tari-project/tari/commit/88710661114317c71079ab56adacc676fef31cd6))
* reduce listening state log spam ([#7905](https://github.com/tari-project/tari/issues/7905)) ([7c1104f](https://github.com/tari-project/tari/commit/7c1104f2e215a40faa6ed7b343859f4a3cf3ea46))
## [5.4.0](https://github.com/tari-project/tari/compare/v5.3.1...v5.4.0) (2026-06-30)


### Features

* harden prune mode ([#7902](https://github.com/tari-project/tari/issues/7902)) ([152e281](https://github.com/tari-project/tari/commit/152e2811e7d2b8df10aaa13afa9b00ad08d75c83))
* change wallet output selection ([#7889](https://github.com/tari-project/tari/issues/7889)) ([401093a](https://github.com/tari-project/tari/commit/401093ac031b0ad7d7bab8d350a7f6631f50b050))
* harden block add ([#7888](https://github.com/tari-project/tari/issues/7888)) ([9125a95](https://github.com/tari-project/tari/commit/9125a9500dc4ae3a1b512fc575a658db894d40f5))
* bundle install scripts ([#7879](https://github.com/tari-project/tari/issues/7879)) ([fe12274](https://github.com/tari-project/tari/commit/fe1227415e7a8c40ba71b30ee8fd69ea09bd2d46))
* update reorg logic ([#7881](https://github.com/tari-project/tari/issues/7881)) ([9d41c68](https://github.com/tari-project/tari/commit/9d41c68c988bf6d481249f7c061b3893a4b0c538))
* add ledger scripts to assets ([#7878](https://github.com/tari-project/tari/issues/7878)) ([5822b36](https://github.com/tari-project/tari/commit/5822b36c81deb10fb540be1d54e34b901e4b0701))
* make lmdb compaction disk space non fatal ([#7874](https://github.com/tari-project/tari/issues/7874)) ([1b13660](https://github.com/tari-project/tari/commit/1b1366088a4d8dec6376269e5bb4c7d190b74923))
* add synced gRPC healthcheck ([#7867](https://github.com/tari-project/tari/issues/7867)) ([561f415](https://github.com/tari-project/tari/commit/561f41531bd04c52413b9394154a503f20282881))
* change connection handling ([#7865](https://github.com/tari-project/tari/issues/7865)) ([8b3e358](https://github.com/tari-project/tari/commit/8b3e3582c00337dc034a2f199b0b3f57f1b4dbd1))
* improve migration flow of jmt upgrade ([#7862](https://github.com/tari-project/tari/issues/7862)) ([0c12351](https://github.com/tari-project/tari/commit/0c123516654a0feb63901d7ef3e149d94cbb88df))
* add peer transport preference modes ([#7851](https://github.com/tari-project/tari/issues/7851)) ([0c3c87d](https://github.com/tari-project/tari/commit/0c3c87df4ce14938be56fc3cbd056298484a5600)), closes [#7830](https://github.com/tari-project/tari/issues/7830)
* **wallet:** migrate legacy output key-ids to current format on startup (closes [#7829](https://github.com/tari-project/tari/issues/7829)) ([#7859](https://github.com/tari-project/tari/issues/7859)) ([9e9c832](https://github.com/tari-project/tari/commit/9e9c8323f0d4bddb2631ff789b4e4c00004ae6fb))
* **wallet:** stealth-address claim key for L1->L2 burns ([#7861](https://github.com/tari-project/tari/issues/7861)) ([d17fac8](https://github.com/tari-project/tari/commit/d17fac8e588c98820dff1250c4e00752545a6aed)), closes [tari-project/tari-ootle#1890](https://github.com/tari-project/tari-ootle/issues/1890)
* **sidechain:** carry next-epoch hash in EndEpoch command ([#7856](https://github.com/tari-project/tari/issues/7856)) ([941dd85](https://github.com/tari-project/tari/commit/941dd8592993629bbb1d2cc9f0dca51689a4bfef))
* better wallet feedback ([#7845](https://github.com/tari-project/tari/issues/7845)) ([88b893b](https://github.com/tari-project/tari/commit/88b893b437cdef7658b18d3b69e4af4a40b5bbee))
* **xmrig-proxy:** add getinfo and getheight methods to the node's integrated xmrig_proxy ([#7827](https://github.com/tari-project/tari/issues/7827)) ([7ae1410](https://github.com/tari-project/tari/commit/7ae14100bcc3844f14d1e6a5b10cd221f0bed1ad))


### Bug Fixes

* update wallet utxo selection ([#7895](https://github.com/tari-project/tari/issues/7895)) ([6c2937c](https://github.com/tari-project/tari/commit/6c2937cb78365a20a5243fcd469bfd7d7b351caf))
* diff check ([#7890](https://github.com/tari-project/tari/issues/7890)) ([0741da5](https://github.com/tari-project/tari/commit/0741da50efbbd830f2e724ec246ff720f8b064c8))
* ledger ([#7877](https://github.com/tari-project/tari/issues/7877)) ([0fd9331](https://github.com/tari-project/tari/commit/0fd933111c831711f9117db85d4d376ba77b207f))
* **base_node:** reject duplicate validator node registrations within a block ([#7870](https://github.com/tari-project/tari/issues/7870)) ([d584707](https://github.com/tari-project/tari/commit/d584707bf6aa98e495d7e5f9e4e1c93bf15cebbc))
* potential cache issues ([#7623](https://github.com/tari-project/tari/issues/7623)) ([7cab6cb](https://github.com/tari-project/tari/commit/7cab6cb9c18ab164147275dac1cde31513fa42e0))
* remove unnecessary clone from [#7868](https://github.com/tari-project/tari/issues/7868) ([#7869](https://github.com/tari-project/tari/issues/7869)) ([e2cf3b5](https://github.com/tari-project/tari/commit/e2cf3b50ace10954f9c031870f1b19d110119a97))
* **wallet:** bind target sidechain into burn claim ownership proof ([#7868](https://github.com/tari-project/tari/issues/7868)) ([00ab044](https://github.com/tari-project/tari/commit/00ab044565ee994782a53947f9c7ea4008437afc)), closes [tari-project/tari-ootle#445](https://github.com/tari-project/tari-ootle/issues/445)
* **common:** make StaticApplicationInfo work for crates.io consumers ([#7860](https://github.com/tari-project/tari/issues/7860)) ([3241ca9](https://github.com/tari-project/tari/commit/3241ca916bf0b6529ca72ca27e5eb748aa1b29af))
* improve pool management ([#7857](https://github.com/tari-project/tari/issues/7857)) ([53f34f2](https://github.com/tari-project/tari/commit/53f34f25fb68f8fb42a63dc64eeb43f52d27dc1f))
* builds ([#7841](https://github.com/tari-project/tari/issues/7841)) ([ca68990](https://github.com/tari-project/tari/commit/ca689909ebd8cdb32e7a0c44944bc9a6875f5ccf))
* increase buffer ([#7844](https://github.com/tari-project/tari/issues/7844)) ([cbce477](https://github.com/tari-project/tari/commit/cbce477b37155b7352eed9a1d063108bc97e9ca4))
* jmt data usage ([#7824](https://github.com/tari-project/tari/issues/7824)) ([2ffe7da](https://github.com/tari-project/tari/commit/2ffe7dadcb319037482edf2daa77d6c3098fcd28))

## [5.2.1](https://github.com/tari-project/tari/compare/v5.2.1...v5.3.0) (2026-04-28)


### ⚠ BREAKING CHANGES

* **sidechain:** include `epoch_hash` in sidechain block header ([#7767](https://github.com/tari-project/tari/issues/7767))
* set epoch length to 10 for all networks ([#7725](https://github.com/tari-project/tari/issues/7725))


### Features

#### Wallet

* add branch and bound as UTXO selection option ([#7651](https://github.com/tari-project/tari/issues/7651)) ([4e4cec3](https://github.com/tari-project/tari/commit/4e4cec34f5c035d116c088a0ed400c33763d94a8))
* wire branch and bound into the console wallet ([#7671](https://github.com/tari-project/tari/issues/7671)) ([5af622e](https://github.com/tari-project/tari/commit/5af622ef382d1deffd9b9c6dfdc99ecd2e1526f4))
* offline signer support ([#7663](https://github.com/tari-project/tari/issues/7663)) ([d8c76a0](https://github.com/tari-project/tari/commit/d8c76a017b82b7b7ce3efb6e72d5f2b0bef77fe9))
* payref tracking ([#7734](https://github.com/tari-project/tari/issues/7734)) ([f247880](https://github.com/tari-project/tari/commit/f247880339a520bd68c623cc1f67a27e989a5218))
* sparse block header storage for wallet scanner ([#7744](https://github.com/tari-project/tari/issues/7744)) ([317a59a](https://github.com/tari-project/tari/commit/317a59a9f96fce4a70ffcb6004a645241c783f14))
* improved wallet debugging tools ([#7755](https://github.com/tari-project/tari/issues/7755)) ([af60157](https://github.com/tari-project/tari/commit/af601575efe7a197a46dceb82c6f9e302249f610))
* improved transaction feedback ([#7754](https://github.com/tari-project/tari/issues/7754)) ([24011fd](https://github.com/tari-project/tari/commit/24011fd50210f3234529729c75d511f92a290867))
* `export-audit` CLI command for wallet transaction CSV export ([#7700](https://github.com/tari-project/tari/issues/7700)) ([98aebeb](https://github.com/tari-project/tari/commit/98aebebf1ef2c99608230196134cb2ac3512e577))
* remove libtor from console wallet ([#7653](https://github.com/tari-project/tari/issues/7653)) ([d7da75c](https://github.com/tari-project/tari/commit/d7da75c620aa4a9795b59bea49ed8b1ac14c0ea7))
* install scripts for Ledger ([#7694](https://github.com/tari-project/tari/issues/7694)) ([9235d76](https://github.com/tari-project/tari/commit/9235d76099dbe816216876b3d7622a5ffbdc6e76))
*  feat: add api to change birthday ([#7782](https://github.com/tari-project/tari/pull/7782))


#### Base node

* background database pruning for large prune operations ([#7739](https://github.com/tari-project/tari/issues/7739)) ([0e5f9ca](https://github.com/tari-project/tari/commit/0e5f9ca0d29adf1b13dc15361d91a950065e1288))
* new node pool management logic ([#7728](https://github.com/tari-project/tari/issues/7728)) ([f70500d](https://github.com/tari-project/tari/commit/f70500d01447256fc45777531641478fbfc596a7))
* network silence mode ([#7696](https://github.com/tari-project/tari/issues/7696)) ([8354e8a](https://github.com/tari-project/tari/commit/8354e8acb53724588c71dfc6e440830c05829b40))
* wait-for-shutdown support ([#7666](https://github.com/tari-project/tari/issues/7666)) ([e8e9eaf](https://github.com/tari-project/tari/commit/e8e9eaf828cd445d9cd863d57d9efa8ae79af11a))
* make readiness gRPC a config option ([#7678](https://github.com/tari-project/tari/issues/7678)) ([6f8f361](https://github.com/tari-project/tari/commit/6f8f3617e8e8f36526356aed354c215c72ec9f64))
* show `-p` overrides in `print-env` and improve unknown-field config errors ([#7701](https://github.com/tari-project/tari/issues/7701)) ([c99231a](https://github.com/tari-project/tari/commit/c99231aec78d831918e512e0ce4701da297db3f7))
* add metric to track mempool double spends ([#7699](https://github.com/tari-project/tari/issues/7699)) ([ba3b103](https://github.com/tari-project/tari/commit/ba3b1037379683e8956e43af6b9070904fb60c27))
* add new reorg metrics ([#7697](https://github.com/tari-project/tari/issues/7697)) ([bfb007b](https://github.com/tari-project/tari/commit/bfb007bc9d0d9e00e18952ebd8a563a02f06d6d1))

#### APIs

* `exclude_inputs` query parameter on the `sync_utxos_by_block` endpoint ([#7723](https://github.com/tari-project/tari/issues/7723)) ([363b9fe](https://github.com/tari-project/tari/commit/363b9fedf775683d45430c1df6f0849df335ebee))
* updated API for deleted block info ([#7735](https://github.com/tari-project/tari/issues/7735)) ([5eeca3a](https://github.com/tari-project/tari/commit/5eeca3a4ca1ec440a6547fa130d95d681f8f9b20))

#### Mining

* allow XMRig to request a block template from a Tari node ([#7714](https://github.com/tari-project/tari/issues/7714)) ([3b6f685](https://github.com/tari-project/tari/commit/3b6f685840a97d47d7bf8d098560449eefa38b17))
* convert merge mining cucumber tests to RxT ([#7747](https://github.com/tari-project/tari/issues/7747)) ([f75de46](https://github.com/tari-project/tari/commit/f75de46d4908748e2a479773d3bb5c9a559bafeb))


### Bug Fixes

#### Sync and networking

* better sync ([#7774](https://github.com/tari-project/tari/issues/7774)) ([11dc8d2](https://github.com/tari-project/tari/commit/11dc8d2d976e0078f324a4240b20b187818f5849))
* seed peer connections kept open ([#7687](https://github.com/tari-project/tari/issues/7687)) ([01b107f](https://github.com/tari-project/tari/commit/01b107fe75fa1f47ac6b92bb1e6a12811df4c2da))
* fix sync peer swapping by in ([#7781](https://github.com/tari-project/tari/pull/7781))

#### Wallet

* branch-and-bound edge case ([#7768](https://github.com/tari-project/tari/issues/7768)) ([566193d](https://github.com/tari-project/tari/commit/566193d466973dc041a89249defa278670312cd9))
* miscellaneous edge cases ([#7769](https://github.com/tari-project/tari/issues/7769)) ([b32d517](https://github.com/tari-project/tari/commit/b32d51745b1542a7691d4661634dac83a286b65e))
* legacy transaction status ([#7756](https://github.com/tari-project/tari/issues/7756)) ([35768f1](https://github.com/tari-project/tari/commit/35768f19aa4c4a6f25a0419b592eeb507657592a))
* burn claim flow ([#7658](https://github.com/tari-project/tari/issues/7658)) ([f42e14d](https://github.com/tari-project/tari/commit/f42e14ddac360db0bda56eff43e6c7e00167fb10))
* save complete burn proof to file ([#7726](https://github.com/tari-project/tari/issues/7726)) ([5a278cb](https://github.com/tari-project/tari/commit/5a278cb8834acc10ebe714c39f012249ea2e966c))
* correct displayed transaction fee ([#7659](https://github.com/tari-project/tari/issues/7659)) ([6453d3e](https://github.com/tari-project/tari/commit/6453d3eaf6895373605601b65844268dae4d0198))
* user-pays-fee and replace-by-fee behaviour ([#7662](https://github.com/tari-project/tari/issues/7662)) ([b95e35f](https://github.com/tari-project/tari/commit/b95e35f88096cefa1662ad95bf24366f7856906a))
* fee-per-gram stat call for HTTP calls ([#7667](https://github.com/tari-project/tari/issues/7667)) ([68ae120](https://github.com/tari-project/tari/commit/68ae1205801cfc784924fcab4ae1f2f93463a037))
* kernel Merkle proof fetching ([#7665](https://github.com/tari-project/tari/issues/7665)) ([20c4672](https://github.com/tari-project/tari/commit/20c4672f1efaf44c5394171fdc8b67af1964e59f))
* remove blocking base node call in `TransactionServiceRequest::FetchUnspentOutputs` ([#7724](https://github.com/tari-project/tari/issues/7724)) ([b44dee8](https://github.com/tari-project/tari/commit/b44dee8395a8d15c2a447d82039de016209595aa))
* `import-paper-wallet` when `base-dir` is absolute ([#7720](https://github.com/tari-project/tari/issues/7720)) ([394e22d](https://github.com/tari-project/tari/commit/394e22d222fc5e03e8e6b714dfc6ecec95ec2520))
* wallet scanning edge case ([#7657](https://github.com/tari-project/tari/issues/7657)) ([c70542d](https://github.com/tari-project/tari/commit/c70542dea56367ce7ed56dd5542039f7f3689f13))
* wallet handling of duplicate blocks ([#7656](https://github.com/tari-project/tari/issues/7656)) ([3f0bea1](https://githu


## [4.10.0](https://github.com/tari-project/tari/compare/v4.9.1...v4.10.0) (2025-07-18)


### ⚠ BREAKING CHANGES

* only scan in 100 block sections (#7344)
* remove wallet ffi transport (#7347)
* add birthday offset to wallet create (#7345)
* add initial validation flag to wallet state (#7341)

### Features

* add birthday offset to wallet create ([#7345](https://github.com/tari-project/tari/issues/7345)) ([68c996e](https://github.com/tari-project/tari/commit/68c996e66c50022e4f05c35c11f909c77c834b17))
* add initial validation flag to wallet state ([#7341](https://github.com/tari-project/tari/issues/7341)) ([323e308](https://github.com/tari-project/tari/commit/323e3080548e28961296b03050130a00b3aae8eb))
* add output hash of inputs to scanning stream ([#7334](https://github.com/tari-project/tari/issues/7334)) ([3ceac84](https://github.com/tari-project/tari/commit/3ceac84bab363db69b98fd6563423f1d55e80ae0))
* only scan in 10 block sections ([#7344](https://github.com/tari-project/tari/issues/7344)) ([d2e6df9](https://github.com/tari-project/tari/commit/d2e6df99d4b2330fe2131b2cea723cf43bbfa853))
* remove wallet ffi transport ([#7347](https://github.com/tari-project/tari/issues/7347)) ([422af03](https://github.com/tari-project/tari/commit/422af038d6cc5ebec1ce8fa3a10b06ecdf7be70c))


### Bug Fixes

* coinbase detection ([#7337](https://github.com/tari-project/tari/issues/7337)) ([9eb66d4](https://github.com/tari-project/tari/commit/9eb66d40705cfd5024644abc84a8f581a316b185))
* ffi callbacks ([#7340](https://github.com/tari-project/tari/issues/7340)) ([c83ff6a](https://github.com/tari-project/tari/commit/c83ff6acd3eb1fe77e10f3ee495cf6405be91376))

### [4.9.1](https://github.com/tari-project/tari/compare/v4.9.0...v4.9.1) (2025-07-16)


### Features

* add transport dial timeout ([#7312](https://github.com/tari-project/tari/issues/7312)) ([0ab5252](https://github.com/tari-project/tari/commit/0ab52522c85fd35b5ccaf17f9a99611d340c77f3))
* enable caching of http requests ([#7325](https://github.com/tari-project/tari/issues/7325)) ([db97351](https://github.com/tari-project/tari/commit/db973514ddd55475e8091e1e14abaec65b500b04))
* replace by fee and user pay for fee commands ([#7284](https://github.com/tari-project/tari/issues/7284)) ([a877048](https://github.com/tari-project/tari/commit/a877048936562b305429d477a8deda0369cb85c6))
* update search-utxo with payref info ([#7319](https://github.com/tari-project/tari/issues/7319)) ([24ae263](https://github.com/tari-project/tari/commit/24ae263755ca60929d0df13150754e0d9b05e3bf))


### Bug Fixes

* blocking main tokio thread when reading last latency ([#7320](https://github.com/tari-project/tari/issues/7320)) ([4b8745e](https://github.com/tari-project/tari/commit/4b8745ed5a671227281b2ef0dff7dab4feef22b5))
* http wallet json_rpc route size limit ([#7324](https://github.com/tari-project/tari/issues/7324)) ([5dcaccd](https://github.com/tari-project/tari/commit/5dcaccdea535a06f89412cc69194844e44b11ff1))


## [4.9.0](https://github.com/tari-project/tari/compare/v4.8.0...v4.9.0) (2025-07-14)


### ⚠ BREAKING CHANGES

* full http wallet refactor (#7215)

### Features

* add concurrency when contacting seed peers while performing seed strap ([#7294](https://github.com/tari-project/tari/issues/7294)) ([453ebb6](https://github.com/tari-project/tari/commit/453ebb691c9b64877c1325d049e628cb6517f11d))
* add minotari_utils ([#7157](https://github.com/tari-project/tari/issues/7157)) ([1ffeef7](https://github.com/tari-project/tari/commit/1ffeef769c41c5f73cdc8b7ce0ca8a5cea3d4f72))
* message signing exposed via gRPC ([#7299](https://github.com/tari-project/tari/issues/7299)) ([2493ee3](https://github.com/tari-project/tari/commit/2493ee36ff7b3577901ff81d0e52d66e1369edb9))
* modify soft disconnect criteria ([#7307](https://github.com/tari-project/tari/issues/7307)) ([35b5db7](https://github.com/tari-project/tari/commit/35b5db767c893f860a8ebc661526227c8299b9b1))
* full http wallet refactor ([#7215](https://github.com/tari-project/tari/issues/7215)) ([482a70e](https://github.com/tari-project/tari/commit/482a70e41cf06d7c2e09014a90f9f39510c0d807))


### Bug Fixes

* dont start second utxo scanner for recovery ([#7298](https://github.com/tari-project/tari/issues/7298)) ([32dbe08](https://github.com/tari-project/tari/commit/32dbe082b2c23d50b48886f89ec03508d1a5385e))
* freebsd build process failure ([#7302](https://github.com/tari-project/tari/issues/7302)) ([e3891f1](https://github.com/tari-project/tari/commit/e3891f1c1b5226b8f9b8d81991031f55b5aef21d))
* increase http server limit ([#7314](https://github.com/tari-project/tari/issues/7314)) ([433942a](https://github.com/tari-project/tari/commit/433942ae40b22adfe5b7381bc2debf2020495479))
* scanned height tracking ([#7301](https://github.com/tari-project/tari/issues/7301)) ([e0cc004](https://github.com/tari-project/tari/commit/e0cc004acc24ad58706bf5ad89b6f2b1460e3374))
* seed peers being disconnected while seedstrap is in progress ([#7303](https://github.com/tari-project/tari/issues/7303)) ([ea52f7f](https://github.com/tari-project/tari/commit/ea52f7f97309e6206e09d9eecee460f07de030aa))
* view wallet scan height ([#7313](https://github.com/tari-project/tari/issues/7313)) ([adbfcef](https://github.com/tari-project/tari/commit/adbfcef2858ad7e1d21001ecf7ae75331ef3c3a2))
* wallet sync command ([#7305](https://github.com/tari-project/tari/issues/7305)) ([081969a](https://github.com/tari-project/tari/commit/081969a339cb2b79695f094eae38baf6fc320910))


## [4.8.0](https://github.com/tari-project/tari/compare/v4.7.0...v4.8.0) (2025-07-07)


### ⚠ BREAKING CHANGES

* expand gRPC readiness status to contain current processed block info (#7262)
* payref migration and indexes, add grpc query via output hash (#7266)
* improve grpc token supply (#7261)

### Features

* add payref background task ([#7280](https://github.com/tari-project/tari/issues/7280)) ([a2b8a93](https://github.com/tari-project/tari/commit/a2b8a93d256759169db183e254e930051cd382bb))
* auto zero value coinbase reward calculation ([#7259](https://github.com/tari-project/tari/issues/7259)) ([607729a](https://github.com/tari-project/tari/commit/607729a6b7d5791f023803c2724b3311aa4d98c7))
* expand gRPC readiness status to contain current processed block info ([#7262](https://github.com/tari-project/tari/issues/7262)) ([ee9f76d](https://github.com/tari-project/tari/commit/ee9f76da2cf5d7b6cd6d14492e5267429b7dc137))
* improve connection stats ([#7285](https://github.com/tari-project/tari/issues/7285)) ([bf3cc16](https://github.com/tari-project/tari/commit/bf3cc164c99c9e32fc42ac31d3dae91919260aa5))
* improve grpc token supply ([#7261](https://github.com/tari-project/tari/issues/7261)) ([b072a6f](https://github.com/tari-project/tari/commit/b072a6f6c13ff489248355fc01e034a20043f128))
* new ffi method to get payment_id from tari address ([#7282](https://github.com/tari-project/tari/issues/7282)) ([37fd3e4](https://github.com/tari-project/tari/commit/37fd3e48d7f31a1180912c04ee6277e9f664f474))


### Bug Fixes

* correctly validate coinbase transactions for recovered wallets ([#7278](https://github.com/tari-project/tari/issues/7278)) ([3d5a043](https://github.com/tari-project/tari/commit/3d5a0439d1cfb43e39355d34ecdf5af90c50fc14))
* payref migration and indexes, add grpc query via output hash ([#7266](https://github.com/tari-project/tari/issues/7266)) ([3ceea6e](https://github.com/tari-project/tari/commit/3ceea6e738a2e027ed83c7992c8d40f9c8a2b825))


### [4.7.0](https://github.com/tari-project/tari/compare/v4.6.2...v4.7.0) (2025-06-26)


### Features

* offline signing ([#7122](https://github.com/tari-project/tari/issues/7122)) ([86539c8](https://github.com/tari-project/tari/commit/86539c858cd452a3194267f97c34f2a2324d9659))


### Bug Fixes

* get_all_completed_transactions limit issues ([#7267](https://github.com/tari-project/tari/issues/7267)) ([da3f82d](https://github.com/tari-project/tari/commit/da3f82db3108357adb34bcacaf240be9bf9a8bbd))
* ledger builds ([#7260](https://github.com/tari-project/tari/issues/7260)) ([d3676ef](https://github.com/tari-project/tari/commit/d3676ef8a921c50968bc57bbfded8c77e072c565))

### [4.6.2](https://github.com/tari-project/tari/compare/v4.6.1...v4.6.2) (2025-06-24)


### Bug Fixes

* remove long timeout in interactive_tx till tx is persisted into db ([#7252](https://github.com/tari-project/tari/issues/7252)) ([3a78aba](https://github.com/tari-project/tari/commit/3a78aba2a5ed8c764525687ede683cc726ac880a))

### [4.6.1](https://github.com/tari-project/tari/compare/v4.6.0...v4.6.1) (2025-06-23)


### Features

* readiness status during initialization ([#7240](https://github.com/tari-project/tari/issues/7240)) ([078cad8](https://github.com/tari-project/tari/commit/078cad82efab14e79df411fa00c350b909402bda))


### Bug Fixes

* database cannot resize on jmt write ([#7244](https://github.com/tari-project/tari/issues/7244)) ([1df5cfe](https://github.com/tari-project/tari/commit/1df5cfeb91472cac482169b2e18605b540242845))
* minotari_merge_mining_proxy returns Tari block hash even if submit_to_origin is disabled ([#7242](https://github.com/tari-project/tari/issues/7242)) ([d21f99c](https://github.com/tari-project/tari/commit/d21f99ce982b534b976f08c0808bd59c6d3aff54))
* 
## [4.6.0](https://github.com/tari-project/tari/compare/v4.5.0...v4.6.0) (2025-06-20)


### Features

* add gprc methods to get fees ([#7235](https://github.com/tari-project/tari/issues/7235)) ([83969f3](https://github.com/tari-project/tari/commit/83969f3a46f92fe6cab59b0ae035a34dc8a46853))
* limit txs searches ([#7236](https://github.com/tari-project/tari/issues/7236)) ([6c6f47f](https://github.com/tari-project/tari/commit/6c6f47f2d2da250e077c8c88722ad6148b166e00))


### Bug Fixes

* grpc interactive transaction transfer ([#7234](https://github.com/tari-project/tari/issues/7234)) ([15471bc](https://github.com/tari-project/tari/commit/15471bc981be9f3c5493e747aaf32f2600ce665d))
* imported transaction directions ([#7233](https://github.com/tari-project/tari/issues/7233)) ([5de7d7d](https://github.com/tari-project/tari/commit/5de7d7dcfc4c28677a673938097f14989db55b48))
* peer dialling ([#7218](https://github.com/tari-project/tari/issues/7218)) ([5a2b934](https://github.com/tari-project/tari/commit/5a2b934cd5c886dd495edc296adff4c4bd6476d2))


## [4.5.0](https://github.com/tari-project/tari/compare/v4.4.1...v4.5.0) (2025-06-18)


### ⚠ BREAKING CHANGES

* ensure payref persists during recovery (#7225)

### Features

* add payref to grpc outputs ([#7216](https://github.com/tari-project/tari/issues/7216)) ([0e322e1](https://github.com/tari-project/tari/commit/0e322e1f160811a676f64e784ede7983abcddcca))
* ensure payref persists during recovery ([#7225](https://github.com/tari-project/tari/issues/7225)) ([2737a14](https://github.com/tari-project/tari/commit/2737a1404753cb416400a76e122f4839a7625dda))
* integrated address support for Ledger ([#7198](https://github.com/tari-project/tari/issues/7198)) ([7ab0cd5](https://github.com/tari-project/tari/commit/7ab0cd5f2e440a4d42b5385d544f85253c805339))


### Bug Fixes

* fix scanner service when connectivity offline ([#7223](https://github.com/tari-project/tari/issues/7223)) ([e0ab8d1](https://github.com/tari-project/tari/commit/e0ab8d15df31520e1723d0000f555470d745a333))


### [4.1.1](https://github.com/tari-project/tari/compare/v4.4.0...v4.1.1) (2025-06-12)


### ⚠ BREAKING CHANGES

* update grpc supply query (#7137)

### Features

* improve wallet balance checks from external clients ([#7207](https://github.com/tari-project/tari/issues/7207)) ([58c3e41](https://github.com/tari-project/tari/commit/58c3e41f7b6cb71406a65a063a1f79f8ca50f94b))
* update grpc supply query ([#7137](https://github.com/tari-project/tari/issues/7137)) ([4ce3977](https://github.com/tari-project/tari/commit/4ce39778950560b70af4ff67db8695a8f76a5d19))


### Bug Fixes

* add filtering flag back ([#7208](https://github.com/tari-project/tari/issues/7208)) ([5c1923f](https://github.com/tari-project/tari/commit/5c1923fff0eee745d18aa87833597791cbf8de1f))
* migration can now correctly resume after stopping ([#7210](https://github.com/tari-project/tari/issues/7210)) ([d268f2b](https://github.com/tari-project/tari/commit/d268f2b7c98e510d400a9195f8ef6b51bc0945be))
* only revalidated rejected transactions on startup ([#7209](https://github.com/tari-project/tari/issues/7209)) ([65af015](https://github.com/tari-project/tari/commit/65af015d4cccea527e73452c2c973223ac2aad1e))

## [4.4.0](https://github.com/tari-project/tari/compare/v4.3.1...v4.4.0) (2025-06-11)


### Features

* full PayRef implementation ([#7154](https://github.com/tari-project/tari/issues/7154)) ([ea038a4](https://github.com/tari-project/tari/commit/ea038a426ef85096ef9eeccc1a2ef7caf4e2277a))
* improve peer partial match resiliency ([#7166](https://github.com/tari-project/tari/issues/7166)) ([375f28d](https://github.com/tari-project/tari/commit/375f28d3842d9e4889523c83c303971e707529e7))
* update base node proto to search bytes ([#7201](https://github.com/tari-project/tari/issues/7201)) ([af1203a](https://github.com/tari-project/tari/commit/af1203a1419f52e089d8bf4ac243ba7487ca7047))


### Bug Fixes

* **network-discovery:** add back idle event handling ([#7194](https://github.com/tari-project/tari/issues/7194)) ([1412179](https://github.com/tari-project/tari/commit/1412179c477415d2041eadf9a3955134654bfcfd))
* payment_id deserialize ([#7187](https://github.com/tari-project/tari/issues/7187)) ([a049549](https://github.com/tari-project/tari/commit/a049549ac4234bf419f836e90339f6c0546b35be))
* reduce threshold for flood ban ([#7171](https://github.com/tari-project/tari/issues/7171)) ([0d958de](https://github.com/tari-project/tari/commit/0d958dea1eb8cbc6f3832c37e6f10caf54429fef))
* remove code for deleting stale peers ([#7184](https://github.com/tari-project/tari/issues/7184)) ([3b28a61](https://github.com/tari-project/tari/commit/3b28a61bd14f3c623344e87cca2e224f2c56783d))
* transaction manager service unmined lookup ([#7192](https://github.com/tari-project/tari/issues/7192)) ([73af2d9](https://github.com/tari-project/tari/commit/73af2d91b9ebac413ef8b1f2a91ae2ddc21dd66b))
* wallet ffi database name mismatch for mobile wallet ([#7191](https://github.com/tari-project/tari/issues/7191)) ([ed31974](https://github.com/tari-project/tari/commit/ed31974e6c911ae9e08f82359c3a2310adce2dd2))

### [4.3.1](https://github.com/tari-project/tari/compare/v4.3.0...v4.3.1) (2025-06-03)


### Bug Fixes

* fixed the wallet ffi ([#7174](https://github.com/tari-project/tari/issues/7174)) ([7bd4ff7](https://github.com/tari-project/tari/commit/7bd4ff7bfebe14fca0e239f052d39c8ff6a874b0))
* unban peers when their ban expires ([#7177](https://github.com/tari-project/tari/issues/7177)) ([4965ff0](https://github.com/tari-project/tari/commit/4965ff0558f8f7d8b87530209a97dba03b950684))

## [4.3.0](https://github.com/tari-project/tari/compare/v4.2.0...v4.3.0-) (2025-06-03)


### Features

* disable default dht discovery forwarding ([#7128](https://github.com/tari-project/tari/issues/7128)) ([b6894ff](https://github.com/tari-project/tari/commit/b6894ff3900a75f7fb7f074a54f9fad2de171ba4))
* get_all_completed_transactions bitflag status filtering ([#7161](https://github.com/tari-project/tari/issues/7161)) ([7248e18](https://github.com/tari-project/tari/commit/7248e18a3fe9b24c2acfb62afd6b98995d3a02b8))


### Bug Fixes

* don't ban peers for invalid peer data ([#7170](https://github.com/tari-project/tari/issues/7170)) ([7049ab0](https://github.com/tari-project/tari/commit/7049ab0389857258052537de720ab827247bb836))
* the statemachine ([#7169](https://github.com/tari-project/tari/issues/7169)) ([ca6a03e](https://github.com/tari-project/tari/commit/ca6a03e6fca35e2575a6df4a6780eaacce0bc374))

## [4.2.0](https://github.com/tari-project/tari/compare/v4.1.0...v4.2.0) (2025-06-03)


### ⚠ BREAKING CHANGES

* update target time (#7141)

### Bug Fixes

* add migration code ([#7153](https://github.com/tari-project/tari/issues/7153)) ([41add9f](https://github.com/tari-project/tari/commit/41add9fe30e1c0d80e93197944a86446bcb966b7))
* update target time ([#7141](https://github.com/tari-project/tari/issues/7141)) ([f29829f](https://github.com/tari-project/tari/commit/f29829fbace9cfcd7371bbfc20c6419a7a46a28d))

## [4.1.0](https://github.com/tari-project/tari/compare/v4.0.0...v4.1.0) (2025-05-30)


### ⚠ BREAKING CHANGES

* remove the ability to send completely raw bytes via grpc (#7117)

### Features

* add base node HTTP wallet service ([#7061](https://github.com/tari-project/tari/issues/7061)) ([1382008](https://github.com/tari-project/tari/commit/1382008771037e11e3c9c8bdeb71f5aa198e9e21))
* add sqlite peer_db ([#6963](https://github.com/tari-project/tari/issues/6963)) ([0f1b0dc](https://github.com/tari-project/tari/commit/0f1b0dc386462529512676d177c6316ece8bd20e))
* get all completed txs with pagination ([#7113](https://github.com/tari-project/tari/issues/7113)) ([d292cec](https://github.com/tari-project/tari/commit/d292cecd4c95870947831129f9b476f73bf8ea59))
* new bootstrap process ([#7121](https://github.com/tari-project/tari/issues/7121)) ([e5a0854](https://github.com/tari-project/tari/commit/e5a08540b30084d566a1cfb99336797f50a65b3e))
* remove the ability to send completely raw bytes via grpc ([#7117](https://github.com/tari-project/tari/issues/7117)) ([1e7ac28](https://github.com/tari-project/tari/commit/1e7ac281ad7a20f45c6852f131ea44db246f4f72))


### Bug Fixes

* add hardcoded esme seeds for dns fallback ([#7120](https://github.com/tari-project/tari/issues/7120)) ([0fd2442](https://github.com/tari-project/tari/commit/0fd2442d59d79e5ef4321508e74822edb8674be5))
* exclude coinbases from fee calc ([#7112](https://github.com/tari-project/tari/issues/7112)) ([d35a8c8](https://github.com/tari-project/tari/commit/d35a8c88c1dce2a05b8cb0d51d44f7309541f5f3))
* ffi tari address from emoji ([#7114](https://github.com/tari-project/tari/issues/7114)) ([8c97103](https://github.com/tari-project/tari/commit/8c971034327058cd37c5b0bc60185f3e890b5f05))
* mismatched tms db state ([#7131](https://github.com/tari-project/tari/issues/7131)) ([9e9b8b6](https://github.com/tari-project/tari/commit/9e9b8b620870eecb1063cebfa7e5057ed7092d2b))
* peer retention and connections ([#7123](https://github.com/tari-project/tari/issues/7123)) ([7867d12](https://github.com/tari-project/tari/commit/7867d12dcb4044f9069a5ef5051ad7c0b5c96d21))

## [4.0.0](https://github.com/tari-project/tari/compare/v3.0.2...v4.0.0) (2025-05-26)

### Features

* change consensus to be 33%,33%,33% pow ([9e121b0](https://github.com/tari-project/tari/commit/9e121b021d0c3149db45ab72428978a279d23240))

### [3.0.2](https://github.com/tari-project/tari/compare/v3.0.1...v3.0.2) (2025-05-23)


### Bug Fixes

* return min results ([#7098](https://github.com/tari-project/tari/issues/7098)) ([d5ec945](https://github.com/tari-project/tari/commit/d5ec9459f884ecada424589b1552dfd5422f8aa5))

### [3.0.1](https://github.com/tari-project/tari/compare/v3.0.0...v3.0.1) (2025-05-23)


### ⚠ BREAKING CHANGES

* sync (#7088)

### Bug Fixes
[
* sync ([#7088](https://github.com/tari-project/tari/issues/7088)) ([b268384](https://github.com/tari-project/tari/commit/b2683849b4d6f631b5b7efb3b66cd75b7526c119))]()


## [3.0.0](https://github.com/tari-project/tari/compare/v2.1.1...v3.0.0) (2025-05-20)


### ⚠ BREAKING CHANGES

* allow nextnet to mine randomxT (#7070)
* make tari randomx pow compatible with xmrig (#7069)
* add second tari only randomx mining (#7057)
* vm calc height (#7082)

### Features

* add GetBlockHeightTransactions grpc method ([#7081](https://github.com/tari-project/tari/issues/7081)) ([d8fa8f3](https://github.com/tari-project/tari/commit/d8fa8f3d9ae11a8a2c3189a5022db816a8d68b1e))
* add second tari only randomx mining ([#7057](https://github.com/tari-project/tari/issues/7057)) ([f593638](https://github.com/tari-project/tari/commit/f5936380e9ba4e7e76b83e365c65eb02fbfcb730))
* add spendable supply grpc query ([#7055](https://github.com/tari-project/tari/issues/7055)) ([8901bcb](https://github.com/tari-project/tari/commit/8901bcbbbbfc50c392ba3c11462c9e2f350f37af))
* allow nextnet to mine randomxT ([#7070](https://github.com/tari-project/tari/issues/7070)) ([3152af2](https://github.com/tari-project/tari/commit/3152af2cdba9c52fe2c746a736c1d0ea5c67c02b))
* improve listening error propagation ([#7050](https://github.com/tari-project/tari/issues/7050)) ([894d70a](https://github.com/tari-project/tari/commit/894d70a71a6c37067d73cc2a5c944a0d1ab35a15))
* make tari randomx pow compatible with xmrig ([#7069](https://github.com/tari-project/tari/issues/7069)) ([e82e5ff](https://github.com/tari-project/tari/commit/e82e5ffa6948fa6b3efe0d56900f5ae61b503a0c))
* print out errors better ([#7053](https://github.com/tari-project/tari/issues/7053)) ([5127a3d](https://github.com/tari-project/tari/commit/5127a3db295ccf67a81261af0b8f4fb8b1c5b8f9))
* expose user payment id ([#7077](https://github.com/tari-project/tari/issues/7077)) ([e7bb008](https://github.com/tari-project/tari/commit/e7bb008e7f0e35778c8fc5712cf99bfc32ddf33f))
* import transactions via grpc ([#7078](https://github.com/tari-project/tari/issues/7078)) ([12db85d](https://github.com/tari-project/tari/commit/12db85da0541a1d8bc0301001aac3fc515e14247))
* vm calc height ([#7082](https://github.com/tari-project/tari/issues/7082)) ([c7bec97](https://github.com/tari-project/tari/commit/c7bec97f3d5e217f03db6969898c5bfa9110e7cd))


### Bug Fixes

* duplicate tx when importing completed tx ([#7064](https://github.com/tari-project/tari/issues/7064)) ([0c9d7f6](https://github.com/tari-project/tari/commit/0c9d7f6797c499c6ed2304b2b342f704b7d1ac86))
* only wait for 5 seconds in waiting state ([51ada84](https://github.com/tari-project/tari/commit/51ada84068284858ceca5c3f062920e2266958d2))
* transaction error display ([#7065](https://github.com/tari-project/tari/issues/7065)) ([9279f2a](https://github.com/tari-project/tari/commit/9279f2a2c04f95a8f6f771785dbc724052f36cb3))
* wallet sender details from sent transaction ([#7066](https://github.com/tari-project/tari/issues/7066)) ([8f38071](https://github.com/tari-project/tari/commit/8f38071d62b9120aee429177f121eb159da3fa3d))
* base node panic ([#7074](https://github.com/tari-project/tari/issues/7074)) ([c64b79a](https://github.com/tari-project/tari/commit/c64b79aec0b694f22573607f6304e559fdf39b34))

### [2.1.1(https://github.com/tari-project/tari/compare/v2.1.0...v2.1.1) (2025-05-09)

### Bug Fixes

* Revert connection pool cycling

## [2.1.0](https://github.com/tari-project/tari/compare/v2.0.1...v2.1.0) (2025-05-09)


### Features

* add block hash to grpc method ([#7025](https://github.com/tari-project/tari/issues/7025)) ([161bdf7](https://github.com/tari-project/tari/commit/161bdf7247835821a67439c4da34316264317ef8))
* add block height to query ([#7033](https://github.com/tari-project/tari/issues/7033)) ([50c2839](https://github.com/tari-project/tari/commit/50c2839029319c0cd2ff6388df83c617f2550ac5))
* add connection pool cycling ([#7011](https://github.com/tari-project/tari/issues/7011)) ([0f758cf](https://github.com/tari-project/tari/commit/0f758cf54a5e2974771b82c8df4e261de61123ee))
* add view key to ffi ([#7041](https://github.com/tari-project/tari/issues/7041)) ([d2cdb90](https://github.com/tari-project/tari/commit/d2cdb9019d56920325ca5ed3b884c451c1d13688))
* overrride coinbase payment_id if included in wallet payment address ([#7038](https://github.com/tari-project/tari/issues/7038)) ([3c6683a](https://github.com/tari-project/tari/commit/3c6683a3e76e61e8e69d6a801c952442d15f6e70))


### Bug Fixes

* config file comment ([#7034](https://github.com/tari-project/tari/issues/7034)) ([0c83469](https://github.com/tari-project/tari/commit/0c83469fd3cd6a30fee2b134ad26a7f56233850d))
* implement jmt ([#7036](https://github.com/tari-project/tari/issues/7036)) ([073eb44](https://github.com/tari-project/tari/commit/073eb4498e7cbd45434e198ddcccd5348d5d2193))
* vet ([b5da6e8](https://github.com/tari-project/tari/commit/b5da6e87d9d32532b76f2c25221c540db4f51ef3))


### [2.0.1](///compare/v2.0.0...v2.0.1) (2025-05-06)

* first github repo release

## [2.0.0] (2025-05-06)

* first release