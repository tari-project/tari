// Copyright 2024 The Tari Project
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

#[cfg(feature = "test_transport")]
use std::sync::{Arc, RwLock};
use std::{
    ops::Deref,
    sync::{Mutex, MutexGuard},
};

use ledger_transport::{APDUAnswer, APDUCommand};
use ledger_transport_hid::{TransportNativeHID, hidapi::HidApi};
use minotari_ledger_wallet_common::codec::{CLA, Request};

use crate::error::LedgerDeviceError;

pub const EXPECTED_NAME: &str = "minotari_ledger_wallet";
/// `5.7.0-pre.6` was the first application to take device issued nonce handles, so older applications cannot serve
/// this client at all.
///
/// **The next application release must raise this to its own version.** The application in this tree, still at the
/// version the last release left it, is the first that:
///
/// - issues pre-mine sender offset keys on the `PreMine` branch from `GetScriptOffset`;
/// - reads the trailing `sender_offset_branch` of `GetOneSidedMetadataSignature` (an older application ignores it and
///   derives every sender offset on `OneSidedSenderOffset`, so it would sign a pre-mine output with the wrong key);
/// - signs only `PreMine` keys through `GetRawSchnorrSignatureLegacyNonce`, and asks the user to approve each one;
/// - derives from every bit of a `u64` key index: the path is `m/44'/535348'/{account}'/{index >> 32}/{index &
///   0xFFFF_FFFF}'/{key_type}`, where it used to be `.../{account}'/0/{index}'/...` with the index wrapped modulo
///   `2^32`. Indexes below `2^32` derive the same keys as before; an index at or above it derives a different key than
///   an older application gave it. The host only carries such an index across an application upgrade in a pre-mine step
///   2 session file (its `Random` nonce indexes), and those files have to be redone on this application anyway: they
///   name a `OneSidedSenderOffset` sender offset key, which the legacy whitelist refuses.
///
/// Until this constant is raised, a host with these changes still connects to an older application. That pairing
/// fails closed rather than leaking anything: the older application answers a pre-mine `GetScriptOffset` with a
/// `OneSidedSenderOffset` key, which this host names as a `PreMine` key, so pre-mine step 2 completes with a sender
/// offset key that does not match the script offset and step 4 is refused by the legacy whitelist - but the older
/// application itself remains open to the no-prompt key recovery this change closes, for any host. The version bump
/// that ships this application is what lets the wallet refuse it. Keep this in step with the ledger application's
/// `version` in its `Cargo.toml`.
pub const MIN_LEDGER_APP_VERSION: &str = "6.2.0-pre.1";

struct HidManager {
    inner: Option<HidApi>,
}

impl HidManager {
    const fn new_uninitialized() -> Self {
        Self { inner: None }
    }

    fn ensure_hidapi(&mut self) -> Result<&HidApi, LedgerDeviceError> {
        if self.inner.is_none() {
            let hidapi = HidApi::new().map_err(|e| LedgerDeviceError::HidApi(e.to_string()))?;
            self.inner = Some(hidapi);
        }
        self.inner
            .as_ref()
            .ok_or_else(|| LedgerDeviceError::HidApi("HidApi instance missing after initialization".to_string()))
    }

    fn refresh(&mut self) -> Result<&HidApi, LedgerDeviceError> {
        // Clear out the inner HidApi instance before creating a new one: only one active enumeration should be kept,
        // and dropping the old instance before re-enumerating avoids holding stale device metadata across USB resets.
        self.inner = None;
        self.inner = Some(HidApi::new().map_err(|e| LedgerDeviceError::HidApiRefresh(e.to_string()))?);
        self.inner
            .as_ref()
            .ok_or_else(|| LedgerDeviceError::HidApiRefresh("HidApi instance missing after refresh".to_string()))
    }

    fn invalidate(&mut self) {
        self.inner = None;
    }

    fn open_transport(&mut self) -> Result<TransportNativeHID, LedgerDeviceError> {
        let api = self.ensure_hidapi()?;
        if let Ok(transport) = TransportNativeHID::new(api) {
            return Ok(transport);
        }
        let refreshed = self.refresh()?;
        TransportNativeHID::new(refreshed).map_err(|e| LedgerDeviceError::TransportConnect(e.to_string()))
    }
}

static HID_MANAGER: Mutex<HidManager> = Mutex::new(HidManager::new_uninitialized());

/// Process-wide APDU session lock.
///
/// Serialises both single-APDU exchanges and multi-chunk instruction sequences (`GetScriptOffset` and
/// `GetOneSidedMetadataSignature`) across threads so that:
/// 1. on HID, at most one `HidDevice` handle is ever open at a time (avoiding `hidapi-rs#81` concurrent-open device
///    locks and 64-byte HID frame stealing between background wallet scanning and interactive sends);
/// 2. no unrelated instruction from another thread can interleave between chunks of a multi-chunk request and reset the
///    device's chunk context.
static SESSION_LOCK: Mutex<()> = Mutex::new(());

fn lock_session() -> MutexGuard<'static, ()> {
    match SESSION_LOCK.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            let guard = poisoned.into_inner();
            SESSION_LOCK.clear_poison();
            guard
        },
    }
}

fn lock_hid_manager() -> MutexGuard<'static, HidManager> {
    match HID_MANAGER.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            let mut guard = poisoned.into_inner();
            guard.invalidate();
            HID_MANAGER.clear_poison();
            guard
        },
    }
}

pub fn get_transport() -> Result<TransportNativeHID, LedgerDeviceError> {
    lock_hid_manager().open_transport()
}

/// An exclusive session to the Ledger transport, held across one logical instruction (one or more APDU chunks).
pub struct LedgerSession<'a> {
    backend: SessionBackend<'a>,
    _session_guard: MutexGuard<'a, ()>,
}

enum SessionBackend<'a> {
    #[cfg(feature = "test_transport")]
    Registered(Arc<dyn LedgerTransport>),
    Hid {
        // `transport` is declared before `manager` so the OS HID handle always closes before `HID_MANAGER` unlocks.
        transport: Option<TransportNativeHID>,
        manager: MutexGuard<'a, HidManager>,
    },
}

impl LedgerSession<'_> {
    /// Execute one APDU within this exclusive session.
    pub fn execute<D: Deref<Target = [u8]>>(
        &mut self,
        command: &Command<D>,
    ) -> Result<APDUAnswer<Vec<u8>>, LedgerDeviceError> {
        match &mut self.backend {
            #[cfg(feature = "test_transport")]
            SessionBackend::Registered(transport) => transport.exchange(&command.to_apdu_command()),
            SessionBackend::Hid { transport, manager } => {
                if transport.is_none() {
                    *transport = Some(manager.open_transport()?);
                }
                let active = transport.as_ref().ok_or_else(|| {
                    LedgerDeviceError::TransportConnect("HID transport missing after open".to_string())
                })?;
                let result = active
                    .exchange(&command.inner)
                    .map_err(|e| LedgerDeviceError::TransportExchange(e.to_string()));
                if result.is_err() {
                    // Drop the handle first and force re-enumeration on the next session so a USB reset (e.g. Ledger
                    // screen saver lock/unlock or app restart) never reuses a stale cached `DeviceInfo`.
                    *transport = None;
                    manager.invalidate();
                }
                result
            },
        }
    }

    fn close_transport(&mut self) {
        match &mut self.backend {
            #[cfg(feature = "test_transport")]
            SessionBackend::Registered(_) => {},
            SessionBackend::Hid { transport, .. } => {
                *transport = None;
            },
        }
    }
}

impl Drop for LedgerSession<'_> {
    fn drop(&mut self) {
        self.close_transport();
    }
}

/// Run `f` inside an exclusive Ledger session, preventing concurrent HID handle opens and preventing unrelated
/// instructions from interleaving into multi-chunk sequences.
pub fn with_ledger_session<T, F>(f: F) -> Result<T, LedgerDeviceError>
where F: FnOnce(&mut LedgerSession<'_>) -> Result<T, LedgerDeviceError> {
    let session_guard = lock_session();

    #[cfg(feature = "test_transport")]
    if let Some(transport) = registered_transport() {
        let mut session = LedgerSession {
            backend: SessionBackend::Registered(transport),
            _session_guard: session_guard,
        };
        return f(&mut session);
    }

    let manager = lock_hid_manager();
    let mut session = LedgerSession {
        backend: SessionBackend::Hid {
            transport: None,
            manager,
        },
        _session_guard: session_guard,
    };
    let result = f(&mut session);
    session.close_transport();
    result
}

/// A connection to a Ledger device that can exchange APDUs with it.
///
/// This is the seam the whole ledger client sits on: the HID transport used against real hardware and the TCP
/// transport used against a Speculos simulator are both just implementations of this trait.
///
/// # `exchange` may block indefinitely - never wrap it in a timeout
///
/// An exchange is not a request/response against a machine that is always ready to answer. Several instructions
/// put a review screen up on the device and then wait for a human: `GetOneSidedMetadataSignature` shows the
/// recipient and amount and does not reply until somebody physically presses a button or taps the screen. There is
/// no upper bound on how long that takes - the device will sit on that screen for as long as the user leaves it
/// there, and a user who walks away leaves the call outstanding indefinitely.
///
/// Therefore:
///
/// - Do not impose a timeout on `exchange`, at any layer. A timeout does not cancel the operation on the device; it
///   only abandons the reply, desynchronises the host from the device, and turns "the user was slow" into a spurious
///   error - after which the next exchange reads the previous instruction's answer.
/// - Do not call this from a context that cannot afford to block for minutes. Callers on an async runtime must move it
///   onto a blocking thread.
///
/// Implementations are also free to block on their own connection handling (reconnects, one-exchange-at-a-time
/// serialisation), which is a second reason a caller cannot assume a bounded call.
///
/// Implementations must be `Send + Sync`: a single transport is shared across threads, and it is each
/// implementation's own business to serialise concurrent exchanges over whatever connection it holds.
pub trait LedgerTransport: Send + Sync {
    /// Send one APDU command to the device and wait for its answer.
    ///
    /// May block indefinitely - see the trait documentation.
    fn exchange(&self, command: &APDUCommand<Vec<u8>>) -> Result<APDUAnswer<Vec<u8>>, LedgerDeviceError>;
}

impl LedgerTransport for TransportNativeHID {
    fn exchange(&self, command: &APDUCommand<Vec<u8>>) -> Result<APDUAnswer<Vec<u8>>, LedgerDeviceError> {
        TransportNativeHID::exchange(self, command).map_err(|e| LedgerDeviceError::TransportExchange(e.to_string()))
    }
}

/// The process wide transport override, used by the simulator test harness and by nothing else.
///
/// This is deliberately a registration function and not an environment variable or a config value. A shipped
/// `minotari_console_wallet` builds with `ledger` on by default, so anything readable from the ambient environment
/// would be a way to point a user's release binary at an attacker's "device" without touching the build. To get a
/// transport in here you have to link a crate and call a function, which means you already control the binary, and
/// at that point there is nothing left to protect.
///
/// The feature is off by default and the only crate that turns it on is
/// `minotari_ledger_wallet_comms_testing`, which is excluded from this workspace so that Cargo's per-package
/// feature unification cannot turn it on for a shipped build. See the comment on `[workspace] exclude` in the root
/// `Cargo.toml`.
#[cfg(feature = "test_transport")]
static REGISTERED_TRANSPORT: RwLock<Option<Arc<dyn LedgerTransport>>> = RwLock::new(None);

/// Point every subsequent [`Command::execute`] at `transport` instead of at a HID device.
///
/// Test only; see [`REGISTERED_TRANSPORT`]. Registering a second transport replaces the first.
#[cfg(feature = "test_transport")]
pub fn register_transport(transport: Arc<dyn LedgerTransport>) {
    let mut registered = REGISTERED_TRANSPORT.write().unwrap_or_else(|e| e.into_inner());
    *registered = Some(transport);
}

/// Remove any registered transport, so that [`Command::execute`] goes back to HID.
///
/// Test only; see [`REGISTERED_TRANSPORT`].
#[cfg(feature = "test_transport")]
pub fn clear_registered_transport() {
    let mut registered = REGISTERED_TRANSPORT.write().unwrap_or_else(|e| e.into_inner());
    *registered = None;
}

/// The currently registered test transport, if any.
#[cfg(feature = "test_transport")]
fn registered_transport() -> Option<Arc<dyn LedgerTransport>> {
    REGISTERED_TRANSPORT
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(Arc::clone)
}

#[derive(Debug, Clone)]
pub struct Command<D> {
    inner: APDUCommand<D>,
}

impl Command<Vec<u8>> {
    /// The APDU for a typed request: its header and payload both come from the shared codec, so the bytes this
    /// sends are by construction the ones the device's decoder reads.
    ///
    /// For a payload the codec refuses to construct - a malformed request the device has to reject - see
    /// [`crate::raw`].
    pub fn from_request<R: Request>(request: &R) -> Self {
        Command::new(APDUCommand {
            cla: CLA,
            ins: R::INSTRUCTION.as_byte(),
            p1: request.p1(),
            p2: request.p2(),
            data: request.to_vec(),
        })
    }
}

impl<D: Deref<Target = [u8]>> Command<D> {
    pub fn new(inner: APDUCommand<D>) -> Command<D> {
        Self { inner }
    }

    /// The APDU this command sends, as an owned command.
    pub fn to_apdu_command(&self) -> APDUCommand<Vec<u8>> {
        APDUCommand {
            cla: self.inner.cla,
            ins: self.inner.ins,
            p1: self.inner.p1,
            p2: self.inner.p2,
            data: self.inner.data.to_vec(),
        }
    }

    /// Send this command to the device and wait for its answer.
    ///
    /// May block indefinitely on user interaction - see [`LedgerTransport`].
    ///
    /// Serialised process-wide via [`with_ledger_session`] so concurrent wallet tasks never open multiple HID handles
    /// to the same device (`hidapi-rs#81`) or interleave frames across exchanges.
    pub fn execute(&self) -> Result<APDUAnswer<Vec<u8>>, LedgerDeviceError> {
        with_ledger_session(|session| session.execute(self))
    }

    /// Send this command over a caller supplied transport.
    ///
    /// May block indefinitely on user interaction - see [`LedgerTransport`].
    pub fn execute_with_transport(
        &self,
        transport: &dyn LedgerTransport,
    ) -> Result<APDUAnswer<Vec<u8>>, LedgerDeviceError> {
        transport.exchange(&self.to_apdu_command())
    }
}

#[cfg(test)]
mod test {
    use minotari_ledger_wallet_common::{
        codec::{Encode, GetPublicKeyRequest, ScriptOffsetRequest},
        common_types::Instruction,
    };

    use super::*;
    use crate::raw;

    /// The bytes on the wire must not depend on which transport is carrying them.
    ///
    /// `execute` hands the HID transport `&self.inner` directly, and a registered test transport
    /// `self.to_apdu_command()`. If those two ever serialised differently, a simulator test would be exercising a
    /// different APDU from the one real hardware receives, and `test_transport` would have changed the shipped
    /// behaviour it is supposed to leave alone.
    #[test]
    fn the_owned_command_serialises_identically_to_the_borrowed_one() {
        let mut commands = vec![
            Command::from_request(&GetPublicKeyRequest {
                account: 0x0102_0304_0506_0708,
                index: 1,
                branch: 2,
            }),
            raw::build_command(0, Instruction::GetAppName, vec![0]),
            raw::build_command(u64::MAX, Instruction::GetVersion, vec![]),
            raw::build_command(0x0102_0304_0506_0708, Instruction::GetPublicKey, vec![1, 2, 3, 4]),
            raw::build_chunk_command(7, Instruction::GetScriptOffset, 0, true, vec![9, 9]),
            raw::build_chunk_command(7, Instruction::GetScriptOffset, 3, false, vec![8]),
        ];
        let blinding_factor = [5u8; 32];
        let request = ScriptOffsetRequest {
            account: 42,
            sender_offset_count: 1,
            partial_script_key_sum: &[1; 32],
            script_key_indexes: &[(9, 3)],
            derived_script_keys: &[&blinding_factor],
        };
        commands.extend(request.chunks().map(|chunk| Command::from_request(&chunk)));

        for command in &commands {
            assert_eq!(command.inner.serialize(), command.to_apdu_command().serialize());
        }
    }

    /// A typed request travels under the class byte the device accepts, the instruction its type names, and a zero
    /// `p1`/`p2`, with the codec's bytes as the payload.
    #[test]
    fn a_typed_request_carries_its_own_header() {
        let request = GetPublicKeyRequest {
            account: 1,
            index: 2,
            branch: 3,
        };
        let command = Command::from_request(&request);
        assert_eq!(command.inner.cla, CLA);
        assert_eq!(command.inner.ins, Instruction::GetPublicKey.as_byte());
        assert_eq!(command.inner.p1, 0x00);
        assert_eq!(command.inner.p2, 0x00);
        assert_eq!(command.inner.data, request.to_vec());
    }

    /// A chunk travels with its number in `p1` and "more chunks follow" in `p2`, and only the first carries the
    /// account. These are the bytes the device parses.
    #[test]
    fn a_chunk_carries_its_number_and_continuation_flag_in_the_header() {
        let blinding_factor = [0xbb; 32];
        let request = ScriptOffsetRequest {
            account: 1,
            sender_offset_count: 1,
            partial_script_key_sum: &[0xaa; 32],
            script_key_indexes: &[],
            derived_script_keys: &[&blinding_factor],
        };
        let headers = request
            .chunks()
            .map(|chunk| Command::from_request(&chunk))
            .map(|command| (command.inner.cla, command.inner.ins, command.inner.p1, command.inner.p2))
            .collect::<Vec<_>>();
        let ins = Instruction::GetScriptOffset.as_byte();
        assert_eq!(headers, vec![(CLA, ins, 0, 1), (CLA, ins, 1, 1), (CLA, ins, 2, 0)]);
    }
}
