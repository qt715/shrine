//! The osu!stable ("bancho") binary protocol.
//!
//! Every packet is `u16 id | u8 compressed (always 0) | u32 length | payload`,
//! little endian. Strings are `0x00` (null/empty) or `0x0b` followed by a
//! ULEB128 byte length and UTF-8 bytes.

pub mod client;
pub mod ids;
mod io;
pub mod server;
pub mod types;

pub use ids::{ClientPacketId, ServerPacketId};
pub use io::{Reader, Writer};

/// Bancho protocol version announced to stable clients.
pub const PROTOCOL_VERSION: i32 = 19;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ProtocolError {
    #[error("unexpected end of packet data")]
    UnexpectedEof,
    #[error("invalid string marker {0:#04x}")]
    InvalidStringMarker(u8),
    #[error("string is not valid UTF-8")]
    InvalidUtf8,
    #[error("ULEB128 value overflows")]
    LebOverflow,
    #[error("compressed packets are not supported")]
    Compressed,
}

pub type Result<T, E = ProtocolError> = std::result::Result<T, E>;

/// One framed packet as read off the wire, payload not yet decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawPacket<'a> {
    pub id: u16,
    pub payload: &'a [u8],
}

/// Splits a request body into framed packets.
///
/// A truncated trailing packet ends iteration with an error; packets before it
/// are still yielded, matching how bancho processes the body sequentially.
pub fn split_packets(mut data: &[u8]) -> impl Iterator<Item = Result<RawPacket<'_>>> {
    std::iter::from_fn(move || {
        if data.is_empty() {
            return None;
        }
        if data.len() < 7 {
            data = &[];
            return Some(Err(ProtocolError::UnexpectedEof));
        }
        let id = u16::from_le_bytes([data[0], data[1]]);
        let compressed = data[2];
        let len = u32::from_le_bytes([data[3], data[4], data[5], data[6]]) as usize;
        if data.len() < 7 + len {
            data = &[];
            return Some(Err(ProtocolError::UnexpectedEof));
        }
        let payload = &data[7..7 + len];
        data = &data[7 + len..];
        if compressed != 0 {
            return Some(Err(ProtocolError::Compressed));
        }
        Some(Ok(RawPacket { id, payload }))
    })
}
