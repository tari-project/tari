//  Copyright 2021, The Tari Project
//
//  Redistribution and use in source and binary forms, with or without modification, are permitted provided that the
//  following conditions are met:
//
//  1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following
//  disclaimer.
//
//  2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the
//  following disclaimer in the documentation and/or other materials provided with the distribution.
//
//  3. Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote
//  products derived from this software without specific prior written permission.
//
//  THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES,
//  INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
//  DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
//  SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
//  SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY,
//  WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE
//  USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
use std::{sync::Arc, time::Duration};

use chrono::Utc;
use log::*;
use minotari_node_wallet_client::BaseNodeWalletClient;
use tari_common_types::chain_metadata::ChainMetadata;
use tari_shutdown::ShutdownSignal;
use tokio::{select, sync::RwLock, time::interval};

use crate::{
    base_node_service::{
        handle::{BaseNodeEvent, BaseNodeEventSender},
        service::BaseNodeState,
    },
    connectivity_service::WalletConnectivityInterface,
};

const LOG_TARGET: &str = "wallet::base_node_service::chain_metadata_monitor";

const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(10);

pub struct BaseNodeMonitor<TWalletConnectivity> {
    state: Arc<RwLock<BaseNodeState>>,
    wallet_connectivity: TWalletConnectivity,
    event_publisher: BaseNodeEventSender,
    poll_interval: Duration,
}

impl<TWalletConnectivity> BaseNodeMonitor<TWalletConnectivity>
where TWalletConnectivity: WalletConnectivityInterface
{
    pub fn new(
        state: Arc<RwLock<BaseNodeState>>,
        wallet_connectivity: TWalletConnectivity,
        event_publisher: BaseNodeEventSender,
    ) -> Self {
        Self {
            state,
            wallet_connectivity,
            event_publisher,
            poll_interval: DEFAULT_POLL_INTERVAL,
        }
    }

    #[cfg(test)]
    fn with_poll_interval(mut self, poll_interval: Duration) -> Self {
        self.poll_interval = poll_interval;
        self
    }

    /// Monitor the base node until shutdown. This task is spawned once and never restarted, so a failed poll is
    /// logged and retried on the next tick rather than ending the task.
    pub async fn run(mut self, shutdown_signal: ShutdownSignal) {
        self.monitor_node(shutdown_signal).await;
        debug!(
            target: LOG_TARGET,
            "Wallet Base Node Service chain metadata task stopped because the shutdown signal was received"
        );
    }

    async fn monitor_node(&mut self, mut shutdown_signal: ShutdownSignal) {
        let mut interval = interval(self.poll_interval);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last_published: Option<(ChainMetadata, bool)> = None;

        loop {
            select! {
                biased;
                _ = shutdown_signal.wait() => return,
                _ = interval.tick() => {},
            }

            // Obtaining a client can wait for a base node to be selected and get_tip_info is remote I/O, so both are
            // raced against shutdown: this task holds a shutdown signal, which the wallet's shutdown drain waits for.
            let (client, tip_info) = select! {
                biased;
                _ = shutdown_signal.wait() => return,
                res = async {
                    let client = self.wallet_connectivity.obtain_base_node_wallet_rpc_client().await;
                    let tip_info = client.get_tip_info().await;
                    (client, tip_info)
                } => res,
            };
            let Some((chain_metadata, is_synced)) = (match tip_info {
                Ok(tip_info) => match tip_info.metadata {
                    Some(metadata) => Some((metadata, tip_info.is_synced)),
                    None => {
                        warn!(
                            target: LOG_TARGET,
                            "Base node did not return valid tip info, retrying on the next poll: tip info has no chain \
                             metadata"
                        );
                        None
                    },
                },
                Err(e) => {
                    warn!(
                        target: LOG_TARGET,
                        "Base node did not return valid tip info, retrying on the next poll: {e}"
                    );
                    None
                },
            }) else {
                // Mark the base node as not responding, once per outage. Clearing `last_published` makes the next good
                // response publish fresh state even if the tip and sync status have not moved.
                if last_published.take().is_some() {
                    self.update_state(BaseNodeState::default()).await;
                }
                continue;
            };

            let latency = client.get_last_request_latency().await;
            let best_block_height = chain_metadata.best_block_height();
            match latency {
                Some(latency) => {
                    debug!(
                        target: LOG_TARGET,
                        "Base node height:{best_block_height} latency: {} ms",
                        latency.as_millis()
                    );
                    trace!(
                        target: LOG_TARGET,
                        "Base node Tip: {best_block_height} ({}) Latency: {} ms",
                        if is_synced { "Synced" } else { "Syncing..." },
                        latency.as_millis()
                    );
                },
                None => {
                    debug!(target: LOG_TARGET, "Base node height:{best_block_height} latency: unknown");
                },
            }

            let now = Utc::now();
            if last_published
                .as_ref()
                .is_some_and(|(prev_meta, prev_synced)| prev_meta == &chain_metadata && *prev_synced == is_synced)
            {
                // Chain metadata and sync status are unchanged; refresh poll timestamp and latency in place without
                // emitting a duplicate BaseNodeStateChanged event.
                let mut lock = self.state.write().await;
                lock.updated = Some(now);
                lock.latency = latency;
                continue;
            }
            last_published = Some((chain_metadata.clone(), is_synced));

            self.update_state(BaseNodeState {
                chain_metadata: Some(chain_metadata),
                is_synced: Some(is_synced),
                updated: Some(now),
                latency,
            })
            .await;
        }
    }

    // returns true if a new block, otherwise false
    async fn update_state(&self, new_state: BaseNodeState) {
        let mut lock = self.state.write().await;

        *lock = new_state.clone();

        self.publish_event(BaseNodeEvent::BaseNodeStateChanged(new_state));
    }

    fn publish_event(&self, event: BaseNodeEvent) {
        let _size = self.event_publisher.send(Arc::new(event));
    }
}

#[cfg(test)]
mod test {
    use std::{sync::Arc, time::Duration};

    use anyhow::{Error, anyhow};
    use async_trait::async_trait;
    use chrono::{DateTime, Utc};
    use minotari_node_wallet_client::BaseNodeWalletClient;
    use tari_common_types::{
        chain_metadata::ChainMetadata,
        types::{CompressedCommitment, FixedHash},
    };
    use tari_shutdown::{Shutdown, ShutdownSignal};
    use tari_transaction_components::{
        rpc::models::{
            self,
            BlockHeader,
            FeePerGramStat,
            GenerateBurnOutputProofResponse,
            GetUtxosDeletedInfoResponse,
            GetUtxosMinedInfoResponse,
            SyncUtxosByBlockResponseV0,
            TipInfoResponse,
            TxQueryResponse,
            TxSubmissionResponse,
        },
        transaction_components::{Transaction, TransactionOutput},
    };
    use tokio::{
        sync::{Mutex, RwLock, broadcast, mpsc, watch},
        time::timeout,
    };

    use super::BaseNodeMonitor;
    use crate::{
        base_node_service::{handle::BaseNodeEvent, service::BaseNodeState},
        connectivity_service::{OnlineStatus, WalletConnectivityInterface},
    };

    struct PollStep {
        tip: Result<TipInfoResponse, String>,
        latency: Option<Duration>,
    }

    #[derive(Clone)]
    struct MockMonitorClient {
        steps_rx: Arc<Mutex<mpsc::UnboundedReceiver<PollStep>>>,
        last_latency: Arc<Mutex<Option<Duration>>>,
        entered_polls: Arc<watch::Sender<usize>>,
    }

    #[async_trait]
    impl BaseNodeWalletClient for MockMonitorClient {
        async fn get_address(&self) -> String {
            "http://127.0.0.1:18142".to_string()
        }

        async fn is_online(&self) -> bool {
            true
        }

        async fn get_tip_info(&self) -> Result<TipInfoResponse, Error> {
            let mut steps_rx = self.steps_rx.lock().await;
            self.entered_polls.send_modify(|n| *n = n.saturating_add(1));
            let step = steps_rx.recv().await.unwrap_or(PollStep {
                tip: Err("exhausted".to_string()),
                latency: None,
            });
            *self.last_latency.lock().await = step.latency;
            step.tip.map_err(Error::msg)
        }

        async fn get_last_request_latency(&self) -> Option<Duration> {
            *self.last_latency.lock().await
        }

        async fn get_header_by_height(&self, _height: u64) -> Result<Option<BlockHeader>, Error> {
            Err(anyhow!("unexpected call"))
        }

        async fn get_height_at_time(&self, _epoch_time: u64) -> Result<u64, Error> {
            Err(anyhow!("unexpected call"))
        }

        async fn get_utxos_by_block(&self, _header_hash: Vec<u8>) -> Result<models::GetUtxosByBlockResponse, Error> {
            Err(anyhow!("unexpected call"))
        }

        async fn sync_utxos_by_block(
            &self,
            _start_header_hash: Vec<u8>,
            _shutdown: ShutdownSignal,
        ) -> Result<mpsc::Receiver<Result<SyncUtxosByBlockResponseV0, Error>>, Error> {
            Err(anyhow!("unexpected call"))
        }

        async fn get_utxos_mined_info(
            &self,
            _hashes: Vec<Vec<u8>>,
            _version: u32,
        ) -> Result<GetUtxosMinedInfoResponse, Error> {
            Err(anyhow!("unexpected call"))
        }

        async fn fetch_utxo(&self, _hash: Vec<u8>) -> Result<Option<TransactionOutput>, Error> {
            Err(anyhow!("unexpected call"))
        }

        async fn query_deleted_utxos(
            &self,
            _hashes: Vec<Vec<u8>>,
            _must_include_header: Vec<u8>,
        ) -> Result<GetUtxosDeletedInfoResponse, Error> {
            Err(anyhow!("unexpected call"))
        }

        async fn submit_transaction(&self, _transaction: Transaction) -> Result<TxSubmissionResponse, Error> {
            Err(anyhow!("unexpected call"))
        }

        async fn transaction_query(
            &self,
            _excess_sig_nonce: Vec<u8>,
            _excess_sig_sig: Vec<u8>,
        ) -> Result<TxQueryResponse, Error> {
            Err(anyhow!("unexpected call"))
        }

        async fn get_mempool_fee_per_gram_stats(&self, _count: u64) -> Result<FeePerGramStat, Error> {
            Err(anyhow!("unexpected call"))
        }

        async fn get_burn_output_proof(
            &self,
            _commitment: &CompressedCommitment,
        ) -> Result<GenerateBurnOutputProofResponse, Error> {
            Err(anyhow!("unexpected call"))
        }
    }

    #[derive(Clone)]
    struct MockMonitorConnectivity {
        client: MockMonitorClient,
        status_rx: watch::Receiver<OnlineStatus>,
    }

    impl MockMonitorConnectivity {
        fn channel() -> (Self, mpsc::UnboundedSender<PollStep>, watch::Receiver<usize>) {
            let (steps_tx, steps_rx) = mpsc::unbounded_channel();
            let (polls_tx, polls_rx) = watch::channel(0usize);
            let client = MockMonitorClient {
                steps_rx: Arc::new(Mutex::new(steps_rx)),
                last_latency: Arc::new(Mutex::new(None)),
                entered_polls: Arc::new(polls_tx),
            };
            let (_tx, status_rx) = watch::channel(OnlineStatus::Connecting);
            (Self { client, status_rx }, steps_tx, polls_rx)
        }

        fn new(steps: Vec<PollStep>) -> Self {
            let (connectivity, steps_tx, _polls_rx) = Self::channel();
            for step in steps {
                steps_tx.send(step).expect("receiver held by connectivity");
            }
            connectivity
        }
    }

    #[async_trait]
    impl WalletConnectivityInterface for MockMonitorConnectivity {
        type BaseNodeClient = MockMonitorClient;

        async fn obtain_base_node_wallet_rpc_client(&self) -> Self::BaseNodeClient {
            self.client.clone()
        }

        async fn get_connectivity_status(&self) -> OnlineStatus {
            OnlineStatus::Connecting
        }

        fn get_connectivity_status_watch(&self) -> watch::Receiver<OnlineStatus> {
            self.status_rx.clone()
        }

        async fn get_last_request_latency(&self) -> Option<Duration> {
            self.client.get_last_request_latency().await
        }

        async fn get_address(&self) -> String {
            self.client.get_address().await
        }
    }

    async fn wait_for_poll_entry(entered_polls_rx: &mut watch::Receiver<usize>, target_poll: usize) {
        timeout(Duration::from_millis(500), async {
            while *entered_polls_rx.borrow_and_update() < target_poll {
                entered_polls_rx.changed().await.unwrap();
            }
        })
        .await
        .expect("monitor must advance to expected poll");
    }

    async fn wait_for_utc_advance(prev: DateTime<Utc>) {
        timeout(Duration::from_millis(250), async {
            while Utc::now() <= prev {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("system UTC clock must advance");
    }

    async fn recv_state_changed(
        event_rx: &mut broadcast::Receiver<Arc<BaseNodeEvent>>,
        context: &'static str,
    ) -> BaseNodeState {
        let BaseNodeEvent::BaseNodeStateChanged(state) = timeout(Duration::from_millis(500), event_rx.recv())
            .await
            .expect(context)
            .unwrap()
            .as_ref()
            .clone();
        state
    }

    #[tokio::test]
    async fn publishes_tip_when_request_latency_is_unavailable_and_when_hash_is_zero() {
        let zero_meta = ChainMetadata::new(0, FixedHash::zero(), 0, 0, 1.into(), 100).unwrap();
        let connectivity = MockMonitorConnectivity::new(vec![
            PollStep {
                tip: Ok(TipInfoResponse {
                    metadata: Some(zero_meta.clone()),
                    is_synced: false,
                }),
                latency: None,
            },
            PollStep {
                tip: Err("node offline".to_string()),
                latency: None,
            },
        ]);
        let state = Arc::new(RwLock::new(BaseNodeState::default()));
        let (event_tx, mut event_rx) = broadcast::channel(16);
        let shutdown = Shutdown::new();

        let monitor =
            BaseNodeMonitor::new(state.clone(), connectivity, event_tx).with_poll_interval(Duration::from_millis(5));
        let handle = tokio::spawn(monitor.run(shutdown.to_signal()));

        let first = recv_state_changed(
            &mut event_rx,
            "first tip update must be published even with zero hash and None latency",
        )
        .await;
        assert_eq!(first.chain_metadata, Some(zero_meta));
        assert_eq!(first.is_synced, Some(false));
        assert_eq!(first.latency, None);
        assert!(first.updated.is_some());

        let offline = recv_state_changed(&mut event_rx, "outage after zero-hash tip must publish offline state").await;
        assert_eq!(offline, BaseNodeState::default());

        shutdown.trigger();
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn publishes_sync_and_metadata_transitions_at_same_tip_and_refreshes_latency_in_place() {
        let tip_hash = FixedHash::from([0x33; FixedHash::byte_size()]);
        let meta_unpruned = ChainMetadata::new(10, tip_hash, 0, 0, 10.into(), 1_000).unwrap();
        let meta_pruned = ChainMetadata::new(10, tip_hash, 5, 0, 10.into(), 1_000).unwrap();

        let (connectivity, steps_tx, mut entered_polls_rx) = MockMonitorConnectivity::channel();
        let state = Arc::new(RwLock::new(BaseNodeState::default()));
        let (event_tx, mut event_rx) = broadcast::channel(16);
        let shutdown = Shutdown::new();

        let monitor =
            BaseNodeMonitor::new(state.clone(), connectivity, event_tx).with_poll_interval(Duration::from_millis(5));
        let handle = tokio::spawn(monitor.run(shutdown.to_signal()));

        // Poll 1: initial tip state.
        steps_tx
            .send(PollStep {
                tip: Ok(TipInfoResponse {
                    metadata: Some(meta_unpruned.clone()),
                    is_synced: false,
                }),
                latency: Some(Duration::from_millis(50)),
            })
            .unwrap();
        let ev1 = recv_state_changed(&mut event_rx, "initial state event").await;
        assert_eq!(ev1.chain_metadata, Some(meta_unpruned.clone()));
        assert_eq!(ev1.is_synced, Some(false));
        assert_eq!(ev1.latency, Some(Duration::from_millis(50)));
        let ev1_updated = ev1.updated.expect("initial state must record updated timestamp");

        // Poll 2: `is_synced` flips at the same tip hash.
        wait_for_utc_advance(ev1_updated).await;
        steps_tx
            .send(PollStep {
                tip: Ok(TipInfoResponse {
                    metadata: Some(meta_unpruned.clone()),
                    is_synced: true,
                }),
                latency: Some(Duration::from_millis(20)),
            })
            .unwrap();
        let ev2 = recv_state_changed(&mut event_rx, "is_synced transition event at same tip hash").await;
        assert_eq!(ev2.chain_metadata, Some(meta_unpruned.clone()));
        assert_eq!(ev2.is_synced, Some(true));
        assert_eq!(ev2.latency, Some(Duration::from_millis(20)));
        let ev2_updated = ev2.updated.expect("is_synced transition must record updated timestamp");
        assert!(ev2_updated > ev1_updated);

        // Poll 3: unchanged metadata and `is_synced`; pause at poll 4 entry before supplying poll 4 so poll 3's
        // in-place refresh of `latency` and `updated` can be verified without being overwritten.
        wait_for_utc_advance(ev2_updated).await;
        steps_tx
            .send(PollStep {
                tip: Ok(TipInfoResponse {
                    metadata: Some(meta_unpruned.clone()),
                    is_synced: true,
                }),
                latency: Some(Duration::from_millis(7)),
            })
            .unwrap();
        wait_for_poll_entry(&mut entered_polls_rx, 4).await;
        assert!(
            matches!(event_rx.try_recv(), Err(broadcast::error::TryRecvError::Empty)),
            "unchanged poll must not emit a duplicate BaseNodeStateChanged event"
        );
        let poll3_state = state.read().await.clone();
        assert_eq!(poll3_state.chain_metadata, Some(meta_unpruned));
        assert_eq!(poll3_state.is_synced, Some(true));
        assert_eq!(poll3_state.latency, Some(Duration::from_millis(7)));
        let poll3_updated = poll3_state
            .updated
            .expect("unchanged poll must preserve updated timestamp");
        assert!(poll3_updated > ev2_updated);

        // Poll 4: `pruned_height` changes at the same tip hash.
        wait_for_utc_advance(poll3_updated).await;
        steps_tx
            .send(PollStep {
                tip: Ok(TipInfoResponse {
                    metadata: Some(meta_pruned.clone()),
                    is_synced: true,
                }),
                latency: Some(Duration::from_millis(9)),
            })
            .unwrap();
        let ev3 = recv_state_changed(
            &mut event_rx,
            "pruned_height metadata transition event at same tip hash",
        )
        .await;
        assert!(matches!(
            event_rx.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        assert_eq!(ev3.chain_metadata, Some(meta_pruned));
        assert_eq!(ev3.is_synced, Some(true));
        assert_eq!(ev3.latency, Some(Duration::from_millis(9)));
        assert!(ev3.updated.expect("metadata transition must record updated timestamp") > poll3_updated);

        shutdown.trigger();
        handle.await.unwrap();

        let final_state = state.read().await.clone();
        assert_eq!(final_state, ev3);
    }

    #[tokio::test]
    async fn unchanged_polls_clear_stale_latency_to_none_and_republish_same_tip_after_outage() {
        let tip_hash = FixedHash::from([0x77; FixedHash::byte_size()]);
        let meta = ChainMetadata::new(42, tip_hash, 0, 0, 25.into(), 2_000).unwrap();

        let (connectivity, steps_tx, mut entered_polls_rx) = MockMonitorConnectivity::channel();
        let state = Arc::new(RwLock::new(BaseNodeState::default()));
        let (event_tx, mut event_rx) = broadcast::channel(16);
        let shutdown = Shutdown::new();

        let monitor =
            BaseNodeMonitor::new(state.clone(), connectivity, event_tx).with_poll_interval(Duration::from_millis(5));
        let handle = tokio::spawn(monitor.run(shutdown.to_signal()));

        // Poll 1: initial synced tip with measured latency.
        steps_tx
            .send(PollStep {
                tip: Ok(TipInfoResponse {
                    metadata: Some(meta.clone()),
                    is_synced: true,
                }),
                latency: Some(Duration::from_millis(25)),
            })
            .unwrap();
        let initial = recv_state_changed(&mut event_rx, "initial synced tip event").await;
        let initial_updated = initial.updated.expect("initial state must record updated timestamp");
        assert_eq!(initial.latency, Some(Duration::from_millis(25)));

        // Poll 2: unchanged tip refreshes latency to `None` (clearing stale 25 ms) and advances `updated` in place.
        wait_for_utc_advance(initial_updated).await;
        steps_tx
            .send(PollStep {
                tip: Ok(TipInfoResponse {
                    metadata: Some(meta.clone()),
                    is_synced: true,
                }),
                latency: None,
            })
            .unwrap();
        wait_for_poll_entry(&mut entered_polls_rx, 3).await;
        assert!(matches!(
            event_rx.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        let refreshed_none = state.read().await.clone();
        assert_eq!(refreshed_none.chain_metadata, Some(meta.clone()));
        assert_eq!(refreshed_none.is_synced, Some(true));
        assert_eq!(refreshed_none.latency, None);
        let refreshed_updated = refreshed_none.updated.expect("unchanged poll must update timestamp");
        assert!(refreshed_updated > initial_updated);

        // Poll 3 & Poll 4: missing-metadata outage resets state once; continued error does not emit duplicate event.
        steps_tx
            .send(PollStep {
                tip: Ok(TipInfoResponse {
                    metadata: None,
                    is_synced: true,
                }),
                latency: None,
            })
            .unwrap();
        let offline = recv_state_changed(&mut event_rx, "missing metadata must reset state").await;
        assert_eq!(offline, BaseNodeState::default());

        steps_tx
            .send(PollStep {
                tip: Err("still offline".to_string()),
                latency: None,
            })
            .unwrap();
        wait_for_poll_entry(&mut entered_polls_rx, 5).await;
        assert!(matches!(
            event_rx.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        assert_eq!(*state.read().await, BaseNodeState::default());

        // Poll 5: recovery with the exact same `(meta, is_synced)` republishes fresh state.
        wait_for_utc_advance(refreshed_updated).await;
        steps_tx
            .send(PollStep {
                tip: Ok(TipInfoResponse {
                    metadata: Some(meta.clone()),
                    is_synced: true,
                }),
                latency: Some(Duration::from_millis(11)),
            })
            .unwrap();
        let recovered = recv_state_changed(&mut event_rx, "recovery at unchanged tip must republish state").await;
        assert_eq!(recovered.chain_metadata, Some(meta));
        assert_eq!(recovered.is_synced, Some(true));
        assert_eq!(recovered.latency, Some(Duration::from_millis(11)));
        assert!(recovered.updated.expect("recovery must record updated timestamp") > refreshed_updated);

        shutdown.trigger();
        handle.await.unwrap();
        assert_eq!(*state.read().await, recovered);
    }
}
