// Copyright 2026 The Tari Project
// SPDX-License-Identifier: BSD-3-Clause

//! Regression test for `tari#6829`: concurrent callers (such as background UTXO scanning and UI preflight checks
//! overlapping an active one-sided send) must never enter two APDU exchanges at the same time or split a chunked
//! `GetScriptOffset` / `GetOneSidedMetadataSignature` sequence across unrelated instructions.
//!
//! Kept as a dedicated integration test binary because `VERIFIED` and `REGISTERED_TRANSPORT` are process-wide.

#![cfg(feature = "test_transport")]

use std::{
    collections::HashMap,
    sync::{
        Arc,
        Condvar,
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use ledger_transport::{APDUAnswer, APDUCommand};
use minotari_ledger_wallet_common::{
    codec::{CHUNK_MORE, RESPONSE_VERSION},
    common_types::{AppSW, Instruction, LedgerKeyBranch},
};
use minotari_ledger_wallet_comms::{
    accessor_methods::{
        ledger_get_dh_shared_secret,
        ledger_get_one_sided_metadata_signature,
        ledger_get_public_spend_key,
        ledger_get_script_offset,
        verify_ledger_application,
    },
    error::LedgerDeviceError,
    ledger_wallet::{EXPECTED_NAME, LedgerTransport, MIN_LEDGER_APP_VERSION, register_transport},
};
use tari_common::configuration::Network;
use tari_common_types::{
    tari_address::{TariAddress, TariAddressFeatures},
    types::{CompressedPublicKey, PrivateKey},
};
use tari_crypto::{
    keys::{PublicKey, SecretKey},
    ristretto::{RistrettoPublicKey, RistrettoSecretKey},
};
use tari_script::CheckSigSchnorrSignature;
use tari_utilities::ByteArray;

const STATUS_OK: u16 = AppSW::Ok as u16;

#[derive(Default)]
struct ChunkGate {
    chunk_zero_entered: bool,
    background_dispatched: bool,
}

/// Faithfully models the Ledger device main loop (`wallet/src/main.rs`):
/// - tracks concurrent in-flight `exchange` calls (`max_in_flight` must stay `<= 1`, matching the single-handle HID
///   invariant needed to avoid `hidapi-rs#81` device locks and frame stealing);
/// - resets `script_offset_active` and `metadata_next_chunk` whenever any other instruction arrives between chunks,
///   matching `wallet/src/main.rs`.
struct StatefulStubDevice {
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
    keys: Mutex<HashMap<Vec<u8>, RistrettoSecretKey>>,
    state: Mutex<(bool, Option<u8>)>,
    gate: (Mutex<ChunkGate>, Condvar),
    arm_metadata_gate: Mutex<bool>,
}

impl StatefulStubDevice {
    fn new() -> Self {
        Self {
            in_flight: AtomicUsize::new(0),
            max_in_flight: AtomicUsize::new(0),
            keys: Mutex::new(HashMap::new()),
            state: Mutex::new((false, None)),
            gate: (Mutex::new(ChunkGate::default()), Condvar::new()),
            arm_metadata_gate: Mutex::new(false),
        }
    }

    fn key_for(&self, key_id: &[u8]) -> RistrettoSecretKey {
        self.keys
            .lock()
            .unwrap()
            .entry(key_id.to_vec())
            .or_insert_with(|| RistrettoSecretKey::random(&mut rand::rng()))
            .clone()
    }

    fn max_concurrent_exchanges(&self) -> usize {
        self.max_in_flight.load(Ordering::SeqCst)
    }

    fn arm_gate(&self) {
        let (lock, _) = &self.gate;
        *lock.lock().unwrap() = ChunkGate::default();
        *self.arm_metadata_gate.lock().unwrap() = true;
    }

    fn wait_for_chunk_zero(&self) {
        let (lock, cvar) = &self.gate;
        let mut g = lock.lock().unwrap();
        while !g.chunk_zero_entered {
            g = cvar.wait(g).unwrap();
        }
    }

    fn notify_background_dispatched(&self) {
        let (lock, cvar) = &self.gate;
        let mut g = lock.lock().unwrap();
        g.background_dispatched = true;
        cvar.notify_all();
    }
}

struct InFlightGuard<'a>(&'a StatefulStubDevice);

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

fn reply_with_status(mut data: Vec<u8>, sw: u16) -> Result<APDUAnswer<Vec<u8>>, LedgerDeviceError> {
    data.extend_from_slice(&sw.to_be_bytes());
    APDUAnswer::from_answer(data).map_err(|e| LedgerDeviceError::TransportExchange(e.to_string()))
}

impl StatefulStubDevice {
    fn handle_script_offset(&self, command: &APDUCommand<Vec<u8>>) -> Result<APDUAnswer<Vec<u8>>, LedgerDeviceError> {
        let more = command.p2 == CHUNK_MORE;
        let mut state = self.state.lock().unwrap();
        if command.p1 == 0 {
            state.0 = true;
            drop(state);
            // Hold chunk 0 briefly so a concurrent caller would overlap `exchange` if unserialized.
            thread::sleep(Duration::from_millis(40));
            return reply_with_status(Vec::new(), STATUS_OK);
        }
        if !state.0 {
            return reply_with_status(Vec::new(), AppSW::ScriptOffsetNoSenderOffsets as u16);
        }
        if more {
            return reply_with_status(Vec::new(), STATUS_OK);
        }
        state.0 = false;
        let mut data = vec![RESPONSE_VERSION];
        data.extend_from_slice(PrivateKey::from(11u64).as_bytes());
        data.extend_from_slice(&5u64.to_le_bytes());
        reply_with_status(data, STATUS_OK)
    }

    fn handle_metadata_sig(&self, command: &APDUCommand<Vec<u8>>) -> Result<APDUAnswer<Vec<u8>>, LedgerDeviceError> {
        let more = command.p2 == CHUNK_MORE;
        if command.p1 == 0 {
            {
                let mut state = self.state.lock().unwrap();
                state.1 = Some(1);
            }
            if *self.arm_metadata_gate.lock().unwrap() {
                *self.arm_metadata_gate.lock().unwrap() = false;
                let (lock, cvar) = &self.gate;
                let mut g = lock.lock().unwrap();
                g.chunk_zero_entered = true;
                cvar.notify_all();
                let (waited, _) = cvar
                    .wait_timeout_while(g, Duration::from_millis(80), |g| !g.background_dispatched)
                    .unwrap();
                drop(waited);
            }
            return reply_with_status(Vec::new(), STATUS_OK);
        }
        {
            let mut state = self.state.lock().unwrap();
            if state.1 != Some(command.p1) {
                state.1 = None;
                return reply_with_status(Vec::new(), AppSW::WrongP1P2 as u16);
            }
            state.1 = if more { Some(command.p1.saturating_add(1)) } else { None };
        }
        if more {
            return reply_with_status(Vec::new(), STATUS_OK);
        }
        let pt = CompressedPublicKey::from_secret_key(&PrivateKey::from(3u64));
        let sc = PrivateKey::from(5u64);
        let mut data = vec![RESPONSE_VERSION];
        data.extend_from_slice(pt.as_bytes());
        data.extend_from_slice(pt.as_bytes());
        data.extend_from_slice(sc.as_bytes());
        data.extend_from_slice(sc.as_bytes());
        data.extend_from_slice(sc.as_bytes());
        reply_with_status(data, STATUS_OK)
    }
}

impl LedgerTransport for StatefulStubDevice {
    fn exchange(&self, command: &APDUCommand<Vec<u8>>) -> Result<APDUAnswer<Vec<u8>>, LedgerDeviceError> {
        let current = self.in_flight.fetch_add(1, Ordering::SeqCst).saturating_add(1);
        self.max_in_flight.fetch_max(current, Ordering::SeqCst);
        let _in_flight_guard = InFlightGuard(self);

        let instruction =
            Instruction::from_byte(command.ins).unwrap_or_else(|| panic!("unknown instruction {:#04x}", command.ins));

        // Reset multi-chunk contexts when an unrelated instruction arrives, matching `wallet/src/main.rs:306-312`.
        {
            let mut state = self.state.lock().unwrap();
            if instruction != Instruction::GetScriptOffset {
                state.0 = false;
            }
            if instruction != Instruction::GetOneSidedMetadataSignature {
                state.1 = None;
            }
        }

        match instruction {
            Instruction::GetAppName => reply_with_status(EXPECTED_NAME.as_bytes().to_vec(), STATUS_OK),
            Instruction::GetVersion => reply_with_status(MIN_LEDGER_APP_VERSION.as_bytes().to_vec(), STATUS_OK),
            Instruction::GetPublicSpendKey | Instruction::GetDHSharedSecret | Instruction::GetPublicKey => {
                let secret = self.key_for(&command.data);
                let mut data = vec![RESPONSE_VERSION];
                data.extend_from_slice(RistrettoPublicKey::from_secret_key(&secret).as_bytes());
                reply_with_status(data, STATUS_OK)
            },
            Instruction::GetScriptSchnorrSignature => {
                let secret = self.key_for(command.data.get(..24).expect("key prefix"));
                let challenge = command.data.get(24..56).expect("challenge");
                let sig = CheckSigSchnorrSignature::sign_with_nonce_and_message(
                    &secret,
                    RistrettoSecretKey::random(&mut rand::rng()),
                    challenge,
                )
                .unwrap();
                let mut data = vec![RESPONSE_VERSION];
                data.extend_from_slice(sig.get_public_nonce().as_bytes());
                data.extend_from_slice(sig.get_signature().as_bytes());
                reply_with_status(data, STATUS_OK)
            },
            Instruction::GetScriptOffset => self.handle_script_offset(command),
            Instruction::GetOneSidedMetadataSignature => self.handle_metadata_sig(command),
            other => panic!("unexpected instruction {other:?}"),
        }
    }
}

fn dual_address() -> TariAddress {
    let key = CompressedPublicKey::from_secret_key(&PrivateKey::from(7u64));
    TariAddress::new_dual_address(
        key.clone(),
        key,
        Network::Esmeralda,
        TariAddressFeatures::create_one_sided_only(),
        None,
    )
    .expect("valid dual address")
}

fn valid_preimage() -> Vec<u8> {
    let mut preimage = vec![0];
    preimage.extend_from_slice(&[0u8; 16]);
    preimage.push(0);
    preimage.extend_from_slice(&80u32.to_le_bytes());
    preimage.extend_from_slice(&[0x5a; 80]);
    preimage.extend_from_slice(&0u64.to_le_bytes());
    preimage
}

#[test]
fn concurrent_wallet_calls_serialize_exchanges_and_preserve_chunked_sessions() {
    let device = Arc::new(StatefulStubDevice::new());
    register_transport(device.clone());
    verify_ledger_application().expect("initial verification");

    // 1. Concurrent multi-chunk `GetOneSidedMetadataSignature` (send task) + background `GetDHSharedSecret` (UTXO
    //    scanner) + UI `GetPublicSpendKey`: background calls must queue behind the whole chunked sequence rather than
    //    entering `exchange` concurrently or resetting `metadata_ctx` between chunk 0 and chunk 1.
    device.arm_gate();
    let dev_send = device.clone();
    let send_handle = thread::spawn(move || {
        let addr = dual_address();
        let preimage = valid_preimage();
        let res = ledger_get_one_sided_metadata_signature(
            1,
            Network::Esmeralda,
            10_000,
            7,
            LedgerKeyBranch::OneSidedSenderOffset,
            &PrivateKey::from(9u64),
            &addr,
            &preimage,
        );
        drop(dev_send);
        res
    });

    device.wait_for_chunk_zero();
    let peer_pub = CompressedPublicKey::from_secret_key(&PrivateKey::from(13u64));
    let dev_scan = device.clone();
    let scan_handle = thread::spawn(move || {
        dev_scan.notify_background_dispatched();
        ledger_get_dh_shared_secret(1, 3, LedgerKeyBranch::Random, &peer_pub)
    });
    let ui_handle = thread::spawn(|| ledger_get_public_spend_key(1));

    let send_res = send_handle.join().expect("send thread panicked");
    let scan_res = scan_handle.join().expect("scanner thread panicked");
    let ui_res = ui_handle.join().expect("ui thread panicked");

    assert!(
        send_res.is_ok(),
        "chunked GetOneSidedMetadataSignature failed under concurrent scanner traffic: {send_res:?}"
    );
    assert!(scan_res.is_ok(), "background GetDHSharedSecret failed: {scan_res:?}");
    assert!(ui_res.is_ok(), "concurrent GetPublicSpendKey failed: {ui_res:?}");

    // 2. Concurrent multi-chunk `GetScriptOffset` + background `GetDHSharedSecret`.
    let offset_handle = thread::spawn(|| {
        let partial = PrivateKey::from(2u64);
        let derived = [PrivateKey::from(3u64)];
        ledger_get_script_offset(1, &partial, &derived, &[], 1)
    });
    thread::sleep(Duration::from_millis(10));
    let peer_pub2 = CompressedPublicKey::from_secret_key(&PrivateKey::from(17u64));
    let scan_res2 = ledger_get_dh_shared_secret(1, 4, LedgerKeyBranch::Random, &peer_pub2);
    let offset_res = offset_handle.join().expect("script offset thread panicked");

    assert!(
        offset_res.is_ok(),
        "chunked GetScriptOffset failed under concurrent scanner traffic: {offset_res:?}"
    );
    assert!(
        scan_res2.is_ok(),
        "second background GetDHSharedSecret failed: {scan_res2:?}"
    );
    assert_eq!(
        device.max_concurrent_exchanges(),
        1,
        "at most one APDU exchange may be in flight at once across threads"
    );
}
