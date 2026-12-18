//  Copyright 2020, The Tari Project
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

use std::{convert::TryFrom, fmt, time::Duration};

use bitflags::bitflags;
use bytes::{Bytes, BytesMut};
use log::warn;
use prost::encoding;

use crate::{
    decode_budget::{DecodeBudget, check_decode_budget},
    proto,
    proto::rpc::rpc_session_reply::SessionResult,
    protocol::{
        rpc,
        rpc::{
            RpcStatus,
            RpcStatusCode,
            body::{Body, IntoBody},
            context::RequestContext,
            error::HandshakeRejectReason,
        },
    },
};

const LOG_TARGET: &str = "comms::rpc::message";
#[derive(Debug)]
pub struct Request<T> {
    pub(super) context: Option<RequestContext>,
    inner: BaseRequest<T>,
}

impl Request<Bytes> {
    /// Decodes the request message, allowing at most [rpc::DEFAULT_MAX_DECODE_ITEMS] embedded message instances.
    pub fn decode<T: prost::Message + Default + DecodeBudget>(self) -> Result<Request<T>, RpcStatus> {
        self.decode_with_max_items(rpc::DEFAULT_MAX_DECODE_ITEMS)
    }

    /// Decodes the request message, first checking that it carries at most `max_items` embedded message instances
    /// (see [crate::decode_budget]) and that the server's [rpc::RpcAdmission] admits it. A request over the budget or
    /// refused is rejected before prost allocates anything for it; one over the budget is charged to the admission.
    /// A budget or decode rejection is a `BadRequest` that the server counts against the peer (see
    /// [rpc::RpcServerBuilder::with_pre_handler_rejection_ban]); an admission refusal (`Busy`) is not counted.
    pub fn decode_with_max_items<T: prost::Message + Default + DecodeBudget>(
        mut self,
        max_items: usize,
    ) -> Result<Request<T>, RpcStatus> {
        let items = check_decode_budget::<T>(&self.inner.message, max_items).map_err(|_| {
            if let Some(context) = &self.context {
                context.charge(self.inner.message.len());
            }
            RpcStatus::request_decode_rejected("Request exceeds the decode budget")
        })?;
        if let Some(context) = &self.context {
            context.admit(self.inner.method.id(), self.inner.message.len(), items)?;
        }
        let message = T::decode(&mut self.inner.message)
            .map_err(|_| RpcStatus::request_decode_rejected("Failed to decode request"))?;
        Ok(Request {
            context: self.context,
            inner: BaseRequest::new(self.inner.method, message),
        })
    }
}

impl<T> Request<T> {
    pub(super) fn with_context(context: RequestContext, method: RpcMethod, message: T) -> Self {
        Self {
            context: Some(context),
            inner: BaseRequest::new(method, message),
        }
    }

    pub fn new(method: RpcMethod, message: T) -> Self {
        Self {
            context: None,
            inner: BaseRequest::new(method, message),
        }
    }

    pub fn method(&self) -> RpcMethod {
        self.inner.method
    }

    #[inline]
    pub fn message(&self) -> &T {
        &self.inner.message
    }

    pub fn into_message(self) -> T {
        self.inner.into_message()
    }

    /// Returns the request context and inner message, consuming this Request.
    ///
    /// ## Panics
    ///
    /// This will panic if this instance was not constructed with `with_context`.
    /// The only time this may not be the case is in tests.
    pub fn into_parts(self) -> (RequestContext, T) {
        (
            self.context
                .expect("Request::context called on request without a context"),
            self.inner.into_message(),
        )
    }

    /// Returns the request context that is provided to every service request.
    ///
    /// ## Panics
    ///
    /// This will panic if this instance was not constructed with `with_context`.
    /// The only time this may not be the case is in tests.
    pub fn context(&self) -> &RequestContext {
        self.context
            .as_ref()
            .expect("Request::context called on request without a context")
    }
}

#[derive(Debug, Clone)]
pub struct BaseRequest<T> {
    pub(super) method: RpcMethod,
    pub message: T,
}

impl<T> BaseRequest<T> {
    pub fn new(method: RpcMethod, message: T) -> Self {
        Self { method, message }
    }

    #[allow(dead_code)]
    pub fn method(&self) -> RpcMethod {
        self.method
    }

    pub fn into_message(self) -> T {
        self.message
    }

    #[allow(dead_code)]
    pub fn get_ref(&self) -> &T {
        &self.message
    }
}

#[derive(Debug, Clone)]
pub struct Response<T> {
    pub flags: RpcMessageFlags,
    pub payload: T,
}

impl Response<Body> {
    pub fn from_message<T: IntoBody>(message: T) -> Self {
        Self {
            flags: Default::default(),
            payload: message.into_body(),
        }
    }
}

impl<T> Response<T> {
    pub fn new(message: T) -> Self {
        Self {
            payload: message,
            flags: Default::default(),
        }
    }

    pub fn map<F, U>(self, mut f: F) -> Response<U>
    where F: FnMut(T) -> U {
        Response {
            flags: self.flags,
            payload: f(self.payload),
        }
    }

    pub fn is_finished(&self) -> bool {
        self.flags.is_fin()
    }

    pub fn into_message(self) -> T {
        self.payload
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RpcMethod(u32);

impl RpcMethod {
    pub fn id(self) -> u32 {
        self.0
    }
}

impl From<u32> for RpcMethod {
    fn from(m: u32) -> Self {
        Self(m)
    }
}

#[allow(clippy::from_over_into)]
impl Into<u32> for RpcMethod {
    fn into(self) -> u32 {
        self.0
    }
}

bitflags! {
    #[derive(Debug, Clone, Copy)]
    pub struct RpcMessageFlags: u8 {
        /// Message stream has completed
        const FIN = 0x01;
        /// Typically sent with empty contents and used to confirm a substream is alive.
        const ACK = 0x02;
    }
}
impl RpcMessageFlags {
    pub fn is_fin(self) -> bool {
        self.contains(Self::FIN)
    }

    pub fn is_ack(self) -> bool {
        self.contains(Self::ACK)
    }
}

impl Default for RpcMessageFlags {
    fn default() -> Self {
        RpcMessageFlags::empty()
    }
}

//---------------------------------- RpcRequest --------------------------------------------//

impl proto::rpc::RpcRequest {
    pub fn deadline(&self) -> Duration {
        Duration::from_secs(self.deadline)
    }

    pub fn flags(&self) -> Result<RpcMessageFlags, String> {
        RpcMessageFlags::from_bits(
            u8::try_from(self.flags).map_err(|_| format!("invalid message flag: must be less than {}", u8::MAX))?,
        )
        .ok_or(format!(
            "invalid message flag, does not match any flags ({})",
            self.flags
        ))
    }
}

impl fmt::Display for proto::rpc::RpcRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "RequestID={}, Deadline={:.0?}, Flags={:?}, Message={} byte(s)",
            self.request_id,
            self.deadline(),
            self.flags(),
            self.payload.len()
        )
    }
}
//---------------------------------- RpcResponse --------------------------------------------//

#[derive(Debug, Clone)]
pub struct RpcResponse {
    pub request_id: u32,
    pub status: RpcStatusCode,
    pub flags: RpcMessageFlags,
    pub payload: Bytes,
}

impl RpcResponse {
    /// Encodes this response exactly as the prost-generated `proto::rpc::RpcResponse` would, but writes the payload
    /// straight into a single buffer instead of first copying it into the proto's `Vec<u8>`. As prost does, fields
    /// holding their default value (0 or an empty payload) are not written.
    pub fn to_encoded_bytes(&self) -> Bytes {
        let request_id = self.request_id;
        let status = self.status as u32;
        let flags = u32::from(self.flags.bits());

        let mut len = 0usize;
        if request_id != 0 {
            len = len.saturating_add(encoding::uint32::encoded_len(1, &request_id));
        }
        if status != 0 {
            len = len.saturating_add(encoding::uint32::encoded_len(2, &status));
        }
        if flags != 0 {
            len = len.saturating_add(encoding::uint32::encoded_len(3, &flags));
        }
        if !self.payload.is_empty() {
            len = len.saturating_add(encoding::bytes::encoded_len(10, &self.payload));
        }

        let mut buf = BytesMut::with_capacity(len);
        if request_id != 0 {
            encoding::uint32::encode(1, &request_id, &mut buf);
        }
        if status != 0 {
            encoding::uint32::encode(2, &status, &mut buf);
        }
        if flags != 0 {
            encoding::uint32::encode(3, &flags, &mut buf);
        }
        if !self.payload.is_empty() {
            encoding::bytes::encode(10, &self.payload, &mut buf);
        }
        buf.freeze()
    }

    pub fn exceeded_message_size(self) -> RpcResponse {
        let msg = format!(
            "The response size exceeded the maximum allowed payload size. Max = {} bytes, Got = {} bytes",
            rpc::max_response_payload_size() as f32,
            self.payload.len() as f32,
        );
        warn!(target: LOG_TARGET, "{msg}");
        RpcResponse {
            request_id: self.request_id,
            status: RpcStatusCode::MalformedResponse,
            flags: RpcMessageFlags::FIN,
            payload: msg.into_bytes().into(),
        }
    }
}

impl Default for RpcResponse {
    fn default() -> Self {
        Self {
            request_id: 0,
            status: RpcStatusCode::Ok,
            flags: Default::default(),
            payload: Default::default(),
        }
    }
}

impl proto::rpc::RpcResponse {
    pub fn flags(&self) -> Result<RpcMessageFlags, String> {
        RpcMessageFlags::from_bits(
            u8::try_from(self.flags).map_err(|_| format!("invalid message flag: must be less than {}", u8::MAX))?,
        )
        .ok_or(format!(
            "invalid message flag, does not match any flags ({})",
            self.flags
        ))
    }

    pub fn is_fin(&self) -> bool {
        u8::try_from(self.flags).unwrap() & RpcMessageFlags::FIN.bits() != 0
    }
}

impl fmt::Display for proto::rpc::RpcResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "RequestID={}, Flags={:?}, Message={} byte(s)",
            self.request_id,
            self.flags(),
            self.payload.len()
        )
    }
}

//---------------------------------- RpcSessionReply --------------------------------------------//
impl proto::rpc::RpcSessionReply {
    /// Returns Ok(version) if the session was accepted, otherwise an error is returned with the rejection reason
    /// (`HandshakeRejectReason`)
    pub fn result(&self) -> Result<u32, HandshakeRejectReason> {
        match self.session_result.as_ref() {
            Some(SessionResult::AcceptedVersion(v)) => Ok(*v),
            Some(SessionResult::Rejected(_)) => {
                let reason = HandshakeRejectReason::from_i32(self.reject_reason).unwrap_or(
                    HandshakeRejectReason::Unknown("server returned unrecognised rejection reason"),
                );
                Err(reason)
            },
            None => Err(HandshakeRejectReason::Unknown(
                "handshake reply did not contain a session result",
            )),
        }
    }
}

#[cfg(test)]
mod test {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::{
        message::MessageExt,
        peer_manager::NodeId,
        protocol::rpc::{RpcAdmission, mock::MockCommsProvider},
    };

    #[derive(Clone, PartialEq, prost::Message, tari_comms_rpc_macros::DecodeBudget)]
    struct Leaf {}

    #[derive(Clone, PartialEq, prost::Message, tari_comms_rpc_macros::DecodeBudget)]
    struct Leaves {
        #[prost(message, repeated, tag = "1")]
        leaves: Vec<Leaf>,
    }

    /// Admits everything, recording what it was charged
    #[derive(Default)]
    struct ChargeRecorder(Mutex<Vec<usize>>);

    impl RpcAdmission for ChargeRecorder {
        fn admit(&self, _: &NodeId, _: u32, _: usize, _: usize) -> bool {
            true
        }

        fn charge(&self, _: &NodeId, wire_len: usize) {
            self.0.lock().unwrap().push(wire_len);
        }
    }

    #[test]
    fn a_request_over_its_decode_budget_is_charged() {
        let admission = Arc::new(ChargeRecorder::default());
        let payload = Bytes::from(prost::Message::encode_to_vec(&Leaves {
            leaves: vec![Leaf {}, Leaf {}],
        }));
        let request = |payload: Bytes| {
            let context = RequestContext::new(
                0,
                NodeId::default(),
                Box::new(MockCommsProvider),
                Some(admission.clone()),
            );
            Request::with_context(context, 1.into(), payload)
        };

        request(payload.clone()).decode_with_max_items::<Leaves>(2).unwrap();
        assert!(admission.0.lock().unwrap().is_empty());
        let err = request(payload.clone()).decode_with_max_items::<Leaves>(1).unwrap_err();
        assert!(err.is_rejected_before_handler(), "{err}");
        assert_eq!(*admission.0.lock().unwrap(), vec![payload.len()]);
    }

    /// Refuses everything
    struct Refuser;

    impl RpcAdmission for Refuser {
        fn admit(&self, _: &NodeId, _: u32, _: usize, _: usize) -> bool {
            false
        }

        fn charge(&self, _: &NodeId, _: usize) {}
    }

    #[test]
    fn an_admission_refusal_is_not_a_pre_handler_rejection() {
        let context = RequestContext::new(
            0,
            NodeId::default(),
            Box::new(MockCommsProvider),
            Some(Arc::new(Refuser)),
        );
        let payload = Bytes::from(prost::Message::encode_to_vec(&Leaves { leaves: vec![Leaf {}] }));
        let err = Request::with_context(context, 1.into(), payload)
            .decode_with_max_items::<Leaves>(1)
            .unwrap_err();
        assert!(err.is_busy(), "{err}");
        assert!(!err.is_rejected_before_handler());
    }

    fn to_proto(resp: &RpcResponse) -> proto::rpc::RpcResponse {
        proto::rpc::RpcResponse {
            request_id: resp.request_id,
            status: resp.status as u32,
            flags: resp.flags.bits().into(),
            payload: resp.payload.to_vec(),
        }
    }

    #[test]
    fn rpc_response_encoding_matches_prost() {
        let cases = vec![
            RpcResponse {
                request_id: 0,
                status: RpcStatusCode::Ok,
                flags: RpcMessageFlags::empty(),
                payload: Bytes::new(),
            },
            RpcResponse {
                request_id: 12,
                status: RpcStatusCode::Ok,
                flags: RpcMessageFlags::empty(),
                payload: Bytes::new(),
            },
            RpcResponse {
                request_id: 1,
                status: RpcStatusCode::Ok,
                flags: RpcMessageFlags::FIN,
                payload: Bytes::from_static(b"last"),
            },
            RpcResponse {
                request_id: 1,
                status: RpcStatusCode::MalformedResponse,
                flags: RpcMessageFlags::FIN | RpcMessageFlags::ACK,
                payload: Bytes::from_static(b"error details"),
            },
            RpcResponse {
                request_id: u32::MAX,
                status: RpcStatusCode::Ok,
                flags: RpcMessageFlags::empty(),
                payload: Bytes::from_static(&[0u8]),
            },
            RpcResponse {
                request_id: u32::MAX - 1,
                status: RpcStatusCode::General,
                flags: RpcMessageFlags::FIN,
                payload: Bytes::new(),
            },
            RpcResponse {
                request_id: 0,
                status: RpcStatusCode::Ok,
                flags: RpcMessageFlags::empty(),
                payload: Bytes::from_static(b"payload only"),
            },
            RpcResponse {
                request_id: 65_535,
                status: RpcStatusCode::Ok,
                flags: RpcMessageFlags::empty(),
                payload: Bytes::from(vec![0xa5u8; 1024 * 1024 + 7]),
            },
        ];

        for resp in cases {
            let expected = to_proto(&resp).to_encoded_bytes();
            let actual = resp.to_encoded_bytes();
            assert_eq!(
                actual.as_ref(),
                expected.as_slice(),
                "encoding mismatch for request_id={}, status={:?}, flags={:?}, payload_len={}",
                resp.request_id,
                resp.status,
                resp.flags,
                resp.payload.len()
            );
            // The buffer was sized exactly
            assert_eq!(actual.len(), prost::Message::encoded_len(&to_proto(&resp)));
        }
    }
}
