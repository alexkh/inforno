//! Statement signatures (design doc §5, §8): SSHSIG verification over a
//! statement's exact bytes, and the key fingerprints that name vaults.
//!
//! Behind the `verify` feature. The daemon uses this module to check every
//! `Hello`; a build tool that signs statements uses it to check each new
//! signature with the daemon's own code before publishing it, without
//! depending on the daemon. Apps don't need it.
//!
//! Only `ssh-ed25519` and `sk-ssh-ed25519@openssh.com` keys sign statements.
//! For security keys, a signature counts only with the "user present" flag.

use std::fmt;
use std::str::FromStr;

use ssh_key::{Algorithm, HashAlg, PublicKey, SshSig};

/// SSHSIG namespace of statements (§8).
pub const STATEMENT_NAMESPACE: &str = "vaultorno/statement";
/// SSHSIG namespace of succession statements (§8). Distinct from statements',
/// so neither kind of signature can stand in for the other.
pub const SUCCESSION_NAMESPACE: &str = "vaultorno/succession";
/// The "user present" bit in a security key's signature flags (§8).
const SK_USER_PRESENT: u8 = 0x01;
/// Length of an Ed25519 signature, after which a security key's flags follow.
const ED25519_SIGNATURE_LEN: usize = 64;

/// The SHA-256 fingerprint of a signing key. Its hex form names the key's
/// vault (§6).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyFingerprint(pub [u8; 32]);

impl KeyFingerprint {
    pub fn of(key: &PublicKey) -> KeyFingerprint {
        KeyFingerprint(
            key.fingerprint(HashAlg::Sha256)
                .sha256()
                .expect("a SHA-256 fingerprint has 32 bytes"),
        )
    }

    /// Parses `SHA256:<base64>`, as `ssh-keygen -l` prints it.
    pub fn parse(text: &str) -> Option<KeyFingerprint> {
        ssh_key::Fingerprint::from_str(text)
            .ok()?
            .sha256()
            .map(KeyFingerprint)
    }

    /// Lowercase hex: the vault name (§6).
    pub fn hex(&self) -> String {
        let mut s = String::with_capacity(64);
        for b in &self.0 {
            use std::fmt::Write;
            let _ = write!(&mut s, "{b:02x}");
        }
        s
    }

    /// The first 16 hex digits, where a shorter form helps people (§6).
    pub fn key_id(&self) -> String {
        self.hex()[..16].to_owned()
    }
}

impl fmt::Display for KeyFingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&ssh_key::Fingerprint::Sha256(self.0), f)
    }
}

impl fmt::Debug for KeyFingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// Who signed something that verified.
#[derive(Debug, Clone)]
pub struct SignedBy {
    pub key: PublicKey,
    pub fingerprint: KeyFingerprint,
}

/// Verifies an armored SSHSIG (`-----BEGIN SSH SIGNATURE-----`) over the
/// exact bytes of `message` for `namespace`. The signature carries its own
/// key; the caller decides what that key may do (§8).
pub fn verify_signature(
    namespace: &str,
    message: &[u8],
    armored: &str,
) -> Result<SignedBy, String> {
    let sig = SshSig::from_pem(armored.trim()).map_err(|e| format!("not an SSH signature: {e}"))?;
    let key = PublicKey::from(sig.public_key().clone());
    let algorithm = key.algorithm();
    if !matches!(algorithm, Algorithm::Ed25519 | Algorithm::SkEd25519) {
        return Err(format!(
            "{} keys can't sign statements; use ssh-ed25519 or sk-ssh-ed25519@openssh.com",
            algorithm.as_str()
        ));
    }
    if sig.algorithm() != algorithm {
        return Err("the signature's algorithm doesn't match its key".into());
    }
    if sig.namespace() != namespace {
        return Err(format!(
            "signature namespace is {:?}, not {namespace:?}",
            sig.namespace()
        ));
    }
    key.verify(namespace, message, &sig)
        .map_err(|_| "bad signature".to_owned())?;
    if algorithm == Algorithm::SkEd25519 {
        // The signature covers the authenticator's flags, but the library
        // doesn't look at them: a signature made without a touch is refused
        // here (§8).
        let flags = sig
            .signature_bytes()
            .get(ED25519_SIGNATURE_LEN)
            .copied()
            .unwrap_or(0);
        if flags & SK_USER_PRESENT == 0 {
            return Err("the security key signed without user presence (no touch)".into());
        }
    }
    let fingerprint = KeyFingerprint::of(&key);
    Ok(SignedBy { key, fingerprint })
}

/// Parses one OpenSSH public key line: type, base64 and optional comment.
pub fn parse_key_line(line: &str) -> Result<PublicKey, String> {
    PublicKey::from_openssh(line.trim()).map_err(|e| format!("not an OpenSSH public key: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ssh_key::private::Ed25519Keypair;
    use ssh_key::{LineEnding, PrivateKey, Signature, SigningKey};
    use std::fs;
    use std::path::PathBuf;

    /// Made with `ssh-keygen -t ed25519` and `ssh-keygen -Y sign -n
    /// vaultorno/statement` (OpenSSH 9.6, default hash SHA-512) over
    /// `{"hello":1}\n`.
    const REAL_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAGf35LBmeMKO1jMA9oUql/3dGOKq+QS9ISbJkDJzoRu vaultorno_test_key";
    const REAL_FINGERPRINT: &str = "SHA256:er8u9VfNuR0xkLRM0QgzXCYQOcmcBhHaj1lAkDj0+fA";
    const REAL_MESSAGE: &[u8] = b"{\"hello\":1}\n";
    const REAL_SIGNATURE: &str = "\
-----BEGIN SSH SIGNATURE-----
U1NIU0lHAAAAAQAAADMAAAALc3NoLWVkMjU1MTkAAAAgAZ/fksGZ4wo7WMwD2hSqX/d0Y4
qr5BL0hJsmQMnOhG4AAAATdmF1bHRvcm5vL3N0YXRlbWVudAAAAAAAAAAGc2hhNTEyAAAA
UwAAAAtzc2gtZWQyNTUxOQAAAEAe6UVP+5Con48967+eF839hRhs3ToKv7SQC37KjF1v9L
UHKTwZxswzQY8kR3CW1chH+YdvxuHvS7ieLDA+8WIL
-----END SSH SIGNATURE-----
";

    fn key(seed: u8) -> PrivateKey {
        PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]))
    }

    fn sign(key: &PrivateKey, namespace: &str, msg: &[u8]) -> String {
        SshSig::sign(key, namespace, HashAlg::Sha256, msg)
            .unwrap()
            .to_pem(LineEnding::LF)
            .unwrap()
    }

    fn raw_sign<S: SigningKey>(signer: &S, data: &[u8]) -> Signature {
        signer.try_sign(data).unwrap()
    }

    /// What a security key would produce: it signs SHA-256(application) ‖
    /// flags ‖ counter ‖ SHA-256(data) with an Ed25519 key.
    fn sk_sign(seed: u8, flags: u8, msg: &[u8]) -> (PublicKey, String) {
        use ssh_key::sha2::{Digest, Sha256};
        let inner = Ed25519Keypair::from_seed(&[seed; 32]);
        let public = ssh_key::public::SkEd25519::new(inner.public, "ssh:vaultorno_signing");
        let data = SshSig::signed_data(STATEMENT_NAMESPACE, HashAlg::Sha512, msg).unwrap();
        let counter = 7u32.to_be_bytes();
        let mut sk_data = Sha256::digest(public.application()).to_vec();
        sk_data.push(flags);
        sk_data.extend_from_slice(&counter);
        sk_data.extend_from_slice(&Sha256::digest(&data));
        let ed = raw_sign(&PrivateKey::from(inner), &sk_data);
        let mut bytes = ed.as_bytes().to_vec();
        bytes.push(flags);
        bytes.extend_from_slice(&counter);
        let signature = Signature::new(Algorithm::SkEd25519, bytes).unwrap();
        let key_data = ssh_key::public::KeyData::from(public);
        let sig = SshSig::new(
            key_data.clone(),
            STATEMENT_NAMESPACE,
            HashAlg::Sha512,
            signature,
        )
        .unwrap();
        (
            PublicKey::from(key_data),
            sig.to_pem(LineEnding::LF).unwrap(),
        )
    }

    #[test]
    fn verifies_a_real_ssh_keygen_signature() {
        let by = verify_signature(STATEMENT_NAMESPACE, REAL_MESSAGE, REAL_SIGNATURE).unwrap();
        assert_eq!(by.fingerprint.to_string(), REAL_FINGERPRINT);
        assert_eq!(
            by.fingerprint,
            KeyFingerprint::of(&parse_key_line(REAL_KEY).unwrap())
        );
        assert_eq!(
            KeyFingerprint::parse(REAL_FINGERPRINT),
            Some(by.fingerprint)
        );
        assert_eq!(by.fingerprint.hex().len(), 64);
        assert_eq!(by.fingerprint.key_id(), by.fingerprint.hex()[..16]);

        assert_eq!(
            verify_signature(STATEMENT_NAMESPACE, b"{\"hello\":2}\n", REAL_SIGNATURE).unwrap_err(),
            "bad signature"
        );
        assert!(
            verify_signature("file", REAL_MESSAGE, REAL_SIGNATURE)
                .unwrap_err()
                .contains("namespace")
        );
        assert!(
            verify_signature(STATEMENT_NAMESPACE, REAL_MESSAGE, "garbage")
                .unwrap_err()
                .contains("not an SSH signature")
        );
    }

    #[test]
    fn security_key_signatures_need_user_presence() {
        let msg = b"{\"statement\":true}";
        let (public, touched) = sk_sign(9, SK_USER_PRESENT, msg);
        let by = verify_signature(STATEMENT_NAMESPACE, msg, &touched).unwrap();
        assert_eq!(by.fingerprint, KeyFingerprint::of(&public));
        assert!(verify_signature(STATEMENT_NAMESPACE, b"other", &touched).is_err());

        let (_, untouched) = sk_sign(9, 0x04, msg);
        assert!(
            verify_signature(STATEMENT_NAMESPACE, msg, &untouched)
                .unwrap_err()
                .contains("user presence")
        );
    }

    #[test]
    fn plain_ed25519_signatures_verify_with_either_hash() {
        let k = key(1);
        let msg = b"statement bytes";
        let sig = sign(&k, STATEMENT_NAMESPACE, msg);
        let by = verify_signature(STATEMENT_NAMESPACE, msg, &sig).unwrap();
        assert_eq!(by.fingerprint, KeyFingerprint::of(k.public_key()));
        let sha512 = SshSig::sign(&k, STATEMENT_NAMESPACE, HashAlg::Sha512, msg)
            .unwrap()
            .to_pem(LineEnding::LF)
            .unwrap();
        assert!(verify_signature(STATEMENT_NAMESPACE, msg, &sha512).is_ok());
    }

    /// A real YubiKey (§8): the development key's
    /// `sk-ssh-ed25519@openssh.com` signature verifies, and one by a key
    /// made with `-O no-touch-required` is refused. Make the files with the
    /// commands below; the second key is for this test only, and signing
    /// with it must happen without a touch:
    ///
    /// ```sh
    /// ssh-keygen -t ed25519-sk -O application=ssh:vaultorno_signing -f ~/.ssh/vaultorno_sign_sk
    /// ssh-keygen -t ed25519-sk -O application=ssh:vaultorno_no_touch -O no-touch-required \
    ///     -f /tmp/vaultorno_no_touch_sk
    /// printf '{"format":1}\n' > /tmp/yk_message.json
    /// ssh-keygen -Y sign -f ~/.ssh/vaultorno_sign_sk -n vaultorno/statement \
    ///     < /tmp/yk_message.json > /tmp/yk_touch.sig        # touch the key
    /// ssh-keygen -Y sign -f /tmp/vaultorno_no_touch_sk -n vaultorno/statement \
    ///     < /tmp/yk_message.json > /tmp/yk_no_touch.sig     # don't touch
    ///
    /// VAULTORNO_YK_MESSAGE=/tmp/yk_message.json VAULTORNO_YK_SIG=/tmp/yk_touch.sig \
    /// VAULTORNO_YK_NO_TOUCH_SIG=/tmp/yk_no_touch.sig \
    /// VAULTORNO_YK_PUB=$HOME/.ssh/vaultorno_sign_sk.pub \
    ///     cargo test --release -p vaultorno --lib -- --ignored real_yubikey
    /// ```
    ///
    /// `VAULTORNO_YK_PUB` is optional; when set, the signature must be by
    /// that key.
    #[test]
    #[ignore]
    fn real_yubikey_signatures() {
        let path = |var: &str| {
            PathBuf::from(std::env::var_os(var).unwrap_or_else(|| panic!("{var} isn't set")))
        };
        let read = |var: &str| fs::read_to_string(path(var)).unwrap();
        let message = fs::read(path("VAULTORNO_YK_MESSAGE")).unwrap();
        let touched = read("VAULTORNO_YK_SIG");

        let by = verify_signature(STATEMENT_NAMESPACE, &message, &touched).unwrap();
        assert_eq!(
            by.key.algorithm(),
            Algorithm::SkEd25519,
            "not a security key's signature"
        );
        if std::env::var_os("VAULTORNO_YK_PUB").is_some() {
            let expected = parse_key_line(&read("VAULTORNO_YK_PUB")).unwrap();
            assert_eq!(by.fingerprint, KeyFingerprint::of(&expected));
        }
        let mut edited = message.clone();
        edited.push(b'\n');
        assert_eq!(
            verify_signature(STATEMENT_NAMESPACE, &edited, &touched).unwrap_err(),
            "bad signature"
        );
        assert!(
            verify_signature(SUCCESSION_NAMESPACE, &message, &touched)
                .unwrap_err()
                .contains("namespace")
        );

        let untouched = read("VAULTORNO_YK_NO_TOUCH_SIG");
        let err = verify_signature(STATEMENT_NAMESPACE, &message, &untouched).unwrap_err();
        assert!(err.contains("user presence"), "{err}");
    }
}
