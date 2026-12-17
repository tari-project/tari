// Copyright 2026 The Tari Project
// SPDX-License-Identifier: BSD-3-Clause

//! Regression test for `tari#6829`: when the Ledger screen saver / PIN lock activates (`0x5515` `SW_LOCKED_DEVICE`)
//! or the device sits on the BOLOS dashboard (`0x6e00` `SW_BAD_CLA`), accessor methods must:
//! 1. stop multi-chunk `GetScriptOffset` / `GetOneSidedMetadataSignature` immediately on chunk 0 instead of sending
//!    follow-up chunks to a locked or refusing device;
//! 2. report a clear `LedgerDeviceError::Processing` message naming the instruction and locked status rather than
//!    `Invalid value for AppSW (21781)`;
//! 3. reject non-`0x9000` replies in `ledger_get_app_name` and `ledger_get_version`;
//! 4. recover cleanly on the next call once the device unlocks, without restarting the wallet process.

#![cfg(feature = "test_transport")]

use std::{
    collections::HashMap,
    sync::{
        Arc,
        Mutex,
        atomic::{AtomicU16, AtomicUsize, Ordering},
    },
};

use ledger_transport::{APDUAnswer, APDUCommand};
use minotari_ledger_wallet_common::{
    codec::RESPONSE_VERSION,
    common_types::{AppSW, Instruction},
};
use minotari_ledger_wallet_comms::{
    accessor_methods::{
        ledger_get_app_name,
        ledger_get_script_offset,
        ledger_get_version,
        ledger_get_view_key,
        verify_ledger_application,
    },
    error::LedgerDeviceError,
    ledger_wallet::{EXPECTED_NAME, LedgerTransport, MIN_LEDGER_APP_VERSION, register_transport},
};
use tari_common_types::types::PrivateKey;
use tari_crypto::{
    keys::{PublicKey, SecretKey},
    ristretto::{RistrettoPublicKey, RistrettoSecretKey},
};
use tari_script::CheckSigSchnorrSignature;
use tari_utilities::ByteArray;

const SW_OK: u16 = AppSW::Ok as u16;
const SW_LOCKED_DEVICE: u16 = 0x5515;
const SW_BAD_CLA: u16 = 0x6e00;

struct LockableStubDevice {
    override_sw: AtomicU16,
    override_payload: Mutex<Vec<u8>>,
    calls_since_reset: AtomicUsize,
    keys: Mutex<HashMap<Vec<u8>, RistrettoSecretKey>>,
}

impl LockableStubDevice {
    fn new() -> Self {
        Self {
            override_sw: AtomicU16::new(SW_OK),
            override_payload: Mutex::new(Vec::new()),
            calls_since_reset: AtomicUsize::new(0),
            keys: Mutex::new(HashMap::new()),
        }
    }

    fn set_bolos_status(&self, sw: u16, payload: Vec<u8>) {
        *self.override_payload.lock().unwrap() = payload;
        self.override_sw.store(sw, Ordering::SeqCst);
        self.calls_since_reset.store(0, Ordering::SeqCst);
    }

    fn unlock(&self) {
        self.set_bolos_status(SW_OK, Vec::new());
    }

    fn calls(&self) -> usize {
        self.calls_since_reset.load(Ordering::SeqCst)
    }

    fn key_for(&self, key_id: &[u8]) -> RistrettoSecretKey {
        self.keys
            .lock()
            .unwrap()
            .entry(key_id.to_vec())
            .or_insert_with(|| RistrettoSecretKey::random(&mut rand::rng()))
            .clone()
    }
}

fn answer(mut data: Vec<u8>, sw: u16) -> Result<APDUAnswer<Vec<u8>>, LedgerDeviceError> {
    data.extend_from_slice(&sw.to_be_bytes());
    APDUAnswer::from_answer(data).map_err(|e| LedgerDeviceError::TransportExchange(e.to_string()))
}

impl LedgerTransport for LockableStubDevice {
    fn exchange(&self, command: &APDUCommand<Vec<u8>>) -> Result<APDUAnswer<Vec<u8>>, LedgerDeviceError> {
        self.calls_since_reset.fetch_add(1, Ordering::SeqCst);
        let sw = self.override_sw.load(Ordering::SeqCst);
        if sw != SW_OK {
            return answer(self.override_payload.lock().unwrap().clone(), sw);
        }

        let instruction =
            Instruction::from_byte(command.ins).unwrap_or_else(|| panic!("unknown instruction {:#04x}", command.ins));
        match instruction {
            Instruction::GetAppName => answer(EXPECTED_NAME.as_bytes().to_vec(), SW_OK),
            Instruction::GetVersion => answer(MIN_LEDGER_APP_VERSION.as_bytes().to_vec(), SW_OK),
            Instruction::GetViewKey => {
                let mut data = vec![RESPONSE_VERSION];
                data.extend_from_slice(PrivateKey::from(19u64).as_bytes());
                answer(data, SW_OK)
            },
            Instruction::GetPublicKey => {
                let secret = self.key_for(&command.data);
                let mut data = vec![RESPONSE_VERSION];
                data.extend_from_slice(RistrettoPublicKey::from_secret_key(&secret).as_bytes());
                answer(data, SW_OK)
            },
            Instruction::GetScriptSchnorrSignature => {
                let secret = self.key_for(command.data.get(..24).expect("key prefix"));
                let sig = CheckSigSchnorrSignature::sign_with_nonce_and_message(
                    &secret,
                    RistrettoSecretKey::random(&mut rand::rng()),
                    command.data.get(24..56).expect("challenge"),
                )
                .unwrap();
                let mut data = vec![RESPONSE_VERSION];
                data.extend_from_slice(sig.get_public_nonce().as_bytes());
                data.extend_from_slice(sig.get_signature().as_bytes());
                answer(data, SW_OK)
            },
            Instruction::GetScriptOffset => {
                if command.p2 != 0 {
                    return answer(Vec::new(), SW_OK);
                }
                let mut data = vec![RESPONSE_VERSION];
                data.extend_from_slice(PrivateKey::from(23u64).as_bytes());
                data.extend_from_slice(&9u64.to_le_bytes());
                answer(data, SW_OK)
            },
            other => panic!("unexpected instruction {other:?}"),
        }
    }
}

#[test]
fn locked_screensaver_and_dashboard_status_words_abort_chunks_and_recover() {
    let device = Arc::new(LockableStubDevice::new());
    register_transport(device.clone());
    verify_ledger_application().expect("initial verification");

    // 1. Simulate Ledger screen saver / PIN lock (`0x5515`). `ledger_get_script_offset` has 3 chunks here (header,
    //    partial sum, 1 derived script key): chunk 0 must abort immediately after 1 APDU exchange and return
    //    `LedgerDeviceError::Processing` naming `GetScriptOffset` and the locked status word rather than sending all 3
    //    chunks and failing with `Invalid value for AppSW (21781)`.
    device.set_bolos_status(SW_LOCKED_DEVICE, Vec::new());
    let partial = PrivateKey::from(2u64);
    let derived = [PrivateKey::from(3u64)];
    let err = ledger_get_script_offset(1, &partial, &derived, &[], 1).expect_err("locked device must fail");
    assert_eq!(
        device.calls(),
        1,
        "GetScriptOffset must stop immediately when chunk 0 is refused rather than sending remaining chunks"
    );
    match err {
        LedgerDeviceError::Processing(msg) => {
            assert!(msg.contains("GetScriptOffset"), "missing instruction context: {msg}");
            assert!(
                msg.contains("locked") && msg.contains("0x5515"),
                "locked screen saver status word should be described clearly, got: {msg}"
            );
        },
        other => panic!("expected LedgerDeviceError::Processing, got {other:?}"),
    }

    // 2. Single-APDU `ledger_get_view_key` while locked also stays `LedgerDeviceError::Processing` (matching
    //    `examples/ledger_demo.rs`) with instruction context and locked description, even if trailing bytes exist.
    let mut bogus_key_payload = vec![RESPONSE_VERSION];
    bogus_key_payload.extend_from_slice(PrivateKey::from(7u64).as_bytes());
    device.set_bolos_status(SW_LOCKED_DEVICE, bogus_key_payload);
    match ledger_get_view_key(1).expect_err("non-Ok retcode must never decode as a valid key") {
        LedgerDeviceError::Processing(msg) => {
            assert!(msg.contains("GetViewKey"), "missing instruction context: {msg}");
            assert!(msg.contains("0x5515"), "missing status word hex: {msg}");
        },
        other => panic!("expected LedgerDeviceError::Processing, got {other:?}"),
    }

    // 3. `ledger_get_app_name` and `ledger_get_version` must reject non-`0x9000` status words even when non-empty ASCII
    //    bytes accompany the error status.
    device.set_bolos_status(SW_BAD_CLA, b"BOLOS".to_vec());
    assert_eq!(
        ledger_get_app_name().expect_err("dashboard SW_BAD_CLA must not be accepted as app name"),
        LedgerDeviceError::ApplicationNotStarted
    );
    assert_eq!(
        ledger_get_version().expect_err("dashboard SW_BAD_CLA must not be accepted as version"),
        LedgerDeviceError::ApplicationNotStarted
    );

    // 4. Unlocking the device recovers immediately without restarting the process.
    device.unlock();
    let (_, indexes) = ledger_get_script_offset(1, &partial, &derived, &[], 1).expect("recovered GetScriptOffset");
    assert_eq!(indexes, vec![9]);
    assert_eq!(
        ledger_get_view_key(1).expect("recovered GetViewKey"),
        PrivateKey::from(19u64)
    );
}
