//! The building blocks of section 3. Only this module calls the libraries
//! that encrypt, stretch, hash and sign.
use crate::{Bytes, Error, Key, Result, layout::Start};
use argon2::{Algorithm, Argon2, Block, Params, Version};
use chacha20poly1305::{
    XChaCha20Poly1305,
    aead::{AeadInOut, KeyInit},
};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use sha2::{Digest, Sha512, Sha512_256};
use zeroize::Zeroizing;

pub(crate) const TAG: usize = 16;
pub(crate) const NONCE: usize = 24;

pub(crate) fn random(bytes: &mut [u8]) -> Result<()> {
    getrandom::fill(bytes).map_err(|_| Error::Random)
}

/// Random bytes that are no secret, such as an ID or a nonce.
pub(crate) fn fresh<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    random(&mut bytes)?;
    Ok(bytes)
}

pub(crate) fn fresh_key() -> Result<Key> {
    let mut key = Zeroizing::new([0; 32]);
    random(&mut *key)?;
    Ok(key)
}

/// `stretch(code)`. Slow on purpose, and it needs 64 MiB.
pub(crate) fn stretch(code: &str, salt: &[u8; 16]) -> Result<Key> {
    #[cfg(test)]
    crate::tests::STRETCHED.with(|n| n.set(n.get() + 1));
    let params = Params::new(65536, 3, 4, Some(32)).map_err(|_| Error::Derivation)?;
    let mut key = Zeroizing::new([0; 32]);
    let mut blocks = Zeroizing::new(Vec::new());
    blocks.try_reserve_exact(params.block_count()).map_err(|_| Error::Derivation)?;
    blocks.resize(params.block_count(), Block::default());
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into_with_memory(code.as_bytes(), salt, &mut key[..], blocks.as_mut_slice())
        .map_err(|_| Error::Derivation)?;
    Ok(key)
}

/// `H`, over the parts as if they were joined.
pub(crate) fn hash(parts: &[&[u8]]) -> [u8; 32] {
    let mut hash = Sha512_256::new();
    for part in parts {
        hash.update(part);
    }
    hash.finalize().into()
}

/// `K(secret, label)`. The label may come in parts.
pub(crate) fn derive<const N: usize>(secret: &[u8; 32], start: &Start, label: &[&[u8]]) -> Zeroizing<[u8; N]> {
    let mut out = Zeroizing::new([0; N]);
    hkdf::Hkdf::<Sha512>::new(Some(&start.id()), secret)
        .expand_multi_info(label, &mut *out)
        .expect("at most 32 bytes");
    out
}

/// `seal`. `data` becomes the sealed bytes. It needs room for the tag, or a
/// copy of the secret stays behind in memory.
pub(crate) fn seal(key: &Key, nonce: &[u8; NONCE], aad: &[&[u8]], data: &mut Vec<u8>) -> Result<()> {
    debug_assert!(data.capacity() >= data.len() + TAG);
    XChaCha20Poly1305::new((&**key).into())
        .encrypt_in_place(nonce.into(), &aad.concat(), data)
        .map_err(|_| Error::Size)
}

pub(crate) fn unseal(key: &Key, nonce: &[u8; NONCE], aad: &[&[u8]], sealed: &[u8]) -> Result<Bytes> {
    let mut data = Zeroizing::new(sealed.to_vec());
    XChaCha20Poly1305::new((&**key).into())
        .decrypt_in_place(nonce.into(), &aad.concat(), &mut *data)
        .map_err(|_| Error::Damaged)?;
    Ok(data)
}

/// A fresh nonce, then the sealed bytes.
pub(crate) fn seal_with_nonce(key: &Key, aad: &[&[u8]], plain: &[u8]) -> Result<Vec<u8>> {
    let mut data = Vec::with_capacity(plain.len() + TAG);
    data.extend_from_slice(plain);
    let nonce = fresh()?;
    if let Err(e) = seal(key, &nonce, aad, &mut data) {
        drop(Zeroizing::new(data));
        return Err(e);
    }
    Ok([&nonce[..], &data].concat())
}

pub(crate) fn unseal_with_nonce(key: &Key, aad: &[&[u8]], bytes: &[u8]) -> Result<Bytes> {
    let (nonce, sealed) = bytes.split_first_chunk().ok_or(Error::Damaged)?;
    unseal(key, nonce, aad, sealed)
}

fn signing_key(secret: &Key, start: &Start) -> SigningKey {
    SigningKey::from_bytes(&derive(secret, start, &[b"RNI1/sign"]))
}

/// The public key of whoever has this member secret. Never take it from
/// elsewhere when signing.
pub(crate) fn public_key(secret: &Key, start: &Start) -> [u8; 32] {
    signing_key(secret, start).verifying_key().to_bytes()
}

pub(crate) fn sign(secret: &Key, start: &Start, message: &[&[u8]]) -> [u8; 64] {
    signing_key(secret, start).sign(&message.concat()).to_bytes()
}

/// The library also accepts keys that aren't written in their canonical form.
pub(crate) fn verifying_key(bytes: &[u8; 32]) -> Result<VerifyingKey> {
    VerifyingKey::from_bytes(bytes).ok()
        .filter(|key| key.to_edwards().compress().as_bytes() == bytes)
        .ok_or(Error::Damaged)
}

/// Strict: no small-order keys, and only one spelling of a key or signature.
pub(crate) fn verify(key: &[u8; 32], message: &[&[u8]], signature: &[u8; 64]) -> Result<()> {
    verifying_key(key)?
        .verify_strict(&message.concat(), &Signature::from_bytes(signature))
        .map_err(|_| Error::Damaged)
}
