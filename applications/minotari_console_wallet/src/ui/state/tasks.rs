// Copyright 2020. The Tari Project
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

use std::time::Duration;

use log::*;
use minotari_wallet::{
    output_manager_service::UtxoSelectionCriteria,
    transaction_service::handle::{TransactionEvent, TransactionServiceHandle},
};
use tari_common_types::{
    tari_address::TariAddress,
    types::{CompressedPublicKey, PrivateKey},
};
use tari_transaction_components::{
    MicroMinotari,
    transaction_components::{MemoField, OutputFeatures},
};
use tokio::{
    sync::{broadcast, watch},
    time::timeout,
};

use crate::ui::{
    state::{UiTransactionBurnStatus, UiTransactionSendStatus},
    ui_error::UiError,
};

const LOG_TARGET: &str = "wallet::console_wallet::tasks ";

pub async fn send_one_sided_to_stealth_address_transaction(
    address: TariAddress,
    amount: MicroMinotari,
    selection_criteria: UtxoSelectionCriteria,
    output_features: OutputFeatures,
    fee_per_gram: MicroMinotari,
    payment_id: MemoField,
    mut transaction_service_handle: TransactionServiceHandle,
    result_tx: watch::Sender<UiTransactionSendStatus>,
) {
    let _result = result_tx.send(UiTransactionSendStatus::Initiated);
    let mut event_stream = transaction_service_handle.get_event_stream();
    match transaction_service_handle
        .send_one_sided_to_stealth_address_transaction(
            address,
            amount,
            selection_criteria,
            output_features,
            fee_per_gram,
            payment_id,
        )
        .await
    {
        Err(e) => {
            let _result = result_tx.send(UiTransactionSendStatus::Error(format!(
                "Transaction abandoned: {}",
                UiError::from(e)
            )));
        },
        Ok(our_tx_id) => {
            await_send_completion_and_broadcast(our_tx_id, &mut event_stream, &result_tx, Duration::from_secs(30))
                .await;
        },
    }
}

async fn await_send_completion_and_broadcast(
    our_tx_id: tari_common_types::transaction::TxId,
    event_stream: &mut minotari_wallet::transaction_service::handle::TransactionEventReceiver,
    result_tx: &watch::Sender<UiTransactionSendStatus>,
    broadcast_wait_timeout: Duration,
) {
    // `TransactionService::send_one_sided_or_stealth` emits `TransactionCompletedImmediately(our_tx_id)` before
    // returning `Ok(our_tx_id)`. On a Ledger wallet, signing waits on physical device review, during which inbound
    // scanner/transaction events can overflow the broadcast ring buffer (`RecvError::Lagged`). Bound this wait and
    // treat lag or an already-queued broadcast/cancellation event as completion so the UI never hangs at `Initiated`.
    const COMPLETION_WAIT_TIMEOUT: Duration = Duration::from_secs(2);
    let completion_phase = timeout(COMPLETION_WAIT_TIMEOUT, async {
        loop {
            match event_stream.recv().await {
                Ok(event) => match &*event {
                    TransactionEvent::TransactionCompletedImmediately(tx_id) if our_tx_id == *tx_id => {
                        return Some(UiTransactionSendStatus::TransactionComplete);
                    },
                    TransactionEvent::TransactionBroadcast(tx_id) if our_tx_id == *tx_id => {
                        return Some(UiTransactionSendStatus::TransactionBroadcast);
                    },
                    TransactionEvent::TransactionCancelled(tx_id, reason, detail) if our_tx_id == *tx_id => {
                        return Some(UiTransactionSendStatus::TransactionRejected(format!(
                            "Transaction cancelled: {reason} ({detail}). Transaction is saved and can be retried.",
                        )));
                    },
                    _ => continue,
                },
                Err(e @ broadcast::error::RecvError::Lagged(_)) => {
                    log::warn!(
                        target: LOG_TARGET,
                        "Event broadcast channel lagged while awaiting completion of {our_tx_id} ({e:?}); \
                         continuing to broadcast wait"
                    );
                    return Some(UiTransactionSendStatus::TransactionComplete);
                },
                Err(broadcast::error::RecvError::Closed) => {
                    return None;
                },
            }
        }
    })
    .await;

    match completion_phase {
        Ok(Some(UiTransactionSendStatus::TransactionComplete)) | Err(_) => {
            let _result = result_tx.send(UiTransactionSendStatus::TransactionComplete);
        },
        Ok(Some(terminal_status)) => {
            let _result = result_tx.send(terminal_status);
            return;
        },
        Ok(None) => {
            let _result = result_tx.send(UiTransactionSendStatus::Error(
                "One-sided transaction could not be sent".to_string(),
            ));
            return;
        },
    }

    // Now wait for broadcast or rejection with a timeout
    let broadcast_result = timeout(broadcast_wait_timeout, async {
        loop {
            match event_stream.recv().await {
                Ok(event) => match &*event {
                    TransactionEvent::TransactionBroadcast(tx_id) if our_tx_id == *tx_id => {
                        return Some(UiTransactionSendStatus::TransactionBroadcast);
                    },
                    TransactionEvent::TransactionCancelled(tx_id, reason, detail) if our_tx_id == *tx_id => {
                        return Some(UiTransactionSendStatus::TransactionRejected(format!(
                            "Transaction cancelled: {reason} ({detail}). Transaction is saved and can be retried.",
                        )));
                    },
                    _ => continue,
                },
                Err(e @ broadcast::error::RecvError::Lagged(_)) => {
                    log::warn!(target: LOG_TARGET, "Error reading from event broadcast channel {e:?}");
                    continue;
                },
                Err(broadcast::error::RecvError::Closed) => {
                    return None;
                },
            }
        }
    })
    .await;

    match broadcast_result {
        Ok(Some(status)) => {
            let _result = result_tx.send(status);
        },
        Ok(None) | Err(_) => {
            // Channel closed or timeout: transaction is completed but broadcast status is unknown
            let _result = result_tx.send(UiTransactionSendStatus::TransactionBroadcast);
        },
    }
}

#[allow(clippy::too_many_lines)]
pub async fn send_burn_transaction_task(
    claim_public_key: Option<CompressedPublicKey>,
    amount: MicroMinotari,
    selection_criteria: UtxoSelectionCriteria,
    payment_id: MemoField,
    fee_per_gram: MicroMinotari,
    sidechain_deployment_key: Option<PrivateKey>,
    mut transaction_service_handle: TransactionServiceHandle,
    result_tx: watch::Sender<UiTransactionBurnStatus>,
) {
    let _result = result_tx.send(UiTransactionBurnStatus::Initiated);
    let mut event_stream = transaction_service_handle.get_event_stream();

    // ----------------------------------------------------------------------------
    // burning minotari
    // ----------------------------------------------------------------------------

    debug!(
        target: LOG_TARGET, "Burn tari - amount: {}, fee per gram: {}, payment id: {}, claim pk: {}, selection: {}",
        amount, fee_per_gram, payment_id, claim_public_key.clone().unwrap_or_default(), selection_criteria
    );
    let (burn_tx_id, _original_proof) = match transaction_service_handle
        .burn_tari(
            amount,
            selection_criteria,
            fee_per_gram,
            payment_id,
            claim_public_key,
            sidechain_deployment_key,
        )
        .await
    {
        Ok((burn_tx_id, original_proof)) => (burn_tx_id, original_proof),
        Err(e) => {
            error!(target: LOG_TARGET, "failed to burn minotari: {e:?}");
            let _result = result_tx.send(UiTransactionBurnStatus::Error(format!("burn error: {e}")));
            return;
        },
    };
    // ----------------------------------------------------------------------------
    // starting a feedback loop to wait for the answer from the transaction service
    // ----------------------------------------------------------------------------

    await_burn_completion(burn_tx_id, &mut event_stream, &result_tx).await;
}

async fn await_burn_completion(
    burn_tx_id: tari_common_types::transaction::TxId,
    event_stream: &mut minotari_wallet::transaction_service::handle::TransactionEventReceiver,
    result_tx: &watch::Sender<UiTransactionBurnStatus>,
) {
    const BURN_COMPLETION_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
    let completion = timeout(BURN_COMPLETION_WAIT_TIMEOUT, async {
        loop {
            match event_stream.recv().await {
                Ok(ref event) => {
                    let TransactionEvent::TransactionCompletedImmediately(completed_tx_id) = event.as_ref() else {
                        warn!(target: LOG_TARGET, "Encountered an unexpected event: {}", event);
                        continue;
                    };

                    if burn_tx_id != *completed_tx_id {
                        continue;
                    }

                    return true;
                },
                Err(e @ broadcast::error::RecvError::Lagged(_)) => {
                    warn!(
                        target: LOG_TARGET,
                        "Event broadcast channel lagged after burn {burn_tx_id} finalized ({e:?})"
                    );
                    return true;
                },
                Err(broadcast::error::RecvError::Closed) => {
                    return false;
                },
            }
        }
    })
    .await;

    if matches!(completion, Ok(true) | Err(_)) {
        let _result = result_tx.send(UiTransactionBurnStatus::TransactionComplete);
    }
}

#[cfg(test)]
mod test {
    use std::sync::Arc;

    use tari_common_types::transaction::TxId;

    use super::*;

    /// Regression test for `tari#6829`: while `send_one_sided_to_stealth_address_transaction` blocks waiting for
    /// user approval on a Ledger device, concurrent inbound/outbound transaction events can overflow the broadcast
    /// ring buffer after `TransactionCompletedImmediately(our_tx_id)` was emitted. Once `Ok(our_tx_id)` returns,
    /// `await_send_completion_and_broadcast` must not stay wedged at `UiTransactionSendStatus::Initiated` when
    /// `event_stream` lags past `TransactionCompletedImmediately`.
    #[tokio::test]
    async fn send_status_does_not_hang_at_initiated_when_event_stream_lags_during_ledger_review() {
        let (event_tx, mut event_rx) = broadcast::channel(2);
        let (result_tx, result_rx) = watch::channel(UiTransactionSendStatus::Initiated);
        let our_tx_id = TxId::from(42u64);

        // Emitted inside `TransactionService::send_one_sided_or_stealth` before `Ok(our_tx_id)` returns, followed by
        // background wallet activity while the Ledger review is completing, overflowing the ring buffer.
        event_tx
            .send(Arc::new(TransactionEvent::TransactionCompletedImmediately(our_tx_id)))
            .unwrap();
        event_tx
            .send(Arc::new(TransactionEvent::ReceivedTransaction(TxId::from(100u64))))
            .unwrap();
        event_tx
            .send(Arc::new(TransactionEvent::ReceivedFinalizedTransaction(TxId::from(
                101u64,
            ))))
            .unwrap();
        event_tx
            .send(Arc::new(TransactionEvent::TransactionBroadcast(our_tx_id)))
            .unwrap();

        // Keep `event_tx` open (just as the running `TransactionService` stays alive in console wallet).
        let completed = timeout(
            Duration::from_millis(300),
            await_send_completion_and_broadcast(our_tx_id, &mut event_rx, &result_tx, Duration::from_millis(100)),
        )
        .await;

        assert!(
            completed.is_ok(),
            "send task hung in an infinite loop with status stuck at {:?}",
            *result_rx.borrow()
        );
        assert!(
            matches!(&*result_rx.borrow(), UiTransactionSendStatus::TransactionBroadcast),
            "expected TransactionBroadcast, got {:?}",
            *result_rx.borrow()
        );
    }

    #[tokio::test]
    async fn burn_status_does_not_hang_at_initiated_when_event_stream_lags() {
        let (event_tx, mut event_rx) = broadcast::channel(2);
        let (result_tx, result_rx) = watch::channel(UiTransactionBurnStatus::Initiated);
        let burn_tx_id = TxId::from(77u64);

        event_tx
            .send(Arc::new(TransactionEvent::TransactionCompletedImmediately(burn_tx_id)))
            .unwrap();
        event_tx
            .send(Arc::new(TransactionEvent::ReceivedTransaction(TxId::from(200u64))))
            .unwrap();
        event_tx
            .send(Arc::new(TransactionEvent::ReceivedFinalizedTransaction(TxId::from(
                201u64,
            ))))
            .unwrap();

        let completed = timeout(
            Duration::from_millis(300),
            await_burn_completion(burn_tx_id, &mut event_rx, &result_tx),
        )
        .await;

        assert!(
            completed.is_ok(),
            "burn task hung in an infinite loop with status stuck at {:?}",
            *result_rx.borrow()
        );
        assert!(
            matches!(&*result_rx.borrow(), UiTransactionBurnStatus::TransactionComplete),
            "expected TransactionComplete, got {:?}",
            *result_rx.borrow()
        );
    }

    #[tokio::test]
    async fn send_status_reports_rejection_and_closed_channel_cleanly() {
        let (event_tx, mut event_rx) = broadcast::channel(8);
        let (result_tx, result_rx) = watch::channel(UiTransactionSendStatus::Initiated);
        let our_tx_id = TxId::from(88u64);

        event_tx
            .send(Arc::new(TransactionEvent::TransactionCompletedImmediately(our_tx_id)))
            .unwrap();
        event_tx
            .send(Arc::new(TransactionEvent::TransactionCancelled(
                our_tx_id,
                minotari_wallet::transaction_service::storage::models::TxCancellationReason::UserCancelled,
                "rejected".to_string(),
            )))
            .unwrap();

        await_send_completion_and_broadcast(our_tx_id, &mut event_rx, &result_tx, Duration::from_millis(200)).await;
        assert!(
            matches!(&*result_rx.borrow(), UiTransactionSendStatus::TransactionRejected(_)),
            "expected TransactionRejected, got {:?}",
            *result_rx.borrow()
        );

        let (closed_tx, mut closed_rx) = broadcast::channel(2);
        drop(closed_tx);
        let (closed_res_tx, closed_res_rx) = watch::channel(UiTransactionSendStatus::Initiated);
        await_send_completion_and_broadcast(
            TxId::from(89u64),
            &mut closed_rx,
            &closed_res_tx,
            Duration::from_millis(50),
        )
        .await;
        assert!(
            matches!(&*closed_res_rx.borrow(), UiTransactionSendStatus::Error(_)),
            "expected Error on closed channel, got {:?}",
            *closed_res_rx.borrow()
        );
    }
}
