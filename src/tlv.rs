/// Minimal BER-TLV builder (single-byte tags only, lengths <= 255).
/// PIV uses BER-TLV; this is sufficient for early scaffolding.
pub struct TlvWriter<'a> {
    out: &'a mut [u8],
    len: usize,
}

pub struct BufferOverflowError;

impl<'a> TlvWriter<'a> {
    pub fn new(out: &'a mut [u8]) -> Self {
        Self { out, len: 0 }
    }
    pub fn as_written(&self) -> &[u8] {
        &self.out[..self.len]
    }

    fn push(&mut self, b: u8) -> Result<(), BufferOverflowError> {
        if self.len >= self.out.len() {
            return Err(BufferOverflowError);
        }
        self.out[self.len] = b;
        self.len += 1;
        Ok(())
    }

    fn push_slice(&mut self, s: &[u8]) -> Result<(), BufferOverflowError> {
        if self.len + s.len() > self.out.len() {
            return Err(BufferOverflowError);
        }
        self.out[self.len..self.len + s.len()].copy_from_slice(s);
        self.len += s.len();
        Ok(())
    }

    /// Write TLV: [tag][len][value...], len must fit in one byte.
    pub fn tlv(&mut self, tag: u8, value: &[u8]) -> Result<(), BufferOverflowError> {
        if value.len() > 255 {
            return Err(BufferOverflowError);
        }
        self.push(tag)?;
        self.push(value.len() as u8)?;
        self.push_slice(value)?;
        Ok(())
    }

    /// Start a constructed TLV: writes tag+len placeholder, returns a frame you can finish.
    pub fn start_constructed(
        &mut self,
        tag: u8,
    ) -> Result<Constructed<'_, 'a>, BufferOverflowError> {
        self.push(tag)?;
        // reserve length byte
        let len_pos = self.len;
        self.push(0)?;
        Ok(Constructed {
            start: self.len,
            w: self,
            len_pos,
        })
    }
}

pub struct Constructed<'w, 'a> {
    w: &'w mut TlvWriter<'a>,
    len_pos: usize,
    start: usize,
}

impl<'w, 'a> Constructed<'w, 'a> {
    pub fn tlv(&mut self, tag: u8, value: &[u8]) -> Result<(), BufferOverflowError> {
        self.w.tlv(tag, value)
    }

    pub fn finish(self) -> Result<(), BufferOverflowError> {
        let content_len = self.w.len - self.start;
        if content_len > 255 {
            return Err(BufferOverflowError);
        }
        self.w.out[self.len_pos] = content_len as u8;
        Ok(())
    }
}
