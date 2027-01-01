//! BaudBench wire ABI, version 1.
//!
//! Every byte that crosses a USB, TCP, UDP or pipe link between a probe and the
//! host is described here, and only here. The crate is `no_std`, allocation free
//! and dependency free, so firmware and host compile the same encoder and decoder.
//!
//! On the wire: `COBS(header[16] ++ payload[0..=1024] ++ crc16_le) ++ 0x00`.
//! The prose version of this contract is `docs/wire-spec.md`.
#![cfg_attr(not(feature = "std"), no_std)]

pub mod can;
pub mod cobs;
pub mod crc;
pub mod frame;
#[cfg(feature = "std")]
pub mod host;
pub mod payload;
pub mod plugin;

pub use can::*;
pub use crc::crc16;
pub use frame::{
    DecodeError, Deframer, EncodeError, Frame, FrameHeaderV1, FrameType, HEADER_LEN, MAGIC_V1, MAX_PAYLOAD, MAX_WIRE, encode_frame,
};
pub use payload::*;
