//! Minimal MessagePack reader/writer for the SignalR hub protocol.
//!
//! A generic tree decoder cannot be used for lazer's payloads: `APIMod`
//! settings use a custom formatter that writes an array header with the
//! *entry* count followed by two values per entry, so the reader must know
//! where mods appear (see [`Reader::api_mods`]).

use anyhow::{Result, bail};

pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn pos(&self) -> usize {
        self.pos
    }

    pub fn slice(&self, from: usize, to: usize) -> &'a [u8] {
        &self.data[from..to]
    }

    fn byte(&mut self) -> Result<u8> {
        let b = *self.data.get(self.pos).ok_or_else(|| anyhow::anyhow!("msgpack: unexpected end"))?;
        self.pos += 1;
        Ok(b)
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.pos + n > self.data.len() {
            bail!("msgpack: unexpected end");
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    fn be<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().expect("exact length"))
    }

    fn peek(&self) -> Result<u8> {
        self.data.get(self.pos).copied().ok_or_else(|| anyhow::anyhow!("msgpack: unexpected end"))
    }

    pub fn is_nil(&self) -> Result<bool> {
        Ok(self.peek()? == 0xc0)
    }

    /// Consumes a nil if present.
    pub fn nil(&mut self) -> Result<bool> {
        if self.is_nil()? {
            self.pos += 1;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn array_len(&mut self) -> Result<usize> {
        match self.byte()? {
            b @ 0x90..=0x9f => Ok((b & 0x0f) as usize),
            0xdc => Ok(u16::from_be_bytes(self.be()?) as usize),
            0xdd => Ok(u32::from_be_bytes(self.be()?) as usize),
            b => bail!("msgpack: expected array, got {b:#04x}"),
        }
    }

    pub fn int(&mut self) -> Result<i64> {
        let b = self.byte()?;
        Ok(match b {
            0x00..=0x7f => i64::from(b),
            0xe0..=0xff => i64::from(b as i8),
            0xcc => i64::from(self.byte()?),
            0xcd => i64::from(u16::from_be_bytes(self.be()?)),
            0xce => i64::from(u32::from_be_bytes(self.be()?)),
            0xcf => u64::from_be_bytes(self.be()?) as i64,
            0xd0 => i64::from(self.byte()? as i8),
            0xd1 => i64::from(i16::from_be_bytes(self.be()?)),
            0xd2 => i64::from(i32::from_be_bytes(self.be()?)),
            0xd3 => i64::from_be_bytes(self.be()?),
            _ => bail!("msgpack: expected int, got {b:#04x}"),
        })
    }

    pub fn opt_int(&mut self) -> Result<Option<i64>> {
        if self.nil()? { Ok(None) } else { self.int().map(Some) }
    }

    pub fn float(&mut self) -> Result<f64> {
        match self.peek()? {
            0xca => {
                self.pos += 1;
                Ok(f64::from(f32::from_be_bytes(self.be()?)))
            }
            0xcb => {
                self.pos += 1;
                Ok(f64::from_be_bytes(self.be()?))
            }
            _ => Ok(self.int()? as f64),
        }
    }

    pub fn opt_float(&mut self) -> Result<Option<f64>> {
        if self.nil()? { Ok(None) } else { self.float().map(Some) }
    }

    pub fn bool(&mut self) -> Result<bool> {
        match self.byte()? {
            0xc2 => Ok(false),
            0xc3 => Ok(true),
            b => bail!("msgpack: expected bool, got {b:#04x}"),
        }
    }

    pub fn str(&mut self) -> Result<&'a str> {
        let len = match self.byte()? {
            b @ 0xa0..=0xbf => (b & 0x1f) as usize,
            0xd9 => self.byte()? as usize,
            0xda => u16::from_be_bytes(self.be()?) as usize,
            0xdb => u32::from_be_bytes(self.be()?) as usize,
            b => bail!("msgpack: expected str, got {b:#04x}"),
        };
        Ok(std::str::from_utf8(self.take(len)?)?)
    }

    pub fn opt_str(&mut self) -> Result<Option<&'a str>> {
        if self.nil()? { Ok(None) } else { self.str().map(Some) }
    }

    /// Skips one generic value (must not contain APIMod settings).
    pub fn skip(&mut self) -> Result<()> {
        let b = self.byte()?;
        let skip_n = |r: &mut Self, n: usize| -> Result<()> {
            for _ in 0..n {
                r.skip()?;
            }
            Ok(())
        };
        match b {
            0x00..=0x7f | 0xe0..=0xff | 0xc0 | 0xc2 | 0xc3 => {}
            0x80..=0x8f => skip_n(self, 2 * (b & 0x0f) as usize)?,
            0x90..=0x9f => skip_n(self, (b & 0x0f) as usize)?,
            0xa0..=0xbf => {
                self.take((b & 0x1f) as usize)?;
            }
            0xc4 | 0xd9 => {
                let n = self.byte()? as usize;
                self.take(n)?;
            }
            0xc5 | 0xda => {
                let n = u16::from_be_bytes(self.be()?) as usize;
                self.take(n)?;
            }
            0xc6 | 0xdb => {
                let n = u32::from_be_bytes(self.be()?) as usize;
                self.take(n)?;
            }
            0xc7 => {
                let n = self.byte()? as usize;
                self.take(n + 1)?;
            }
            0xc8 => {
                let n = u16::from_be_bytes(self.be()?) as usize;
                self.take(n + 1)?;
            }
            0xc9 => {
                let n = u32::from_be_bytes(self.be()?) as usize;
                self.take(n + 1)?;
            }
            0xca => {
                self.take(4)?;
            }
            0xcb => {
                self.take(8)?;
            }
            0xcc | 0xd0 => {
                self.take(1)?;
            }
            0xcd | 0xd1 => {
                self.take(2)?;
            }
            0xce | 0xd2 => {
                self.take(4)?;
            }
            0xcf | 0xd3 => {
                self.take(8)?;
            }
            0xd4 => {
                self.take(2)?;
            }
            0xd5 => {
                self.take(3)?;
            }
            0xd6 => {
                self.take(5)?;
            }
            0xd7 => {
                self.take(9)?;
            }
            0xd8 => {
                self.take(17)?;
            }
            0xdc => {
                let n = u16::from_be_bytes(self.be()?) as usize;
                skip_n(self, n)?;
            }
            0xdd => {
                let n = u32::from_be_bytes(self.be()?) as usize;
                skip_n(self, n)?;
            }
            0xde => {
                let n = u16::from_be_bytes(self.be()?) as usize;
                skip_n(self, 2 * n)?;
            }
            0xdf => {
                let n = u32::from_be_bytes(self.be()?) as usize;
                skip_n(self, 2 * n)?;
            }
            0xc1 => bail!("msgpack: reserved byte"),
        }
        Ok(())
    }

    /// A primitive value as JSON (for mod settings).
    pub fn primitive_json(&mut self) -> Result<serde_json::Value> {
        use serde_json::Value as J;
        Ok(match self.peek()? {
            0xc0 => {
                self.pos += 1;
                J::Null
            }
            0xc2 | 0xc3 => J::Bool(self.bool()?),
            0xca | 0xcb => serde_json::json!(self.float()?),
            0xa0..=0xbf | 0xd9..=0xdb => J::String(self.str()?.to_owned()),
            0x00..=0x7f | 0xe0..=0xff | 0xcc..=0xcf | 0xd0..=0xd3 => serde_json::json!(self.int()?),
            _ => {
                self.skip()?;
                J::Null
            }
        })
    }

    /// `APIMod[]` as lazer's HTTP JSON shape (`[{acronym, settings}]`).
    pub fn api_mods(&mut self) -> Result<serde_json::Value> {
        if self.nil()? {
            return Ok(serde_json::json!([]));
        }
        let n = self.array_len()?;
        let mut mods = Vec::with_capacity(n);
        for _ in 0..n {
            let fields = self.array_len()?;
            let acronym = self.str()?.to_owned();
            let mut settings = serde_json::Map::new();
            if fields >= 2 && !self.nil()? {
                // ModSettingsDictionaryFormatter: count, then key/value pairs.
                let entries = self.array_len()?;
                for _ in 0..entries {
                    let key = self.str()?.to_owned();
                    settings.insert(key, self.primitive_json()?);
                }
            }
            for _ in 2..fields {
                self.skip()?;
            }
            let mut m = serde_json::json!({ "acronym": acronym });
            if !settings.is_empty() {
                m["settings"] = serde_json::Value::Object(settings);
            }
            mods.push(m);
        }
        Ok(serde_json::Value::Array(mods))
    }
}

#[derive(Default)]
pub struct Writer {
    pub buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn array(&mut self, n: usize) -> &mut Self {
        match n {
            0..=15 => self.buf.push(0x90 | n as u8),
            16..=0xffff => {
                self.buf.push(0xdc);
                self.buf.extend((n as u16).to_be_bytes());
            }
            _ => {
                self.buf.push(0xdd);
                self.buf.extend((n as u32).to_be_bytes());
            }
        }
        self
    }

    pub fn map(&mut self, n: usize) -> &mut Self {
        match n {
            0..=15 => self.buf.push(0x80 | n as u8),
            16..=0xffff => {
                self.buf.push(0xde);
                self.buf.extend((n as u16).to_be_bytes());
            }
            _ => {
                self.buf.push(0xdf);
                self.buf.extend((n as u32).to_be_bytes());
            }
        }
        self
    }

    pub fn nil(&mut self) -> &mut Self {
        self.buf.push(0xc0);
        self
    }

    pub fn int(&mut self, v: i64) -> &mut Self {
        match v {
            0..=0x7f => self.buf.push(v as u8),
            -32..=-1 => self.buf.push(v as i8 as u8),
            0x80..=0xff => self.buf.extend([0xcc, v as u8]),
            0x100..=0xffff => {
                self.buf.push(0xcd);
                self.buf.extend((v as u16).to_be_bytes());
            }
            0x1_0000..=0xffff_ffff => {
                self.buf.push(0xce);
                self.buf.extend((v as u32).to_be_bytes());
            }
            -0x80..=-33 => self.buf.extend([0xd0, v as i8 as u8]),
            -0x8000..=-0x81 => {
                self.buf.push(0xd1);
                self.buf.extend((v as i16).to_be_bytes());
            }
            -0x8000_0000..=-0x8001 => {
                self.buf.push(0xd2);
                self.buf.extend((v as i32).to_be_bytes());
            }
            _ => {
                self.buf.push(0xd3);
                self.buf.extend(v.to_be_bytes());
            }
        }
        self
    }

    pub fn str(&mut self, s: &str) -> &mut Self {
        let n = s.len();
        match n {
            0..=31 => self.buf.push(0xa0 | n as u8),
            32..=0xff => self.buf.extend([0xd9, n as u8]),
            0x100..=0xffff => {
                self.buf.push(0xda);
                self.buf.extend((n as u16).to_be_bytes());
            }
            _ => {
                self.buf.push(0xdb);
                self.buf.extend((n as u32).to_be_bytes());
            }
        }
        self.buf.extend(s.as_bytes());
        self
    }

    pub fn bool(&mut self, value: bool) -> &mut Self {
        self.buf.push(if value { 0xc3 } else { 0xc2 });
        self
    }

    pub fn float(&mut self, value: f64) -> &mut Self {
        self.buf.push(0xcb);
        self.buf.extend(value.to_be_bytes());
        self
    }

    pub fn opt_int(&mut self, value: Option<i64>) -> &mut Self {
        match value {
            Some(value) => self.int(value),
            None => self.nil(),
        }
    }

    pub fn union(&mut self, tag: i64) -> &mut Self {
        self.array(2).int(tag)
    }

    /// MessagePack-CSharp DateTimeOffset: UTC timestamp extension and offset minutes.
    pub fn datetime(&mut self, seconds: i64) -> &mut Self {
        self.array(2);
        if let Ok(seconds) = u32::try_from(seconds) {
            self.buf.extend([0xd6, 0xff]);
            self.buf.extend(seconds.to_be_bytes());
        } else {
            self.buf.extend([0xc7, 12, 0xff, 0, 0, 0, 0]);
            self.buf.extend(seconds.to_be_bytes());
        }
        self.int(0)
    }

    pub fn primitive(&mut self, value: &serde_json::Value) -> &mut Self {
        match value {
            serde_json::Value::Bool(v) => self.bool(*v),
            serde_json::Value::String(v) => self.str(v),
            serde_json::Value::Number(v) => match v.as_i64() {
                Some(v) => self.int(v),
                None => self.float(v.as_f64().unwrap_or_default()),
            },
            _ => self.nil(),
        }
    }

    pub fn api_mods(&mut self, mods: &serde_json::Value) -> &mut Self {
        let mods = mods.as_array().map(Vec::as_slice).unwrap_or_default();
        self.array(mods.len());
        for m in mods {
            self.array(2).str(m["acronym"].as_str().unwrap_or_default());
            let settings = m["settings"].as_object();
            self.array(settings.map_or(0, |s| s.len()));
            if let Some(settings) = settings {
                for (key, value) in settings {
                    self.str(key).primitive(value);
                }
            }
        }
        self
    }
    /// Appends an already-encoded value.
    pub fn raw(&mut self, bytes: &[u8]) -> &mut Self {
        self.buf.extend_from_slice(bytes);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_mod_settings_custom_format() {
        // [["DT", <1 entry: "speed_change", 1.5>], ["HD", []]]
        let mut bytes = vec![0x92, 0x92, 0xa2, b'D', b'T', 0x91, 0xac];
        bytes.extend(b"speed_change");
        bytes.push(0xcb);
        bytes.extend(1.5f64.to_be_bytes());
        bytes.extend([0x92, 0xa2, b'H', b'D', 0x90, 0xc0]);
        let mut r = Reader::new(&bytes);
        let mods = r.api_mods().unwrap();
        assert_eq!(mods, serde_json::json!([{"acronym": "DT", "settings": {"speed_change": 1.5}}, {"acronym": "HD"}]));
        // The trailing nil proves the reader stayed aligned.
        assert!(r.nil().unwrap());
    }

    #[test]
    fn int_encoding_roundtrip() {
        for v in [0, 1, 127, 128, 255, 256, 65535, 65536, -1, -32, -33, -128, -129, -40000, i64::from(i32::MIN), 1 << 40, -(1 << 40)] {
            let mut w = Writer::new();
            w.int(v);
            assert_eq!(Reader::new(&w.buf).int().unwrap(), v, "value {v}");
        }
    }
}
