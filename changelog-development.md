# Changelog

All notable changes to this project will be documented in this file. See [standard-version](https://github.com/conventional-changelog/standard-version) for commit guidelines.

## [6.3.0-pre.8](https://github.com/tari-project/tari/compare/v6.3.0-pre.7...v6.3.0-pre.8) (2026-12-08)


### Bug Fixes

* **core:** align pruned peer sync eligibility between Listening and DecideNextSync ([#8374](https://github.com/tari-project/tari/issues/8374)) ([22cab28](https://github.com/tari-project/tari/commit/22cab28e2586ce2c9119bd81995e0af38ca0120a))
* **core:** bound P2P wallet RPC reads to committed chain snapshots ([#8366](https://github.com/tari-project/tari/issues/8366)) ([4d41c65](https://github.com/tari-project/tari/commit/4d41c657bfe261d23080b4d4ceb6197b849611a8))
* **liveness:** drop relayed or encrypted ping-pong messages and harden chain metadata sync ([#8355](https://github.com/tari-project/tari/issues/8355)) ([a8bce82](https://github.com/tari-project/tari/commit/a8bce82cd305c5880d1df86606052d6513df3f95))
* **mempool:** exclude submitting peer from RPC propagation and reject kernel-less txs early ([#8376](https://github.com/tari-project/tari/issues/8376)) ([9519fdb](https://github.com/tari-project/tari/commit/9519fdbe1d0c0229b961bcce00f0f68164efbbc0)), closes [/github.com/tari-project/tari/pull/8376#discussion_r4694140297](https://github.com/tari-project//github.com/tari-project/tari/pull/8376/issues/discussion_r4694140297)
* **merge-mining-proxy:** bound HTTP ingress, sanitize framing, and cap template cache ([#8372](https://github.com/tari-project/tari/issues/8372)) ([59c2252](https://github.com/tari-project/tari/commit/59c225298c530807a6f8f475e9d3d2b089d6b882))
* **wallet:** verify the signed offline transaction before using it ([#8349](https://github.com/tari-project/tari/issues/8349)) ([ec378b3](https://github.com/tari-project/tari/commit/ec378b3d08369cce78ff1e853c1895a8f3885cef))

## [6.3.0-pre.7](https://github.com/tari-project/tari/compare/v6.3.0-pre.6...v6.3.0-pre.7) (2026-11-30)


### Features

* **wallet:** support SOCKS proxy ([#8437](https://github.com/tari-project/tari/issues/8437)) ([57766e7](https://github.com/tari-project/tari/commit/57766e700cd1784d73e2e7dd25fcfeb6a850f150))


### Bug Fixes

* **console-wallet:** avoid mpsc::channel(0) panic when make_it_rain computes zero transactions ([#8408](https://github.com/tari-project/tari/issues/8408)) ([17fefea](https://github.com/tari-project/tari/commit/17fefeab8ee2fdc196cf764377bb8d1ca9c54e6e))
* **grpc:** enforce exact range proof size and consensus body weight bounds at gRPC boundary ([#8413](https://github.com/tari-project/tari/issues/8413)) ([db55651](https://github.com/tari-project/tari/commit/db55651559d491bf3f1d9d59245b06090510a4a2))
* **transaction_components:** require exactly m multisig signatures and strict script parsing ([#8331](https://github.com/tari-project/tari/issues/8331)) ([e1eb873](https://github.com/tari-project/tari/commit/e1eb873c6f50db1b82bc328606d07d8277c21622))
* **wallet:** a one-off migration on first start marks previously stored outputs the wallet cannot spend on its own as invalid and cancels their transaction records
* **wallet:** harden which scanned and imported outputs the wallet credits, and keep outputs it cannot spend on its own out of the balance and coin selection
* **wallet:** keep unmined rejected transactions out of broadcast queue ([#8379](https://github.com/tari-project/tari/issues/8379)) ([5acb79f](https://github.com/tari-project/tari/commit/5acb79ffdd04952c320c5b92760c4ba9a595893d))


### Notes

* A one-off migration on first start may mark some previously imported or very old outputs as invalid.
* Multisig deposits are no longer counted in the wallet balance or shown as received funds.
* Do not downgrade a wallet after upgrading: outputs imported from this version on are stored with a new output source, and transactions cancelled by the migration carry a new cancellation reason (11), neither of which older versions can read.

## [6.3.0-pre.6](https://github.com/tari-project/tari/compare/v6.3.0-pre.5...v6.3.0-pre.6) (2026-11-26)


### Features

* **node-grpc-client:** config constructor with safe defaults ([#8433](https://github.com/tari-project/tari/issues/8433)) ([4b1bd8d](https://github.com/tari-project/tari/commit/4b1bd8daf22cc3573f3f87a3dffb4563174d5213))
* **node:** log effective paths at startup and warn on unset HOME fallback ([#8039](https://github.com/tari-project/tari/issues/8039)) ([#8272](https://github.com/tari-project/tari/issues/8272)) ([43bfc3f](https://github.com/tari-project/tari/commit/43bfc3fc477c1f963ab34020ce83c103411b993c))
* **offline-signing:** dedicated payload signing key, strict mode and payload expiry ([#8399](https://github.com/tari-project/tari/issues/8399)) ([efdcd85](https://github.com/tari-project/tari/commit/efdcd8586f817bbc24338d1b4acf82d5dadec26d)), closes [#1](https://github.com/tari-project/tari/issues/1)
* **wallet:** add per-method allow-list for console wallet gRPC ([#8016](https://github.com/tari-project/tari/issues/8016)) ([#8418](https://github.com/tari-project/tari/issues/8418)) ([d48066d](https://github.com/tari-project/tari/commit/d48066d7aa698985868e778181db106ed69b0c4f))


### Bug Fixes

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

## [6.3.0-pre.5](https://github.com/tari-project/tari/compare/v6.3.0-pre.4...v6.3.0-pre.5) (2026-11-19)


### Bug Fixes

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

## [6.3.0-pre.4](https://github.com/tari-project/tari/compare/v6.3.0-pre.3...v6.3.0-pre.4) (2026-11-10)


### Bug Fixes

* **header-sync:** refresh cached chain metadata after a rewind ([#8329](https://github.com/tari-project/tari/issues/8329)) ([86cd133](https://github.com/tari-project/tari/commit/86cd133d1d695d2b167c7c48295116317b950c12))
* **mmr:** validate leaf position and bounds in MerkleProof::verify and fix leaf index lookups ([#8294](https://github.com/tari-project/tari/issues/8294)) ([254f716](https://github.com/tari-project/tari/commit/254f716e08a42b42b92424ce2d2b36c80858fa17))

## [6.3.0-pre.3](https://github.com/tari-project/tari/compare/v6.3.0-pre.2...v6.3.0-pre.3) (2026-11-09)


### Bug Fixes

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

## [6.3.0-pre.2](https://github.com/tari-project/tari/compare/v6.3.0-pre.1...v6.3.0-pre.2) (2026-10-28)


### Bug Fixes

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

## [6.3.0-pre.0](https://github.com/tari-project/tari/compare/v6.2.0-pre.2...v6.3.0-pre.0) (2026-10-22)


### Bug Fixes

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

## [6.2.0-pre.2](https://github.com/tari-project/tari/compare/v6.2.0-pre.1...v6.2.0-pre.2) (2026-10-19)


### Features

* **mempool:** add bans for gossip transactions ([#8127](https://github.com/tari-project/tari/issues/8127)) ([71de518](https://github.com/tari-project/tari/commit/71de51850621f1d42871fe17e21305c2ea4ea45b))
* **offline-signing:** render payload summaries before signing and show recipient output features ([#8130](https://github.com/tari-project/tari/issues/8130)) ([9e34e1a](https://github.com/tari-project/tari/commit/9e34e1a9232e27a724c0b0b7977d17fe9dd224ba))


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

## [6.2.0-pre.1](https://github.com/tari-project/tari/compare/v6.2.0-pre.0...v6.2.0-pre.1) (2026-10-13)


### ⚠ BREAKING CHANGES

* **common_sqlite:** owner-only database files, WAL set in create_pool, per-database profiles (#8107)

### Features

* **base_node:** use mimalloc as the global allocator ([#8111](https://github.com/tari-project/tari/issues/8111)) ([e2adb3c](https://github.com/tari-project/tari/commit/e2adb3c959a139832ea98ffa571db249269d1dc9))


### Bug Fixes

* **common_sqlite:** owner-only database files, WAL set in create_pool, per-database profiles ([#8107](https://github.com/tari-project/tari/issues/8107)) ([b3fe279](https://github.com/tari-project/tari/commit/b3fe279e2ce594a2832aedf465ffbe5435531ffc)), closes [/github.com/tari-project/tari/pull/8107#discussion_r4256061979](https://github.com/tari-project//github.com/tari-project/tari/pull/8107/issues/discussion_r4256061979) [/github.com/tari-project/tari/pull/8107#discussion_r4256061988](https://github.com/tari-project//github.com/tari-project/tari/pull/8107/issues/discussion_r4256061988)
* **comms/dht:** bound per-peer flood-ban metrics and drop stale entries ([#8110](https://github.com/tari-project/tari/issues/8110)) ([859cde7](https://github.com/tari-project/tari/commit/859cde7d332cf7b31088b2376ea15320e42efb0a))
* **comms:** bound memory held for stalled yamux peers, RPC/sync streams and gRPC GetBlocks ([#8108](https://github.com/tari-project/tari/issues/8108)) ([48babe2](https://github.com/tari-project/tari/commit/48babe28a68856402028cda419f3b4b99a67a5ed))
* **key_manager:** low-impact hardening from the key manager security analysis ([#8106](https://github.com/tari-project/tari/issues/8106)) ([42977a2](https://github.com/tari-project/tari/commit/42977a22f7a8f38e811672451c16875fc21de167)), closes [#8077](https://github.com/tari-project/tari/issues/8077) [#8104](https://github.com/tari-project/tari/issues/8104)
* **ledger:** sign device sender-offset keys only through the reviewed metadata instruction ([#8104](https://github.com/tari-project/tari/issues/8104)) ([897835c](https://github.com/tari-project/tari/commit/897835c76d19e3e6c24daa89a7328b119d9eae19)), closes [#8098](https://github.com/tari-project/tari/issues/8098)
* **node:** enable HTTP/2 and TCP keepalives on the base node gRPC server ([#8109](https://github.com/tari-project/tari/issues/8109)) ([3506c52](https://github.com/tari-project/tari/commit/3506c52460d73a8094ca031550b2156528ed10ff)), closes [#8108](https://github.com/tari-project/tari/issues/8108)

## [6.2.0-pre.0](https://github.com/tari-project/tari/compare/v6.1.0-pre.1...v6.2.0-pre.0) (2026-10-09)


### ⚠ BREAKING CHANGES

* **jellyfish:** native minicbor encoding, inline NibblePath and bitmap InternalNode children (#8101)
* **wallet:** remove private-key UTXO export, which leaked the spend key (#8102)
* **jellyfish:** make the JMT hash scheme an explicit parameter (#8096)
* **jellyfish:** remove public-API panics, bound traversal, check store integrity (#8094)

### Features

* **jellyfish:** make the JMT hash scheme an explicit parameter ([#8096](https://github.com/tari-project/tari/issues/8096)) ([29c9caa](https://github.com/tari-project/tari/commit/29c9caac9813a7c88cc267ba7d53268a6e8e0b03))
* **jellyfish:** native minicbor encoding, inline NibblePath and bitmap InternalNode children ([#8101](https://github.com/tari-project/tari/issues/8101)) ([0f21a29](https://github.com/tari-project/tari/commit/0f21a29cb867cf665776862bba115966a4029136))


### Bug Fixes

* bound protobuf decode on every peer-reachable path ([#8095](https://github.com/tari-project/tari/issues/8095)) ([89f9ebd](https://github.com/tari-project/tari/commit/89f9ebd61648e5a44059ad65ee9a1d195f61266f))
* **jellyfish:** reject non-monotonic versions in batch_put_value_set ([#8092](https://github.com/tari-project/tari/issues/8092)) ([109da2b](https://github.com/tari-project/tari/commit/109da2bf1fcd85fcf8405fb6d0567aff5c8da314))
* **jellyfish:** remove public-API panics, bound traversal, check store integrity ([#8094](https://github.com/tari-project/tari/issues/8094)) ([faa66c8](https://github.com/tari-project/tari/commit/faa66c89e4c24033302ede227df8fe96aa36531c))
* **key_manager:** refuse degenerate nonces ([#8103](https://github.com/tari-project/tari/issues/8103)) ([6495266](https://github.com/tari-project/tari/commit/649526689842ef2017a255f39d4dd4c386969e10)), closes [#8099](https://github.com/tari-project/tari/issues/8099)
* **ledger:** keep alpha out of reach of the legacy host-indexed nonce instruction ([#8098](https://github.com/tari-project/tari/issues/8098)) ([74d1bcb](https://github.com/tari-project/tari/commit/74d1bcb737a548d827ac908caf4d2fbd64216f60))
* refuse root-bearing key ids as commitment masks and in offline signing payloads ([#8099](https://github.com/tari-project/tari/issues/8099)) ([7cc4d55](https://github.com/tari-project/tari/commit/7cc4d551a218fc226fea79bd231cc6ddc0c9235f))
* refuse to sign offline transactions that leave no change output ([#8093](https://github.com/tari-project/tari/issues/8093)) ([b2e27cb](https://github.com/tari-project/tari/commit/b2e27cba0bb1518e50b8de1c7a7d52f1796ef432))
* **wallet:** remove private-key UTXO export, which leaked the spend key ([#8102](https://github.com/tari-project/tari/issues/8102)) ([d74e2b4](https://github.com/tari-project/tari/commit/d74e2b42c787db46c9f313162e8b3390c6d04636)), closes [/github.com/tari-project/tari/pull/8102#discussion_r4229267983](https://github.com/tari-project//github.com/tari-project/tari/pull/8102/issues/discussion_r4229267983) [/github.com/tari-project/tari/pull/8102#discussion_r4229267993](https://github.com/tari-project//github.com/tari-project/tari/pull/8102/issues/discussion_r4229267993)

## [6.1.0-pre.1](https://github.com/tari-project/tari/compare/v6.1.0-pre.0...v6.1.0-pre.1) (2026-10-07)


### ⚠ BREAKING CHANGES

* **sidechain:** transaction commands carry their atom bytes (#8072)
* consensus limit on block body bytes (#8079)

### Features

* rebootstrap peers when the DHT connection pool is starved ([#8082](https://github.com/tari-project/tari/issues/8082)) ([3f1eaef](https://github.com/tari-project/tari/commit/3f1eaeffd00272e47d513ad6f875f18a9997e480))
* **sidechain:** transaction commands carry their atom bytes ([#8072](https://github.com/tari-project/tari/issues/8072)) ([7fae2c7](https://github.com/tari-project/tari/commit/7fae2c7eb5195e6aa61410afaf187a35fcde926f))


### Bug Fixes

* blame the block that failed in a reorg and keep the strongest valid chain ([#8091](https://github.com/tari-project/tari/issues/8091)) ([542ce32](https://github.com/tari-project/tari/commit/542ce32b7510f50d44800e5d155d8119a53aeb63))
* consensus limit on block body bytes ([#8079](https://github.com/tari-project/tari/issues/8079)) ([0f6b4ca](https://github.com/tari-project/tari/commit/0f6b4caba728440e12641494d8bd20f9efc61658))
* **grpc:** bound the cost of GetTokensInCirculation ([#8081](https://github.com/tari-project/tari/issues/8081)) ([3640622](https://github.com/tari-project/tari/commit/364062213b7a9e67ba17a712657a3b1dcbfab902))
* keep yamux connections moving when substreams back up ([#8089](https://github.com/tari-project/tari/issues/8089)) ([c66f7f8](https://github.com/tari-project/tari/commit/c66f7f84502fffa997ca39108da22c9ae04d51d7))
* **minotari-utils:** fix three dbstats bugs affecting Windows and legacy chains ([#7866](https://github.com/tari-project/tari/issues/7866)) ([95d1fc2](https://github.com/tari-project/tari/commit/95d1fc224566f8717bbcc682cd2440514261e33e))
* name the block, algorithm and peer when proof of work is rejected ([#8085](https://github.com/tari-project/tari/issues/8085)) ([55f0deb](https://github.com/tari-project/tari/commit/55f0deb7df1e91c7fd289fb5a386b565a05be30a))
* narrow RandomX factory lock scope ([#8080](https://github.com/tari-project/tari/issues/8080)) ([4f2744a](https://github.com/tari-project/tari/commit/4f2744ae541eeb30ecf9cd4e0f1cfad2c1990888))

## [6.1.0-pre.0](https://github.com/tari-project/tari/compare/v6.0.1-pre.2...v6.1.0-pre.0) (2026-10-05)


### ⚠ BREAKING CHANGES

* **sidechain:** commit to a transaction merkle root from protocol version 1 (#8076)
* tari_common hardening (#8075)
* update tari_crypto to 0.24 and return errors instead of Ok(false) from verification functions (#8074)
* tari_hashing audit remediation (#8071)

### Features

* display the TIP-004 backoff adjusted target difficulty ([#8070](https://github.com/tari-project/tari/issues/8070)) ([e943cd2](https://github.com/tari-project/tari/commit/e943cd2f3f570212263c16481986c6f789e9dcf3))
* **sidechain:** commit to a transaction merkle root from protocol version 1 ([#8076](https://github.com/tari-project/tari/issues/8076)) ([827b85d](https://github.com/tari-project/tari/commit/827b85d0887e746d66a6a22f585b950c1e1be240))


### Bug Fixes

* enforce decoder parity across serde, borsh and both protobuf families ([#8077](https://github.com/tari-project/tari/issues/8077)) ([bfda797](https://github.com/tari-project/tari/commit/bfda797d53f38b05a1bbdfd0f33cb67b4b4cb68f)), closes [#8058](https://github.com/tari-project/tari/issues/8058) [#6686](https://github.com/tari-project/tari/issues/6686) [/github.com/tari-project/tari/pull/8077#discussion_r4182090837](https://github.com/tari-project//github.com/tari-project/tari/pull/8077/issues/discussion_r4182090837)
* tari script hardening ([#8065](https://github.com/tari-project/tari/issues/8065)) ([bc8ab3c](https://github.com/tari-project/tari/commit/bc8ab3cc53634615c0b7124c661cedcf97bbdd57))
* tari_common hardening ([#8075](https://github.com/tari-project/tari/issues/8075)) ([22dbca2](https://github.com/tari-project/tari/commit/22dbca27fcab4c55683644012ae190e132f5883b)), closes [/github.com/tari-project/tari/pull/8075#discussion_r4166886971](https://github.com/tari-project//github.com/tari-project/tari/pull/8075/issues/discussion_r4166886971) [/github.com/tari-project/tari/pull/8075#discussion_r4166886981](https://github.com/tari-project//github.com/tari-project/tari/pull/8075/issues/discussion_r4166886981)
* tari_hashing audit remediation ([#8071](https://github.com/tari-project/tari/issues/8071)) ([ddc22a2](https://github.com/tari-project/tari/commit/ddc22a26ead57bfdce56213023af58451c9ed5bf))
* update tari_crypto to 0.24 and return errors instead of Ok(false) from verification functions ([#8074](https://github.com/tari-project/tari/issues/8074)) ([2907aa9](https://github.com/tari-project/tari/commit/2907aa95eecf4477ae033157503ab9113c5f457b))
* **wallet:** consistent address and memo sizing ([#8068](https://github.com/tari-project/tari/issues/8068)) ([44a6373](https://github.com/tari-project/tari/commit/44a6373ff371ddf111f803bc32690deb9dfc9c40)), closes [/github.com/tari-project/tari/pull/8068#discussion_r4153796636](https://github.com/tari-project//github.com/tari-project/tari/pull/8068/issues/discussion_r4153796636)

### [6.0.1-pre.2](https://github.com/tari-project/tari/compare/v6.0.1-pre.1...v6.0.1-pre.2) (2026-09-30)


### ⚠ BREAKING CHANGES

* side-chain data consensus rules (#8067)
* remove code template registration support from the base node and wallet (#8064)
* remove validator eviction from the base layer (#8062)
* **jellyfish:** domain-separate leaf and internal node hashes (#8060)
* **shutdown:** make drop, trigger and flag state agree; add reason and a bounded drain (#8061)

### Features

* harden mempool ([#8055](https://github.com/tari-project/tari/issues/8055)) ([2a6170a](https://github.com/tari-project/tari/commit/2a6170aeb5a244e2285885d538c2a338d5db487a))
* side-chain data consensus rules ([#8067](https://github.com/tari-project/tari/issues/8067)) ([19164b1](https://github.com/tari-project/tari/commit/19164b10196781dbad4a41856c805a6383889a3f))


### Bug Fixes

* enforce decoder parity for bounded transaction types and validate every submission path ([#8058](https://github.com/tari-project/tari/issues/8058)) ([2a220ef](https://github.com/tari-project/tari/commit/2a220ef417bb93e25fcd06354fce0ba27cd24de5)), closes [#8055](https://github.com/tari-project/tari/issues/8055) [#8055](https://github.com/tari-project/tari/issues/8055)
* **jellyfish:** domain-separate leaf and internal node hashes ([#8060](https://github.com/tari-project/tari/issues/8060)) ([bcf9ea9](https://github.com/tari-project/tari/commit/bcf9ea96e88d5e594da977a8c17a7c892d0a60f9))
* **jellyfish:** harden deserialization and remove reachable panics ([#8059](https://github.com/tari-project/tari/issues/8059)) ([83586fd](https://github.com/tari-project/tari/commit/83586fd8a9523e9e4eaff4069130f84286bcb472))
* **mempool:** match sync inventory in linear time ([#8057](https://github.com/tari-project/tari/issues/8057)) ([9c79982](https://github.com/tari-project/tari/commit/9c79982650840547d03ff32f60df2e86c01064ff)), closes [/github.com/tari-project/tari/pull/8057#discussion_r4131700817](https://github.com/tari-project//github.com/tari-project/tari/pull/8057/issues/discussion_r4131700817)
* **shutdown:** make drop, trigger and flag state agree; add reason and a bounded drain ([#8061](https://github.com/tari-project/tari/issues/8061)) ([beffd2e](https://github.com/tari-project/tari/commit/beffd2ec5e4e38d5ca08694589a2275a440fc8d0))
* **wallet:** wallet output state consistency ([#8066](https://github.com/tari-project/tari/issues/8066)) ([e485aaa](https://github.com/tari-project/tari/commit/e485aaa903c1f2b58d936a87683bccc6e4d2e7ef)), closes [/github.com/tari-project/tari/pull/8066#discussion_r4142979339](https://github.com/tari-project//github.com/tari-project/tari/pull/8066/issues/discussion_r4142979339) [/github.com/tari-project/tari/pull/8066#discussion_r4142979354](https://github.com/tari-project//github.com/tari-project/tari/pull/8066/issues/discussion_r4142979354) [/github.com/tari-project/tari/pull/8066#discussion_r4142979361](https://github.com/tari-project//github.com/tari-project/tari/pull/8066/issues/discussion_r4142979361)


* remove code template registration support from the base node and wallet ([#8064](https://github.com/tari-project/tari/issues/8064)) ([5cd2364](https://github.com/tari-project/tari/commit/5cd236411905f2a6c84642254f9fff7a4ae13f93))
* remove validator eviction from the base layer ([#8062](https://github.com/tari-project/tari/issues/8062)) ([ada0dd1](https://github.com/tari-project/tari/commit/ada0dd1905fb2e0eb5a7fb2d802ed1e29c5281ac))

### [6.0.1-pre.1](https://github.com/tari-project/tari/compare/v6.0.1-pre.0...v6.0.1-pre.1) (2026-09-28)


### ⚠ BREAKING CHANGES

* **core:** prove burn claims with a burn output proof instead of a kernel proof (#8054)
* **wallet:** encode burn claim merkle proof as JSON instead of bincode (#8051)

### Features

* **core:** prove burn claims with a burn output proof instead of a kernel proof ([#8054](https://github.com/tari-project/tari/issues/8054)) ([615b211](https://github.com/tari-project/tari/commit/615b21148b3259b9628bc31d05c0abae5ffc29cf))
* **wallet:** encode burn claim merkle proof as JSON instead of bincode ([#8051](https://github.com/tari-project/tari/issues/8051)) ([49e8b3f](https://github.com/tari-project/tari/commit/49e8b3fa2538dd262c9255d7e09b31e5f99a4d24))


### Bug Fixes

* **console-wallet:** --burn-proof-out sets the correct config key ([#8048](https://github.com/tari-project/tari/issues/8048)) ([9ac11ed](https://github.com/tari-project/tari/commit/9ac11ed8fd6171440eebb2e9c5218b54c381a903))
* refresh ledger comms_testing lockfile ([#8047](https://github.com/tari-project/tari/issues/8047)) ([8b02895](https://github.com/tari-project/tari/commit/8b02895998ef928ae03a54a11520f0f0854fd17f))
* **wallet:** use the wallet output's own commitment mask key id when signing a multisig withdrawal ([#8010](https://github.com/tari-project/tari/issues/8010)) ([584394d](https://github.com/tari-project/tari/commit/584394d2a880be961e8c53db8683741d786eefc1)), closes [#8009](https://github.com/tari-project/tari/issues/8009) [#8009](https://github.com/tari-project/tari/issues/8009) [#39](https://github.com/tari-project/tari/issues/39)

## [6.0.1-pre.0](https://github.com/tari-project/tari/compare/v6.0.0-pre.0...v6.0.1-pre.0) (2026-09-22)


### Bug Fixes

* private builds ([#8045](https://github.com/tari-project/tari/issues/8045)) ([88bc501](https://github.com/tari-project/tari/commit/88bc501c52680aafa4f1565bf999a70ec37e8529))
* stored target difficulty ([#8046](https://github.com/tari-project/tari/issues/8046)) ([d88fd75](https://github.com/tari-project/tari/commit/d88fd758e774b42a81abea0599a83acd2a3250ac))

## [6.0.0](https://github.com/tari-project/tari/compare/v5.7.0-pre.8...v6.0.0) (2026-09-22)

### Bug Fixes
* fixes C29 mining verification
* fixes critical bug in RxM mining by exploiting keccak sponge data
* Fixes Rxt header mutability
* Fixes merkle root decoding

## [5.7.0-pre.8](https://github.com/tari-project/tari/compare/v5.7.0-pre.7...v5.7.0-pre.8) (2026-09-15)

### Features

* esme increase max monero rx seed height

## [5.7.0-pre.6](https://github.com/tari-project/tari/compare/v5.7.0-pre.5...v5.7.0-pre.6) (2026-09-14)


### Features

* esme new backoff ([02e290a](https://github.com/tari-project/tari/commit/02e290ab6996d32a1b5d2824a030180ab6e887b8))


### Bug Fixes

* **base_node/grpc:** honour get_blocks cancellation a ([#7997](https://github.com/tari-project/tari/issues/7997)) ([59009d4](https://github.com/tari-project/tari/commit/59009d4868aa25fd2fa961968e86d8bd0dfa982b)), closes [/github.com/tari-project/tari/pull/7997#discussion_r3967875363](https://github.com/tari-project//github.com/tari-project/tari/pull/7997/issues/discussion_r3967875363)
* decouple liveness ping timeout from ping interval ([#7992](https://github.com/tari-project/tari/issues/7992)) ([6bfdb52](https://github.com/tari-project/tari/commit/6bfdb52e32f3c6871b1f8233f021602775c75005))
* ledger nonce handling ([#8002](https://github.com/tari-project/tari/issues/8002)) ([dcc5672](https://github.com/tari-project/tari/commit/dcc567274f3db286bc44571b12ccee483bd639f0))
* ledger wallet cannot sign a change output ([#8003](https://github.com/tari-project/tari/issues/8003)) ([e49cc8d](https://github.com/tari-project/tari/commit/e49cc8d073ae6bd6752671d6eeeacf8c9c05ff88)), closes [#8000](https://github.com/tari-project/tari/issues/8000)
* sender offset and script key should not leave key manager ([#8000](https://github.com/tari-project/tari/issues/8000)) ([27eb720](https://github.com/tari-project/tari/commit/27eb72080529efa5b5bed734031bd6a296eeb9e6))

## [5.7.0-pre.5](https://github.com/tari-project/tari/compare/v5.7.0-pre.4...v5.7.0-pre.5) (2026-09-07)


### Bug Fixes

* mcp apps ([#7985](https://github.com/tari-project/tari/issues/7985)) ([aba0f2e](https://github.com/tari-project/tari/commit/aba0f2eb2c50b4b7de3cd95ca59dfea069a67516))

## [5.7.0-pre.4](https://github.com/tari-project/tari/compare/v5.7.0-pre.3...v5.7.0-pre.4) (2026-09-01)


### ⚠ BREAKING CHANGES

* **sidechain:** bind epoch and height into the proposal vote signature (#7982)
* **sidechain:** add a protocol version to the sidechain block header (#7983)

### Features

* **sidechain:** add a protocol version to the sidechain block header ([#7983](https://github.com/tari-project/tari/issues/7983)) ([db5ef65](https://github.com/tari-project/tari/commit/db5ef65951036c5e0c4c8163f5206c9435030c48))
* **sidechain:** bind epoch and height into the proposal vote signature ([#7982](https://github.com/tari-project/tari/issues/7982)) ([ddbf585](https://github.com/tari-project/tari/commit/ddbf585510f38deee8bbc7281a9bdc65abfd2540)), closes [#7983](https://github.com/tari-project/tari/issues/7983)


### Bug Fixes

* stop running peer-database SQLite on tokio worker threads ([#7981](https://github.com/tari-project/tari/issues/7981)) ([600b400](https://github.com/tari-project/tari/commit/600b40074f0ded6f39ad0164ffe6c1b5ed233fe5))

## [5.7.0-pre.3](https://github.com/tari-project/tari/compare/v5.7.0-pre.2...v5.7.0-pre.3) (2026-08-29)


### Features

* test peers app ([#7977](https://github.com/tari-project/tari/issues/7977)) ([2fb6c82](https://github.com/tari-project/tari/commit/2fb6c82d554b64117cd0b6135acb8e3065d103b7))
* **wallet:** support excluding commitments from gRPC transfers ([#7974](https://github.com/tari-project/tari/issues/7974)) ([7ce6bec](https://github.com/tari-project/tari/commit/7ce6becca07f84a6a86abd36280a586846a651cb)), closes [tari-project/special_contributions#20](https://github.com/tari-project/special_contributions/issues/20)


### Bug Fixes

*  header sync ([#7976](https://github.com/tari-project/tari/issues/7976)) ([c1b0dce](https://github.com/tari-project/tari/commit/c1b0dcee0307cc348fd5d1e06901f8ace46d03b1))

## [5.7.0-pre.2](https://github.com/tari-project/tari/compare/v5.7.0-pre.1...v5.7.0-pre.2) (2026-08-26)


### ⚠ BREAKING CHANGES

* rfc tip 004 (#7960)

### Features

* rfc tip 004 ([#7960](https://github.com/tari-project/tari/issues/7960)) ([89ea795](https://github.com/tari-project/tari/commit/89ea795722a06a290279d267d87413fceba9f1b3))


### Bug Fixes

* enforce safe limits on RPC request handling ([#7972](https://github.com/tari-project/tari/issues/7972)) ([26f5d97](https://github.com/tari-project/tari/commit/26f5d9742be8f736c3a5711608859dd4ea15e27c)), closes [#3](https://github.com/tari-project/tari/issues/3) [#3](https://github.com/tari-project/tari/issues/3)

## [5.7.0-pre.1](https://github.com/tari-project/tari/compare/v5.7.0-pre.0...v5.7.0-pre.1) (2026-08-25)


### ⚠ BREAKING CHANGES

* **wallet_ffi:** `destroy_tari_vector()` now frees the `TariVector`'s
backing buffer and, for the `Text`, `Commitment` and `Utxo` tags, every
element's heap data - including the five C strings inside each
`TariUtxo`. Until now it freed only the header and leaked the rest.
Callers that worked around that leak by freeing those themselves (for
example `string_destroy(utxo.commitment)` after indexing `v->ptr`
directly) must stop, or they will double free. The copies returned by
the `tari_utxo_get_*()` accessors are unaffected and must still be
released with `string_destroy()`.

### Bug Fixes

* **mmr:** return an error instead of panicking on malformed merkle pr… ([#7968](https://github.com/tari-project/tari/issues/7968)) ([c7a3631](https://github.com/tari-project/tari/commit/c7a3631d06ec7ae31ccf93302372a291abcdd523))
* upgrade random x ([#7969](https://github.com/tari-project/tari/issues/7969)) ([bbcc7d1](https://github.com/tari-project/tari/commit/bbcc7d15ec0b4b4cfe34326ffb671385688968ba))
* **wallet_ffi:** make TariVector borrow instead of consume ([#7964](https://github.com/tari-project/tari/issues/7964)) ([#7967](https://github.com/tari-project/tari/issues/7967)) ([e6fe270](https://github.com/tari-project/tari/commit/e6fe270161061812ed95c2ce67f2ebcc691ca046))

## [5.7.0-pre.0](https://github.com/tari-project/tari/compare/v5.6.0-pre.1...v5.7.0-pre.0) (2026-08-21)


### Features

* improve wallet tx resubmit ([#7954](https://github.com/tari-project/tari/issues/7954)) ([701b3a6](https://github.com/tari-project/tari/commit/701b3a6992be1a38e89674afa1dbcb604f0b47b7))


### Bug Fixes

* **comms:** filter private DHT peer addresses ([#7946](https://github.com/tari-project/tari/issues/7946)) ([1f8706e](https://github.com/tari-project/tari/commit/1f8706e05f17ed60af798738b5dc8e0a9223e18e))
* deserialze ([#7951](https://github.com/tari-project/tari/issues/7951)) ([871471b](https://github.com/tari-project/tari/commit/871471b5dc6b5f6f6c96fdf8cfddbff69d52c273))
* improve connection dials ([#7950](https://github.com/tari-project/tari/issues/7950)) ([5e58f1f](https://github.com/tari-project/tari/commit/5e58f1f9fcd0245e9c8e530961ecc8182db9248c))
* offline details ([#7955](https://github.com/tari-project/tari/issues/7955)) ([afa1e44](https://github.com/tari-project/tari/commit/afa1e448fff09ebaa0e1192ee2406e4b76e18a95))
* overflow base node rpc ([#7961](https://github.com/tari-project/tari/issues/7961)) ([43310ec](https://github.com/tari-project/tari/commit/43310ec8488ed535d628a122534e4bf4a5568851))
* premine spend in wallet ([#7962](https://github.com/tari-project/tari/issues/7962)) ([1d5f6a7](https://github.com/tari-project/tari/commit/1d5f6a700c7f997a704dbfd3987d8759abaa3b33))
* prune vs archival inconsistancies ([#7949](https://github.com/tari-project/tari/issues/7949)) ([76036ac](https://github.com/tari-project/tari/commit/76036aca0b31eb6084e36d342069834aed55bcb2))

## [5.6.0-pre.1](https://github.com/tari-project/tari/compare/v5.6.0-pre.0...v5.6.0-pre.1) (2026-08-05)


### Features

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

## [5.6.0-pre.0](https://github.com/tari-project/tari-ghsa-wh49-x9c8-7jc8/compare/v5.5.0-pre.1...v5.6.0-pre.0) (2026-07-21)


### Features

* peer improvements ([#7927](https://github.com/tari-project/tari-ghsa-wh49-x9c8-7jc8/issues/7927)) ([1a41b53](https://github.com/tari-project/tari-ghsa-wh49-x9c8-7jc8/commit/1a41b538e6125938515c6f971a360df99eb9629d))


### Bug Fixes

* risv builds ([#7928](https://github.com/tari-project/tari-ghsa-wh49-x9c8-7jc8/issues/7928)) ([6a1ee9c](https://github.com/tari-project/tari-ghsa-wh49-x9c8-7jc8/commit/6a1ee9c81b3f8c92adc079e747d49b346201235f))

## [5.5.0-pre.1](https://github.com/tari-project/tari/compare/v5.5.0-pre.0...v5.5.0-pre.1) (2026-07-16)


### Bug Fixes

* linux builds ([#7925](https://github.com/tari-project/tari/issues/7925)) ([d5979b5](https://github.com/tari-project/tari/commit/d5979b57a9fa0c30919f5547ac1133adf97079f7))

## [5.5.0-pre.0](https://github.com/tari-project/tari/compare/v5.4.0-rc.0...v5.5.0-pre.0) (2026-07-16)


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

## [5.4.0-pre.8](https://github.com/tari-project/tari/compare/v5.4.0-pre.7...v5.4.0-pre.8) (2026-06-29)


### Features

* harden prune mode ([#7902](https://github.com/tari-project/tari/issues/7902)) ([152e281](https://github.com/tari-project/tari/commit/152e2811e7d2b8df10aaa13afa9b00ad08d75c83))

## [5.4.0-pre.7](https://github.com/tari-project/tari/compare/v5.4.0-pre.6...v5.4.0-pre.7) (2026-06-24)


### Bug Fixes

* update wallet utxo selection ([#7895](https://github.com/tari-project/tari/issues/7895)) ([6c2937c](https://github.com/tari-project/tari/commit/6c2937cb78365a20a5243fcd469bfd7d7b351caf))

## [5.4.0-pre.6](https://github.com/tari-project/tari/compare/v5.4.0-pre.5...v5.4.0-pre.6) (2026-06-22)


### Features

* change wallet output selection ([#7889](https://github.com/tari-project/tari/issues/7889)) ([401093a](https://github.com/tari-project/tari/commit/401093ac031b0ad7d7bab8d350a7f6631f50b050))
* harden block add ([#7888](https://github.com/tari-project/tari/issues/7888)) ([9125a95](https://github.com/tari-project/tari/commit/9125a9500dc4ae3a1b512fc575a658db894d40f5))


### Bug Fixes

* diff check ([#7890](https://github.com/tari-project/tari/issues/7890)) ([0741da5](https://github.com/tari-project/tari/commit/0741da50efbbd830f2e724ec246ff720f8b064c8))

## [5.4.0-pre.5](https://github.com/tari-project/tari/compare/v5.4.0-pre.4...v5.4.0-pre.5) (2026-06-15)


### Features

* bundle install scripts ([#7879](https://github.com/tari-project/tari/issues/7879)) ([fe12274](https://github.com/tari-project/tari/commit/fe1227415e7a8c40ba71b30ee8fd69ea09bd2d46))
* update reorg logic ([#7881](https://github.com/tari-project/tari/issues/7881)) ([9d41c68](https://github.com/tari-project/tari/commit/9d41c68c988bf6d481249f7c061b3893a4b0c538))

## [5.4.0-pre.4](https://github.com/tari-project/tari/compare/v5.4.0-pre.3...v5.4.0-pre.4) (2026-06-12)


### Features

* add ledger scripts to assets ([#7878](https://github.com/tari-project/tari/issues/7878)) ([5822b36](https://github.com/tari-project/tari/commit/5822b36c81deb10fb540be1d54e34b901e4b0701))
* make lmdb compaction disk space non fatal ([#7874](https://github.com/tari-project/tari/issues/7874)) ([1b13660](https://github.com/tari-project/tari/commit/1b1366088a4d8dec6376269e5bb4c7d190b74923))


### Bug Fixes

* ledger ([#7877](https://github.com/tari-project/tari/issues/7877)) ([0fd9331](https://github.com/tari-project/tari/commit/0fd933111c831711f9117db85d4d376ba77b207f))

## [5.4.0-pre.3](https://github.com/tari-project/tari/compare/v5.4.0-pre.2...v5.4.0-pre.3) (2026-06-08)


### Features

* add synced gRPC healthcheck ([#7867](https://github.com/tari-project/tari/issues/7867)) ([561f415](https://github.com/tari-project/tari/commit/561f41531bd04c52413b9394154a503f20282881)), closes [/#diff-16fa446fb226d326cfbacc0938b31c552672cb25fb555d2e48b93b5c8ea2f3f6R346](https://github.com/tari-project///issues/diff-16fa446fb226d326cfbacc0938b31c552672cb25fb555d2e48b93b5c8ea2f3f6R346) [/#diff-16fa446fb226d326cfbacc0938b31c552672cb25fb555d2e48b93b5c8ea2f3f6R366-R383](https://github.com/tari-project///issues/diff-16fa446fb226d326cfbacc0938b31c552672cb25fb555d2e48b93b5c8ea2f3f6R366-R383)
* change connection handling ([#7865](https://github.com/tari-project/tari/issues/7865)) ([8b3e358](https://github.com/tari-project/tari/commit/8b3e3582c00337dc034a2f199b0b3f57f1b4dbd1))
* improve migration flow of jmt upgrade ([#7862](https://github.com/tari-project/tari/issues/7862)) ([0c12351](https://github.com/tari-project/tari/commit/0c123516654a0feb63901d7ef3e149d94cbb88df))


### Bug Fixes

* **base_node:** reject duplicate validator node registrations within a block ([#7870](https://github.com/tari-project/tari/issues/7870)) ([d584707](https://github.com/tari-project/tari/commit/d584707bf6aa98e495d7e5f9e4e1c93bf15cebbc))
* potential cache issues ([#7623](https://github.com/tari-project/tari/issues/7623)) ([7cab6cb](https://github.com/tari-project/tari/commit/7cab6cb9c18ab164147275dac1cde31513fa42e0))
* remove unnecessary clone from [#7868](https://github.com/tari-project/tari/issues/7868) ([#7869](https://github.com/tari-project/tari/issues/7869)) ([e2cf3b5](https://github.com/tari-project/tari/commit/e2cf3b50ace10954f9c031870f1b19d110119a97))
* **wallet:** bind target sidechain into burn claim ownership proof ([#7868](https://github.com/tari-project/tari/issues/7868)) ([00ab044](https://github.com/tari-project/tari/commit/00ab044565ee994782a53947f9c7ea4008437afc)), closes [tari-project/tari-ootle#445](https://github.com/tari-project/tari-ootle/issues/445) [tari-project/tari-ootle#445](https://github.com/tari-project/tari-ootle/issues/445)

## [5.4.0-pre.2](https://github.com/tari-project/tari/compare/v5.4.0-pre.1...v5.4.0-pre.2) (2026-05-29)


### Features

* add peer transport preference modes ([#7851](https://github.com/tari-project/tari/issues/7851)) ([0c3c87d](https://github.com/tari-project/tari/commit/0c3c87df4ce14938be56fc3cbd056298484a5600)), closes [#7830](https://github.com/tari-project/tari/issues/7830)
* **wallet:** migrate legacy output key-ids to current format on startup (closes [#7829](https://github.com/tari-project/tari/issues/7829)) ([#7859](https://github.com/tari-project/tari/issues/7859)) ([9e9c832](https://github.com/tari-project/tari/commit/9e9c8323f0d4bddb2631ff789b4e4c00004ae6fb))
* **wallet:** stealth-address claim key for L1->L2 burns ([#7861](https://github.com/tari-project/tari/issues/7861)) ([d17fac8](https://github.com/tari-project/tari/commit/d17fac8e588c98820dff1250c4e00752545a6aed)), closes [tari-project/tari-ootle#1890](https://github.com/tari-project/tari-ootle/issues/1890)


### Bug Fixes

* **common:** make StaticApplicationInfo work for crates.io consumers ([#7860](https://github.com/tari-project/tari/issues/7860)) ([3241ca9](https://github.com/tari-project/tari/commit/3241ca916bf0b6529ca72ca27e5eb748aa1b29af))

## [5.4.0-pre.1](https://github.com/tari-project/tari/compare/v5.4.0-pre.0...v5.4.0-pre.1) (2026-05-27)

### Features

* **sidechain:** carry next-epoch hash in EndEpoch command ([#7856](https://github.com/tari-project/tari/issues/7856)) ([941dd85](https://github.com/tari-project/tari/commit/941dd8592993629bbb1d2cc9f0dca51689a4bfef))

### Bug Fixes

* improve pool management ([#7857](https://github.com/tari-project/tari/issues/7857)) ([53f34f2](https://github.com/tari-project/tari/commit/53f34f25fb68f8fb42a63dc64eeb43f52d27dc1f))

## [5.4.0-pre.0](https://github.com/tari-project/tari/compare/v5.3.1-pre.3...v5.4.0-pre.0) (2026-05-25)


### Features

* better wallet feedback ([#7845](https://github.com/tari-project/tari/issues/7845)) ([88b893b](https://github.com/tari-project/tari/commit/88b893b437cdef7658b18d3b69e4af4a40b5bbee))
* **xmrig-proxy:** add getinfo and getheight methods to the node's integrated xmrig_proxy ([#7827](https://github.com/tari-project/tari/issues/7827)) ([7ae1410](https://github.com/tari-project/tari/commit/7ae14100bcc3844f14d1e6a5b10cd221f0bed1ad))


### Bug Fixes

* builds ([#7841](https://github.com/tari-project/tari/issues/7841)) ([ca68990](https://github.com/tari-project/tari/commit/ca689909ebd8cdb32e7a0c44944bc9a6875f5ccf))
* increase buffer ([#7844](https://github.com/tari-project/tari/issues/7844)) ([cbce477](https://github.com/tari-project/tari/commit/cbce477b37155b7352eed9a1d063108bc97e9ca4))
* jmt data usage ([#7824](https://github.com/tari-project/tari/issues/7824)) ([2ffe7da](https://github.com/tari-project/tari/commit/2ffe7dadcb319037482edf2daa77d6c3098fcd28))

### [5.3.1-pre.3](https://github.com/tari-project/tari/compare/v5.3.1-pre.2...v5.3.1-pre.3) (2026-05-15)


### Features

* improve block add ([#7825](https://github.com/tari-project/tari/issues/7825)) ([578d932](https://github.com/tari-project/tari/commit/578d93222181d31562a2da39cece60c6309cb300))


### Bug Fixes

* cargo build crash on git not found ([#7836](https://github.com/tari-project/tari/issues/7836)) ([3359c35](https://github.com/tari-project/tari/commit/3359c35b932e385e66e796a3d667d1494864ab93))
* consume merge mining proxy monero reservation ([#7822](https://github.com/tari-project/tari/issues/7822)) ([afe7e20](https://github.com/tari-project/tari/commit/afe7e208d6f9e58d13fb72404636ddb50cd5b624)), closes [#7045](https://github.com/tari-project/tari/issues/7045)
* ledger builds ([#7834](https://github.com/tari-project/tari/issues/7834)) ([ef6ddb0](https://github.com/tari-project/tari/commit/ef6ddb0985bc2554ef109cfb67a7c66139fb487c))
* mempool block on broadcast ([#7835](https://github.com/tari-project/tari/issues/7835)) ([dd5236f](https://github.com/tari-project/tari/commit/dd5236ff65e1e74c92d73164d697017fe7178b0a))
* propagate mempool rejection details to wallet via HTTP API ([#7811](https://github.com/tari-project/tari/issues/7811)) ([7737abb](https://github.com/tari-project/tari/commit/7737abb23b9bf9e88f83fbbb19b1ac918b849032)), closes [#7776](https://github.com/tari-project/tari/issues/7776)
* **security:** add payload integrity signature to harden offline signing (fixes [#7796](https://github.com/tari-project/tari/issues/7796)) ([#7804](https://github.com/tari-project/tari/issues/7804)) ([2c6f3fd](https://github.com/tari-project/tari/commit/2c6f3fd0eaa4aaf77f20b488eb9c4897c926cf14))

### [5.3.1-pre.2](https://github.com/tari-project/tari/compare/v5.3.1-pre.1...v5.3.1-pre.2) (2026-05-07)


### Features

* add LMDB unit tests for BlockchainBackend read methods ([#7741](https://github.com/tari-project/tari/issues/7741)) ([b7cf7f1](https://github.com/tari-project/tari/commit/b7cf7f1121d85eef672d4a3a82edbd64dcd7cf32)), closes [#7715](https://github.com/tari-project/tari/issues/7715)


### Bug Fixes

* prevent EADDRINUSE race on gRPC handoff from readiness server ([#7815](https://github.com/tari-project/tari/issues/7815)) ([61b364e](https://github.com/tari-project/tari/commit/61b364eaaa17e64ff9dd293f757cd2b76015edc4))

### [5.3.1-pre.1](https://github.com/tari-project/tari/compare/v5.3.1-pre.0...v5.3.1-pre.1) (2026-05-05)


### Bug Fixes

* check sidechain validation rules ([#7801](https://github.com/tari-project/tari/issues/7801)) ([1c23b6f](https://github.com/tari-project/tari/commit/1c23b6f0b206d1fc046e34cdd7fc5a6497f0a9ac))
* clean up network start logs ([#7809](https://github.com/tari-project/tari/issues/7809)) ([9b2fa62](https://github.com/tari-project/tari/commit/9b2fa629acc5a19040e2217f5a608b65f9776c14))
* validate tx to look at lock status ([#7808](https://github.com/tari-project/tari/issues/7808)) ([c32026d](https://github.com/tari-project/tari/commit/c32026d739114e3b04034e02a05a730c011c8d8f))

### [5.3.1-pre.0](https://github.com/tari-project/tari/compare/v5.3.0-pre.12...v5.3.1-pre.0) (2026-04-29)


### Features

* add offline one-sided transaction signing cucumber test ([#7743](https://github.com/tari-project/tari/issues/7743)) ([66581fe](https://github.com/tari-project/tari/commit/66581fed8042deb541748d47019fac7608b107b5)), closes [#7736](https://github.com/tari-project/tari/issues/7736)


### Bug Fixes

* **deps:** update rustls-webpki for RUSTSEC-2026-0104 ([#7791](https://github.com/tari-project/tari/issues/7791)) ([e2d1e4c](https://github.com/tari-project/tari/commit/e2d1e4c7c68fe8583b2cf799341ef2d9c95d582d))
* **deps:** upgrade diesel to 2.3.8 for RUSTSEC-2026-0111 ([#7790](https://github.com/tari-project/tari/issues/7790)) ([725ddf2](https://github.com/tari-project/tari/commit/725ddf2cd80236d4de1c3aa17515a6f5ccd119d3))
* **deps:** upgrade rand to 0.10

## [5.3.0-pre.12](https://github.com/tari-project/tari/compare/v5.3.0-pre.11...v5.3.0-pre.12) (2026-04-23)

### Features

* add api to change birthday ([#7782](https://github.com/tari-project/tari/issues/7782)) ([c3b369c](https://github.com/tari-project/tari/commit/c3b369c2f0e76ea70f7618bb7cbe7716db79a3e8))
* http docs ([bdcd4db](https://github.com/tari-project/tari/commit/bdcd4dbfde51b9c79b843bd2a8de76d051308d0e))


### Bug Fixes

* sync peer swapping ([#7781](https://github.com/tari-project/tari/issues/7781)) ([c06c9d3](https://github.com/tari-project/tari/commit/c06c9d3aae9ef83f2560773492b71e53603bf8a0))

## [5.3.0-pre.11](https://github.com/tari-project/tari/compare/v5.3.0-pre.10...v5.3.0-pre.11) (2026-04-21)


### ⚠ BREAKING CHANGES

* **sidechain:** include epoch_hash in sidechain block header (#7767)

### Features

* sparse block header storage for wallet scanner ([#7744](https://github.com/tari-project/tari/issues/7744)) ([317a59a](https://github.com/tari-project/tari/commit/317a59a9f96fce4a70ffcb6004a645241c783f14)), closes [#7738](https://github.com/tari-project/tari/issues/7738)


### Bug Fixes

* better sync ([#7774](https://github.com/tari-project/tari/issues/7774)) ([11dc8d2](https://github.com/tari-project/tari/commit/11dc8d2d976e0078f324a4240b20b187818f5849))
* **sidechain:** include epoch_hash in sidechain block header ([#7767](https://github.com/tari-project/tari/issues/7767)) ([a625c47](https://github.com/tari-project/tari/commit/a625c47600f63932d6227c98f06090fcbc754ee5))

## [5.3.0-pre.10](https://github.com/tari-project/tari/compare/v5.3.0-pre.9...v5.3.0-pre.10) (2026-04-17)


### Features

* convert merge mining cucumber tests to RxT ([#7747](https://github.com/tari-project/tari/issues/7747)) ([f75de46](https://github.com/tari-project/tari/commit/f75de46d4908748e2a479773d3bb5c9a559bafeb))


### Bug Fixes

* edge cases ([#7769](https://github.com/tari-project/tari/issues/7769)) ([b32d517](https://github.com/tari-project/tari/commit/b32d51745b1542a7691d4661634dac83a286b65e))

## [5.3.0-pre.10](https://github.com/tari-project/tari/compare/v5.3.0-pre.9...v5.3.0-pre.10) (2026-04-17)


### Features

* convert merge mining cucumber tests to RxT ([#7747](https://github.com/tari-project/tari/issues/7747)) ([f75de46](https://github.com/tari-project/tari/commit/f75de46d4908748e2a479773d3bb5c9a559bafeb))

## [5.3.0-pre.9](https://github.com/tari-project/tari/compare/v5.3.0-pre.8...v5.3.0-pre.9) (2026-04-17)


### Bug Fixes

* bnb edge case ([#7768](https://github.com/tari-project/tari/issues/7768)) ([566193d](https://github.com/tari-project/tari/commit/566193d466973dc041a89249defa278670312cd9))

## [5.3.0-pre.8](https://github.com/tari-project/tari/compare/v5.3.0-pre.7...v5.3.0-pre.8) (2026-04-15)


### Bug Fixes

* db queries ([#7757](https://github.com/tari-project/tari/issues/7757)) ([e584d5f](https://github.com/tari-project/tari/commit/e584d5fedd65cb0273bdc7710f81f71fbeb3b29f))

## [5.3.0-pre.7](https://github.com/tari-project/tari/compare/v5.3.0-pre.6...v5.3.0-pre.7) (2026-04-15)


### Features

* better wallet debugging tools ([#7755](https://github.com/tari-project/tari/issues/7755)) ([af60157](https://github.com/tari-project/tari/commit/af601575efe7a197a46dceb82c6f9e302249f610))


### Bug Fixes

* legacy transaction status ([#7756](https://github.com/tari-project/tari/issues/7756)) ([35768f1](https://github.com/tari-project/tari/commit/35768f19aa4c4a6f25a0419b592eeb507657592a))

## [5.3.0-pre.6](https://github.com/tari-project/tari/compare/v5.3.0-pre.5...v5.3.0-pre.6) (2026-04-14)


### Features

* better tx feedback ([#7754](https://github.com/tari-project/tari/issues/7754)) ([24011fd](https://github.com/tari-project/tari/commit/24011fd50210f3234529729c75d511f92a290867))

## [5.3.0-pre.5](https://github.com/tari-project/tari/compare/v5.3.0-pre.4...v5.3.0-pre.5) (2026-04-09)


### Features

* add background database pruning for large prune operations ([#7739](https://github.com/tari-project/tari/issues/7739)) ([0e5f9ca](https://github.com/tari-project/tari/commit/0e5f9ca0d29adf1b13dc15361d91a950065e1288))
* payref tracking ([#7734](https://github.com/tari-project/tari/issues/7734)) ([f247880](https://github.com/tari-project/tari/commit/f247880339a520bd68c623cc1f67a27e989a5218))
* update the api for deleted block info ([#7735](https://github.com/tari-project/tari/issues/7735)) ([5eeca3a](https://github.com/tari-project/tari/commit/5eeca3a4ca1ec440a6547fa130d95d681f8f9b20))

## [5.3.0-pre.4](https://github.com/tari-project/tari/compare/v5.3.0-pre.3...v5.3.0-pre.4) (2026-03-24)


### Features

* change logic in node pool management ([#7728](https://github.com/tari-project/tari/issues/7728)) ([f70500d](https://github.com/tari-project/tari/commit/f70500d01447256fc45777531641478fbfc596a7))


### Bug Fixes

* pruning mode ([#7704](https://github.com/tari-project/tari/issues/7704)) ([a6e12e0](https://github.com/tari-project/tari/commit/a6e12e030d0c9a00435ac69929d1dabe5a4a9213))
* **wallet:** save complete burn proof in file ([#7726](https://github.com/tari-project/tari/issues/7726)) ([5a278cb](https://github.com/tari-project/tari/commit/5a278cb8834acc10ebe714c39f012249ea2e966c))

## [5.3.0-pre.3](https://github.com/tari-project/tari/compare/v5.3.0-pre.2...v5.3.0-pre.3) (2026-03-17)


### Features

* `exclude_inputs` query parameter to `sync_utxos_by_block` endpoint ([#7723](https://github.com/tari-project/tari/issues/7723)) ([363b9fe](https://github.com/tari-project/tari/commit/363b9fedf775683d45430c1df6f0849df335ebee)), closes [tari-project/tari#7722](https://github.com/tari-project/tari/issues/7722)
* add `export-audit` CLI command for wallet transaction CSV export ([#7700](https://github.com/tari-project/tari/issues/7700)) ([98aebeb](https://github.com/tari-project/tari/commit/98aebebf1ef2c99608230196134cb2ac3512e577)), closes [tari-project/tari#6806](https://github.com/tari-project/tari/issues/6806)
* provide a way for Xmrig to ask tari node for a block template ([#7714](https://github.com/tari-project/tari/issues/7714)) ([3b6f685](https://github.com/tari-project/tari/commit/3b6f685840a97d47d7bf8d098560449eefa38b17)), closes [tari-project/tari#7102](https://github.com/tari-project/tari/issues/7102)
* show -p overrides in print-env and improve unknown-field config errors ([#7701](https://github.com/tari-project/tari/issues/7701)) ([c99231a](https://github.com/tari-project/tari/commit/c99231aec78d831918e512e0ce4701da297db3f7)), closes [tari-project/tari#6214](https://github.com/tari-project/tari/issues/6214)


### Bug Fixes

* import-paper-wallet when base-dir is absolute ([#7720](https://github.com/tari-project/tari/issues/7720)) ([394e22d](https://github.com/tari-project/tari/commit/394e22d222fc5e03e8e6b714dfc6ecec95ec2520)), closes [applications/minotari_console_wallet/src/automation/commands.rs#L1846](https://github.com/applications/minotari_console_wallet/src/automation/commands.rs/issues/L1846) [tari-project/tari#6563](https://github.com/tari-project/tari/issues/6563)
* ledger ([#7711](https://github.com/tari-project/tari/issues/7711)) ([ce77655](https://github.com/tari-project/tari/commit/ce7765566dd5b459de35ec5a5ad56e1698bacbf0))
* remove blocking base node call in TransactionServiceRequest::FetchUnspentOutputs ([#7724](https://github.com/tari-project/tari/issues/7724)) ([b44dee8](https://github.com/tari-project/tari/commit/b44dee8395a8d15c2a447d82039de016209595aa)), closes [tari-project/tari#7568](https://github.com/tari-project/tari/issues/7568)
* set epoch length to 10 for all networks ([#7725](https://github.com/tari-project/tari/issues/7725)) ([359bf8a](https://github.com/tari-project/tari/commit/359bf8ad6302c4d500b526a8cf8281608ca47017))

## [5.3.0-pre.2](https://github.com/tari-project/tari/compare/v5.3.0-pre.1...v5.3.0-pre.2) (2026-03-10)


### Features

* add metric to track mempool double spends ([#7699](https://github.com/tari-project/tari/issues/7699)) ([ba3b103](https://github.com/tari-project/tari/commit/ba3b1037379683e8956e43af6b9070904fb60c27))
* add new reorg metrics ([#7697](https://github.com/tari-project/tari/issues/7697)) ([bfb007b](https://github.com/tari-project/tari/commit/bfb007bc9d0d9e00e18952ebd8a563a02f06d6d1))
* install scripts for ledger ([#7694](https://github.com/tari-project/tari/issues/7694)) ([9235d76](https://github.com/tari-project/tari/commit/9235d76099dbe816216876b3d7622a5ffbdc6e76))
* network silence mode ([#7696](https://github.com/tari-project/tari/issues/7696)) ([8354e8a](https://github.com/tari-project/tari/commit/8354e8acb53724588c71dfc6e440830c05829b40))


### Bug Fixes

* seed peer connections kept open ([#7687](https://github.com/tari-project/tari/issues/7687)) ([01b107f](https://github.com/tari-project/tari/commit/01b107fe75fa1f47ac6b92bb1e6a12811df4c2da))
* update git2 to 0.20.4 rustsec-2026-0008 ([#7680](https://github.com/tari-project/tari/issues/7680)) ([719fd63](https://github.com/tari-project/tari/commit/719fd6329afc7870f7636490983c94bc3934bba8))
* wrong XMR blocks ([#7688](https://github.com/tari-project/tari/issues/7688)) ([0d5a8f2](https://github.com/tari-project/tari/commit/0d5a8f25a2b793124d51c8b33c191178ea32d9a6))

## [5.3.0-pre.1](https://github.com/tari-project/tari/compare/v5.3.0-pre.0...v5.3.0-pre.1) (2026-02-10)


### Features

* make readiness grpc config option ([#7678](https://github.com/tari-project/tari/issues/7678)) ([6f8f361](https://github.com/tari-project/tari/commit/6f8f3617e8e8f36526356aed354c215c72ec9f64))

## [5.3.0-pre.0](https://github.com/tari-project/tari/compare/v5.2.1-pre.2...v5.3.0-pre.0) (2026-02-03)


### Features

* add branch and bound as utxo selection option ([#7651](https://github.com/tari-project/tari/issues/7651)) ([4e4cec3](https://github.com/tari-project/tari/commit/4e4cec34f5c035d116c088a0ed400c33763d94a8))
* adds branch and bound to be used by console wallet ([#7671](https://github.com/tari-project/tari/issues/7671)) ([5af622e](https://github.com/tari-project/tari/commit/5af622ef382d1deffd9b9c6dfdc99ecd2e1526f4))
* offline signer ([#7663](https://github.com/tari-project/tari/issues/7663)) ([d8c76a0](https://github.com/tari-project/tari/commit/d8c76a017b82b7b7ce3efb6e72d5f2b0bef77fe9))
* wait for shutdown ([#7666](https://github.com/tari-project/tari/issues/7666)) ([e8e9eaf](https://github.com/tari-project/tari/commit/e8e9eaf828cd445d9cd863d57d9efa8ae79af11a))


### Bug Fixes

* burn claim flow ([#7658](https://github.com/tari-project/tari/issues/7658)) ([f42e14d](https://github.com/tari-project/tari/commit/f42e14ddac360db0bda56eff43e6c7e00167fb10))
* fee per stat call for http calls ([#7667](https://github.com/tari-project/tari/issues/7667)) ([68ae120](https://github.com/tari-project/tari/commit/68ae1205801cfc784924fcab4ae1f2f93463a037))
* transaction displayed fee ([#7659](https://github.com/tari-project/tari/issues/7659)) ([6453d3e](https://github.com/tari-project/tari/commit/6453d3eaf6895373605601b65844268dae4d0198))
* user pay for fee and replace by fee ([#7662](https://github.com/tari-project/tari/issues/7662)) ([b95e35f](https://github.com/tari-project/tari/commit/b95e35f88096cefa1662ad95bf24366f7856906a))
* **wallet:** fix fetching kernel merkle proof ([#7665](https://github.com/tari-project/tari/issues/7665)) ([20c4672](https://github.com/tari-project/tari/commit/20c4672f1efaf44c5394171fdc8b67af1964e59f))

### [5.2.1-pre.2](https://github.com/tari-project/tari/compare/v5.2.1-pre.1...v5.2.1-pre.2) (2026-01-15)


### Bug Fixes

* wallet scanning edge case ([#7657](https://github.com/tari-project/tari/issues/7657)) ([c70542d](https://github.com/tari-project/tari/commit/c70542dea56367ce7ed56dd5542039f7f3689f13))

### [5.2.1-pre.1](https://github.com/tari-project/tari/compare/v5.2.1-pre.0...v5.2.1-pre.1) (2026-01-15)


### Features

* remove libtor from console wallet ([#7653](https://github.com/tari-project/tari/issues/7653)) ([d7da75c](https://github.com/tari-project/tari/commit/d7da75c620aa4a9795b59bea49ed8b1ac14c0ea7))


### Bug Fixes

* wallet handling of duplicate blocks ([#7656](https://github.com/tari-project/tari/issues/7656)) ([3f0bea1](https://github.com/tari-project/tari/commit/3f0bea17303af88a786a8f5c15a7c91592d78459))

### [5.2.1-pre.0](https://github.com/tari-project/tari/compare/v5.2.0-rc.1...v5.2.1-pre.0) (2026-01-14)


### Bug Fixes

* offline signing broadcast ([#7652](https://github.com/tari-project/tari/issues/7652)) ([08fba23](https://github.com/tari-project/tari/commit/08fba23f4500ed77bd15a7c8baa7a9d3f15fd223))

## [5.2.0-rc.1](https://github.com/tari-project/tari/compare/v5.2.0-rc.0...v5.2.0-rc.1) (2026-01-12)


### Bug Fixes

* conflicting short options in console wallet ([#7639](https://github.com/tari-project/tari/issues/7639)) ([d2f75ba](https://github.com/tari-project/tari/commit/d2f75ba9d1f5221a8a18be2d8c105a7f13ade232))
* **node:** add missing data to get_active_validator_nodes ([#7645](https://github.com/tari-project/tari/issues/7645)) ([10344b1](https://github.com/tari-project/tari/commit/10344b1766bebf1751547328756fc605f2ba00bb))
* **node:** enable list headers for L2 ([#7644](https://github.com/tari-project/tari/issues/7644)) ([8f77fe5](https://github.com/tari-project/tari/commit/8f77fe5540fd8c6bf7126b863c3f40df8b6919ec))

## [5.2.0-rc.0](https://github.com/tari-project/tari/compare/v5.2.0-pre.7...v5.2.0-rc.0) (2025-12-12)


### Features

* increase feedback of manual import ([#7625](https://github.com/tari-project/tari/issues/7625)) ([32b2e74](https://github.com/tari-project/tari/commit/32b2e748cc1800823aebfa1d32799d2d9fee3bf5))
* ledger checking ([#7635](https://github.com/tari-project/tari/issues/7635)) ([7bae25c](https://github.com/tari-project/tari/commit/7bae25c6618d5bfd95ed9642347d6c546ca43ce2))
* remove monero fail safe ([#7629](https://github.com/tari-project/tari/issues/7629)) ([9b6b3c3](https://github.com/tari-project/tari/commit/9b6b3c31120eb2e9260409e99fbcfd5cf594c5d1))


### Bug Fixes

* comms block ([#7627](https://github.com/tari-project/tari/issues/7627)) ([c186b1d](https://github.com/tari-project/tari/commit/c186b1db24ba7674fda1fdf132fee8747d4222ea))
* offline signing payment id ([#7636](https://github.com/tari-project/tari/issues/7636)) ([8580ae1](https://github.com/tari-project/tari/commit/8580ae10b5a47dbc52311b90123d7f25b453f6d4))
* scanning paganation and wallet request limits ([#7638](https://github.com/tari-project/tari/issues/7638)) ([2ed72a2](https://github.com/tari-project/tari/commit/2ed72a2efc31f72155149ff0d63a464025597547))
* utxo scanner interval ([#7634](https://github.com/tari-project/tari/issues/7634)) ([1e12bcc](https://github.com/tari-project/tari/commit/1e12bcc4aa0b6cdff4fafb1354ad91120d5837a9))
* wallet validation ([d43057c](https://github.com/tari-project/tari/commit/d43057cf48bd1951d315e4a0d0c0ee8e3d9ebadf))

## [5.2.0-pre.7](https://github.com/tari-project/tari/compare/v5.2.0-pre.6...v5.2.0-pre.7) (2025-12-04)


### Features

* add cancel completed transaction to grpc method ([#7614](https://github.com/tari-project/tari/issues/7614)) ([ea5ef36](https://github.com/tari-project/tari/commit/ea5ef368085b1f2d6d693f2825fef87a8f48fdfa))
* add option to manually try import of blockchain outputs ([#7613](https://github.com/tari-project/tari/issues/7613)) ([69394ab](https://github.com/tari-project/tari/commit/69394ab8794d3ad805a1283ae1b3c79b5094ed59))
* add outputs to offline signing response ([#7617](https://github.com/tari-project/tari/issues/7617)) ([9406e48](https://github.com/tari-project/tari/commit/9406e482007ac8b8c63db8b76fd8fd92d244ca09))
* improve scanning feedback ([#7622](https://github.com/tari-project/tari/issues/7622)) ([0868273](https://github.com/tari-project/tari/commit/086827329e72a1d24ad1f94df7a9b79d19c4474b))
* reduce scanning size ([#7619](https://github.com/tari-project/tari/issues/7619)) ([37a8ced](https://github.com/tari-project/tari/commit/37a8ced5c9a1da71daaac46fcd8aa338a5641c81))


### Bug Fixes

* console wallet address display overrun ([#7607](https://github.com/tari-project/tari/issues/7607)) ([3b93201](https://github.com/tari-project/tari/commit/3b93201077e2a248202d628fee7d0099baab3976))
* grpc re-validation trigger ([#7621](https://github.com/tari-project/tari/issues/7621)) ([3e8afb2](https://github.com/tari-project/tari/commit/3e8afb295b33b00b92d20a61853dc4093f030ff5))
* improve performance by not downloading every block ([#7620](https://github.com/tari-project/tari/issues/7620)) ([8aba8c1](https://github.com/tari-project/tari/commit/8aba8c189bd870aee40e5bc4d1505ef5a5d45b6a))
* wallet  listen address ([#7618](https://github.com/tari-project/tari/issues/7618)) ([71d5806](https://github.com/tari-project/tari/commit/71d5806ffb1090519a34657b556153d1fcb99a99))
* wallet scan ([a896b09](https://github.com/tari-project/tari/commit/a896b09d4aa0556c1ccb7d43d80583808fe4b714))

## [5.2.0-pre.5](https://github.com/tari-project/tari/compare/v5.2.0-pre.4...v5.2.0-pre.5) (2025-11-19)


### ⚠ BREAKING CHANGES

* update hash domain dan->ootle (#7586)

### Features

* add coin selection and spending via bins or buckets ([#7584](https://github.com/tari-project/tari/issues/7584)) ([2ac8910](https://github.com/tari-project/tari/commit/2ac8910152d845c6ab55ad210f4a4e19d1cf8b76))
* make key manager stateless ([#7550](https://github.com/tari-project/tari/issues/7550)) ([d177274](https://github.com/tari-project/tari/commit/d1772745dec8d231b54c689fcaf7470ab5ed455c))


### Bug Fixes

* update hash domain dan->ootle ([#7586](https://github.com/tari-project/tari/issues/7586)) ([823def1](https://github.com/tari-project/tari/commit/823def10116fcd5596da899df8a7a9e8f728c765))
* validation trigger ([#7590](https://github.com/tari-project/tari/issues/7590)) ([c3e101e](https://github.com/tari-project/tari/commit/c3e101e207dd490d2a050d810b45e292cbe45848))

## [5.2.0-pre.4](https://github.com/tari-project/tari/compare/v5.2.0-pre.3...v5.2.0-pre.4) (2025-11-17)


### Features

* add noreadahead to lmdb as config option  ([#7581](https://github.com/tari-project/tari/issues/7581)) ([0d75790](https://github.com/tari-project/tari/commit/0d757902a80866efd2c91e1a96fadd09fa635285))


### Bug Fixes

* utxo retrieval for wallet ([#7587](https://github.com/tari-project/tari/issues/7587)) ([d640c72](https://github.com/tari-project/tari/commit/d640c72afc570213ef4f5e078f49d34b4242ef77))

## [5.2.0-pre.3](https://github.com/tari-project/tari/compare/v5.2.0-pre.2...v5.2.0-pre.3) (2025-11-13)


### ⚠ BREAKING CHANGES

* **sidechain:** adds shard group accumulated data to checkpoint (#7577)

### Features

* add deterministic transaction id ([#7541](https://github.com/tari-project/tari/issues/7541)) ([320e354](https://github.com/tari-project/tari/commit/320e354e858dcb7fb9e71d1a64404f9ebf754064))
* adds ability rescan wallet ([#7580](https://github.com/tari-project/tari/issues/7580)) ([c3e70eb](https://github.com/tari-project/tari/commit/c3e70eb9a2c6e4fba96d1e60e52e018d5cc8f54e))
* increase fee estimate details ([#7579](https://github.com/tari-project/tari/issues/7579)) ([a46929a](https://github.com/tari-project/tari/commit/a46929aa19f9804f090937d34420bbf1c7336916))


### Bug Fixes

* fetch_utxo command ([#7585](https://github.com/tari-project/tari/issues/7585)) ([42aa6ea](https://github.com/tari-project/tari/commit/42aa6ea5a33752e0777b73020a33d03496fbfeff))
* proactive dialler not selecting new peers to dial ([#7536](https://github.com/tari-project/tari/issues/7536)) ([820a97e](https://github.com/tari-project/tari/commit/820a97e5a3f1b6a8c113e07bbce286dec4c63a9c))
* **sidechain:** adds shard group accumulated data to checkpoint ([#7577](https://github.com/tari-project/tari/issues/7577)) ([63e36e6](https://github.com/tari-project/tari/commit/63e36e6308d1ec5ff3f1676a06f87560b423ae4c))

## [5.2.0-pre.2](https://github.com/tari-project/tari/compare/v5.2.0-pre.1...v5.2.0-pre.2) (2025-11-06)


### Features

* expand transport channel errors ([#7564](https://github.com/tari-project/tari/issues/7564)) ([30e822b](https://github.com/tari-project/tari/commit/30e822b8486c97e92e932d10ded4dc10dec4b914))


### Bug Fixes

* http paging ([#7572](https://github.com/tari-project/tari/issues/7572)) ([9f88df4](https://github.com/tari-project/tari/commit/9f88df425d4f5a3c7382f5109c623691a12a5b76))
* validation deadlock ([#7563](https://github.com/tari-project/tari/issues/7563)) ([18b38f8](https://github.com/tari-project/tari/commit/18b38f84766e8b00a75149e4f9b0d7aa92cb6b24))

## [5.2.0-pre.1](https://github.com/tari-project/tari/compare/v5.2.0-pre.0...v5.2.0-pre.1) (2025-10-30)


### Features

* add monitored peers ([#7557](https://github.com/tari-project/tari/issues/7557)) ([b5353b7](https://github.com/tari-project/tari/commit/b5353b7c0bc303f1109231e04df1b4c2efe144b8))
* list all orphan headers ([#7554](https://github.com/tari-project/tari/issues/7554)) ([da158ce](https://github.com/tari-project/tari/commit/da158ce13b1c0a2e6b69a3bbbe050092193c4616))


### Bug Fixes

* broadcast and propagate ([#7553](https://github.com/tari-project/tari/issues/7553)) ([2d41f25](https://github.com/tari-project/tari/commit/2d41f258a9da15508403215d662a827c9760ea0b))
* multi_address_with_stats merging to only retain the newest valid claims in the peer_db ([#7535](https://github.com/tari-project/tari/issues/7535)) ([efd8ae6](https://github.com/tari-project/tari/commit/efd8ae68f54c2c3fe1ba398d58f0372449551681))
* windows test build target link ([#7559](https://github.com/tari-project/tari/issues/7559)) ([4829fdb](https://github.com/tari-project/tari/commit/4829fdbce45bad3c14964612def87d07c7d7130a))

## [5.2.0-pre.0](https://github.com/tari-project/tari/compare/v5.1.0-rc.1...v5.2.0-pre.0) (2025-10-22)


### Features

* custom db timeout for grpc ([#7544](https://github.com/tari-project/tari/issues/7544)) ([9f0438c](https://github.com/tari-project/tari/commit/9f0438cc0877d38549febde6aba1c82ccd5a54bb))
* dynamic cache control ([#7549](https://github.com/tari-project/tari/issues/7549)) ([dfb337d](https://github.com/tari-project/tari/commit/dfb337d443f3678a8eca423a80be87f8aa53b916))
* minor performance improvements for sync calls ([#7548](https://github.com/tari-project/tari/issues/7548)) ([a267a94](https://github.com/tari-project/tari/commit/a267a941a5ef765859dad0bbebdfc0e7677a7f4d))


### Bug Fixes

* bad peer selection when syncing ([#7552](https://github.com/tari-project/tari/issues/7552)) ([6440036](https://github.com/tari-project/tari/commit/6440036d914cc6ab8badf8e5ffe74a2804759d3e))
* change how pagination works on utxo scanning ([#7546](https://github.com/tari-project/tari/issues/7546)) ([19d0cb3](https://github.com/tari-project/tari/commit/19d0cb308581a74e8c277e2bfae76b04dead1de3))
* search utxo command ([#7547](https://github.com/tari-project/tari/issues/7547)) ([4ea8a1a](https://github.com/tari-project/tari/commit/4ea8a1a582424d278344f8e70a0ca3800dd2cf1c))

## [5.1.0-rc.1](https://github.com/tari-project/tari/compare/v5.1.0-rc.0...v5.1.0-rc.1) (2025-10-07)


### ⚠ BREAKING CHANGES

* update softfork date to 29 Oct

### Features

* track ConsensusConstants to detect network changes and notify user ([#7533](https://github.com/tari-project/tari/issues/7533)) ([0062621](https://github.com/tari-project/tari/commit/0062621d87db55374247e7eca3169fc8baf027f8))
* update softfork date to 29 Oct ([b93f8d1](https://github.com/tari-project/tari/commit/b93f8d10575ebca8a52183ff2bf5226eb63ce151))


### Bug Fixes

* edgecase with empty blockchain ([6910478](https://github.com/tari-project/tari/commit/69104782bd45a1be78b9f2a85461f27ad02fc665))

## [5.1.0-pre.4](https://github.com/tari-project/tari/compare/v5.1.0-pre.3...v5.1.0-pre.4) (2025-10-03)


### Features

* allow key manager to work without storage ([#7501](https://github.com/tari-project/tari/issues/7501)) ([9e3cb04](https://github.com/tari-project/tari/commit/9e3cb0421c40ede881dc71d56dc3fd28d16431b5))
* claim burn kernel merkle proof ([#7473](https://github.com/tari-project/tari/issues/7473)) ([3e006b9](https://github.com/tari-project/tari/commit/3e006b9deee18b87997757711d2732e87cd885c9))
* remove tcp public address requirement ([#7529](https://github.com/tari-project/tari/issues/7529)) ([b53b2d6](https://github.com/tari-project/tari/commit/b53b2d6753cabb215af765908ebb0b14cc9038fb))


### Bug Fixes

* add actual fee to memo field ([#7514](https://github.com/tari-project/tari/issues/7514)) ([c1ba951](https://github.com/tari-project/tari/commit/c1ba951a0fb4cc90e581eaa954ad35ce41f70dae))
* payment_id is not preserved for outbound transactions with wallet recovery ([#7532](https://github.com/tari-project/tari/issues/7532)) ([8543ebb](https://github.com/tari-project/tari/commit/8543ebbd9d09e6afdaa92bdd4f6cb3487335fce2))
* update ledger wallet sdk to newer ledger firmware ([#7520](https://github.com/tari-project/tari/issues/7520)) ([40eb380](https://github.com/tari-project/tari/commit/40eb3802705a1a3ec17fd7adad060300f439f774))

## [5.1.0-pre.3](https://github.com/tari-project/tari/compare/v5.1.0-pre.2...v5.1.0-pre.3) (2025-09-26)


### ⚠ BREAKING CHANGES

* c29 difficulty (#7516)

### Bug Fixes

* c29 difficulty ([#7516](https://github.com/tari-project/tari/issues/7516)) ([d5d3081](https://github.com/tari-project/tari/commit/d5d3081343ef8044de051118037f03ba012f86d6))


## [5.1.0-pre.2](https://github.com/tari-project/tari/compare/v5.1.0-pre.1...v5.1.0-pre.2) (2025-09-26)


### Bug Fixes

* handle c29 possible saturation ([#7504](https://github.com/tari-project/tari/issues/7504)) ([a3624e5](https://github.com/tari-project/tari/commit/a3624e55a6b89e3117cd148742d9955dc8519144))
* ledger birthday ([#7508](https://github.com/tari-project/tari/issues/7508)) ([5618c1d](https://github.com/tari-project/tari/commit/5618c1da75d775f2b3425eeffa6c508b76342374))
* remove ban for wrong accumulated difficulty ([ccb41e6](https://github.com/tari-project/tari/commit/ccb41e6c5933073041bc77dbf5f23900e12411a2))


## [5.1.0-pre.1](https://github.com/tari-project/tari/compare/v5.1.0-pre.0...v5.1.0-pre.1) (2025-09-18)


### Bug Fixes

* accumulated data in c29 ([#7507](https://github.com/tari-project/tari/issues/7507)) ([840c6d2](https://github.com/tari-project/tari/commit/840c6d24e02923453ec77dab70073c7d1d9569cc))

## [5.1.0-pre.0](https://github.com/tari-project/tari/compare/v5.0.1...v5.1.0-pre.0) (2025-09-18)


### ⚠ BREAKING CHANGES

* remove comms from wallet (#7432)

### Features

* add http cache config ([#7477](https://github.com/tari-project/tari/issues/7477)) ([ed0e19f](https://github.com/tari-project/tari/commit/ed0e19f76592ceb1676ed814a77b9fb5f9a13fe7))
* add prometheus difficulty gauges for expanded metrics export ([#7472](https://github.com/tari-project/tari/issues/7472)) ([0cb76bf](https://github.com/tari-project/tari/commit/0cb76bf5887ef4900dba1639c1c33cb6e27b9f78))
* add sqlite concurrency and pool hardening ([#7492](https://github.com/tari-project/tari/issues/7492)) ([40974c3](https://github.com/tari-project/tari/commit/40974c303a9bbdebeca0bd753660c21707310e43))
* add timeouts to health check ([#7482](https://github.com/tari-project/tari/issues/7482)) ([a5cb9c0](https://github.com/tari-project/tari/commit/a5cb9c09020c97cfbb4e8052bc5512850f14e16f))
* clear bad blocks on startup ([#7465](https://github.com/tari-project/tari/issues/7465)) ([c4cc8fe](https://github.com/tari-project/tari/commit/c4cc8fe408800cbd394e6c5c994dfa1c33be00a1))
* improve header sync ([#7421](https://github.com/tari-project/tari/issues/7421)) ([6fb8d66](https://github.com/tari-project/tari/commit/6fb8d66c20efe20d9ba71db70213e46332f9e8f5))
* multi recipient support ([#7480](https://github.com/tari-project/tari/issues/7480)) ([18921ca](https://github.com/tari-project/tari/commit/18921ca5b69c33fad9e98550557b61c0ae7930bb))
* performance improvement of wallet output ([#7490](https://github.com/tari-project/tari/issues/7490)) ([84f2961](https://github.com/tari-project/tari/commit/84f296178d432e0aba5218a25d5192b0ee8faa61))
* remove comms from wallet ([#7432](https://github.com/tari-project/tari/issues/7432)) ([cf89f14](https://github.com/tari-project/tari/commit/cf89f147ef8cafbc9e2bf546b1f39e90640ea52d))
* throttle background rebuild tasks ([#7502](https://github.com/tari-project/tari/issues/7502)) ([fe781fb](https://github.com/tari-project/tari/commit/fe781fb3e807ddf02cef10d97dcd94b57892b7de))
* wallet multisignature feature ([#7481](https://github.com/tari-project/tari/issues/7481)) ([ab82dd1](https://github.com/tari-project/tari/commit/ab82dd1f088e82a4f6de7c16856b250d7bae2c8e))


### Bug Fixes

* always cancel transactions ([#7500](https://github.com/tari-project/tari/issues/7500)) ([b54bb67](https://github.com/tari-project/tari/commit/b54bb677ee7fc60dc36a87d5c4b38fb6a03fd8e1))
* ambiguous seedstrap warning log ([#7483](https://github.com/tari-project/tari/issues/7483)) ([72ec64e](https://github.com/tari-project/tari/commit/72ec64e2289750251879ec70b0cab7c6f4aa7bf9))
* correctly scale c29 ([#7503](https://github.com/tari-project/tari/issues/7503)) ([e2b148b](https://github.com/tari-project/tari/commit/e2b148b4ee37682f69d3b299aea054e8afc24bdc))
* discovery syncing regression bug ([#7488](https://github.com/tari-project/tari/issues/7488)) ([38081b2](https://github.com/tari-project/tari/commit/38081b2d33a681158b2a9bd7da520c7f99e5fff6))
* false negative retrieving seed peers in connectivity manager at startup ([#7474](https://github.com/tari-project/tari/issues/7474)) ([36fd93f](https://github.com/tari-project/tari/commit/36fd93f14afb542534dfef88de2002a6928d3fa5))
* filter node identity onion address when running TCP node ([#7486](https://github.com/tari-project/tari/issues/7486)) ([ec0a9f7](https://github.com/tari-project/tari/commit/ec0a9f744afaedea0f5eadccaa5ce16a82cb7d83))
* peer_db null update where none should be written as null ([#7489](https://github.com/tari-project/tari/issues/7489)) ([e07801f](https://github.com/tari-project/tari/commit/e07801febf5968e6362e80b6cccc9096e5e625fc))
* tcp node peers discovery ([#7438](https://github.com/tari-project/tari/issues/7438)) ([b0cfe30](https://github.com/tari-project/tari/commit/b0cfe304d6b5eeceb631cb9979f8d223b4520516))
* update peer database after re-initializing node identity config file ([#7497](https://github.com/tari-project/tari/issues/7497)) ([2cbf6a2](https://github.com/tari-project/tari/commit/2cbf6a2ffd85e3026f7f21df873a0a0a6d9bffb0))
* **wallet:** use minimum value promise in VN reg output ([#7460](https://github.com/tari-project/tari/issues/7460)) ([213a0c5](https://github.com/tari-project/tari/commit/213a0c510457be9eae5a140f2a72fb0dc4d13764))

### [5.0.1](https://github.com/tari-project/tari/compare/v5.0.0...v5.0.1) (2025-09-02)


### Features

* clear bad blocks on startup ([#7465](https://github.com/tari-project/tari/issues/7465)) ([39eb903](https://github.com/tari-project/tari/commit/39eb9030c9eb6d86b1649bc6d2004f597fbc6c27))

## [5.0.0](https://github.com/tari-project/tari/compare/v5.0.0-rc.0...v5.0.0) (2025-09-01)


### Features

* update cuckaroo pow info for grpc methods ([#7443](https://github.com/tari-project/tari/issues/7443)) ([f1a8456](https://github.com/tari-project/tari/commit/f1a8456b415478672d6dfee5e9c0701ff4f89192))


### Bug Fixes

* grpc server not respecting base_node.grpc_enabled flag ([#7456](https://github.com/tari-project/tari/issues/7456)) ([19173e1](https://github.com/tari-project/tari/commit/19173e1ab27917617e19bdb292fe00db8efe0d5a))
* set validator registration value to 1000uT ([#7457](https://github.com/tari-project/tari/issues/7457)) ([f1f702e](https://github.com/tari-project/tari/commit/f1f702ebbefc14a118d47a6c41b988f9ec18c13f))

## [5.0.0-rc.0](https://github.com/tari-project/tari/compare/v5.0.0-pre.8...v5.0.0-rc.0) (2025-08-29)


### Bug Fixes

* ffi build .h file ([#7452](https://github.com/tari-project/tari/issues/7452)) ([e534e12](https://github.com/tari-project/tari/commit/e534e12dda904981b94fc6466a46fd6e892723c9))
* unwrap when sending readiness status ([#7449](https://github.com/tari-project/tari/issues/7449)) ([1d28d2b](https://github.com/tari-project/tari/commit/1d28d2bebb1d8a3f99c49f107e462d4a15ff59a9))

## [5.0.0-pre.8](https://github.com/tari-project/tari/compare/v5.0.0-pre.7...v5.0.0-pre.8) (2025-08-27)


### Features

* cleanup base node and grpc ([#7444](https://github.com/tari-project/tari/issues/7444)) ([6f2a5ec](https://github.com/tari-project/tari/commit/6f2a5ec7f32b9112efd56e6b9fbb231181c1c59b))


### Bug Fixes

* offline signing 0 fees ([#7445](https://github.com/tari-project/tari/issues/7445)) ([2644305](https://github.com/tari-project/tari/commit/264430518e393dc2982aa5f672508ffcd870508b))

## [5.0.0-pre.7](https://github.com/tari-project/tari/compare/v5.0.0-pre.6a...v5.0.0-pre.7) (2025-08-25)


### Features

* remove ledger from ffi builds ([#7441](https://github.com/tari-project/tari/issues/7441)) ([148072d](https://github.com/tari-project/tari/commit/148072dff4aaf42cdc21e125547986f3feed0f07))

## [5.0.0-pre.6](https://github.com/tari-project/tari/compare/v5.0.0-pre.5...v5.0.0-pre.6) (2025-08-25)


### Features

* make key manager backend async ([#7435](https://github.com/tari-project/tari/issues/7435)) ([743939f](https://github.com/tari-project/tari/commit/743939febd0f6cb4142fe01d5562cf26e5c9528b))


### Bug Fixes

* bad merge, add missing c29 constants ([6e5f624](https://github.com/tari-project/tari/commit/6e5f62469ee7defc2bd3ede3446c6b5dee770ae0))

## [5.0.0-pre.5](https://github.com/tari-project/tari/compare/v5.0.0-pre.4...v5.0.0-pre.5) (2025-08-22)


### ⚠ BREAKING CHANGES

* update c29 fork block (#7434)

### Features

* update c29 fork block ([#7434](https://github.com/tari-project/tari/issues/7434)) ([344dde7](https://github.com/tari-project/tari/commit/344dde703fbb06314a39566c425a8f6715810783))


### Bug Fixes

* siphash calcs for c29 ([#7433](https://github.com/tari-project/tari/issues/7433)) ([80e0528](https://github.com/tari-project/tari/commit/80e0528bfecc602132d531af3e0e755a632bd63e))
* tari address serialization ([#7424](https://github.com/tari-project/tari/issues/7424)) ([e5e40ab](https://github.com/tari-project/tari/commit/e5e40abea087053bd1f36b98f512f9cb1050168f))

## [5.0.0-pre.4](https://github.com/tari-project/tari/compare/v5.0.0-pre.3...v5.0.0-pre.4) (2025-08-20)


### ⚠ BREAKING CHANGES

* remove contacts service (#7423)

### Features

* add cli payref search for minotari node ([#7422](https://github.com/tari-project/tari/issues/7422)) ([ca6eb97](https://github.com/tari-project/tari/commit/ca6eb97ffeb71747769b1242a2c6fe400855704d))
* add seed peer exclusion to liveness if other peers are available ([#7418](https://github.com/tari-project/tari/issues/7418)) ([8c6f8b5](https://github.com/tari-project/tari/commit/8c6f8b528b1519c84d08f70288ab48e941f0a3d5))
* remove contacts service ([#7423](https://github.com/tari-project/tari/issues/7423)) ([2f14dda](https://github.com/tari-project/tari/commit/2f14ddaf9254aa56a45c06750b5c71325cf617e9))


### Bug Fixes

* add c29 test parameters ([#7427](https://github.com/tari-project/tari/issues/7427)) ([2faf76d](https://github.com/tari-project/tari/commit/2faf76d6cb6795490f26104ea1a84e59997ddc7c))
* allow network discovery to exit Waiting state on Ready event ([#7417](https://github.com/tari-project/tari/issues/7417)) ([336dc2a](https://github.com/tari-project/tari/commit/336dc2a9957e63fd77622c5218ed34026381c8ea))
* set cuckoo cycle params for esme ([5610dff](https://github.com/tari-project/tari/commit/5610dffb08bb8b0f312e5b0883c65fcd35ad6ae4))

## [5.0.0-pre.3](https://github.com/tari-project/tari/compare/v5.0.0-pre.2...v5.0.0-pre.3) (2025-08-14)


### Bug Fixes

* add missing c29 parsers ([#7414](https://github.com/tari-project/tari/issues/7414)) ([96cf673](https://github.com/tari-project/tari/commit/96cf67352f68090d90bdd6eedfcb01b731722fe8))
* fix esme valid versions ([#7415](https://github.com/tari-project/tari/issues/7415)) ([bfca423](https://github.com/tari-project/tari/commit/bfca423583f8a819d4b1d270d88bdfffac03bf12))

## [5.0.0-pre.2](https://github.com/tari-project/tari/compare/v5.0.0-pre.1...v5.0.0-pre.2) (2025-08-13)


### Bug Fixes

* migration panic ([#7409](https://github.com/tari-project/tari/issues/7409)) ([308e87b](https://github.com/tari-project/tari/commit/308e87baf9f053e927e76e2f827c456a662cf1bd))

## [5.0.0-pre.1](https://github.com/tari-project/tari/compare/v5.0.0-pre.0...v5.0.0-pre.1) (2025-08-13)


### ⚠ BREAKING CHANGES

* add c29 pow algorithm (#7398)

### Features

* add c29 pow algorithm ([#7398](https://github.com/tari-project/tari/issues/7398)) ([86286c7](https://github.com/tari-project/tari/commit/86286c7503829ac92a1e5d60e2d622fadc895f29))
* add migration to verify and fix embedded accumulated difficulty error ([#7387](https://github.com/tari-project/tari/issues/7387)) ([db09620](https://github.com/tari-project/tari/commit/db0962074349872cc4d60a0ff5c97c61a15a0f30))
* add network discovery timeouts ([#7377](https://github.com/tari-project/tari/issues/7377)) ([5a711cc](https://github.com/tari-project/tari/commit/5a711ccf8f982df8133ec461d9b35450c1b31a54))
* add seed peer exclusion to network discovery ([#7395](https://github.com/tari-project/tari/issues/7395)) ([2a2563a](https://github.com/tari-project/tari/commit/2a2563acc1a960fc316edd5c0f93b33c7dc25f6d))
* add seed peer exclusion to the proactive dialer ([#7396](https://github.com/tari-project/tari/issues/7396)) ([6ed21d9](https://github.com/tari-project/tari/commit/6ed21d933df9ac0810aa9b9987a59621925674a1))
* enhance wallet connectivity monitoring ([#7372](https://github.com/tari-project/tari/issues/7372)) ([bb0b2fa](https://github.com/tari-project/tari/commit/bb0b2fa951c7df28775455b8d088082879d44839))
* extend cancel transaction wallet grpc call to also cancel pending one sided transactions ([#7384](https://github.com/tari-project/tari/issues/7384)) ([e955456](https://github.com/tari-project/tari/commit/e955456138ab7724f983af1ba1a1fd8e5dd25e78))
* improve scanning performance ([#7371](https://github.com/tari-project/tari/issues/7371)) ([8809224](https://github.com/tari-project/tari/commit/8809224b689325a45fe0c645517a74ab71695e85))
* only update state if changed ([#7362](https://github.com/tari-project/tari/issues/7362)) ([e55ec08](https://github.com/tari-project/tari/commit/e55ec08bea5bb114ab3e3838097cdb689bf6ac32))
* prevent sync peers sending local addresses ([#7359](https://github.com/tari-project/tari/issues/7359)) ([eb87fc2](https://github.com/tari-project/tari/commit/eb87fc2171db872db2609bb5b97e975316c4804a))
* refresh the peer_db ([#7382](https://github.com/tari-project/tari/issues/7382)) ([fb29b4d](https://github.com/tari-project/tari/commit/fb29b4d0323af861866e4da81369062a7c299217))
* remove index tracking from commitment mask index ([#7373](https://github.com/tari-project/tari/issues/7373)) ([5c4757c](https://github.com/tari-project/tari/commit/5c4757c96d9679cfde36ba6507d129eb9dc1ae68))


### Bug Fixes

* ci integration tests workflow ([#7389](https://github.com/tari-project/tari/issues/7389)) ([b27dab3](https://github.com/tari-project/tari/commit/b27dab3a73e2c89bd90e765d23e1361244149781))
* corruption of peer db when updating peers ([#7374](https://github.com/tari-project/tari/issues/7374)) ([d6d9287](https://github.com/tari-project/tari/commit/d6d9287a11453e1472f5b5ab6ec2a709ceddeb43))
* memo naming from payment_id ([#7385](https://github.com/tari-project/tari/issues/7385)) ([d219520](https://github.com/tari-project/tari/commit/d219520b4835f3c926eef730881bf273a634ba81))
* pagination for all completed transactions gRPC method ([#7366](https://github.com/tari-project/tari/issues/7366)) ([8b3bb29](https://github.com/tari-project/tari/commit/8b3bb29aaf4a9d50b430b534fbd29e9732a85652))
* transaction cancellation ([#7402](https://github.com/tari-project/tari/issues/7402)) ([c1bb4c4](https://github.com/tari-project/tari/commit/c1bb4c421c2628f5d8f4a3f302fd2fc673427de4))

### [5.0.0-pre.0](https://github.com/tari-project/tari/compare/v4.10.0-pre.0...v5.0.0-pre.0) (2025-07-23)

### ⚠ BREAKING CHANGES

Wallet config has changed. It needs to be recreated or all instances of `custom_base_node` must be removed

### Features

* remove old custom base node settings and update config ([#7353](https://github.com/tari-project/tari/issues/7353)) ([5a6d323](https://github.com/tari-project/tari/commit/5a6d32344c2d728e692741d8cc2aac6be73405c4))


### Bug Fixes

* add dns opts to system dns ([#7355](https://github.com/tari-project/tari/issues/7355)) ([ee171e1](https://github.com/tari-project/tari/commit/ee171e1b5c9cbc4b8f0463153a5dfb5038ca7b61))
* prevent duplicate block insert ([#7357](https://github.com/tari-project/tari/issues/7357)) ([97d10d0](https://github.com/tari-project/tari/commit/97d10d001fbcc4fe23873521605b41b2b93b3c07))

## [4.10.0-pre.0](https://github.com/tari-project/tari/compare/v4.9.1-pre.0...v4.10.0-pre.0) (2025-07-18)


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

### [4.9.1-pre.0](https://github.com/tari-project/tari/compare/v4.9.0-pre.2...v4.9.1-pre.0) (2025-07-16)


### Features

* add transport dial timeout ([#7312](https://github.com/tari-project/tari/issues/7312)) ([0ab5252](https://github.com/tari-project/tari/commit/0ab52522c85fd35b5ccaf17f9a99611d340c77f3))
* enable caching of http requests ([#7325](https://github.com/tari-project/tari/issues/7325)) ([db97351](https://github.com/tari-project/tari/commit/db973514ddd55475e8091e1e14abaec65b500b04))
* replace by fee and user pay for fee commands ([#7284](https://github.com/tari-project/tari/issues/7284)) ([a877048](https://github.com/tari-project/tari/commit/a877048936562b305429d477a8deda0369cb85c6))
* update search-utxo with payref info ([#7319](https://github.com/tari-project/tari/issues/7319)) ([24ae263](https://github.com/tari-project/tari/commit/24ae263755ca60929d0df13150754e0d9b05e3bf))


### Bug Fixes

* blocking main tokio thread when reading last latency ([#7320](https://github.com/tari-project/tari/issues/7320)) ([4b8745e](https://github.com/tari-project/tari/commit/4b8745ed5a671227281b2ef0dff7dab4feef22b5))
* http wallet json_rpc route size limit ([#7324](https://github.com/tari-project/tari/issues/7324)) ([5dcaccd](https://github.com/tari-project/tari/commit/5dcaccdea535a06f89412cc69194844e44b11ff1))

## [4.9.0-pre.2](https://github.com/tari-project/tari/compare/v4.9.0-pre.1...v4.9.0-pre.2) (2025-07-14)


### Features

* add concurrency when contacting seed peers while performing seed strap ([#7294](https://github.com/tari-project/tari/issues/7294)) ([453ebb6](https://github.com/tari-project/tari/commit/453ebb691c9b64877c1325d049e628cb6517f11d))
* add minotari_utils ([#7157](https://github.com/tari-project/tari/issues/7157)) ([1ffeef7](https://github.com/tari-project/tari/commit/1ffeef769c41c5f73cdc8b7ce0ca8a5cea3d4f72))
* message signing exposed via gRPC ([#7299](https://github.com/tari-project/tari/issues/7299)) ([2493ee3](https://github.com/tari-project/tari/commit/2493ee36ff7b3577901ff81d0e52d66e1369edb9))
* modify soft disconnect criteria ([#7307](https://github.com/tari-project/tari/issues/7307)) ([35b5db7](https://github.com/tari-project/tari/commit/35b5db767c893f860a8ebc661526227c8299b9b1))


### Bug Fixes

* dont start second utxo scanner for recovery ([#7298](https://github.com/tari-project/tari/issues/7298)) ([32dbe08](https://github.com/tari-project/tari/commit/32dbe082b2c23d50b48886f89ec03508d1a5385e))
* freebsd build process failure ([#7302](https://github.com/tari-project/tari/issues/7302)) ([e3891f1](https://github.com/tari-project/tari/commit/e3891f1c1b5226b8f9b8d81991031f55b5aef21d))
* increase http server limit ([#7314](https://github.com/tari-project/tari/issues/7314)) ([433942a](https://github.com/tari-project/tari/commit/433942ae40b22adfe5b7381bc2debf2020495479))
* scanned height tracking ([#7301](https://github.com/tari-project/tari/issues/7301)) ([e0cc004](https://github.com/tari-project/tari/commit/e0cc004acc24ad58706bf5ad89b6f2b1460e3374))
* seed peers being disconnected while seedstrap is in progress ([#7303](https://github.com/tari-project/tari/issues/7303)) ([ea52f7f](https://github.com/tari-project/tari/commit/ea52f7f97309e6206e09d9eecee460f07de030aa))
* view wallet scan height ([#7313](https://github.com/tari-project/tari/issues/7313)) ([adbfcef](https://github.com/tari-project/tari/commit/adbfcef2858ad7e1d21001ecf7ae75331ef3c3a2))
* wallet sync command ([#7305](https://github.com/tari-project/tari/issues/7305)) ([081969a](https://github.com/tari-project/tari/commit/081969a339cb2b79695f094eae38baf6fc320910))

## [4.9.0-pre.0](https://github.com/tari-project/tari/compare/v4.8.0-pre.0...v4.9.0-pre.0) (2025-07-07)


### ⚠ BREAKING CHANGES

* full http wallet refactor (#7215)

### Features

* full http wallet refactor ([#7215](https://github.com/tari-project/tari/issues/7215)) ([482a70e](https://github.com/tari-project/tari/commit/482a70e41cf06d7c2e09014a90f9f39510c0d807))

## [4.8.0-pre.0](https://github.com/tari-project/tari/compare/v4.7.0-pre.0...v4.8.0-pre.0) (2025-07-07)


### ⚠ BREAKING CHANGES

* expand gRPC readiness status to contain current processed block info (#7262)
* payref migration and indexes, add grpc query via output hash (#7266)
* improve grpc token supply (#7261)
* Adds upper bound to sha3x difficulty for esmeralda
* Enabled use of RxT also in esmeralda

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

### [4.7.0-pre.0](https://github.com/tari-project/tari/compare/v4.6.2-pre.0...v4.7.0-pre.0) (2025-06-26)


### Features

* offline signing ([#7122](https://github.com/tari-project/tari/issues/7122)) ([86539c8](https://github.com/tari-project/tari/commit/86539c858cd452a3194267f97c34f2a2324d9659))


### Bug Fixes

* get_all_completed_transactions limit issues ([#7267](https://github.com/tari-project/tari/issues/7267)) ([da3f82d](https://github.com/tari-project/tari/commit/da3f82db3108357adb34bcacaf240be9bf9a8bbd))
* ledger builds ([#7260](https://github.com/tari-project/tari/issues/7260)) ([d3676ef](https://github.com/tari-project/tari/commit/d3676ef8a921c50968bc57bbfded8c77e072c565))

### [4.6.2-pre.0](https://github.com/tari-project/tari/compare/v4.6.1-pre.0...v4.6.2-pre.0) (2025-06-24)


### Bug Fixes

* remove long timeout in interactive_tx till tx is persisted into db ([#7252](https://github.com/tari-project/tari/issues/7252)) ([3a78aba](https://github.com/tari-project/tari/commit/3a78aba2a5ed8c764525687ede683cc726ac880a))

### [4.6.1-pre.0](https://github.com/tari-project/tari/compare/v4.6.0-pre.0...v4.6.1-pre.0) (2025-06-23)


### Features

* readiness status during initialization ([#7240](https://github.com/tari-project/tari/issues/7240)) ([078cad8](https://github.com/tari-project/tari/commit/078cad82efab14e79df411fa00c350b909402bda))


### Bug Fixes

* database cannot resize on jmt write ([#7244](https://github.com/tari-project/tari/issues/7244)) ([1df5cfe](https://github.com/tari-project/tari/commit/1df5cfeb91472cac482169b2e18605b540242845))
* minotari_merge_mining_proxy returns Tari block hash even if submit_to_origin is disabled ([#7242](https://github.com/tari-project/tari/issues/7242)) ([d21f99c](https://github.com/tari-project/tari/commit/d21f99ce982b534b976f08c0808bd59c6d3aff54))

## [4.6.0-pre.0](https://github.com/tari-project/tari/compare/v4.5.0-pre.0...v4.6.0-pre.0) (2025-06-20)


### Features

* add gprc methods to get fees ([#7235](https://github.com/tari-project/tari/issues/7235)) ([83969f3](https://github.com/tari-project/tari/commit/83969f3a46f92fe6cab59b0ae035a34dc8a46853))
* limit txs searches ([#7236](https://github.com/tari-project/tari/issues/7236)) ([6c6f47f](https://github.com/tari-project/tari/commit/6c6f47f2d2da250e077c8c88722ad6148b166e00))


### Bug Fixes

* grpc interactive transaction transfer ([#7234](https://github.com/tari-project/tari/issues/7234)) ([15471bc](https://github.com/tari-project/tari/commit/15471bc981be9f3c5493e747aaf32f2600ce665d))
* imported transaction directions ([#7233](https://github.com/tari-project/tari/issues/7233)) ([5de7d7d](https://github.com/tari-project/tari/commit/5de7d7dcfc4c28677a673938097f14989db55b48))
* peer dialling ([#7218](https://github.com/tari-project/tari/issues/7218)) ([5a2b934](https://github.com/tari-project/tari/commit/5a2b934cd5c886dd495edc296adff4c4bd6476d2))

## [4.5.0-pre.0](https://github.com/tari-project/tari/compare/v4.4.1-pre.0...v4.5.0-pre.0) (2025-06-18)


### ⚠ BREAKING CHANGES

* ensure payref persists during recovery (#7225)

### Features

* add payref to grpc outputs ([#7216](https://github.com/tari-project/tari/issues/7216)) ([0e322e1](https://github.com/tari-project/tari/commit/0e322e1f160811a676f64e784ede7983abcddcca))
* ensure payref persists during recovery ([#7225](https://github.com/tari-project/tari/issues/7225)) ([2737a14](https://github.com/tari-project/tari/commit/2737a1404753cb416400a76e122f4839a7625dda))
* integrated address support for Ledger ([#7198](https://github.com/tari-project/tari/issues/7198)) ([7ab0cd5](https://github.com/tari-project/tari/commit/7ab0cd5f2e440a4d42b5385d544f85253c805339))


### Bug Fixes

* fix scanner service when connectivity offline ([#7223](https://github.com/tari-project/tari/issues/7223)) ([e0ab8d1](https://github.com/tari-project/tari/commit/e0ab8d15df31520e1723d0000f555470d745a333))

### [4.1.1-pre.0](https://github.com/tari-project/tari/compare/v4.4.0-pre.0...v4.1.1-pre.0) (2025-06-12)


### ⚠ BREAKING CHANGES

* update grpc supply query (#7137)

### Features

* improve wallet balance checks from external clients ([#7207](https://github.com/tari-project/tari/issues/7207)) ([58c3e41](https://github.com/tari-project/tari/commit/58c3e41f7b6cb71406a65a063a1f79f8ca50f94b))
* update grpc supply query ([#7137](https://github.com/tari-project/tari/issues/7137)) ([4ce3977](https://github.com/tari-project/tari/commit/4ce39778950560b70af4ff67db8695a8f76a5d19))


### Bug Fixes

* add filtering flag back ([#7208](https://github.com/tari-project/tari/issues/7208)) ([5c1923f](https://github.com/tari-project/tari/commit/5c1923fff0eee745d18aa87833597791cbf8de1f))
* migration can now correctly resume after stopping ([#7210](https://github.com/tari-project/tari/issues/7210)) ([d268f2b](https://github.com/tari-project/tari/commit/d268f2b7c98e510d400a9195f8ef6b51bc0945be))
* only revalidated rejected transactions on startup ([#7209](https://github.com/tari-project/tari/issues/7209)) ([65af015](https://github.com/tari-project/tari/commit/65af015d4cccea527e73452c2c973223ac2aad1e))

## [4.4.0-pre.0](https://github.com/tari-project/tari/compare/v4.3.1-pre.0...v4.4.0-pre.0) (2025-06-11)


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

### [4.3.1-pre.0](https://github.com/tari-project/tari/compare/v4.3.0-pre.0...v4.3.1-pre.0) (2025-06-03)


### Bug Fixes

* fixed the wallet ffi ([#7174](https://github.com/tari-project/tari/issues/7174)) ([7bd4ff7](https://github.com/tari-project/tari/commit/7bd4ff7bfebe14fca0e239f052d39c8ff6a874b0))
* unban peers when their ban expires ([#7177](https://github.com/tari-project/tari/issues/7177)) ([4965ff0](https://github.com/tari-project/tari/commit/4965ff0558f8f7d8b87530209a97dba03b950684))

## [4.3.0-pre.0](https://github.com/tari-project/tari/compare/v4.2.0-pre.0...v4.3.0-pre.0) (2025-06-03)


### Features

* disable default dht discovery forwarding ([#7128](https://github.com/tari-project/tari/issues/7128)) ([b6894ff](https://github.com/tari-project/tari/commit/b6894ff3900a75f7fb7f074a54f9fad2de171ba4))
* get_all_completed_transactions bitflag status filtering ([#7161](https://github.com/tari-project/tari/issues/7161)) ([7248e18](https://github.com/tari-project/tari/commit/7248e18a3fe9b24c2acfb62afd6b98995d3a02b8))


### Bug Fixes

* don't ban peers for invalid peer data ([#7170](https://github.com/tari-project/tari/issues/7170)) ([7049ab0](https://github.com/tari-project/tari/commit/7049ab0389857258052537de720ab827247bb836))
* the statemachine ([#7169](https://github.com/tari-project/tari/issues/7169)) ([ca6a03e](https://github.com/tari-project/tari/commit/ca6a03e6fca35e2575a6df4a6780eaacce0bc374))

## [4.2.0-pre.0](https://github.com/tari-project/tari/compare/v4.1.0-pre.0...v4.2.0-pre.0) (2025-06-03)


### ⚠ BREAKING CHANGES

* update target time (#7141)

### Bug Fixes

* add migration code ([#7153](https://github.com/tari-project/tari/issues/7153)) ([41add9f](https://github.com/tari-project/tari/commit/41add9fe30e1c0d80e93197944a86446bcb966b7))
* update target time ([#7141](https://github.com/tari-project/tari/issues/7141)) ([f29829f](https://github.com/tari-project/tari/commit/f29829fbace9cfcd7371bbfc20c6419a7a46a28d))

## [4.1.0-pre.0](https://github.com/tari-project/tari/compare/v4.0.0-pre.0...v4.1.0-pre.0) (2025-05-30)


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

## [4.0.0-pre.0](https://github.com/tari-project/tari/compare/v3.0.2-pre.0...v4.0.0-pre.0) (2025-05-26)


### Features

* change consensus to be 33%,33%,33% pow ([9e121b0](https://github.com/tari-project/tari/commit/9e121b021d0c3149db45ab72428978a279d23240))

### [3.0.2-pre.0](https://github.com/tari-project/tari/compare/v3.0.1-pre.0...v3.0.2-pre.0) (2025-05-23)


### Bug Fixes

* return min results ([#7098](https://github.com/tari-project/tari/issues/7098)) ([d5ec945](https://github.com/tari-project/tari/commit/d5ec9459f884ecada424589b1552dfd5422f8aa5))

### [3.0.2-pre.0](https://github.com/tari-project/tari/compare/v3.0.1-pre.0...v3.0.2-pre.0) (2025-05-23)


### Bug Fixes

* return min results ([#7098](https://github.com/tari-project/tari/issues/7098)) ([d5ec945](https://github.com/tari-project/tari/commit/d5ec9459f884ecada424589b1552dfd5422f8aa5))

### [3.0.1-pre.0](https://github.com/tari-project/tari/compare/v3.0.0-pre.3...v3.0.1-pre.0) (2025-05-23)


### ⚠ BREAKING CHANGES

* sync (#7088)

### Bug Fixes
[
* sync ([#7088](https://github.com/tari-project/tari/issues/7088)) ([b268384](https://github.com/tari-project/tari/commit/b2683849b4d6f631b5b7efb3b66cd75b7526c119))]()

## [3.0.0-pre.3](https://github.com/tari-project/tari/compare/v3.0.0-pre.2...v3.0.0-pre.3) (2025-05-22)


### ⚠ BREAKING CHANGES

* vm calc height (#7082)

### Features

* add GetBlockHeightTransactions grpc method ([#7081](https://github.com/tari-project/tari/issues/7081)) ([d8fa8f3](https://github.com/tari-project/tari/commit/d8fa8f3d9ae11a8a2c3189a5022db816a8d68b1e))
* expose user payment id ([#7077](https://github.com/tari-project/tari/issues/7077)) ([e7bb008](https://github.com/tari-project/tari/commit/e7bb008e7f0e35778c8fc5712cf99bfc32ddf33f))
* import transactions via grpc ([#7078](https://github.com/tari-project/tari/issues/7078)) ([12db85d](https://github.com/tari-project/tari/commit/12db85da0541a1d8bc0301001aac3fc515e14247))
* vm calc height ([#7082](https://github.com/tari-project/tari/issues/7082)) ([c7bec97](https://github.com/tari-project/tari/commit/c7bec97f3d5e217f03db6969898c5bfa9110e7cd))

## [3.0.0-pre.3](https://github.com/tari-project/tari/compare/v3.0.0-pre.2...v3.0.0-pre.3) (2025-05-22)


### ⚠ BREAKING CHANGES

* vm calc height (#7082)

### Features

* expose user payment id ([#7077](https://github.com/tari-project/tari/issues/7077)) ([e7bb008](https://github.com/tari-project/tari/commit/e7bb008e7f0e35778c8fc5712cf99bfc32ddf33f))
* import transactions via grpc ([#7078](https://github.com/tari-project/tari/issues/7078)) ([12db85d](https://github.com/tari-project/tari/commit/12db85da0541a1d8bc0301001aac3fc515e14247))
* vm calc height ([#7082](https://github.com/tari-project/tari/issues/7082)) ([c7bec97](https://github.com/tari-project/tari/commit/c7bec97f3d5e217f03db6969898c5bfa9110e7cd))

## [3.0.0-pre.2](https://github.com/tari-project/tari/compare/v3.0.0-pre.1...v3.0.0-pre.2) (2025-05-21)

### Bug Fixes

* fix bad fix in node estimate hash rate

## [3.0.0-pre.1](https://github.com/tari-project/tari/compare/v3.0.0-pre.0...v3.0.0-pre.1) (2025-05-21)


### Bug Fixes

* base node panic ([#7074](https://github.com/tari-project/tari/issues/7074)) ([c64b79a](https://github.com/tari-project/tari/commit/c64b79aec0b694f22573607f6304e559fdf39b34))

## [3.0.0-pre.0](https://github.com/tari-project/tari/compare/v2.1.1-pre.0...v3.0.0-pre.0) (2025-05-20)


### ⚠ BREAKING CHANGES

* allow nextnet to mine randomxT (#7070)
* make tari randomx pow compatible with xmrig (#7069)
* add second tari only randomx mining (#7057)

### Features

* add second tari only randomx mining ([#7057](https://github.com/tari-project/tari/issues/7057)) ([f593638](https://github.com/tari-project/tari/commit/f5936380e9ba4e7e76b83e365c65eb02fbfcb730))
* add spendable supply grpc query ([#7055](https://github.com/tari-project/tari/issues/7055)) ([8901bcb](https://github.com/tari-project/tari/commit/8901bcbbbbfc50c392ba3c11462c9e2f350f37af))
* allow nextnet to mine randomxT ([#7070](https://github.com/tari-project/tari/issues/7070)) ([3152af2](https://github.com/tari-project/tari/commit/3152af2cdba9c52fe2c746a736c1d0ea5c67c02b))
* improve listening error propagation ([#7050](https://github.com/tari-project/tari/issues/7050)) ([894d70a](https://github.com/tari-project/tari/commit/894d70a71a6c37067d73cc2a5c944a0d1ab35a15))
* make tari randomx pow compatible with xmrig ([#7069](https://github.com/tari-project/tari/issues/7069)) ([e82e5ff](https://github.com/tari-project/tari/commit/e82e5ffa6948fa6b3efe0d56900f5ae61b503a0c))
* print out errors better ([#7053](https://github.com/tari-project/tari/issues/7053)) ([5127a3d](https://github.com/tari-project/tari/commit/5127a3db295ccf67a81261af0b8f4fb8b1c5b8f9))


### Bug Fixes

* duplicate tx when importing completed tx ([#7064](https://github.com/tari-project/tari/issues/7064)) ([0c9d7f6](https://github.com/tari-project/tari/commit/0c9d7f6797c499c6ed2304b2b342f704b7d1ac86))
* only wait for 5 seconds in waiting state ([51ada84](https://github.com/tari-project/tari/commit/51ada84068284858ceca5c3f062920e2266958d2))
* transaction error display ([#7065](https://github.com/tari-project/tari/issues/7065)) ([9279f2a](https://github.com/tari-project/tari/commit/9279f2a2c04f95a8f6f771785dbc724052f36cb3))
* wallet sender details from sent transaction ([#7066](https://github.com/tari-project/tari/issues/7066)) ([8f38071](https://github.com/tari-project/tari/commit/8f38071d62b9120aee429177f121eb159da3fa3d))

### [2.1.1-pre.0](https://github.com/tari-project/tari/compare/v2.1.0-pre.1...v2.1.1-pre.0) (2025-05-09)

### Bug Fixes

* Revert connection pool cycling

## [2.1.0-pre.0](https://github.com/tari-project/tari/compare/v2.0.1-pre.0...v2.1.0-pre.0) (2025-05-09)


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

### [2.0.1-pre.0](///compare/v2.0.0-pre.0...v2.0.1-pre.0) (2025-05-06)

* first github repo release

## [2.0.0-pre.0](///compare/v1.16.1-pre.0...v2.0.0-pre.0) (2025-05-06)


### ⚠ BREAKING CHANGES

* set tonic msg limits (#7016)

### Features

* adjust consensus ([#7017](undefined/undefined/undefined/issues/7017)) 389d08c
* block seed words extraction from view only wallets ([#7022](undefined/undefined/undefined/issues/7022)) 510f6be
* manual dns ([#7020](undefined/undefined/undefined/issues/7020)) 7653316
* move comms channels to unbounded ([#7010](undefined/undefined/undefined/issues/7010)) 4292a08
* set tonic msg limits ([#7016](undefined/undefined/undefined/issues/7016)) 4081e63
* Windows Build Instructions Revision ([#6734](undefined/undefined/undefined/issues/6734)) 624c4b2


### Bug Fixes

* add back removed keyword 7f7bad4
* fix test ([#7012](undefined/undefined/undefined/issues/7012)) 7fcd5f8
* remove block cache ([#7023](undefined/undefined/undefined/issues/7023)) b1d7a6d
* **tari-pulse:** dns for mainner checkpoints ([#7019](undefined/undefined/undefined/issues/7019)) ccf0d94

### [1.16.1-pre.0](https://github.com/tari-project/tari/compare/v1.16.0-pre.0...v1.16.1-pre.0) (2025-04-30)


### Features

* add double spend check ([#7001](https://github.com/tari-project/tari/issues/7001)) ([ffeeea9](https://github.com/tari-project/tari/commit/ffeeea9269b4f683771a45252c172fde6ccfb6fb))
* add min peer version option ([#7006](https://github.com/tari-project/tari/issues/7006)) ([1455029](https://github.com/tari-project/tari/commit/1455029065ce710a9896e60af01c2e5e1d266455))
* **dns:** update tari pulse DNS for esmeralda ([#7004](https://github.com/tari-project/tari/issues/7004)) ([3687b23](https://github.com/tari-project/tari/commit/3687b23f39e17dd107fb431d9c4a8791cd339fab))


### Bug Fixes

* fix grpc address format ([#7000](https://github.com/tari-project/tari/issues/7000)) ([bb5ceed](https://github.com/tari-project/tari/commit/bb5ceed0de9daac54827402a97ce07ad8084ff15))
* payment id tari address usage ([#7002](https://github.com/tari-project/tari/issues/7002)) ([2e4fdb5](https://github.com/tari-project/tari/commit/2e4fdb50a095ab283cc9ffb4dfd7945f28c0b1d2))

## [1.16.0-pre.0](https://github.com/tari-project/tari/compare/v1.15.0-pre.0...v1.16.0-pre.0) (2025-04-29)


### ⚠ BREAKING CHANGES

* replace SMT with jellyfish merkle tree (#6991)

### Features

* add option to do search via payment id ([#6993](https://github.com/tari-project/tari/issues/6993)) ([cf43bf7](https://github.com/tari-project/tari/commit/cf43bf7098c6ab389124da662db313845d24b3f5))
* change wallet birthday offset ([#6992](https://github.com/tari-project/tari/issues/6992)) ([15a78c6](https://github.com/tari-project/tari/commit/15a78c6f7e57fb1a4c766c206769610c10a6f04e))
* create new payment_id enabled address format ([#6997](https://github.com/tari-project/tari/issues/6997)) ([f947b6b](https://github.com/tari-project/tari/commit/f947b6b7fb5540c48fcb65e743c287af18878ded))
* **doc:** gRPC document explaining some basic calls ([#6988](https://github.com/tari-project/tari/issues/6988)) ([c6b2ed7](https://github.com/tari-project/tari/commit/c6b2ed7be399c2bb4f383e90368a97d59f1db552))
* **grpc:** return best block height from synced node ([#6984](https://github.com/tari-project/tari/issues/6984)) ([22331c7](https://github.com/tari-project/tari/commit/22331c7f216dc32c57724ee7272c5116fd0e3648))
* replace SMT with jellyfish merkle tree ([#6991](https://github.com/tari-project/tari/issues/6991)) ([b5df32f](https://github.com/tari-project/tari/commit/b5df32ffbf77700e8a5c68878240cebcbd683f37))


### Bug Fixes

* address CR issues in PR [#6988](https://github.com/tari-project/tari/issues/6988) ([#6989](https://github.com/tari-project/tari/issues/6989)) ([693cd7a](https://github.com/tari-project/tari/commit/693cd7ab56deddcd089cfbc4b4128af8e94e9786))
* **dns:** switch from relative to absolute DNS record for checkpoints ([#6987](https://github.com/tari-project/tari/issues/6987)) ([baae842](https://github.com/tari-project/tari/commit/baae842913f7c387ca00e060d6bea315de8c67a1))
* revert listening is_synced fix ([2f742a1](https://github.com/tari-project/tari/commit/2f742a1b115592c34f4f97f2fe014f2f409d8c44))

## [1.15.0-pre.0](https://github.com/tari-project/tari/compare/v1.14.1-pre.0...v1.15.0-pre.0) (2025-04-23)


### ⚠ BREAKING CHANGES

* payment id (#6974)
* median timestamp check (#6879)
* network reset

### Bug Fixes

* median timestamp check ([#6879](https://github.com/tari-project/tari/issues/6879)) ([0829724](https://github.com/tari-project/tari/commit/08297241437948bc8e4f071feeccc6f83188a9d5))
* payment id ([#6974](https://github.com/tari-project/tari/issues/6974)) ([94cb43f](https://github.com/tari-project/tari/commit/94cb43f2c08366fe20252d31110a8d50225c1ed6))

### [1.14.1-pre.0](https://github.com/tari-project/tari/compare/v1.14.0-pre.0...v1.14.1-pre.0) (2025-04-22)


### Features

* add getCompleteAddress to GRPC ([#6969](https://github.com/tari-project/tari/issues/6969)) ([aa0ce64](https://github.com/tari-project/tari/commit/aa0ce646d92d17ae65301c617d88f03df541dc98))
* add optional birthday ([#6975](https://github.com/tari-project/tari/issues/6975)) ([264f646](https://github.com/tari-project/tari/commit/264f64639b7ac7bf436043aa21d696064d5fb246))


### Bug Fixes

* add timeout for DNS failures ([#6972](https://github.com/tari-project/tari/issues/6972)) ([6dfff45](https://github.com/tari-project/tari/commit/6dfff455452206435488040cc97ff22bd91ef6a6))
* add timeout to dns check ([#6977](https://github.com/tari-project/tari/issues/6977)) ([18b6193](https://github.com/tari-project/tari/commit/18b619392f1229f43723051384ae79664592dd3b))
* don't recalc smt on height change ([#6973](https://github.com/tari-project/tari/issues/6973)) ([08fb189](https://github.com/tari-project/tari/commit/08fb189757539e759c5dfdab598eb78fd2811619))
* force coinbase fee = 0 ([#6954](https://github.com/tari-project/tari/issues/6954)) ([db1719a](https://github.com/tari-project/tari/commit/db1719a7d5d78c3faddab182f5c445d991172168))

### [1.14.0-pre.0](https://github.com/tari-project/tari/compare/v1.13.4-pre.0...v1.14.0-pre.0) (2025-04-17)


### ⚠ BREAKING CHANGES

* limit randomx key size (#6958)

### Features

*  peer health check ([#6951](https://github.com/tari-project/tari/issues/6951)) ([484ce45](https://github.com/tari-project/tari/commit/484ce45d51d8931c26f921d2f1818793e3d9bef0))
* add dhat profiling feature ([#6929](https://github.com/tari-project/tari/issues/6929)) ([609f07d](https://github.com/tari-project/tari/commit/609f07d82767ed3aaad6e09e06873a25a2dce437))
* increase pipeline concurrency ([#6952](https://github.com/tari-project/tari/issues/6952)) ([1b77152](https://github.com/tari-project/tari/commit/1b77152784c56bdc6eccd1e26a1c4cccf6484960))
* reduce default wallet bans ([#6959](https://github.com/tari-project/tari/issues/6959)) ([258560e](https://github.com/tari-project/tari/commit/258560e1348cc622cc498b26798bb199d2b8f834))


### Bug Fixes

* **dns:** off by one error when reading TXT record ([#6965](https://github.com/tari-project/tari/issues/6965)) ([3e0cec1](https://github.com/tari-project/tari/commit/3e0cec11dd8f3c2bef2088ab87c87ff8966925ee))
* fix crossterm compile for windows ([#6949](https://github.com/tari-project/tari/issues/6949)) ([2a8ea56](https://github.com/tari-project/tari/commit/2a8ea56e6da3ff5e8fdf05e7f3baa98293e7a4ac))
* limit randomx key size ([#6958](https://github.com/tari-project/tari/issues/6958)) ([f1664f5](https://github.com/tari-project/tari/commit/f1664f5c4b47ab7b3b589f821492f0301b5d9b3b))
* wait until higher than initial_sync_load_peers before marking up-to-date ([#6960](https://github.com/tari-project/tari/issues/6960)) ([6b64b85](https://github.com/tari-project/tari/commit/6b64b855b677e4e1ed3cb970babf794fdc27433c)), closes [#21999](https://github.com/tari-project/tari/issues/21999) [#25927](https://github.com/tari-project/tari/issues/25927) [#25927](https://github.com/tari-project/tari/issues/25927) [#25927](https://github.com/tari-project/tari/issues/25927)

### [1.13.4-pre.0](https://github.com/tari-project/tari/compare/v1.13.3-pre.0...v1.13.4-pre.0) (2025-04-14)


### ⚠ BREAKING CHANGES

* remove saf (#6936)

### Features

* change default random/dht split ([#6946](https://github.com/tari-project/tari/issues/6946)) ([37da7f6](https://github.com/tari-project/tari/commit/37da7f65389117ebc403fd82bf1d5c372304bbef))
* delete stale peers for the peer database ([#6924](https://github.com/tari-project/tari/issues/6924)) ([9a475f3](https://github.com/tari-project/tari/commit/9a475f3812ec4daefa3ff03f5f81b4f5c298f94a))
* handle outbound pipeline interlock due to connection cleanup ([#6921](https://github.com/tari-project/tari/issues/6921)) ([d9620b0](https://github.com/tari-project/tari/commit/d9620b0da59721c0d42baac0e9c5b4a8b5f15cf8))
* remove dht sql db connection ([#6943](https://github.com/tari-project/tari/issues/6943)) ([ee7c680](https://github.com/tari-project/tari/commit/ee7c680bca6c7fa02ba7ec3c67dbbd12a07b9e18))
* remove saf ([#6936](https://github.com/tari-project/tari/issues/6936)) ([22e7b7c](https://github.com/tari-project/tari/commit/22e7b7cc825e0ed6b36d9210ba7663b63e57742f))
* upgrade min fee ([#6935](https://github.com/tari-project/tari/issues/6935)) ([ace5d27](https://github.com/tari-project/tari/commit/ace5d275d4ccb2fd9d90f326beb489859f882460)), closes [#6890](https://github.com/tari-project/tari/issues/6890)


### Bug Fixes

* **p2p/dns:** greatly simplify DNS TXT lookup ([#6922](https://github.com/tari-project/tari/issues/6922)) ([acb7e6e](https://github.com/tari-project/tari/commit/acb7e6e2d03a58b6312216a9f33e8aeb570a0b0a))

### [1.13.3-pre.0](https://github.com/tari-project/tari/compare/v1.13.2-pre.0...v1.13.3-pre.0) (2025-04-03)


### Bug Fixes

* fix migration 5 ([#6915](https://github.com/tari-project/tari/issues/6915)) ([73a91d3](https://github.com/tari-project/tari/commit/73a91d3608475b164fc745a72f0adb94b52ed07b))

### [1.13.2-pre.0](https://github.com/tari-project/tari/compare/v1.13.1-pre.0...v1.13.2-pre.0) (2025-04-02)


### Features

* add display info to yamux ([#6904](https://github.com/tari-project/tari/issues/6904)) ([2156647](https://github.com/tari-project/tari/commit/2156647d8367c282ade13ea0ed8b876cba8641b4))
* remove memory allocation for max_size_vec ([#6903](https://github.com/tari-project/tari/issues/6903)) ([594713c](https://github.com/tari-project/tari/commit/594713c3ae3d3cd5450896467d9e1fc913907296))


### Bug Fixes

* **comms/yamux:** dont poll the substream after closing/error ([#6911](https://github.com/tari-project/tari/issues/6911)) ([b6ebb8b](https://github.com/tari-project/tari/commit/b6ebb8b497d4ebc0bdbe92ad5b4eebe933c94734))
* dont poll yamux substream after an error ([#6909](https://github.com/tari-project/tari/issues/6909)) ([96c1707](https://github.com/tari-project/tari/commit/96c1707957cd09d1d62dac96dcab02cfe98a0a7a))
* randomX seed management ([#6910](https://github.com/tari-project/tari/issues/6910)) ([8f43ff5](https://github.com/tari-project/tari/commit/8f43ff541f62bc5e5098a610c77870741e4df4b0))

### [1.13.1-pre.0](https://github.com/tari-project/tari/compare/v1.13.0-pre.0...v1.13.1-pre.0) (2025-03-31)


### Features

* add num connections to network state ([#6884](https://github.com/tari-project/tari/issues/6884)) ([aa7e286](https://github.com/tari-project/tari/commit/aa7e286d8825e6e46b4adf06753ed2a107bd41c8))
* check coinbase count ([#6880](https://github.com/tari-project/tari/issues/6880)) ([66edc2c](https://github.com/tari-project/tari/commit/66edc2c1f3156e8f9e09dda8a8e42ecb184fcacc))


### Bug Fixes

*  libtor cli option ([#6877](https://github.com/tari-project/tari/issues/6877)) ([d28c94c](https://github.com/tari-project/tari/commit/d28c94c836ba32b161c4a20b5fa9f831ded3c48a))
* excess sig order in the tx tab ([#6897](https://github.com/tari-project/tari/issues/6897)) ([56b9711](https://github.com/tari-project/tari/commit/56b9711197317188954be79c6e06d604c81ecdd2))
* peer order ([#6894](https://github.com/tari-project/tari/issues/6894)) ([f7fe98e](https://github.com/tari-project/tari/commit/f7fe98e728f49f2f9a0c110625254916d644e7a4))
* startup arg ([#6889](https://github.com/tari-project/tari/issues/6889)) ([a7cdcd7](https://github.com/tari-project/tari/commit/a7cdcd77a27cfed878501509afdf9ba66fe30fae))
* use plain string for grpc address ([#6881](https://github.com/tari-project/tari/issues/6881)) ([61eda04](https://github.com/tari-project/tari/commit/61eda049cdd8a437cd673897816e8d4628a6fa31))

## [1.13.0-pre.0](https://github.com/tari-project/tari/compare/v1.12.2-pre.0...v1.13.0-pre.0) (2025-03-11)


### Features

* remove static moneroD response ([#6867](https://github.com/tari-project/tari/issues/6867)) ([cb2ea5b](https://github.com/tari-project/tari/commit/cb2ea5bf489adb99616c7c64c5327c810eed6077))


### Bug Fixes

*  prune mode validation ([#6873](https://github.com/tari-project/tari/issues/6873)) ([d9a686d](https://github.com/tari-project/tari/commit/d9a686d0d884f5d2908bb60190535375b86fee21))
* fix vulnerability in mio 0.7 ([#6857](https://github.com/tari-project/tari/issues/6857)) ([48e7bca](https://github.com/tari-project/tari/commit/48e7bcab60c42302d5e90a72ea8877c7bead9a5b)), closes [#6181](https://github.com/tari-project/tari/issues/6181)

## [1.12.2-pre.0](https://github.com/tari-project/tari/compare/v1.12.0-pre.1...v1.12.1-pre.2) (2025-03-07)

### Bug Fixes

* fix database migration, added new exception

## [1.12.1-pre.0](https://github.com/tari-project/tari/compare/v1.12.0-pre.0...v1.12.1-pre.0) (2025-03-07)

### Bug Fixes

* fix database migration

## [1.12.0-pre.0](https://github.com/tari-project/tari/compare/v1.11.7-pre.0...v1.12.0-pre.0) (2025-03-07)


### ⚠ BREAKING CHANGES

* monero seed validation (#6850)

### Bug Fixes

* monero seed validation ([#6850](https://github.com/tari-project/tari/issues/6850)) ([a102b11](https://github.com/tari-project/tari/commit/a102b115e8a41b792b161b649768144d28b313b6))

### [1.11.7-pre.0](https://github.com/tari-project/tari/compare/v1.11.6-pre.0...v1.11.7-pre.0) (2025-03-06)

### Features

* add get bad blocks command to base node console ([#6827](https://github.com/tari-project/tari/issues/6827)) ([8a09ec8](https://github.com/tari-project/tari/commit/8a09ec8406827510ba3a4ea50387dec8979f17b7))
* add tari_utxo ffi de-structure methods ([#6836](https://github.com/tari-project/tari/issues/6836)) ([fec8e1e](https://github.com/tari-project/tari/commit/fec8e1e969ec97cd6d548afb327428d82c3bef14))
* add wallet ffi get transaction type from completed transaction ([#6843](https://github.com/tari-project/tari/issues/6843)) ([ccb361e](https://github.com/tari-project/tari/commit/ccb361e929aedaae4661ddb27bbe6a551c219f8a))
* fix ctrl-v trailing v ([#6835](https://github.com/tari-project/tari/issues/6835)) ([2da7358](https://github.com/tari-project/tari/commit/2da735867372fea7e390299cb6a3ee81e53121b0))


### Bug Fixes

* fix rust analyser bug ([#6840](https://github.com/tari-project/tari/issues/6840)) ([e7bc458](https://github.com/tari-project/tari/commit/e7bc458b147f396618607ad1be565d85885756bb))
* macos standard console redirection bug ([#6820](https://github.com/tari-project/tari/issues/6820)) ([673908b](https://github.com/tari-project/tari/commit/673908ba1387a7deb213f1e06e9f3f2ead41679e))

### [1.11.6-pre.0](https://github.com/tari-project/tari/compare/v1.11.5-pre.0...v1.11.6-pre.0) (2025-02-27)


### Features

* add p2pool tip info and better mmproxy template handling ([#6795](https://github.com/tari-project/tari/issues/6795)) ([b3dc63f](https://github.com/tari-project/tari/commit/b3dc63f79e7bedd19854c17e5d9809deb652e61d))


### Bug Fixes

* ledger builds ([#6817](https://github.com/tari-project/tari/issues/6817)) ([5b10f76](https://github.com/tari-project/tari/commit/5b10f76d8e3fcdcbe48a100b19e16325fc3aec84))

### [1.11.5-pre.0](https://github.com/tari-project/tari/compare/v1.11.4-pre.0...v1.11.5-pre.0) (2025-02-18)


### Features

* add migration to remove bad blocks ([#6803](https://github.com/tari-project/tari/issues/6803)) ([26a8fec](https://github.com/tari-project/tari/commit/26a8fecbfcc3568b2d2459c723cf23985099d857))


### Bug Fixes

* sync peer ordering ([#6802](https://github.com/tari-project/tari/issues/6802)) ([e25ac10](https://github.com/tari-project/tari/commit/e25ac10f4388113a8be2486c7047311cabe5f77c))
* fix validation for header sync

### [1.11.3-pre.0](https://github.com/tari-project/tari/compare/v1.11.2-pre.0...v1.11.3-pre.0) (2025-02-05)


### Features

* Fix windows ([#6788](https://github.com/tari-project/tari/issues/6788)) ([e263caa](https://github.com/tari-project/tari/commit/e263caafd95d71c9c9277d51b8906c75d43ffda3))

### [1.11.2-pre.0](https://github.com/tari-project/tari/compare/v1.11.1-pre.1...v1.11.2-pre.0) (2025-02-05)


### Features

* add libtor exiting logic ([#6782](https://github.com/tari-project/tari/issues/6782)) ([eeee441](https://github.com/tari-project/tari/commit/eeee4416eb496ca351a4608642bee9c22529bc04))
* add monerod fallback strategy ([#6764](https://github.com/tari-project/tari/issues/6764)) ([f5365ca](https://github.com/tari-project/tari/commit/f5365caed6b0e03559158c1556d1cf7f0b5e794a))
* upgrade crossterm ([#6783](https://github.com/tari-project/tari/issues/6783)) ([3ad35af](https://github.com/tari-project/tari/commit/3ad35afe0355569e593eb552f2f90ff312f4e866))


### Bug Fixes

* validation trigger ([#6784](https://github.com/tari-project/tari/issues/6784)) ([2698a58](https://github.com/tari-project/tari/commit/2698a58ab0cd66b63ded602d6b0f605db5981e8c))

### [1.11.1-pre.1](https://github.com/tari-project/tari/compare/v1.11.1-pre.0...v1.11.1-pre.1) (2025-01-31)

### Bug Fixes

* Fix builds

### [1.11.1-pre.0](https://github.com/tari-project/tari/compare/v1.11.0-pre.0...v1.11.1-pre.0) (2025-01-30)


### Features

* fix mempool sync start early ([#6767](https://github.com/tari-project/tari/issues/6767)) ([2a68bdf](https://github.com/tari-project/tari/commit/2a68bdff4e68ada2ec251581e8e95576c0b9b15d))
* keep keys in compressed form ([#6753](https://github.com/tari-project/tari/issues/6753)) ([f0fd7f1](https://github.com/tari-project/tari/commit/f0fd7f1cdcc41edfaf9df17e16ad4941985a7f4d))


### Bug Fixes

* base node database error code ([#6770](https://github.com/tari-project/tari/issues/6770)) ([2b9210d](https://github.com/tari-project/tari/commit/2b9210dd395e6935ecc725c0a547829bd5a17b08))
* wallet migration ([#6773](https://github.com/tari-project/tari/issues/6773)) ([324d741](https://github.com/tari-project/tari/commit/324d7410515725e8431729eb748e8fe7ab7ef255))

## [1.11.0-pre.0](https://github.com/tari-project/tari/compare/v1.10.1-pre.0...v1.11.0-pre.0) (2025-01-28)


### ⚠ BREAKING CHANGES

* remove coinbases from weight calculations (#6738)

### Features

* add wallet state ([#6763](https://github.com/tari-project/tari/issues/6763)) ([d88f7d6](https://github.com/tari-project/tari/commit/d88f7d6947256c625643237b6f60e627dff97704))
* fix mempool out of sync ([#6761](https://github.com/tari-project/tari/issues/6761)) ([2535e87](https://github.com/tari-project/tari/commit/2535e8771df6a3d3ffa47192d1f83b4c19f43ce8))
* remove coinbases from weight calculations ([#6738](https://github.com/tari-project/tari/issues/6738)) ([4d68ece](https://github.com/tari-project/tari/commit/4d68ece3c5de6962e508cb0220b3e704dc5d16df))


### Bug Fixes

* wallet validation ([#6765](https://github.com/tari-project/tari/issues/6765)) ([afee5ad](https://github.com/tari-project/tari/commit/afee5adcbd8608aa6d2802abfc55be36db35a4f8))

### [1.10.1-pre.0](https://github.com/tari-project/tari/compare/v1.10.0-pre.1...v1.10.1-pre.0) (2025-01-23)


### Features

* improve grpc get_balance response ([#6755](https://github.com/tari-project/tari/issues/6755)) ([9de0906](https://github.com/tari-project/tari/commit/9de0906e79260d46def87b95be73fdaa5f15cbde))


### Bug Fixes

* the smt cache height ([#6757](https://github.com/tari-project/tari/issues/6757)) ([641c4fc](https://github.com/tari-project/tari/commit/641c4fc056cb70a2243305f6e3caa9672b3eb9ee))

## [1.10.0-pre.1](https://github.com/tari-project/tari/compare/v1.10.0-pre.0...v1.10.0-pre.1) (2025-01-17)

### Bug Fixes
* fixes build version

## [1.10.0-pre.0](https://github.com/tari-project/tari/compare/v1.9.2-pre.0...v1.10.0-pre.0) (2025-01-17)


### ⚠ BREAKING CHANGES

* update payment id to cover all transaction types (#6744)

### Features

* clear out custom base node ([#6746](https://github.com/tari-project/tari/issues/6746)) ([9b35465](https://github.com/tari-project/tari/commit/9b354655e4b0858a90e0231c30490eb08a9d7de3))
* new grpc method ([#6742](https://github.com/tari-project/tari/issues/6742)) ([ef81ccb](https://github.com/tari-project/tari/commit/ef81ccb03dfde1dc3d89424ba7be1f54555b6f60))
* update payment id to cover all transaction types ([#6744](https://github.com/tari-project/tari/issues/6744)) ([5f4f95b](https://github.com/tari-project/tari/commit/5f4f95b1ff329e46a4ec1261e683ae625d12a571))


### Bug Fixes

* ledger ([#6737](https://github.com/tari-project/tari/issues/6737)) ([16fb40c](https://github.com/tari-project/tari/commit/16fb40c1044adf71888fe8fce98901e9a2d3ca32))

### [1.9.2-pre.0](https://github.com/tari-project/tari/compare/v1.9.1-pre.2...v1.9.2-pre.0) (2025-01-09)


### Features

* cache smt every 1000 blocks ([#6732](https://github.com/tari-project/tari/issues/6732)) ([d3f3502](https://github.com/tari-project/tari/commit/d3f3502e60e3a8bf56e91a25c3ebeef7a65d61e2))


### Bug Fixes

* templates ([#6731](https://github.com/tari-project/tari/issues/6731)) ([f508689](https://github.com/tari-project/tari/commit/f5086899b77c8b29b37b7aaaef4f5b9f41c78f91))

## [1.9.1-pre.0](https://github.com/tari-project/tari/compare/v1.9.0-pre.0...v1.9.1-pre.0) (2024-12-02)


### Features

* add connectivity timeout ([#6703](https://github.com/tari-project/tari/issues/6703)) ([e22bc0e](https://github.com/tari-project/tari/commit/e22bc0eb073cc93a86a2ffdbb4eb9c1a4ffeebc5))
* fix base node shutdown ([#6697](https://github.com/tari-project/tari/issues/6697)) ([d22ef65](https://github.com/tari-project/tari/commit/d22ef6582e9a671577efc419e5d121c384972aad))
* fix tari pulse running as fast as possible ([#6704](https://github.com/tari-project/tari/issues/6704)) ([a75e0c6](https://github.com/tari-project/tari/commit/a75e0c6f1b51b61aa1576bf671bd0d74bd45490f))
* make hickory dns optional ([#6705](https://github.com/tari-project/tari/issues/6705)) ([eaa0306](https://github.com/tari-project/tari/commit/eaa0306d1928f5a31b29f08863a070ea1343cbf0))
* validate blockchain fetch from DNS server with local state ([#6658](https://github.com/tari-project/tari/issues/6658)) ([0610bcc](https://github.com/tari-project/tari/commit/0610bcceb5debb91484191f6178e2591db123263))


### Bug Fixes

* **tari-pulse:** await shutdown signal in main loop ([#6696](https://github.com/tari-project/tari/issues/6696)) ([321e9ba](https://github.com/tari-project/tari/commit/321e9ba4758365f7d5f5944d4f2fd086dd250037))

## [1.9.0-pre.0](https://github.com/tari-project/tari/compare/v1.8.0-pre.0...v1.9.0-pre.0) (2024-11-14)


### ⚠ BREAKING CHANGES

* add new header field (#6686)

### Features

* add new header field ([#6686](https://github.com/tari-project/tari/issues/6686)) ([69a5872](https://github.com/tari-project/tari/commit/69a5872e52d8332e0b46e50614b2105bed0d22c9))
* update ledger instructions ([#6673](https://github.com/tari-project/tari/issues/6673)) ([06f7a68](https://github.com/tari-project/tari/commit/06f7a6830661ffdc88cd0b90cf4e139123786225))
* verify active base node peer connections and disconnect if stale ([#6655](https://github.com/tari-project/tari/issues/6655)) ([e61b5e2](https://github.com/tari-project/tari/commit/e61b5e2d172f782e953f351a81723713b150c57d))


### Bug Fixes

* **comms:** ensure that inbound messaging terminates on disconnect ([#6653](https://github.com/tari-project/tari/issues/6653)) ([47b4877](https://github.com/tari-project/tari/commit/47b48770f84e05c3dce1926d0a8d21eee4ccfe21))

## [1.8.0-pre.0](https://github.com/tari-project/tari/compare/v1.7.0-pre.4...v1.8.0-pre.0) (2024-10-28)


### Features

* close rpc connections when not in use - without close on dial requests ([#6649](https://github.com/tari-project/tari/issues/6649)) ([20e70fa](https://github.com/tari-project/tari/commit/20e70fa25204dfb0e5dff1e35e716bed2de2add0))

## [1.7.0-pre.4](https://github.com/tari-project/tari/compare/v1.7.0-pre.3...v1.7.0-pre.4) (2024-10-25)

### Features

* increase coinbase extra field max length

## [1.7.0-pre.3](https://github.com/tari-project/tari/compare/v1.7.0-pre.2...v1.7.0-pre.3) (2024-10-18)


### Features

* add proxy monerod resiliency ([#6637](https://github.com/tari-project/tari/issues/6637)) ([c51ba7a](https://github.com/tari-project/tari/commit/c51ba7adf4ab7b7c4af2555bb6513e35919120d3))
* change ffi wallet recovery interface ([#6636](https://github.com/tari-project/tari/issues/6636)) ([c6cbbc1](https://github.com/tari-project/tari/commit/c6cbbc1fa1352557ba2700bad0cd4aa91d493498))

## [1.7.0-pre.2](https://github.com/tari-project/tari/compare/v1.7.0-pre.1...v1.7.0-pre.2) (2024-10-15)


### Bug Fixes

* view-only wallet scan ([#6633](https://github.com/tari-project/tari/issues/6633)) ([351fdb3](https://github.com/tari-project/tari/commit/351fdb30d243692bb48e2789eafc66a8790c576e))

## [1.7.0-pre.1](https://github.com/tari-project/tari/compare/v1.7.0-pre.0...v1.7.0-pre.1) (2024-10-15)


### Features

* add checked_sub ([#6628](https://github.com/tari-project/tari/issues/6628)) ([2d0ccb1](https://github.com/tari-project/tari/commit/2d0ccb121bb13990cac422fe72945cced06c1f74))
* add dns resiliency ([#6629](https://github.com/tari-project/tari/issues/6629)) ([8dd919f](https://github.com/tari-project/tari/commit/8dd919f4188c4936d5c8ab9f7e328ec79179bdfb))

## [1.7.0-pre.0](https://github.com/tari-project/tari/compare/v1.6.0-pre.0...v1.7.0-pre.0) (2024-10-11)


### Features

* add FFI function to create seed words from Mbase58 encrypted cipher seed ([#6620](https://github.com/tari-project/tari/issues/6620)) ([845a9b2](https://github.com/tari-project/tari/commit/845a9b23c41cc7fe638623d1c3f6695891531d4d))
* exit logic for pre-mine spend ([#6615](https://github.com/tari-project/tari/issues/6615)) ([b3ea19a](https://github.com/tari-project/tari/commit/b3ea19ae09bfcac007b3491ce299379df33ddd31))
* improve base node connection from the wallet ([#6619](https://github.com/tari-project/tari/issues/6619)) ([8bc8166](https://github.com/tari-project/tari/commit/8bc8166a48973632f2748c495e61d738f44c55a3))
* improve mempool error msg when mempool out of sync ([#6618](https://github.com/tari-project/tari/issues/6618)) ([8f1b888](https://github.com/tari-project/tari/commit/8f1b8883e4119ba8caf63e0e9ff4b56a502753d3))
* update pre-mine specification ([#6622](https://github.com/tari-project/tari/issues/6622)) ([8d04689](https://github.com/tari-project/tari/commit/8d046899ddbe14aaaea26e056874f410daad160d))
* upgrade utils ([#6621](https://github.com/tari-project/tari/issues/6621)) ([cf8f15c](https://github.com/tari-project/tari/commit/cf8f15c5aeb23ebe4f2443a4c241615968356198))


### Bug Fixes

* example mainnet config seed section ([#6624](https://github.com/tari-project/tari/issues/6624)) ([1e9dcce](https://github.com/tari-project/tari/commit/1e9dcceafbc424e44f77fe3a0a5381f5a0cf016f))

## [1.6.0-pre.0](https://github.com/tari-project/tari/compare/v1.5.1-pre.1...v1.6.0-pre.0) (2024-10-08)


### ⚠ BREAKING CHANGES

* esme test pre-mine with immediate spend (#6609)
* add context to ffi callbacks (#6608)
* add input mr into genesis block (#6601)

### Features

* add context to ffi callbacks ([#6608](https://github.com/tari-project/tari/issues/6608)) ([3c192c5](https://github.com/tari-project/tari/commit/3c192c52af1910601355ee864690c171da865802))
* add default exclude dial ([#6607](https://github.com/tari-project/tari/issues/6607)) ([332068f](https://github.com/tari-project/tari/commit/332068f90b579af0717d602e817e223783371b65))
* add input mr into genesis block ([#6601](https://github.com/tari-project/tari/issues/6601)) ([27ffefa](https://github.com/tari-project/tari/commit/27ffefa1601ce809adad676f7e7e415949552cb4))
* add payment id to notify script ([#6586](https://github.com/tari-project/tari/issues/6586)) ([7f282d9](https://github.com/tari-project/tari/commit/7f282d9fea06e5f51b59981192984cb034d98056))
* add use transaction output as provided with encumber_aggregate_utxo ([#6594](https://github.com/tari-project/tari/issues/6594)) ([0ad8c08](https://github.com/tari-project/tari/commit/0ad8c087afbe2a2e179b0933e6a0886a5d73c226))
* add wallet ffi backup peers ([#6591](https://github.com/tari-project/tari/issues/6591)) ([7e07972](https://github.com/tari-project/tari/commit/7e079729e6c0437fb38e1f31a85610266992951d))
* allow zero fees for pre-mine ([#6595](https://github.com/tari-project/tari/issues/6595)) ([1d2e314](https://github.com/tari-project/tari/commit/1d2e314a96e8c34904fdcf05ee3c8207fc02c1f6))
* dont sync local only peers ([#6604](https://github.com/tari-project/tari/issues/6604)) ([f7894cf](https://github.com/tari-project/tari/commit/f7894cfe9453497e92b407e214f36653b4860c89))
* enable identity grpc method by default ([#6613](https://github.com/tari-project/tari/issues/6613)) ([18e6ef4](https://github.com/tari-project/tari/commit/18e6ef4a5764067d5699cb3125d011bd8303c4d4))
* esme test pre-mine with immediate spend ([#6609](https://github.com/tari-project/tari/issues/6609)) ([283d184](https://github.com/tari-project/tari/commit/283d1843b64e8250446e5729db677abfed46fc90))
* ledger stax + flex support ([#6588](https://github.com/tari-project/tari/issues/6588)) ([fa7611d](https://github.com/tari-project/tari/commit/fa7611d647087f8827ab9f059bfa509c5f2e12a4))
* make pre mine spend tx stealth ([#6596](https://github.com/tari-project/tari/issues/6596)) ([7b01301](https://github.com/tari-project/tari/commit/7b01301ec306750ef4b3587030ecc2da66276559))
* **peerseeds/autoupdate:** hickory-dns upgrade, default to system DNS ([#6600](https://github.com/tari-project/tari/issues/6600)) ([5bcddf4](https://github.com/tari-project/tari/commit/5bcddf44d23a619b20b88fd382c531621ef66646))
* pre-mine introduce temp ban and add counters ([#6612](https://github.com/tari-project/tari/issues/6612)) ([d97d00d](https://github.com/tari-project/tari/commit/d97d00dae912dfa5f3855e83547dbe8dd06e359f))
* update payment_id display ([#6597](https://github.com/tari-project/tari/issues/6597)) ([54eb6d7](https://github.com/tari-project/tari/commit/54eb6d79d4fd9f22098bbed1c48751ee4a4621a0))
* update pre_mine specification ([#6606](https://github.com/tari-project/tari/issues/6606)) ([755bf3e](https://github.com/tari-project/tari/commit/755bf3ed51f0c0336ad90f701546fa00ff78b53e))
* update pre-mine specification and allow multiple spends ([#6590](https://github.com/tari-project/tari/issues/6590)) ([6d998c7](https://github.com/tari-project/tari/commit/6d998c7212e9c77bda1590571015c23bc1a55676))


### Bug Fixes

* **core:** reduce block messages with many connections ([#6602](https://github.com/tari-project/tari/issues/6602)) ([b7c8810](https://github.com/tari-project/tari/commit/b7c8810ac6a5bc41888fc653ae4d2d1e2dd6d743))
* **dns:** fix Display impl to match from_str ([#6605](https://github.com/tari-project/tari/issues/6605)) ([ab59801](https://github.com/tari-project/tari/commit/ab598017292d54c70bb047b94d3aebaf131abbc9))
* ffi wallet seed behaviour ([#6599](https://github.com/tari-project/tari/issues/6599)) ([0408e09](https://github.com/tari-project/tari/commit/0408e09821e433c49e5fb84f6b8a52bb54b543c4))

### [1.5.1-pre.1](https://github.com/tari-project/tari/compare/v1.5.1-pre.0...v1.5.1-pre.1) (2024-09-24)


### Features

* **p2pool:** add coinbase extra field to p2pool proto ([#6570](https://github.com/tari-project/tari/issues/6570)) ([fd41ba4](https://github.com/tari-project/tari/commit/fd41ba490470ff43fb3dc7e31fc6fc77266f264e))

### [1.5.1-pre.0](https://github.com/tari-project/tari/compare/v1.5.0-pre.0...v1.5.1-pre.0) (2024-09-23)


### Bug Fixes

* view wallet key usage ([#6575](https://github.com/tari-project/tari/issues/6575)) ([88b242d](https://github.com/tari-project/tari/commit/88b242d74c61699fdfd6412ffbd112163d8fcd68))

## [1.5.0-pre.0](https://github.com/tari-project/tari/compare/v1.4.2-pre.2...v1.5.0-pre.0) (2024-09-20)


### ⚠ BREAKING CHANGES

* add ability to encrypt seed words (#6569)

### Features

* add ability to encrypt seed words ([#6569](https://github.com/tari-project/tari/issues/6569)) ([d03d162](https://github.com/tari-project/tari/commit/d03d162f2c041e3618b163b29283bf0747f49bf9))
* add coinbase extra info to grpc ([#6561](https://github.com/tari-project/tari/issues/6561)) ([d48a15c](https://github.com/tari-project/tari/commit/d48a15cdd7cb4364e15f281543ce4402add876e9))
* add generic config list type and use throughout all config settings ([#6567](https://github.com/tari-project/tari/issues/6567)) ([13afb6f](https://github.com/tari-project/tari/commit/13afb6fdc9af6fffb36c7a97262790dcc19e75d2))
* add multiaddr with range checks for use with universe ([#6557](https://github.com/tari-project/tari/issues/6557)) ([aca61f3](https://github.com/tari-project/tari/commit/aca61f39cdb65cccfafa02565b9b13bdf8fc3d99))
* add resilience to initial wallet connect ([#6527](https://github.com/tari-project/tari/issues/6527)) ([6b5ef7d](https://github.com/tari-project/tari/commit/6b5ef7d1457bf3fe2c165d645af13a55d03dbfab))
* broadcast one sided ([#6568](https://github.com/tari-project/tari/issues/6568)) ([a954383](https://github.com/tari-project/tari/commit/a9543830dacdef52fcbcfe0bfd9b30ac20209815))
* update consensus ([#6564](https://github.com/tari-project/tari/issues/6564)) ([fe90e64](https://github.com/tari-project/tari/commit/fe90e64ea9556ea75ec8e91fe9fd690b62807621))


### Bug Fixes

* fix coinbase share calculations ([#6571](https://github.com/tari-project/tari/issues/6571)) ([37fbc75](https://github.com/tari-project/tari/commit/37fbc756b48668f03da043508d0eaae78c80868a))
* randomX on mac x86 ([#6559](https://github.com/tari-project/tari/issues/6559)) ([a22ae35](https://github.com/tari-project/tari/commit/a22ae3537c84c2b1edcce3a8e7cfc8ba0e5e59b8))
* upgrade diesel version ([#6558](https://github.com/tari-project/tari/issues/6558)) ([d69fd66](https://github.com/tari-project/tari/commit/d69fd666eb8e3b1bce76aa13fca148e2248782a5))

### [1.4.2-pre.2](https://github.com/tari-project/tari/compare/v1.4.2-pre.1...v1.4.2-pre.2) (2024-09-11)


### Bug Fixes

* Fixed Windows installer checksum

### [1.4.2-pre.1](https://github.com/tari-project/tari/compare/v1.4.2-pre.0...v1.4.2-pre.1) (2024-09-11)


### Features

* add configurable exclude dialer addresses for universe ([#6543](https://github.com/tari-project/tari/issues/6543)) ([e113a0e](https://github.com/tari-project/tari/commit/e113a0e4a464a2ed4ec72d2da6f4a3c3c80a6fcf))

### [1.4.2-pre.0](https://github.com/tari-project/tari/compare/v1.4.1-pre.0...v1.4.2-pre.0) (2024-09-10)


### Features

* add one-sided addresses to grpc ([#6542](https://github.com/tari-project/tari/issues/6542)) ([0a5d20b](https://github.com/tari-project/tari/commit/0a5d20b55ce51a1134369cd9825ba8a13f0fbb7d))
* changes for the randomx miner ([#6537](https://github.com/tari-project/tari/issues/6537)) ([825ca06](https://github.com/tari-project/tari/commit/825ca06fa29fda0e66c34fe94640797e4deb0776))
* display waiting for intial peer data ([#6545](https://github.com/tari-project/tari/issues/6545)) ([39aed8e](https://github.com/tari-project/tari/commit/39aed8ea1c521f7cab7c155480e59075c5c1ab26))
* ledger version check ([#6541](https://github.com/tari-project/tari/issues/6541)) ([611f226](https://github.com/tari-project/tari/commit/611f22692024d260fd05a7453fd39d9e5e47bf29))
* reduce universe spam logs ([#6540](https://github.com/tari-project/tari/issues/6540)) ([4c246b8](https://github.com/tari-project/tari/commit/4c246b80f93c18f752cf96f83f61cbef637c7d48))
* stop interactive only address from being used in mining ([#6544](https://github.com/tari-project/tari/issues/6544)) ([1f18e7d](https://github.com/tari-project/tari/commit/1f18e7db8e94b6d3961f7e5e563420d622a36f75))

## [1.4.1-pre.0](https://github.com/tari-project/tari/compare/v1.4.0-pre.0...v1.4.1-pre.0) (2024-09-06)


### Features

* add console wallet detail ([#6531](https://github.com/tari-project/tari/issues/6531)) ([594e984](https://github.com/tari-project/tari/commit/594e98477e2f68ff9c4a92334f198b2be5f97c84))
* clear handshake error when connections go stale ([#6528](https://github.com/tari-project/tari/issues/6528)) ([b5f5e03](https://github.com/tari-project/tari/commit/b5f5e03817e5d43f1d2f3168307d7e9bc6cd77d6))
* improve universe comms ([#6533](https://github.com/tari-project/tari/issues/6533)) ([3b2c88e](https://github.com/tari-project/tari/commit/3b2c88ec0b6a89d3864e39f0fccff5f59ad5c33f))
* propagate handshake error ([#6530](https://github.com/tari-project/tari/issues/6530)) ([e29c909](https://github.com/tari-project/tari/commit/e29c9096d0b1b2d4cc6c3686f414e5d954d7c8ad))

## [1.4.0-pre.0](https://github.com/tari-project/tari/compare/v1.3.1-pre.1...v1.4.0-pre.0) (2024-09-04)


### Features

* add grpc specific log file ([#6524](https://github.com/tari-project/tari/issues/6524)) ([be9e32e](https://github.com/tari-project/tari/commit/be9e32edce774e31d79907450ed531e560befbd4))
* add network wire byte ([#6518](https://github.com/tari-project/tari/issues/6518)) ([78a4803](https://github.com/tari-project/tari/commit/78a4803ca9364d472525fd94a5f36b33379268a5))
* **p2pool-randomx-support:** added pow algo to GetNewBlockRequest in p2pool proto ([#6509](https://github.com/tari-project/tari/issues/6509)) ([125b49c](https://github.com/tari-project/tari/commit/125b49ca7792db2a200ef2fdc5b323564a1667ab))
* **p2pool-randomx-support:** merge mining proxy update ([#6521](https://github.com/tari-project/tari/issues/6521)) ([3f4a3e8](https://github.com/tari-project/tari/commit/3f4a3e853d9404925fd941479b0adddc6209cb13))
* paper wallet cli ([#6522](https://github.com/tari-project/tari/issues/6522)) ([31a953c](https://github.com/tari-project/tari/commit/31a953c66bac3810d0369fb675af3622657c6b16))

## [1.3.1-pre.1](https://github.com/tari-project/tari/compare/v1.3.1-pre.0...v1.3.1-pre.1) (2024-09-02)

### Bug Fixes

* remove sub repo

## [1.3.1-pre.0](https://github.com/tari-project/tari/compare/v1.3.0-pre.0...v1.3.1-pre.0) (2024-08-30)


### Features

* add merge mining proxy support for p2pool ([#6474](https://github.com/tari-project/tari/issues/6474)) ([bed32d5](https://github.com/tari-project/tari/commit/bed32d5628538843f978cc2e5db25dff4814547b))
* add more verbose comms errors ([#6507](https://github.com/tari-project/tari/issues/6507)) ([169572a](https://github.com/tari-project/tari/commit/169572aa3e76e2dee649451c461245e5f6c9cb70))
* improve header validation speed ([#6510](https://github.com/tari-project/tari/issues/6510)) ([da5b443](https://github.com/tari-project/tari/commit/da5b44382c35a9b5a98405f2b0a30b1a92253746))
* ledger reconnect ([#6503](https://github.com/tari-project/tari/issues/6503)) ([444b5a3](https://github.com/tari-project/tari/commit/444b5a359e0e9efdafccfab8f49d4d9a8f48f3c1))
* limit open-ended vectors for covenants ([#6497](https://github.com/tari-project/tari/issues/6497)) ([7a1150d](https://github.com/tari-project/tari/commit/7a1150d2edc2b3663f58246d654534c4140df2a7))
* limit open-ended vectors for tari script ([#6501](https://github.com/tari-project/tari/issues/6501)) ([f91cffa](https://github.com/tari-project/tari/commit/f91cffa018935e3f3a683e13853a6c798c4fcb21))


### Bug Fixes

* **comms:** always send disconnect notification to conn manager ([#6511](https://github.com/tari-project/tari/issues/6511)) ([26e85a8](https://github.com/tari-project/tari/commit/26e85a8c49b45825ea744a16b8518d83c6d9490c))
* correct the expected return errors in ledger demo ([#6506](https://github.com/tari-project/tari/issues/6506)) ([8d5da30](https://github.com/tari-project/tari/commit/8d5da30f05f18937e7196e72145d6cc07d4b661e))
* **minotari node:** add get_sync_progress to allow list if mining is enabled ([#6498](https://github.com/tari-project/tari/issues/6498)) ([e9c420d](https://github.com/tari-project/tari/commit/e9c420d4509d05738144d2602dec6b70d7d39948))

## [1.3.0-pre.0](https://github.com/tari-project/tari/compare/v1.2.0-pre.0...v1.3.0-pre.0) (2024-08-22)


### ⚠ BREAKING CHANGES

* add genesis blocks (#6499)
* don't use the ledger unless both keys are for ledger (#6492)

### Features

* add genesis blocks ([#6499](https://github.com/tari-project/tari/issues/6499)) ([da8ae63](https://github.com/tari-project/tari/commit/da8ae635a45eb33d3c535bab6417f695b73c1668))
* ffi accessor function for payment id ([#6487](https://github.com/tari-project/tari/issues/6487)) ([4d45286](https://github.com/tari-project/tari/commit/4d452862fb74b8348f9bd6287b3bc64344cd4ef1))
* limit open-ended vectors ([#6473](https://github.com/tari-project/tari/issues/6473)) ([6e387a8](https://github.com/tari-project/tari/commit/6e387a880524466f9496e6a3c5d021934bf9f217))
* various safety improvements to ledger wallet code ([#6494](https://github.com/tari-project/tari/issues/6494)) ([34eaaec](https://github.com/tari-project/tari/commit/34eaaec931b1e3c24cbedd75a7b4c7662a5ec82c))


### Bug Fixes

* avoid an underflow in Ledger BIP32 path parsing ([#6482](https://github.com/tari-project/tari/issues/6482)) ([fed0bdf](https://github.com/tari-project/tari/commit/fed0bdf82e25f8bcef0d0e944f942e7f3721ca66))
* backup spend ([#6495](https://github.com/tari-project/tari/issues/6495)) ([13b34d1](https://github.com/tari-project/tari/commit/13b34d1627528c164bd009f029bae68646c431b9))
* contact service tari address support ([#6478](https://github.com/tari-project/tari/issues/6478)) ([7909a75](https://github.com/tari-project/tari/commit/7909a7514e34208c6c8dd3929cfb693387ac68ac))
* default ledger wallet ([#6479](https://github.com/tari-project/tari/issues/6479)) ([b50838f](https://github.com/tari-project/tari/commit/b50838f695b4d7115fa6d54f05ebaa908c13bc9c))
* don't use the ledger unless both keys are for ledger ([#6492](https://github.com/tari-project/tari/issues/6492)) ([cfb0b58](https://github.com/tari-project/tari/commit/cfb0b5873f057124c8efe808278e114d257db84c))
* fix mainnet consensus constants ([#6480](https://github.com/tari-project/tari/issues/6480)) ([8b8ab93](https://github.com/tari-project/tari/commit/8b8ab93e430d0199df565da8ea3957d18fb24836))
* ledger 1-sided spend ([#6481](https://github.com/tari-project/tari/issues/6481)) ([1914a51](https://github.com/tari-project/tari/commit/1914a515f7ba9e09638d9f0f7b0f670f840fc3e3))


## [1.2.0-pre.0](https://github.com/tari-project/tari/compare/v1.1.0-pre.2...v1.2.0-pre.0) (2024-08-16)


### ⚠ BREAKING CHANGES

* add source address to encrypted data (#6472)
* ledger metadata signature with receiver adress confirmation (#6462)

### Features

* add ability to specify log location ([#6459](https://github.com/tari-project/tari/issues/6459)) ([124bfd4](https://github.com/tari-project/tari/commit/124bfd4f145951b2ba22d9e6d26596c90130b6ef))
* add esmeralda pre-mine ([#6454](https://github.com/tari-project/tari/issues/6454)) ([c38a948](https://github.com/tari-project/tari/commit/c38a9488fa5300c40ee68dd898da85e7366708eb))
* add new esmeralda pre-mine for test ([#6460](https://github.com/tari-project/tari/issues/6460)) ([310a470](https://github.com/tari-project/tari/commit/310a470f34875250ca91a703f324760762c8461c))
* add new genesis blocks ([#6471](https://github.com/tari-project/tari/issues/6471)) ([3828796](https://github.com/tari-project/tari/commit/3828796634b3affe35224392a57cf212037e1b98))
* add pre-mine fail-safe height ([#6456](https://github.com/tari-project/tari/issues/6456)) ([45f67fa](https://github.com/tari-project/tari/commit/45f67fa3110d735c9355740a6a1ce2f9630763c1))
* add source address to encrypted data ([#6472](https://github.com/tari-project/tari/issues/6472)) ([e97afc5](https://github.com/tari-project/tari/commit/e97afc5b35abe152536449fa69045f85f2a114b2))
* check encumbrance later ([#6457](https://github.com/tari-project/tari/issues/6457)) ([c8f0896](https://github.com/tari-project/tari/commit/c8f089673892008a8a16754eac275ac0e6f7e22e))
* check wallet type on send + ui fixes ([#6461](https://github.com/tari-project/tari/issues/6461)) ([574fa1e](https://github.com/tari-project/tari/commit/574fa1ef1a9939bf99411e0ac8ab6b7de2fae76d))
* console wallet recovery improvements for ledger ([#6455](https://github.com/tari-project/tari/issues/6455)) ([e726e5d](https://github.com/tari-project/tari/commit/e726e5d81e741c99d6f5a586690bf1a12be2b803))
* don't permit trying to send interactive transfers from hardware devices ([#6458](https://github.com/tari-project/tari/issues/6458)) ([540be2c](https://github.com/tari-project/tari/commit/540be2c60cee87d787caad59d1bb0914ed8cc289))
* ledger metadata signature with receiver adress confirmation ([#6462](https://github.com/tari-project/tari/issues/6462)) ([84e7c0a](https://github.com/tari-project/tari/commit/84e7c0aff996fffdc71f1ee325a71c172bb448d8))
* limit open ended vectors in chat ([#6467](https://github.com/tari-project/tari/issues/6467)) ([777869d](https://github.com/tari-project/tari/commit/777869d9c12588034cdbf2f03537d28b37a6505a))
* prepare MM backend stuff ([#6448](https://github.com/tari-project/tari/issues/6448)) ([47ddf85](https://github.com/tari-project/tari/commit/47ddf859d69c10b228874816e53e5a07a82acba0))
* remove pre-mine create commands from the console wallet ([#6451](https://github.com/tari-project/tari/issues/6451)) ([486cd63](https://github.com/tari-project/tari/commit/486cd63561b69e1f43262c8744485458cc8dfc74))
* update sender offset key ([#6465](https://github.com/tari-project/tari/issues/6465)) ([4601530](https://github.com/tari-project/tari/commit/4601530c7e6442338ebe864eeb57265461e104c2))


### Bug Fixes

* backup spend ([#6466](https://github.com/tari-project/tari/issues/6466)) ([0fa0ca4](https://github.com/tari-project/tari/commit/0fa0ca492536be95cd61112aec091bf04a9a9122))
* comms key managedment ([#6452](https://github.com/tari-project/tari/issues/6452)) ([260b4ce](https://github.com/tari-project/tari/commit/260b4ce36d39313785e3f50302ca917d42630502))
* stop reuse of nonce keys ([#6464](https://github.com/tari-project/tari/issues/6464)) ([131225c](https://github.com/tari-project/tari/commit/131225cb33cb28f63af5032558ca737e2c65f8ed))
* wallet validation ([#6468](https://github.com/tari-project/tari/issues/6468)) ([62531bb](https://github.com/tari-project/tari/commit/62531bba5b6862a91bd1cf7b54f7b95bdcd79fb5))

## [1.1.0-pre.0](https://github.com/tari-project/tari/compare/v1.0.0-pre.18...v1.1.0-pre.0]) (2024-08-05)


### Features

* add identify to allowed grpc mining methods ([#6445](https://github.com/tari-project/tari/issues/6445)) ([07de6f2](https://github.com/tari-project/tari/commit/07de6f21a0302bd5947df53d33194c55a99df6fd))
* add ledger function to generate one sided metadata signature ([#6410](https://github.com/tari-project/tari/issues/6410)) ([a1129b6](https://github.com/tari-project/tari/commit/a1129b6b6e51eda49c7a92d12cf64a4624bef53c))
* add ledger methods for faucet spending ([#6409](https://github.com/tari-project/tari/issues/6409)) ([80acbd2](https://github.com/tari-project/tari/commit/80acbd2b71be7a0aabe108820309de44653cddcd))
* add memory db key manager util function ([#6444](https://github.com/tari-project/tari/issues/6444)) ([900a107](https://github.com/tari-project/tari/commit/900a107677f3cabced0005d64ba6153cb0f7d14c))
* add pre-mine create commands ([#6432](https://github.com/tari-project/tari/issues/6432)) ([817729f](https://github.com/tari-project/tari/commit/817729f5e14342b5192feedca11c0ca74d98e689))
* add pre-mine spend ([#6442](https://github.com/tari-project/tari/issues/6442)) ([0018126](https://github.com/tari-project/tari/commit/001812615f02ab643223931f5659d5da60e91740))
* add private view key function ([#6447](https://github.com/tari-project/tari/issues/6447)) ([016ccf6](https://github.com/tari-project/tari/commit/016ccf69b8779d27edda3d052c5b3fcdd365cd7c))
* add scanned height ([#6440](https://github.com/tari-project/tari/issues/6440)) ([ad14053](https://github.com/tari-project/tari/commit/ad140530d4627f7d669cefd377852e6d75518171))
* add timestamp to grpc ([#6449](https://github.com/tari-project/tari/issues/6449)) ([2902c8d](https://github.com/tari-project/tari/commit/2902c8d96105ef4243ac4bc4cdea64a4224dcfe2))
* add zeroize to memory_key_manager ([#6446](https://github.com/tari-project/tari/issues/6446)) ([caa7097](https://github.com/tari-project/tari/commit/caa70978e48888839da2c277e0bbd5a434607679))
* backup spend for pre-mine ([#6431](https://github.com/tari-project/tari/issues/6431)) ([1224b6a](https://github.com/tari-project/tari/commit/1224b6aaed0f312773eac5681f885f9c5625ca8d))
* check address features on send ([#6433](https://github.com/tari-project/tari/issues/6433)) ([2f491fa](https://github.com/tari-project/tari/commit/2f491fa98722394b69d0a6b608207fcca2b75e35))
* sync cli ([#6435](https://github.com/tari-project/tari/issues/6435)) ([f7ffe1d](https://github.com/tari-project/tari/commit/f7ffe1db4b2b6fb154fc45034636a3d6483926c1))
* update Ledger readme ([#6443](https://github.com/tari-project/tari/issues/6443)) ([6f7318b](https://github.com/tari-project/tari/commit/6f7318bb573f25055703d7ba0a762be4c30daa18))
* **wallet:** add view key commands ([#6426](https://github.com/tari-project/tari/issues/6426)) ([77e5ca9](https://github.com/tari-project/tari/commit/77e5ca92596f8309033913e9f1a372dbbee9d4c4))


### Bug Fixes

* lagging code ([#6441](https://github.com/tari-project/tari/issues/6441)) ([af1f451](https://github.com/tari-project/tari/commit/af1f45190ff01bf6cc4da4e1b1e2dce6c8fd2928))


## [1.0.0-pre.18](https://github.com/tari-project/tari/compare/v1.0.0-pre.17...v1.0.0-pre.18) (2024-07-24)


### Features

* encode max allowable  encrypted bytes into struct ([#6425](https://github.com/tari-project/tari/issues/6425)) ([65567d5](https://github.com/tari-project/tari/commit/65567d5a99aec4d6b1ff650ea7ff2eeba77468f0))


### Bug Fixes

* wallet address deserialize ([#6428](https://github.com/tari-project/tari/issues/6428)) ([1ffce47](https://github.com/tari-project/tari/commit/1ffce47f2e921e8066057f353e3fb48783145849))

## [1.0.0-pre.17](https://github.com/tari-project/tari/compare/v1.0.0-pre.16...v1.0.0-pre.17) (2024-07-23)


### ⚠ BREAKING CHANGES

* fix key manager use of keys (#6407)

### Features

* add file-based input and output to faucet commands ([#6405](https://github.com/tari-project/tari/issues/6405)) ([8c6ea82](https://github.com/tari-project/tari/commit/8c6ea82837320865f59e5c9a8b23755e282a17cf))
* change grpc address conversions to use from_str ([#6422](https://github.com/tari-project/tari/issues/6422)) ([33374a6](https://github.com/tari-project/tari/commit/33374a6917e16c2756ba94aaf818234ba0daba62))
* count unique keys ([#6401](https://github.com/tari-project/tari/issues/6401)) ([5997ff3](https://github.com/tari-project/tari/commit/5997ff390b0f7d57f1018fa28088e92ec6172068))
* fix key manager use of keys ([#6407](https://github.com/tari-project/tari/issues/6407)) ([35db898](https://github.com/tari-project/tari/commit/35db8980e82acc4f29fdc7b8d8fbf1f84a8f04de))
* update ledger instructions ([#6406](https://github.com/tari-project/tari/issues/6406)) ([cc74845](https://github.com/tari-project/tari/commit/cc7484501e7f79c7b437a52b3a88d3073c978ebc))


### Bug Fixes

* branch keys ([#6413](https://github.com/tari-project/tari/issues/6413)) ([47e3761](https://github.com/tari-project/tari/commit/47e37614d6a3efa1fff3914b7ea0acfc4fa484cc))
* panic in from_base58 fn ([#6414](https://github.com/tari-project/tari/issues/6414)) ([237fbfd](https://github.com/tari-project/tari/commit/237fbfd45641bd138d8d3ee50d8f0b3fff4c1eeb))

## [1.0.0-pre.16](https://github.com/tari-project/tari/compare/v1.0.0-pre.15...v1.0.0-pre.16) (2024-07-12)

### Features

* add ffi features ([#6390](https://github.com/tari-project/tari/issues/6390)) ([c0c27a5](https://github.com/tari-project/tari/commit/c0c27a53f4b176db9991c097ab03589e9b1f430b))
* **miner:** add SHA P2Pool mining related configuration and changes ([#6370](https://github.com/tari-project/tari/issues/6370)) ([cb1eb63](https://github.com/tari-project/tari/commit/cb1eb6383a0887c95f869146b94c0da00f3faffd))
* simplify leader sig generation ([#6399](https://github.com/tari-project/tari/issues/6399)) ([22c8e33](https://github.com/tari-project/tari/commit/22c8e332d169723ced70811b08ac8cce5a4d0575))


### Bug Fixes

* claim n of m faucet ([#6389](https://github.com/tari-project/tari/issues/6389)) ([2700a46](https://github.com/tari-project/tari/commit/2700a467e3444df60fb7df71efdd54d50769a7ce))
* script dependance on party order ([#6398](https://github.com/tari-project/tari/issues/6398)) ([2b22c1a](https://github.com/tari-project/tari/commit/2b22c1ad8c70350e838db979d008f1369552fbc4))

## [1.0.0-pre.15](https://github.com/tari-project/tari/compare/v1.0.0-pre.14...v1.0.0-pre.15) (2024-07-02)


### ⚠ BREAKING CHANGES


* faucet and new esme gen block (#6384)
* add accessor functions for tari address in FFI (#6385)
* make stealth one-sided tx's look the same as all other tx's (#6376)
* change tar address to use base58 and not hex (#6372)
* export unblinded outputs (#6361)

### Features

* add accessor functions for tari address in FFI ([#6385](https://github.com/tari-project/tari/issues/6385)) ([df5b057](https://github.com/tari-project/tari/commit/df5b05765df984e94be7097b60ab828c76cfd1d8))
* change tari address to use base58 and not hex ([#6372](https://github.com/tari-project/tari/issues/6372)) ([f42a838](https://github.com/tari-project/tari/commit/f42a83882c8a824bf72c800c1018b4167c1a7d8c))
* enlarge console wallet display ([#6382](https://github.com/tari-project/tari/issues/6382)) ([d62ab99](https://github.com/tari-project/tari/commit/d62ab999cda834af7c38d594cf06da24988bba5f))
* export unblinded outputs ([#6361](https://github.com/tari-project/tari/issues/6361)) ([c444b4c](https://github.com/tari-project/tari/commit/c444b4c2cc326b6fe3ca37b10bf2d3728cdd9aca))
* faucet and new esme gen block ([#6384](https://github.com/tari-project/tari/issues/6384)) ([075b1d4](https://github.com/tari-project/tari/commit/075b1d4ca5917cca6232ffde14d7dc51b797be1a))
* ledger recovery ([#6383](https://github.com/tari-project/tari/issues/6383)) ([fb2de35](https://github.com/tari-project/tari/commit/fb2de353907402eb9fb8e56fc046f1a837fd8497))
* m of n scripting poc ([#6377](https://github.com/tari-project/tari/issues/6377)) ([fc744d0](https://github.com/tari-project/tari/commit/fc744d0806e8fe15b657450c2a99ae9a488f14f6))
* make console wallet ledger default ([#6362](https://github.com/tari-project/tari/issues/6362)) ([4ace36c](https://github.com/tari-project/tari/commit/4ace36c91d0955429f4350f9d4b9371de319984e))
* make stealth one-sided tx's look the same as all other tx's ([#6376](https://github.com/tari-project/tari/issues/6376)) ([2bd58c2](https://github.com/tari-project/tari/commit/2bd58c235e6d89f5d836c66cc3e2e056fc40543d))
* remove ablity to send 1-sided tx ([#6367](https://github.com/tari-project/tari/issues/6367)) ([b773173](https://github.com/tari-project/tari/commit/b773173decf6065de0f52dfa5b377c973fd97498))


### Bug Fixes

* improve key scanning ([#6374](https://github.com/tari-project/tari/issues/6374)) ([43b2317](https://github.com/tari-project/tari/commit/43b2317e8fea146d9446e150b97b09cfe41bea4d))
* keep alpha key constant ([#6375](https://github.com/tari-project/tari/issues/6375)) ([f5e88e9](https://github.com/tari-project/tari/commit/f5e88e9e65d5253305691dcc1e9306185c2c3c1b))
* make tx id random ([#6380](https://github.com/tari-project/tari/issues/6380)) ([59a3440](https://github.com/tari-project/tari/commit/59a344004e198eda77c9883d82dbc137741cebf4))
* update curve library ([#6381](https://github.com/tari-project/tari/issues/6381)) ([498816d](https://github.com/tari-project/tari/commit/498816d8a8748af10e84122d39012b3a4d6b4a63))

## [1.0.0-pre.14](https://github.com/tari-project/tari/compare/v1.0.0-pre.13...v1.0.0-pre.14) (2024-06-03)


### ⚠ BREAKING CHANGES

* add payment id (#6340)
* new tari address scheme (#6353)
* change position calculation in MTparams for mergemining (#6339)
*  monero merkle tree params (#6336)
* update key manager hasher labels (#6329)

### Features

* add default message tag ([#6355](https://github.com/tari-project/tari/issues/6355)) ([ef387d7](https://github.com/tari-project/tari/commit/ef387d720ae1b092d0ebe4459fafc27a241368f8))
* add payment id ([#6340](https://github.com/tari-project/tari/issues/6340)) ([ec4e5e9](https://github.com/tari-project/tari/commit/ec4e5e953b86aa3e99e65f428997682674707d4a))
* adjust block sync timeouts ([#6342](https://github.com/tari-project/tari/issues/6342)) ([16ca4b5](https://github.com/tari-project/tari/commit/16ca4b5dc8b5e02629dd02d6839edad189d23956))
* chat ffi find by message ([#6354](https://github.com/tari-project/tari/issues/6354)) ([28c7659](https://github.com/tari-project/tari/commit/28c76596920be88eb7b2077e6bd0645e4c5ae4a3))
* fix base node console display ([#6341](https://github.com/tari-project/tari/issues/6341)) ([df0d801](https://github.com/tari-project/tari/commit/df0d8011d9f55f087478b0795ed0c1657b3552af))
* generate script challenge on the ledger ([#6344](https://github.com/tari-project/tari/issues/6344)) ([34db82d](https://github.com/tari-project/tari/commit/34db82dcccc2c4bb3c9a999518cd2f5381314b07))
* improve initial connection times ([#6343](https://github.com/tari-project/tari/issues/6343)) ([64e650b](https://github.com/tari-project/tari/commit/64e650bd61762df2b014b1dbcd7e689cd72e0c62))
* ledger blind sign ([#6264](https://github.com/tari-project/tari/issues/6264)) ([301ea00](https://github.com/tari-project/tari/commit/301ea00fcc0664f00428828ce710bebc9491350a))
* limit script max size ([#6364](https://github.com/tari-project/tari/issues/6364)) ([0fd2efe](https://github.com/tari-project/tari/commit/0fd2efe69298e981eec7839df5d7d0e5135d7386))
* limit wallet base node peer outbound connections ([#6307](https://github.com/tari-project/tari/issues/6307)) ([79fcd03](https://github.com/tari-project/tari/commit/79fcd03a36f1bd81f252b1db52acc5ecc9152e61))
* new tari address scheme ([#6353](https://github.com/tari-project/tari/issues/6353)) ([4c0ce46](https://github.com/tari-project/tari/commit/4c0ce46a3988d7d1de84f9b449a4e2c8a364ce45))
* remove chunking from rpc ([#6345](https://github.com/tari-project/tari/issues/6345)) ([82f0d6a](https://github.com/tari-project/tari/commit/82f0d6af77841fae088f07fc1b89005377571ed8))
* remove wallet type from config ([#6357](https://github.com/tari-project/tari/issues/6357)) ([f927d69](https://github.com/tari-project/tari/commit/f927d69ac475c5b4a66f107bcdb7a57b7c8db75c))
* split message to have dedicated to and from fields ([#6358](https://github.com/tari-project/tari/issues/6358)) ([c24cc15](https://github.com/tari-project/tari/commit/c24cc1515d3e8980cf67564b11a78a5fabc30b08))
* update key manager hasher labels ([#6329](https://github.com/tari-project/tari/issues/6329)) ([ae63bab](https://github.com/tari-project/tari/commit/ae63babfde7f4e4528ed63b1ffec96425da79593))


### Bug Fixes

*  monero merkle tree params ([#6336](https://github.com/tari-project/tari/issues/6336)) ([9920916](https://github.com/tari-project/tari/commit/9920916f891fbd26759f7cb4912701189b7579a1))
* atomic swap ([#6360](https://github.com/tari-project/tari/issues/6360)) ([01f93ab](https://github.com/tari-project/tari/commit/01f93ab62aa468869d51ed1afa17e103cf948a8f))
* change position calculation in MTparams for mergemining ([#6339](https://github.com/tari-project/tari/issues/6339)) ([1d6e0d8](https://github.com/tari-project/tari/commit/1d6e0d84c9553fbb3479e2605e6122d9dd1791db))
* new monero release for mr support in monero ([#6335](https://github.com/tari-project/tari/issues/6335)) ([3c58600](https://github.com/tari-project/tari/commit/3c58600fcf43030d7a75343a51f6aa945e8b04d1))

## [1.0.0-pre.13](https://github.com/tari-project/tari/compare/v1.0.0-pre.12...v1.0.0-pre.13) (2024-05-07)


### ⚠ BREAKING CHANGES

* remove user agent config option (#6320)
* update emojis to match yat emojis (#6288)

### Features

* add check to verify mempool state ([#6316](https://github.com/tari-project/tari/issues/6316)) ([925d29a](https://github.com/tari-project/tari/commit/925d29a20cf3e9e1dc7d32b512e2113c70b110fb))
* add sent at timestamp to chat messages ([#6314](https://github.com/tari-project/tari/issues/6314)) ([4adcb26](https://github.com/tari-project/tari/commit/4adcb26544e897ade7c02b5d9d1e432b1ae69df5))
* esmeralda testnet reset ([#6311](https://github.com/tari-project/tari/issues/6311)) ([b7b0ea3](https://github.com/tari-project/tari/commit/b7b0ea3b0c25638fc3e0addb0d2f7f0979545ed2))
* remove user agent config option ([#6320](https://github.com/tari-project/tari/issues/6320)) ([6b21e05](https://github.com/tari-project/tari/commit/6b21e0592412c632db774e0f1292f302f91cd3c9))
* update emojis to match yat emojis ([#6288](https://github.com/tari-project/tari/issues/6288)) ([cf579f5](https://github.com/tari-project/tari/commit/cf579f527c31912c0a1105fa3b51aa2b63c29407))
* updates the emoji ID API to be more idiomatic ([#6287](https://github.com/tari-project/tari/issues/6287)) ([f538714](https://github.com/tari-project/tari/commit/f538714801f6ab61f20a297c8714385a27e1aca2))


### Bug Fixes

* change mmproxy to select new monerod on error ([#6321](https://github.com/tari-project/tari/issues/6321)) ([2a9250b](https://github.com/tari-project/tari/commit/2a9250b91a1134df675203ea5c7c43deb2abdc61))
* **comms/core:** upgrade to yamux 0.13 ([#6317](https://github.com/tari-project/tari/issues/6317)) ([1b5e217](https://github.com/tari-project/tari/commit/1b5e21757cfc99e8876c3a4c6dc20c85e886bb72))
* potential overflow of coinbase calc ([#6306](https://github.com/tari-project/tari/issues/6306)) ([030d389](https://github.com/tari-project/tari/commit/030d389768f6e79a1e2319eb13d44ccb4392be55))
* reload old wallets ([#6308](https://github.com/tari-project/tari/issues/6308)) ([4cc082d](https://github.com/tari-project/tari/commit/4cc082debdfc0e284a92b57f318165a04d61ce07))

## [1.0.0-pre.12](https://github.com/tari-project/tari/compare/v1.0.0-pre.11a...v1.0.0-pre.12) (2024-04-22)


### ⚠ BREAKING CHANGES

* update new block proto to support multiple coinbases (#6266)
* avoid `Encryptable` domain collisions (#6275)
* change grpc deny to allow (#6218)

### Features

* add bad block reason ([#6235](https://github.com/tari-project/tari/issues/6235)) ([6dbfd79](https://github.com/tari-project/tari/commit/6dbfd798ee60bbaac8d8fa33301ff52075a191ec))
* add dynamic growth to lmdb ([#6231](https://github.com/tari-project/tari/issues/6231)) ([f842c76](https://github.com/tari-project/tari/commit/f842c7698fc4758b14be208be6577267312989e7))
* add monerod detection as an option to the merge mining proxy ([#6248](https://github.com/tari-project/tari/issues/6248)) ([93e8099](https://github.com/tari-project/tari/commit/93e80990922f17e4b0444f7cf7cf6168d423c676))
* add validation for zero confirmation block sync ([#6237](https://github.com/tari-project/tari/issues/6237)) ([55077ce](https://github.com/tari-project/tari/commit/55077ce064ff75e366de375307097f100705c3c8))
* allow wallet type from db to have preference ([#6245](https://github.com/tari-project/tari/issues/6245)) ([70319cd](https://github.com/tari-project/tari/commit/70319cd7c45eb991600955e7c3108c8486443554))
* cache new block template ([#6222](https://github.com/tari-project/tari/issues/6222)) ([e0ad342](https://github.com/tari-project/tari/commit/e0ad342bffd929fdf2540a63c0e8cf90f2868ac3))
* improve lmdb dynamic growth ([#6242](https://github.com/tari-project/tari/issues/6242)) ([b48a830](https://github.com/tari-project/tari/commit/b48a830ed40ff2194e919dcee6126e9353edffbf))
* improve node and wallet connection times ([#6284](https://github.com/tari-project/tari/issues/6284)) ([fc55bf9](https://github.com/tari-project/tari/commit/fc55bf932324beaf501f5ff80388cc40b2a44206))
* improve wallet sql queries ([#6232](https://github.com/tari-project/tari/issues/6232)) ([0290204](https://github.com/tari-project/tari/commit/02902041d0f6d8f614897ec7d0f4149f01c214b8))
* keep smt memory ([#6265](https://github.com/tari-project/tari/issues/6265)) ([7e79380](https://github.com/tari-project/tari/commit/7e79380a01f0a802c13c16a3aa1c6c7953c2d9bb))
* ledger key manager interface ([#5644](https://github.com/tari-project/tari/issues/5644)) ([0d66126](https://github.com/tari-project/tari/commit/0d661260cc5767d0caae067cd1825ef772abbe9f))
* new template with coinbase call ([#6226](https://github.com/tari-project/tari/issues/6226)) ([148e398](https://github.com/tari-project/tari/commit/148e398ddd7c6a232f4246e80b6f938080163023))
* optimize transaction validation db queries ([#6196](https://github.com/tari-project/tari/issues/6196)) ([213a885](https://github.com/tari-project/tari/commit/213a8858518332d204e6f2ad34815eba2d69bde6))
* prevent mempool panic ([#6239](https://github.com/tari-project/tari/issues/6239)) ([5380e1f](https://github.com/tari-project/tari/commit/5380e1face2799f762145bfa238f1c719d831f2e))
* remove template blocking call ([#6220](https://github.com/tari-project/tari/issues/6220)) ([01d79e0](https://github.com/tari-project/tari/commit/01d79e09aed7e3cf256b1f8a5caad391736ea78c))
* show warning when GRPC method is disallowed ([#6246](https://github.com/tari-project/tari/issues/6246)) ([0019c11](https://github.com/tari-project/tari/commit/0019c1128db5dfaea1a63c2807b9c845d5e0ef09))
* update new block proto to support multiple coinbases ([#6266](https://github.com/tari-project/tari/issues/6266)) ([f58ef12](https://github.com/tari-project/tari/commit/f58ef129177b653bf4b40d675b8977537a720235))


### Bug Fixes

* avoid `Encryptable` domain collisions ([#6275](https://github.com/tari-project/tari/issues/6275)) ([39a3fba](https://github.com/tari-project/tari/commit/39a3fbacf28142c8fd2615d4e07bdd2d489b1da4))
* base node write tor address ([#6210](https://github.com/tari-project/tari/issues/6210)) ([019a909](https://github.com/tari-project/tari/commit/019a9093c450157d3a00661b0330c21f394c5a5f))
* change grpc deny to allow ([#6218](https://github.com/tari-project/tari/issues/6218)) ([7665067](https://github.com/tari-project/tari/commit/7665067ef99893fc0d33996f5acbaa8fa164e844))
* **chat:** metadata panic ([#6247](https://github.com/tari-project/tari/issues/6247)) ([492e00e](https://github.com/tari-project/tari/commit/492e00ecd3ea4400d1ca31e4169c6e7452a1b6e9))
* improve wallet connection response time ([#6286](https://github.com/tari-project/tari/issues/6286)) ([8f1eac6](https://github.com/tari-project/tari/commit/8f1eac60598f16a4839f594d50d8fc6fbf25e92d))
* potential in panic message_vector_get_at ([#6233](https://github.com/tari-project/tari/issues/6233)) ([2867454](https://github.com/tari-project/tari/commit/2867454f7480edd6b23e1430efa9af57d6b43c61))
* wallet ffi type incorrect ([#6290](https://github.com/tari-project/tari/issues/6290)) ([b5bda7c](https://github.com/tari-project/tari/commit/b5bda7ccffd569f627ed41cb65d060032a58510f))

## [1.0.0-pre.11a](https://github.com/tari-project/tari/compare/v1.0.0-pre.11...v1.0.0-pre.11a) (2024-03-12)


### Bug Fixes

* downgrade crossterm for windows compatibility ([#6204](https://github.com/tari-project/tari/issues/6204)) ([243243d](https://github.com/tari-project/tari/commit/243243dd7d7030010662f0d514097230d905a4cc))

## [1.0.0-pre.11](https://github.com/tari-project/tari/compare/v1.0.0-pre.10...v1.0.0-pre.11) (2024-03-11)


### ⚠ BREAKING CHANGES

* New gen block

## [1.0.0-pre.10](https://github.com/tari-project/tari/compare/v1.0.0-pre.9...v1.0.0-pre.10) (2024-03-11)


### ⚠ BREAKING CHANGES

* change split to 50-50 (#6188)
* implement inflating tail emission (#6160)
* changes balance query (#6158)

### Features

* change split to 50-50 ([#6188](https://github.com/tari-project/tari/issues/6188)) ([3b7842a](https://github.com/tari-project/tari/commit/3b7842acb12cfea76652b48c400488e436418d0f))
* expose extra_data field to wallet ffi ([#6191](https://github.com/tari-project/tari/issues/6191)) ([2f2b139](https://github.com/tari-project/tari/commit/2f2b1391284f4a6ffcacb7a6d5e880f6c51cc8a3))
* implement inflating tail emission ([#6160](https://github.com/tari-project/tari/issues/6160)) ([63b1f68](https://github.com/tari-project/tari/commit/63b1f6864ef080f9eef9ba9d6a600ab86c8791c5)), closes [#6122](https://github.com/tari-project/tari/issues/6122) [#6131](https://github.com/tari-project/tari/issues/6131)
* lazily evaluate for new random_x template ([#6170](https://github.com/tari-project/tari/issues/6170)) ([d220643](https://github.com/tari-project/tari/commit/d220643b1596955c499bf39df2c58c3052d92724))
* limit transaction size ([#6154](https://github.com/tari-project/tari/issues/6154)) ([abd64d8](https://github.com/tari-project/tari/commit/abd64d8725f7e94b80bbfcbd97c58d9988571087))
* make the make_it_rain submission rate a float ([#6180](https://github.com/tari-project/tari/issues/6180)) ([75d773b](https://github.com/tari-project/tari/commit/75d773bba625bb513c7b7bcef0cd6e9b9dda6c83))
* mining ffi add coinbase add ([#6183](https://github.com/tari-project/tari/issues/6183)) ([820e936](https://github.com/tari-project/tari/commit/820e93676555bc35183470db6bbf3a5fd99eda02))
* multi-network ci ([#6162](https://github.com/tari-project/tari/issues/6162)) ([8990b57](https://github.com/tari-project/tari/commit/8990b575cd4df01c1a3e5e9385e13a9ce3b9ddd4))
* wallet ffi use dns ([#6152](https://github.com/tari-project/tari/issues/6152)) ([464f2c3](https://github.com/tari-project/tari/commit/464f2c3bc8495bf4a08e7292829726e8f9e8c747))


### Bug Fixes

* add .h file to mining helper ([#6194](https://github.com/tari-project/tari/issues/6194)) ([237e6b9](https://github.com/tari-project/tari/commit/237e6b963edd3e4a8986ed4f9767a16f36aff05e))
* avoid cloning range proofs during verification ([#6166](https://github.com/tari-project/tari/issues/6166)) ([19a824d](https://github.com/tari-project/tari/commit/19a824dea8971f15a7b263122b20e46286f89857))
* changes balance query ([#6158](https://github.com/tari-project/tari/issues/6158)) ([9ccc615](https://github.com/tari-project/tari/commit/9ccc6153b0fedc1cf40bd547c6987143c23b1649))
* fixed make-it-rain delay ([#6165](https://github.com/tari-project/tari/issues/6165)) ([5c5da46](https://github.com/tari-project/tari/commit/5c5da461690684e90ecc12565d674fbca06b5f53))
* hide unmined coinbase ([#6159](https://github.com/tari-project/tari/issues/6159)) ([2ccde17](https://github.com/tari-project/tari/commit/2ccde173834fbbfc617b87001c7364760b81590e))
* horizon sync ([#6197](https://github.com/tari-project/tari/issues/6197)) ([c96be82](https://github.com/tari-project/tari/commit/c96be82efdbb24f448a5efef3076d0b1819ed07e))
* oms validation ([#6161](https://github.com/tari-project/tari/issues/6161)) ([f3d1219](https://github.com/tari-project/tari/commit/f3d12196530f9bf7c266cba9eff014cba04cecbb))
* remove extra range proof verifications ([#6190](https://github.com/tari-project/tari/issues/6190)) ([57330bf](https://github.com/tari-project/tari/commit/57330bf7e0be7d2d4f325e8009d3b10568f3acad))
* rewind bug causing SMT to be broken ([#6172](https://github.com/tari-project/tari/issues/6172)) ([4cb61a3](https://github.com/tari-project/tari/commit/4cb61a33c60fe18706aae4700e301484abe62471))
* wallet validation during reorgs ([#6173](https://github.com/tari-project/tari/issues/6173)) ([97fc7b3](https://github.com/tari-project/tari/commit/97fc7b382a078ed2178c650214cb9803daeea87f))

## [1.0.0-pre.9](https://github.com/tari-project/tari/compare/v1.0.0-pre.8...v1.0.0-pre.9) (2024-02-20)


### ⚠ BREAKING CHANGES

* change proof of work to be dependant on target difficulty (#6156)

### Features

* add import tx method ([#6132](https://github.com/tari-project/tari/issues/6132)) ([f3d9121](https://github.com/tari-project/tari/commit/f3d91212e1e3a1e450b5f8e71ceacf2673cfc8c2))
* allow ffi to see lock height ([#6140](https://github.com/tari-project/tari/issues/6140)) ([48af0b8](https://github.com/tari-project/tari/commit/48af0b8615c80019ab1cf38f995a422cb999459e))
* change CLI  get_block to search orphans ([#6153](https://github.com/tari-project/tari/issues/6153)) ([ae1e379](https://github.com/tari-project/tari/commit/ae1e3796d98e55ceb3642128d659c4e181108b85))
* change proof of work to be dependant on target difficulty ([#6156](https://github.com/tari-project/tari/issues/6156)) ([feb634c](https://github.com/tari-project/tari/commit/feb634cd260a910228e0e9de45c9024b1990683f))
* check chain metadata ([#6146](https://github.com/tari-project/tari/issues/6146)) ([8a16f7b](https://github.com/tari-project/tari/commit/8a16f7ba83fd200618814b2eaf66c88c5b1dfb79))
* turn off node metrics by default ([#6073](https://github.com/tari-project/tari/issues/6073)) ([5ed661c](https://github.com/tari-project/tari/commit/5ed661c840795c3419369e865c8969ef7d49aacb))


### Bug Fixes

* balanced binary merkle tree merged proof ([#6144](https://github.com/tari-project/tari/issues/6144)) ([4d01653](https://github.com/tari-project/tari/commit/4d01653e6780241edfe732761d63d4218a2f742d))
* wallet clear short term output ([#6151](https://github.com/tari-project/tari/issues/6151)) ([ac6997a](https://github.com/tari-project/tari/commit/ac6997af1a1d9828a93064e849df3dcc4ba019ee))

## [1.0.0-pre.8](https://github.com/tari-project/tari/compare/v1.0.0-pre.7...v1.0.0-pre.8) (2024-02-06)


### Bug Fixes

* **comms:** correctly initialize hidden service ([#6124](https://github.com/tari-project/tari/issues/6124)) ([0584782](https://github.com/tari-project/tari/commit/058478255a93e7d50d95c8ac8c196069f76b994b))
* **libtor:** prevent metrics port conflict ([#6125](https://github.com/tari-project/tari/issues/6125)) ([661af51](https://github.com/tari-project/tari/commit/661af5177863f37f0b01c9846dccc7d24f873fc5))

## [1.0.0-pre.7](https://github.com/tari-project/tari/compare/v1.0.0-pre.5...v1.0.0-pre.7) (2024-02-02)


### ⚠ BREAKING CHANGES

* fix horizon sync after smt upgrade (#6006)

### Features

* add search kernels method to nodejs client ([#6082](https://github.com/tari-project/tari/issues/6082)) ([0190221](https://github.com/tari-project/tari/commit/019022149d94afb3c0ed3f75490dd777d60bad1c))
* do validation after adding utxos and txs ([#6114](https://github.com/tari-project/tari/issues/6114)) ([7d886e6](https://github.com/tari-project/tari/commit/7d886e6c85e463a4f7f4dacc5115e625bb1f37f5))
* export transaction ([#6111](https://github.com/tari-project/tari/issues/6111)) ([70d5ad3](https://github.com/tari-project/tari/commit/70d5ad3b4f8a1b8efb83a868102b7c846f2bd50c))
* fix horizon sync after smt upgrade ([#6006](https://github.com/tari-project/tari/issues/6006)) ([b6b80f6](https://github.com/tari-project/tari/commit/b6b80f6ee9b91255815bd2a66f51425c3a628dcf))
* initial horizon sync from prune node ([#6109](https://github.com/tari-project/tari/issues/6109)) ([2987621](https://github.com/tari-project/tari/commit/2987621b2cef6d3b852ed9a1f4215f19b9838e0f))
* new release ([#6105](https://github.com/tari-project/tari/issues/6105)) ([554a3b2](https://github.com/tari-project/tari/commit/554a3b23d887eac81be288b2b8651019a6097458))
* prevent runtime error with compact error input ([#6096](https://github.com/tari-project/tari/issues/6096)) ([69421f5](https://github.com/tari-project/tari/commit/69421f5ef97f0ba4c194162bca0b367dc7714ffe))
* smt verification ([#6115](https://github.com/tari-project/tari/issues/6115)) ([78a9348](https://github.com/tari-project/tari/commit/78a93480bc00235cbf221ff977f7d87f8008226a))
* update api ([#6101](https://github.com/tari-project/tari/issues/6101)) ([47e73ac](https://github.com/tari-project/tari/commit/47e73ac2b692bbfc924a4329e29597e49f84af0f))
* update codeowners ([#6088](https://github.com/tari-project/tari/issues/6088)) ([58a131d](https://github.com/tari-project/tari/commit/58a131d302fd7295134c708e75a0b788205d287e))
* wallet add restart validation to start ([#6113](https://github.com/tari-project/tari/issues/6113)) ([5c236ce](https://github.com/tari-project/tari/commit/5c236ce9928acd3aa212adab716c93f05e8cac9d))


### Bug Fixes

* faster tor startup ([#6092](https://github.com/tari-project/tari/issues/6092)) ([a2872bb](https://github.com/tari-project/tari/commit/a2872bba188c456578ed5b5ad5eb2e37e26a46e6))
* make monero extra data less strict ([#6117](https://github.com/tari-project/tari/issues/6117)) ([38b9113](https://github.com/tari-project/tari/commit/38b9113375bb90d667718f406e796f6a0e021861))

## [1.0.0-pre.6](https://github.com/tari-project/tari/compare/v1.0.0-pre.5...v1.0.0-pre.6) (2024-01-29)


### Features

* add search kernels method to nodejs client ([#6082](https://github.com/tari-project/tari/issues/6082)) ([0190221](https://github.com/tari-project/tari/commit/019022149d94afb3c0ed3f75490dd777d60bad1c))
* prevent runtime error with compact error input ([#6096](https://github.com/tari-project/tari/issues/6096)) ([69421f5](https://github.com/tari-project/tari/commit/69421f5ef97f0ba4c194162bca0b367dc7714ffe))
* update api ([#6101](https://github.com/tari-project/tari/issues/6101)) ([47e73ac](https://github.com/tari-project/tari/commit/47e73ac2b692bbfc924a4329e29597e49f84af0f))
* update codeowners ([#6088](https://github.com/tari-project/tari/issues/6088)) ([58a131d](https://github.com/tari-project/tari/commit/58a131d302fd7295134c708e75a0b788205d287e))


### Bug Fixes

* faster tor startup ([#6092](https://github.com/tari-project/tari/issues/6092)) ([a2872bb](https://github.com/tari-project/tari/commit/a2872bba188c456578ed5b5ad5eb2e37e26a46e6))

## [1.0.0-pre.5](https://github.com/tari-project/tari/compare/v1.0.0-pre.4...v1.0.0-pre.5) (2024-01-18)


### Features

* add tari address as valid string for discovering a peer ([#6075](https://github.com/tari-project/tari/issues/6075)) ([a4c5bc2](https://github.com/tari-project/tari/commit/a4c5bc2c6c08a5d09b58f13ed9acf561e55478fc))
* make all apps non interactive ([#6049](https://github.com/tari-project/tari/issues/6049)) ([bafd7e7](https://github.com/tari-project/tari/commit/bafd7e7baadd0f8b82ca8205ec3f18342d74e92a))
* make libtor on by default for nix builds ([#6060](https://github.com/tari-project/tari/issues/6060)) ([b5e0d06](https://github.com/tari-project/tari/commit/b5e0d0639c540177373b7faa9c2fade64581e46d))


### Bug Fixes

* fix small error in config.toml ([#6052](https://github.com/tari-project/tari/issues/6052)) ([6518a60](https://github.com/tari-project/tari/commit/6518a60dce9a4b8ace6c5cc4b1ee79045e364e0e))
* tms validation correctly updating ([#6079](https://github.com/tari-project/tari/issues/6079)) ([34222a8](https://github.com/tari-project/tari/commit/34222a88bd1746869e67ccde9c2f7529862f3b5d))
* wallet coinbases not validated correctly ([#6074](https://github.com/tari-project/tari/issues/6074)) ([bb66df1](https://github.com/tari-project/tari/commit/bb66df13bcf3d00082e35f7305b1fde72d4ace2a))

## [1.0.0-pre.4](https://github.com/tari-project/tari/compare/v1.0.0-pre.2...v1.0.0-pre.4) (2023-12-14)


### Features

* fix windows installer ([#6043](https://github.com/tari-project/tari/issues/6043)) ([c37a0a8](https://github.com/tari-project/tari/commit/c37a0a89726eec765c9c10d3da0c990d339de9b9))
* side load chat ([#6042](https://github.com/tari-project/tari/issues/6042)) ([d729c45](https://github.com/tari-project/tari/commit/d729c458b17406d9f5dbb8982a9bf5604f39c63c))


### Bug Fixes


## [1.0.0-pre.3](https://github.com/tari-project/tari/compare/v1.0.0-pre.2...v1.0.0-pre.3) (2023-12-12)


### Features

* console wallet use dns seeds ([#6034](https://github.com/tari-project/tari/issues/6034)) ([b194954](https://github.com/tari-project/tari/commit/b194954f489bd8ac234993e65463a24808dce8f2))
* update tests and constants ([#6028](https://github.com/tari-project/tari/issues/6028)) ([d558206](https://github.com/tari-project/tari/commit/d558206ea62c12f3258ede8cfcbf9d44f139ccdd))


### Bug Fixes

* remove duplicate config settings ([#6029](https://github.com/tari-project/tari/issues/6029)) ([662af28](https://github.com/tari-project/tari/commit/662af28bf811c771cf0fdf9b583c1296a2283188))

## [1.0.0-pre.2](https://github.com/tari-project/tari/compare/v1.0.0-pre.1...v1.0.0-pre.2) (2023-12-08)


### Bug Fixes

* chat build ([#6026](https://github.com/tari-project/tari/issues/6026)) ([15793b7](https://github.com/tari-project/tari/commit/15793b7e4dfdcaaad6ec90e357348daf42300eab))

## [1.0.0-pre.1](https://github.com/tari-project/tari/compare/v1.0.0-pre.0...v1.0.0-pre.1) (2023-12-08)


### ⚠ BREAKING CHANGES

* update status (#6008)

### Features

*  hazop findings ([#6020](https://github.com/tari-project/tari/issues/6020)) ([a68d0dd](https://github.com/tari-project/tari/commit/a68d0dd2fb7719ae99bcd2b62980b5f37d66284a))
* add miner input processing ([#6016](https://github.com/tari-project/tari/issues/6016)) ([26f5b60](https://github.com/tari-project/tari/commit/26f5b6044832f737c7019dab0e00d2234aac442f))
* add wallet ffi shutdown tests ([#6007](https://github.com/tari-project/tari/issues/6007)) ([3129ce8](https://github.com/tari-project/tari/commit/3129ce8dd066ea16900ee8add4e608c1890c6545))
* fix hazop findings ([#6017](https://github.com/tari-project/tari/issues/6017)) ([0bc62b4](https://github.com/tari-project/tari/commit/0bc62b4a5b78893a226700226bac01590a543bb8))
* make base node support 1 click mining ([#6019](https://github.com/tari-project/tari/issues/6019)) ([d377269](https://github.com/tari-project/tari/commit/d3772690c36e0dcb6476090fc428e5745298e398))
* update faucets ([#6024](https://github.com/tari-project/tari/issues/6024)) ([394976c](https://github.com/tari-project/tari/commit/394976cc591f9551e1542f2730a8ec299b524229))
* update status ([#6008](https://github.com/tari-project/tari/issues/6008)) ([e19ce15](https://github.com/tari-project/tari/commit/e19ce15549b138d462060997d40147bad39a1871))


### Bug Fixes

* **chat:** chat client possible panics ([#6015](https://github.com/tari-project/tari/issues/6015)) ([cf66c51](https://github.com/tari-project/tari/commit/cf66c51483f4b2744221fb652f3b32340d2ee693))

## [1.0.0-pre.0](https://github.com/tari-project/tari/compare/v0.53.0-pre.0...v1.0.0-pre.0) (2023-12-01)


### ⚠ BREAKING CHANGES

* new faucet for esmeralda (#6001)
* dont store entire monero coinbase transaction (#5991)
* ups the min difficulty (#5999)
* network specific domain hashers (#5980)
* add aux chain support for merge mining (#5976)
* disable console wallet grpc (#5988)
* add one-sided coinbase payments (#5967)
* fix opcode signatures (#5966)
* remove mutable mmr (#5954)
* move kernel MMR position to `u64` (#5956)
* standardize gRPC authentication and mitigate DoS (#5936)
* fix difficulty overflow (#5935)

### Features

* add aux chain support for merge mining ([#5976](https://github.com/tari-project/tari/issues/5976)) ([6723dc7](https://github.com/tari-project/tari/commit/6723dc7a88b2c1e40efe51259cb26e12638b9668))
* add constant time comparison for grpc authentication ([#5902](https://github.com/tari-project/tari/issues/5902)) ([2fe44db](https://github.com/tari-project/tari/commit/2fe44db773bbf8ee7c4e306e08973ba25e6af10e))
* add getheaderbyhash method to grpc-js ([#5942](https://github.com/tari-project/tari/issues/5942)) ([ebc4539](https://github.com/tari-project/tari/commit/ebc45398ea7f9eda7f08830cec93f2bf8d4a0e38))
* add one-sided coinbase payments ([#5967](https://github.com/tari-project/tari/issues/5967)) ([89b19f6](https://github.com/tari-project/tari/commit/89b19f6de8f2acf28557ca37feda03af2657cf30))
* bans for bad incoming blocks ([#5934](https://github.com/tari-project/tari/issues/5934)) ([7acc44d](https://github.com/tari-project/tari/commit/7acc44d3dce5d8c9085ae5246a8a0a7487d19516))
* block endless peer stream ([#5951](https://github.com/tari-project/tari/issues/5951)) ([16b325d](https://github.com/tari-project/tari/commit/16b325defc2f42b9b34d3e1fd05a4b6cd6bcf965))
* block wallets from sending if BN connection stale ([#5949](https://github.com/tari-project/tari/issues/5949)) ([18d5f57](https://github.com/tari-project/tari/commit/18d5f57363fb085bfac080a7994cb5ced8c932ab))
* compile out the metrics ([#5944](https://github.com/tari-project/tari/issues/5944)) ([fa2fb27](https://github.com/tari-project/tari/commit/fa2fb27a5834bd56fda62c82a825a7f6d8391fd3))
* create min dust fee setting ([#5947](https://github.com/tari-project/tari/issues/5947)) ([8f5466c](https://github.com/tari-project/tari/commit/8f5466cb1d85518ba80190fa312281321aa721ff))
* disable console wallet grpc ([#5988](https://github.com/tari-project/tari/issues/5988)) ([883de17](https://github.com/tari-project/tari/commit/883de175dadee58c4f49fff9a655cae1a2450b3d))
* dont store entire monero coinbase transaction ([#5991](https://github.com/tari-project/tari/issues/5991)) ([23b10bf](https://github.com/tari-project/tari/commit/23b10bf2d3fdebd296a93eae0aaa5abcd4156de9))
* enable revealed-value proofs ([#5983](https://github.com/tari-project/tari/issues/5983)) ([f3f5879](https://github.com/tari-project/tari/commit/f3f5879903c619a9219c27ce4e77450f4a1b247b))
* fix difficulty overflow ([#5935](https://github.com/tari-project/tari/issues/5935)) ([55bbdf2](https://github.com/tari-project/tari/commit/55bbdf2481bb7522ede5cc3e37ca8cdeb323b4f7))
* grpc over tls ([#5990](https://github.com/tari-project/tari/issues/5990)) ([b80f7e3](https://github.com/tari-project/tari/commit/b80f7e366b14e10b3fb0e9835fb76dd5596d0cf8))
* limit max number of addresses ([#5960](https://github.com/tari-project/tari/issues/5960)) ([40fc940](https://github.com/tari-project/tari/commit/40fc9408161e404a9f4062362fe495de3c2e374f))
* move kernel MMR position to `u64` ([#5956](https://github.com/tari-project/tari/issues/5956)) ([cdd8a31](https://github.com/tari-project/tari/commit/cdd8a3135765c3b5a87027f9a5e0103e737c709a))
* network specific domain hashers ([#5980](https://github.com/tari-project/tari/issues/5980)) ([d7ab283](https://github.com/tari-project/tari/commit/d7ab2838cc08a7c12ccf443697c1560b1ea40b03))
* **node grpc:** add grpc authentication to the node ([#5928](https://github.com/tari-project/tari/issues/5928)) ([3d95e8c](https://github.com/tari-project/tari/commit/3d95e8cb0543f5bdb284f2ea0771e2f03748b71a))
* remove panics from applications ([#5943](https://github.com/tari-project/tari/issues/5943)) ([18c3d0b](https://github.com/tari-project/tari/commit/18c3d0be8123cdc362fdeaed66c45ad17c3e7dfa))
* sender and receiver protocols use bytes (not hex string) in wallet database ([#5950](https://github.com/tari-project/tari/issues/5950)) ([4cbdfec](https://github.com/tari-project/tari/commit/4cbdfec945857c5b7a334962e137d2c8dc4d4c4a))
* warnings for untrusted urls ([#5955](https://github.com/tari-project/tari/issues/5955)) ([e2e278c](https://github.com/tari-project/tari/commit/e2e278c9a4d09f8e0136e9b3ae2f93afc3e9ac4a))


### Bug Fixes

* display ([#5982](https://github.com/tari-project/tari/issues/5982)) ([8cce48c](https://github.com/tari-project/tari/commit/8cce48cd8bd9b6f780376030918972e993fc1ab7))
* fix opcode signatures ([#5966](https://github.com/tari-project/tari/issues/5966)) ([dc26ca6](https://github.com/tari-project/tari/commit/dc26ca6aeeb4196d0496f2977027ac63a4324043))
* fix the windows installer ([#5938](https://github.com/tari-project/tari/issues/5938)) ([3e65a28](https://github.com/tari-project/tari/commit/3e65a28c5e3729024d70e2b7f55910c8c808495c))
* fix the windows installer auto build ([#5939](https://github.com/tari-project/tari/issues/5939)) ([a138b78](https://github.com/tari-project/tari/commit/a138b7892d4b41a460b8dd8b9466f34e90f65469))
* **shutdown:** is_triggered returns up-to-date value without first polling ([#5997](https://github.com/tari-project/tari/issues/5997)) ([49f2053](https://github.com/tari-project/tari/commit/49f20534ec808427d059cde6892adc5597f33391))
* standardize gRPC authentication and mitigate DoS ([#5936](https://github.com/tari-project/tari/issues/5936)) ([623f127](https://github.com/tari-project/tari/commit/623f12768daf8329731249cf7e4c644e338d9700))
* **tariscript:** multisig ordered signatures and pubkeys ([#5961](https://github.com/tari-project/tari/issues/5961)) ([14e334a](https://github.com/tari-project/tari/commit/14e334aff346aae8a081599488135c905c2c1f84))
* update `ToRistrettoPoint` handling ([#5973](https://github.com/tari-project/tari/issues/5973)) ([12e84f4](https://github.com/tari-project/tari/commit/12e84f42ee1842875f72716833e96d0b84460c78))


* new faucet for esmeralda ([#6001](https://github.com/tari-project/tari/issues/6001)) ([4eccc39](https://github.com/tari-project/tari/commit/4eccc392394b03e974b36538096f640d2b98d25d))
* remove mutable mmr ([#5954](https://github.com/tari-project/tari/issues/5954)) ([0855583](https://github.com/tari-project/tari/commit/0855583c9fb138f7d1633c1829a8cf3f23048c49))
* ups the min difficulty ([#5999](https://github.com/tari-project/tari/issues/5999)) ([fc1e555](https://github.com/tari-project/tari/commit/fc1e555edc56c9d01d7e9cb4d2c7cd0421616034))

## [0.53.0-pre.0](https://github.com/tari-project/tari/compare/v0.52.0-pre.2...v0.53.0-pre.0) (2023-11-07)


### ⚠ BREAKING CHANGES

* lmdb flag set wrong on database (#5916)
* add validator mmr size (#5873)
* completed transaction use bytes for transaction protocol (not hex string) in wallet database (#5906)

### Features

* adaptable min difficulty check ([#5896](https://github.com/tari-project/tari/issues/5896)) ([76f323c](https://github.com/tari-project/tari/commit/76f323c67ee3f46d772b85c410a1c49376348195))
* add robustness to monero block extra field handling ([#5826](https://github.com/tari-project/tari/issues/5826)) ([597b9ef](https://github.com/tari-project/tari/commit/597b9ef7698ef705d550f6d3ecb1c27dbea79636))
* add validator mmr size ([#5873](https://github.com/tari-project/tari/issues/5873)) ([fd51045](https://github.com/tari-project/tari/commit/fd510452c0bf9eefcc4117f378c6434aea7b9fd1))
* completed transaction use bytes for transaction protocol (not hex string) in wallet database ([#5906](https://github.com/tari-project/tari/issues/5906)) ([61256cd](https://github.com/tari-project/tari/commit/61256cde3630f8d81e5648b1f5038ed6e847b9c2))


### Bug Fixes

* lmdb flag set wrong on database ([#5916](https://github.com/tari-project/tari/issues/5916)) ([60efd35](https://github.com/tari-project/tari/commit/60efd353973a87b1e0cebc7246649a38b5731051))
* **tariscript:** protect compare and check height from underflows ([#5872](https://github.com/tari-project/tari/issues/5872)) ([aa2ae10](https://github.com/tari-project/tari/commit/aa2ae1066818c1776bd268932fbd3be09f21bf0e))

## [0.52.0-pre.2](https://github.com/tari-project/tari/compare/v0.52.0-pre.1...v0.52.0-pre.2) (2023-11-02)


### ⚠ BREAKING CHANGES

* replace utxo MMR with SMT (#5854)
* update key parsing (#5900)
* **proto:** remove proto timestamp wrapper types (#5833)
* **proto:** remove proto bytes for std bytes (#5835)
* upgrade bitflags crate (#5831)
* improve block add where many orphan chain tips existed (#5763)

### Features

* add (de)serialize to BalancedBinaryMerkleTree ([#5744](https://github.com/tari-project/tari/issues/5744)) ([c53ec06](https://github.com/tari-project/tari/commit/c53ec065b6f7893fe1a5d3a3ccde826fa09e438f))
* add config for grpc server methods ([#5886](https://github.com/tari-project/tari/issues/5886)) ([a3d7cf7](https://github.com/tari-project/tari/commit/a3d7cf771663d2b3c3585796ef502ab00f569ba0))
* add insert function to SMT ([#5776](https://github.com/tari-project/tari/issues/5776)) ([5901b4a](https://github.com/tari-project/tari/commit/5901b4af9fe307cdc379979155961d34dcf8c098))
* add overflow checks to change and fee calculations ([#5834](https://github.com/tari-project/tari/issues/5834)) ([9725fbd](https://github.com/tari-project/tari/commit/9725fbddf1ee7047d2e7698f4ee1975ce22aa605))
* allow multiple initial sync peers ([#5890](https://github.com/tari-project/tari/issues/5890)) ([e1c504a](https://github.com/tari-project/tari/commit/e1c504a3d9b9affafb3221e46831d818cbdcc45a))
* apply obscure_error_if_true consistenlty ([#5892](https://github.com/tari-project/tari/issues/5892)) ([1864203](https://github.com/tari-project/tari/commit/1864203c224611cdcac71adbae83e37161ce0a5c))
* ban bad block-sync peers ([#5871](https://github.com/tari-project/tari/issues/5871)) ([5c2781e](https://github.com/tari-project/tari/commit/5c2781e86be8efacab52c93a0bc2ee662ca56ec8))
* chat ffi verbose logging options ([#5789](https://github.com/tari-project/tari/issues/5789)) ([24b4324](https://github.com/tari-project/tari/commit/24b4324f3d5b4386a3df68952fb834d58fa5217d))
* chatffi simpler callbacks and managed identity and db ([#5681](https://github.com/tari-project/tari/issues/5681)) ([79ab584](https://github.com/tari-project/tari/commit/79ab584100bc6899445fc3789d6e3312a06d21e8))
* **chatffi:** better message metadata parsing ([#5820](https://github.com/tari-project/tari/issues/5820)) ([9a43eab](https://github.com/tari-project/tari/commit/9a43eab2e81aaaa0a5ad53b3dc5d9388b9d43452))
* **chatffi:** get conversationalists ([#5849](https://github.com/tari-project/tari/issues/5849)) ([d9e8e22](https://github.com/tari-project/tari/commit/d9e8e22846cc0974abcfe19ab32b41299c0a500a))
* **chatffi:** message metadata ([#5766](https://github.com/tari-project/tari/issues/5766)) ([a9b730a](https://github.com/tari-project/tari/commit/a9b730aaa2e44dbba7c546b0d78ad0fef4884d29))
* **chatffi:** tor configuration ([#5752](https://github.com/tari-project/tari/issues/5752)) ([1eeb4a9](https://github.com/tari-project/tari/commit/1eeb4a9abbc29ec16593b1c6bec675b928e7b177))
* **chat:** read receipt feature ([#5824](https://github.com/tari-project/tari/issues/5824)) ([d81fe7d](https://github.com/tari-project/tari/commit/d81fe7d39fdc120665b90e18163151bdb938beee))
* cli add list of vns for next epoch ([#5743](https://github.com/tari-project/tari/issues/5743)) ([d2a0c8c](https://github.com/tari-project/tari/commit/d2a0c8cc935bb648460f8095c5f2f7125e642169))
* **comms:** allow multiple messaging protocol instances ([#5748](https://github.com/tari-project/tari/issues/5748)) ([3fba04e](https://github.com/tari-project/tari/commit/3fba04ec862bf405e96e09b5cc38a5d572b77244))
* consistent handling of edge cases for header sync ([#5837](https://github.com/tari-project/tari/issues/5837)) ([3e1ec1f](https://github.com/tari-project/tari/commit/3e1ec1f1fe70b82ed0f7517d91eb9f3f352cbe97))
* enable multiple coinbase utxos ([#5879](https://github.com/tari-project/tari/issues/5879)) ([49e5c9c](https://github.com/tari-project/tari/commit/49e5c9c2fec823f0958a28e5c110cc3f34ba48d6))
* failure of min difficulty should not add block to list of bad blocks ([#5805](https://github.com/tari-project/tari/issues/5805)) ([38dc014](https://github.com/tari-project/tari/commit/38dc014405eb6887210861bd533f2b1dd17f48c2))
* improve block add where many orphan chain tips existed ([#5763](https://github.com/tari-project/tari/issues/5763)) ([19b3f21](https://github.com/tari-project/tari/commit/19b3f217aee6818678ed45082d910f1a2335a9ec))
* make prc errors ban-able for sync ([#5884](https://github.com/tari-project/tari/issues/5884)) ([4ca664e](https://github.com/tari-project/tari/commit/4ca664e5933f2266f594ecccf545d0eec3b18b40))
* prevent possible division by zero in difficulty calculation ([#5828](https://github.com/tari-project/tari/issues/5828)) ([f85a878](https://github.com/tari-project/tari/commit/f85a8785de49dda05b3dc54dfda4f5081424e06f))
* print warning for wallets in direct send only ([#5883](https://github.com/tari-project/tari/issues/5883)) ([6d8686d](https://github.com/tari-project/tari/commit/6d8686dc40ef701fe980698c30347da5b690de07))
* reduce timeouts and increase bans ([#5882](https://github.com/tari-project/tari/issues/5882)) ([df9bc9a](https://github.com/tari-project/tari/commit/df9bc9a912fe6e7c750e34a3dd7bd6796c6d758f))
* replace utxo MMR with SMT ([#5854](https://github.com/tari-project/tari/issues/5854)) ([ca74c29](https://github.com/tari-project/tari/commit/ca74c29db7264413dc3e6542b599db9760993170))
* up the timeout for comms ([#5758](https://github.com/tari-project/tari/issues/5758)) ([1054868](https://github.com/tari-project/tari/commit/1054868248342d0a07077d441151dc48adbfddf3))
* update key parsing ([#5900](https://github.com/tari-project/tari/issues/5900)) ([59d7ceb](https://github.com/tari-project/tari/commit/59d7cebd22cc86ab5d3691aa5dc3d73b37032442))
* update randomx ([#5894](https://github.com/tari-project/tari/issues/5894)) ([e445244](https://github.com/tari-project/tari/commit/e4452440bd9269402f1a5352e9c93cbfa6c72425))


### Bug Fixes

* add lock height and kernel features checks on default transactions ([#5836](https://github.com/tari-project/tari/issues/5836)) ([1f87226](https://github.com/tari-project/tari/commit/1f87226722b12750424ab2f4861fe0475a67dfd6))
* ban peer if it sends bad liveness data ([#5844](https://github.com/tari-project/tari/issues/5844)) ([eb40fc4](https://github.com/tari-project/tari/commit/eb40fc44cfc0605545ba9e831c8d27209a4db51f))
* change truncate_from_bits to from_bits ([#5773](https://github.com/tari-project/tari/issues/5773)) ([fb18078](https://github.com/tari-project/tari/commit/fb18078d888b7c65601e8261d66fca366ffff28b))
* chat ffi seed peers ([#5786](https://github.com/tari-project/tari/issues/5786)) ([c04996f](https://github.com/tari-project/tari/commit/c04996f01f3e5627acc376a27e7abcb61d7dda5c))
* **chatffi:** return and read from ptrs ([#5827](https://github.com/tari-project/tari/issues/5827)) ([dd2eddb](https://github.com/tari-project/tari/commit/dd2eddbe9280870485974edd611e224ae585b76a))
* **comms+dht:** mark peers as online inbound connection,join ([#5741](https://github.com/tari-project/tari/issues/5741)) ([e8413ea](https://github.com/tari-project/tari/commit/e8413ea364c0a17785b475ac57d74244b62a7375))
* **diagrams:** missing quotes for messaging diagram ([#5750](https://github.com/tari-project/tari/issues/5750)) ([a8f6eb5](https://github.com/tari-project/tari/commit/a8f6eb5e48e6e823b96919bec87843300311caae))
* **diagrams:** missing quotes for protocol negotiation diagram ([#5751](https://github.com/tari-project/tari/issues/5751)) ([45c20a3](https://github.com/tari-project/tari/commit/45c20a30b849b92e1f6fe402d7e7e657ccf9f663))
* don't ban a peer for sending a banned peer ([#5843](https://github.com/tari-project/tari/issues/5843)) ([12f8a75](https://github.com/tari-project/tari/commit/12f8a75060e1d15fbeac589c568f7ee9e04eb900))
* fix erroneous warning message ([#5846](https://github.com/tari-project/tari/issues/5846)) ([8afcd8b](https://github.com/tari-project/tari/commit/8afcd8b5545a433c92d3a47b4f85b4e89a5408b8))
* get rid of possible 'expect' ([#5794](https://github.com/tari-project/tari/issues/5794)) ([467a8d4](https://github.com/tari-project/tari/commit/467a8d4f4493814f1102d6863fc844896e94a8ec))
* grpc request overflows ([#5812](https://github.com/tari-project/tari/issues/5812)) ([36d72e8](https://github.com/tari-project/tari/commit/36d72e8b2239870550060fc9e0c183131ee3c2fa))
* handle possible underflow in smt ([#5769](https://github.com/tari-project/tari/issues/5769)) ([558e6f2](https://github.com/tari-project/tari/commit/558e6f2bf7d00fb2c7c506b7000237aba928238c))
* listing mode is synced ([#5830](https://github.com/tari-project/tari/issues/5830)) ([ff5a5d8](https://github.com/tari-project/tari/commit/ff5a5d82e3ddbe191bda8b8132590c2afb3282f2))
* mempool panic ([#5814](https://github.com/tari-project/tari/issues/5814)) ([754fb16](https://github.com/tari-project/tari/commit/754fb16e4ae79bb8d712419f0f6bf59efbaf0ce1))
* **p2p:** enable auto join when online ([#5738](https://github.com/tari-project/tari/issues/5738)) ([eb74bbb](https://github.com/tari-project/tari/commit/eb74bbba3746b78c3fd8e0ee5066f1d4d987af3e))
* panic overflow ([#5819](https://github.com/tari-project/tari/issues/5819)) ([af31ba1](https://github.com/tari-project/tari/commit/af31ba1e6deb64a68ec74eac090fdcfc9e8a52ca))
* possible exception in request_context ([#5784](https://github.com/tari-project/tari/issues/5784)) ([6c8e2d3](https://github.com/tari-project/tari/commit/6c8e2d395799757e5a946fe01226f739d0706741))
* potential index out of bounds ([#5775](https://github.com/tari-project/tari/issues/5775)) ([f17ac6b](https://github.com/tari-project/tari/commit/f17ac6b61edfe47dacf091969382c6b17e7bf214))
* potential overflow ([#5759](https://github.com/tari-project/tari/issues/5759)) ([5c93e35](https://github.com/tari-project/tari/commit/5c93e35c785a7a19f8e6c762e3f1df8f8207877e))
* potential overflow ([#5778](https://github.com/tari-project/tari/issues/5778)) ([1d1332d](https://github.com/tari-project/tari/commit/1d1332d21ba0db18e9f3a3c253963fc1735b8193))
* potential sync stuck ([#5760](https://github.com/tari-project/tari/issues/5760)) ([c5ed816](https://github.com/tari-project/tari/commit/c5ed816c80eae43348593e636e4b56da98d8af6b))
* recovery passphrase flow ([#5877](https://github.com/tari-project/tari/issues/5877)) ([4159b76](https://github.com/tari-project/tari/commit/4159b766669e682bb9593c4e7cd3ddb298a56e0b))
* remove peer ([#5757](https://github.com/tari-project/tari/issues/5757)) ([4c48a26](https://github.com/tari-project/tari/commit/4c48a26f20d800b2098c18b723dfb83cb878f0ad))
* remove statement from sparse Merkle tree proofs ([#5768](https://github.com/tari-project/tari/issues/5768)) ([d630d11](https://github.com/tari-project/tari/commit/d630d114f1866f24e729cda0f8cf19f298e7bd50))
* stuck on sync ([#5739](https://github.com/tari-project/tari/issues/5739)) ([33b37a8](https://github.com/tari-project/tari/commit/33b37a8c37f3e1883ef3ebf27a8e18d4dd63fc92))
* unwraps in rpc client ([#5770](https://github.com/tari-project/tari/issues/5770)) ([6f0d20a](https://github.com/tari-project/tari/commit/6f0d20aa30d3dcc23630d3a9650802f8c1ce3a61))


* **proto:** remove proto bytes for std bytes ([#5835](https://github.com/tari-project/tari/issues/5835)) ([491ed83](https://github.com/tari-project/tari/commit/491ed83aaea166a6e60d40e76b8574625b56cf98))
* **proto:** remove proto timestamp wrapper types ([#5833](https://github.com/tari-project/tari/issues/5833)) ([43b994e](https://github.com/tari-project/tari/commit/43b994e62378a9ed241842fc18f01d69231f089f))
* upgrade bitflags crate ([#5831](https://github.com/tari-project/tari/issues/5831)) ([dae7dd9](https://github.com/tari-project/tari/commit/dae7dd9d1f2277b6192dc0ed7bea26b7d2d946ac))

## [0.52.0-pre.1](https://github.com/brianp/tari/compare/v0.51.0-pre.4...v0.52.0-pre.1) (2023-09-04)


### ⚠ BREAKING CHANGES

* Merge mining hash has changed
* remove timestamp from header in proto files (#5667)
* **comms/dht:** limit number of peer claims and addresses for all sources (#5702)
* **comms:** use noise XX handshake pattern for improved privacy (#5696)
* update faucet for genesis block (#5633)
* limit monero hashes and force coinbase to be tx 0 (#5602)
* add validator mr to mining hash (#5615)

### Features

* add consistent ban reason for sync ([#5729](https://github.com/brianp/tari/issues/5729)) ([9564281](https://github.com/brianp/tari/commit/95642811b9df592eb9bddd9b71d10ee30987e59d))
* add mempool min fee ([#5606](https://github.com/brianp/tari/issues/5606)) ([15c7e8f](https://github.com/brianp/tari/commit/15c7e8f9ca3d656850d6f0041d2f7fc07b4af80b))
* ban peer unexpected response ([#5608](https://github.com/brianp/tari/issues/5608)) ([02494ae](https://github.com/brianp/tari/commit/02494aee0f97469b9deb9c339b4075b14b69ff6f))
* change default script to PushPubKey ([#5653](https://github.com/brianp/tari/issues/5653)) ([f5b89ad](https://github.com/brianp/tari/commit/f5b89add6a04b935b9ae8dda0f694eb826ef6d9a))
* chat ffi status callback ([#5583](https://github.com/brianp/tari/issues/5583)) ([f68b85f](https://github.com/brianp/tari/commit/f68b85f404e524d61d8b6153c13e8b2e6ab2a20b))
* chat message fetching pagination ([#5594](https://github.com/brianp/tari/issues/5594)) ([2024357](https://github.com/brianp/tari/commit/202435742ed78b0eac80efcd19b357df96a6bbb9))
* chat-ffi logging ([#5591](https://github.com/brianp/tari/issues/5591)) ([159959c](https://github.com/brianp/tari/commit/159959cc32c341e111a626729fb1bd9a2851e8a7))
* cleanup errors ([#5655](https://github.com/brianp/tari/issues/5655)) ([c1737b9](https://github.com/brianp/tari/commit/c1737b9d872dbaf858dd46e6350c6febd7f43690))
* fix formatting block ([#5630](https://github.com/brianp/tari/issues/5630)) ([49732f6](https://github.com/brianp/tari/commit/49732f65339f4c120afb49e9edb72eda8d17b737))
* improve block sync error handling ([#5691](https://github.com/brianp/tari/issues/5691)) ([251f796](https://github.com/brianp/tari/commit/251f796dc023459338212a852d50059380399be2))
* new message callback to chat-ffi ([#5592](https://github.com/brianp/tari/issues/5592)) ([bbd543e](https://github.com/brianp/tari/commit/bbd543ee35e4e5fc858d875cf30d6f24fa2e4d96))
* peer sync limiter ([#5445](https://github.com/brianp/tari/issues/5445)) ([548643b](https://github.com/brianp/tari/commit/548643b723a548fea3e56f938a84db652d3ee630))
* remove inherent iterator panic ([#5697](https://github.com/brianp/tari/issues/5697)) ([7f153e5](https://github.com/brianp/tari/commit/7f153e5dd613b3e38586b7f8f536035c6ac98dd8))
* remove orphan validation and only validate on insertion ([#5601](https://github.com/brianp/tari/issues/5601)) ([41244a3](https://github.com/brianp/tari/commit/41244a3ea666f925648aa752c9ac476486702473))
* remove unused wasm_key_manager ([#5622](https://github.com/brianp/tari/issues/5622)) ([508c971](https://github.com/brianp/tari/commit/508c97198617f116bb0ccd69c8e1eba1341b18ac))
* update faucet for genesis block ([#5633](https://github.com/brianp/tari/issues/5633)) ([ffb987a](https://github.com/brianp/tari/commit/ffb987a757f2af721ca5772e28da31035fcf741f))
* update genesis blocks ([#5698](https://github.com/brianp/tari/issues/5698)) ([b9145b3](https://github.com/brianp/tari/commit/b9145b3373319f0c2c25d0e5dd4d393115a4c0bd))


### Bug Fixes

* add validator mr to mining hash ([#5615](https://github.com/brianp/tari/issues/5615)) ([91db6fb](https://github.com/brianp/tari/commit/91db6fb3b9ee1998d186fba3bbb57c970d8e4c5c))
* add-peer also dials the peer ([#5727](https://github.com/brianp/tari/issues/5727)) ([cc8573a](https://github.com/brianp/tari/commit/cc8573ae3ec69d748d3793f02136fd6772983850))
* addition overflow when coinbase + fees is too high ([#5706](https://github.com/brianp/tari/issues/5706)) ([13993f1](https://github.com/brianp/tari/commit/13993f1763eee84f566d6aea83661eb868e47eff))
* adds bans for horizon sync ([#5661](https://github.com/brianp/tari/issues/5661)) ([826473d](https://github.com/brianp/tari/commit/826473d2a96fc6c978e5ccdce38c052919514a37))
* ban peers if they send a bad protobuf message ([#5693](https://github.com/brianp/tari/issues/5693)) ([58cbfe6](https://github.com/brianp/tari/commit/58cbfe677f7328d4c9f9c98b1ada1acb369a47ac))
* better timeout for lagging ([#5705](https://github.com/brianp/tari/issues/5705)) ([5e8a3ec](https://github.com/brianp/tari/commit/5e8a3ecbc9a00cee823260d4a5e33b3e3a60bc9c))
* check bytes remaining on monero blocks ([#5610](https://github.com/brianp/tari/issues/5610)) ([1087fa9](https://github.com/brianp/tari/commit/1087fa9d7846b1bd11431475cc8ca3fd9def8ec6))
* **comms/dht:** limit number of peer claims and addresses for all sources ([#5702](https://github.com/brianp/tari/issues/5702)) ([88ed293](https://github.com/brianp/tari/commit/88ed2935f5094e669470f2c015d055f9c3286941))
* **comms:** check multiple addresses for inbound liveness check ([#5611](https://github.com/brianp/tari/issues/5611)) ([3937ae4](https://github.com/brianp/tari/commit/3937ae422f57f936ad3d2ead8b92ce4fa5adf855))
* **comms:** dont overwrite ban-reason in add_peer ([#5720](https://github.com/brianp/tari/issues/5720)) ([3b9890b](https://github.com/brianp/tari/commit/3b9890ba5857cc8767be77a024d01bf4826e3956))
* **comms:** greatly reduce timeouts for first byte and noise handshake ([#5728](https://github.com/brianp/tari/issues/5728)) ([47a3196](https://github.com/brianp/tari/commit/47a319616dde78c243b4558a51a7d81efc8393e1))
* **comms:** only permit a single inbound messaging substream per peer ([#5731](https://github.com/brianp/tari/issues/5731)) ([c91a35f](https://github.com/brianp/tari/commit/c91a35f82557afd39c9b83f643876630bb4275c5))
* **comms:** timeout and ban for bad behaviour in protocol negotation ([#5679](https://github.com/brianp/tari/issues/5679)) ([d03d0b5](https://github.com/brianp/tari/commit/d03d0b5fc58d4e284b1f6ce4554830fdbbb78efe))
* **comms:** use noise XX handshake pattern for improved privacy ([#5696](https://github.com/brianp/tari/issues/5696)) ([d0ea406](https://github.com/brianp/tari/commit/d0ea406e57b8bbb65196c2e880671da2e51f2b62))
* **core:** always pass the correct timestamp window to header validatior ([#5624](https://github.com/brianp/tari/issues/5624)) ([29700c3](https://github.com/brianp/tari/commit/29700c3d9aa4698742c0c9cd5e313fd3d0727626))
* **dht:** add SAF bans ([#5711](https://github.com/brianp/tari/issues/5711)) ([594e03e](https://github.com/brianp/tari/commit/594e03eada389c1a131d5877f42f8c43b85a9fbe))
* **dht:** limit peer sync and ban on server-caused errors ([#5714](https://github.com/brianp/tari/issues/5714)) ([b3f2dca](https://github.com/brianp/tari/commit/b3f2dcae88740abd1bd4c64f64d89010a13a214b))
* duplicate tari header in monero coinbase ([#5604](https://github.com/brianp/tari/issues/5604)) ([f466840](https://github.com/brianp/tari/commit/f466840a24cd678aac82ae4eaa2661dca2567675))
* error out the stx protocol if the sender sends unsupported data ([#5572](https://github.com/brianp/tari/issues/5572)) ([8a085cd](https://github.com/brianp/tari/commit/8a085cded40b95fb5d3136743a97e50874ee2903))
* handle out of sync errors when returning mempool transactions ([#5701](https://github.com/brianp/tari/issues/5701)) ([b0337cf](https://github.com/brianp/tari/commit/b0337cfaac92939db968231cc368b56836c2cf7e))
* handle target difficulty conversion failure ([#5710](https://github.com/brianp/tari/issues/5710)) ([431c35a](https://github.com/brianp/tari/commit/431c35ac5006d5cd265484e98a224b7f7e75703f))
* header sync ([#5647](https://github.com/brianp/tari/issues/5647)) ([4583eef](https://github.com/brianp/tari/commit/4583eef444f4f71d6d702a9997566dad42a9fce4))
* horizon sync ([#5724](https://github.com/brianp/tari/issues/5724)) ([660a5c1](https://github.com/brianp/tari/commit/660a5c1119f76ce30386860b27ed21316d9ace55))
* **horizon_sync:** check for leftover unpruned outputs ([#5704](https://github.com/brianp/tari/issues/5704)) ([dc5cfce](https://github.com/brianp/tari/commit/dc5cfced6b81b8c7c036db920f7cbbf36d601789))
* **horizon_sync:** check max number of kernels/utxos from peer ([#5703](https://github.com/brianp/tari/issues/5703)) ([5e4f3c2](https://github.com/brianp/tari/commit/5e4f3c20f0de1d0d7c525cdcfbe86e56b9e909f3))
* **horizon_sync:** try sync with next next peer if current one fails ([#5699](https://github.com/brianp/tari/issues/5699)) ([a58ec1f](https://github.com/brianp/tari/commit/a58ec1f40fbc57e147e6fb5c21c6b2b5151150df))
* limit monero hashes and force coinbase to be tx 0 ([#5602](https://github.com/brianp/tari/issues/5602)) ([2af1198](https://github.com/brianp/tari/commit/2af119824e3b21294c4545b18b2fb6a86bb96ea4))
* make sure all needed libs are required for chatffi ([#5659](https://github.com/brianp/tari/issues/5659)) ([241ca67](https://github.com/brianp/tari/commit/241ca673ee5b3503198f3e662383ad0f6387313c))
* memory overflow panic ([#5658](https://github.com/brianp/tari/issues/5658)) ([304e40f](https://github.com/brianp/tari/commit/304e40fb44a3dd9765c10147e1ee85344769c55a))
* miner delay attack ([#5582](https://github.com/brianp/tari/issues/5582)) ([bece2d0](https://github.com/brianp/tari/commit/bece2d0bf82c757808723dba6ec3456bb8e23b2e))
* minor fixes for multiple address support ([#5617](https://github.com/brianp/tari/issues/5617)) ([efa36eb](https://github.com/brianp/tari/commit/efa36eb7dc92905cc085359c35255678136a15b1))
* monero fork attack ([#5603](https://github.com/brianp/tari/issues/5603)) ([9c81b4d](https://github.com/brianp/tari/commit/9c81b4d875aa7794226a97a4a90c9c0b3d6d4585))
* only allow a monero header if it serializes back to the same data ([#5716](https://github.com/brianp/tari/issues/5716)) ([e70c752](https://github.com/brianp/tari/commit/e70c752d6014f0dd9d1a7aeda9a39bbd6dabc21b))
* peer connection to stale nodes ([#5579](https://github.com/brianp/tari/issues/5579)) ([eebda00](https://github.com/brianp/tari/commit/eebda00bd28aae70813c644ff2b63925cc934ced))
* potential u64 overflow panic ([#5688](https://github.com/brianp/tari/issues/5688)) ([f261b79](https://github.com/brianp/tari/commit/f261b7900f879ad991de42073094f8cb4443b8d2))
* prevent access violation when running multiple vms at the same time ([#5734](https://github.com/brianp/tari/issues/5734)) ([18aead2](https://github.com/brianp/tari/commit/18aead232c2da7f6ec4eda152f8ce53e2601a92d))
* remove potential u64 overflow panic ([#5686](https://github.com/brianp/tari/issues/5686)) ([90a8a21](https://github.com/brianp/tari/commit/90a8a21765f2c1a6930775ed4cd95fe8766b02d8))
* remove tari prefix and only allow one mergemining tag ([#5722](https://github.com/brianp/tari/issues/5722)) ([3a7c227](https://github.com/brianp/tari/commit/3a7c227002f8bfacde2ab8081c79bfac435484ce))
* remove timestamp from header in proto files ([#5667](https://github.com/brianp/tari/issues/5667)) ([403b0c6](https://github.com/brianp/tari/commit/403b0c62af9ed2f2eefc48e0feb5025d8c853ecc))
* save dial result on error ([#5717](https://github.com/brianp/tari/issues/5717)) ([c66af69](https://github.com/brianp/tari/commit/c66af69e5ccb31d2fcaf9a8fa29d2e0b5470eeba))
* sorted edge case ([#5590](https://github.com/brianp/tari/issues/5590)) ([f7b2193](https://github.com/brianp/tari/commit/f7b21930c7841e7a8801f4c37d1ee0e8111162bb))
* sparse Merkle tree key querying ([#5566](https://github.com/brianp/tari/issues/5566)) ([623839f](https://github.com/brianp/tari/commit/623839f58116c0828bc5406adbd1dd1b68e7bb3d))
* syncing from prune node ([#5733](https://github.com/brianp/tari/issues/5733)) ([166f469](https://github.com/brianp/tari/commit/166f469cd1122676ec95b88163ee97058cc28fdf))
* **sync:** remove mem::take in all syncs ([#5721](https://github.com/brianp/tari/issues/5721)) ([a48e430](https://github.com/brianp/tari/commit/a48e430b6b5bc21c5998009738be1436e479f7ec))
* **sync:** unify ban logic in all sync processes ([#5713](https://github.com/brianp/tari/issues/5713)) ([4b2b28b](https://github.com/brianp/tari/commit/4b2b28bf2390c400d547cdaa801ff967eb92ac38))
* update peers seed for esme ([#5573](https://github.com/brianp/tari/issues/5573)) ([0f6b750](https://github.com/brianp/tari/commit/0f6b7504bbfc902ffab89f1904dee237270c690b))

## [0.52.0-pre.0](https://github.com/tari-project/tari/compare/v0.51.0-pre.4...v0.52.0-pre.0) (2023-08-14)

#### Breaking Changes

* New Gen block (#5633)
* Validator mr included in mining hash (#5615)
* Monero merkle proof change (#5602)

## [0.51.0-pre.4](https://github.com/tari-project/tari/compare/v0.51.0-pre.3...v0.51.0-pre.4) (2023-06-30)

#### Breaking Changes

* hash domain consistency (#5556) ([64443c6f](https://github.com/tari-project/tari/commit/64443c6f428fa84f8ab3e4b86949be6faef35aeb))
* consistent output/kernel versions between sender and receiver (#5553) ([74f9c35f](https://github.com/tari-project/tari/commit/74f9c35f6a34c1cf731274b7febb245734ae7032))

#### Bug Fixes

*   mempool should use the correct version of the consensus constant (#5549) ([46ab3ef0](https://github.com/tari-project/tari/commit/46ab3ef07e41b091b869ef59376d0709a24e7437))
*   mempool fetch_highest_priority_txs (#5551) ([f7f749c4](https://github.com/tari-project/tari/commit/f7f749c4c476f489f9e30afb87461780d1996834)
*   remove optional timestamp verification bypass (#5552) ([b5a5bed2](https://github.com/tari-project/tari/commit/b5a5bed2c23c273d3787afa1c845f62badec1a46))
*   update code coverage approach (#5540) ([7a9830ed](https://github.com/tari-project/tari/commit/7a9830edb66b6be3edc40b84ae8a1a9c3f4ef525)
*   use correct TOML field for console wallet network address (#5531) ([70763dde](https://github.com/tari-project/tari/commit/70763dde25c1569013e489a0798540fd66dfa571)
*   llvm-tools installed correctly (#5534) ([4ab4b965](https://github.com/tari-project/tari/commit/4ab4b965e5f0556d508ec071a152deb5ad8ea8cc))
*   push test coverage even if some tests fail (#5533) ([053c748d](https://github.com/tari-project/tari/commit/053c748d3d7aee674bada24609612bde9ba1420e)
* **console-wallet:**  fix possible subtract underflow panic in list (#5535) ([8d5e8e6e](https://github.com/tari-project/tari/commit/8d5e8e6eac45b11867cee6104c207f6559851405)
* **core:**  disable covenants for all networks except igor and localnet (#5505) ([308f5299](https://github.com/tari-project/tari/commit/308f5299007a67df8fb9fe73763809264005e35c)
*   add a not before proof (#5560) ([11f42fb0](https://github.com/tari-project/tari/commit/11f42fb0942da3bd64db8ad203b75c364dbe0926)
*   borsh sized serialization should be fallible   (#5537) ([53058ce2](https://github.com/tari-project/tari/commit/53058ce299cb89f118017ccec5e98a991a7fcbcc)
*   add documentation to covenant crate (#5524) ([442d75b0](https://github.com/tari-project/tari/commit/442d75b09f439e4bc81919fc42eaf43846b2c8ca)
*   covenants audit (#5526) ([dbb59758](https://github.com/tari-project/tari/commit/dbb59758a92cdf4483574dc6e7c719efa94eedfd)


## [0.51.0-pre.3](https://github.com/tari-project/tari/compare/v0.51.0-pre.2...v0.51.0-pre.3) (2023-06-26)


#### Features

* proof of work audit part 2 (#5495) ([af32f96f](https://github.com/tari-project/tari/commit/af32f96f36a32235daf7e3b1d9694af7edcf5f8e)
* improve recovery speed (#5489) ([d128f850](https://github.com/tari-project/tari/commit/d128f850356ff18bfd394f6c3bfe78f5bd0607e1))

#### Bug Fixes

*   covenant nit picking (#5506) ([301ca495](https://github.com/tari-project/tari/commit/301ca49513948e84bc972e5d75e16f6882d8fb8b)
*   overflow of target difficulty (#5493) ([822dac60](https://github.com/tari-project/tari/commit/822dac609a4d148227c1bac61d9d81bc1a5925ac)
*   coinbase recovery (#5487) ([48dd157a](https://github.com/tari-project/tari/commit/48dd157a82c4459021a1a02d14f7a3e95e24ebd3))
* **core:**
  *  minor audit improvements (#5486) ([8756e0b3](https://github.com/tari-project/tari/commit/8756e0b3c0030700a2409e7d29c4822f8e75aacb)
  *  remove implicit change in protocol for partial/full signatures (#5488) ([fef701ef](https://github.com/tari-project/tari/commit/fef701efbd07eb769dbe11b5a0cb74c807d7d88c)
  *  compile error in wallet/FFI (#5497) ([49610736](https://github.com/tari-project/tari/commit/49610736b839c1067820ad841d4730ae8032eb2b)
* **core/base_node:**  safe `mmr_position` cast in horizon sync (#5503) ([fb3ac60b](https://github.com/tari-project/tari/commit/fb3ac60b163184f89b2d69b0b9ce3d9b2cfdeeee)
* **core/consensus:**  include `coinbase_extra` max size into coinbase weight calculation (#5501) ([4554cc5f](https://github.com/tari-project/tari/commit/4554cc5f075bf9392c75fedb7576753612b374ee)
* **core/keymanager:**  use tokio rwlock for keymanagers (#5494) ([229aee02](https://github.com/tari-project/tari/commit/229aee029dbb8d401feb74be51caa4f26dd93be1)
* **core/transactions:**  resolve or remove TODOs (#5500) ([4a9f73c7](https://github.com/tari-project/tari/commit/4a9f73c79b98298e61115744b3e467622dd4945b)
* **core/weighting:**  remove optional and define correct rounding for usize::MAX (#5490) ([38c399a2](https://github.com/tari-project/tari/commit/38c399a2e5ee28878e0238e2b8e13c15f658ffbc)
* **mempool:**  remove TODOs and other minor changes (#5498) ([a1f24417](https://github.com/tari-project/tari/commit/a1f244179390d9a4845bce96e3c6a506a59e4b16)

## [0.51.0-pre.2](https://github.com/tari-project/tari/compare/v0.51.0-pre.1...v0.51.0-pre.2) (2023-06-22)


#### Features

*   sparse merkle trees (#5457) ([f536d219](https://github.com/tari-project/tari/commit/f536d21929e4eeb11cc185c013eef0b336def216)

#### Performance

*   speed up slow test (#5481) ([589ea3e2](https://github.com/tari-project/tari/commit/589ea3e2df45668bbb493411191d0cb9837c5eec)

#### Bug Fixes

* **mmr:**  support zero sized balanced merkle proof (#5474) ([ef984823](https://github.com/tari-project/tari/commit/ef98482313c9b9480ac663709162ae62e9c26978)
* **wallet:**  use correct output features for send to self (#5472) ([ce1f0686](https://github.com/tari-project/tari/commit/ce1f0686f56367ff094bf28cfd0388b2ea94a8c9)

## [0.51.0-pre.0](https://github.com/tari-project/tari/compare/v0.50.0-pre.3...v0.51.0-pre.0) (2023-06-09)


#### Features

*   ui for template registration in console wallet (#5444) ([701e3c23](https://github.com/tari-project/tari/commit/701e3c2341d1029c2711b81a66952f3bee7d8e42), breaks [#](https://github.com/tari-project/tari/issues/), [#](https://github.com/tari-project/tari/issues/), [#](https://github.com/tari-project/tari/issues/))

## [0.50.0-pre.3](https://github.com/tari-project/tari/compare/v0.50.0-pre.2...v0.50.0-pre.3) (2023-06-09)


#### Features

* refactor configuration for chat so ffi can create and accept a config file (#5426) ([9d0d8b52](https://github.com/tari-project/tari/commit/9d0d8b5277bd26e79b7fe5506edcaf197ba63eb7), breaks [#](https://github.com/tari-project/tari/issues/), [#](https://github.com/tari-project/tari/issues/), [#](https://github.com/tari-project/tari/issues/))

#### Bug Fixes

* use mined at timestamp in fauxconfirmation (#5443) ([f3833c9f](https://github.com/tari-project/tari/commit/f3833c9fc46d77fddaa7a23ef1d53ba9d860182a), breaks [#](https://github.com/tari-project/tari/issues/), [#](https://github.com/tari-project/tari/issues/), [#](https://github.com/tari-project/tari/issues/))
* fix custom wallet startup logic for console wallet (#5429) ([0c1e5765](https://github.com/tari-project/tari/commit/0c1e5765676a9281b45fd66c8846b78ea4c76125), breaks [#](https://github.com/tari-project/tari/issues/), [#](https://github.com/tari-project/tari/issues/), [#](https://github.com/tari-project/tari/issues/))
* **balanced_mp:**  removes some panics, adds some checks and new tests (#5432) ([602f416f](https://github.com/tari-project/tari/commit/602f416f674b5e1835a634f3c8ab123001af600e), breaks [#](https://github.com/tari-project/tari/issues/), [#](https://github.com/tari-project/tari/issues/), [#](https://github.com/tari-project/tari/issues/))
* **comms:**  validate onion3 checksum (#5440) ([0dfdb3a4](https://github.com/tari-project/tari/commit/0dfdb3a4bef51952f0cecf6f6fcb00f6b2bfe302), breaks [#](https://github.com/tari-project/tari/issues/), [#](https://github.com/tari-project/tari/issues/), [#](https://github.com/tari-project/tari/issues/))
* **wallet-ffi:**  don't block on start (#5437) ([27fe8d9d](https://github.com/tari-project/tari/commit/27fe8d9d2fc3ea6468605ef5edea56efdcc8248f), breaks [#](https://github.com/tari-project/tari/issues/), [#](https://github.com/tari-project/tari/issues/), [#](https://github.com/tari-project/tari/issues/))


## [0.50.0-pre.2](https://github.com/tari-project/tari/compare/v0.50.0-pre.1...v0.50.0-pre.2) (2023-05-29)


### ⚠ BREAKING CHANGES

* add optional range proof types (#5372)

### Features

* add metadata signature check ([#5411](https://github.com/tari-project/tari/issues/5411)) ([9c2bf41](https://github.com/tari-project/tari/commit/9c2bf41ec8f649ffac824878256c09598bf52269))
* add optional range proof types ([#5372](https://github.com/tari-project/tari/issues/5372)) ([f24784f](https://github.com/tari-project/tari/commit/f24784f3a2f3f574cd2ac4e2d9fe963078e4c524))
* added burn feature to the console wallet ([#5322](https://github.com/tari-project/tari/issues/5322)) ([45685b9](https://github.com/tari-project/tari/commit/45685b9f3acceba483ec30021e8d4894dbf2861c))
* improved base node monitoring ([#5390](https://github.com/tari-project/tari/issues/5390)) ([c704890](https://github.com/tari-project/tari/commit/c704890ca949bcfcd608e299175694b81cef0165))


### Bug Fixes

* **comms:** only set final forward address if configured to port 0 ([#5406](https://github.com/tari-project/tari/issues/5406)) ([ff7fb6d](https://github.com/tari-project/tari/commit/ff7fb6d6b4ab4f77d108b2d9b7fd010c77e613c7))
* deeplink to rfc spec ([#5342](https://github.com/tari-project/tari/issues/5342)) ([806d3b8](https://github.com/tari-project/tari/commit/806d3b8cc6668f23bb77ca7040833e080c173063))
* don't use in memory datastores for chat client dht in integration tests ([#5399](https://github.com/tari-project/tari/issues/5399)) ([cbdca6f](https://github.com/tari-project/tari/commit/cbdca6fcc8ae61ed2dbfacca9da1a59c78945045))
* fix panic when no public addresses ([#5367](https://github.com/tari-project/tari/issues/5367)) ([49be2a2](https://github.com/tari-project/tari/commit/49be2a27a8aead96c180cb988614e3696c338530))
* loop on mismatched passphrase entry ([#5396](https://github.com/tari-project/tari/issues/5396)) ([ed120b2](https://github.com/tari-project/tari/commit/ed120b277371be7b9bd61c825aa7d61b104d3ac6))
* use domain separation for wallet message signing ([#5400](https://github.com/tari-project/tari/issues/5400)) ([7d71f8b](https://github.com/tari-project/tari/commit/7d71f8bef94fddf1ffa345e6b599cf02ee6ab935))

## [0.50.0-pre.1](https://github.com/tari-project/tari/compare/v0.50.0-pre.0...v0.50.0-pre.1) (2023-05-08)


### Features

* add miner timeout config option ([#5331](https://github.com/tari-project/tari/issues/5331)) ([aea14f6](https://github.com/tari-project/tari/commit/aea14f6bf302801c85efa9f304a8f442aaf9a3ff))
* chat ffi ([#5349](https://github.com/tari-project/tari/issues/5349)) ([f7cece2](https://github.com/tari-project/tari/commit/f7cece27c02ae3b668e1ffbd6629828d0432debf))
* chat scaffold ([#5244](https://github.com/tari-project/tari/issues/5244)) ([5b09f8e](https://github.com/tari-project/tari/commit/5b09f8e2b630685d9ff748eae772b9798954f6ff))
* improve message encryption ([#5288](https://github.com/tari-project/tari/issues/5288)) ([7a80716](https://github.com/tari-project/tari/commit/7a80716c71987bae14d83994d7402f96c190242d))
* **p2p:** allow listener bind to differ from the tor forward address ([#5357](https://github.com/tari-project/tari/issues/5357)) ([857fb55](https://github.com/tari-project/tari/commit/857fb55520145ece48b4b5cca0aa5d7fd8f6c69e))


### Bug Fixes

* add SECURITY.md Vulnerability Disclosure Policy ([#5351](https://github.com/tari-project/tari/issues/5351)) ([72daaf5](https://github.com/tari-project/tari/commit/72daaf5ef614ceb805f690db12c7fefc642d5453))
* added missing log4rs features ([#5356](https://github.com/tari-project/tari/issues/5356)) ([b9031bb](https://github.com/tari-project/tari/commit/b9031bbbece1988c1de180cabbf4e3acfcb50836))
* allow public addresses from command line ([#5303](https://github.com/tari-project/tari/issues/5303)) ([349ac89](https://github.com/tari-project/tari/commit/349ac8957bc513cd4110eaac69550ffa0816862b))
* clippy issues with config ([#5334](https://github.com/tari-project/tari/issues/5334)) ([026f0d5](https://github.com/tari-project/tari/commit/026f0d5e33d524ad302e7edd0c82e108a17800b6))
* default network selection ([#5333](https://github.com/tari-project/tari/issues/5333)) ([cf4b2c8](https://github.com/tari-project/tari/commit/cf4b2c8a4f5849ba51dab61595dfed1a9249c580))
* make the first output optional in the wallet ([#5352](https://github.com/tari-project/tari/issues/5352)) ([bf16140](https://github.com/tari-project/tari/commit/bf16140ecd1ad0ae25f8a9b8cde9c3e4f1d12a02))
* remove wallet panic ([#5338](https://github.com/tari-project/tari/issues/5338)) ([536d16d](https://github.com/tari-project/tari/commit/536d16d2feea283ac1b8f546f479b76465938c4b))
* wallet .h file for lib wallets ([#5330](https://github.com/tari-project/tari/issues/5330)) ([22a3a17](https://github.com/tari-project/tari/commit/22a3a17db6ef8889cb3a73dfe2db081a0691a68c))

## [0.50.0-pre.0](https://github.com/tari-project/tari/compare/v0.49.0-pre.6...v0.50.0-pre.0) (2023-04-12)


### ⚠ BREAKING CHANGES

* add paging to utxo stream request (#5302)

### Features

* add extended mask recovery ([#5301](https://github.com/tari-project/tari/issues/5301)) ([23d882e](https://github.com/tari-project/tari/commit/23d882eb783f3d94efbfdd928b3d87b2907bf2d7))
* add network name to data path and --network flag to the miners ([#5291](https://github.com/tari-project/tari/issues/5291)) ([1f04beb](https://github.com/tari-project/tari/commit/1f04bebd4f6d14432aab923baeab17d1d6cc39bf))
* add other code template types ([#5242](https://github.com/tari-project/tari/issues/5242)) ([93e5e85](https://github.com/tari-project/tari/commit/93e5e85cbc13be33bea40c7b8289d0ff344df08c))
* add paging to utxo stream request ([#5302](https://github.com/tari-project/tari/issues/5302)) ([3540309](https://github.com/tari-project/tari/commit/3540309e29d450fc8cb48bc714fb780c1c107b81))
* add wallet daemon config ([#5311](https://github.com/tari-project/tari/issues/5311)) ([30419cf](https://github.com/tari-project/tari/commit/30419cfcf198fb923ef431316f2915cbc80f1e3b))
* define different network defaults for bins ([#5307](https://github.com/tari-project/tari/issues/5307)) ([2f5d498](https://github.com/tari-project/tari/commit/2f5d498d2130b5358fbf126c96a917ed98016955))
* feature gates ([#5287](https://github.com/tari-project/tari/issues/5287)) ([72c19dc](https://github.com/tari-project/tari/commit/72c19dc130b0c7652cca422c9c4c2e08e5b8e555))
* fix rpc transaction conversion ([#5304](https://github.com/tari-project/tari/issues/5304)) ([344040a](https://github.com/tari-project/tari/commit/344040ac7322bae5604aa9db48d4194c1b3779fa))

## [0.49.0-pre.6](https://github.com/tari-project/tari/compare/v0.49.0-pre.5...v0.49.0-pre.6) (2023-04-05)


### ⚠ BREAKING CHANGES

* move key manager service to key_manager (#5284)
* add igor faucet (#5281)
* reset dates for networks (#5283)

### Features

* add igor faucet ([#5281](https://github.com/tari-project/tari/issues/5281)) ([bfc92fd](https://github.com/tari-project/tari/commit/bfc92fdcb759aa31301cf11f239dc1aefd58ac63))
* added auxiliary callback to push base node state changes [#5109](https://github.com/tari-project/tari/issues/5109) ([#5257](https://github.com/tari-project/tari/issues/5257)) ([b7f7d31](https://github.com/tari-project/tari/commit/b7f7d31fb634804ecf2f8ba1c39094163944f584))
* move key manager service to key_manager ([#5284](https://github.com/tari-project/tari/issues/5284)) ([d50ed02](https://github.com/tari-project/tari/commit/d50ed02675dbca9294882e5bbe522b8fda00fb2a))
* reset dates for networks ([#5283](https://github.com/tari-project/tari/issues/5283)) ([d6342a4](https://github.com/tari-project/tari/commit/d6342a4200cb7de469575d67129f9214535cf237))


### Bug Fixes

* resize transaction tab windows ([#5290](https://github.com/tari-project/tari/issues/5290)) ([bd95a85](https://github.com/tari-project/tari/commit/bd95a853b2eb166a4aa8e32778ed72bb1f8172ad)), closes [#4942](https://github.com/tari-project/tari/issues/4942) [#5289](https://github.com/tari-project/tari/issues/5289) [#12365](https://github.com/tari-project/tari/issues/12365)

## [0.49.0-pre.5](https://github.com/tari-project/tari/compare/v0.49.0-pre.4...v0.49.0-pre.5) (2023-04-04)


### ⚠ BREAKING CHANGES

* change signature construction to allow better HW support (#5282)

### Features

* change signature construction to allow better HW support ([#5282](https://github.com/tari-project/tari/issues/5282)) ([82d2dcb](https://github.com/tari-project/tari/commit/82d2dcb04ced94f05a0801c5cb97bbebc41ca3e0))
* improved passphrase flow ([#5279](https://github.com/tari-project/tari/issues/5279)) ([ac21da6](https://github.com/tari-project/tari/commit/ac21da60abec25db14e7201a5f82e15e4f7f2fe0))


### Bug Fixes

* ensures mutable MMR bitmaps are compressed ([#5278](https://github.com/tari-project/tari/issues/5278)) ([dfddc66](https://github.com/tari-project/tari/commit/dfddc669e3e1271b098c8b271e13f076ca79b039))

## [0.49.0-pre.4](https://github.com/tari-project/tari/compare/v0.49.0-pre.3...v0.49.0-pre.4) (2023-03-24)


### Features

* added FFI function `wallet_get_network_and_version` [#5252](https://github.com/tari-project/tari/issues/5252) ([#5263](https://github.com/tari-project/tari/issues/5263)) ([4b09b59](https://github.com/tari-project/tari/commit/4b09b59ce0cbc7e5c270c4c06a671c2fcff18bfc))

## [0.49.0-pre.3](https://github.com/tari-project/tari/compare/v0.49.0-pre.2...v0.49.0-pre.3) (2023-03-20)


### Bug Fixes

* reduce warn log to debug in utxo scanner ([#5256](https://github.com/tari-project/tari/issues/5256)) ([3946641](https://github.com/tari-project/tari/commit/394664177dcbd05fdd43d54b3bd9f77bc52ecd88))
* wallet sending local address out to network ([#5258](https://github.com/tari-project/tari/issues/5258)) ([6bfa6f9](https://github.com/tari-project/tari/commit/6bfa6f9fecdd594386ef07169d0e68777b3becd5))

## [0.49.0-pre.2](https://github.com/tari-project/tari/compare/v0.49.0-pre.1...v0.49.0-pre.2) (2023-03-16)


### Bug Fixes

* ffi hot fix ([#5251](https://github.com/tari-project/tari/issues/5251)) ([9533e40](https://github.com/tari-project/tari/commit/9533e4017f1229f6de31966a9d5f19ea906117f3))

## [0.49.0-pre.1](https://github.com/tari-project/tari/compare/v0.49.0-pre.0...v0.49.0-pre.1) (2023-03-15)


### ⚠ BREAKING CHANGES

* **wallet:** ensure burn shared keys and hashes match dan layer (#5245)
* add claim public key to OutputFeatures (#5239)
* reset esmeralda (#5247)

### Features

* add claim public key to OutputFeatures ([#5239](https://github.com/tari-project/tari/issues/5239)) ([3e7d82c](https://github.com/tari-project/tari/commit/3e7d82c440b162cc5a7e3e97b1fb18acdc6dd681))
* reset esmeralda ([#5247](https://github.com/tari-project/tari/issues/5247)) ([aa2a3ad](https://github.com/tari-project/tari/commit/aa2a3ad5910312642c8652996942993cf6b9df52))


### Bug Fixes

* added transaction revalidation to the wallet startup sequence [#5227](https://github.com/tari-project/tari/issues/5227) ([#5246](https://github.com/tari-project/tari/issues/5246)) ([7b4e2d2](https://github.com/tari-project/tari/commit/7b4e2d2cd41c3173c9471ed987a43ae0978afd57))
* immediately fail to compile on 32-bit systems ([#5237](https://github.com/tari-project/tari/issues/5237)) ([76aeed7](https://github.com/tari-project/tari/commit/76aeed79ae0774bfb4cd94f9f27093394808bae1))
* **wallet:** correct change checks in transaction builder ([#5235](https://github.com/tari-project/tari/issues/5235)) ([768a0cf](https://github.com/tari-project/tari/commit/768a0cf310aaf20cc5697eaea32c824f812bc233))
* **wallet:** ensure burn shared keys and hashes match dan layer ([#5245](https://github.com/tari-project/tari/issues/5245)) ([024ce64](https://github.com/tari-project/tari/commit/024ce64843d282981efb366a3a1a5be36c0fb21d))
* windows path format in log4rs files ([#5234](https://github.com/tari-project/tari/issues/5234)) ([acfecfb](https://github.com/tari-project/tari/commit/acfecfb0b52868bdfbee9accb4d03b8a4a59d90b))

## [0.49.0-pre.0](https://github.com/tari-project/tari/compare/v0.48.0-pre.1...v0.49.0-pre.0) (2023-03-10)


### ⚠ BREAKING CHANGES

* **wallet:** use ECDH shard secret for burn mask with claim pubkey (#5238)

### Features

* add necessary trait bounds to balanced merkle tree ([#5232](https://github.com/tari-project/tari/issues/5232)) ([3b971a3](https://github.com/tari-project/tari/commit/3b971a3b0e39be774a1a21c477222d95a0e1b242))
* update tari-crypto to v0.16.8 ([#5236](https://github.com/tari-project/tari/issues/5236)) ([c9d355b](https://github.com/tari-project/tari/commit/c9d355baeea2d6087f72df8c2c1645ef2c06ce88))
* **wallet:** use ECDH shard secret for burn mask with claim pubkey ([#5238](https://github.com/tari-project/tari/issues/5238)) ([78838bf](https://github.com/tari-project/tari/commit/78838bfc64839be0ba79d1d668d0c6fb2e72e69e))

## [0.48.0-pre.1](https://github.com/tari-project/tari/compare/v0.48.0-pre.0...v0.48.0-pre.1) (2023-03-08)


### Bug Fixes

* **comms:** dial if connection is not connected ([#5223](https://github.com/tari-project/tari/issues/5223)) ([0a060b6](https://github.com/tari-project/tari/commit/0a060b6827247a5772d04dde477f0494019bad89))
* export error types for balance merkle tree ([#5229](https://github.com/tari-project/tari/issues/5229)) ([9db0501](https://github.com/tari-project/tari/commit/9db0501af3b464f430e889e21dc889ea736886ea))
* fix compile error using decimal-rs 0.1.42 ([#5228](https://github.com/tari-project/tari/issues/5228)) ([6edbb1c](https://github.com/tari-project/tari/commit/6edbb1c8745593e41dd24585c9f8d399a96fff51))

## [0.48.0-pre.0](https://github.com/tari-project/tari/compare/v0.47.0-pre.0...v0.48.0-pre.0) (2023-03-07)


### ⚠ BREAKING CHANGES

* **peer_db:** more accurate peer stats per address (#5142)
* use consensus hashing API for validator node MMR (#5207)
* **consensus:** add balanced binary merkle tree (#5189)

### Features

* add favourite flag to contact ([#5217](https://github.com/tari-project/tari/issues/5217)) ([0371b60](https://github.com/tari-project/tari/commit/0371b608dd7a59664e7c8e1494335709ad21943c))
* add indexer config ([#5210](https://github.com/tari-project/tari/issues/5210)) ([cf95601](https://github.com/tari-project/tari/commit/cf9560192de56ce1be22468b4551c5a60e5d9440))
* add merge proof for balanced binary merkle tree ([#5193](https://github.com/tari-project/tari/issues/5193)) ([8962909](https://github.com/tari-project/tari/commit/8962909127ded86249099bfdd384ac4e8b0db0ee))
* **consensus:** add balanced binary merkle tree ([#5189](https://github.com/tari-project/tari/issues/5189)) ([8d34e8a](https://github.com/tari-project/tari/commit/8d34e8a8eee2ed88ad0ab866a185d10a43300ec1))
* log to base dir ([#5197](https://github.com/tari-project/tari/issues/5197)) ([5147b5c](https://github.com/tari-project/tari/commit/5147b5c81082396dc80605e5a9422eec8b06c1b1))
* **peer_db:** more accurate peer stats per address ([#5142](https://github.com/tari-project/tari/issues/5142)) ([fdad1c6](https://github.com/tari-project/tari/commit/fdad1c6bf7914bbdc0ffc25ef729506196881c35))


### Bug Fixes

* add grpc commitment signature proto type ([#5200](https://github.com/tari-project/tari/issues/5200)) ([d523f1e](https://github.com/tari-project/tari/commit/d523f1e556d0f56c784923600fe48f93e2239520))
* peer seeds for esme/igor ([#5202](https://github.com/tari-project/tari/issues/5202)) ([1bc226c](https://github.com/tari-project/tari/commit/1bc226c85c0810c9ad01dfb6539d8b614cc71fb8))
* remove panics from merged BBMT verification ([#5221](https://github.com/tari-project/tari/issues/5221)) ([a4c5fce](https://github.com/tari-project/tari/commit/a4c5fce5e43153db090465f3623989ed07dfd627))
* source coverage ci failure ([#5209](https://github.com/tari-project/tari/issues/5209)) ([80294a1](https://github.com/tari-project/tari/commit/80294a1a931d248413166966eebb1e297249e506))
* use consensus hashing API for validator node MMR ([#5207](https://github.com/tari-project/tari/issues/5207)) ([de28115](https://github.com/tari-project/tari/commit/de281154ac339cd0e8b0eac59bcf933851dcc5c6))
* wallet reuse existing tor address ([#5092](https://github.com/tari-project/tari/issues/5092)) ([576f44e](https://github.com/tari-project/tari/commit/576f44e48d781e3a61be138549484c4b4a79773e))
* **wallet:** avoids empty addresses in node identity ([#5224](https://github.com/tari-project/tari/issues/5224)) ([1a66312](https://github.com/tari-project/tari/commit/1a66312d13dff7fd627930be88cfebffc4b08074))

## [0.47.0-pre.0](https://github.com/tari-project/tari/compare/v0.46.0...v0.47.0-pre.0) (2023-02-27)


### Features

* next net configuration ([#5204](https://github.com/tari-project/tari/issues/5204)) ([9f267fc](https://github.com/tari-project/tari/commit/9f267fcc4c34c84f4e713be5f20131170dc19664))


### Bug Fixes

* addresses mmr `find_peaks` bug ([#5182](https://github.com/tari-project/tari/issues/5182)) ([ee55e84](https://github.com/tari-project/tari/commit/ee55e843d0fd31b25163e118a3454ef666088c6c))

## [0.46.0](https://github.com/tari-project/tari/compare/v0.45.0...v0.46.0) (2023-02-21)


### ⚠ BREAKING CHANGES

* add key commitment to database main key AEAD  (#5188)

### Features

* add key commitment to database main key AEAD  ([#5188](https://github.com/tari-project/tari/issues/5188)) ([95bc795](https://github.com/tari-project/tari/commit/95bc7956811020957d4cf0a8eef742124d44bcde))
* add more burn details to burn command ([#5169](https://github.com/tari-project/tari/issues/5169)) ([e417e57](https://github.com/tari-project/tari/commit/e417e575beb23cd17a119984829ee7479d39c459))
* print out warning if wallet grpc connections fails ([#5195](https://github.com/tari-project/tari/issues/5195)) ([4e1cb38](https://github.com/tari-project/tari/commit/4e1cb38aeec5cbb61e39920e3d1871699107c06f))


### Bug Fixes

* add missing consensus constants to get_constants grpc ([#5183](https://github.com/tari-project/tari/issues/5183)) ([9900d5d](https://github.com/tari-project/tari/commit/9900d5db3eacf463b479ad242391c9a2e0a38db8))

## [0.45.0](https://github.com/tari-project/tari/compare/v0.44.1...v0.45.0) (2023-02-14)


### ⚠ BREAKING CHANGES

* refactor database encryption (#5154)
* update `Argon2` parameters (#5140)

### Features

* add `node {word} is in state {word}` ([33360cd](https://github.com/tari-project/tari/commit/33360cd1e9c8ad1dec1bd8193ca6cae1b79c81f4))
* add get tari address to wallet ([1b0ed0b](https://github.com/tari-project/tari/commit/1b0ed0b99f8f36d7f04215b0ef846fdb13c095e7))
* add graceful shutdown of base node ([c9797c5](https://github.com/tari-project/tari/commit/c9797c51e996fc043a6e4fd94ae1baebcd39d115))
* add kill signal to cucumber nodes ([4cb21dc](https://github.com/tari-project/tari/commit/4cb21dc9148a32fbefae0017e984c634388f1543))
* add shutdown clone ([ac956c9](https://github.com/tari-project/tari/commit/ac956c90d9ac3f78d7437ee24360c80204870341))
* consolidate stealth payment code ([#5171](https://github.com/tari-project/tari/issues/5171)) ([b7747a2](https://github.com/tari-project/tari/commit/b7747a29c7032278b3ed88e13823d6e4fe7de45e))
* fix miner ([7283eb2](https://github.com/tari-project/tari/commit/7283eb2c61e9e13313e256a1cc5ab191bb4f4b58))
* gracefully shutdown grpc server ([947faf6](https://github.com/tari-project/tari/commit/947faf6559e6c16acdfe342c11c8c1ee99752d36))
* refactor database encryption ([#5154](https://github.com/tari-project/tari/issues/5154)) ([41413fc](https://github.com/tari-project/tari/commit/41413fca3c66bf567777373d2b102c9d7ac0ea57))
* refactor key-related field operations to be atomic ([#5178](https://github.com/tari-project/tari/issues/5178)) ([1ad79c9](https://github.com/tari-project/tari/commit/1ad79c946b3c67a3724f87d15ce55f29966d1e8b))
* remove unused dependencies ([#5144](https://github.com/tari-project/tari/issues/5144)) ([a9d0f37](https://github.com/tari-project/tari/commit/a9d0f3711108ddb27599dc3e91834bb6cd02f821))
* stagenet network ([#5173](https://github.com/tari-project/tari/issues/5173)) ([d2717a1](https://github.com/tari-project/tari/commit/d2717a1147e714f3978aaffb1e5af46986974335))
* update `Argon2` parameters ([#5140](https://github.com/tari-project/tari/issues/5140)) ([4c4a056](https://github.com/tari-project/tari/commit/4c4a056f1f6623f6566b691a96c850ff905c0587))
* wallet FFI cucumber ([795e717](https://github.com/tari-project/tari/commit/795e7178020b41bbda0510563e0ac0c2448eb359))
* wallet password change ([#5175](https://github.com/tari-project/tari/issues/5175)) ([7f13fa5](https://github.com/tari-project/tari/commit/7f13fa5e64144c11b67201ab38bb55bdbb494680))


### Bug Fixes

* couple fixes for cucumber ([ad92e11](https://github.com/tari-project/tari/commit/ad92e1172682e602664ff512f9ce1495a566e473))
* **dht/test:** ban peers who send empty encrypted messages  ([#5130](https://github.com/tari-project/tari/issues/5130)) ([86a9eaf](https://github.com/tari-project/tari/commit/86a9eaf700323a2794d2b71797ebf811ba3679b5))
* do not propagate unsigned encrypted messages ([#5129](https://github.com/tari-project/tari/issues/5129)) ([d4fe7de](https://github.com/tari-project/tari/commit/d4fe7de1088aa986bf00d6ff4c31dd92659b4d95))
* feature flag separation for validation ([#5137](https://github.com/tari-project/tari/issues/5137)) ([0e83463](https://github.com/tari-project/tari/commit/0e83463718001ef14564068f2087fb6dc50b0fa3))
* panic on overflow in release mode ([#5150](https://github.com/tari-project/tari/issues/5150)) ([5f5808b](https://github.com/tari-project/tari/commit/5f5808b309cbf2416541652c7e2a4a923ef46e35))
* potential ban ([#5146](https://github.com/tari-project/tari/issues/5146)) ([9892da6](https://github.com/tari-project/tari/commit/9892da6345468b798b0b669f010322f343fd9f4f))
* **test:** broken address test ([#5134](https://github.com/tari-project/tari/issues/5134)) ([6b125af](https://github.com/tari-project/tari/commit/6b125af57570d48d5864158693f3ab935d23f6a9))
* **wallet-grpc:** return correct available balance and add timelocked_balance ([#5181](https://github.com/tari-project/tari/issues/5181)) ([e001125](https://github.com/tari-project/tari/commit/e0011254ddbf4556a8b0ac2576869615c6549ccc))

### [0.44.1](https://github.com/tari-project/tari/compare/v0.44.0...v0.44.1) (2023-01-19)

## [0.44.0](https://github.com/tari-project/tari/compare/v0.43.3...v0.44.0) (2023-01-18)


### ⚠ BREAKING CHANGES

* prune mode sync (#5124)

### Features

* add tx_id_to export ([#5126](https://github.com/tari-project/tari/issues/5126)) ([7eeeff4](https://github.com/tari-project/tari/commit/7eeeff4bbd5a147bd35e9ae7af75dba1da87383b))
* increase wallet FFI error codes ([#5118](https://github.com/tari-project/tari/issues/5118)) ([d5db596](https://github.com/tari-project/tari/commit/d5db596a2f4522427af7ff380b6e4974152d6ada))
* provide password feedback ([#5111](https://github.com/tari-project/tari/issues/5111)) ([a568e04](https://github.com/tari-project/tari/commit/a568e0464c5da047df316356edb856bff34de4f0))


### Bug Fixes

* add burnt utxos to side chain query ([#5125](https://github.com/tari-project/tari/issues/5125)) ([fb2fa4b](https://github.com/tari-project/tari/commit/fb2fa4b4c7b3a72360926c4d300cd0ce0056dc54))
* automatically set base node fetures on startup, sign only if necessary ([#5108](https://github.com/tari-project/tari/issues/5108)) ([9aa9436](https://github.com/tari-project/tari/commit/9aa9436e945f6db59b34ad9c29a973fdc6515eda))
* **dht:** check for empty body contents in initial msg validation ([#5123](https://github.com/tari-project/tari/issues/5123)) ([48bf2d9](https://github.com/tari-project/tari/commit/48bf2d9302dcc1c8c0953a4576d09dc07577cb3f))
* prune mode sync ([#5124](https://github.com/tari-project/tari/issues/5124)) ([8fa076a](https://github.com/tari-project/tari/commit/8fa076ad0ea5d9c4408b0e863e4f24cfa2a8258a))
* vanity_id example should create id with base node features ([#5107](https://github.com/tari-project/tari/issues/5107)) ([3b21199](https://github.com/tari-project/tari/commit/3b21199dcf4639a7ca5cff727bcb49927b624842))

### [0.43.3](https://github.com/tari-project/tari/compare/v0.43.2...v0.43.3) (2023-01-12)


### Features

* add new igor seeds ([#5106](https://github.com/tari-project/tari/issues/5106)) ([61d1b5e](https://github.com/tari-project/tari/commit/61d1b5e80039c4908b6c0207939c22af2fa3e939))
* add to/from json string for unblinded utxo in wallet ffi ([#5098](https://github.com/tari-project/tari/issues/5098)) ([af25b63](https://github.com/tari-project/tari/commit/af25b63d2909af3cdb025532784bdba118d9f876))


### Bug Fixes

* add const to FixedHash::zero ([#5084](https://github.com/tari-project/tari/issues/5084)) ([2d1bc82](https://github.com/tari-project/tari/commit/2d1bc823274e351b2b413a640bc71aa4d5d6c798))
* console wallet spacing and naming ([#5025](https://github.com/tari-project/tari/issues/5025)) ([e4a6303](https://github.com/tari-project/tari/commit/e4a63033febd01e5b0d4c6dfc9a0b387bb58a5b1))
* functional wallet encryption (issue [#5007](https://github.com/tari-project/tari/issues/5007)) ([#5043](https://github.com/tari-project/tari/issues/5043)) ([7b2311e](https://github.com/tari-project/tari/commit/7b2311e40e2619109dcb4572d9d86d3f4463324e))
* header sync start info ([#5086](https://github.com/tari-project/tari/issues/5086)) ([df53843](https://github.com/tari-project/tari/commit/df53843d4e129fbc1e551f0f1d3560bbc28aed86))
* header sync stuck trying to sync from base node  ([#5080](https://github.com/tari-project/tari/issues/5080)) ([0961f49](https://github.com/tari-project/tari/commit/0961f497ebd9e8478313b88738a2c5bde4608eb3))
* improved encryption key handling ([#5027](https://github.com/tari-project/tari/issues/5027)) ([b2bed79](https://github.com/tari-project/tari/commit/b2bed79a744592b99c0f01a957750f12f787072e))
* update message and signature key types  ([#5064](https://github.com/tari-project/tari/issues/5064)) ([a94189d](https://github.com/tari-project/tari/commit/a94189d3f5500ddc3222aada0bc30c014f2b7e7a))
* use range proof batch splitting  ([#5081](https://github.com/tari-project/tari/issues/5081)) ([70c522b](https://github.com/tari-project/tari/commit/70c522b400d9406855a0b65d78c09e916ccfa274))
* wallet errors ([#5045](https://github.com/tari-project/tari/issues/5045)) ([9b16ffb](https://github.com/tari-project/tari/commit/9b16ffb9925d07f3adeab1f1fd6f4163e493a3c7))

### [0.43.2](https://github.com/tari-project/tari/compare/v0.43.1...v0.43.2) (2022-12-19)


### Features

* add burn-tari to make-it-rain ([#5038](https://github.com/tari-project/tari/issues/5038)) ([62dfd38](https://github.com/tari-project/tari/commit/62dfd383b3bfae40440a60ec0b11a2d71bafd691))


### Bug Fixes

* **ci:** pin ci to ubuntu 20.04 ([#5047](https://github.com/tari-project/tari/issues/5047)) ([1cafba7](https://github.com/tari-project/tari/commit/1cafba73950349b19181f612633040804fe1800d))
* **core:** fix build issues and add ban check listening ([#5041](https://github.com/tari-project/tari/issues/5041)) ([774ab7a](https://github.com/tari-project/tari/commit/774ab7ad4e6033df315efe900b6f3f2b91f059ea))
* **core:** fixes stale chain metadata being sent to listening state ([#5039](https://github.com/tari-project/tari/issues/5039)) ([aaf99b7](https://github.com/tari-project/tari/commit/aaf99b7183b0977076684bd1128ab32322efaa79))
* support arbitrary range proof batching ([#5049](https://github.com/tari-project/tari/issues/5049)) ([3dd10bd](https://github.com/tari-project/tari/commit/3dd10bdfda21d241b53c3cf2bf9c1b96c373cdeb))

### [0.43.1](https://github.com/tari-project/tari/compare/v0.43.0...v0.43.1) (2022-12-12)


### Bug Fixes

* **ci:** workaround - lock linux-x86_64 to ubuntu 20.04 ([#5032](https://github.com/tari-project/tari/issues/5032)) ([dc2cd82](https://github.com/tari-project/tari/commit/dc2cd82c3f1d03a8922f56fde9bfef3c289297c1))

## [0.43.0](https://github.com/tari-project/tari/compare/v0.42.0...v0.43.0) (2022-12-08)


### ⚠ BREAKING CHANGES

* input and output signatures (#4983)

### Features

* add utxo import and export for ffi ([#4999](https://github.com/tari-project/tari/issues/4999)) ([9cda0bb](https://github.com/tari-project/tari/commit/9cda0bb985c995958c6b33bbb41690776129e2ac))
* improve logging of dropped channel ([#5013](https://github.com/tari-project/tari/issues/5013)) ([4650153](https://github.com/tari-project/tari/commit/46501539e2e3cc377a2dc46a8cfed02f24790bcc))
* remove duplicate errors  ([#5009](https://github.com/tari-project/tari/issues/5009)) ([0c9477b](https://github.com/tari-project/tari/commit/0c9477b51f2e50a8323c498e27af440d21b4ea16))
* revalidate invalid utxo ([#5020](https://github.com/tari-project/tari/issues/5020)) ([f418d73](https://github.com/tari-project/tari/commit/f418d73eefbdca10c3adcea8c597df627368cef6))


### Bug Fixes

* **base_layer/core:** fixes incorrect validator node merkle root calculation ([#5005](https://github.com/tari-project/tari/issues/5005)) ([951c0d6](https://github.com/tari-project/tari/commit/951c0d6b247da782082c5f98ad9c43de4110cc66))
* **ci:** wallet ffi build fix ([#4993](https://github.com/tari-project/tari/issues/4993)) ([5145368](https://github.com/tari-project/tari/commit/5145368a66643dba88742252099b1dcf1932928e))
* coinbase extra info is not checked ([#4995](https://github.com/tari-project/tari/issues/4995)) ([af95b45](https://github.com/tari-project/tari/commit/af95b45935c2ea0ac0f66ccbeaeee6a40d408fca))
* currently newly created wallet does not prompt seed words ([#5019](https://github.com/tari-project/tari/issues/5019)) ([#5022](https://github.com/tari-project/tari/issues/5022)) ([96cf8aa](https://github.com/tari-project/tari/commit/96cf8aaaa4cc3a0b209baa49763bbe18893ab2ae))
* improve key handling  ([#4994](https://github.com/tari-project/tari/issues/4994)) ([f069b14](https://github.com/tari-project/tari/commit/f069b14527d269562976413b3c56d0f3725fa707))
* input and output signatures ([#4983](https://github.com/tari-project/tari/issues/4983)) ([a0f1d95](https://github.com/tari-project/tari/commit/a0f1d9588bef9d872f747a59eadffcad7d2effc9))
* remove optionals from wallet set up ([#4984](https://github.com/tari-project/tari/issues/4984)) ([33e6dbf](https://github.com/tari-project/tari/commit/33e6dbfdf3f08b0e5e299396b0beb4fdc0b8970d))
* seed words should be used in wallet recovery (see issue [#4894](https://github.com/tari-project/tari/issues/4894)) ([#5010](https://github.com/tari-project/tari/issues/5010)) ([68a9f76](https://github.com/tari-project/tari/commit/68a9f7617c1b0a7d8ddc8eaaf5d3980f1e71ea2c))
* show mined timestamp for import tx ([#5012](https://github.com/tari-project/tari/issues/5012)) ([49a11d9](https://github.com/tari-project/tari/commit/49a11d9c2c5aff2ab8a17f5671523b9540739ab5))
* update randomx-rs dependency  ([#5011](https://github.com/tari-project/tari/issues/5011)) ([5361dd9](https://github.com/tari-project/tari/commit/5361dd902070403c283b8e6a4f89fe9fff235b53))

## [0.42.0](https://github.com/tari-project/tari/compare/v0.41.0...v0.42.0) (2022-12-02)


### ⚠ BREAKING CHANGES

* **core:** sort validate set by shard key (#4952)
* implement validator node registration as per RFC-0313 (#4928)

### Features

* change log level ffi comms ([#4973](https://github.com/tari-project/tari/issues/4973)) ([554e783](https://github.com/tari-project/tari/commit/554e783100c16e3b740b22e0b2a75c8760a51a06))
* implement validator node registration as per RFC-0313 ([#4928](https://github.com/tari-project/tari/issues/4928)) ([8569f7c](https://github.com/tari-project/tari/commit/8569f7c7108bc700d016239a5272e09ed3d0f593)), closes [#4927](https://github.com/tari-project/tari/issues/4927)
* log app version on startup ([#4970](https://github.com/tari-project/tari/issues/4970)) ([2962028](https://github.com/tari-project/tari/commit/29620287f4ccea6f5ca7ca0b2b71e14ba21b4a4d))
* relax zeroize  ([#4961](https://github.com/tari-project/tari/issues/4961)) ([a6e8991](https://github.com/tari-project/tari/commit/a6e899159db5138ec03b97367d5f8873530b5a22))
* relax zeroize dependencies ([#4971](https://github.com/tari-project/tari/issues/4971)) ([10a19d5](https://github.com/tari-project/tari/commit/10a19d5e790ea7041c8c89e47aa144d3bb14c91a))
* remove extra validation ([#4981](https://github.com/tari-project/tari/issues/4981)) ([3f1ebf6](https://github.com/tari-project/tari/commit/3f1ebf611b62d46148e7933fda7e497514012591))
* reset broken sync ([#4955](https://github.com/tari-project/tari/issues/4955)) ([01e9e7e](https://github.com/tari-project/tari/commit/01e9e7ef10e5392a55a50b82dadb3e3e0c0da529))
* trigger validation on import ([#4962](https://github.com/tari-project/tari/issues/4962)) ([163dce0](https://github.com/tari-project/tari/commit/163dce02ca7d8842f4198b2513f6bdcbb0e0c729))


### Bug Fixes

* **ci:** update libtari_wallet_ffi sha256sums ([#4968](https://github.com/tari-project/tari/issues/4968)) ([5de63d3](https://github.com/tari-project/tari/commit/5de63d35b923a0e78a4da3bdc56ad1b250b4fb47))
* console wallet timestamp display ([#4942](https://github.com/tari-project/tari/issues/4942)) ([baa196f](https://github.com/tari-project/tari/commit/baa196fa5429e488a068ad5036d7ea19873fc3ca))
* **core:** sort validate set by shard key ([#4952](https://github.com/tari-project/tari/issues/4952)) ([349d429](https://github.com/tari-project/tari/commit/349d4292c4fffd102ad83b3fcb49ff208b0d7536))
* hide sensitive data on tari repo (see issue [#4846](https://github.com/tari-project/tari/issues/4846)) ([#4967](https://github.com/tari-project/tari/issues/4967)) ([bcc47e1](https://github.com/tari-project/tari/commit/bcc47e1370d0ca5b61604e2922f899f80b71a72f))
* minimize potential memory leaks of sensitive data on the wallet code ([#4953](https://github.com/tari-project/tari/issues/4953)) ([e364994](https://github.com/tari-project/tari/commit/e364994d30cb5e71b9dd87b485197d023d3121e0))
* node gets banned on reorg ([#4949](https://github.com/tari-project/tari/issues/4949)) ([5bcf6e5](https://github.com/tari-project/tari/commit/5bcf6e5453d451063a1776fa38b4f14aaf07ac88))
* **wallet:** fix wallet_setting keys ([#4976](https://github.com/tari-project/tari/issues/4976)) ([f2cbe6f](https://github.com/tari-project/tari/commit/f2cbe6f75d6cebad441fbf92270213b49349ed1f))
* **wallet:** invalid metadata sig when creating code template utxo ([#4975](https://github.com/tari-project/tari/issues/4975)) ([a8e2e00](https://github.com/tari-project/tari/commit/a8e2e00c09673b0a692f831e20fefd8652ce3572))
* **wallet:** slightly improve error output for failed decryption ([#4972](https://github.com/tari-project/tari/issues/4972)) ([b2370b1](https://github.com/tari-project/tari/commit/b2370b18e86a2e8cc9acf61ed4db22c0148710fb))

## [0.41.0](https://github.com/tari-project/tari/compare/v0.40.2...v0.41.0) (2022-11-25)


### ⚠ BREAKING CHANGES

* update commitment signature  (#4943)

### Features

* add default grpc for localnet ([#4937](https://github.com/tari-project/tari/issues/4937)) ([1e2d227](https://github.com/tari-project/tari/commit/1e2d2274626e368011b58e8c15aa3bb6294f4982))
* **ci:** expose iOS libwallet individually ([#4951](https://github.com/tari-project/tari/issues/4951)) ([e69997c](https://github.com/tari-project/tari/commit/e69997cc27f106e6f89e662218dd72f47ba5a0c8))
* only coinbase output features may have metadata set, and is of limited size; ref [#4908](https://github.com/tari-project/tari/issues/4908) ([#4960](https://github.com/tari-project/tari/issues/4960)) ([22b1330](https://github.com/tari-project/tari/commit/22b13307991698e284d2186ad06db663aedcb3d9))
* replace consensus with borsh ([#4920](https://github.com/tari-project/tari/issues/4920)) ([e669443](https://github.com/tari-project/tari/commit/e669443c9a6ca48a03ccd5d0fff2a1a917901ab9))
* timestamp validation ([#4887](https://github.com/tari-project/tari/issues/4887)) ([4be02b6](https://github.com/tari-project/tari/commit/4be02b66ff2b5eb82f8f061d379d10e7414dc84e))
* update commitment signature  ([#4943](https://github.com/tari-project/tari/issues/4943)) ([00e98f9](https://github.com/tari-project/tari/commit/00e98f9edede034c9135fcc7a87a01a38bdf01b4))


### Bug Fixes

* add hidden types and seed words to key manager ([#4925](https://github.com/tari-project/tari/issues/4925)) ([0bdb568](https://github.com/tari-project/tari/commit/0bdb568fb33643665a151d81db847cf82989a7fe))
* **ci:** update GHA release process ([#4945](https://github.com/tari-project/tari/issues/4945)) ([2af6c94](https://github.com/tari-project/tari/commit/2af6c94417a7cdaab35b91d03f6fba5dbb45961f))
* config cleanup ([#4938](https://github.com/tari-project/tari/issues/4938)) ([68f990f](https://github.com/tari-project/tari/commit/68f990fb568293992bb1bad596f9616b1a34610a))
* deleted_txo_mmr_position_to_height_index  already exists error ([#4924](https://github.com/tari-project/tari/issues/4924)) ([0269f11](https://github.com/tari-project/tari/commit/0269f1105a5210be41a1da50784a2bc7d9f12069))
* remove unused ffi types and methods ([#4948](https://github.com/tari-project/tari/issues/4948)) ([5703d02](https://github.com/tari-project/tari/commit/5703d02d419b1a5f49f4523707f7f689c01eb1b5))
* use same instance of randomx factory for statemachine and validation ([#4947](https://github.com/tari-project/tari/issues/4947)) ([9aed188](https://github.com/tari-project/tari/commit/9aed188ccd7b2caffa10e061ba0d0c3253fb0b16))

### [0.40.2](https://github.com/tari-project/tari/compare/v0.40.1...v0.40.2) (2022-11-18)


### Features

* upgrade tari_crypto sign api ([#4932](https://github.com/tari-project/tari/issues/4932)) ([e2b7ad1](https://github.com/tari-project/tari/commit/e2b7ad186e8ce311576549e25e3ae10770ba0c6b))


### Bug Fixes

* **dht:** use limited ban period for invalid peer ([#4933](https://github.com/tari-project/tari/issues/4933)) ([04a3a8f](https://github.com/tari-project/tari/commit/04a3a8fbb8932b06293abb1fe59c597f1bf3a2a3))

### [0.40.1](https://github.com/tari-project/tari/compare/v0.40.0...v0.40.1) (2022-11-17)


### Bug Fixes

* set wallet start scan height to birthday and not 0 (see issue [#4807](https://github.com/tari-project/tari/issues/4807)) ([#4911](https://github.com/tari-project/tari/issues/4911)) ([797f91a](https://github.com/tari-project/tari/commit/797f91a91578e851b9eefe939294f919c7fec978))

## [0.40.0](https://github.com/tari-project/tari/compare/v0.39.0...v0.40.0) (2022-11-16)


### ⚠ BREAKING CHANGES

* add tari address for wallet to use (#4881)

### Features

* add tari address for wallet to use ([#4881](https://github.com/tari-project/tari/issues/4881)) ([26aacc7](https://github.com/tari-project/tari/commit/26aacc7411866e920d5aa0fa62f5b8ae9e143946))


### Bug Fixes

* **comms:** spawn liveness check after address is final ([#4919](https://github.com/tari-project/tari/issues/4919)) ([f558a11](https://github.com/tari-project/tari/commit/f558a11222a322bac93b8a51b7240442f4a9e9c9))
* remove fs2 dependency from tari_common ([#4921](https://github.com/tari-project/tari/issues/4921)) ([dca7b06](https://github.com/tari-project/tari/commit/dca7b0614c6c27a13417e6108207e9605557551e))
* updates for SafePassword API change ([#4927](https://github.com/tari-project/tari/issues/4927)) ([92d73e4](https://github.com/tari-project/tari/commit/92d73e458319a0bd3d897ebc795e52f0597392b7))

## [0.39.0](https://github.com/tari-project/tari/compare/v0.38.8...v0.39.0) (2022-11-14)


### ⚠ BREAKING CHANGES

* merges feature-dan into development (#4913)
* **wallet:** use KDFs on ECDH shared secrets (#4847)
* **core:** remove unused get_committees call from base node (#4880)
* refactor `CipherSeed`, zeroize, and fix key derivation (#4860)
* impl final tari pow algorithm (#4862)
* **core:** adds utxo and block info to get_template_registrations request (#4789)

### Features

* add block height to input request to get network consensus constants ([#4856](https://github.com/tari-project/tari/issues/4856)) ([23b4313](https://github.com/tari-project/tari/commit/23b43131102fbca030f825c7c8df7ec9f698932f))
* add grpc to get shard key for public key ([#4654](https://github.com/tari-project/tari/issues/4654)) ([0fd3256](https://github.com/tari-project/tari/commit/0fd32569c9bb321fc866681301bbb759888d83ae))
* add missing fields to grpc consensus constants interface ([#4845](https://github.com/tari-project/tari/issues/4845)) ([ce6c22f](https://github.com/tari-project/tari/commit/ce6c22f9eb02a7932afc5b71fd73e34da03791ff))
* add static lifetime to emission amounts calculation ([#4851](https://github.com/tari-project/tari/issues/4851)) ([5b0eb04](https://github.com/tari-project/tari/commit/5b0eb0459c7d29a25339c22a289153d27d57388e))
* add validator node registration ([#4507](https://github.com/tari-project/tari/issues/4507)) ([96a30c1](https://github.com/tari-project/tari/commit/96a30c1662a88e10059da17d114148fe06bf9c43))
* **base_node_grpc_client:** add getActiveValidatorNodes method ([#4719](https://github.com/tari-project/tari/issues/4719)) ([cfa05be](https://github.com/tari-project/tari/commit/cfa05beca87d3ac4687e1794c7d6b6aded5b0671))
* **core:** add template registration sidechain features ([#4470](https://github.com/tari-project/tari/issues/4470)) ([8ee5a05](https://github.com/tari-project/tari/commit/8ee5a05da3bc1de49ac65a6674c60381f72af21f))
* **core:** add validator registration sidechain feature ([#4690](https://github.com/tari-project/tari/issues/4690)) ([0fef174](https://github.com/tari-project/tari/commit/0fef17463faf67ea3a427d4f4a43b1e690acfab7))
* **core:** store and fetch templates from lmdb ([#4726](https://github.com/tari-project/tari/issues/4726)) ([27f77b2](https://github.com/tari-project/tari/commit/27f77b27e67f748631664f7cc94e34065fe48b7c))
* impl final tari pow algorithm ([#4862](https://github.com/tari-project/tari/issues/4862)) ([a580103](https://github.com/tari-project/tari/commit/a58010370afe984d969fd7e54ac7417302e93906)), closes [#4875](https://github.com/tari-project/tari/issues/4875)
* mempool sync wait for node initial sync ([#4897](https://github.com/tari-project/tari/issues/4897)) ([5526721](https://github.com/tari-project/tari/commit/55267216983c110b8bc3b6d59f137f5191bdea92))
* merges feature-dan into development ([#4913](https://github.com/tari-project/tari/issues/4913)) ([539e758](https://github.com/tari-project/tari/commit/539e758245e2a33bf67ac53a1b205202b5ac7dfc))
* remove tracing_subscriber ([#4906](https://github.com/tari-project/tari/issues/4906)) ([956b279](https://github.com/tari-project/tari/commit/956b27954dda1f15f82bff0ba0ba0ee1f0880d2d))


### Bug Fixes

* **base-node:** use less harsh emoji for unreachable node ([#4855](https://github.com/tari-project/tari/issues/4855)) ([2d90e91](https://github.com/tari-project/tari/commit/2d90e91a198d62c887e721e4a60814f21b7bc686))
* **ci:** correct ARM64 builds ([#4876](https://github.com/tari-project/tari/issues/4876)) ([7628692](https://github.com/tari-project/tari/commit/7628692a59e7abf9978fb928d96744ce05421d72))
* **ci:** selectively revert resolver for arm64 builds ([#4871](https://github.com/tari-project/tari/issues/4871)) ([cd88484](https://github.com/tari-project/tari/commit/cd88484d8ef6ac864210ea8e2a5f31a02e86fd7b))
* **ci:** update GHA set-output plus dependabot schedule for GHA ([#4857](https://github.com/tari-project/tari/issues/4857)) ([f978507](https://github.com/tari-project/tari/commit/f978507e795b571add178ec461da4b10864c374c))
* **comms/peer_manager:** fix possible panic in offline calc ([#4877](https://github.com/tari-project/tari/issues/4877)) ([c0d1f58](https://github.com/tari-project/tari/commit/c0d1f585318e8200f155680227712aa22b373fcf))
* computation of vn mmr ([#4772](https://github.com/tari-project/tari/issues/4772)) ([64002e9](https://github.com/tari-project/tari/commit/64002e9c442f7a3b69343d580254e4e93ad69dd4))
* **core/metrics:** set target difficulty as single value ([#4902](https://github.com/tari-project/tari/issues/4902)) ([f625f73](https://github.com/tari-project/tari/commit/f625f7358ff5d4d0b51e77ad8b4e6cf2d0171e6b))
* **core:** add txo version checks to async validator ([#4852](https://github.com/tari-project/tari/issues/4852)) ([2cf51b8](https://github.com/tari-project/tari/commit/2cf51b855a5600653b96b1c0317c54d38fa7c55b))
* **core:** adds utxo and block info to get_template_registrations request ([#4789](https://github.com/tari-project/tari/issues/4789)) ([9e81c7b](https://github.com/tari-project/tari/commit/9e81c7b6257773ddca970982adb89a1e0d548e2b))
* **core:** bring validator node MR inline with other merkle root code ([#4692](https://github.com/tari-project/tari/issues/4692)) ([613b655](https://github.com/tari-project/tari/commit/613b65571540814afee49cdbfee834e5995dc85b))
* **core:** remove unused get_committees call from base node ([#4880](https://github.com/tari-project/tari/issues/4880)) ([392d541](https://github.com/tari-project/tari/commit/392d541285e0766ffaea872063a21f8968715b7c))
* correct value for validator_node_timeout consensus constant in localnet ([#4879](https://github.com/tari-project/tari/issues/4879)) ([bd49bf2](https://github.com/tari-project/tari/commit/bd49bf2dff921d05dc7ed969464d4b8eea0cb2ec))
* delete orphans if they exist ([#4868](https://github.com/tari-project/tari/issues/4868)) ([6ff1c02](https://github.com/tari-project/tari/commit/6ff1c02d3451d856a7c0c979109aaae99dc38ca1))
* **dht:** use new DHKE shared secret type ([#4844](https://github.com/tari-project/tari/issues/4844)) ([234571d](https://github.com/tari-project/tari/commit/234571dc5241bd6122525b02706ca68aae300308))
* fix get shard key ([#4744](https://github.com/tari-project/tari/issues/4744)) ([3a4dd50](https://github.com/tari-project/tari/commit/3a4dd5096559dc7eea2d5d5c90bc64083b766c1a))
* fix validator node registration logic ([#4718](https://github.com/tari-project/tari/issues/4718)) ([72018f4](https://github.com/tari-project/tari/commit/72018f4834b8ee8fe1228c25a6be33189bdd2a3c))
* force wallet sqlite to do checkpoint after db decryption ([#4905](https://github.com/tari-project/tari/issues/4905)) ([55d1334](https://github.com/tari-project/tari/commit/55d133494270fe92ab7cf48d58f18d2a2bdecd17))
* recover mined coinbase ([#4896](https://github.com/tari-project/tari/issues/4896)) ([2028136](https://github.com/tari-project/tari/commit/20281361c58fe3d70acbb654a6cb7e66e3f34e19))
* refactor `CipherSeed`, zeroize, and fix key derivation ([#4860](https://github.com/tari-project/tari/issues/4860)) ([b190c26](https://github.com/tari-project/tari/commit/b190c267222dd883c8f281e09056ee566c8f4684))
* remove tari script serialization fix migration ([#4874](https://github.com/tari-project/tari/issues/4874)) ([44ed0c8](https://github.com/tari-project/tari/commit/44ed0c89e6f37ac08776d5e0e2d30778ac69c5cb))
* remove unused config for validator node ([#4849](https://github.com/tari-project/tari/issues/4849)) ([df5d78e](https://github.com/tari-project/tari/commit/df5d78eff10227834313ca2a90ade0c73e8c08e3))
* **wallet/grpc:** add transaction id and template_address to template_reg response ([#4788](https://github.com/tari-project/tari/issues/4788)) ([4060935](https://github.com/tari-project/tari/commit/4060935ded9c4192c58f5a8ee0b7443ff285f1b1))
* **wallet:** use KDFs on ECDH shared secrets ([#4847](https://github.com/tari-project/tari/issues/4847)) ([3d1a51c](https://github.com/tari-project/tari/commit/3d1a51cb0907ce99a59f42a75abe706169e131d1))

### [0.38.8](https://github.com/tari-project/tari/compare/v0.38.7...v0.38.8) (2022-10-25)


### Features

* add deepsource config ([dceea99](https://github.com/tari-project/tari/commit/dceea99968c803cc8c638df376c4d5cf6966ada9))
* add more detailed error mapping for the ffi ([#4840](https://github.com/tari-project/tari/issues/4840)) ([b27391e](https://github.com/tari-project/tari/commit/b27391ead238f36dd7042a1a6cfde231f7ac8d41))
* add multisig script that returns aggregate of signed public keys ([#4742](https://github.com/tari-project/tari/issues/4742)) ([c004e30](https://github.com/tari-project/tari/commit/c004e30925049865bc84fa5c3ce4cd06b2765882))
* add opcode versions ([#4836](https://github.com/tari-project/tari/issues/4836)) ([c8abe99](https://github.com/tari-project/tari/commit/c8abe998454d9f0ddbc3cfa627979c7d24b8d5ec))
* better FFI feedback from transaction validation ([#4827](https://github.com/tari-project/tari/issues/4827)) ([3c97be4](https://github.com/tari-project/tari/commit/3c97be46ac3bfcde378a38e03c7cfa8cc2436298))
* **comms:** adds periodic socket-level liveness checks ([#4819](https://github.com/tari-project/tari/issues/4819)) ([2bea05f](https://github.com/tari-project/tari/commit/2bea05f89c52edf39d849a4dc9e917d13381e51c))


### Bug Fixes

* **base-node:** use Network::from_str to parse network in cli ([#4838](https://github.com/tari-project/tari/issues/4838)) ([47d279e](https://github.com/tari-project/tari/commit/47d279ed506c815f3db30c4b63c2b7ed7e9283dc))
* **comms/rpc:** measures client-side latency to first message received ([#4817](https://github.com/tari-project/tari/issues/4817)) ([02b8660](https://github.com/tari-project/tari/commit/02b8660f3293abdbef11a27123916044c9682f82))
* **core:** dont request full non-tip block if block is empty ([#4802](https://github.com/tari-project/tari/issues/4802)) ([becff0f](https://github.com/tari-project/tari/commit/becff0fe94714d70bf9bd5f1f214343d24e61cfe))
* **core:** increase sync timeouts ([#4800](https://github.com/tari-project/tari/issues/4800)) ([87dfab5](https://github.com/tari-project/tari/commit/87dfab518402309c1f5eea35027b552afcba06ff))
* **core:** periodically commit large transaction in prune_to_height ([#4805](https://github.com/tari-project/tari/issues/4805)) ([700a007](https://github.com/tari-project/tari/commit/700a0077731f2955cb7686fc72b808f26553c39f))
* **dht:** fix over allocation for encrypted messages ([#4832](https://github.com/tari-project/tari/issues/4832)) ([d29a64c](https://github.com/tari-project/tari/commit/d29a64c975951cd362fb98027870282f244bf218))
* **dht:** zeroize AEAD keys on drop ([#4843](https://github.com/tari-project/tari/issues/4843)) ([9957222](https://github.com/tari-project/tari/commit/9957222e452fe09936550dbe1e4cbc4abbfc4365))
* list-connections ([#4841](https://github.com/tari-project/tari/issues/4841)) ([23b2c9a](https://github.com/tari-project/tari/commit/23b2c9a529f6ce7523de23dd46c5a1ff911abec8))
* remove clear_on_drop dependency ([#4848](https://github.com/tari-project/tari/issues/4848)) ([9edbbce](https://github.com/tari-project/tari/commit/9edbbce9c78c91ba74b4dd74c176c849ed11ee4e))

### [0.38.7](https://github.com/tari-project/tari/compare/v0.38.6...v0.38.7) (2022-10-11)


### Bug Fixes

* **core:** only resize db if migration is required ([#4792](https://github.com/tari-project/tari/issues/4792)) ([4811a57](https://github.com/tari-project/tari/commit/4811a5772665af4e3b9007ccadedfc651e1d232e))
* **miner:** clippy error ([#4793](https://github.com/tari-project/tari/issues/4793)) ([734db22](https://github.com/tari-project/tari/commit/734db22bbdd36b5371aa9c70f4342bb0d3c2f3a4))

### [0.38.6](https://github.com/tari-project/tari/compare/v0.38.5...v0.38.6) (2022-10-11)


### Features

* **base-node:** add client connection count to status line ([#4774](https://github.com/tari-project/tari/issues/4774)) ([8339b1d](https://github.com/tari-project/tari/commit/8339b1de1bace96671d8eba0cf309adb9f78014a))
* move nonce to first in sha hash ([#4778](https://github.com/tari-project/tari/issues/4778)) ([054a314](https://github.com/tari-project/tari/commit/054a314f015ab7a3f1e571f3ee0c7a58ad0ebb5a))
* remove dalek ng ([#4769](https://github.com/tari-project/tari/issues/4769)) ([953b0b7](https://github.com/tari-project/tari/commit/953b0b7cfc371467e7d15e933e79c8d07712f666))


### Bug Fixes

* batch rewind operations ([#4752](https://github.com/tari-project/tari/issues/4752)) ([79d3c47](https://github.com/tari-project/tari/commit/79d3c47a86bc37be0117b33c869f9e04df068384))
* **ci:** fix client path for nodejs  ([#4765](https://github.com/tari-project/tari/issues/4765)) ([c7b5e68](https://github.com/tari-project/tari/commit/c7b5e68b400c79040f2dd92ee1cc779224e463ee))
* **core:** only resize db if migration is required ([#4792](https://github.com/tari-project/tari/issues/4792)) ([4811a57](https://github.com/tari-project/tari/commit/4811a5772665af4e3b9007ccadedfc651e1d232e))
* **dht:** remove some invalid saf failure cases ([#4787](https://github.com/tari-project/tari/issues/4787)) ([86b4d94](https://github.com/tari-project/tari/commit/86b4d9437f87cb31ed922ff7a7dc73e7fe29eb69))
* fix config.toml bug ([#4780](https://github.com/tari-project/tari/issues/4780)) ([f6043c1](https://github.com/tari-project/tari/commit/f6043c1f03f33a34e2612516ffca8a589e319001))
* **miner:** clippy error ([#4793](https://github.com/tari-project/tari/issues/4793)) ([734db22](https://github.com/tari-project/tari/commit/734db22bbdd36b5371aa9c70f4342bb0d3c2f3a4))
* **p2p/liveness:** remove fallible unwrap ([#4784](https://github.com/tari-project/tari/issues/4784)) ([e59be99](https://github.com/tari-project/tari/commit/e59be99401fc4b50f1b4f5a6a16948959e5c56a1))
* **tari-script:** use tari script encoding for execution stack serde de/serialization ([#4791](https://github.com/tari-project/tari/issues/4791)) ([c62f7eb](https://github.com/tari-project/tari/commit/c62f7eb6c5b6b4336c7351bd89cb3a700fde1bb2))

### [0.38.6](https://github.com/tari-project/tari/compare/v0.38.5...v0.38.6) (2022-10-11)


### Features

* **base-node:** add client connection count to status line ([#4774](https://github.com/tari-project/tari/issues/4774)) ([8339b1d](https://github.com/tari-project/tari/commit/8339b1de1bace96671d8eba0cf309adb9f78014a))
* move nonce to first in sha hash ([#4778](https://github.com/tari-project/tari/issues/4778)) ([054a314](https://github.com/tari-project/tari/commit/054a314f015ab7a3f1e571f3ee0c7a58ad0ebb5a))
* remove dalek ng ([#4769](https://github.com/tari-project/tari/issues/4769)) ([953b0b7](https://github.com/tari-project/tari/commit/953b0b7cfc371467e7d15e933e79c8d07712f666))


### Bug Fixes

* batch rewind operations ([#4752](https://github.com/tari-project/tari/issues/4752)) ([79d3c47](https://github.com/tari-project/tari/commit/79d3c47a86bc37be0117b33c869f9e04df068384))
* **ci:** fix client path for nodejs  ([#4765](https://github.com/tari-project/tari/issues/4765)) ([c7b5e68](https://github.com/tari-project/tari/commit/c7b5e68b400c79040f2dd92ee1cc779224e463ee))
* **dht:** remove some invalid saf failure cases ([#4787](https://github.com/tari-project/tari/issues/4787)) ([86b4d94](https://github.com/tari-project/tari/commit/86b4d9437f87cb31ed922ff7a7dc73e7fe29eb69))
* fix config.toml bug ([#4780](https://github.com/tari-project/tari/issues/4780)) ([f6043c1](https://github.com/tari-project/tari/commit/f6043c1f03f33a34e2612516ffca8a589e319001))
* **p2p/liveness:** remove fallible unwrap ([#4784](https://github.com/tari-project/tari/issues/4784)) ([e59be99](https://github.com/tari-project/tari/commit/e59be99401fc4b50f1b4f5a6a16948959e5c56a1))
* **tari-script:** use tari script encoding for execution stack serde de/serialization ([#4791](https://github.com/tari-project/tari/issues/4791)) ([c62f7eb](https://github.com/tari-project/tari/commit/c62f7eb6c5b6b4336c7351bd89cb3a700fde1bb2))

### [0.38.5](https://github.com/tari-project/tari/compare/v0.38.4...v0.38.5) (2022-10-03)


### Features

* add sql transactions to encumbering queries ([#4716](https://github.com/tari-project/tari/issues/4716)) ([a25d216](https://github.com/tari-project/tari/commit/a25d21678e9863bf1d708ca425e9ca0951cda782))
* change priority in mempool to take into account age ([#4737](https://github.com/tari-project/tari/issues/4737)) ([0dad9e8](https://github.com/tari-project/tari/commit/0dad9e805d83a6647bb3bc159869852e58de32c6))
* **clients:** add base node and wallet client crates ([#4722](https://github.com/tari-project/tari/issues/4722)) ([9d06408](https://github.com/tari-project/tari/commit/9d064080bd01a104cda3fae6204f0acd8b56a426))
* **core/sync:** add sync error status ([#4705](https://github.com/tari-project/tari/issues/4705)) ([6178548](https://github.com/tari-project/tari/commit/6178548b89084ea6a2a39dfe0df45bbf1b4c48d3))
* **core/sync:** adds `connecting` sync status ([#4698](https://github.com/tari-project/tari/issues/4698)) ([abde8e8](https://github.com/tari-project/tari/commit/abde8e8706ddb62341647d9e8648acf039ea3f69))
* different default grpc ports for different networks ([#4755](https://github.com/tari-project/tari/issues/4755)) ([933126e](https://github.com/tari-project/tari/commit/933126eb6f99e3842d68809edd1f907be27899db))
* improve bn command mode timeouts ([#4712](https://github.com/tari-project/tari/issues/4712)) ([e7b0b8f](https://github.com/tari-project/tari/commit/e7b0b8f0a3b5b5683b99f2fdf4b67e0345a7ad3d))
* improve the TMS validation process ([#4694](https://github.com/tari-project/tari/issues/4694)) ([030bece](https://github.com/tari-project/tari/commit/030becec8ad1479f394a1bc4b1285b5ee3c9d17b))
* improve txo validation logic ([#4689](https://github.com/tari-project/tari/issues/4689)) ([2b5afcf](https://github.com/tari-project/tari/commit/2b5afcfda7563da75831b9c579a1a415eb716bc5))
* **tariscript:** adds ToRistrettoPoint op-code ([#4749](https://github.com/tari-project/tari/issues/4749)) ([8f872a1](https://github.com/tari-project/tari/commit/8f872a1d5e154cb8f134474da56e917b512e18d5))
* trigger mempool sync on lag ([#4730](https://github.com/tari-project/tari/issues/4730)) ([1e22a03](https://github.com/tari-project/tari/commit/1e22a036bf965f89def9a5ae3514ee4e86886e2b))
* wallet optimize output manager db operations ([#4663](https://github.com/tari-project/tari/issues/4663)) ([25c4d99](https://github.com/tari-project/tari/commit/25c4d99699438526725701dff167e3c608af7ad5))


### Bug Fixes

* add a macos dependency to compile libtor ([#4720](https://github.com/tari-project/tari/issues/4720)) ([b41226c](https://github.com/tari-project/tari/commit/b41226c52c74d5e053e0a366931f558afb78c483))
* **base_node/grpc:** audit of error handling ([#4704](https://github.com/tari-project/tari/issues/4704)) ([595e334](https://github.com/tari-project/tari/commit/595e334ee3a7ab0d885680c6245c88e08c14a5e5))
* **base-node/grpc:** fixes panic if invalid kernel mr is given ([#4693](https://github.com/tari-project/tari/issues/4693)) ([80af7fa](https://github.com/tari-project/tari/commit/80af7fa32a37f51718f7f15113dce3f7d708dd41))
* burned reorg ([#4697](https://github.com/tari-project/tari/issues/4697)) ([08773f4](https://github.com/tari-project/tari/commit/08773f4a4522169e80d06f684e5235b61491d404))
* **ci:** add cargo cache, reduce Ubuntu dependencies and action on pull_request ([#4757](https://github.com/tari-project/tari/issues/4757)) ([33e0dc2](https://github.com/tari-project/tari/commit/33e0dc24222a24e95fbed1d5d66eaa1a340423eb))
* cli wallet cucumber ([#4739](https://github.com/tari-project/tari/issues/4739)) ([62384f9](https://github.com/tari-project/tari/commit/62384f9fc491d9fe87cfc05c659ef6002a00c8e8))
* **clients:** fix tari nodejs client proto paths ([#4743](https://github.com/tari-project/tari/issues/4743)) ([88b75dc](https://github.com/tari-project/tari/commit/88b75dc29b129ee083fa1408a6a65270d0444512))
* **comms/peer_manager:** add migration to remove onionv2 addresses ([#4748](https://github.com/tari-project/tari/issues/4748)) ([a92f205](https://github.com/tari-project/tari/commit/a92f205ff60ea47d1b58da9ec60ee9d2e0249c15))
* **comms/rpc:** increase max frame size limit for rpc requests ([#4724](https://github.com/tari-project/tari/issues/4724)) ([239b64b](https://github.com/tari-project/tari/commit/239b64bc9935b873a646c8b93a8e3011c3a4d483))
* **comms:** fixes edge case where online status event does not get published ([#4756](https://github.com/tari-project/tari/issues/4756)) ([aab729a](https://github.com/tari-project/tari/commit/aab729a139f8fa31cb43eab22abaf16bbad8f3b2))
* **core/mempool:** improve perf of retrieve transactions ([#4710](https://github.com/tari-project/tari/issues/4710)) ([f55762e](https://github.com/tari-project/tari/commit/f55762ea05e54f7711e893f1c7df4d7b670ddabd))
* **core:** broken doctests ([#4763](https://github.com/tari-project/tari/issues/4763)) ([4cbb378](https://github.com/tari-project/tari/commit/4cbb37853281615dd5c8d7009c5ab2b44f7ab0a5))
* **core:** improve logging of dropped reply channels ([#4702](https://github.com/tari-project/tari/issues/4702)) ([9768f02](https://github.com/tari-project/tari/commit/9768f02935f4fe5c84dd5fc2f9058e58251c5ff0))
* **core:** use compact inputs for block propagation ([#4714](https://github.com/tari-project/tari/issues/4714)) ([c659275](https://github.com/tari-project/tari/commit/c65927500c0792f84953274d9036d6c8d1bec72f))
* **dht/encryption:** greatly reduce heap allocations for encrypted messaging ([#4753](https://github.com/tari-project/tari/issues/4753)) ([195df85](https://github.com/tari-project/tari/commit/195df85172a22fe710e6ce082dbe82db5f6c8d19))
* ffi tests ([#4713](https://github.com/tari-project/tari/issues/4713)) ([4551ac3](https://github.com/tari-project/tari/commit/4551ac393f205f83db2e9d0faba54ed236e71400))
* fixes cargo check ([#4729](https://github.com/tari-project/tari/issues/4729)) ([851ba1d](https://github.com/tari-project/tari/commit/851ba1d4d1d6140b14f761d3e3868c9cea90d131))
* mined tx being invalid ([#4735](https://github.com/tari-project/tari/issues/4735)) ([24e396d](https://github.com/tari-project/tari/commit/24e396d9d6073b6b4b7355bb6f2558a73a0560f2))
* refactor incorrect cucumber test on burn funds via cli  ([#4679](https://github.com/tari-project/tari/issues/4679)) ([cd183ef](https://github.com/tari-project/tari/commit/cd183ef44f43cb1400716b10cee6d2e76fd9f81a))
* sync handling and increase reorg speed in mempool ([#4706](https://github.com/tari-project/tari/issues/4706)) ([a3b529a](https://github.com/tari-project/tari/commit/a3b529ad52e9654cecac76667bc748796e5573bf))
* **wallet:** fixes bug in fetch_by_commitment ([#4703](https://github.com/tari-project/tari/issues/4703)) ([97b01c2](https://github.com/tari-project/tari/commit/97b01c2b70f02ded466c866841a5d03ba49fad02))

### [0.38.4](https://github.com/tari-project/tari/compare/v0.38.3...v0.38.4) (2022-09-16)


### Features

* **ci:** add default CI and FFI testing with custom dispatch ([#4672](https://github.com/tari-project/tari/issues/4672)) ([9242051](https://github.com/tari-project/tari/commit/92420516f464146ffdbf16b7a3759012da79cf0d))


### Bug Fixes

* add burn funds command to console wallet (see issue [#4547](https://github.com/tari-project/tari/issues/4547)) ([#4655](https://github.com/tari-project/tari/issues/4655)) ([0242b1d](https://github.com/tari-project/tari/commit/0242b1d435a62433229e3e3752febca84aca7dae))
* **comms:** simplify and remove possibility of deadlock from pipelines and substream close ([#4676](https://github.com/tari-project/tari/issues/4676)) ([f41bcf9](https://github.com/tari-project/tari/commit/f41bcf930ddcfaa622c5f859b8e82331fa8981a8))
* fix potential race condition between add_block and sync ([#4677](https://github.com/tari-project/tari/issues/4677)) ([55f2b9c](https://github.com/tari-project/tari/commit/55f2b9cfe3ed254d0927f4ecc57484320eedca60))
* **p2p:** remove DETACH flag usage ([#4682](https://github.com/tari-project/tari/issues/4682)) ([947f64f](https://github.com/tari-project/tari/commit/947f64fc84e664d927ccc1043d8cff136b0e2449))
* reinsert transactions from failed block ([#4675](https://github.com/tari-project/tari/issues/4675)) ([8030364](https://github.com/tari-project/tari/commit/8030364ec67f3c9102d47fdc8e5bb45ee47cabc3))
* stray clippy error ([#4685](https://github.com/tari-project/tari/issues/4685)) ([a709282](https://github.com/tari-project/tari/commit/a709282c8729807781b45302ee8e87d235ca2d61))
* **wallet:** mark mined_height as null when pending outputs are cancelled ([#4686](https://github.com/tari-project/tari/issues/4686)) ([209ee3d](https://github.com/tari-project/tari/commit/209ee3d27d78c95f37fcdd731b34a846611dd458))

### [0.38.3](https://github.com/tari-project/tari/compare/v0.38.2...v0.38.3) (2022-09-13)


### Bug Fixes

* **ci:** libtor build on Ubuntu ([#4644](https://github.com/tari-project/tari/issues/4644)) ([6f69276](https://github.com/tari-project/tari/commit/6f692766d5cca5e9b393b2a06662c85fc7ca5aff))
* **comms/messaging:** fix possible deadlock in outbound pipeline ([#4657](https://github.com/tari-project/tari/issues/4657)) ([3fcc6a0](https://github.com/tari-project/tari/commit/3fcc6a00c663dfab6ea7a196f56d689eda5990d2))
* **core/sync:** handle deadline timeouts by changing peer ([#4649](https://github.com/tari-project/tari/issues/4649)) ([5ed997c](https://github.com/tari-project/tari/commit/5ed997cdf4ac29daa28f5e2654ace99a65ef0144))
* fee estimate ([#4656](https://github.com/tari-project/tari/issues/4656)) ([d9de2e0](https://github.com/tari-project/tari/commit/d9de2e01c745afb7c876454510191982f1e9af68))
* replace Luhn checksum with DammSum ([#4639](https://github.com/tari-project/tari/issues/4639)) ([c01471a](https://github.com/tari-project/tari/commit/c01471a663eae409d77ba703e40ecd2bb31df173))

### [0.38.2](https://github.com/tari-project/tari/compare/v0.38.1...v0.38.2) (2022-09-08)


### Bug Fixes

* **comms/rpc:** detect early close in all cases ([#4647](https://github.com/tari-project/tari/issues/4647)) ([0125051](https://github.com/tari-project/tari/commit/0125051fe6d80dbf5fe65e91a2e47e9c89a09e5b))
* exclude libtor from windows build ([#4631](https://github.com/tari-project/tari/issues/4631)) ([dffea23](https://github.com/tari-project/tari/commit/dffea2387b7f941eb798548b7eca819738f3e95e))

### [0.38.1](https://github.com/tari-project/tari/compare/v0.38.0...v0.38.1) (2022-09-07)


### Features

* allow user to select specific UTXOs when sending transactions [#4514](https://github.com/tari-project/tari/issues/4514) ([#4523](https://github.com/tari-project/tari/issues/4523)) ([4b40e61](https://github.com/tari-project/tari/commit/4b40e61154e5aa7ee32914ca48540f4f583c1d91))
* attempt to recognize the source of a recovered output ([#4580](https://github.com/tari-project/tari/issues/4580)) ([095196b](https://github.com/tari-project/tari/commit/095196bb684546eba00a9fd2e35c02ddda172437))
* **ci:** merge non-critical & long-running CI into one workflow ([#4614](https://github.com/tari-project/tari/issues/4614)) ([a81228c](https://github.com/tari-project/tari/commit/a81228c4a363035b68c09b49a4435b6fa982f3b7))
* **comms:** update yamux and snow dependencies ([#4600](https://github.com/tari-project/tari/issues/4600)) ([541877a](https://github.com/tari-project/tari/commit/541877a78b85bff9bc540b6e6d465b9bbf41ef7d))
* console and FFI should have setting to not choose outputs that reveal the address [#4403](https://github.com/tari-project/tari/issues/4403) ([#4516](https://github.com/tari-project/tari/issues/4516)) ([17bb64e](https://github.com/tari-project/tari/commit/17bb64e4174549c846aa6f39ad0235cfd4d013f1))
* hide Coinbases that are in the process of being mined ([#4602](https://github.com/tari-project/tari/issues/4602)) ([c6c47fc](https://github.com/tari-project/tari/commit/c6c47fcdc8a12078e2e1210964bdd3977b8a57ca))
* let sql in wal mode provide async db, not app level spawn blocking (transaction service) ([#4597](https://github.com/tari-project/tari/issues/4597)) ([e17c1f9](https://github.com/tari-project/tari/commit/e17c1f9696e3f4aaca73d1f711735bbdc5ffa0ec))
* make sure duplication check happens first in mempool ([#4627](https://github.com/tari-project/tari/issues/4627)) ([23e4894](https://github.com/tari-project/tari/commit/23e4894ddc21f8099a102b22bfb540c6c9dcd13d))
* remove spawn blocking calls from wallet db (wallet storage)([#4591](https://github.com/tari-project/tari/issues/4591)) ([77bb10d](https://github.com/tari-project/tari/commit/77bb10d42e8c004406d0ddd69b65575f0e111cd1))


### Bug Fixes

* add Grpc authentication to merge mining proxy (see issue [#4587](https://github.com/tari-project/tari/issues/4587)) ([#4592](https://github.com/tari-project/tari/issues/4592)) ([004c219](https://github.com/tari-project/tari/commit/004c219643ae42c0c1afcdb835542e53b581bfa3))
* change wallet log target from error to trace (see issue [#4586](https://github.com/tari-project/tari/issues/4586)) ([183fa6e](https://github.com/tari-project/tari/commit/183fa6e22eabb43037605c03236cdc81ce0a7dae))
* cleanup logs ([#4590](https://github.com/tari-project/tari/issues/4590)) ([66c8032](https://github.com/tari-project/tari/commit/66c80327db77a26f8370bc7bd972b8d5abcaf619))
* **comms:** only reap when number of connections exceeds threshold ([#4607](https://github.com/tari-project/tari/issues/4607)) ([415f339](https://github.com/tari-project/tari/commit/415f33989ad55a55a04ca4afc3f4c115a9e930c1))
* **console_wallet:** use cli.non_interactive instead of propmt to show seed words ([#4612](https://github.com/tari-project/tari/issues/4612)) ([8ad67ab](https://github.com/tari-project/tari/commit/8ad67ab5e8626157e475b2d57d4c68ad43df5108))
* **dht:** updates to message padding ([#4594](https://github.com/tari-project/tari/issues/4594)) ([cf4f9bf](https://github.com/tari-project/tari/commit/cf4f9bf1b555755d8be6fd7a3bd401f6bc154fdd))
* ffi wallet file for unknown type name ([#4589](https://github.com/tari-project/tari/issues/4589)) ([5cbf9aa](https://github.com/tari-project/tari/commit/5cbf9aa95a9b03e9e9a95c9b823dd12e43aa30f1))
* **outbound:** reduce messaging protocol error to debug ([#4578](https://github.com/tari-project/tari/issues/4578)) ([99cef05](https://github.com/tari-project/tari/commit/99cef051a341e506420c2a70517122ff68c60dba))
* reduces RPC error log to debug when domain-level RPC service returns an error (fixes [#4579](https://github.com/tari-project/tari/issues/4579)) ([#4611](https://github.com/tari-project/tari/issues/4611)) ([86c030d](https://github.com/tari-project/tari/commit/86c030d7b3adbdf8b65394f6d3dc4ace61ba8c35))
* remove unused dependencies ([#4624](https://github.com/tari-project/tari/issues/4624)) ([058f492](https://github.com/tari-project/tari/commit/058f492e7f61fec68583c3b0d08ffd4de470f27a))
* remove window resize ([#4593](https://github.com/tari-project/tari/issues/4593)) ([896eff9](https://github.com/tari-project/tari/commit/896eff9b8df5b865fa511e3964231c983547e3a0))
* stop race condition in output encumbrance  ([#4613](https://github.com/tari-project/tari/issues/4613)) ([31e130a](https://github.com/tari-project/tari/commit/31e130a821cdba0daaa75da051c8c19237efbff0))
* update cargo versions ([#4622](https://github.com/tari-project/tari/issues/4622)) ([07c1a29](https://github.com/tari-project/tari/commit/07c1a2949e07918a56fd00ba77698037e4212009))
* use dht inbound error for decryption (Fixes [#4596](https://github.com/tari-project/tari/issues/4596))  ([#4601](https://github.com/tari-project/tari/issues/4601)) ([d9ef267](https://github.com/tari-project/tari/commit/d9ef2670df1a2e7c68e3751e0583f77eaf8bdf7c))
* **wallet:** detect base node change during long-running protocols ([#4610](https://github.com/tari-project/tari/issues/4610)) ([2a2a8b6](https://github.com/tari-project/tari/commit/2a2a8b68ee2ff8bf2b4335288fd5fbff0d11ea92))
* **wallet:** use RPC pool connections for non-recovery utxo scanning ([#4598](https://github.com/tari-project/tari/issues/4598)) ([7c9e22c](https://github.com/tari-project/tari/commit/7c9e22cb32ea9d8253dc11b45759a488c7ba1659))

## [0.38.0](https://github.com/tari-project/tari/compare/v0.37.0...v0.38.0) (2022-08-31)


### ⚠ BREAKING CHANGES

* replace AES-GCM with XChaCha20-Poly1305 (#4550)

### Features

* **build:** multiple targeted build types with options for docker builds ([#4540](https://github.com/tari-project/tari/issues/4540)) ([7e7d053](https://github.com/tari-project/tari/commit/7e7d05351e157b8ca6d4d5b5e1e258a6281d6375))
* **comms/rpc:** restrict rpc session per peer [#4497](https://github.com/tari-project/tari/issues/4497) ([#4549](https://github.com/tari-project/tari/issues/4549)) ([080bccf](https://github.com/tari-project/tari/commit/080bccf1a037f5574962704947d29d8f1218d42a))
* **console-wallet:** detect local base node and prompt ([#4557](https://github.com/tari-project/tari/issues/4557)) ([887df88](https://github.com/tari-project/tari/commit/887df88d57fb4566b8383a3e33ad5caee4df762c))
* remove spawn blocking calls from wallet db (contacts service) ([#4575](https://github.com/tari-project/tari/issues/4575)) ([7464581](https://github.com/tari-project/tari/commit/74645813ab836b19d9d722aaa189a2d190eb5c6e))
* remove spawn blocking calls from wallet db (key manager service) ([#4564](https://github.com/tari-project/tari/issues/4564)) ([a5d5133](https://github.com/tari-project/tari/commit/a5d5133943bb11e8509a51aeb7f3d40b67bc065b))
* update tor seed nodes for esmeralda network ([#4572](https://github.com/tari-project/tari/issues/4572)) ([c4cfc12](https://github.com/tari-project/tari/commit/c4cfc128f786be3806f51d699d89465756f97e7b))
* upgrade to tokio 1.20.1 ([#4566](https://github.com/tari-project/tari/issues/4566)) ([777936a](https://github.com/tari-project/tari/commit/777936a0c2783635f77549d3f23520912b87b7bf))


### Bug Fixes

* **cucumber:** handles listHeaders response correctly ([#4551](https://github.com/tari-project/tari/issues/4551)) ([3958dde](https://github.com/tari-project/tari/commit/3958dde8114e4301c33a90073c1a2e3c973e0e5d))
* deserializer for SafePassword ([#4565](https://github.com/tari-project/tari/issues/4565)) ([ee89960](https://github.com/tari-project/tari/commit/ee899606e0b9c9877c89fa35add3dc2fe54be30f))
* ignored consensus tests (see issue [#4559](https://github.com/tari-project/tari/issues/4559)) ([#4571](https://github.com/tari-project/tari/issues/4571)) ([397fe67](https://github.com/tari-project/tari/commit/397fe673b3b47d57422db71523d8012381980e6c))
* potential problem with not updating the OMS database ([#4563](https://github.com/tari-project/tari/issues/4563)) ([c867279](https://github.com/tari-project/tari/commit/c86727969ef3fffc124ab706d44c8845addbf415))
* remove assets and tokens tabs from tari console wallet (see issue [#4543](https://github.com/tari-project/tari/issues/4543)) ([#4556](https://github.com/tari-project/tari/issues/4556)) ([11af787](https://github.com/tari-project/tari/commit/11af7875acfca85d82394d82852729952d638d98))
* removed `seed_words` and `delete_seed_words` commands ([#4567](https://github.com/tari-project/tari/issues/4567)) ([0b2a155](https://github.com/tari-project/tari/commit/0b2a15585e88240c027175a24dd9757cca4218ac))
* replace AES-GCM with XChaCha20-Poly1305 ([#4550](https://github.com/tari-project/tari/issues/4550)) ([85acc2f](https://github.com/tari-project/tari/commit/85acc2f1a06afa4e7b184e4577c2b081691783da))
* resolve tests in output_manager_service_tests.rs (see issue [#4561](https://github.com/tari-project/tari/issues/4561)) ([#4577](https://github.com/tari-project/tari/issues/4577)) ([c69245b](https://github.com/tari-project/tari/commit/c69245bbf5e9f212c07bc1736cedd9351f4d6eef))
* update rest of the crates to tokio 1.20 ([#4576](https://github.com/tari-project/tari/issues/4576)) ([ad24bf7](https://github.com/tari-project/tari/commit/ad24bf71714ffc091c9fce7c1fc224235e3666a9))

## [0.37.0](https://github.com/tari-project/tari/compare/v0.36.0...v0.37.0) (2022-08-25)


### ⚠ BREAKING CHANGES

* reset gen block for new faucets (#4534)
* **core:** replace block and transaction hashes with FixedHash type (#4533)
* change how sha3 difficulty is calculated (#4528)
* header consensus (#4527)
* add domain consensus hashing to all previous uses of default consensus hashing (#4522)

### Features

* add domain consensus hashing to all previous uses of default consensus hashing ([#4522](https://github.com/tari-project/tari/issues/4522)) ([1885509](https://github.com/tari-project/tari/commit/1885509846280d78004ac93fc9dfd0cd5b7aa957))
* change how sha3 difficulty is calculated ([#4528](https://github.com/tari-project/tari/issues/4528)) ([1843998](https://github.com/tari-project/tari/commit/1843998370a515ff93bb570a6a89745ff584b654))
* **console-wallet:** adds basic grpc authentication ([#4532](https://github.com/tari-project/tari/issues/4532)) ([2615c1b](https://github.com/tari-project/tari/commit/2615c1baa58f897f048d6a6f22149726983e22fd))
* make stealth addresses the default for one sided in ffi [#4423](https://github.com/tari-project/tari/issues/4423) ([#4517](https://github.com/tari-project/tari/issues/4517)) ([e89ffac](https://github.com/tari-project/tari/commit/e89ffaca695bf79ceacab2313a89a9dc817f4134))
* merge grpc list headers commands ([#4515](https://github.com/tari-project/tari/issues/4515)) ([18a88d7](https://github.com/tari-project/tari/commit/18a88d72e1f57cf0c4c876085fe6e026aae2e1fd))
* show the banned reason if a peer was banned in the contacts ([#4525](https://github.com/tari-project/tari/issues/4525)) ([f970f81](https://github.com/tari-project/tari/commit/f970f81484d0103c0c294b82a8bb6c6fe8e98df9))


### Bug Fixes

* **base-node:** fix messy output in base node console ([#4509](https://github.com/tari-project/tari/issues/4509)) ([c2dfa23](https://github.com/tari-project/tari/commit/c2dfa23be082ae47b73310f6fb87d2a641f6fc04))
* **build:** remove tari_validator_node from binary builds ([#4518](https://github.com/tari-project/tari/issues/4518)) ([6df9cc8](https://github.com/tari-project/tari/commit/6df9cc8d7939b55951d57234a8016afcbb588592))
* **build:** switch linux-arm64 builds to cross-rs ([#4524](https://github.com/tari-project/tari/issues/4524)) ([69e8d0b](https://github.com/tari-project/tari/commit/69e8d0bb0ddeb9db3e3cb47d9a76dab2b0ff89cb))
* **comms/dht:** fixes invalid peer ban on invalid encrypted msg signature ([#4519](https://github.com/tari-project/tari/issues/4519)) ([7a2c95e](https://github.com/tari-project/tari/commit/7a2c95e9897f57abfbe5410c9e62982d52bff291))
* **comms:** ignore dial cancel event when inbound connection exists ([#4521](https://github.com/tari-project/tari/issues/4521)) ([a7040c5](https://github.com/tari-project/tari/commit/a7040c58c7fc7e507f074c02c1a601fce944469c))
* **core:** fix block consensus encoding and add tests ([#4537](https://github.com/tari-project/tari/issues/4537)) ([0a9d5ef](https://github.com/tari-project/tari/commit/0a9d5ef27b8287a5a2772c8f13344f1a9f9edfa4))
* **core:** replace block and transaction hashes with FixedHash type ([#4533](https://github.com/tari-project/tari/issues/4533)) ([501f550](https://github.com/tari-project/tari/commit/501f550e8ff07d20b4544f9af233d33ba7fb2fc8))
* **cucumber:** update get_online_status function signature in cucumber ([#4536](https://github.com/tari-project/tari/issues/4536)) ([a57eb12](https://github.com/tari-project/tari/commit/a57eb1238a6ef9a483592c7f65a646cb7c217ba9))
* grpc inconsistent serialization of keys (see issue [#4224](https://github.com/tari-project/tari/issues/4224)) ([#4491](https://github.com/tari-project/tari/issues/4491)) ([bdb262c](https://github.com/tari-project/tari/commit/bdb262cc08dc66b4a1297b4cc8dfdecbfd6afe8d))
* header consensus ([#4527](https://github.com/tari-project/tari/issues/4527)) ([3f5fcf2](https://github.com/tari-project/tari/commit/3f5fcf285a0f2dd426de02b19b36978165f3c218))
* re-add user agents to base node and console wallet ([#4520](https://github.com/tari-project/tari/issues/4520)) ([3f60c44](https://github.com/tari-project/tari/commit/3f60c4417e8a3bbd8b63a260a834364e0c41fde1))


* reset gen block for new faucets ([#4534](https://github.com/tari-project/tari/issues/4534)) ([4fe5742](https://github.com/tari-project/tari/commit/4fe5742207e305275fe06b841c102e3ecd67760e))

## [0.36.0](https://github.com/tari-project/tari/compare/v0.35.0...v0.36.0) (2022-08-19)


### ⚠ BREAKING CHANGES

* add hashing API use to base layer (see issue #4394) (#4447)
* change monero consensus encoding an update for hardfork v15 (#4492)
* **core/covenants:** update covenants to support OutputType enum (#4472)
* **core:** restrict output types to only those permitted by consensus (#4467)
* **tariscript:** use varints in tari script (de)serialization (#4460)
* apply hashing api to the mmr (#4445)
* burned commitment mmr calculation and cucumber prune mode (#4453)

### Features

* add hashing API use to base layer (see issue [#4394](https://github.com/tari-project/tari/issues/4394)) ([#4447](https://github.com/tari-project/tari/issues/4447)) ([f9af875](https://github.com/tari-project/tari/commit/f9af875f292b4104c6a9114fce70e06e09012fc5))
* apply hashing api to the mmr ([#4445](https://github.com/tari-project/tari/issues/4445)) ([d6bab2f](https://github.com/tari-project/tari/commit/d6bab2fb276125d9fcc1276f3525ac62a2ccb378))
* **core:** restrict output types to only those permitted by consensus ([#4467](https://github.com/tari-project/tari/issues/4467)) ([a481a06](https://github.com/tari-project/tari/commit/a481a06f9521dcab1703ea061dab703e5d33cdc0))
* move dan layer to new repo ([#4448](https://github.com/tari-project/tari/issues/4448)) ([52bc2be](https://github.com/tari-project/tari/commit/52bc2becec6738d6cfbb9349c42a2dbd46eb6398))
* remove more dan layer code ([#4490](https://github.com/tari-project/tari/issues/4490)) ([073de55](https://github.com/tari-project/tari/commit/073de55c085907bca807381b9b01473afdc656ef))
* remove total_txs and rename total_weight in mempool ([#4474](https://github.com/tari-project/tari/issues/4474)) ([02ed4d4](https://github.com/tari-project/tari/commit/02ed4d447761ed97d60037d0b586714efec0857d))
* **tariscript:** use varints in tari script (de)serialization ([#4460](https://github.com/tari-project/tari/issues/4460)) ([a0403e5](https://github.com/tari-project/tari/commit/a0403e52cf4bff0dca6fe760e03e865f9e4926fa))
* **wallet:** adds --stealth-one-sided flag to make-it-rain ([#4508](https://github.com/tari-project/tari/issues/4508)) ([30dd70e](https://github.com/tari-project/tari/commit/30dd70e0f32a5ed9b28ed67183177b7815d0c2b7))


### Bug Fixes

* **base_node_config:** check_interval is 0 made base node is panicked ([#4495](https://github.com/tari-project/tari/issues/4495)) ([ba4fbf7](https://github.com/tari-project/tari/commit/ba4fbf742d635d51109595516be1011c6ce3ca87)), closes [#4399](https://github.com/tari-project/tari/issues/4399)
* burned commitment mmr calculation and cucumber prune mode ([#4453](https://github.com/tari-project/tari/issues/4453)) ([0c062f3](https://github.com/tari-project/tari/commit/0c062f3f424494c14689c334c77241b716dd04aa))
* change monero consensus encoding an update for hardfork v15 ([#4492](https://github.com/tari-project/tari/issues/4492)) ([2a3af27](https://github.com/tari-project/tari/commit/2a3af27b4fed419a038bac69f5967317d84acc33))
* **ci:** binary builds - remove tari_collectibles and lib deps for linux  ([#4454](https://github.com/tari-project/tari/issues/4454)) ([1f9968e](https://github.com/tari-project/tari/commit/1f9968eb33e18a4d1a54d0ebb1387b72396a2265))
* **core/covenants:** update covenants to support OutputType enum ([#4472](https://github.com/tari-project/tari/issues/4472)) ([e21dfdb](https://github.com/tari-project/tari/commit/e21dfdbdf4e7c29731b2b3d7625c4a879f8a543c))
* fix transaction output hashing ([#4483](https://github.com/tari-project/tari/issues/4483)) ([46d65fc](https://github.com/tari-project/tari/commit/46d65fcff4e5fa00b6eaf0328f77cf5f4646d35c))
* remove old folders from ci ([#4455](https://github.com/tari-project/tari/issues/4455)) ([2c76031](https://github.com/tari-project/tari/commit/2c76031dbee8cdb82772a3516cd5e07a22dd023a))
* remove use of hardcoded value (see issue [#4451](https://github.com/tari-project/tari/issues/4451)) ([#4485](https://github.com/tari-project/tari/issues/4485)) ([37d38d6](https://github.com/tari-project/tari/commit/37d38d6fa409701b01c11dfe8a7009e86bb474ea)), closes [/github.com/tari-project/tari/blob/development/comms/dht/src/network_discovery/on_connect.rs#L94](https://github.com/tari-project//github.com/tari-project/tari/blob/development/comms/dht/src/network_discovery/on_connect.rs/issues/L94)
* wallet always scan interactive payments (see [#4452](https://github.com/tari-project/tari/issues/4452)) ([#4464](https://github.com/tari-project/tari/issues/4464)) ([0c595dd](https://github.com/tari-project/tari/commit/0c595ddd1f118f642299e97052310ce09d490b13))
* wrong ban reason ([#4461](https://github.com/tari-project/tari/issues/4461)) ([4788789](https://github.com/tari-project/tari/commit/4788789a9d0b1ebc39756eabb737429b1411b9a0))

## [0.35.0](https://github.com/tari-project/tari/compare/v0.32.12...v0.35.0) (2022-08-11)


### ⚠ BREAKING CHANGES

* **comms:** use domain hasher for noise DH key derivation (#4432)
* **core:** consensus hashing without extraneous length prefixes for each write (#4420)
* new esmeralda network (#4391)
* fix kernel mutability (#4377)
* **dht:** add message padding for message decryption, to reduce message length leaks (fixes #4140) (#4362)
* improve wallet key derivation by use of proper domain separation (see issue  #4170) (#4316)
* add burned outputs (#4364)
* **base_layer:** new output field for minimum value range proof (#4319)

### Features

* accept 'esme' as network name on cli ([#4401](https://github.com/tari-project/tari/issues/4401)) ([966aa0b](https://github.com/tari-project/tari/commit/966aa0b7ac5ca77247ae50f9c78beba2ea3a6d87))
* add burned outputs ([#4364](https://github.com/tari-project/tari/issues/4364)) ([60f3877](https://github.com/tari-project/tari/commit/60f3877f224d2311cd9e31770f8dbbed536ce742))
* add hashing api to wallet secret keys ([#4424](https://github.com/tari-project/tari/issues/4424)) ([d944574](https://github.com/tari-project/tari/commit/d944574905c3bb63cbcad0dbfa5222e8efe77717))
* add quarantine and backup keys ([#4289](https://github.com/tari-project/tari/issues/4289)) ([ed9f8cb](https://github.com/tari-project/tari/commit/ed9f8cbfd85aad4ca63b0f574c4854c02fee1840))
* add sending to stealth address (command, grpc, gui) ([#4307](https://github.com/tari-project/tari/issues/4307)) ([a897278](https://github.com/tari-project/tari/commit/a897278be21d54b0a529faad38502ed52e428a6d))
* add tari_crypto hashing api support ([#4328](https://github.com/tari-project/tari/issues/4328)) ([dba167b](https://github.com/tari-project/tari/commit/dba167beab6e92071d51a2415b865417b39a3d5a))
* add tari_scanner ([#4280](https://github.com/tari-project/tari/issues/4280)) ([bd672eb](https://github.com/tari-project/tari/commit/bd672eb01b7f2fbc842809f7fcda8323a50bc996))
* **base_layer/core:** add domain hashing wrapper for consensus encoding ([#4381](https://github.com/tari-project/tari/issues/4381)) ([ad11ec5](https://github.com/tari-project/tari/commit/ad11ec50db19bdf3f92c998ad2c806623ba1714c))
* **base_layer:** checkpoint quorum validation ([#4303](https://github.com/tari-project/tari/issues/4303)) ([e1704f4](https://github.com/tari-project/tari/commit/e1704f46a3276dd0bfbc0182352939ca4a3e8828))
* **base_layer:** checkpoint signature validation ([#4297](https://github.com/tari-project/tari/issues/4297)) ([850e78f](https://github.com/tari-project/tari/commit/850e78f4c2589650c19009d89fda2ce75cafc08d))
* **base_layer:** new output field for minimum value range proof ([#4319](https://github.com/tari-project/tari/issues/4319)) ([5cff7a9](https://github.com/tari-project/tari/commit/5cff7a99dc80b2cd6f0cdaff3d580388b9416fa1))
* **base_layer:** remove the initial_reward field for contracts ([#4313](https://github.com/tari-project/tari/issues/4313)) ([a7daf3a](https://github.com/tari-project/tari/commit/a7daf3a9a3902d0e5a9624045254adca247261a2))
* **base-node:** adds `add-peer` command ([#4430](https://github.com/tari-project/tari/issues/4430)) ([b2563a2](https://github.com/tari-project/tari/commit/b2563a27bc491cdf4a08e5fcd63c4a0d9cef1174))
* build arm64 binaries from json matrix ([#4342](https://github.com/tari-project/tari/issues/4342)) ([53397e0](https://github.com/tari-project/tari/commit/53397e07d679a9afbd21ffb97d6309025294b891))
* bump tari_crypto version -> v0.15.4 ([#4382](https://github.com/tari-project/tari/issues/4382)) ([5dd7811](https://github.com/tari-project/tari/commit/5dd781190e1eef272de1423bb53076407d173ad9))
* bump toolchain for GHA from nightly-2021-11-20 to nightly-2022-05-01 ([#4308](https://github.com/tari-project/tari/issues/4308)) ([dbdadcf](https://github.com/tari-project/tari/commit/dbdadcf2e1030464ed098ef9b9d004614164c5cc))
* bump toolchain for GHA from nightly-2021-11-20 to nightly-2022-05-01 for develop ([#4329](https://github.com/tari-project/tari/issues/4329)) ([9797c19](https://github.com/tari-project/tari/commit/9797c1902b83122617dd3dde859d5c63dc71b170))
* **comms:** auto detects configured tor control port auth ([#4428](https://github.com/tari-project/tari/issues/4428)) ([98a7b0c](https://github.com/tari-project/tari/commit/98a7b0c623a71f858e4670e80db609e66c74b96c))
* **dan/engine:** add more engine primitives and add template context ([#4388](https://github.com/tari-project/tari/issues/4388)) ([a481f89](https://github.com/tari-project/tari/commit/a481f896bc6ee6e4114c163b5b15d9bb617c9792))
* **dan/engine:** adds single state storage interface ([#4368](https://github.com/tari-project/tari/issues/4368)) ([954efea](https://github.com/tari-project/tari/commit/954efea1e14f52183020d9467d0917f4997e12c4))
* **dan/wasm:** implement basic wasm module engine calls ([#4350](https://github.com/tari-project/tari/issues/4350)) ([ad89150](https://github.com/tari-project/tari/commit/ad891509d56dbb359713217ab5d02c85fb9d976d))
* **dan:** add WASM template invocation from user instruction ([#4331](https://github.com/tari-project/tari/issues/4331)) ([d265c6f](https://github.com/tari-project/tari/commit/d265c6f61c4f68098129b72f5907108e527868a3))
* **dan:** basic template macro ([#4358](https://github.com/tari-project/tari/issues/4358)) ([594ca0e](https://github.com/tari-project/tari/commit/594ca0e8f0df133b54647ac4f9b3a0ea774ffa2b))
* **dan:** invocation of functions in templates ([#4343](https://github.com/tari-project/tari/issues/4343)) ([3d92eb0](https://github.com/tari-project/tari/commit/3d92eb0901391e3b73e4008a930c37c27bedb913))
* **dan:** template macro handles component state ([#4380](https://github.com/tari-project/tari/issues/4380)) ([696d909](https://github.com/tari-project/tari/commit/696d9098235d1e8df6e7e2f374718001d6dc80c9))
* fix kernel mutability ([#4377](https://github.com/tari-project/tari/issues/4377)) ([d25d726](https://github.com/tari-project/tari/commit/d25d726ed7e04a066135b80b1de9c019d928a75c))
* **mempool:** remove transaction for locally mined blocks that fail validation ([#4306](https://github.com/tari-project/tari/issues/4306)) ([15f41b3](https://github.com/tari-project/tari/commit/15f41b328eadaf2d68ac6f6bab0033905c5372ae))
* multi-threaded vanity id generator ([#4345](https://github.com/tari-project/tari/issues/4345)) ([32569da](https://github.com/tari-project/tari/commit/32569da37eb6bbb10c53633deb7045fbf334eacc))
* new esmeralda network ([#4391](https://github.com/tari-project/tari/issues/4391)) ([622763a](https://github.com/tari-project/tari/commit/622763a5df31f41aab6a213a788a91d860ea58ba))
* proposal acceptance signatures are submitted and validated ([#4288](https://github.com/tari-project/tari/issues/4288)) ([2bf7efe](https://github.com/tari-project/tari/commit/2bf7efe2cbf004f12325a5ce6d11408a317fa275))
* read tor cookies from a file ([#4317](https://github.com/tari-project/tari/issues/4317)) ([c75d224](https://github.com/tari-project/tari/commit/c75d2242ab5de5301c4340a97f96648a056cf208))
* remove hash_digest type ([#4376](https://github.com/tari-project/tari/issues/4376)) ([7b2750a](https://github.com/tari-project/tari/commit/7b2750abe46237594a57865e7f403b74526d6cf3))
* remove hashing domain and update key manager ([#4367](https://github.com/tari-project/tari/issues/4367)) ([e805f1f](https://github.com/tari-project/tari/commit/e805f1f0ba0121747da2e00843979881d750f731))
* remove recovery byte ([#4301](https://github.com/tari-project/tari/issues/4301)) ([a2778f0](https://github.com/tari-project/tari/commit/a2778f0a162e77bca31431561b11ea0b85036fac))
* show tari script properly in tari_explorer ([#4321](https://github.com/tari-project/tari/issues/4321)) ([4a1b50e](https://github.com/tari-project/tari/commit/4a1b50e4cd48b770d3b8dc8c3925ac8df012d69c))
* support for stealth addresses in one-sided transactions ([#4310](https://github.com/tari-project/tari/issues/4310)) ([c73de62](https://github.com/tari-project/tari/commit/c73de62fae2436278f8c0541286c188b5338d28e))
* tari launchpad downstream merge ([#4322](https://github.com/tari-project/tari/issues/4322)) ([222052f](https://github.com/tari-project/tari/commit/222052f71a56b8b68176a6afd41d2c19353351bc))
* **vn:** recognize abandoned state ([#4272](https://github.com/tari-project/tari/issues/4272)) ([e42085a](https://github.com/tari-project/tari/commit/e42085a5f8b14135fdae87953bea848668be0f6b))


### Bug Fixes

* add divide by zero check ([#4287](https://github.com/tari-project/tari/issues/4287)) ([75a8f59](https://github.com/tari-project/tari/commit/75a8f59528adb8c623a2ad8b83cdd0233d14d5be))
* add hashing api on comms repo (see issue [#4393](https://github.com/tari-project/tari/issues/4393)) ([#4429](https://github.com/tari-project/tari/issues/4429)) ([9f32c31](https://github.com/tari-project/tari/commit/9f32c3149b9364e7688fddfb1c35d986289a66ac))
* add more recent zero point for wallet birthday (see issue [#4176](https://github.com/tari-project/tari/issues/4176)) ([#4275](https://github.com/tari-project/tari/issues/4275)) ([815c478](https://github.com/tari-project/tari/commit/815c478985e34384f97a998658fce1d0d462758c))
* addmissing assets for contribution guide ([#4434](https://github.com/tari-project/tari/issues/4434)) ([4c68408](https://github.com/tari-project/tari/commit/4c684087deee524d0f7f376b4e363f91c3569d37))
* address points in issue [#4138](https://github.com/tari-project/tari/issues/4138) and companions ([#4336](https://github.com/tari-project/tari/issues/4336)) ([2ca0672](https://github.com/tari-project/tari/commit/2ca06724f0ab7c63eb0b6caab563372f353f4348)), closes [#4333](https://github.com/tari-project/tari/issues/4333) [#4170](https://github.com/tari-project/tari/issues/4170)
* apply network config overrides from cli or else file ([#4407](https://github.com/tari-project/tari/issues/4407)) ([222ef15](https://github.com/tari-project/tari/commit/222ef15665cf9417dc16c2abd88523f8e97f65e9))
* better coinbase handling (see issue [#4353](https://github.com/tari-project/tari/issues/4353)) ([#4386](https://github.com/tari-project/tari/issues/4386)) ([5581044](https://github.com/tari-project/tari/commit/558104441c02c13de481c743c1e7e19ebaff3620))
* burned output check ([#4374](https://github.com/tari-project/tari/issues/4374)) ([3b30fdb](https://github.com/tari-project/tari/commit/3b30fdb99af14a43eb0e9762861f5fabc2481cca))
* cap unlimited rpc connection ([#4442](https://github.com/tari-project/tari/issues/4442)) ([4f1a4fe](https://github.com/tari-project/tari/commit/4f1a4feb3e3125ae1b2ff1682fb9fa4218f6e4e2))
* clippy ([#4437](https://github.com/tari-project/tari/issues/4437)) ([7078784](https://github.com/tari-project/tari/commit/70787843bebf6b4569c6746c764028f71aeac433))
* **clippy:** allow unused_mut for not(feature = "libtor") ([#4425](https://github.com/tari-project/tari/issues/4425)) ([36ed59a](https://github.com/tari-project/tari/commit/36ed59a1bdfc94dcde3829e289d7ac512b28447e))
* **comms/tor:** re-establish tor control port connection for any failure ([#4446](https://github.com/tari-project/tari/issues/4446)) ([6d9ca81](https://github.com/tari-project/tari/commit/6d9ca815b0284da132eeff4f6d8f2acaf375a6b7))
* **comms:** use domain hasher for noise DH key derivation ([#4432](https://github.com/tari-project/tari/issues/4432)) ([c93182c](https://github.com/tari-project/tari/commit/c93182c8fe7db8f557a80edbc83a59e7d42e4e9f))
* consolidate sql migrations (see issue [#4356](https://github.com/tari-project/tari/issues/4356)) ([#4415](https://github.com/tari-project/tari/issues/4415)) ([91cd76f](https://github.com/tari-project/tari/commit/91cd76f468c902cf9c6de8954f821618e2d86d20))
* **core:** consensus hashing without extraneous length prefixes for each write ([#4420](https://github.com/tari-project/tari/issues/4420)) ([16ddc4e](https://github.com/tari-project/tari/commit/16ddc4e1bfff98fc76bbdccc4d869d734c080186))
* **core:** edge case fix for chunked iterator ([#4315](https://github.com/tari-project/tari/issues/4315)) ([8854ca1](https://github.com/tari-project/tari/commit/8854ca1bbde16cf0e50f56054eef717f8c02f10e))
* **core:** use domain-separated kdf for encrypted value ([#4421](https://github.com/tari-project/tari/issues/4421)) ([c5a0aef](https://github.com/tari-project/tari/commit/c5a0aef0639a5fa06a1aded0493200cb67a2a83d))
* default to esme ([#4398](https://github.com/tari-project/tari/issues/4398)) ([8d9a448](https://github.com/tari-project/tari/commit/8d9a4482bccdcf3668ba9575e725de40f974feec))
* **dht:** add message padding for message decryption, to reduce message length leaks (fixes [#4140](https://github.com/tari-project/tari/issues/4140)) ([#4362](https://github.com/tari-project/tari/issues/4362)) ([b56c63a](https://github.com/tari-project/tari/commit/b56c63a01085d373a60db3b22b52821417c97c75))
* fix flaky port number assignments in cucumber  ([#4305](https://github.com/tari-project/tari/issues/4305)) ([e8d4a00](https://github.com/tari-project/tari/commit/e8d4a00d7a52de42847cc6406322f7ff14519d80))
* fix new block handling of non-tip blocks ([#4431](https://github.com/tari-project/tari/issues/4431)) ([ee757df](https://github.com/tari-project/tari/commit/ee757df369c4ee56f1ed242020f790b3869ff955))
* fix OSX GHA build fix by bumping OSX release ([#4300](https://github.com/tari-project/tari/issues/4300)) ([fe5954d](https://github.com/tari-project/tari/commit/fe5954d43fb3b7626b06f4b9e66c1933270bb2a4))
* force peer identity signature ([#4387](https://github.com/tari-project/tari/issues/4387)) ([c901dbc](https://github.com/tari-project/tari/commit/c901dbca626f163acf715107d512f5aed796a558))
* implement hashing api for dan layer (see issue [#4392](https://github.com/tari-project/tari/issues/4392)) ([#4427](https://github.com/tari-project/tari/issues/4427)) ([f7c5e77](https://github.com/tari-project/tari/commit/f7c5e771dec4fe1c5c816a0d4c71272541d2e7c3))
* improve wallet key derivation by use of proper domain separation (see issue  [#4170](https://github.com/tari-project/tari/issues/4170)) ([#4316](https://github.com/tari-project/tari/issues/4316)) ([7a25028](https://github.com/tari-project/tari/commit/7a2502885eaf6d15fb4ad9f6566d2ddaadbbe1c0))
* **key_manager:** remove trailing '.' from hashing domains, fix WASM tests ([#4378](https://github.com/tari-project/tari/issues/4378)) ([214a986](https://github.com/tari-project/tari/commit/214a986fce22a69c4bac4eae7e689e653a63987c))
* low entropy mac passphrase in cipher seed (see issue [#4182](https://github.com/tari-project/tari/issues/4182))  ([#4296](https://github.com/tari-project/tari/issues/4296)) ([1c5ec0d](https://github.com/tari-project/tari/commit/1c5ec0d9dc6d9f9f1f256332be5b9e9b0b022315))
* possible overflow in difficulty calculation (fixes [#3923](https://github.com/tari-project/tari/issues/3923)) companion ([#4097](https://github.com/tari-project/tari/issues/4097)) ([ddb8453](https://github.com/tari-project/tari/commit/ddb8453b85cca4b6e5ba615a1afb49630f7da5c0))
* prevent code injection ([#4327](https://github.com/tari-project/tari/issues/4327)) ([5391938](https://github.com/tari-project/tari/commit/5391938c41e5d39cfb57993961a98882887e62bd))
* recover all known scripts ([#4397](https://github.com/tari-project/tari/issues/4397)) ([7502fd6](https://github.com/tari-project/tari/commit/7502fd6538eb96bf566527c90d7bec8a158dee1f))
* remove tari_common dep from keymanager ([#4335](https://github.com/tari-project/tari/issues/4335)) ([5e3797f](https://github.com/tari-project/tari/commit/5e3797f310562369601846f04d347003badf4e1d))
* remove winapi compile warning ([#4440](https://github.com/tari-project/tari/issues/4440)) ([7611468](https://github.com/tari-project/tari/commit/761146850ba723dd55f566a614d054eda309453f))
* solve breaking changes introduced by new tari-crypto tag ([#4347](https://github.com/tari-project/tari/issues/4347)) ([3c74064](https://github.com/tari-project/tari/commit/3c74064397ee0821c98c8a93bf6ef343e152be7a))
* transaction validation excess signature check ([#4314](https://github.com/tari-project/tari/issues/4314)) ([f6342a5](https://github.com/tari-project/tari/commit/f6342a5279b707e3860c2d5674de7523ffe38f68))
* use HashError for value encryption parts ([#4302](https://github.com/tari-project/tari/issues/4302)) ([a0da287](https://github.com/tari-project/tari/commit/a0da287b0d3197ab30aefd1d256af8e070d37002))
* use SafePassword struct instead of String for passwords ([#4320](https://github.com/tari-project/tari/issues/4320)) ([a059b99](https://github.com/tari-project/tari/commit/a059b9988ed5fd9228c2110978c9af0f405c19c5))
* **validator-node:** only submit checkpoint if the leader ([#4294](https://github.com/tari-project/tari/issues/4294)) ([fd55107](https://github.com/tari-project/tari/commit/fd55107568fb829d478a66b46d366051a44fb7e6))
* wallet database encryption does not bind to field keys [#4137](https://github.com/tari-project/tari/issues/4137) ([#4340](https://github.com/tari-project/tari/issues/4340)) ([32184b5](https://github.com/tari-project/tari/commit/32184b515bfe428d7da1dbe14c79e8691ea815ae))
* wallet seed_words command is broken (see issue [#4363](https://github.com/tari-project/tari/issues/4363)) ([#4370](https://github.com/tari-project/tari/issues/4370)) ([1cabd70](https://github.com/tari-project/tari/commit/1cabd70f2a945fb15466cb1d2a2ed183fb021b1f))
* **wallet:** implement `check_for_updates` in wallet grpc ([#4359](https://github.com/tari-project/tari/issues/4359)) ([6eae661](https://github.com/tari-project/tari/commit/6eae6615e12287b60f9695fba7773ae76a1fc5e6))
* **wallet:** update seed words for output manager tests ([#4379](https://github.com/tari-project/tari/issues/4379)) ([bfcb95c](https://github.com/tari-project/tari/commit/bfcb95c177a7cc61f122eddf803b637dde19163f))

## [0.34.0](https://github.com/tari-project/tari/compare/v0.32.10...v0.34.0) (2022-07-08)


### ⚠ BREAKING CHANGES

* **core:** include issuer public key in contract id hash (#4239)
* **dan_layer:** generate and add checkpoint signatures (#4261)
* add checkpoint_number to checkpoint with basic base layer validations (#4258)

### Features

* add checkpoint_number to checkpoint with basic base layer validations ([#4258](https://github.com/tari-project/tari/issues/4258)) ([7b76141](https://github.com/tari-project/tari/commit/7b761410cd1dde2c47fd209d4b5e2a77f51aed96))
* add encryption service ([#4225](https://github.com/tari-project/tari/issues/4225)) ([6ce6b89](https://github.com/tari-project/tari/commit/6ce6b893df46d69a4177ef0130f841994e492a09))
* add range proof batch verification to validators ([#4260](https://github.com/tari-project/tari/issues/4260)) ([02d3121](https://github.com/tari-project/tari/commit/02d31212731d4a0643dac1f26afe241b4f5b9204))
* add tari engine for flow and wasm functions ([#4237](https://github.com/tari-project/tari/issues/4237)) ([a997934](https://github.com/tari-project/tari/commit/a99793424815e5b43eb67f7422cb42459636d7af))
* **base_layer:** basic checkpoint validation ([#4293](https://github.com/tari-project/tari/issues/4293)) ([045997a](https://github.com/tari-project/tari/commit/045997a0a141c4391efc98aeabfbe6d6e550367f))
* **comms:** add or_optional trait extension for RpcStatus ([#4246](https://github.com/tari-project/tari/issues/4246)) ([11fddf6](https://github.com/tari-project/tari/commit/11fddf6199af670fb4ccb34a99b89c49a42b336e))
* contract acceptance signatures are submitted and validated ([#4269](https://github.com/tari-project/tari/issues/4269)) ([414be33](https://github.com/tari-project/tari/commit/414be33351781c07358d3850e4e67b750c1fcb8a))
* **core:** validates non-contract utxos have no sidechain features ([#4259](https://github.com/tari-project/tari/issues/4259)) ([a8ba89f](https://github.com/tari-project/tari/commit/a8ba89fe2195232e7e860342617ddf5f6c6244c2))
* **dan_layer/core:** track checkpoint number for each checkpoint submitted ([#4268](https://github.com/tari-project/tari/issues/4268)) ([16e07a0](https://github.com/tari-project/tari/commit/16e07a0b4ab9079f84645d8796a4fc6bb27f0303))
* **dan_layer:** generate and add checkpoint signatures ([#4261](https://github.com/tari-project/tari/issues/4261)) ([0f581ca](https://github.com/tari-project/tari/commit/0f581cafe8bd4f922462757504c772c82d0697c7))
* **wallet:** uses tip height to calc abs acceptance period ([#4271](https://github.com/tari-project/tari/issues/4271)) ([480d55d](https://github.com/tari-project/tari/commit/480d55dade62339dafc457c98681efcb66304beb))


### Bug Fixes

* add saturating sub to prevent potential underflow ([#4286](https://github.com/tari-project/tari/issues/4286)) ([56d184a](https://github.com/tari-project/tari/commit/56d184a7c3c405028e38ef4640804ff3bcb37b1a))
* **base-node:** minor fixups for hex/type parsing and long running commands ([#4281](https://github.com/tari-project/tari/issues/4281)) ([f910cce](https://github.com/tari-project/tari/commit/f910cce13aa6ba3af021253bd922baddd43e885f))
* **core:** include issuer public key in contract id hash ([#4239](https://github.com/tari-project/tari/issues/4239)) ([ef62c00](https://github.com/tari-project/tari/commit/ef62c00b10cdf6dafe9e2b24acecfd2006c48125))
* **dan_layer/core:** include state root in checkpoint signature ([#4285](https://github.com/tari-project/tari/issues/4285)) ([bcaabf0](https://github.com/tari-project/tari/commit/bcaabf04f5cef05d7707293236fb29b1020fa3de))
* **vn:** scan and save contracts without autoaccept ([#4265](https://github.com/tari-project/tari/issues/4265)) ([a137f53](https://github.com/tari-project/tari/commit/a137f53f35db70031155f9c79a04fd11d8e1996f))
* **wallet:** handle not found rpc error in utxo scanning ([#4249](https://github.com/tari-project/tari/issues/4249)) ([bcd14c7](https://github.com/tari-project/tari/commit/bcd14c7dcbfc9c2bd63ec896c80d45785cf04714))

## [0.33.0](https://github.com/tari-project/tari/compare/v0.32.7...v0.33.0) (2022-06-30)


### ⚠ BREAKING CHANGES

* **core:** add contract index to blockchain database (#4184)
* **core:** replace OutputFlags with OutputType (#4174)
* **core:** add side-chain features and constitution to UTXOs (#4134)
* **comms:** commit to public key and nonce in identity sig (#3928)
* **dht:** fixes MAC related key vuln for propagated cleartext msgs (#3907)
* **core:** define OutputFlags for side-chain contracts (#4088)

### Features

* add an encrypted value to the TransactionOutput ([#4148](https://github.com/tari-project/tari/issues/4148)) ([01b600a](https://github.com/tari-project/tari/commit/01b600ae3756b02ad99ffad8c4d16e09e31ffa77))
* add encrypted_value to the UnblindedOutput ([#4142](https://github.com/tari-project/tari/issues/4142)) ([f79d383](https://github.com/tari-project/tari/commit/f79d383533c2e9c4db95d4a13973992c9a8739ef))
* add FeePerGramStats to ffi library ([#4114](https://github.com/tari-project/tari/issues/4114)) ([234d32f](https://github.com/tari-project/tari/commit/234d32f446d5f75c2af78b8e30bc818a628b1dfb))
* add sender to instructions ([#4234](https://github.com/tari-project/tari/issues/4234)) ([6c116ac](https://github.com/tari-project/tari/commit/6c116acae93eff0869cc82fa18b9342624da6914))
* add validator node checkpointing ([#4217](https://github.com/tari-project/tari/issues/4217)) ([8b0add0](https://github.com/tari-project/tari/commit/8b0add0b53011de30253337a6830f3b9c66251b8))
* **base_layer:** basic contract constitution validation ([#4232](https://github.com/tari-project/tari/issues/4232)) ([c2efd5e](https://github.com/tari-project/tari/commit/c2efd5e161176d7c66a6669fef2625bf77d2eb82))
* **base_layer:** basic validations for proposals, proposal acceptances and amendments ([#4238](https://github.com/tari-project/tari/issues/4238)) ([64f8972](https://github.com/tari-project/tari/commit/64f89724896c6ddd7b21efc8c8ff605cbc373f70))
* **base_layer:** validate acceptance window expiration on dan layer ([#4251](https://github.com/tari-project/tari/issues/4251)) ([25e316b](https://github.com/tari-project/tari/commit/25e316b68d270abf917cad660d031a9feb168ae4))
* **base_layer:** validate duplicated acceptances ([#4233](https://github.com/tari-project/tari/issues/4233)) ([3d8a3b2](https://github.com/tari-project/tari/commit/3d8a3b2c09b375b7af59d52f1462a93801beff07))
* **base_layer:** validate that contract definitions are not duplicated ([#4230](https://github.com/tari-project/tari/issues/4230)) ([0a2812c](https://github.com/tari-project/tari/commit/0a2812c165be76fd177f0563c802c3afb43d0215))
* **base_layer:** validation of committee membership in contract acceptances ([#4221](https://github.com/tari-project/tari/issues/4221)) ([641844a](https://github.com/tari-project/tari/commit/641844a749e043ad708debeaebc25b8c4c8adaa6))
* **base-node:** improve contract utxo scanning ([#4208](https://github.com/tari-project/tari/issues/4208)) ([0fcde31](https://github.com/tari-project/tari/commit/0fcde31bdf81e27b92bf3d44dc563c4cf23fd38f))
* change tari explorer block view ([#4226](https://github.com/tari-project/tari/issues/4226)) ([652cba3](https://github.com/tari-project/tari/commit/652cba36a584f208b1782c95057d3839a6317d04))
* **console-wallet:** add contract-definition init command ([#4164](https://github.com/tari-project/tari/issues/4164)) ([8685e2f](https://github.com/tari-project/tari/commit/8685e2fe3b174a00047d049acca998df3c85975c))
* **console-wallet:** generate issuer key for contract init-definition ([#4202](https://github.com/tari-project/tari/issues/4202)) ([7317d6b](https://github.com/tari-project/tari/commit/7317d6ba858dd0b54fb0a39cf5c0c1999042cb7b))
* constitution publishing ([#4150](https://github.com/tari-project/tari/issues/4150)) ([ba83b8f](https://github.com/tari-project/tari/commit/ba83b8f0aaa833dafe2e89c82ab802e35eb190a2))
* contract acceptance publication ([#4151](https://github.com/tari-project/tari/issues/4151)) ([d3d3e91](https://github.com/tari-project/tari/commit/d3d3e91c80b0bc2a6adeb796c2500aa88f1f49cb))
* contract auto acceptance ([#4177](https://github.com/tari-project/tari/issues/4177)) ([87f9969](https://github.com/tari-project/tari/commit/87f996923f138f953198a2f16c11a180cca5134d))
* **core:** add contract acceptance utxo features ([#4145](https://github.com/tari-project/tari/issues/4145)) ([2636cb5](https://github.com/tari-project/tari/commit/2636cb56ddf1b67ed7bf4c4aea8c05f9369b11d0))
* **core:** add contract index to blockchain database ([#4184](https://github.com/tari-project/tari/issues/4184)) ([b7e97f4](https://github.com/tari-project/tari/commit/b7e97f45d3b3b7407058d6bb8da89f6f14f98984))
* **core:** add side-chain features and constitution to UTXOs ([#4134](https://github.com/tari-project/tari/issues/4134)) ([ada3143](https://github.com/tari-project/tari/commit/ada31432ea2e0ac1591153580b0e2b86475b30e7))
* **core:** adds constitution UTXO features ([#4121](https://github.com/tari-project/tari/issues/4121)) ([da5696a](https://github.com/tari-project/tari/commit/da5696a69a7568e744681d5139dbc4fe81031644))
* **core:** define OutputFlags for side-chain contracts ([#4088](https://github.com/tari-project/tari/issues/4088)) ([50993a3](https://github.com/tari-project/tari/commit/50993a3dc0aaf8506ef21a90c45a2a56d801716a))
* **core:** impl consensus encoding for bool ([#4120](https://github.com/tari-project/tari/issues/4120)) ([682aa5d](https://github.com/tari-project/tari/commit/682aa5d0ec108074ffed68aead83a757ee5c9490))
* **core:** new output features for changes in contracts ([#4169](https://github.com/tari-project/tari/issues/4169)) ([41570f6](https://github.com/tari-project/tari/commit/41570f6f159776aaf99a504715ee4af31919f1b7))
* **miner:** friendlier miner output ([#4219](https://github.com/tari-project/tari/issues/4219)) ([4245838](https://github.com/tari-project/tari/commit/42458381105df4ca2b54b3e6510423dc775bde9e))
* publication of contract update proposal acceptances ([#4199](https://github.com/tari-project/tari/issues/4199)) ([e3b2b9b](https://github.com/tari-project/tari/commit/e3b2b9b5bbbc8bced1228832202f4932012f6a6e))
* scan base node for constitutions ([#4144](https://github.com/tari-project/tari/issues/4144)) ([310a2d2](https://github.com/tari-project/tari/commit/310a2d20267f0c0226a76c9ba0b56864569621cb))
* swap dalek bulletproofs for bulletproofs-plus ([#4213](https://github.com/tari-project/tari/issues/4213)) ([46f9bb8](https://github.com/tari-project/tari/commit/46f9bb8359295a2c0432c304ec20c2a4498fa31d))
* use tari_crypto's updated "extended pedersen commitment factory" ([#4206](https://github.com/tari-project/tari/issues/4206)) ([50ce20a](https://github.com/tari-project/tari/commit/50ce20a3b13647a841e4cbfac44837a78a623dcd))
* **validator_node:** add global db ([#4210](https://github.com/tari-project/tari/issues/4210)) ([3965267](https://github.com/tari-project/tari/commit/3965267c53b60e26d8f8effc852107fec4ab3111))
* **validator-node:** add logging ([#4189](https://github.com/tari-project/tari/issues/4189)) ([2ed859f](https://github.com/tari-project/tari/commit/2ed859f22e0436a4e27d6508560c9122746c0e85))
* **validator-node:** allow network to be configured via cli ([#4190](https://github.com/tari-project/tari/issues/4190)) ([6a4c1a4](https://github.com/tari-project/tari/commit/6a4c1a4a3b3014f988d8a1cb31e926bc4d743a68))
* **vn:** record contract states ([#4241](https://github.com/tari-project/tari/issues/4241)) ([92ae4ab](https://github.com/tari-project/tari/commit/92ae4abf2d59e675f2f6c48df053e3273076fbd8))
* wallet selects previous checkpoint for spending ([#4236](https://github.com/tari-project/tari/issues/4236)) ([90a5ec3](https://github.com/tari-project/tari/commit/90a5ec32bd4f746b29f06d70bc9737a9cacf4538))
* **wallet_ffi:** new ffi method to create covenant ([#4115](https://github.com/tari-project/tari/issues/4115)) ([dd65b4b](https://github.com/tari-project/tari/commit/dd65b4bd8b168b9423cd953f5e089b5723dbb747))
* **wallet_ffi:** new ffi method to create output features ([#4109](https://github.com/tari-project/tari/issues/4109)) ([f8fa3ec](https://github.com/tari-project/tari/commit/f8fa3ecb5700e80adf63cc3e61f0b8367217f1bc))
* **wallet:** add help for wallet cli commands ([#4162](https://github.com/tari-project/tari/issues/4162)) ([859b7d3](https://github.com/tari-project/tari/commit/859b7d3022dab60732f5e638b52f8c1237a2a8f4))
* **wallet:** adds contract_id to outputs db ([#4222](https://github.com/tari-project/tari/issues/4222)) ([6f331f8](https://github.com/tari-project/tari/commit/6f331f877b0c41336f73c42440facb32953fa59b))
* **wallet:** new cli commands to initialise proposals and amendments ([#4205](https://github.com/tari-project/tari/issues/4205)) ([40cbd50](https://github.com/tari-project/tari/commit/40cbd50e319e77b037931b8cc33f6b87cf174488))
* **wallet:** new command to publish a contract definition transaction ([#4133](https://github.com/tari-project/tari/issues/4133)) ([b4991a4](https://github.com/tari-project/tari/commit/b4991a471cb3a6db2a54b623c0afc09f71ae3dc4))
* **wallet:** new command to publish a contract update proposal ([#4188](https://github.com/tari-project/tari/issues/4188)) ([0e3bee0](https://github.com/tari-project/tari/commit/0e3bee06a08760b3fb61c2896a52b53a86d7e4a9))
* **wallet:** publish contract amendment ([#4200](https://github.com/tari-project/tari/issues/4200)) ([edcce4a](https://github.com/tari-project/tari/commit/edcce4a816102929284285d0f8cdb04fe7006c76))


### Bug Fixes

* add prettierignore for partials ([#4229](https://github.com/tari-project/tari/issues/4229)) ([923cf07](https://github.com/tari-project/tari/commit/923cf0765581c9e0c471cfff00886015a2e827bb))
* **ci:** sort .license.ignore locally before diff ([#4106](https://github.com/tari-project/tari/issues/4106)) ([8594754](https://github.com/tari-project/tari/commit/859475438219b6ace16e6b2437522788d0c7d737))
* **comms:** commit to public key and nonce in identity sig ([#3928](https://github.com/tari-project/tari/issues/3928)) ([5ac6133](https://github.com/tari-project/tari/commit/5ac6133a8ab0707dfd97cf1647d709256bb9c05b))
* **contract-index:** adds support for ContractAmendment to contract index ([#4214](https://github.com/tari-project/tari/issues/4214)) ([a41d0c9](https://github.com/tari-project/tari/commit/a41d0c92cffa734406dad50820ef1367f24ae133))
* **core:** cleanup duplicate maturity check ([#4181](https://github.com/tari-project/tari/issues/4181)) ([5e55bf2](https://github.com/tari-project/tari/commit/5e55bf22110ac40ffc0dea88d88ba836982591eb))
* **core:** don't allow coinbase transactions in mempool ([#4103](https://github.com/tari-project/tari/issues/4103)) ([46450d5](https://github.com/tari-project/tari/commit/46450d5a475fa8b57107f6806962a4c9a1338ac5))
* **dht:** fixes MAC related key vuln for propagated cleartext msgs ([#3907](https://github.com/tari-project/tari/issues/3907)) ([1e96d45](https://github.com/tari-project/tari/commit/1e96d45535f4af967a761fd71521eb68bbb1b371))
* hash in cucumber ([#4124](https://github.com/tari-project/tari/issues/4124)) ([5d7d55d](https://github.com/tari-project/tari/commit/5d7d55d97f1251619911e4555a925cc03b50c7ed))
* **hotstuff:** fix bug where decide state was listening for wrong message ([#4160](https://github.com/tari-project/tari/issues/4160)) ([fe7b304](https://github.com/tari-project/tari/commit/fe7b304e936dc567ca106c86dfeb7ed403807b04))
* **integration_test:** fix wallet-cli integration tests ([#4132](https://github.com/tari-project/tari/issues/4132)) ([4464064](https://github.com/tari-project/tari/commit/446406491698e97983143036c2ea9dd0ac10b365))
* move peer dbs into sub folders ([#4147](https://github.com/tari-project/tari/issues/4147)) ([2b1a69a](https://github.com/tari-project/tari/commit/2b1a69a9219f29472d6fa26b1b2350be7880b11a))
* **test:** integration test for validator node is broken ([#4192](https://github.com/tari-project/tari/issues/4192)) ([16d6ba5](https://github.com/tari-project/tari/commit/16d6ba5403e4a0e62e676e56c8ab755a69e6e1f0))
* **test:** unifying dan layer integration tests ([#4175](https://github.com/tari-project/tari/issues/4175)) ([f3495ee](https://github.com/tari-project/tari/commit/f3495ee71fbb83edef9b295b42a34b6dfae87acf))
* **validator-node:** return error if contract_id empty for publish_contract_acceptance grpc ([#4191](https://github.com/tari-project/tari/issues/4191)) ([8874114](https://github.com/tari-project/tari/commit/8874114bb25232e62e539e600fe082443a476fec))
* **validator:** set tor_identity base path ([#4187](https://github.com/tari-project/tari/issues/4187)) ([e324b80](https://github.com/tari-project/tari/commit/e324b803f748e862796210226ca31906613bde28))
* **vn scanning:** only scan since last scan and restart accepted contracts ([#4252](https://github.com/tari-project/tari/issues/4252)) ([43b4a53](https://github.com/tari-project/tari/commit/43b4a534609059e4a717ec7d1c69650b7fe2a5d3))
* **wallet:** select only basic utxos when building a transaction ([#4178](https://github.com/tari-project/tari/issues/4178)) ([42269ae](https://github.com/tari-project/tari/commit/42269ae48e9a8eb1ebc479a22813bf2f8cf0c22b))
* **wallet:** use correct type for contract_id in the contract constitution file format ([#4179](https://github.com/tari-project/tari/issues/4179)) ([669a1bd](https://github.com/tari-project/tari/commit/669a1bd45fd68615da037886379e96b89b9f4f76))


* **core:** replace OutputFlags with OutputType ([#4174](https://github.com/tari-project/tari/issues/4174)) ([d779f43](https://github.com/tari-project/tari/commit/d779f4311a0415b3ecd98e806bfbf27fc2486412))

## [0.34.0](https://github.com/tari-project/tari/compare/v0.33.0...v0.34.0) (2022-07-08)


### ⚠ BREAKING CHANGES

* **core:** include issuer public key in contract id hash (#4239)
* **dan_layer:** generate and add checkpoint signatures (#4261)
* add checkpoint_number to checkpoint with basic base layer validations (#4258)

### Features

* add checkpoint_number to checkpoint with basic base layer validations ([#4258](https://github.com/tari-project/tari/issues/4258)) ([7b76141](https://github.com/tari-project/tari/commit/7b761410cd1dde2c47fd209d4b5e2a77f51aed96))
* add encryption service ([#4225](https://github.com/tari-project/tari/issues/4225)) ([6ce6b89](https://github.com/tari-project/tari/commit/6ce6b893df46d69a4177ef0130f841994e492a09))
* add range proof batch verification to validators ([#4260](https://github.com/tari-project/tari/issues/4260)) ([02d3121](https://github.com/tari-project/tari/commit/02d31212731d4a0643dac1f26afe241b4f5b9204))
* add tari engine for flow and wasm functions ([#4237](https://github.com/tari-project/tari/issues/4237)) ([a997934](https://github.com/tari-project/tari/commit/a99793424815e5b43eb67f7422cb42459636d7af))
* **base_layer:** basic checkpoint validation ([#4293](https://github.com/tari-project/tari/issues/4293)) ([045997a](https://github.com/tari-project/tari/commit/045997a0a141c4391efc98aeabfbe6d6e550367f))
* **comms:** add or_optional trait extension for RpcStatus ([#4246](https://github.com/tari-project/tari/issues/4246)) ([11fddf6](https://github.com/tari-project/tari/commit/11fddf6199af670fb4ccb34a99b89c49a42b336e))
* contract acceptance signatures are submitted and validated ([#4269](https://github.com/tari-project/tari/issues/4269)) ([414be33](https://github.com/tari-project/tari/commit/414be33351781c07358d3850e4e67b750c1fcb8a))
* **core:** validates non-contract utxos have no sidechain features ([#4259](https://github.com/tari-project/tari/issues/4259)) ([a8ba89f](https://github.com/tari-project/tari/commit/a8ba89fe2195232e7e860342617ddf5f6c6244c2))
* **dan_layer/core:** track checkpoint number for each checkpoint submitted ([#4268](https://github.com/tari-project/tari/issues/4268)) ([16e07a0](https://github.com/tari-project/tari/commit/16e07a0b4ab9079f84645d8796a4fc6bb27f0303))
* **dan_layer:** generate and add checkpoint signatures ([#4261](https://github.com/tari-project/tari/issues/4261)) ([0f581ca](https://github.com/tari-project/tari/commit/0f581cafe8bd4f922462757504c772c82d0697c7))
* **wallet:** uses tip height to calc abs acceptance period ([#4271](https://github.com/tari-project/tari/issues/4271)) ([480d55d](https://github.com/tari-project/tari/commit/480d55dade62339dafc457c98681efcb66304beb))


### Bug Fixes

* add saturating sub to prevent potential underflow ([#4286](https://github.com/tari-project/tari/issues/4286)) ([56d184a](https://github.com/tari-project/tari/commit/56d184a7c3c405028e38ef4640804ff3bcb37b1a))
* **base-node:** minor fixups for hex/type parsing and long running commands ([#4281](https://github.com/tari-project/tari/issues/4281)) ([f910cce](https://github.com/tari-project/tari/commit/f910cce13aa6ba3af021253bd922baddd43e885f))
* **core:** include issuer public key in contract id hash ([#4239](https://github.com/tari-project/tari/issues/4239)) ([ef62c00](https://github.com/tari-project/tari/commit/ef62c00b10cdf6dafe9e2b24acecfd2006c48125))
* **dan_layer/core:** include state root in checkpoint signature ([#4285](https://github.com/tari-project/tari/issues/4285)) ([bcaabf0](https://github.com/tari-project/tari/commit/bcaabf04f5cef05d7707293236fb29b1020fa3de))
* **vn:** scan and save contracts without autoaccept ([#4265](https://github.com/tari-project/tari/issues/4265)) ([a137f53](https://github.com/tari-project/tari/commit/a137f53f35db70031155f9c79a04fd11d8e1996f))
* **wallet:** handle not found rpc error in utxo scanning ([#4249](https://github.com/tari-project/tari/issues/4249)) ([bcd14c7](https://github.com/tari-project/tari/commit/bcd14c7dcbfc9c2bd63ec896c80d45785cf04714))

## [0.33.0](https://github.com/tari-project/tari/compare/v0.32.5...v0.33.0) (2022-06-30)


### ⚠ BREAKING CHANGES

* **core:** add contract index to blockchain database (#4184)
* **core:** replace OutputFlags with OutputType (#4174)
* **core:** add side-chain features and constitution to UTXOs (#4134)
* **comms:** commit to public key and nonce in identity sig (#3928)
* **dht:** fixes MAC related key vuln for propagated cleartext msgs (#3907)
* **core:** define OutputFlags for side-chain contracts (#4088)

### Features

* add an encrypted value to the TransactionOutput ([#4148](https://github.com/tari-project/tari/issues/4148)) ([01b600a](https://github.com/tari-project/tari/commit/01b600ae3756b02ad99ffad8c4d16e09e31ffa77))
* add encrypted_value to the UnblindedOutput ([#4142](https://github.com/tari-project/tari/issues/4142)) ([f79d383](https://github.com/tari-project/tari/commit/f79d383533c2e9c4db95d4a13973992c9a8739ef))
* add FeePerGramStats to ffi library ([#4114](https://github.com/tari-project/tari/issues/4114)) ([234d32f](https://github.com/tari-project/tari/commit/234d32f446d5f75c2af78b8e30bc818a628b1dfb))
* add sender to instructions ([#4234](https://github.com/tari-project/tari/issues/4234)) ([6c116ac](https://github.com/tari-project/tari/commit/6c116acae93eff0869cc82fa18b9342624da6914))
* add validator node checkpointing ([#4217](https://github.com/tari-project/tari/issues/4217)) ([8b0add0](https://github.com/tari-project/tari/commit/8b0add0b53011de30253337a6830f3b9c66251b8))
* **base_layer:** basic contract constitution validation ([#4232](https://github.com/tari-project/tari/issues/4232)) ([c2efd5e](https://github.com/tari-project/tari/commit/c2efd5e161176d7c66a6669fef2625bf77d2eb82))
* **base_layer:** basic validations for proposals, proposal acceptances and amendments ([#4238](https://github.com/tari-project/tari/issues/4238)) ([64f8972](https://github.com/tari-project/tari/commit/64f89724896c6ddd7b21efc8c8ff605cbc373f70))
* **base_layer:** validate acceptance window expiration on dan layer ([#4251](https://github.com/tari-project/tari/issues/4251)) ([25e316b](https://github.com/tari-project/tari/commit/25e316b68d270abf917cad660d031a9feb168ae4))
* **base_layer:** validate duplicated acceptances ([#4233](https://github.com/tari-project/tari/issues/4233)) ([3d8a3b2](https://github.com/tari-project/tari/commit/3d8a3b2c09b375b7af59d52f1462a93801beff07))
* **base_layer:** validate that contract definitions are not duplicated ([#4230](https://github.com/tari-project/tari/issues/4230)) ([0a2812c](https://github.com/tari-project/tari/commit/0a2812c165be76fd177f0563c802c3afb43d0215))
* **base_layer:** validation of committee membership in contract acceptances ([#4221](https://github.com/tari-project/tari/issues/4221)) ([641844a](https://github.com/tari-project/tari/commit/641844a749e043ad708debeaebc25b8c4c8adaa6))
* **base-node:** improve contract utxo scanning ([#4208](https://github.com/tari-project/tari/issues/4208)) ([0fcde31](https://github.com/tari-project/tari/commit/0fcde31bdf81e27b92bf3d44dc563c4cf23fd38f))
* change tari explorer block view ([#4226](https://github.com/tari-project/tari/issues/4226)) ([652cba3](https://github.com/tari-project/tari/commit/652cba36a584f208b1782c95057d3839a6317d04))
* **ci:** build both x86/arm64 docker images from GHA  ([#4204](https://github.com/tari-project/tari/issues/4204)) ([28a8f8b](https://github.com/tari-project/tari/commit/28a8f8b541f96d2bee4bd7f46cc1625dfeb0d323))
* **console-wallet:** add contract-definition init command ([#4164](https://github.com/tari-project/tari/issues/4164)) ([8685e2f](https://github.com/tari-project/tari/commit/8685e2fe3b174a00047d049acca998df3c85975c))
* **console-wallet:** generate issuer key for contract init-definition ([#4202](https://github.com/tari-project/tari/issues/4202)) ([7317d6b](https://github.com/tari-project/tari/commit/7317d6ba858dd0b54fb0a39cf5c0c1999042cb7b))
* constitution publishing ([#4150](https://github.com/tari-project/tari/issues/4150)) ([ba83b8f](https://github.com/tari-project/tari/commit/ba83b8f0aaa833dafe2e89c82ab802e35eb190a2))
* contract acceptance publication ([#4151](https://github.com/tari-project/tari/issues/4151)) ([d3d3e91](https://github.com/tari-project/tari/commit/d3d3e91c80b0bc2a6adeb796c2500aa88f1f49cb))
* contract auto acceptance ([#4177](https://github.com/tari-project/tari/issues/4177)) ([87f9969](https://github.com/tari-project/tari/commit/87f996923f138f953198a2f16c11a180cca5134d))
* **core:** add contract acceptance utxo features ([#4145](https://github.com/tari-project/tari/issues/4145)) ([2636cb5](https://github.com/tari-project/tari/commit/2636cb56ddf1b67ed7bf4c4aea8c05f9369b11d0))
* **core:** add contract index to blockchain database ([#4184](https://github.com/tari-project/tari/issues/4184)) ([b7e97f4](https://github.com/tari-project/tari/commit/b7e97f45d3b3b7407058d6bb8da89f6f14f98984))
* **core:** add side-chain features and constitution to UTXOs ([#4134](https://github.com/tari-project/tari/issues/4134)) ([ada3143](https://github.com/tari-project/tari/commit/ada31432ea2e0ac1591153580b0e2b86475b30e7))
* **core:** adds constitution UTXO features ([#4121](https://github.com/tari-project/tari/issues/4121)) ([da5696a](https://github.com/tari-project/tari/commit/da5696a69a7568e744681d5139dbc4fe81031644))
* **core:** define OutputFlags for side-chain contracts ([#4088](https://github.com/tari-project/tari/issues/4088)) ([50993a3](https://github.com/tari-project/tari/commit/50993a3dc0aaf8506ef21a90c45a2a56d801716a))
* **core:** impl consensus encoding for bool ([#4120](https://github.com/tari-project/tari/issues/4120)) ([682aa5d](https://github.com/tari-project/tari/commit/682aa5d0ec108074ffed68aead83a757ee5c9490))
* **core:** new output features for changes in contracts ([#4169](https://github.com/tari-project/tari/issues/4169)) ([41570f6](https://github.com/tari-project/tari/commit/41570f6f159776aaf99a504715ee4af31919f1b7))
* **miner:** friendlier miner output ([#4219](https://github.com/tari-project/tari/issues/4219)) ([4245838](https://github.com/tari-project/tari/commit/42458381105df4ca2b54b3e6510423dc775bde9e))
* publication of contract update proposal acceptances ([#4199](https://github.com/tari-project/tari/issues/4199)) ([e3b2b9b](https://github.com/tari-project/tari/commit/e3b2b9b5bbbc8bced1228832202f4932012f6a6e))
* scan base node for constitutions ([#4144](https://github.com/tari-project/tari/issues/4144)) ([310a2d2](https://github.com/tari-project/tari/commit/310a2d20267f0c0226a76c9ba0b56864569621cb))
* swap dalek bulletproofs for bulletproofs-plus ([#4213](https://github.com/tari-project/tari/issues/4213)) ([46f9bb8](https://github.com/tari-project/tari/commit/46f9bb8359295a2c0432c304ec20c2a4498fa31d))
* use tari_crypto's updated "extended pedersen commitment factory" ([#4206](https://github.com/tari-project/tari/issues/4206)) ([50ce20a](https://github.com/tari-project/tari/commit/50ce20a3b13647a841e4cbfac44837a78a623dcd))
* **validator_node:** add global db ([#4210](https://github.com/tari-project/tari/issues/4210)) ([3965267](https://github.com/tari-project/tari/commit/3965267c53b60e26d8f8effc852107fec4ab3111))
* **validator-node:** add logging ([#4189](https://github.com/tari-project/tari/issues/4189)) ([2ed859f](https://github.com/tari-project/tari/commit/2ed859f22e0436a4e27d6508560c9122746c0e85))
* **validator-node:** allow network to be configured via cli ([#4190](https://github.com/tari-project/tari/issues/4190)) ([6a4c1a4](https://github.com/tari-project/tari/commit/6a4c1a4a3b3014f988d8a1cb31e926bc4d743a68))
* **vn:** record contract states ([#4241](https://github.com/tari-project/tari/issues/4241)) ([92ae4ab](https://github.com/tari-project/tari/commit/92ae4abf2d59e675f2f6c48df053e3273076fbd8))
* wallet selects previous checkpoint for spending ([#4236](https://github.com/tari-project/tari/issues/4236)) ([90a5ec3](https://github.com/tari-project/tari/commit/90a5ec32bd4f746b29f06d70bc9737a9cacf4538))
* **wallet_ffi:** new ffi method to create covenant ([#4115](https://github.com/tari-project/tari/issues/4115)) ([dd65b4b](https://github.com/tari-project/tari/commit/dd65b4bd8b168b9423cd953f5e089b5723dbb747))
* **wallet_ffi:** new ffi method to create output features ([#4109](https://github.com/tari-project/tari/issues/4109)) ([f8fa3ec](https://github.com/tari-project/tari/commit/f8fa3ecb5700e80adf63cc3e61f0b8367217f1bc))
* **wallet:** add help for wallet cli commands ([#4162](https://github.com/tari-project/tari/issues/4162)) ([859b7d3](https://github.com/tari-project/tari/commit/859b7d3022dab60732f5e638b52f8c1237a2a8f4))
* **wallet:** adds contract_id to outputs db ([#4222](https://github.com/tari-project/tari/issues/4222)) ([6f331f8](https://github.com/tari-project/tari/commit/6f331f877b0c41336f73c42440facb32953fa59b))
* **wallet:** allow UTXO selection by specific outputs and by token ([#4227](https://github.com/tari-project/tari/issues/4227)) ([f2a7e18](https://github.com/tari-project/tari/commit/f2a7e1846341a69ddea6eb3541467e82e1bf2e47))
* **wallet:** new cli commands to initialise proposals and amendments ([#4205](https://github.com/tari-project/tari/issues/4205)) ([40cbd50](https://github.com/tari-project/tari/commit/40cbd50e319e77b037931b8cc33f6b87cf174488))
* **wallet:** new command to publish a contract definition transaction ([#4133](https://github.com/tari-project/tari/issues/4133)) ([b4991a4](https://github.com/tari-project/tari/commit/b4991a471cb3a6db2a54b623c0afc09f71ae3dc4))
* **wallet:** new command to publish a contract update proposal ([#4188](https://github.com/tari-project/tari/issues/4188)) ([0e3bee0](https://github.com/tari-project/tari/commit/0e3bee06a08760b3fb61c2896a52b53a86d7e4a9))
* **wallet:** publish contract amendment ([#4200](https://github.com/tari-project/tari/issues/4200)) ([edcce4a](https://github.com/tari-project/tari/commit/edcce4a816102929284285d0f8cdb04fe7006c76))


### Bug Fixes

* add prettierignore for partials ([#4229](https://github.com/tari-project/tari/issues/4229)) ([923cf07](https://github.com/tari-project/tari/commit/923cf0765581c9e0c471cfff00886015a2e827bb))
* **ci:** sort .license.ignore locally before diff ([#4106](https://github.com/tari-project/tari/issues/4106)) ([8594754](https://github.com/tari-project/tari/commit/859475438219b6ace16e6b2437522788d0c7d737))
* **comms:** commit to public key and nonce in identity sig ([#3928](https://github.com/tari-project/tari/issues/3928)) ([5ac6133](https://github.com/tari-project/tari/commit/5ac6133a8ab0707dfd97cf1647d709256bb9c05b))
* **contract-index:** adds support for ContractAmendment to contract index ([#4214](https://github.com/tari-project/tari/issues/4214)) ([a41d0c9](https://github.com/tari-project/tari/commit/a41d0c92cffa734406dad50820ef1367f24ae133))
* **core:** cleanup duplicate maturity check ([#4181](https://github.com/tari-project/tari/issues/4181)) ([5e55bf2](https://github.com/tari-project/tari/commit/5e55bf22110ac40ffc0dea88d88ba836982591eb))
* **core:** don't allow coinbase transactions in mempool ([#4103](https://github.com/tari-project/tari/issues/4103)) ([46450d5](https://github.com/tari-project/tari/commit/46450d5a475fa8b57107f6806962a4c9a1338ac5))
* **dht:** fixes MAC related key vuln for propagated cleartext msgs ([#3907](https://github.com/tari-project/tari/issues/3907)) ([1e96d45](https://github.com/tari-project/tari/commit/1e96d45535f4af967a761fd71521eb68bbb1b371))
* hash in cucumber ([#4124](https://github.com/tari-project/tari/issues/4124)) ([5d7d55d](https://github.com/tari-project/tari/commit/5d7d55d97f1251619911e4555a925cc03b50c7ed))
* **hotstuff:** fix bug where decide state was listening for wrong message ([#4160](https://github.com/tari-project/tari/issues/4160)) ([fe7b304](https://github.com/tari-project/tari/commit/fe7b304e936dc567ca106c86dfeb7ed403807b04))
* **integration_test:** fix wallet-cli integration tests ([#4132](https://github.com/tari-project/tari/issues/4132)) ([4464064](https://github.com/tari-project/tari/commit/446406491698e97983143036c2ea9dd0ac10b365))
* move peer dbs into sub folders ([#4147](https://github.com/tari-project/tari/issues/4147)) ([2b1a69a](https://github.com/tari-project/tari/commit/2b1a69a9219f29472d6fa26b1b2350be7880b11a))
* **test:** integration test for validator node is broken ([#4192](https://github.com/tari-project/tari/issues/4192)) ([16d6ba5](https://github.com/tari-project/tari/commit/16d6ba5403e4a0e62e676e56c8ab755a69e6e1f0))
* **test:** unifying dan layer integration tests ([#4175](https://github.com/tari-project/tari/issues/4175)) ([f3495ee](https://github.com/tari-project/tari/commit/f3495ee71fbb83edef9b295b42a34b6dfae87acf))
* **validator-node:** return error if contract_id empty for publish_contract_acceptance grpc ([#4191](https://github.com/tari-project/tari/issues/4191)) ([8874114](https://github.com/tari-project/tari/commit/8874114bb25232e62e539e600fe082443a476fec))
* **validator:** set tor_identity base path ([#4187](https://github.com/tari-project/tari/issues/4187)) ([e324b80](https://github.com/tari-project/tari/commit/e324b803f748e862796210226ca31906613bde28))
* **vn scanning:** only scan since last scan and restart accepted contracts ([#4252](https://github.com/tari-project/tari/issues/4252)) ([43b4a53](https://github.com/tari-project/tari/commit/43b4a534609059e4a717ec7d1c69650b7fe2a5d3))
* **wallet:** select only basic utxos when building a transaction ([#4178](https://github.com/tari-project/tari/issues/4178)) ([42269ae](https://github.com/tari-project/tari/commit/42269ae48e9a8eb1ebc479a22813bf2f8cf0c22b))
* **wallet:** use correct type for contract_id in the contract constitution file format ([#4179](https://github.com/tari-project/tari/issues/4179)) ([669a1bd](https://github.com/tari-project/tari/commit/669a1bd45fd68615da037886379e96b89b9f4f76))


* **core:** replace OutputFlags with OutputType ([#4174](https://github.com/tari-project/tari/issues/4174)) ([d779f43](https://github.com/tari-project/tari/commit/d779f4311a0415b3ecd98e806bfbf27fc2486412))

### [0.32.12](https://github.com/tari-project/tari/compare/v0.32.11...v0.32.12) (2022-07-11)


### Bug Fixes

* cbindgen fix ([#4298](https://github.com/tari-project/tari/issues/4298)) ([2744d46](https://github.com/tari-project/tari/commit/2744d4601f6e3db461515d894314d25364faa59b))

### [0.32.11](https://github.com/tari-project/tari/compare/v0.32.10...v0.32.11) (2022-07-11)


### Bug Fixes

* fixed bug in wallet_coin_join ([#4290](https://github.com/tari-project/tari/issues/4290)) ([2f14c3c](https://github.com/tari-project/tari/commit/2f14c3c1e867eff785b5417a72bacedf17df5022))

### [0.32.10](https://github.com/tari-project/tari/compare/v0.32.9...v0.32.10) (2022-07-07)


### Features

* add mined_timestamp to wallet.db ([#4267](https://github.com/tari-project/tari/issues/4267)) ([c6c9832](https://github.com/tari-project/tari/commit/c6c9832f7ea72b648f4faeebf246677094033a19))
* **wallet_ffi:** added mined_timestamp to TariUtxo ([#4284](https://github.com/tari-project/tari/issues/4284)) ([6e1b3da](https://github.com/tari-project/tari/commit/6e1b3da20e1b0e54cf64ea9ee7cb8f930065f7c3))


### Bug Fixes

* improve GHA docker image builds ([#4257](https://github.com/tari-project/tari/issues/4257)) ([2c01421](https://github.com/tari-project/tari/commit/2c0142121feed0d45ca57a5e19a2fed2aada62bc))
* removed code duplication in TariUtxo conversion ([#4283](https://github.com/tari-project/tari/issues/4283)) ([455d161](https://github.com/tari-project/tari/commit/455d161e42609a072878b9a99de5890753b828cb))

### [0.32.9](https://github.com/tari-project/tari/compare/v0.32.8...v0.32.9) (2022-07-06)


### Features

* **ffi:** added 3 functions ([#4266](https://github.com/tari-project/tari/issues/4266)) ([2be17df](https://github.com/tari-project/tari/commit/2be17dfa337d9175d56e0879b64f0dd4875bbe66))

### [0.32.8](https://github.com/tari-project/tari/compare/v0.32.7...v0.32.8) (2022-07-04)


### Features

* **wallet_ffi:** wallet_coin_split changes ([#4254](https://github.com/tari-project/tari/issues/4254)) ([d367f0b](https://github.com/tari-project/tari/commit/d367f0b56fc86df3662f1d01b5037f63163892a3))

### [0.32.7](https://github.com/tari-project/tari/compare/v0.32.6...v0.32.7) (2022-06-30)


### Features

* **wallet_ffi:** wallet_get_utxos, wallet_coin_join, wallet_coin_split ([#4244](https://github.com/tari-project/tari/issues/4244)) ([88931aa](https://github.com/tari-project/tari/commit/88931aa5eea3f574fda44b37bc4b973dd5a6e125))

### [0.32.6](https://github.com/tari-project/tari/compare/v0.32.5...v0.32.6) (2022-06-29)


### Features

* **ci:** build both x86/arm64 docker images from GHA  ([#4204](https://github.com/tari-project/tari/issues/4204)) ([28a8f8b](https://github.com/tari-project/tari/commit/28a8f8b541f96d2bee4bd7f46cc1625dfeb0d323))
* **wallet_ffi:** add coin join and split ([#4218](https://github.com/tari-project/tari/issues/4218)) ([af6c834](https://github.com/tari-project/tari/commit/af6c834c9e38984135152e664823a02857d09656))
* **wallet:** allow UTXO selection by specific outputs and by token ([#4227](https://github.com/tari-project/tari/issues/4227)) ([f2a7e18](https://github.com/tari-project/tari/commit/f2a7e1846341a69ddea6eb3541467e82e1bf2e47))

### [0.32.5](https://github.com/tari-project/tari/compare/v0.32.4...v0.32.5) (2022-06-20)


### Features

* generate wallet ffi header file automatically ([#4183](https://github.com/tari-project/tari/issues/4183)) ([665f1f7](https://github.com/tari-project/tari/commit/665f1f7cb33b4639a83e7682926c319cdf2ea501))
* **wallet_ffi:** wallet_get_utxos() ([#4209](https://github.com/tari-project/tari/issues/4209)) ([1b30524](https://github.com/tari-project/tari/commit/1b3052491f25efbd03249dd3300a296d7858c0f7))

### [0.32.4](https://github.com/tari-project/tari/compare/v0.32.3...v0.32.4) (2022-06-10)


### Features

* **daily-tests:** use environment variable to set custom seed words ([#4086](https://github.com/tari-project/tari/issues/4086)) ([3773bba](https://github.com/tari-project/tari/commit/3773bba3572360492640036bd40916bc6cea1f6b))
* **wallet-ffi:** adds FFI wallet_get_utxos() and test_wallet_get_utxos() ([#4180](https://github.com/tari-project/tari/issues/4180)) ([9770402](https://github.com/tari-project/tari/commit/9770402718d3a5e81aea1d88350cbc5abc07032b))


### Bug Fixes

* better message for failed software update check ([#4100](https://github.com/tari-project/tari/issues/4100)) ([f33a503](https://github.com/tari-project/tari/commit/f33a503cd5d0f49de9cb0e92b7eba893c39d9217))
* **block-sync:** check coinbase maturity ([#4168](https://github.com/tari-project/tari/issues/4168)) ([38b4af7](https://github.com/tari-project/tari/commit/38b4af7104780373e4ff1eddf1e6b19f479b0ae2))
* **dht:** optimisation, no decrypt if public key dest doesn't match ([#4131](https://github.com/tari-project/tari/issues/4131)) ([987972c](https://github.com/tari-project/tari/commit/987972cffd577b03a8395ce1d5e441c35fb6b109))

### [0.32.3](https://github.com/tari-project/tari/compare/v0.32.1...v0.32.2) (2022-05-23)


### Features

* loosen ffi import utxo requirements ([#4126](https://github.com/tari-project/tari/issues/4126)) ([83a6fd9](https://github.com/tari-project/tari/commit/83a6fd97fbb137d9d8a1eb21466c3dbdcc16aec2))

### [0.32.1](https://github.com/tari-project/tari/compare/v0.32.0...v0.32.1) (2022-05-20)


### Features

* add FeePerGramStats to ffi library ([#4114](https://github.com/tari-project/tari/issues/4114)) ([6f14034](https://github.com/tari-project/tari/commit/6f14034d89356a2b634e89a7e61c63332c206feb))
* add mempool fee per gram stats to transaction service ([#4105](https://github.com/tari-project/tari/issues/4105)) ([34fd58a](https://github.com/tari-project/tari/commit/34fd58a2ae1399b19956828bf71bab7469662977))
* **dht:** add feature to optionally bundle sqlite ([#4104](https://github.com/tari-project/tari/issues/4104)) ([498248e](https://github.com/tari-project/tari/commit/498248e2603fc3105bdb1c1233de522a82cf74a5))
* **wallet_ffi:** new ffi method to create covenant ([#4115](https://github.com/tari-project/tari/issues/4115)) ([121149a](https://github.com/tari-project/tari/commit/121149a72f33fae4853fa6dab746eae8485c161c))
* **wallet_ffi:** new ffi method to create output features (fixed flag size for dibbler) ([#4118](https://github.com/tari-project/tari/issues/4118)) ([cf3a1e6](https://github.com/tari-project/tari/commit/cf3a1e6e16ba3acf65d09e497a93091697130c46))


### Bug Fixes

* **core:** set reorg metrics on header sync rewind ([#4087](https://github.com/tari-project/tari/issues/4087)) ([354bae2](https://github.com/tari-project/tari/commit/354bae285630bc503abd856d27f87a6275f1f6e0))
* possible overflow in difficulty calculation (fixes [#3923](https://github.com/tari-project/tari/issues/3923)) ([#4090](https://github.com/tari-project/tari/issues/4090)) ([e8d1091](https://github.com/tari-project/tari/commit/e8d1091bc3200a304d5527eb47f97a7cf6b561c4))
* single allocation for block header consensus encoding ([#4101](https://github.com/tari-project/tari/issues/4101)) ([aa85738](https://github.com/tari-project/tari/commit/aa857383c5a32be84c269fde1703070e074ef2de))
* tx importing status to correctly reflect the origin ([#4119](https://github.com/tari-project/tari/issues/4119)) ([63a0df6](https://github.com/tari-project/tari/commit/63a0df62a2d4ed5edf910b039443cd697e6c03ab))
* **wallet header:** remove function argument ([#4092](https://github.com/tari-project/tari/issues/4092)) ([cf91e91](https://github.com/tari-project/tari/commit/cf91e915fafd6dd7319d0981b07832ef3cc58d35))
* **wallet:** add default value for wait stage ([#4089](https://github.com/tari-project/tari/issues/4089)) ([810d9ff](https://github.com/tari-project/tari/commit/810d9ff60ccc512419f5d42030ac13d6fe9af405))
* **wallet:** use network specified by cli/envvar in console wallet ([#4096](https://github.com/tari-project/tari/issues/4096)) ([7f2252a](https://github.com/tari-project/tari/commit/7f2252a453c86914e04afa836b0d1597fb453db8))

## [0.32.0](https://github.com/tari-project/tari/compare/v0.31.1...v0.32.0) (2022-05-10)


### ⚠ BREAKING CHANGES

* major config rework. Config files should be recreated  (#4006)

### Features

* allow network to be set by TARI_NETWORK env var ([#4073](https://github.com/tari-project/tari/issues/4073)) ([c27be5c](https://github.com/tari-project/tari/commit/c27be5cdf132c9c4f3a2806c070be1765b41fa61))
* **collectibles:** add list assets command ([#3908](https://github.com/tari-project/tari/issues/3908)) ([5b726a6](https://github.com/tari-project/tari/commit/5b726a6bc47bc2024ae743a772b67c17dee4f988))
* **merge mining proxy:** check achieved Monero difficulty before submitting to Tari basenode ([#4019](https://github.com/tari-project/tari/issues/4019)) ([b09fa76](https://github.com/tari-project/tari/commit/b09fa768e2538c2dfdaaee73cb31353b78c03ba3))
* **p2p:** adds tor.forward_address setting ([#4070](https://github.com/tari-project/tari/issues/4070)) ([8c78717](https://github.com/tari-project/tari/commit/8c7871761e8fb604092f462a4e8e76fa2a103b7a))
* **tari_explorer:** add total hashrate chart ([#4054](https://github.com/tari-project/tari/issues/4054)) ([9e0ec36](https://github.com/tari-project/tari/commit/9e0ec361f5da8b9fff3a95c1a8ec162dfef6601a))


### Bug Fixes

* add Environment cfg source and remove --create-id ([#4018](https://github.com/tari-project/tari/issues/4018)) ([e59e657](https://github.com/tari-project/tari/commit/e59e6577a98e927d6123b704077425e7807d2b60))
* **base-node:** assign correct base dir to tor identity ([#4081](https://github.com/tari-project/tari/issues/4081)) ([1464f8b](https://github.com/tari-project/tari/commit/1464f8b43fe3fd76faebfc556cec82e574e79deb))
* **dht:** saf storage uses constructs correct msg hash ([#4003](https://github.com/tari-project/tari/issues/4003)) ([e1e7669](https://github.com/tari-project/tari/commit/e1e7669f629ad8dd1c5a65106dff4de96d60fdab))
* **dht:** sets file default for DHT db ([#4030](https://github.com/tari-project/tari/issues/4030)) ([5b125e7](https://github.com/tari-project/tari/commit/5b125e702b9f6da79b0a4f8922dc002078470e46))
* **dns-seeds:** use correct cloudflare resolver default ([#4029](https://github.com/tari-project/tari/issues/4029)) ([c95e589](https://github.com/tari-project/tari/commit/c95e58963aa5bdd123d83e373dd0197adfda38e5))
* fix github integration tests ([#4008](https://github.com/tari-project/tari/issues/4008)) ([aa143c6](https://github.com/tari-project/tari/commit/aa143c6ae4b2b5e16924e353aafb1d3f75339228))
* github actions ([#4014](https://github.com/tari-project/tari/issues/4014)) ([a03392e](https://github.com/tari-project/tari/commit/a03392e4d79475a2602a8e3e64a68d34cf6327a5))
* ignore test that timeout in github action ([#4010](https://github.com/tari-project/tari/issues/4010)) ([6c5471e](https://github.com/tari-project/tari/commit/6c5471ed1a05b89bd451ff52007a07958ecd781a))
* **key-manager:** remove floating point math from mnemonic code ([#4064](https://github.com/tari-project/tari/issues/4064)) ([c2d60b3](https://github.com/tari-project/tari/commit/c2d60b363e87a244ade83b29359d88c6a56c377d))
* launchpad build docker images ([#4042](https://github.com/tari-project/tari/issues/4042)) ([50e2812](https://github.com/tari-project/tari/commit/50e281287f3456f50f64b10d0d6c4979f3cd472b))
* **launchpad:** fix config presets ([#4028](https://github.com/tari-project/tari/issues/4028)) ([1b8b274](https://github.com/tari-project/tari/commit/1b8b274786bdf759fca70b8293860c2c41cd5e31))
* long running and non critical github action ([#4009](https://github.com/tari-project/tari/issues/4009)) ([3b8cb8b](https://github.com/tari-project/tari/commit/3b8cb8ba237028fe848b7ee3771f91f729c26cd6))
* makes header consensus encoding infallible ([#4045](https://github.com/tari-project/tari/issues/4045)) ([5ebf129](https://github.com/tari-project/tari/commit/5ebf129119761484a8aac323c5b6d8e32649beac))
* only count base nodes in peers count in base node status ([#4039](https://github.com/tari-project/tari/issues/4039)) ([190d75a](https://github.com/tari-project/tari/commit/190d75ae4f4db65aa0d4622e21daa2cfc85b378d))
* prevent seed peer address from being overwritten unless newer ([#4085](https://github.com/tari-project/tari/issues/4085)) ([59b76c3](https://github.com/tari-project/tari/commit/59b76c32b225d74d59817521c2c8c18bdca926bb))
* support safe non-interactive mode ([#4072](https://github.com/tari-project/tari/issues/4072)) ([b34f79d](https://github.com/tari-project/tari/commit/b34f79d4ff4e73ab2574658eedea082573803330))
* test_output_manager_sqlite_db(_encrypted) ([#4025](https://github.com/tari-project/tari/issues/4025)) ([7a6f980](https://github.com/tari-project/tari/commit/7a6f9809ac59151c4b7c170dc43d46e7a8c68331))
* update daily test configuration ([#4049](https://github.com/tari-project/tari/issues/4049)) ([b15d682](https://github.com/tari-project/tari/commit/b15d682cd6675527e49aefdbbf6f0f0137571d76))
* **wallet:** do not prompt for password if given in config ([#4040](https://github.com/tari-project/tari/issues/4040)) ([fc1aa65](https://github.com/tari-project/tari/commit/fc1aa650e985bce4166ceb226fa2880d48ec5021))
* **wallet:** ensure block hash exists ([#4083](https://github.com/tari-project/tari/issues/4083)) ([a258984](https://github.com/tari-project/tari/commit/a258984154e5e84ffaf9f61b73a59e263650443a))
* weird behaviour of dates in base node banned peers ([#4037](https://github.com/tari-project/tari/issues/4037)) ([7097185](https://github.com/tari-project/tari/commit/7097185c7f52161edd6aa7ddec7f4ab47449795f))



### [0.31.1](https://github.com/tari-project/tari/compare/v0.31.0...v0.31.1) (2022-04-06)


### Bug Fixes

* clippy error when not on unix ([#4000](https://github.com/tari-project/tari/issues/4000)) ([7e38259](https://github.com/tari-project/tari/commit/7e382597aa450e642433c3ec3dce5ac77ec09215))
* fix NodeIdentityHasNoAddress when creating new node identity ([#4002](https://github.com/tari-project/tari/issues/4002)) ([76b526e](https://github.com/tari-project/tari/commit/76b526e22c279d43b3c7d15b12f7c736c4812166))

## [0.31.0](https://github.com/tari-project/tari/compare/v0.30.2...v0.31.0) (2022-04-05)

### Features

* add config setting to resize terminal ([#3920](https://github.com/tari-project/tari/issues/3920)) ([ce697bd](https://github.com/tari-project/tari/commit/ce697bdc68d8d0864b2d8406dd0f79bbd8b9125d))
* add less aggressive txn cancelling ([#3904](https://github.com/tari-project/tari/issues/3904)) ([40bedde](https://github.com/tari-project/tari/commit/40bedde2053a8e98a2c1a97fc5223be105d0e60e))
* check file perms on identity files ([#3958](https://github.com/tari-project/tari/issues/3958)) ([7f381d3](https://github.com/tari-project/tari/commit/7f381d3ada56f14472fd4f8b0644a9c5840b6d50))
* implement qr code for base node ([#3977](https://github.com/tari-project/tari/issues/3977)) ([2f618a2](https://github.com/tari-project/tari/commit/2f618a2560611903e2e87b3d9f93ed6e513dda04))
* remove spawn blocking calls from wallet db (output manager service) ([#3982](https://github.com/tari-project/tari/issues/3982)) ([cbf75ca](https://github.com/tari-project/tari/commit/cbf75ca762a7affc17b8794ea79679b75626f5d1))
* update committee from the committee definions TXs ([#3911](https://github.com/tari-project/tari/issues/3911)) ([0b29c89](https://github.com/tari-project/tari/commit/0b29c89442607089f0d985f07395b76175d76e93))
* **wallet:** send a cancel message to a receiver when it responds to a canceled transaction ([#3976](https://github.com/tari-project/tari/issues/3976)) ([96d24c6](https://github.com/tari-project/tari/commit/96d24c66b534234151974664eb8fcb2e35225386))


### Bug Fixes

* another fix for the recovery daily test ([#3978](https://github.com/tari-project/tari/issues/3978)) ([73365a4](https://github.com/tari-project/tari/commit/73365a466e1e14d697f16f5cd9ff8ca51c310d54))
* estimated hashrate calculation is incorrect ([#3996](https://github.com/tari-project/tari/issues/3996)) ([4587fc0](https://github.com/tari-project/tari/commit/4587fc0e7605359432830ba634f21f18207d3821))
* recovery daily test reporting of uT was rounding incorrectly ([#3992](https://github.com/tari-project/tari/issues/3992)) ([b5797b7](https://github.com/tari-project/tari/commit/b5797b7db05c95a1401bfbc5d8ba78783037bfec))
* separate watch loop for the non-interactive mode ([#3979](https://github.com/tari-project/tari/issues/3979)) ([9bf6503](https://github.com/tari-project/tari/commit/9bf6503e750da7c34c64dc39e5bb1d7e3dda763b))

### [0.30.2](https://github.com/tari-project/tari/compare/v0.30.1...v0.30.2) (2022-03-29)


### Features

* **core:** add tip height metric ([#3964](https://github.com/tari-project/tari/issues/3964)) ([c3f6b11](https://github.com/tari-project/tari/commit/c3f6b11163e52643796296abb8fcd5e053dae13d))


### Bug Fixes

* add output option to the status command ([#3969](https://github.com/tari-project/tari/issues/3969)) ([aabb653](https://github.com/tari-project/tari/commit/aabb6539c8b5920b519b40c85093cd5ad07ae229))
* revert changes to key manager branch seed strings ([#3971](https://github.com/tari-project/tari/issues/3971)) ([db688aa](https://github.com/tari-project/tari/commit/db688aaeaa53b6a9565867c3791d74ee4c571abf))

### [0.30.1](https://github.com/tari-project/tari/compare/v0.30.0...v0.30.1) (2022-03-28)


### Features

* add mmr check to reconstructed block and mempool validation for unique excess signature ([#3930](https://github.com/tari-project/tari/issues/3930)) ([b8f9db5](https://github.com/tari-project/tari/commit/b8f9db50e3bca2e1c4364929cebca1c6a3485956))
* **dht:** monitor and display warning for min ratio for TCPv4 nodes ([#3953](https://github.com/tari-project/tari/issues/3953)) ([c4070ff](https://github.com/tari-project/tari/commit/c4070ffb1b90ac6f6d37394bfa74b8699f366303))
* gracefully handle recovering a duplicate output in LibWallet ([#3903](https://github.com/tari-project/tari/issues/3903)) ([bcd1418](https://github.com/tari-project/tari/commit/bcd1418c542c07894ba3d709312f1166bfc34c1b))
* listen to terminal events in the watch mode ([#3931](https://github.com/tari-project/tari/issues/3931)) ([869abd3](https://github.com/tari-project/tari/commit/869abd3ad1453616c0f1d755611bd9a53ccd8e2f))
* **metrics:** add UTXO set size to base node metrics ([#3932](https://github.com/tari-project/tari/issues/3932)) ([08ecabc](https://github.com/tari-project/tari/commit/08ecabc4559cb9968232b7b4021994e7d88dff31))
* script to produce coverage report for wallet ([#3938](https://github.com/tari-project/tari/issues/3938)) ([48eb86e](https://github.com/tari-project/tari/commit/48eb86effaaa5823c5a6ea4589a3c471784f3c38))


### Bug Fixes

* **base-node:** disable SAF auto requests ([#3919](https://github.com/tari-project/tari/issues/3919)) ([b34503b](https://github.com/tari-project/tari/commit/b34503b3d9b6fb37d69b76649a090f9d85eedca7))
* bug in block timing grpc method ([#3926](https://github.com/tari-project/tari/issues/3926)) ([1c7adc0](https://github.com/tari-project/tari/commit/1c7adc0e71c8e03b192b1eab3010941989d207a2))
* correct main path for wallet rpc client ([#3934](https://github.com/tari-project/tari/issues/3934)) ([b36295c](https://github.com/tari-project/tari/commit/b36295c7c08541f3bed7d38d29bcb95b7c7eeba0))
* fix ffi import external utxo from faucet ([#3956](https://github.com/tari-project/tari/issues/3956)) ([3480323](https://github.com/tari-project/tari/commit/34803238d04298fb9023f4161a3242c0030ed28f))
* fix handling of creating faux transaction for recovered outputs ([#3959](https://github.com/tari-project/tari/issues/3959)) ([c5eb9e5](https://github.com/tari-project/tari/commit/c5eb9e5d2a86af12a69338445fb38c3170612b54))
* fix Tor ID deserialization issue ([#3950](https://github.com/tari-project/tari/issues/3950)) ([c290ab9](https://github.com/tari-project/tari/commit/c290ab974406c5c7d787e2220bcc7d8ea11909a6))
* launch the watch command on start ([#3924](https://github.com/tari-project/tari/issues/3924)) ([7145201](https://github.com/tari-project/tari/commit/71452013493a9ce87ce8ee20621a08ebe7d03391))
* **sync:** adds extra checks for sync stream termination ([#3927](https://github.com/tari-project/tari/issues/3927)) ([dd544cb](https://github.com/tari-project/tari/commit/dd544cb9c8907b05d4aea937f247c087c6484de6))
* **sync:** ban peer if sending invalid prev_header ([#3955](https://github.com/tari-project/tari/issues/3955)) ([384ab0c](https://github.com/tari-project/tari/commit/384ab0ceddd25b5b31722fe639229c0ecf554926))
* **wallet:** ensure that identity sig is stored on startup ([#3951](https://github.com/tari-project/tari/issues/3951)) ([b8d08ed](https://github.com/tari-project/tari/commit/b8d08ed17c23d74b7309867cafd128c136555f82))
* **wallet:** tor identity private key needs to be serialized ([#3946](https://github.com/tari-project/tari/issues/3946)) ([a68614e](https://github.com/tari-project/tari/commit/a68614e55313270b8a22a68a4cc802780030cfca))

## [0.30.0](https://github.com/tari-project/tari/compare/v0.29.0...v0.30.0) (2022-03-16)


### ⚠ BREAKING CHANGES

* change hash to use consensus encoding (#3820)

### Bug Fixes

* aligned tables left ([#3899](https://github.com/tari-project/tari/issues/3899)) ([1279773](https://github.com/tari-project/tari/commit/127977386d49a4305621009cea98f3d39977fb0a))
* **consensus:** check blockchain version within valid range ([#3916](https://github.com/tari-project/tari/issues/3916)) ([faf23f3](https://github.com/tari-project/tari/commit/faf23f3ab8c17bea12c06f55f14702da06b9bcc8))
* change hash to use consensus encoding ([#3820](https://github.com/tari-project/tari/issues/3820)) ([3a2da1d](https://github.com/tari-project/tari/commit/3a2da1d7dbbecb8e3aa4cb3a01496d557b968a59))

## [0.29.0](https://github.com/tari-project/tari/compare/v0.28.1...v0.29.0) (2022-03-14)


### ⚠ BREAKING CHANGES
Existing nodes should delete their databases and resync.

* add recovery byte to output features (#3727)
* add support for specifying custom messages for scanned outputs in libwallet (#3871)
* add committee management utxo (#3835)

### Features

* add committee management utxo ([#3835](https://github.com/tari-project/tari/issues/3835)) ([50fe421](https://github.com/tari-project/tari/commit/50fe421412b795dc69a46b75b65a1fb3834754e4))
* add contacts liveness service to base layer wallet ([#3857](https://github.com/tari-project/tari/issues/3857)) ([0d96ea3](https://github.com/tari-project/tari/commit/0d96ea3ff96b3a1b7561a77e337a51165df820a2))
* add contacts status to tui ([#3868](https://github.com/tari-project/tari/issues/3868)) ([30bf86b](https://github.com/tari-project/tari/commit/30bf86bd89976b8411c64fcbf2993f32fc419272))
* add liveness call to wallet GRPC ([#3854](https://github.com/tari-project/tari/issues/3854)) ([9ab832a](https://github.com/tari-project/tari/commit/9ab832a5d739cbc6822436c8965d18130343064b))
* add logging of cancelled outputs when transaction is rejected ([#3863](https://github.com/tari-project/tari/issues/3863)) ([d28703d](https://github.com/tari-project/tari/commit/d28703dd00addaec00ad151c68e831b15b1fd0fa))
* add recovery byte to output features ([#3727](https://github.com/tari-project/tari/issues/3727)) ([c9985de](https://github.com/tari-project/tari/commit/c9985dea859ba19a823e65258867486e812c2ef7))
* add support for make-it-rain command ([#3830](https://github.com/tari-project/tari/issues/3830)) ([0322402](https://github.com/tari-project/tari/commit/032240242341109e5407e8fdfd8eae77be49ece9))
* add support for specifying custom messages for scanned outputs in libwallet ([#3871](https://github.com/tari-project/tari/issues/3871)) ([0d7f8fc](https://github.com/tari-project/tari/commit/0d7f8fccf33a4beabf16efbc6bdd32383937edb2))
* adds get-mempool-tx command ([#3841](https://github.com/tari-project/tari/issues/3841)) ([a49b1af](https://github.com/tari-project/tari/commit/a49b1af215ef7445111bf64a1301cf08d3e88bf4))
* **base-node:** allow status line interval to be configured ([#3852](https://github.com/tari-project/tari/issues/3852)) ([427463d](https://github.com/tari-project/tari/commit/427463d07275b8375a7e11cb992876b1f986b637))
* **collectibles:** add basic window menu items ([#3847](https://github.com/tari-project/tari/issues/3847)) ([c8ebe5b](https://github.com/tari-project/tari/commit/c8ebe5b4db4c0a6e4dfe10ae3cfc5cd7fbd97835))
* **dht:** convenience function for DHT to discover then connect ([#3840](https://github.com/tari-project/tari/issues/3840)) ([da59c85](https://github.com/tari-project/tari/commit/da59c8540897864e9e7cd2c698288d9d8d186100))
* update committee selection from collectibles ([#3872](https://github.com/tari-project/tari/issues/3872)) ([daf140d](https://github.com/tari-project/tari/commit/daf140d894b86d64b1213e0d6976892013219004))
* update console wallet notifications ([e3e8b3d](https://github.com/tari-project/tari/commit/e3e8b3d284ee6ec4d938503d9278434ed66c0f95))
* update FFI client user agent string ([4a6df68](https://github.com/tari-project/tari/commit/4a6df68081d6d4be1d125c4b3484204058185a2a))
* **validator-node:** committee proposes genesis block w/ instructions ([#3844](https://github.com/tari-project/tari/issues/3844)) ([68a9f76](https://github.com/tari-project/tari/commit/68a9f76c9f23c85b45ce8a7d5aa329d4bbe4d9a5))


### Bug Fixes

* add bound for number of console_wallet notifications ([033db2a](https://github.com/tari-project/tari/commit/033db2a393717f061458d8e281adbfa7155870bf))
* **block-sync:** use avg latency to determine slow sync peer for block sync ([#3912](https://github.com/tari-project/tari/issues/3912)) ([f091c25](https://github.com/tari-project/tari/commit/f091c25bca01c3d2fcc2df3f9108db307d8e9f39))
* **core:** correctly filter pruned sync peers for block sync ([#3902](https://github.com/tari-project/tari/issues/3902)) ([bfdfce6](https://github.com/tari-project/tari/commit/bfdfce6662521be041ebb54c8e645384a074e2ac))
* **dht:** use blocking tasks for db calls ([1832416](https://github.com/tari-project/tari/commit/18324164fd7d6f9cb30a78748372f29a31998d07))
* fix flakey `test_coinbase_abandoned` integration test ([#3866](https://github.com/tari-project/tari/issues/3866)) ([ab52f5e](https://github.com/tari-project/tari/commit/ab52f5e964e9e045063702e378dc186b50d52a9d))
* fix merge mining proxy pool mining ([#3814](https://github.com/tari-project/tari/issues/3814)) ([407160c](https://github.com/tari-project/tari/commit/407160cf68f604ae89cba8b54020a90364621e12))
* improve sha3 pool mining ([#3846](https://github.com/tari-project/tari/issues/3846)) ([be75c74](https://github.com/tari-project/tari/commit/be75c74ed291833cd90ebd5f849929846a10633f))
* remove critical tag from flaky cucumber test ([#3865](https://github.com/tari-project/tari/issues/3865)) ([64b72de](https://github.com/tari-project/tari/commit/64b72de7761fdd4cc1d5ba1f744e845eb69a1496))
* update metadata size calculation to use FixedSet.iter() ([dbbe095](https://github.com/tari-project/tari/commit/dbbe095b461d4a93549d4cf87faf841dabf74ad0))
* update wallet logging config ([7675e75](https://github.com/tari-project/tari/commit/7675e7586be313a90ba214849a1df2bfa3e96d72))
* **validator-node:** fix consensus stall after genesis ([#3855](https://github.com/tari-project/tari/issues/3855)) ([64efeff](https://github.com/tari-project/tari/commit/64efeffc2bcd4cfa320280c7bee093bb7f1c57fe))
* **wallet:** minor wording fix on transactions tab ([#3853](https://github.com/tari-project/tari/issues/3853)) ([fd32bc9](https://github.com/tari-project/tari/commit/fd32bc9251838440d8663d7da112fcb85689838b))

### [0.28.1](https://github.com/tari-project/tari/compare/v0.28.0...v0.28.1) (2022-02-17)


### Features

* add persistence of transaction cancellation reason to wallet db ([#3842](https://github.com/tari-project/tari/issues/3842)) ([31410cd](https://github.com/tari-project/tari/commit/31410cd05c14751136a93ec543c9822fd8221e18))
* **cli:** resize terminal height ([#3838](https://github.com/tari-project/tari/issues/3838)) ([9026152](https://github.com/tari-project/tari/commit/90261526683c940c8aebe224d0d666931d4de11e))
* resize base node terminal on startup ([#3827](https://github.com/tari-project/tari/issues/3827)) ([00bc6e2](https://github.com/tari-project/tari/commit/00bc6e2bb1afbd709d3fc8492d182242e92c7620)), closes [#1728](https://github.com/tari-project/tari/issues/1728)
* **sync:** switch peers when max latency is exceeded ([#3741](https://github.com/tari-project/tari/issues/3741)) ([9e4af94](https://github.com/tari-project/tari/commit/9e4af94221dee0e87aa577a65bfa5d4b7809f558))
* update console wallet tui ([#3837](https://github.com/tari-project/tari/issues/3837)) ([3403db6](https://github.com/tari-project/tari/commit/3403db6320210b2cd4497a87fad87d6d5dc87478))
* **validator-node:** initial state sync implementation (partial) ([#3826](https://github.com/tari-project/tari/issues/3826)) ([ee4b52d](https://github.com/tari-project/tari/commit/ee4b52d97cb41133dbf1ed9dd2f0787fc00375d2))
* **wallet:** add grpc method for setting base node ([#3828](https://github.com/tari-project/tari/issues/3828)) ([8791e93](https://github.com/tari-project/tari/commit/8791e93df52d05bec1a10d80e8c3a9416270d5d9))


### Bug Fixes

* daily test ([#3815](https://github.com/tari-project/tari/issues/3815)) ([815ba8e](https://github.com/tari-project/tari/commit/815ba8ea39fdfde97f3a79dabc4e74bf76ea5363))
* **dan:** include state_root in node hash ([#3836](https://github.com/tari-project/tari/issues/3836)) ([5cda980](https://github.com/tari-project/tari/commit/5cda980d92fb3c4617836611dcfb59e01c58cec6))
* update RFC links and README ([#3675](https://github.com/tari-project/tari/issues/3675)) ([#3839](https://github.com/tari-project/tari/issues/3839)) ([22416a1](https://github.com/tari-project/tari/commit/22416a1c2efd9328f35f11ad89bed3fb845c9f72))
* **wallet:** fix aggressive disconnects in wallet connectivity ([#3807](https://github.com/tari-project/tari/issues/3807)) ([86e0154](https://github.com/tari-project/tari/commit/86e01542e6b92794613bfdb32ca54d28c5e19ed7))

## [0.28.0](https://github.com/tari-project/tari/compare/v0.27.2...v0.28.0) (2022-02-10)


### ⚠ BREAKING CHANGES

* add scanned transaction handling for one-sided payments with callbacks (#3794)
* **wallet_ffi:**  add base node connectivity callback to wallet ffi (#3796)

### Features

* ability to compile on stable rust ([#3759](https://github.com/tari-project/tari/issues/3759)) ([c19db92](https://github.com/tari-project/tari/commit/c19db9257d2f98b2d1a456816f6ef50018bdcbfe))
* add logging and config to collectibles ([#3781](https://github.com/tari-project/tari/issues/3781)) ([96a1e4e](https://github.com/tari-project/tari/commit/96a1e4ec144dc17190f396f94ec25c62fb142ce3))
* add scanned transaction handling for one-sided payments with callbacks ([#3794](https://github.com/tari-project/tari/issues/3794)) ([5453c9e](https://github.com/tari-project/tari/commit/5453c9e05b7d35b7586ff9375ba30ed7ecc7a9dd))
* add specific LibWallet error code for “Fee is greater than amount” ([#3793](https://github.com/tari-project/tari/issues/3793)) ([5aa2a66](https://github.com/tari-project/tari/commit/5aa2a661cdae869a877dda5f3cadc3abb97c374a))
* **base-node:** add base node prometheus metrics ([#3773](https://github.com/tari-project/tari/issues/3773)) ([7502c02](https://github.com/tari-project/tari/commit/7502c020eb5f531c4ebe1a50235ab8493c8f5fd5))
* **base-node:** add number of active sync peers metric ([#3784](https://github.com/tari-project/tari/issues/3784)) ([3495e85](https://github.com/tari-project/tari/commit/3495e85707f3ffba622feeab42e17276181654c2))
* **collectibles:** add delete committee member button ([#3786](https://github.com/tari-project/tari/issues/3786)) ([51f2f91](https://github.com/tari-project/tari/commit/51f2f91e9b2e6289b74cf9148b23335cccea5c40))
* prevent ambiguous output features in transaction protocols ([#3765](https://github.com/tari-project/tari/issues/3765)) ([f5b6ab6](https://github.com/tari-project/tari/commit/f5b6ab629f78497faef62f10b805d1c9a7c242c3))
* re-use scanned range proofs ([#3764](https://github.com/tari-project/tari/issues/3764)) ([ffd502d](https://github.com/tari-project/tari/commit/ffd502d61a709d41723e67c8ec6b2d5004a87edc))
* read asset definitions from base layer ([#3802](https://github.com/tari-project/tari/issues/3802)) ([86de08b](https://github.com/tari-project/tari/commit/86de08baa5e7648f68efcbec150d7b8652437ca9))
* **validator_node:** add get_sidechain_block p2p rpc method ([#3803](https://github.com/tari-project/tari/issues/3803)) ([74df1d0](https://github.com/tari-project/tari/commit/74df1d0705d7acad452564e71d6fea79fc7a8daa))
* **wallet_ffi:**  add base node connectivity callback to wallet ffi ([#3796](https://github.com/tari-project/tari/issues/3796)) ([66ea697](https://github.com/tari-project/tari/commit/66ea697395286ca89b34c77f3d857f1c3f16b421))


### Bug Fixes

* bump flood ban messages config ([#3799](https://github.com/tari-project/tari/issues/3799)) ([bbd0e1e](https://github.com/tari-project/tari/commit/bbd0e1e54e3eded861b004fd2d4aeba41bc6e423))
* coinbase output recovery bug ([#3789](https://github.com/tari-project/tari/issues/3789)) ([beb299e](https://github.com/tari-project/tari/commit/beb299e69ee1af7ec4e46889191051ce49dd1d50))
* **comms:** minor edge-case fix to handle inbound connection while dialing ([#3785](https://github.com/tari-project/tari/issues/3785)) ([2f9603b](https://github.com/tari-project/tari/commit/2f9603b88a8db0064f1783df0b8f18be19a24497))
* **core:** fetch_header_containing_*_mmr functions now take a 0-based mmr position ([#3749](https://github.com/tari-project/tari/issues/3749)) ([f5b72d9](https://github.com/tari-project/tari/commit/f5b72d9dd302eed0b0da612734b128b3078318ae))
* **core:** fix potential panic for sidechain merkle root with incorrect length ([#3788](https://github.com/tari-project/tari/issues/3788)) ([b3cc6f2](https://github.com/tari-project/tari/commit/b3cc6f27359ad33fc1c3fdf49d00478f8e27994f))
* **core:** reduce one block behind waiting period ([#3798](https://github.com/tari-project/tari/issues/3798)) ([cc41f36](https://github.com/tari-project/tari/commit/cc41f36b01a42a6f8d48b02d0ed6fe73c99f061d))
* **ffi:** missing param in header.h ([#3774](https://github.com/tari-project/tari/issues/3774)) ([7645a83](https://github.com/tari-project/tari/commit/7645a832e4c90319ad41e74db93c1ee61daa7b2a))
* **ffi:** mut pointers should be const ([#3775](https://github.com/tari-project/tari/issues/3775)) ([d09ba30](https://github.com/tari-project/tari/commit/d09ba304b07d9681d84f71addbe1c9c70e3c4c67))
* fix rustls and trust-dns-client after version bump ([#3816](https://github.com/tari-project/tari/issues/3816)) ([e6e845c](https://github.com/tari-project/tari/commit/e6e845ceb219842021f5a0b359c00079a7b7eb70))
* improved image handling in collectibles ([#3808](https://github.com/tari-project/tari/issues/3808)) ([4b22252](https://github.com/tari-project/tari/commit/4b2225291eb61955b5ff575f134d68aa47deedfe))
* minor fixes on collectibles ([#3795](https://github.com/tari-project/tari/issues/3795)) ([cfc42dd](https://github.com/tari-project/tari/commit/cfc42ddcc5d6fd96d05922662eea43929b46c81a))
* text explorer show sha-3 correctly + minor fixes ([#3779](https://github.com/tari-project/tari/issues/3779)) ([a5dacf2](https://github.com/tari-project/tari/commit/a5dacf2bcc51ae754d88f9af66cd0632a49b8a1b))

### [0.27.2](https://github.com/tari-project/tari/compare/v0.27.1...v0.27.2) (2022-01-28)


### Bug Fixes

* **ffi:** fix bad access ([#3772](https://github.com/tari-project/tari/issues/3772)) ([2a41f22](https://github.com/tari-project/tari/commit/2a41f22fbbe0981f6520fe8975de2db97b75f383))

## [0.27.0](https://github.com/tari-project/tari/compare/v0.26.0...v0.27.0) (2022-01-28)


### ⚠ BREAKING CHANGES

* **ffi:** Add commitment_signature_create and destroy (#3768)
* **ffi:** add features, metadata_signature and sender_offset_public_key to import_utxo (#3767)

### Features

* **collectibles:** add form validation error when committee not set ([#3750](https://github.com/tari-project/tari/issues/3750)) ([dfdaf4b](https://github.com/tari-project/tari/commit/dfdaf4bbff36d78f51dd222fabc504e60171a627))
* **console-wallet:** shift+tab to go to prev tab ([#3748](https://github.com/tari-project/tari/issues/3748)) ([9725f5f](https://github.com/tari-project/tari/commit/9725f5fb6fd53a4c72d2f4f0f7d23d6f150e79e3))
* **explorer:** better view on mempool ([#3763](https://github.com/tari-project/tari/issues/3763)) ([caa2837](https://github.com/tari-project/tari/commit/caa28374d53b618b335eba014c96fb7f8c7df0dd))
* **ffi:** Add commitment_signature_create and destroy ([#3768](https://github.com/tari-project/tari/issues/3768)) ([2df8193](https://github.com/tari-project/tari/commit/2df8193f0ff32bfbc65cb2962ff89bc2c56f75d1))
* **ffi:** add features, metadata_signature and sender_offset_public_key to import_utxo ([#3767](https://github.com/tari-project/tari/issues/3767)) ([7d8aa69](https://github.com/tari-project/tari/commit/7d8aa69f081a23def2457d1402ea291aabe37bb5))
* show error if IPFS upload fails ([#3746](https://github.com/tari-project/tari/issues/3746)) ([b58cf4c](https://github.com/tari-project/tari/commit/b58cf4c29b903bc4db172a6f93ce67ef2848f7f9))
* update the available balance in console wallet ([#3760](https://github.com/tari-project/tari/issues/3760)) ([d3edfe5](https://github.com/tari-project/tari/commit/d3edfe5daa2ab5f1a54835fcae1427349f8c50c2))


### Bug Fixes

* fix attempting to validate faux transaction ([#3758](https://github.com/tari-project/tari/issues/3758)) ([7de1b23](https://github.com/tari-project/tari/commit/7de1b23fbe8f1a477db126a4d47014647e632a93))
* fix cucumber test for standard recovery ([#3757](https://github.com/tari-project/tari/issues/3757)) ([1d58977](https://github.com/tari-project/tari/commit/1d58977c011f66c80763b7f6369ee9756298080e))
* properly decrypt imported faux tx when reading from db ([#3754](https://github.com/tari-project/tari/issues/3754)) ([997b74b](https://github.com/tari-project/tari/commit/997b74b36221abbcb7f107eca0b78eaccb6aea87))
* use of branch seed in key manager ([#3751](https://github.com/tari-project/tari/issues/3751)) ([ec92919](https://github.com/tari-project/tari/commit/ec92919cad2487307a583362684194d5066c1403))

### [0.26.1](https://github.com/tari-project/tari/compare/v0.26.0...v0.26.1) (2022-01-26)


### Features

* **collectibles:** add form validation error when committee not set ([#3750](https://github.com/tari-project/tari/issues/3750)) ([dfdaf4b](https://github.com/tari-project/tari/commit/dfdaf4bbff36d78f51dd222fabc504e60171a627))
* **console-wallet:** shift+tab to go to prev tab ([#3748](https://github.com/tari-project/tari/issues/3748)) ([9725f5f](https://github.com/tari-project/tari/commit/9725f5fb6fd53a4c72d2f4f0f7d23d6f150e79e3))
* show error if IPFS upload fails ([#3746](https://github.com/tari-project/tari/issues/3746)) ([b58cf4c](https://github.com/tari-project/tari/commit/b58cf4c29b903bc4db172a6f93ce67ef2848f7f9))


### Bug Fixes

* properly decrypt imported faux tx when reading from db ([#3754](https://github.com/tari-project/tari/issues/3754)) ([997b74b](https://github.com/tari-project/tari/commit/997b74b36221abbcb7f107eca0b78eaccb6aea87))
* use of branch seed in key manager ([#3751](https://github.com/tari-project/tari/issues/3751)) ([ec92919](https://github.com/tari-project/tari/commit/ec92919cad2487307a583362684194d5066c1403))

## [0.26.0](https://github.com/tari-project/tari/compare/v0.25.1...v0.26.0) (2022-01-25)


### ⚠ BREAKING CHANGES

* generate new dibbler genesis block (#3742)
* **core:** add missing consensus encoding length byte rangeproof & covenants (#3730)

### Bug Fixes

* **core:** add missing consensus encoding length byte rangeproof & covenants ([#3730](https://github.com/tari-project/tari/issues/3730)) ([d56da1a](https://github.com/tari-project/tari/commit/d56da1aa86e0854c4d51635c45d82135393dfbea))
* ensure that features are set when syncing peers ([#3745](https://github.com/tari-project/tari/issues/3745)) ([8efd2e4](https://github.com/tari-project/tari/commit/8efd2e4960e9c3de2ce3c9ff7e077aae6c4da11a))
* move config to one file ([9f9a46c](https://github.com/tari-project/tari/commit/9f9a46c8dd0b7975764bed4f2fecdcb943d763a6))


### [0.25.1](https://github.com/tari-project/tari/compare/v0.25.0...v0.25.1) (2022-01-24)


### Features

* add icon to mining node ([#3555](https://github.com/tari-project/tari/issues/3555)) ([4551a90](https://github.com/tari-project/tari/commit/4551a9033aff8a22ab3f5cf1c2c4a65534dcb743))
* add sync progress grpc ([#3722](https://github.com/tari-project/tari/issues/3722)) ([d47ad5e](https://github.com/tari-project/tari/commit/d47ad5ec165b23fbf17d791ba63f8a49419075f8))
* validator node shows its public key on startup ([#3734](https://github.com/tari-project/tari/issues/3734)) ([fc7da51](https://github.com/tari-project/tari/commit/fc7da511999d407cf38294dc3e68bb5c99af12a1))
* **validator:** add grpc identity rpc ([#3731](https://github.com/tari-project/tari/issues/3731)) ([6d2a4a4](https://github.com/tari-project/tari/commit/6d2a4a402be8120a66d4dd7b23adfe00bdf9434e))


### Bug Fixes

* prevent key leaking through derive debug impl ([#3735](https://github.com/tari-project/tari/issues/3735)) ([12a90e6](https://github.com/tari-project/tari/commit/12a90e6b8781d1d4de02e1374b2e3277d132d44c))

## [0.25.0](https://github.com/tari-project/tari/compare/v0.24.0...v0.25.0) (2022-01-21)


### ⚠ BREAKING CHANGES

* don't include duplicate unique ID in same block template (#3713)
* reinstate 2 min blocks for dibbler (#3720)

### Features

* add command line arguments support to collectibles ([#3714](https://github.com/tari-project/tari/issues/3714)) ([696f2ef](https://github.com/tari-project/tari/commit/696f2ef9571875701fb72501dc6879a0d7b2d05d))
* **base_node:** base node keeps track of historical reorgs ([#3718](https://github.com/tari-project/tari/issues/3718)) ([79ffdec](https://github.com/tari-project/tari/commit/79ffdec110d73b6256e48fba28a4cc16778e7c75))


### Bug Fixes

* **collectibles:** fix setup and unlock ([#3724](https://github.com/tari-project/tari/issues/3724)) ([f98596d](https://github.com/tari-project/tari/commit/f98596d780cafc35ee8968d4fcb5900d85f94a11))
* **collectibles:** various ui fixes ([#3726](https://github.com/tari-project/tari/issues/3726)) ([1cc51a9](https://github.com/tari-project/tari/commit/1cc51a9494f78e810cf0b393a7ae354f47074616))
* **comms:** ensure signature challenge is constructed consistently ([#3725](https://github.com/tari-project/tari/issues/3725)) ([e5173b7](https://github.com/tari-project/tari/commit/e5173b7425849847d08e4133979622586df5d736))
* don't include duplicate unique ID in same block template ([#3713](https://github.com/tari-project/tari/issues/3713)) ([b501771](https://github.com/tari-project/tari/commit/b5017718a71b51a220c660d34b476d71aa3fc04e))
* put libtor behind optional feature flag ([#3717](https://github.com/tari-project/tari/issues/3717)) ([e850cf0](https://github.com/tari-project/tari/commit/e850cf076b1803afe1fddcbcbe21dfaf92e6b103))
* reinstate 2 min blocks for dibbler ([#3720](https://github.com/tari-project/tari/issues/3720)) ([3c5890d](https://github.com/tari-project/tari/commit/3c5890d231d1d329f93707977a618c6bdf0dcb5d))

## [0.24.0](https://github.com/tari-project/tari/compare/v0.23.0...v0.24.0) (2022-01-18)


### ⚠ BREAKING CHANGES

* fix tx and txo validation callback bug in wallet FFI (#3695)
* compact block propagation (#3704)

### Features

* add versioning to transaction(input,output,kernel) ([#3709](https://github.com/tari-project/tari/issues/3709)) ([08995c7](https://github.com/tari-project/tari/commit/08995c753d24a587993bc2d1264176026c2728c3))
* compact block propagation ([#3704](https://github.com/tari-project/tari/issues/3704)) ([274b7d9](https://github.com/tari-project/tari/commit/274b7d9048d0054688a9ce07bcde35311edf6a36))
* enable optional libtor for macos/linux ([#3703](https://github.com/tari-project/tari/issues/3703)) ([572168f](https://github.com/tari-project/tari/commit/572168f82edfa7fc3521f721392c83281c7239bc))
* update faux transaction status when imported output is validated ([#3684](https://github.com/tari-project/tari/issues/3684)) ([aaeb186](https://github.com/tari-project/tari/commit/aaeb186068c48ab082c693d30b3615bef64d9103))


### Bug Fixes

* fix tx and txo validation callback bug in wallet FFI ([#3695](https://github.com/tari-project/tari/issues/3695)) ([16cfa22](https://github.com/tari-project/tari/commit/16cfa224d95917fe8f0581103d3abe8e1018cb68))

## [0.23.0](https://github.com/tari-project/tari/compare/v0.22.1...v0.23.0) (2022-01-13)


### ⚠ BREAKING CHANGES

* **mempool:** optimisations,excess sig index,fix weight calc (#3691)
* **comms:** add signature to peer identity to allow third party identity updates (#3629)
* provide a compact form of TransactionInput (#3460)
* **comms:** optimise connection establishment (#3658)

### Features

* add 721 template stub ([#3643](https://github.com/tari-project/tari/issues/3643)) ([5c276ee](https://github.com/tari-project/tari/commit/5c276ee600cf4ab4c02720045dfaf2324f74ed9d))
* add chain storage and mempool validation for unique asset ids ([#3416](https://github.com/tari-project/tari/issues/3416)) ([7331b0c](https://github.com/tari-project/tari/commit/7331b0c94bccbc71d292fdd452468d09765ebd50))
* add connect per site into the web extension ([#3626](https://github.com/tari-project/tari/issues/3626)) ([75aa0a3](https://github.com/tari-project/tari/commit/75aa0a36983e4c307846b16b469bcef7b364af16))
* add dibbler testnet and genesis block ([6f355f7](https://github.com/tari-project/tari/commit/6f355f7f9fa546fc8660767c66ef00574a6938a1))
* add file uploading to ipfs for asset create ([#3524](https://github.com/tari-project/tari/issues/3524)) ([b1ee1df](https://github.com/tari-project/tari/commit/b1ee1df0ab4c044b62e48f44a2e4a69c91904a63))
* add onboarding flow for web extension ([#3582](https://github.com/tari-project/tari/issues/3582)) ([0c47bc8](https://github.com/tari-project/tari/commit/0c47bc897a4fa7c0711f505972333ba46bcd34c5))
* add tari collectibles app ([#3480](https://github.com/tari-project/tari/issues/3480)) ([eb46127](https://github.com/tari-project/tari/commit/eb46127b84d3411955c378c8bab080c14127340d))
* add wallet stub to collectibles app ([#3589](https://github.com/tari-project/tari/issues/3589)) ([dfc3b92](https://github.com/tari-project/tari/commit/dfc3b92563e582b337f02f8fdcde64a6f8b9b7f2))
* **collectibles:** load asset registrations from base node on dash ([#3532](https://github.com/tari-project/tari/issues/3532)) ([1fd5d03](https://github.com/tari-project/tari/commit/1fd5d034559b22edbd727513cff304c7b3c14b15))
* **comms:** add signature to peer identity to allow third party identity updates ([#3629](https://github.com/tari-project/tari/issues/3629)) ([c672d48](https://github.com/tari-project/tari/commit/c672d48fd4bc2708cef3e7929a76c55df9f63b01))
* compile key manager to wasm and add javascript interface ([#3565](https://github.com/tari-project/tari/issues/3565)) ([35790d6](https://github.com/tari-project/tari/commit/35790d6c5fa12e59b05a12c776300ca388bf6205))
* covenants implementation ([#3656](https://github.com/tari-project/tari/issues/3656)) ([8dfcf3a](https://github.com/tari-project/tari/commit/8dfcf3a1f5a303ff2a47bb47eb1d8a3bf30a5b23))
* create tari web extension application stub ([#3535](https://github.com/tari-project/tari/issues/3535)) ([4a61c04](https://github.com/tari-project/tari/commit/4a61c04208a9302fe156f59f3cc9512e17444247))
* example to generate vanity node_ids ([#3654](https://github.com/tari-project/tari/issues/3654)) ([40fd1f0](https://github.com/tari-project/tari/commit/40fd1f0cdb456486baaca9baf639bc16d77a7d36))
* provide a compact form of TransactionInput ([#3460](https://github.com/tari-project/tari/issues/3460)) ([834eff9](https://github.com/tari-project/tari/commit/834eff946c7419ca3c4c927cbe7899ff5dcb0a8f))

### Bug Fixes

* allow 0-conf in blockchain db ([#3680](https://github.com/tari-project/tari/issues/3680)) ([246709a](https://github.com/tari-project/tari/commit/246709aba756d6805b8e7705b7f3fbd1188987a3))
* **comms:** improve simultaneous connection handling ([#3697](https://github.com/tari-project/tari/issues/3697)) ([99ba6a3](https://github.com/tari-project/tari/commit/99ba6a379dabb48992a7c5a205544522d007c7ca))
* prefer configured seeds over dns seeds ([#3662](https://github.com/tari-project/tari/issues/3662)) ([0f438aa](https://github.com/tari-project/tari/commit/0f438aaa9cbe64a88b9c1af343fafe4ac161a977))
* remove noise negotiation for debugging on bad wire mode ([#3657](https://github.com/tari-project/tari/issues/3657)) ([eee73f7](https://github.com/tari-project/tari/commit/eee73f7f922dc35a43508dbf37db01874aed9249))

### [0.22.1](https://github.com/tari-project/tari/compare/v0.22.0...v0.22.1) (2022-01-04)


### Features

* add GRPC call to search for utxo via commitment hex ([#3666](https://github.com/tari-project/tari/issues/3666)) ([d006b67](https://github.com/tari-project/tari/commit/d006b6701be3216d5c4dcb67e82520305383e831))
* add search by commitment to explorer ([#3668](https://github.com/tari-project/tari/issues/3668)) ([18f6e29](https://github.com/tari-project/tari/commit/18f6e29ed31e4075f1a102fa138b6b82b088b3d3))
* base_node switching for console_wallet when status is offline ([#3639](https://github.com/tari-project/tari/issues/3639)) ([ca5f0ee](https://github.com/tari-project/tari/commit/ca5f0ee70569fe78c19ddae77078ef2da9bfc142))
* custom_base_node in config ([#3651](https://github.com/tari-project/tari/issues/3651)) ([2c677b8](https://github.com/tari-project/tari/commit/2c677b8ec0b27618335b7488d6a0e29f37478adc))
* improve wallet recovery and scanning handling of reorgs ([#3655](https://github.com/tari-project/tari/issues/3655)) ([fe9033b](https://github.com/tari-project/tari/commit/fe9033b56704602cf22f6d28c03e73de97482f8e))
* tari launchpad ([#3671](https://github.com/tari-project/tari/issues/3671)) ([5dd9e1c](https://github.com/tari-project/tari/commit/5dd9e1ce3664550dbb682a150ac83eb6d143eafa))


### Bug Fixes

* edge cases causing bans during header/block sync ([#3661](https://github.com/tari-project/tari/issues/3661)) ([95af1cf](https://github.com/tari-project/tari/commit/95af1cfa5e56d8fa19f8a5bc1135cef2186b542c))
* end stale outbound queue immediately on disconnect, retry outbound messages ([#3664](https://github.com/tari-project/tari/issues/3664)) ([576a00c](https://github.com/tari-project/tari/commit/576a00caab30f2da5aea9fab2dcc7373a827ec2d))
* return correct index for include_pruned_utxos = false ([#3663](https://github.com/tari-project/tari/issues/3663)) ([80854b2](https://github.com/tari-project/tari/commit/80854b2322bd8a321d3e8f0c838f1b92e1e7a34e))

## [0.22.0](https://github.com/tari-project/tari/compare/v0.21.2...v0.22.0) (2021-12-07)


### ⚠ BREAKING CHANGES

Base node users should delete their node databases and resync

* **consensus:** add tari script byte size limit check to validation (#3640)
* **pruned mode:** prune inputs, allow horizon sync resume and other fixes (#3521)
* sending one-sided transactions in wallet_ffi (#3634)
* multiple monerod addresses in tari merge mining proxy (#3628)
* separate peer seeds to common.network (#3635)
* console wallet grpc_console_wallet_addresss config (#3619)
* add tcp bypass settings for tor in wallet_ffi (#3615)
* expose reason for transaction cancellation for callback in wallet_ffi (#3601)

### Features

* add ban peers metric ([#3605](https://github.com/tari-project/tari/issues/3605)) ([65157b0](https://github.com/tari-project/tari/commit/65157b00237a7cd6b3b68d84f958ed33da3a7297))
* add bulletproof rewind profiling ([#3618](https://github.com/tari-project/tari/issues/3618)) ([5790a9d](https://github.com/tari-project/tari/commit/5790a9d776c954efd0dcc603839c91cba5907c69))
* add page for detailed mempool in explorer ([#3613](https://github.com/tari-project/tari/issues/3613)) ([970f811](https://github.com/tari-project/tari/commit/970f8113c495688aee47a3bce1eaebe067547c52))
* add tcp bypass settings for tor in wallet_ffi ([#3615](https://github.com/tari-project/tari/issues/3615)) ([1003f91](https://github.com/tari-project/tari/commit/1003f918c5f7b46a94cb07620b82afc411917a05))
* bad block list for invalid blocks after sync ([#3637](https://github.com/tari-project/tari/issues/3637)) ([5969723](https://github.com/tari-project/tari/commit/5969723ffd3a3315c3af5d5d235f7ed550ef23a8))
* **consensus:** add tari script byte size limit check to validation ([#3640](https://github.com/tari-project/tari/issues/3640)) ([53a5174](https://github.com/tari-project/tari/commit/53a517438cef23d1ae2960a8d8e46d9ea993a276))
* display network for console wallet ([#3611](https://github.com/tari-project/tari/issues/3611)) ([7432c62](https://github.com/tari-project/tari/commit/7432c628e5f9cc4d0806a1327da92188f450f750))
* expose reason for transaction cancellation for callback in wallet_ffi ([#3601](https://github.com/tari-project/tari/issues/3601)) ([3b3da21](https://github.com/tari-project/tari/commit/3b3da21830fc098b8038b30b1d947e98f9198ede))
* implement dht pooled db connection ([#3596](https://github.com/tari-project/tari/issues/3596)) ([2ac0757](https://github.com/tari-project/tari/commit/2ac07577a4c0d0f2454484f625285a07b2cd0b98))
* improve wallet responsiveness ([#3625](https://github.com/tari-project/tari/issues/3625)) ([73d862f](https://github.com/tari-project/tari/commit/73d862fb4380f606af27101374f94bad53c65dc5))
* language detection for mnemonic seed words ([#3590](https://github.com/tari-project/tari/issues/3590)) ([57f51bc](https://github.com/tari-project/tari/commit/57f51bc8fd23e8380307d210bdc247cf570bc083))
* only trigger UTXO scanning when a new block event is received ([#3620](https://github.com/tari-project/tari/issues/3620)) ([df1be7e](https://github.com/tari-project/tari/commit/df1be7e4249d6e3e0701c837bedbdc2ad6c9ff65))
* prevent banning of connected base node in wallet ([#3642](https://github.com/tari-project/tari/issues/3642)) ([363b254](https://github.com/tari-project/tari/commit/363b254cac7ac19f5547a986b46af53458788a0f))
* removed transaction validation redundant events ([#3630](https://github.com/tari-project/tari/issues/3630)) ([c3dbdc9](https://github.com/tari-project/tari/commit/c3dbdc9726d647ebf1f8fe5a7e50743b12576093))
* sending one-sided transactions in wallet_ffi ([#3634](https://github.com/tari-project/tari/issues/3634)) ([e501aa0](https://github.com/tari-project/tari/commit/e501aa09baf21cba6dbed940fbdf4432399cf2cc))
* standardize output hash for unblinded output, transaction output and transaction input ([#3592](https://github.com/tari-project/tari/issues/3592)) ([2ba437b](https://github.com/tari-project/tari/commit/2ba437b4a7eed2022a7555bb72a8838eb2e608a2))
* track ping failures and disconnect ([#3597](https://github.com/tari-project/tari/issues/3597)) ([91fe921](https://github.com/tari-project/tari/commit/91fe921092991df59f65fbe4f448fba85b42e30b))
* use CipherSeed wallet birthday for recovery start point ([#3602](https://github.com/tari-project/tari/issues/3602)) ([befa621](https://github.com/tari-project/tari/commit/befa6215741c37c3c40f7088cdccb4221750a033))


### Bug Fixes

* allow bullet proof value only rewinding in atomic swaps ([#3586](https://github.com/tari-project/tari/issues/3586)) ([889796a](https://github.com/tari-project/tari/commit/889796a45875d72c4a2bc670b96846d22e359fe1))
* allow bullet proof value only rewinding off one-sided transaction ([#3587](https://github.com/tari-project/tari/issues/3587)) ([f32a38f](https://github.com/tari-project/tari/commit/f32a38f409bb342e0ab507af5336abe60eaca2a8))
* be more permissive of responses for the incorrect request_id ([#3588](https://github.com/tari-project/tari/issues/3588)) ([c0d625c](https://github.com/tari-project/tari/commit/c0d625c1630da1b1b25414ecdc99bd78eccf8bba))
* console wallet grpc_console_wallet_addresss config ([#3619](https://github.com/tari-project/tari/issues/3619)) ([b09acd1](https://github.com/tari-project/tari/commit/b09acd1442ff6d0ff58530df0698eaa0934a2b61))
* get-peer command works with public key again ([#3636](https://github.com/tari-project/tari/issues/3636)) ([2e1500b](https://github.com/tari-project/tari/commit/2e1500b857ab9cc5d08b8d394de09c2400686f5f))
* improve handling of old base nodes and reorgs in wallet recovery ([#3608](https://github.com/tari-project/tari/issues/3608)) ([bb94ea2](https://github.com/tari-project/tari/commit/bb94ea23ad72d7bddac9a105b5f254c91f2a0386))
* minor improvements to available neighbouring peer search ([#3598](https://github.com/tari-project/tari/issues/3598)) ([e59d194](https://github.com/tari-project/tari/commit/e59d194a213370bd316f4330267cf8a72e1adee1))
* multiple monerod addresses in tari merge mining proxy ([#3628](https://github.com/tari-project/tari/issues/3628)) ([ddb9268](https://github.com/tari-project/tari/commit/ddb926872e97070cf49314720509d6f46c2b260c))
* **pruned mode:** prune inputs, allow horizon sync resume and other fixes ([#3521](https://github.com/tari-project/tari/issues/3521)) ([a4341a0](https://github.com/tari-project/tari/commit/a4341a03afedd9df9a29cd09219b2ed9b5cf7a5a))
* remove delay from last request latency call ([eb8b815](https://github.com/tari-project/tari/commit/eb8b8152ecc4cd9ccf49a7fe23fe0e2c77ff2c63))
* remove delay from last request latency call ([#3579](https://github.com/tari-project/tari/issues/3579)) ([c82a8ca](https://github.com/tari-project/tari/commit/c82a8ca3de531d2994031472cff88025e229b884))
* seed word parsing ([#3607](https://github.com/tari-project/tari/issues/3607)) ([fff45db](https://github.com/tari-project/tari/commit/fff45db4bd1a6fa436ad3525e96ae08f26a856e8))
* separate peer seeds to common.network ([#3635](https://github.com/tari-project/tari/issues/3635)) ([326579b](https://github.com/tari-project/tari/commit/326579bf1d933b93f421a5876221a281b0f6e178))
* update daily test start times and seed phrase ([#3584](https://github.com/tari-project/tari/issues/3584)) ([8e271d7](https://github.com/tari-project/tari/commit/8e271d769b7fc540bd78e326f0e0e8155e9de88f))
* use json 5 for tor identity (regression) ([#3624](https://github.com/tari-project/tari/issues/3624)) ([7d49fa4](https://github.com/tari-project/tari/commit/7d49fa4c092f5d7e0a373f3f0c91d9007534e575))

### [0.21.2](https://github.com/tari-project/tari/compare/v0.21.1...v0.21.2) (2021-11-19)

### Features

* add atomic swap refund transaction handling ([#3573](https://github.com/tari-project/tari/issues/3573)) ([337bc6f](https://github.com/tari-project/tari/commit/337bc6f1b11abc0f53cdc3a82a0aa5110e1fe856))
* improve wallet connectivity status for console wallet ([#3577](https://github.com/tari-project/tari/issues/3577)) ([e191e27](https://github.com/tari-project/tari/commit/e191e27ed79aff5cfe4d76effe77473a03eb31f6))

### [0.21.1](https://github.com/tari-project/tari/compare/v0.21.0...v0.21.1) (2021-11-17)


### Features

* add atomic swap htlc sending and claiming ([#3552](https://github.com/tari-project/tari/issues/3552)) ([a185506](https://github.com/tari-project/tari/commit/a1855065e0f2aaabbb6d7e508f71d6d0eaf6acd5))
* add error codes to LibWallet for CipherSeed errors ([#3578](https://github.com/tari-project/tari/issues/3578)) ([2913804](https://github.com/tari-project/tari/commit/291380457ba28c6208d2d1ac97757e8cfa8df85c))
* add support for MultiAddr in RPC config ([#3557](https://github.com/tari-project/tari/issues/3557)) ([9f8e289](https://github.com/tari-project/tari/commit/9f8e2899922c0eec9167ed4f49c5d4c161330221))
* get fee for transactions for stratum transcoder ([#3571](https://github.com/tari-project/tari/issues/3571)) ([ccf1da0](https://github.com/tari-project/tari/commit/ccf1da02dcbf99fe1872deec73f424b4328c70e0))
* implement multiple read single write for sqlite ([#3568](https://github.com/tari-project/tari/issues/3568)) ([8d22164](https://github.com/tari-project/tari/commit/8d22164ca10a4493fe73f66d13edf9ddd57cc6d1))
* implement prometheus metrics for base node ([#3563](https://github.com/tari-project/tari/issues/3563)) ([433bc46](https://github.com/tari-project/tari/commit/433bc46e3d5cd488ec0f29fef6059594cf0cf3e3))
* one-click installer - cli edition ([#3534](https://github.com/tari-project/tari/issues/3534)) ([ec67798](https://github.com/tari-project/tari/commit/ec677987a712c934168040da07f31fc744f66f71))
* trigger time lock balance update when block received ([#3567](https://github.com/tari-project/tari/issues/3567)) ([11b8afa](https://github.com/tari-project/tari/commit/11b8afa31abe7e64ff366f8e83e478b017a86da5))
* **wallet:** import utxo’s as EncumberedToBeReceived rather than Unspent ([#3575](https://github.com/tari-project/tari/issues/3575)) ([c286d40](https://github.com/tari-project/tari/commit/c286d408f5419620a63783c1ae9fe4d9f5cd68d2))


### Bug Fixes

* avoid implicit using of the time crate ([#3562](https://github.com/tari-project/tari/issues/3562)) ([23e8398](https://github.com/tari-project/tari/commit/23e83988cb8fe99babd0a96686602added75011a))
* stop leak of value of recovered output ([#3558](https://github.com/tari-project/tari/issues/3558)) ([e0f2187](https://github.com/tari-project/tari/commit/e0f21876278702aa43096b04aa9e701f0942be67))
* use time crate instead of chrono ([#3527](https://github.com/tari-project/tari/issues/3527)) ([d211031](https://github.com/tari-project/tari/commit/d211031cfa44ad498706db84e8a919b9babaf422))

## [0.21.0](https://github.com/tari-project/tari/compare/v0.13.0...v0.21.0) (2021-11-09)


### ⚠ BREAKING CHANGES

* remove outdated wallet_ffi balance methods (#3528)
* **rpc:** read from substream while streaming to check for interruptions (#3548)

### Features

* add ffi get mnemonic wordlist ([#3538](https://github.com/tari-project/tari/issues/3538)) ([d8e0ced](https://github.com/tari-project/tari/commit/d8e0cedc19ee008a8dd937347d7e2fc5e7fc4c3f))
* optimize transaction validation for wallet ([#3537](https://github.com/tari-project/tari/issues/3537)) ([9064b83](https://github.com/tari-project/tari/commit/9064b830c04000683aecf7b2972ffeabe5d90f08))


### Bug Fixes

* add check for old db encryption and provide warning ([#3549](https://github.com/tari-project/tari/issues/3549)) ([69bbbdf](https://github.com/tari-project/tari/commit/69bbbdfd87fae56d31bcd342fe4dc5c84086402e))
* add decision step between header sync and pruned/archival ([#3546](https://github.com/tari-project/tari/issues/3546)) ([23e868a](https://github.com/tari-project/tari/commit/23e868a8a4d2d8b673e4bd3df9fb9f4d33d191d9))
* check for previously cancelled completed txn before accepting a repeat message ([#3542](https://github.com/tari-project/tari/issues/3542)) ([911b83b](https://github.com/tari-project/tari/commit/911b83b675816cd41b4e40e0f001bca6f7037369))
* prevent race condition between block propagation and sync ([#3536](https://github.com/tari-project/tari/issues/3536)) ([6bbb654](https://github.com/tari-project/tari/commit/6bbb65453ed5d8969e0e659fd855d5183262c6d6))
* remove dns resolver config from cucumber tests, use default ([#3547](https://github.com/tari-project/tari/issues/3547)) ([e17ee64](https://github.com/tari-project/tari/commit/e17ee645add6c3030d1198d8efe96149fffbb7b6))
* **rpc:** read from substream while streaming to check for interruptions ([#3548](https://github.com/tari-project/tari/issues/3548)) ([9194501](https://github.com/tari-project/tari/commit/919450186f70f3c00ade937a76288ce00ef2175c))
* update the seed words used in the Daily tests ([#3545](https://github.com/tari-project/tari/issues/3545)) ([7696840](https://github.com/tari-project/tari/commit/76968400fbb1560d11f3beeecb6d1bb5ba60433b))
* use tcp tls backend for peer seed DNS resolution ([#3544](https://github.com/tari-project/tari/issues/3544)) ([5b38909](https://github.com/tari-project/tari/commit/5b389098aa0aab9dd723213a29aeebe22e4d9bb6))


* remove outdated wallet_ffi balance methods ([#3528](https://github.com/tari-project/tari/issues/3528)) ([413757b](https://github.com/tari-project/tari/commit/413757bcea5474524b18a860a95df255cbe95d33))

## [0.13.0](https://github.com/tari-project/tari/compare/v0.12.0...v0.13.0) (2021-11-04)


### ⚠ BREAKING CHANGES

* implement new CipherSeed and upgrade encryption KDF (#3505)

### Features

* add a Rejected status to TransactionStatus ([#3512](https://github.com/tari-project/tari/issues/3512)) ([c65a01c](https://github.com/tari-project/tari/commit/c65a01c33f20b79f07227daeb91ccbef5b804b18))
* add caching and clippy annotations to CI ([#3518](https://github.com/tari-project/tari/issues/3518)) ([beacb9e](https://github.com/tari-project/tari/commit/beacb9e652fdb70ff7164ebcc5f496759c26a903))
* implement new CipherSeed and upgrade encryption KDF ([#3505](https://github.com/tari-project/tari/issues/3505)) ([ef4f84f](https://github.com/tari-project/tari/commit/ef4f84ff97dd9543669a8b4a37b20d718bd8d18b))


### Bug Fixes

* edge case fix for integer pair iter ([#3508](https://github.com/tari-project/tari/issues/3508)) ([097e3e2](https://github.com/tari-project/tari/commit/097e3e2c5b3b4fee305c0d279177e1231b82bf1c))
* header sync must allow transition to archival/pruned if tip is behind ([#3520](https://github.com/tari-project/tari/issues/3520)) ([e028386](https://github.com/tari-project/tari/commit/e0283867cf7e0c3848dc48b67fee8aa2645ac67c))

## [0.12.0](https://github.com/tari-project/tari/compare/v0.11.0...v0.12.0) (2021-10-29)


### ⚠ BREAKING CHANGES

* **wallet_ffi:** add get_balance callback to wallet ffi (#3475)
* apps should not depend on other app configs (#3469)

### Features

* add decay_params method ([#3454](https://github.com/tari-project/tari/issues/3454)) ([a027f32](https://github.com/tari-project/tari/commit/a027f32edb2910528f65b500f032b143a487dad2))
* add sql query to obtain balance ([#3446](https://github.com/tari-project/tari/issues/3446)) ([e23ceec](https://github.com/tari-project/tari/commit/e23ceecfa441f6739412dafc02e1d5fcc95ff9ab))
* apps should not depend on other app configs ([#3469](https://github.com/tari-project/tari/issues/3469)) ([b33e8b5](https://github.com/tari-project/tari/commit/b33e8b564732a41f4216f38f4c5f92c459a0c623))
* improve logging for tari_mining_node ([#3449](https://github.com/tari-project/tari/issues/3449)) ([db9eb96](https://github.com/tari-project/tari/commit/db9eb9641836f6bf3e878a3065c08661a4c57254))
* optimize get transactions query ([#3496](https://github.com/tari-project/tari/issues/3496)) ([e651a60](https://github.com/tari-project/tari/commit/e651a60f0f18289968fd38dcb382b4d804d0cd2f))
* optimize pending transactions inbound query ([#3500](https://github.com/tari-project/tari/issues/3500)) ([4ea02e7](https://github.com/tari-project/tari/commit/4ea02e7a04d411748f45a8b35b863d2ba2cc3111))
* revalidate all outputs ([#3471](https://github.com/tari-project/tari/issues/3471)) ([9bd4760](https://github.com/tari-project/tari/commit/9bd476099b18cf3d10a11ec789cd1450c5d5f011))
* tx weight takes tariscript and output features into account [igor] ([#3411](https://github.com/tari-project/tari/issues/3411)) ([5bef3fd](https://github.com/tari-project/tari/commit/5bef3fdf6c3771620b5286605faeb83f9b2152e7))
* **wallet_ffi:** add get_balance callback to wallet ffi ([#3475](https://github.com/tari-project/tari/issues/3475)) ([930860d](https://github.com/tari-project/tari/commit/930860dfc0386f9eb8e578501c2c0e0477c4a638))


### Bug Fixes

* add details to UnknownError ([#3429](https://github.com/tari-project/tari/issues/3429)) ([dddc18f](https://github.com/tari-project/tari/commit/dddc18fb4d24b4b8ff0069594a54eb699d560e56))
* add display_currency_decimal method ([#3445](https://github.com/tari-project/tari/issues/3445)) ([1f52ffc](https://github.com/tari-project/tari/commit/1f52ffc0836699872e1f8266bd5821d0d9805eba))
* add sanity checks to prepare_new_block ([#3448](https://github.com/tari-project/tari/issues/3448)) ([76bc1f0](https://github.com/tari-project/tari/commit/76bc1f0177098fdf1e6af5ae44f4972935d5a221))
* ban peer that advertises higher PoW than able to provide ([#3478](https://github.com/tari-project/tari/issues/3478)) ([c04fca5](https://github.com/tari-project/tari/commit/c04fca5a4c027ae7331b4d1637a7d73c4013ef0f))
* check SAF message inflight and check stored_at is in past ([#3444](https://github.com/tari-project/tari/issues/3444)) ([fbf8eb8](https://github.com/tari-project/tari/commit/fbf8eb83353392b977b34bf3d1870ca25320414e))
* correct panic in tracing for comms ([#3499](https://github.com/tari-project/tari/issues/3499)) ([af15fcc](https://github.com/tari-project/tari/commit/af15fcc2bb863cc4d1ba4a4951456c64aba91a1c))
* **dht:** discard encrypted message with no destination ([#3472](https://github.com/tari-project/tari/issues/3472)) ([6ca3424](https://github.com/tari-project/tari/commit/6ca3424de306235088d598f741dcb7952efc73f8))
* ensure that accumulated orphan chain data is committed before header validation ([#3462](https://github.com/tari-project/tari/issues/3462)) ([80f7c78](https://github.com/tari-project/tari/commit/80f7c78b296a48eda3d3e69d266396482679f35a))
* fix config file whitespace issue when auto generated in windows ([#3491](https://github.com/tari-project/tari/issues/3491)) ([996c047](https://github.com/tari-project/tari/commit/996c0476105665bb32a3f2b13417624c808e8e49))
* fix confusing names in get_balance functions ([#3447](https://github.com/tari-project/tari/issues/3447)) ([6cd9228](https://github.com/tari-project/tari/commit/6cd9228d61a4b827c4062267074d40b1908773a6))
* fix flakey rust tests ([#3435](https://github.com/tari-project/tari/issues/3435)) ([7384201](https://github.com/tari-project/tari/commit/73842016db9cfa4cc5abaa3984a5ff3d9f90d7cd))
* fix recovery test reporting message ([#3479](https://github.com/tari-project/tari/issues/3479)) ([335b626](https://github.com/tari-project/tari/commit/335b62604b577ea7ef19b4b9d637993a0732e559))
* improve responsiveness of wallet base node switching ([#3488](https://github.com/tari-project/tari/issues/3488)) ([762cb9a](https://github.com/tari-project/tari/commit/762cb9abe5a20c798d72636c83e6e844fc5629be))
* improve test Wallet should display transactions made ([#3501](https://github.com/tari-project/tari/issues/3501)) ([6b3bac8](https://github.com/tari-project/tari/commit/6b3bac8daaddc01cfbf7208b999ae63d4af67ca9))
* prevent tari_mining_node from being able to start without a valid address for pool mining ([#3440](https://github.com/tari-project/tari/issues/3440)) ([92dee77](https://github.com/tari-project/tari/commit/92dee77feccc79b9c76bfb98d4cba64027ee3799))
* remove consensus breaking change in transaction input ([#3474](https://github.com/tari-project/tari/issues/3474)) ([d1b3523](https://github.com/tari-project/tari/commit/d1b3523d981b7ff797ee205d4e349b5116bbd06f))
* remove is_synced check for transaction validation ([#3459](https://github.com/tari-project/tari/issues/3459)) ([53989f4](https://github.com/tari-project/tari/commit/53989f40b0ab03a9a894f3489452f94efae94bc1))
* remove unbounded vec allocations from base node grpc/p2p messaging ([#3467](https://github.com/tari-project/tari/issues/3467)) ([5d7fb20](https://github.com/tari-project/tari/commit/5d7fb207c9994ea7f0cd6a0d7c05786d8da60792))
* remove unnecessary wallet dependency ([#3438](https://github.com/tari-project/tari/issues/3438)) ([07c2c69](https://github.com/tari-project/tari/commit/07c2c693c7ee155deafd94171a8a346d7c3706ba))
* sha256sum isn't available on all *nix platforms ([#3466](https://github.com/tari-project/tari/issues/3466)) ([6f61582](https://github.com/tari-project/tari/commit/6f6158231eac4b4aefec7499d1a1a551a4350911))
* typo in console wallet ([#3465](https://github.com/tari-project/tari/issues/3465)) ([401aff9](https://github.com/tari-project/tari/commit/401aff9f89f4064dfbe19845730b3530353980b0))
* u64->i64->u64 conversion; chain split height as u64 ([#3442](https://github.com/tari-project/tari/issues/3442)) ([43b2033](https://github.com/tari-project/tari/commit/43b20334151b2872b0969bf3fd56e7c5c2af62bd))
* upgrade rustyline dependencies ([#3476](https://github.com/tari-project/tari/issues/3476)) ([a05ac5e](https://github.com/tari-project/tari/commit/a05ac5e1924987d96e217188bea00a809f5cf57f))
* validate dht header before dedup cache ([#3468](https://github.com/tari-project/tari/issues/3468)) ([81f01d2](https://github.com/tari-project/tari/commit/81f01d228cc425fb859fd07e08dfb34f03e1bd22))

## [0.11.0](https://github.com/tari-project/tari/compare/v0.10.1...v0.11.0) (2021-10-08)


### ⚠ BREAKING CHANGES

* new transaction and output validation protocol (#3421)

### Features

* allow tor proxy to be bypassed for outbound tcp connections ([#3424](https://github.com/tari-project/tari/issues/3424)) ([6a5982e](https://github.com/tari-project/tari/commit/6a5982e2814fe4bd3e4d33f5d4770db2bb28d7e2))
* new transaction and output validation protocol ([#3421](https://github.com/tari-project/tari/issues/3421)) ([6578d1e](https://github.com/tari-project/tari/commit/6578d1eb885578761803b6278123ad154c677d53)), closes [#3191](https://github.com/tari-project/tari/issues/3191) [#3352](https://github.com/tari-project/tari/issues/3352) [#3383](https://github.com/tari-project/tari/issues/3383) [#3391](https://github.com/tari-project/tari/issues/3391) [#3394](https://github.com/tari-project/tari/issues/3394) [#3400](https://github.com/tari-project/tari/issues/3400) [#3417](https://github.com/tari-project/tari/issues/3417)
* update coinbase handling for new tx and output validation ([#3383](https://github.com/tari-project/tari/issues/3383)) ([8b546c9](https://github.com/tari-project/tari/commit/8b546c998c28ca5ca049ed7e446e0507546d02c8))


### Bug Fixes

* allow env override of mining node pool settings ([#3428](https://github.com/tari-project/tari/issues/3428)) ([423dbe1](https://github.com/tari-project/tari/commit/423dbe151344024075ca23731370ae988261eb1f))
* auto update cucumber tests, reduced timeout ([#3418](https://github.com/tari-project/tari/issues/3418)) ([ce17627](https://github.com/tari-project/tari/commit/ce17627ab0a6a6e4cbc3ea8d0e3532256f22d81a))
* don't display an error when there is no message to be read in tari_mining_node ([#3409](https://github.com/tari-project/tari/issues/3409)) ([eb4b560](https://github.com/tari-project/tari/commit/eb4b560bfc18e76ff31c39dcf7b55d42c53f5b0e))
* handle recovering a duplicate output ([#3426](https://github.com/tari-project/tari/issues/3426)) ([f9c9201](https://github.com/tari-project/tari/commit/f9c9201db0886ba2c9643b047f240ceec42bfc29))
* network switching ([#3413](https://github.com/tari-project/tari/issues/3413)) ([9a369a0](https://github.com/tari-project/tari/commit/9a369a024558f217edcd0fd220e788522fea4760))
* only allow one session per peer for block/header sync ([#3402](https://github.com/tari-project/tari/issues/3402)) ([06da165](https://github.com/tari-project/tari/commit/06da165d498bff1983c63eed8fede776841213d0))
* reduce console wallet tui memory usage ([#3389](https://github.com/tari-project/tari/issues/3389)) ([ca1e9fd](https://github.com/tari-project/tari/commit/ca1e9fdfc267e47f15b8434deb2a7953bc7d1c8e))
* update default sha3 pool address in readme and config ([#3405](https://github.com/tari-project/tari/issues/3405)) ([dae656a](https://github.com/tari-project/tari/commit/dae656ac755c1c9a08d670c6e0f258ed725576b9))
* update message on finding a valid share in tari_mining_node ([#3408](https://github.com/tari-project/tari/issues/3408)) ([7c13fde](https://github.com/tari-project/tari/commit/7c13fde7b4d5c6c4dfd0c7d4de5d2858597ac9a9))
* updates to daily recovery test ([#3433](https://github.com/tari-project/tari/issues/3433)) ([8ac27be](https://github.com/tari-project/tari/commit/8ac27bea9a699e4b85a870bfc847bc7e38692790))
* use intermediate u64 to calculate average ([#3432](https://github.com/tari-project/tari/issues/3432)) ([ff6bc38](https://github.com/tari-project/tari/commit/ff6bc38826ea584061f7c575ab5de9a514eb4832))

### [0.10.1](https://github.com/tari-project/tari/compare/v0.10.0...v0.10.1) (2021-10-01)


### Features

* add substream count to list-connections ([#3387](https://github.com/tari-project/tari/issues/3387)) ([965cac2](https://github.com/tari-project/tari/commit/965cac279e604f8035bf356f709e2c2cfb3aaa46))
* display weight, #inputs, #outputs in wallet for txn ([#3393](https://github.com/tari-project/tari/issues/3393)) ([6d57cbd](https://github.com/tari-project/tari/commit/6d57cbda352109f5aa9dbddde53946dce6eb7467))
* get-peer supports partial node id lookup ([#3379](https://github.com/tari-project/tari/issues/3379)) ([e5af5f7](https://github.com/tari-project/tari/commit/e5af5f75512a9822e38a691cc68e96e60db52ea2))
* implement DHT protocol versioning, includes [#3243](https://github.com/tari-project/tari/issues/3243) ([#3377](https://github.com/tari-project/tari/issues/3377)) ([d676bba](https://github.com/tari-project/tari/commit/d676bba552fb08fc3645369e1c676057dc7af760))
* improve console wallet responsiveness ([#3304](https://github.com/tari-project/tari/issues/3304)) ([73017a4](https://github.com/tari-project/tari/commit/73017a4d2eb19a7c79cd2b496270c8d7f9b9182e))
* merge consensus breaking changes in [#3195](https://github.com/tari-project/tari/issues/3195) [#3193](https://github.com/tari-project/tari/issues/3193) with weatherwax compatibility ([#3372](https://github.com/tari-project/tari/issues/3372)) ([79c9c1d](https://github.com/tari-project/tari/commit/79c9c1db303180a8026c92d39190f44ac2bbc80e))


### Bug Fixes

* additional check for cancelled transactions ([#3369](https://github.com/tari-project/tari/issues/3369)) ([ac5f26e](https://github.com/tari-project/tari/commit/ac5f26e0e3dadc688ba04221b03af71d7a52c5c2))
* fix console wallet tick events endless loop edge case at shutdown ([#3380](https://github.com/tari-project/tari/issues/3380)) ([b40a98f](https://github.com/tari-project/tari/commit/b40a98f602818fbff85372882bcca0ee42f8225e))
* fix debouncer delay bug ([#3376](https://github.com/tari-project/tari/issues/3376)) ([4ac2fb2](https://github.com/tari-project/tari/commit/4ac2fb21a32b4a506f5faf371740ddec6297ae49))
* iOS linker error workaround ([#3401](https://github.com/tari-project/tari/issues/3401)) ([58105d3](https://github.com/tari-project/tari/commit/58105d3c895099e2eb9ebb4079073f4985fa3f4a))
* mempool stats reflects unconfirmed pool ([#3398](https://github.com/tari-project/tari/issues/3398)) ([596ea4a](https://github.com/tari-project/tari/commit/596ea4ad354075c63cce6691fbed0ea615aa1a3d))
* pressing b key should not clear existing base node in console wallet ([#3364](https://github.com/tari-project/tari/issues/3364)) ([e594c5f](https://github.com/tari-project/tari/commit/e594c5f0139bf90ea1eaab2b0d389a42b36c481a))
* relative paths for logs is now relative to data path instead of current execution directory ([#3365](https://github.com/tari-project/tari/issues/3365)) ([e164c2b](https://github.com/tari-project/tari/commit/e164c2bfe4fc6d43270242a86beb0c6e90b1470f))
* remove unnecessary range proof verify and fix test temp disk usage  ([#3334](https://github.com/tari-project/tari/issues/3334)) ([eeb62a6](https://github.com/tari-project/tari/commit/eeb62a6b55728e866a00dc8c911a282bc7fc4405))
* resolved feature flags for openssl vendoring ([#3287](https://github.com/tari-project/tari/issues/3287)) ([30343d4](https://github.com/tari-project/tari/commit/30343d44f0260863eb300048e4c7f7bf82ab77bd))
* wallet recovery ([#3366](https://github.com/tari-project/tari/issues/3366)) ([2fde873](https://github.com/tari-project/tari/commit/2fde873b50c6960248dc4151e3476926034f848f))

### [0.10.0](https://github.com/tari-project/tari/compare/v0.9.6...v0.10.0) (2021-09-17)


### Features

* add base installer stubs ([#3281](https://github.com/tari-project/tari/issues/3281)) ([074034b](https://github.com/tari-project/tari/commit/074034bf001689b0778fc474638b19948c24c050)), closes [#3102](https://github.com/tari-project/tari/issues/3102)
* add get-db-stats command ([#3274](https://github.com/tari-project/tari/issues/3274)) ([d785f4f](https://github.com/tari-project/tari/commit/d785f4f3bde0b6de1b85f75f8da2256efef31128))
* add logging of Monero PoW data to debug merge mining ([#3276](https://github.com/tari-project/tari/issues/3276)) ([b0bf982](https://github.com/tari-project/tari/commit/b0bf98253bc7d19741b54ea85605e5f37877b826))
* ping-peer command ([#3295](https://github.com/tari-project/tari/issues/3295)) ([a04a2a6](https://github.com/tari-project/tari/commit/a04a2a613ddef1ebfcc97099828a3046be497413))
* rpc response message chunking ([#3336](https://github.com/tari-project/tari/issues/3336)) ([496ff14](https://github.com/tari-project/tari/commit/496ff1464df68801420c242ae828251deb465b58))
* show status avx2 feature and randomx count and flags ([#3261](https://github.com/tari-project/tari/issues/3261)) ([e2d8d1f](https://github.com/tari-project/tari/commit/e2d8d1f97bfa5425c582ed409dddb6bde539514c))
* update+notifications for console wallet ([#3284](https://github.com/tari-project/tari/issues/3284)) ([faa27fc](https://github.com/tari-project/tari/commit/faa27fc8d868d42e79d368cb0caa181b8d7cd573))


### Bug Fixes

* always grow database when asked to resize ([#3313](https://github.com/tari-project/tari/issues/3313)) ([603bcb3](https://github.com/tari-project/tari/commit/603bcb3034341d0b0ba4969755b1a2f3156e851a))
* ban header sync peer if no headers provided ([#3297](https://github.com/tari-project/tari/issues/3297)) ([570e222](https://github.com/tari-project/tari/commit/570e2223b9443fd681f1c8395405e8aae8180d94))
* block sync validation ([#3236](https://github.com/tari-project/tari/issues/3236)) ([fd081c8](https://github.com/tari-project/tari/commit/fd081c8addf8bcca53f16e3b025ba4401b09d311))
* **ci:** add quotes to pr title ci ([29247c2](https://github.com/tari-project/tari/commit/29247c24fee6a66e8b74e46811432b86e341e8ba)), closes [#3254](https://github.com/tari-project/tari/issues/3254)
* dead_code lint error when base_node_feature is not set ([#3354](https://github.com/tari-project/tari/issues/3354)) ([7fa0572](https://github.com/tari-project/tari/commit/7fa0572f174c3f4a9f62fae6c2f8fe038cc6a7c3))
* dedup sql error when deleting many entries ([#3300](https://github.com/tari-project/tari/issues/3300)) ([7e58845](https://github.com/tari-project/tari/commit/7e588459250906b7e23160fa3574eac1df7a7cec))
* disable P2P transaction negotiation while recovery is in progress ([#3248](https://github.com/tari-project/tari/issues/3248)) ([844e6cf](https://github.com/tari-project/tari/commit/844e6cf747e40ee2f8f950f59ac6f2dc64478bdb))
* disconnected node was never ready ([#3312](https://github.com/tari-project/tari/issues/3312)) ([dfc6fd2](https://github.com/tari-project/tari/commit/dfc6fd28809ca669d4f9a94e44e787752f1d0371))
* fix median timestamp index ([#3349](https://github.com/tari-project/tari/issues/3349)) ([0757e9b](https://github.com/tari-project/tari/commit/0757e9b1814d1476df8d67fea5196e083cad6e42))
* fix regression in cucumber tests for wallet ffi step ([#3356](https://github.com/tari-project/tari/issues/3356)) ([481f3c9](https://github.com/tari-project/tari/commit/481f3c9af55fb2a4f105bf48fb0ddbb56f99ef83))
* handle stream read error case by explicitly closing the substream ([#3321](https://github.com/tari-project/tari/issues/3321)) ([336f4d6](https://github.com/tari-project/tari/commit/336f4d68b2753f64a92b2942651d76ae0f20517d))
* invalid forced sync peer now returns configerror ([#3350](https://github.com/tari-project/tari/issues/3350)) ([8163ef8](https://github.com/tari-project/tari/commit/8163ef8bf622fb1c8b1bbf98ff0f4b8daaa99083))
* prevent immediate run of wallet recovery on cron script ([#3260](https://github.com/tari-project/tari/issues/3260)) ([969b306](https://github.com/tari-project/tari/commit/969b3062488a9306318bd83b1960c665c8de2a6e))
* randomx memory usage ([#3301](https://github.com/tari-project/tari/issues/3301)) ([52e409d](https://github.com/tari-project/tari/commit/52e409d0abfe448eb4130cd1dbeb96fc0b75a9af)), closes [#3104](https://github.com/tari-project/tari/issues/3104) [#3103](https://github.com/tari-project/tari/issues/3103)
* reduce overly-eager connection reaping for slow connections ([#3308](https://github.com/tari-project/tari/issues/3308)) ([9a0c999](https://github.com/tari-project/tari/commit/9a0c999a6308be5c3ffbff78fe22d001b986815d))
* remove explicit panic from rpc handshake on io error ([#3341](https://github.com/tari-project/tari/issues/3341)) ([c2ebfc8](https://github.com/tari-project/tari/commit/c2ebfc8907ee25597b50acacff96f2e470dc2a04))
* remove sqlite from windows installer and scripts ([#3362](https://github.com/tari-project/tari/issues/3362)) ([b2b6912](https://github.com/tari-project/tari/commit/b2b69120966634534e660962f59fd0ea566ca8a5))
* resolved design flaw in wallet_ffi library ([#3285](https://github.com/tari-project/tari/issues/3285)) ([2e6638c](https://github.com/tari-project/tari/commit/2e6638c5612b0a4961b4e30fa6d81e500e96b0e8))
* stop MTP attack ([#3357](https://github.com/tari-project/tari/issues/3357)) ([a82638a](https://github.com/tari-project/tari/commit/a82638a2500ceb04626989957dfe99ca0534c1ca))
* update balance after pending transaction is created ([#3320](https://github.com/tari-project/tari/issues/3320)) ([47bafbf](https://github.com/tari-project/tari/commit/47bafbf13276a6fd535de371ad1ab4a7857c3fa6))
* update block explorer to use local grpc ([#3348](https://github.com/tari-project/tari/issues/3348)) ([fc1e120](https://github.com/tari-project/tari/commit/fc1e1208992243d2c54795e843f51e53ccbdf850))
* update cucumber tests for walletffi.feature ([#3275](https://github.com/tari-project/tari/issues/3275)) ([38191d3](https://github.com/tari-project/tari/commit/38191d3ec627384cde6e7896ace3e260c5260a2f))
* wait couple rounds for no pings to send an event ([#3315](https://github.com/tari-project/tari/issues/3315)) ([2dcc0ea](https://github.com/tari-project/tari/commit/2dcc0ea2b8be69b967c968ce1c5b5b3d5dc60a3d))

<a name="0.9.6"></a>
## 0.9.6 (2021-09-01)


#### Features

*   add ability to bypass rangeproof (#3265) ([055271fc](https://github.com/tari-project/tari/commit/055271fc96e034779b8eb30b9161b1173736c688))
*   allow network to be selected at application start (#3247) ([8a36fb56](https://github.com/tari-project/tari/commit/8a36fb568eef0c4ca72bd108dc388a1ef35ba505))
*   add Igor testnet (#3256) ([0f6d3b1c](https://github.com/tari-project/tari/commit/0f6d3b1c1c600c9436b08e62a57fe22744151bd4))
*   improve basenode switch from listening to lagging mode (#3255) ([9dc335f6](https://github.com/tari-project/tari/commit/9dc335f67b75baa5733bc3bf7f78fc02d9bdfdf9))
*   allow DHT to be configured to repropagate messages for a number of rounds (#3211) ([60f286b3](https://github.com/tari-project/tari/commit/60f286b3e2b16cf4ac02727f6056a4327901f7c6))
*   base_node prompt user to create id if not found (#3245) ([6391941f](https://github.com/tari-project/tari/commit/6391941f83888e8e0ab6b06bfe225bbbba1da7a3))
*   add support for forcing sync from seeds (#3228) ([d1329320](https://github.com/tari-project/tari/commit/d13293208281fd3efbba0279e2a7bf6f64052bae))
* **wallet:**  add tab for error log to the wallet (#3250) ([098f25dc](https://github.com/tari-project/tari/commit/098f25dcd28b6e92157d05bcedb8777e0f085e0d))

#### Bug Fixes

*   make logging less noisy (#3267) ([4798161b](https://github.com/tari-project/tari/commit/4798161b6bd728f3b06718d49e40ae988edc046c))
*   remove cucumber walletffi.js file that got re-included in rebase (#3271) ([77c92565](https://github.com/tari-project/tari/commit/77c92565603665c81d3b241b4f4e212a032d6631))
*   auto update continuously checks auto_update_check_interval is disabled (#3270) ([b3bff31c](https://github.com/tari-project/tari/commit/b3bff31cb5c81a0439f28f30385074c3123a157b))
*   revert mining_node default logging config (#3262) ([edc1a2b9](https://github.com/tari-project/tari/commit/edc1a2b96ceddae3d1c0a54f933ced797b63bed3))
*   off-by-one causing "no further headers to download" bug (#3264) ([3502b397](https://github.com/tari-project/tari/commit/3502b397341d66a938fe94717696f105f939772f))
*   small display bug (#3257) ([d1bb7377](https://github.com/tari-project/tari/commit/d1bb7377afe25f674df4252a47b14e50b931c55f))
*   send transactions to all connected peers (#3239) ([16f779ed](https://github.com/tari-project/tari/commit/16f779edf4a00770de23041d2b55d885d81c7fb6))
*   add periodic connection check to wallet connectivity service (#3237) ([8c7066bc](https://github.com/tari-project/tari/commit/8c7066bc48f5f0b5494626e5f1da42656e92f217))
*   fix base_node_service_config not read (#3251) ([80066887](https://github.com/tari-project/tari/commit/80066887a7dee0a4784911c1c19defa39047b320))
*   daily wallet recovery fixes (#3229) ([6970230d](https://github.com/tari-project/tari/commit/6970230d700a86d0a0a9b5fdd0f46fc712a45aba))
*   remove OpenSSL from Windows runtime (#3242) ([0048c3bc](https://github.com/tari-project/tari/commit/0048c3bcfe509b078634d32e8805e9994a18093a))
*   add status output to logs in non-interactive mode (#3244) ([6b91bb63](https://github.com/tari-project/tari/commit/6b91bb6309d68059278d85bd89518360c45a6364))
*   exit command and free up tokio thread (#3235) ([d924beb6](https://github.com/tari-project/tari/commit/d924beb6a6508bd887fa41d7e7a37d5d0b1ba62a))



<a name="0.9.5"></a>
## 0.9.5 (2021-08-23)


#### Bug Fixes

*   show warnings on console (#3225) ([3291021c](https://github.com/tari-project/tari/commit/3291021c6e63778d4fa14ca6cb10c51681d8a5f5))
*   edge-case fixes for wallet peer switching in console wallet (#3226) ([f577df8e](https://github.com/tari-project/tari/commit/f577df8e9b34c6a823cc555b0fecfa2153ddd7e0))
*   chain error caused by zero-conf transactions and reorgs (#3223) ([f0404273](https://github.com/tari-project/tari/commit/f04042732a78bf3dc98d1aee7bf5b032e398010c))
*   bug in wallet base node peer switching (#3217) ([878c317b](https://github.com/tari-project/tari/commit/878c317be9226da342cef439af2bc0024d1eb77f))
*   division by zero ([8a988e1c](https://github.com/tari-project/tari/commit/8a988e1cd5bd4c49660819494949305963d08173))
*   improve p2p RPC robustness (#3208) ([211dcfdb](https://github.com/tari-project/tari/commit/211dcfdb70eb774f9f2c3cdd080d6db7a24cb46c))
* **wallet:**  add NodeId to console wallet Who Am I tab (#3213) ([706ff5e5](https://github.com/tari-project/tari/commit/706ff5e59185f8088add19ac8654f29cc4ab1145))
* **wallet_ffi:**  fix division by zero during recovery (#3214) ([abd3d849](https://github.com/tari-project/tari/commit/abd3d84965651285c72ecbcca1c401f3e54ad28c))

#### Features

*   add `ping()` to all comms RPC clients (#3227) ([b5b62238](https://github.com/tari-project/tari/commit/b5b62238cf7512abb38803c426369ebbcc8fe540))

#### Breaking Changes

*  base nodes should delete their database and resync


<a name="0.9.4"></a>
## 0.9.4 (2021-08-17)


#### Features

*   add sync rpc client pool to wallet connectivity (#3199) ([305aeda1](https://github.com/tari-project/tari/commit/305aeda139cfc93d35f67926e1d52fae010961c4))
* **wallet:**  add network selection to wallet_ffi (#3178) ([f0f40b20](https://github.com/tari-project/tari/commit/f0f40b20bc2f60fecc26dd9b83bd5820f9212eab))

#### Bug Fixes

*   fix console wallet buffer size bug (#3200) ([b94667fd](https://github.com/tari-project/tari/commit/b94667fddda4299d1ee176b3120a991a5b6903db))
*   ensure peers are added to peer list before recovery starts (#3186) ([5f33414a](https://github.com/tari-project/tari/commit/5f33414a5d39be046f471d5b279da66ecf1e747c))
*   enforce unique commitments in utxo set (#3173) ([23a7d64c](https://github.com/tari-project/tari/commit/23a7d64c550d7689db451c1dcf9e22d723f19f75))
*   cleanup stratum config terminal output in tari_mining_node (#3181) ([6c38f226](https://github.com/tari-project/tari/commit/6c38f2266641f77b39eb1406ca7e26a21ff38151))
* **wallet:**  handle receiver cancelling an inbound transaction that is later received (#3177) ([c79e53cf](https://github.com/tari-project/tari/commit/c79e53cfc20ea404f0d1b160f2686f77d1c52698))


<a name="0.9.3"></a>
## 0.9.3 (2021-08-12)


#### Bug Fixes

*   set robust limits for busy a blockchain (#3150) ([c993780a](https://github.com/tari-project/tari/commit/c993780ad0237feba78857b6e67cfbe6e9f78b1d))
*   update handling of SAF message propagation and deletion (#3164) ([cedb4efc](https://github.com/tari-project/tari/commit/cedb4efcc1b9ef3b01e1425437f84dd62065ac90))
*   improve prune mode to remove panics (#3163) ([05f78132](https://github.com/tari-project/tari/commit/05f7813296797e2583dbb38742084bef91ebbdd4))
*   better method for getting an open port in cucumber tests ([2d9f3a60](https://github.com/tari-project/tari/commit/2d9f3a60342b6af251405ca471ed76e8f25f5b84))
*   fix utxo scan edge case when pc awakes from sleep (#3160) ([5bdc9f39](https://github.com/tari-project/tari/commit/5bdc9f398c9036542a6f9ea385587af237ea96e3))
*   ban peer when merkle roots mismatch ([39ddd337](https://github.com/tari-project/tari/commit/39ddd337cc870932328250417755f2fa6a8201c5))
*   fix search_kernel command (#3157) ([dc99898e](https://github.com/tari-project/tari/commit/dc99898e1faf87c5fa7a26313cdec1623b53d947))
*   introduce cache update cool down to console wallet (#3146) ([5de92526](https://github.com/tari-project/tari/commit/5de92526d3266ff3476088fe91a2779451bd6c39))
*   add timeout to protocol notifications + log improvements (#3143) ([77018464](https://github.com/tari-project/tari/commit/77018464f4304428f8d1b4f0f886825de66af28e))
*   fix GRPC GetTransactionInfo not found response (#3145) ([0e0bfe0f](https://github.com/tari-project/tari/commit/0e0bfe0f31b05d44540a3bfa90e28bfc07ec86a7))
*   fix cucumber transaction builder reliability (#3147) ([d4a7fdd3](https://github.com/tari-project/tari/commit/d4a7fdd3ed4b61b068f9541b24f5fb9ad5bf40b5))
* **wallet:**
  *  fix resize panic (#3149) ([33af0847](https://github.com/tari-project/tari/commit/33af084720d752c5111fbef23ff854eaabe1a7d0))
  *  in wallet block certain keys during popup (#3148) ([84542922](https://github.com/tari-project/tari/commit/84542922f98d46985047d590c237bb63bf35c03b))
  *  correctly deal with new coinbase transactions for the same height (#3151) ([564ef5a2](https://github.com/tari-project/tari/commit/564ef5a26a3056ef855f7f132582beaf2ef0e15a))

#### Features

*   wallet connectivity service (#3159) ([54e8c8e4](https://github.com/tari-project/tari/commit/54e8c8e4020bbd38fd8e563465a4ce5d95408d7a))
*   add a shared p2p rpc client session pool to reduce rpc setup time (#3152) ([778f9512](https://github.com/tari-project/tari/commit/778f951282082e7774f649b043a4e9085fb05bdd))
*   miningcore transcoder (#3003) ([ee9a225c](https://github.com/tari-project/tari/commit/ee9a225c389b43267db34f97aff537b244533844))
* **mining_node:**  mining worker name for tari_mining_node (#3185) ([48a62f98](https://github.com/tari-project/tari/commit/48a62f98db687183759551b8bcd6239021e3c0c3))



<a name="0.9.2"></a>
## 0.9.2 (2021-07-29)


#### Bug Fixes

*   update LibWallet `wallet_import_utxo` method to include valid TariScript (#3139) ([cc6de2ab](https://github.com/tari-project/tari/commit/cc6de2ab7fde419b6bf5358aeed25ea343d0539e))
*   update LibWallet recovery task event handling (#3142) ([0861d726](https://github.com/tari-project/tari/commit/0861d726a1ec8811e8042018116e5a606326f306))
*   improve reliability of get block template protocol in mm proxy (#3141) ([6afde62f](https://github.com/tari-project/tari/commit/6afde62f94be350d58b45945017fef5bc6e16338))
*   replace usage of RangeProof MR with Witness MR (#3129) ([bbfc6878](https://github.com/tari-project/tari/commit/bbfc68783082e59de71ee4fa099f851a6d2f645f))
*   fix prune mode sync (#3138) ([d0d1d614](https://github.com/tari-project/tari/commit/d0d1d614798999e511b48a15aeca0a371612df1d))
*   update transaction and block validator to use full deleted map (#3137) ([4f1509e6](https://github.com/tari-project/tari/commit/4f1509e61b98152369b1eb4e722352119e21dce2))
*   bug that causes non p2p apps to panic on startup (#3131) ([389dd748](https://github.com/tari-project/tari/commit/389dd748371282a6965d7d3dd052f4dbb8962b73))
*   console wallet now recognises wallet.network comms settings (#3121) ([162e98bf](https://github.com/tari-project/tari/commit/162e98bfe21b229f2384404a93853e3eb9823f5b))

#### Features

*   add persistent dedup cache for message hashes (#3130) ([08f2675d](https://github.com/tari-project/tari/commit/08f2675d21ff1e7fc8ad98060b897d4c9254e96e))
* **comms:**
  *  tcp-only p2p protocol listener (#3127) ([6fefd18a](https://github.com/tari-project/tari/commit/6fefd18a57c6c8efa13412291a132c7242e7b1ea))
* **wallet:**  add extra feedback to recovery monitoring callback in Wallet FFI (#3128) ([02836b09](https://github.com/tari-project/tari/commit/02836b099ebcf4261199dcf418cffb2c66bfff5d))

#### Breaking Changes

*   console wallet now recognises wallet.network comms settings (#3121) ([162e98bf](https://github.com/tari-project/tari/commit/162e98bfe21b229f2384404a93853e3eb9823f5b))



<a name="0.9.1"></a>
## 0.9.1 (2021-07-21)


#### Bug Fixes

*   accumulated block data bitmap now contains current stxo indexes (#3109) ([77b1789d](https://github.com/tari-project/tari/commit/77b1789d25b18b2a87432faab308617cd534b160))
*   fix prune mode sync bug introduced in TariScript (#3082) ([b374e7fd](https://github.com/tari-project/tari/commit/b374e7fd23b52cd14754eb320e8dbc120c72983a))
*   accumulated block data bitmap only contains current stxo indexes ([d8440437](https://github.com/tari-project/tari/commit/d84404377b7aa9142818904ab4408843c31081c3))
*   don't log tor control port password (#3110) ([12320ec8](https://github.com/tari-project/tari/commit/12320ec81e3abd3914a86ecfe9344aaa9083917e))
*   reduce UTXO batch size query limit to account for 4MB frame size (#3098) ([c4f5a875](https://github.com/tari-project/tari/commit/c4f5a8757786a3cfff09872784417f4ffa07c968))
*   update transaction status from broadcast if already minedi (#3101) ([32fe3d26](https://github.com/tari-project/tari/commit/32fe3d2651864744a73826386e3d3370e3eb30e4))
*   run wallet on windows terminal if present. (#3091) ([bd017bca](https://github.com/tari-project/tari/commit/bd017bca0f7f69d3c3c85fbc4385eedbfa37b8b4))
*   fallback to default flags if rxcache initialization fails (#3087) ([eace2ffe](https://github.com/tari-project/tari/commit/eace2ffecfcb68d6cb12fe9982e50e914d84340e))
*   update parsing of `num_mining_threads` config field (#3081) ([1f20252b](https://github.com/tari-project/tari/commit/1f20252befc04b2ccf8ea366fd90c6e47edfc7b6))
*   fix bug in wallet FFI header file (#3075) ([a835032d](https://github.com/tari-project/tari/commit/a835032d19e3e8dcca772505f68aead4154a5c1b))
*   update `Tari-common` crate feature flags to exclude git2 from lib_wallet build (#3072) ([a54d87f2](https://github.com/tari-project/tari/commit/a54d87f2c6f8820b4ec131effb84357dfb268fe4))
*   improve transaction receive protocol logic (#3067) ([60de24c9](https://github.com/tari-project/tari/commit/60de24c941418490e5f5ee50629c8e48cfcb2b45))
* **wallet:**
  *  fix UTXO scanning (#3094) ([81422f1c](https://github.com/tari-project/tari/commit/81422f1cce810017907589ff5313be13ac9d6c3f))
  *  clear the console after seeing the seed words. (#3093) ([7b1c29db](https://github.com/tari-project/tari/commit/7b1c29db51a404d35dc260c01cc67142c2048d07))
  *  fix when ESC is pressed while adding contact. (#3092) ([ffd7abfe](https://github.com/tari-project/tari/commit/ffd7abfe2e2309c3ec1a04f20265fefcaa70bef6))

#### Breaking Changes

*   accumulated block data bitmap now contains current stxo indexes (#3109) ([77b1789d](https://github.com/tari-project/tari/commit/77b1789d25b18b2a87432faab308617cd534b160))
*   fix prune mode sync bug introduced in TariScript (#3082) ([b374e7fd](https://github.com/tari-project/tari/commit/b374e7fd23b52cd14754eb320e8dbc120c72983a))
*   accumulated block data bitmap only contains current stxo indexes ([d8440437](https://github.com/tari-project/tari/commit/d84404377b7aa9142818904ab4408843c31081c3))

#### Features

*   add networking grpc calls to wallet and base node (#3100) ([17f37fb6](https://github.com/tari-project/tari/commit/17f37fb6ac47a148e55677c031f2f56a4f6f33d3))
*   add support for `/dns` multiaddrs to dns resolver (#3105) ([6d48dbe8](https://github.com/tari-project/tari/commit/6d48dbe864ed46cd325ecb79b0a339d452adfc33))
*   Add support for `/dns` multiaddrs to dns resolver ([db384c05](https://github.com/tari-project/tari/commit/db384c050ded9390919be299705a7aedcf6d718b))
*   add one-sided txns to make-it-rain (#3084) ([043f27d6](https://github.com/tari-project/tari/commit/043f27d6dc98f9831b96f4b73973fc6330dd4d96))
* **wallet:**  add contact lookup in wallet. (#3096) ([92993d7a](https://github.com/tari-project/tari/commit/92993d7ab59bd1e1d7911f6894f2dca0ef471af2))



<a name="0.9.0"></a>
## 0.9.0 (2021-07-07)


#### Bug Fixes

*   fix missing edge case in header sync (#3060) ([0f0fb856](https://github.com/tari-project/tari/commit/0f0fb856e9369d9c7e172fc59ee64d31dff4637f))
*   remove unstable impl trait from Tari comms (#3056) ([08b019f0](https://github.com/tari-project/tari/commit/08b019f03793f7677b72452e01bead7db89ffa18))
*   fix db update error (#3063) ([b95d558f](https://github.com/tari-project/tari/commit/b95d558f318d045da9e1172cb802555ae3eb5a47))
*   remove unimplemented Blake pow algo variant (#3047) ([347973e3](https://github.com/tari-project/tari/commit/347973e3e8fdd39bb74d978d14ff414c04a39212), breaks [#](https://github.com/tari-project/tari/issues/))
*   fix small issues related to #3020 (#3026) ([da1d7579](https://github.com/tari-project/tari/commit/da1d75790fcb4eb9a71b7822c3ede3d9ba598241))
*   update connectivity manager defaults (#3031) ([229830e5](https://github.com/tari-project/tari/commit/229830e595c6b3c97011547d18885e2c0a3e3f19))
*   check minimum number of headers for calc-timing (#3009) ([b3522027](https://github.com/tari-project/tari/commit/b3522027b824dd8bb50a7183397adba082fdf28e))
*   fix `Unique Constraint` bug when requesting a coinbase output at same height (#3004) ([537db06f](https://github.com/tari-project/tari/commit/537db06f33c49942d42e83fd6838f4fd405028d0))
*   cancel faux transaction when imported UTXO is invalidated (#2984) ([472c3086](https://github.com/tari-project/tari/commit/472c30865cfa5a3cc648bffe22f6ec6e7aa22572))
*   update console wallet on one sided payment import (#2983) ([f45cdc46](https://github.com/tari-project/tari/commit/f45cdc46f8485ea8978dd05edafa26d374c98fdc))
*   fix prune mode (#2952) ([f7dc3a44](https://github.com/tari-project/tari/commit/f7dc3a44d2f57102024605cc6f4c93bb326b292a))
*   fix ChainStorageError after a reorg with new block (#2915) ([7e99ea59](https://github.com/tari-project/tari/commit/7e99ea59ec11f19ba47e62729c3ee8b500d16c2e))
*   improve error messages in tari applications (#2951) ([e04c884e](https://github.com/tari-project/tari/commit/e04c884eb4c7aaf124fa5da5d80ecfc4b00817e1))
*   merge dev, update peer seeds (#2974) ([94ffd185](https://github.com/tari-project/tari/commit/94ffd185ff4ee9ce5575f28ae28e73464342b657))
*   implement cucumber tests for one-sided recovery and scanning (#2955) ([b55d99fe](https://github.com/tari-project/tari/commit/b55d99fe3b08b34485bf1a9429cfad32a3fac84f))
*   update rust nightly toolchain (#2957) ([812a1611](https://github.com/tari-project/tari/commit/812a1611a924b977a79bd5e7fe16eb986649adce))
*   update failing rust tests (#2961) ([ed17fee3](https://github.com/tari-project/tari/commit/ed17fee3e34d3985794af621ba131e066849abec))
* **wallet:**  increment wallet key manager index during recovery (#2973) ([c9fdeb3d](https://github.com/tari-project/tari/commit/c9fdeb3da90a297a75a53ddbea6823f3e6520b8d))

#### Breaking Changes

*   remove unimplemented Blake pow algo variant (#3047) ([347973e3](https://github.com/tari-project/tari/commit/347973e3e8fdd39bb74d978d14ff414c04a39212)
* **ffi:**  `wallet_create` takes seed words for recovery (#2986) ([a2c6b17d](https://github.com/tari-project/tari/commit/a2c6b17de6fd8ac14a5379b0c44d34c1e1e71e2d)

#### Features

*   bundle openssl dependency (#3038) ([7fd5c286](https://github.com/tari-project/tari/commit/7fd5c2865b4093d0c89341ee49062ebf75d5eb5c))
*   bundle sqlite dependency (#3036) ([7bd13411](https://github.com/tari-project/tari/commit/7bd1341159e8879ba9768b2268696f22b575fbe6))
*   add tari script transaction data structures (#3064) ([266b5f1c](https://github.com/tari-project/tari/commit/266b5f1cede2e23603ab1d7eab2e1b5fc577537b))
*   implement metadata comsig on txn output (#3057) ([8ecbb1f2](https://github.com/tari-project/tari/commit/8ecbb1f231da38f2e838c8acc79165b5b0a27136))
*   software auto updates for base node (#3039) ([cf33cdb5](https://github.com/tari-project/tari/commit/cf33cdb5403736f67ea71f958e3ac06413c3f8e7))
*   add zero conf tx (#3043) ([742dd9e6](https://github.com/tari-project/tari/commit/742dd9e6c9fc8c85bb6969e19489a4120d9cc9d1))
*   network separation and protocol versioning implementation (#3030) ([2c9f6999](https://github.com/tari-project/tari/commit/2c9f69991f7cfcbda113a55ceeacdf2c13d90da3))
*   add filtering of abandoned coinbase txs to console wallet (#3032) ([ae15fd9c](https://github.com/tari-project/tari/commit/ae15fd9c6203f8a6fe40be411fe3e4e590270ef7))
*   add input_mr and witness_mr to header (#3041) ([65552cbd](https://github.com/tari-project/tari/commit/65552cbd7b826e76a63ca50e53c41e8986eb9860))
*   Change script_signature type to ComSig (#3016) ([adb4a640](https://github.com/tari-project/tari/commit/adb4a64000f991df06454e86c303728af881241d))
*   update app state when base node is set by command/script mode (#3019) ([4a499564](https://github.com/tari-project/tari/commit/4a499564d59162db25693f194f00eb4bd91f0700))
*   add sender signature to txn output (#3020) ([7901b3ca](https://github.com/tari-project/tari/commit/7901b3ca2a6096e0f9148181b7a07ed16209d168))
*   display local time instead of UTC. Add new wallet commands. (#2994) ([b3760202](https://github.com/tari-project/tari/commit/b3760202992676b8874a155775472820e6a22932))
*   mininal merkle proof for monero pow data (#2996) ([ac062e57](https://github.com/tari-project/tari/commit/ac062e57903d493e09bff0ccee36660f7c088782))
*   modify gamma calculation for TariScript ([c88d789e](https://github.com/tari-project/tari/commit/c88d789e0e8ee2180279debb59f0d53e15db3b66))
*   fix birthday attack vulnerability in tari script offset (#2956) ([5174de0d](https://github.com/tari-project/tari/commit/5174de0d562b3ff444bceebeacbf3917b74dce85))
*   improve LWMA (#2960) ([db303e8c](https://github.com/tari-project/tari/commit/db303e8ca9632c6a6634e52cbfb6a79cd3e43a29))
* **ffi:**  `wallet_create` takes seed words for recovery (#2986) ([a2c6b17d](https://github.com/tari-project/tari/commit/a2c6b17de6fd8ac14a5379b0c44d34c1e1e71e2d))
* **wallet:**
  *  add maturity to transaction detail (#3042) ([9b281cec](https://github.com/tari-project/tari/commit/9b281cec339fea5cad48ca84cb5698302792373f))
  *  ensure recovery will not overwrite existing wallet (#2992) ([70c21294](https://github.com/tari-project/tari/commit/70c21294fa87da8198e8b79f8b49d61bd6bee721))
