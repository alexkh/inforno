//! Draft RNE1 byte codec. No filesystem access, device drivers or browser bindings.
//! Validate decrypted bytes with inforno_folio::image::decode before use.
use argon2::{Algorithm, Argon2, Block, Params, Version};
use chacha20poly1305::{
    XChaCha20Poly1305,
    aead::{AeadInOut, KeyInit},
};
use zeroize::Zeroizing;
use zstd::zstd_safe;

const MAGIC: &[u8; 8] = b"RNE\0\x01\x01\x01\x01";
const SLOTS: usize = 184;
const HEADER: usize = 256;
const TAG: usize = 16;
const MAX_PACKED: usize = 65 * 1024 * 1024;
pub const MAX_IMAGE: usize = 64 * 1024 * 1024;
pub const MAX_FILE: usize = HEADER + MAX_PACKED + TAG;
pub type Key = Zeroizing<[u8; 32]>;
type Bytes = Zeroizing<Vec<u8>>;
type Result<T> = std::result::Result<T, Error>;

pub mod credential;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("not an RNE container")]
    Format,
    #[error("unsupported RNE version or algorithms")]
    Unsupported,
    #[error("invalid or excessive size")]
    Size,
    #[error("passphrase must be 1 to 1024 UTF-8 bytes")]
    Passphrase,
    #[error("secure randomness unavailable")]
    Random,
    #[error("unable to derive a key")]
    Derivation,
    #[error("incorrect credential or damaged container")]
    Authentication,
    #[error("not an access code or recovery key")]
    Credential,
    #[error("invalid Zstandard frame or compression failure")]
    Compression,
    #[error("not a SQLite image")]
    Image,
}

/// Either credential works independently. Keep recovery bytes outside the file.
pub enum Unlock<'a> {
    Passphrase(&'a str),
    Recovery(&'a [u8; 32]),
}

/// Drop on lock. Never persist or log this value.
pub struct Session {
    slots: [u8; SLOTS],
    key: Key,
}

fn random(bytes: &mut [u8]) -> Result<()> {
    getrandom::fill(bytes).map_err(|_| Error::Random)
}

fn derive(pass: &str, salt: &[u8]) -> Result<Key> {
    if !(1..=1024).contains(&pass.len()) {
        return Err(Error::Passphrase);
    }
    let params = Params::new(65536, 3, 4, Some(32)).map_err(|_| Error::Derivation)?;
    let mut key = Zeroizing::new([0; 32]);
    let mut blocks = Zeroizing::new(Vec::new());
    blocks
        .try_reserve_exact(params.block_count())
        .map_err(|_| Error::Derivation)?;
    blocks.resize(params.block_count(), Block::default());
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into_with_memory(pass.as_bytes(), salt, &mut key[..], blocks.as_mut_slice())
        .map_err(|_| Error::Derivation)?;
    Ok(key)
}

// Nonce and tag lengths are fixed by the layout. Call only on checked slices.
fn seal(key: &[u8; 32], nonce: &[u8], aad: &[u8], data: &mut Vec<u8>) -> Result<()> {
    XChaCha20Poly1305::new(key.into())
        .encrypt_in_place(nonce.try_into().map_err(|_| Error::Size)?, aad, data)
        .map_err(|_| Error::Authentication)
}

fn unseal(key: &[u8; 32], nonce: &[u8], aad: &[u8], input: &[u8]) -> Result<Bytes> {
    let mut data = Zeroizing::new(input.to_vec());
    XChaCha20Poly1305::new(key.into())
        .decrypt_in_place(nonce.try_into().map_err(|_| Error::Size)?, aad, &mut *data)
        .map_err(|_| Error::Authentication)?;
    Ok(data)
}

fn body_aad(h: &[u8]) -> Vec<u8> {
    [b"RNE1/body".as_slice(), &h[..24], &h[184..216]].concat()
}

fn sign_header(h: &mut [u8], key: &[u8; 32]) -> Result<()> {
    random(&mut h[216..240])?;
    let mut tag = Vec::new();
    seal(
        key,
        &h[216..240],
        &[b"RNE1/header".as_slice(), &h[..240]].concat(),
        &mut tag,
    )?;
    h[240..256].copy_from_slice(&tag);
    Ok(())
}

fn length(bytes: &[u8]) -> usize {
    u32::from_le_bytes(bytes.try_into().expect("four-byte field")) as usize
}

fn inspect(file: &[u8]) -> Result<usize> {
    if !file.starts_with(&MAGIC[..4]) {
        return Err(Error::Format);
    }
    if !(HEADER + TAG + 1..=MAX_FILE).contains(&file.len()) {
        return Err(Error::Size);
    }
    if !file.starts_with(MAGIC) {
        return Err(Error::Unsupported);
    }
    let n = length(&file[184..188]);
    let c = length(&file[188..192]);
    if !(512..=MAX_IMAGE).contains(&n) || c != file.len() - HEADER - TAG {
        return Err(Error::Size);
    }
    Ok(n)
}

fn unpack(frame: &[u8], n: usize) -> Result<Bytes> {
    if !frame.starts_with(&[0x28, 0xb5, 0x2f, 0xfd])
        || zstd_safe::find_frame_compressed_size(frame) != Ok(frame.len())
        || zstd_safe::get_frame_content_size(frame).ok() != Some(Some(n as u64))
        || zstd_safe::get_dict_id_from_frame(frame).is_some()
    {
        return Err(Error::Compression);
    }
    // One-shot decode uses the caller's bounded output as the history buffer.
    let mut out = Zeroizing::new(vec![0; n]);
    if zstd::bulk::decompress_to_buffer(frame, out.as_mut_slice())
        .map_err(|_| Error::Compression)?
        != n
    {
        return Err(Error::Compression);
    }
    if !out.starts_with(b"SQLite format 3\0") {
        return Err(Error::Image);
    }
    Ok(out)
}

impl Session {
    /// Return the unlocked session and the only copy of the recovery key.
    pub fn create(pass: &str) -> Result<(Self, Key)> {
        let mut session = Self {
            slots: [0; SLOTS],
            key: Zeroizing::new([0; 32]),
        };
        random(&mut *session.key)?;
        session.slots[..8].copy_from_slice(MAGIC);
        random(&mut session.slots[8..24])?;
        session.set_passphrase(pass)?;
        let recovery = session.set_recovery()?;
        Ok((session, recovery))
    }

    fn set_recovery(&mut self) -> Result<Key> {
        let mut recovery = Zeroizing::new([0; 32]);
        random(&mut *recovery)?;
        let h = &mut self.slots;
        random(&mut h[112..136])?;
        let mut wrapped = Zeroizing::new(self.key.to_vec());
        wrapped.reserve_exact(TAG);
        seal(
            &recovery,
            &h[112..136],
            &[b"RNE1/recovery".as_slice(), &h[..24]].concat(),
            &mut wrapped,
        )?;
        h[136..184].copy_from_slice(&wrapped);
        Ok(recovery)
    }

    fn copy(&self) -> Self {
        Self {
            slots: self.slots,
            key: self.key.clone(),
        }
    }

    /// The same document with a new passphrase slot, effective in its next save.
    /// Keep using `self` until a container saved by the result is stored.
    pub fn with_passphrase(&self, pass: &str) -> Result<Self> {
        let mut next = self.copy();
        next.set_passphrase(pass)?;
        Ok(next)
    }

    /// The same document with a new recovery slot and the only copy of its key.
    /// Keep using `self` until a container saved by the result is stored.
    pub fn with_new_recovery(&self) -> Result<(Self, Key)> {
        let mut next = self.copy();
        let recovery = next.set_recovery()?;
        Ok((next, recovery))
    }

    /// Take the key slots of a newer save of the same document, so this
    /// session cannot restore a credential that was replaced elsewhere.
    pub fn adopt_slots(&mut self, newer: &[u8]) -> Result<()> {
        inspect(newer)?;
        if newer[8..24] != self.slots[8..24] {
            return Err(Error::Authentication);
        }
        unseal(
            &self.key,
            &newer[216..240],
            &[b"RNE1/header".as_slice(), &newer[..240]].concat(),
            &newer[240..256],
        )?;
        self.slots.copy_from_slice(&newer[..SLOTS]);
        Ok(())
    }

    fn set_passphrase(&mut self, pass: &str) -> Result<()> {
        let h = &mut self.slots;
        random(&mut h[24..64])?;
        let wrapping = derive(pass, &h[24..40])?;
        let mut wrapped = Zeroizing::new(self.key.to_vec());
        wrapped.reserve_exact(TAG);
        seal(
            &wrapping,
            &h[40..64],
            &[b"RNE1/pass".as_slice(), &h[..40]].concat(),
            &mut wrapped,
        )?;
        h[64..112].copy_from_slice(&wrapped);
        Ok(())
    }

    /// Save a validated, complete SQLite image without running Argon2 again.
    pub fn save(&self, image: &[u8]) -> Result<Vec<u8>> {
        if !(512..=MAX_IMAGE).contains(&image.len()) {
            return Err(Error::Size);
        }
        if !image.starts_with(b"SQLite format 3\0") {
            return Err(Error::Image);
        }
        let mut data =
            Zeroizing::new(zstd::bulk::compress(image, 3).map_err(|_| Error::Compression)?);
        if data.len() > MAX_PACKED {
            return Err(Error::Size);
        }
        // Sealing appends the tag. Avoid leaving a freed compressed copy.
        data.reserve_exact(TAG);
        let mut h = vec![0; HEADER];
        h[..SLOTS].copy_from_slice(&self.slots);
        h[184..188].copy_from_slice(&(image.len() as u32).to_le_bytes());
        h[188..192].copy_from_slice(&(data.len() as u32).to_le_bytes());
        random(&mut h[192..216])?;
        seal(&self.key, &h[192..216], &body_aad(&h), &mut data)?;
        sign_header(&mut h, &self.key)?;
        h.extend_from_slice(&data);
        Ok(h)
    }

    /// Authentication precedes decompression. SQLite validation is the caller's responsibility.
    pub fn open(file: &[u8], unlock: Unlock<'_>) -> Result<(Self, Bytes)> {
        let n = inspect(file)?;
        let raw = match unlock {
            Unlock::Passphrase(pass) => unseal(
                &*derive(pass, &file[24..40])?,
                &file[40..64],
                &[b"RNE1/pass".as_slice(), &file[..40]].concat(),
                &file[64..112],
            )?,
            Unlock::Recovery(key) => unseal(
                key,
                &file[112..136],
                &[b"RNE1/recovery".as_slice(), &file[..24]].concat(),
                &file[136..184],
            )?,
        };
        let mut key = Zeroizing::new([0; 32]);
        key.copy_from_slice(&raw);
        unseal(
            &key,
            &file[216..240],
            &[b"RNE1/header".as_slice(), &file[..240]].concat(),
            &file[240..256],
        )?;
        let frame = unseal(&key, &file[192..216], &body_aad(file), &file[HEADER..])?;
        let image = unpack(&frame, n)?;
        let mut slots = [0; SLOTS];
        slots.copy_from_slice(&file[..SLOTS]);
        Ok((Self { slots, key }, image))
    }

    /// Rewrap the same data key. Invalidate older sessions before continuing.
    pub fn change_passphrase(
        file: &[u8],
        unlock: Unlock<'_>,
        new: &str,
    ) -> Result<(Self, Vec<u8>)> {
        let (mut session, _) = Self::open(file, unlock)?;
        session.set_passphrase(new)?;
        let mut updated = file.to_vec();
        updated[..SLOTS].copy_from_slice(&session.slots);
        sign_header(&mut updated, &session.key)?;
        Ok((session, updated))
    }
}

#[cfg(test)]
mod tests;
