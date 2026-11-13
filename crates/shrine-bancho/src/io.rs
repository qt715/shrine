use crate::{ProtocolError, Result, ServerPacketId};

/// Little-endian cursor over a packet payload.
#[derive(Debug, Clone)]
pub struct Reader<'a> {
    data: &'a [u8],
}

macro_rules! read_num {
    ($($name:ident: $ty:ty),* $(,)?) => {$(
        pub fn $name(&mut self) -> Result<$ty> {
            Ok(<$ty>::from_le_bytes(self.take(size_of::<$ty>())?.try_into().expect("exact length")))
        }
    )*};
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data }
    }

    pub fn remaining(&self) -> &'a [u8] {
        self.data
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.data.len() < n {
            return Err(ProtocolError::UnexpectedEof);
        }
        let (head, tail) = self.data.split_at(n);
        self.data = tail;
        Ok(head)
    }

    read_num!(u8: u8, i8: i8, u16: u16, i16: i16, u32: u32, i32: i32, u64: u64, i64: i64, f32: f32, f64: f64);

    pub fn bool(&mut self) -> Result<bool> {
        Ok(self.u8()? != 0)
    }

    pub fn uleb128(&mut self) -> Result<u64> {
        let mut value = 0u64;
        let mut shift = 0;
        loop {
            let byte = self.u8()?;
            if shift >= 64 {
                return Err(ProtocolError::LebOverflow);
            }
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
            shift += 7;
        }
    }

    pub fn string(&mut self) -> Result<String> {
        match self.u8()? {
            0x00 => Ok(String::new()),
            0x0b => {
                let len = usize::try_from(self.uleb128()?).map_err(|_| ProtocolError::LebOverflow)?;
                let bytes = self.take(len)?;
                std::str::from_utf8(bytes).map(str::to_owned).map_err(|_| ProtocolError::InvalidUtf8)
            }
            other => Err(ProtocolError::InvalidStringMarker(other)),
        }
    }

    /// `i16 count` followed by that many `i32`s.
    pub fn i32_list(&mut self) -> Result<Vec<i32>> {
        let count = self.i16()?.max(0) as usize;
        (0..count).map(|_| self.i32()).collect()
    }
}

/// Builds a stream of server packets.
#[derive(Debug, Default, Clone)]
pub struct Writer {
    buf: Vec<u8>,
    /// Start of the packet currently being written, if any.
    open: Option<usize>,
}

macro_rules! write_num {
    ($($name:ident: $ty:ty),* $(,)?) => {$(
        pub fn $name(&mut self, v: $ty) -> &mut Self {
            self.buf.extend_from_slice(&v.to_le_bytes());
            self
        }
    )*};
}

impl Writer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn into_bytes(self) -> Vec<u8> {
        assert!(self.open.is_none(), "unterminated packet");
        self.buf
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Writes one complete packet whose payload is produced by `body`.
    pub fn packet(&mut self, id: ServerPacketId, body: impl FnOnce(&mut Self)) -> &mut Self {
        assert!(self.open.is_none(), "nested packet");
        let start = self.buf.len();
        self.buf.extend_from_slice(&(id as u16).to_le_bytes());
        self.buf.extend_from_slice(&[0, 0, 0, 0, 0]);
        self.open = Some(start);
        body(self);
        self.open = None;
        let len = u32::try_from(self.buf.len() - start - 7).expect("packet larger than 4 GiB");
        self.buf[start + 3..start + 7].copy_from_slice(&len.to_le_bytes());
        self
    }

    write_num!(u8: u8, i8: i8, u16: u16, i16: i16, u32: u32, i32: i32, u64: u64, i64: i64, f32: f32, f64: f64);

    pub fn bool(&mut self, v: bool) -> &mut Self {
        self.u8(u8::from(v))
    }

    pub fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.buf.extend_from_slice(v);
        self
    }

    pub fn uleb128(&mut self, mut v: u64) -> &mut Self {
        loop {
            let byte = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                self.buf.push(byte);
                return self;
            }
            self.buf.push(byte | 0x80);
        }
    }

    pub fn string(&mut self, s: &str) -> &mut Self {
        if s.is_empty() {
            return self.u8(0);
        }
        self.u8(0x0b).uleb128(s.len() as u64).bytes(s.as_bytes())
    }

    pub fn i32_list(&mut self, v: &[i32]) -> &mut Self {
        self.i16(i16::try_from(v.len()).unwrap_or(i16::MAX));
        for x in v.iter().take(i16::MAX as usize) {
            self.i32(*x);
        }
        self
    }

    /// Appends already-encoded packets.
    pub fn extend(&mut self, encoded: &[u8]) -> &mut Self {
        assert!(self.open.is_none(), "raw bytes inside packet");
        self.bytes(encoded)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_roundtrip_and_markers() {
        let mut w = Writer::new();
        w.string("").string("peppy").string(&"x".repeat(300));
        let bytes = w.into_bytes();
        assert_eq!(&bytes[..1], &[0x00]);
        assert_eq!(&bytes[1..8], b"\x0b\x05peppy");
        // 300 = 0b1_0010_1100 -> 0xac 0x02
        assert_eq!(&bytes[8..11], &[0x0b, 0xac, 0x02]);
        let mut r = Reader::new(&bytes);
        assert_eq!(r.string().unwrap(), "");
        assert_eq!(r.string().unwrap(), "peppy");
        assert_eq!(r.string().unwrap().len(), 300);
        assert!(r.is_empty());
    }

    #[test]
    fn rejects_bad_marker_and_truncation() {
        assert_eq!(Reader::new(&[0x05]).string(), Err(ProtocolError::InvalidStringMarker(5)));
        assert_eq!(Reader::new(&[0x0b, 0x04, b'a']).string(), Err(ProtocolError::UnexpectedEof));
    }

    #[test]
    fn packet_framing_sets_length() {
        let mut w = Writer::new();
        w.packet(ServerPacketId::UserId, |w| {
            w.i32(1001);
        });
        assert_eq!(w.into_bytes(), [5, 0, 0, 4, 0, 0, 0, 0xe9, 0x03, 0, 0]);
    }
}
