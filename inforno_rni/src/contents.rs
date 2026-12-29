//! The contents, section 3.5: an SQLite image, compressed, in sealed blocks.
use crate::{
    Bytes, Error, Key, Result,
    crypto::{NONCE, TAG, derive, seal, unseal},
    layout::{BLOCK, Start},
};
use zeroize::Zeroizing;
use zstd::zstd_safe::{
    CCtx, CParameter, DCtx, DParameter, InBuffer, OutBuffer, zstd_sys::ZSTD_EndDirective,
};

/// Compression, as a record names it.
pub(crate) const NONE: u8 = 0;
pub(crate) const ZSTANDARD: u8 = 1;
/// The first bytes of an ordinary Zstandard frame. Another crate in the same
/// program may switch on the library's old frames, which start differently.
const FRAME: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
/// A frame may ask for a window of at most 8 MiB, so that it can't claim memory.
const WINDOW_LOG: u32 = 23;

fn block_nonce(number: u64, last: bool) -> [u8; NONCE] {
    let mut nonce = [0; NONCE];
    nonce[15..23].copy_from_slice(&number.to_be_bytes());
    nonce[23] = last.into();
    nonce
}

/// Adds sealed blocks to a file. A block is only sealed once it is known
/// whether another one follows.
struct Sealer<'a> {
    key: Key,
    number: u64,
    block: Bytes,
    out: &'a mut Vec<u8>,
}

impl<'a> Sealer<'a> {
    fn new(data_key: &Key, start: &Start, nonce: &[u8; 32], out: &'a mut Vec<u8>) -> Self {
        let block = Zeroizing::new(Vec::with_capacity(BLOCK + TAG));
        Self { key: derive(data_key, start, &[b"RNI1/content", nonce]), number: 0, block, out }
    }

    fn seal(&mut self, last: bool) -> Result<()> {
        seal(&self.key, &block_nonce(self.number, last), &[], &mut self.block)?;
        self.out.try_reserve(self.block.len()).map_err(|_| Error::Size)?;
        self.out.extend_from_slice(&self.block);
        self.block.clear();
        self.number += 1;
        Ok(())
    }
}

/// Compress and seal `image` at the end of `out`. Only sealed bytes ever
/// reach `out`, and there is no second copy of the image.
pub(crate) fn write(data_key: &Key, start: &Start, nonce: &[u8; 32], image: &[u8], out: &mut Vec<u8>) -> Result<()> {
    let failed = |_| Error::Compression;
    let mut frame = CCtx::try_create().ok_or(Error::Compression)?;
    frame.set_parameter(CParameter::CompressionLevel(3)).map_err(failed)?;
    frame.set_pledged_src_size(Some(image.len() as u64)).map_err(failed)?;
    let mut sealer = Sealer::new(data_key, start, nonce, out);
    let mut input = InBuffer::around(image);
    loop {
        let filled = sealer.block.len();
        sealer.block.resize(BLOCK, 0);
        let mut output = OutBuffer::around(&mut sealer.block[filled..]);
        let left = frame.compress_stream2(&mut output, &mut input, ZSTD_EndDirective::ZSTD_e_end).map_err(failed)?;
        let filled = filled + output.pos();
        sealer.block.truncate(filled);
        if left == 0 {
            return sealer.seal(true);
        }
        if sealer.block.len() == BLOCK {
            sealer.seal(false)?;
        }
    }
}

/// Memory for the image. It grows with the data that really arrives, up to
/// the length that the record names. Outgrown memory is wiped.
struct Image {
    bytes: Bytes,
    filled: usize,
    size: usize,
}

impl Image {
    fn grow(&mut self) -> Result<()> {
        let length = (self.bytes.len() * 2).max(BLOCK).min(self.size);
        let mut bytes = Zeroizing::new(Vec::new());
        bytes.try_reserve_exact(length).map_err(|_| Error::Size)?;
        bytes.extend_from_slice(&self.bytes[..self.filled]);
        bytes.resize(length, 0);
        self.bytes = bytes;
        Ok(())
    }

    fn push(&mut self, mut part: &[u8]) -> Result<()> {
        while !part.is_empty() {
            if self.filled == self.size {
                return Err(Error::Compression);
            }
            if self.filled == self.bytes.len() {
                self.grow()?;
            }
            let n = part.len().min(self.bytes.len() - self.filled);
            self.bytes[self.filled..self.filled + n].copy_from_slice(&part[..n]);
            self.filled += n;
            part = &part[n..];
        }
        Ok(())
    }

    /// Decompress `part`. True when the frame has ended.
    fn unpack(&mut self, frame: &mut DCtx<'_>, part: &[u8]) -> Result<bool> {
        let mut input = InBuffer::around(part);
        loop {
            if self.filled == self.bytes.len() && self.filled < self.size {
                self.grow()?;
            }
            let (from, before) = (input.pos(), self.filled);
            let mut output = OutBuffer::around(&mut self.bytes[before..]);
            let left = frame.decompress_stream(&mut output, &mut input).map_err(|_| Error::Compression)?;
            self.filled += output.pos();
            if left == 0 {
                // One frame, and nothing after it.
                return if input.pos() == part.len() { Ok(true) } else { Err(Error::Compression) };
            }
            if input.pos() == part.len() && self.filled < self.bytes.len() {
                return Ok(false);
            }
            // The image is full, but the frame goes on.
            if input.pos() == from && self.filled == before && self.filled == self.size {
                return if input.pos() == part.len() { Ok(false) } else { Err(Error::Compression) };
            }
        }
    }
}

/// Step 9 of opening. `sealed` is the whole contents, whose length `inspect`
/// has checked, and `size` the length of the image.
pub(crate) fn read(
    data_key: &Key, start: &Start, nonce: &[u8; 32], compression: u8, size: usize, sealed: &[u8],
) -> Result<Bytes> {
    let key = derive(data_key, start, &[b"RNI1/content", nonce]);
    let mut image = Image { bytes: Zeroizing::new(Vec::new()), filled: 0, size };
    let mut frame = DCtx::try_create().ok_or(Error::Compression)?;
    frame.set_parameter(DParameter::WindowLogMax(WINDOW_LOG)).map_err(|_| Error::Compression)?;
    let mut ended = false;
    let mut blocks = sealed.chunks(BLOCK + TAG).enumerate().peekable();
    while let Some((number, block)) = blocks.next() {
        let part = unseal(&key, &block_nonce(number as u64, blocks.peek().is_none()), &[], block)?;
        if compression == NONE {
            image.push(&part)?;
            continue;
        }
        if ended || number == 0 && !part.starts_with(&FRAME) {
            return Err(Error::Compression);
        }
        ended = image.unpack(&mut frame, &part)?;
    }
    if image.filled != size || compression != NONE && !ended {
        return Err(Error::Compression);
    }
    Ok(image.bytes)
}

/// Seal bytes as they are, without compression.
#[cfg(test)]
pub(crate) fn seal_plain(data_key: &Key, start: &Start, nonce: &[u8; 32], plain: &[u8], out: &mut Vec<u8>) {
    let mut sealer = Sealer::new(data_key, start, nonce, out);
    let mut blocks = plain.chunks(BLOCK).peekable();
    while let Some(block) = blocks.next() {
        sealer.block.extend_from_slice(block);
        sealer.seal(blocks.peek().is_none()).unwrap();
    }
}
