//! Text forms of credentials. See "Credential text" in FORMAT.md.
use crate::{Error, Key, Result, random};
use bech32::{Bech32m, Hrp, primitives::decode::CheckedHrpstring};
use bip39::{Language, Mnemonic};
use zeroize::Zeroizing;

/// No I, L, O or 0: they are easy to confuse.
pub const CODE_ALPHABET: &[u8; 32] = b"ABCDEFGHJKMNPQRSTUVWXYZ123456789";
pub const CODE_LENGTH: usize = 14;
const HRP: &str = "rnekey";

/// What a person typed, recognized before any key derivation.
pub enum Credential {
    /// The canonical access code, passed to Argon2id as the passphrase.
    Code(Zeroizing<String>),
    Recovery(Key),
}

/// A new access code from 70 random bits.
pub fn access_code() -> Result<Zeroizing<String>> {
    let mut bytes = Zeroizing::new([0u8; 9]);
    random(&mut *bytes)?;
    Ok(code_from(&bytes))
}

/// The first 70 bits, five per symbol, most significant first.
fn code_from(bytes: &[u8; 9]) -> Zeroizing<String> {
    let mut padded = Zeroizing::new([0u8; 16]);
    padded[..9].copy_from_slice(bytes);
    let bits = Zeroizing::new(u128::from_be_bytes(*padded));
    let mut code = Zeroizing::new(String::with_capacity(CODE_LENGTH));
    for n in 0..CODE_LENGTH {
        let symbol = (*bits >> (123 - 5 * n)) & 31;
        code.push(CODE_ALPHABET[symbol as usize] as char);
    }
    code
}

fn compact(input: &str) -> Zeroizing<String> {
    Zeroizing::new(input.chars().filter(|c| !c.is_whitespace() && *c != '-').collect())
}

/// The canonical access code, or None if the text is not one.
pub fn canonical_code(input: &str) -> Option<Zeroizing<String>> {
    let mut code = Zeroizing::new(String::with_capacity(CODE_LENGTH));
    for c in compact(input).chars() {
        let c = match c.to_ascii_uppercase() {
            'I' | 'L' => '1',
            c => c,
        };
        if !c.is_ascii() || !CODE_ALPHABET.contains(&(c as u8)) {
            return None;
        }
        code.push(c);
    }
    (code.len() == CODE_LENGTH).then_some(code)
}

/// The recovery key as an `rnekey1…` Bech32m code.
pub fn recovery_code(key: &[u8; 32]) -> Zeroizing<String> {
    let hrp = Hrp::parse(HRP).expect("valid human-readable part");
    Zeroizing::new(bech32::encode_lower::<Bech32m>(hrp, key).expect("32 bytes always fit"))
}

/// The same recovery key as 24 BIP-39 English words separated by spaces.
pub fn recovery_words(key: &[u8; 32]) -> Zeroizing<String> {
    let mnemonic = Mnemonic::from_entropy_in(Language::English, key).expect("256 bits of entropy");
    let mut words = Zeroizing::new(String::new());
    for (n, word) in mnemonic.words().enumerate() {
        if n > 0 {
            words.push(' ');
        }
        words.push_str(word);
    }
    words
}

fn parse_words(input: &str) -> Result<Key> {
    let list = Language::English.word_list();
    let mut normalized = Zeroizing::new(String::new());
    for token in input.split_whitespace() {
        let token = Zeroizing::new(token.to_ascii_lowercase());
        if !token.is_ascii() {
            return Err(Error::Credential);
        }
        // Every English word is identified by its first four letters.
        let word = if token.len() >= 4 {
            let mut found = list.iter().filter(|w| w.get(..4) == token.get(..4));
            match (found.next(), found.next()) {
                (Some(word), None) if word.starts_with(&*token) => *word,
                _ => return Err(Error::Credential),
            }
        } else {
            *list.iter().find(|w| **w == *token).ok_or(Error::Credential)?
        };
        if !normalized.is_empty() {
            normalized.push(' ');
        }
        normalized.push_str(word);
    }
    let mnemonic =
        Mnemonic::parse_in_normalized(Language::English, &normalized).map_err(|_| Error::Credential)?;
    let (entropy, length) = mnemonic.to_entropy_array();
    let entropy = Zeroizing::new(entropy);
    if length != 32 {
        return Err(Error::Credential);
    }
    let mut key = Zeroizing::new([0; 32]);
    key.copy_from_slice(&entropy[..32]);
    Ok(key)
}

fn parse_code(input: &str) -> Result<Key> {
    let text = compact(input);
    let checked = CheckedHrpstring::new::<Bech32m>(&text).map_err(|_| Error::Credential)?;
    if !checked.hrp().as_str().eq_ignore_ascii_case(HRP) {
        return Err(Error::Credential);
    }
    let mut key = Zeroizing::new([0; 32]);
    let mut length = 0;
    for byte in checked.byte_iter() {
        if length == 32 {
            return Err(Error::Credential);
        }
        key[length] = byte;
        length += 1;
    }
    if length != 32 {
        return Err(Error::Credential);
    }
    Ok(key)
}

/// Recognize an access code or either spelling of a recovery key.
pub fn parse(input: &str) -> Result<Credential> {
    let input = input.trim();
    let is_code = compact(input).get(..HRP.len()).is_some_and(|start| start.eq_ignore_ascii_case(HRP));
    if input.split_whitespace().nth(1).is_some() && !is_code {
        if let Ok(key) = parse_words(input) {
            return Ok(Credential::Recovery(key));
        }
    }
    if is_code {
        return parse_code(input).map(Credential::Recovery);
    }
    if let Some(code) = canonical_code(input) {
        return Ok(Credential::Code(code));
    }
    Err(Error::Credential)
}

impl Credential {
    pub fn unlock(&self) -> crate::Unlock<'_> {
        match self {
            Credential::Code(code) => crate::Unlock::Passphrase(code),
            Credential::Recovery(key) => crate::Unlock::Recovery(key),
        }
    }
}

#[cfg(test)]
pub(crate) fn code_from_for_tests(bytes: &[u8; 9]) -> Zeroizing<String> {
    code_from(bytes)
}
