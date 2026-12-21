"""Independent RNE1 fixture via libsodium and libargon2. Test constants only."""
from argon2.low_level import hash_secret_raw, Type
from nacl.bindings import crypto_aead_xchacha20poly1305_ietf_encrypt as encrypt
import zstandard

# A synthetic one-page SQLite image, not a Folio. Pure codec test.
image = bytearray(512)
image[:16] = b"SQLite format 3\x00"
image[16:24] = bytes.fromhex("0200010100402020")
for offset, value in [(24, 1), (28, 1), (44, 4), (56, 1), (92, 1), (96, 3046000)]:
    image[offset:offset+4] = value.to_bytes(4, "big")
image[100:108] = bytes.fromhex("0d00000000020000")
frame = zstandard.ZstdCompressor(level=3).compress(image)
key = bytes(range(32))
backup = bytes(range(32, 64))
h = b"RNE\x00\x01\x01\x01\x01" + bytes(range(64, 80))
salt = bytes(range(80, 96))
pw = hash_secret_raw("test пароль".encode(), salt, 3, 65536, 4, 32, Type.ID, version=19)
nonce = bytes(range(96, 120))
h += salt + nonce + encrypt(key, b"RNE1/pass" + h + salt, nonce, pw)
nonce = bytes(range(120, 144))
h += nonce + encrypt(key, b"RNE1/recovery" + h[:24], nonce, backup)
nonce = bytes(range(144, 168))
h += len(image).to_bytes(4, "little") + len(frame).to_bytes(4, "little") + nonce
body = encrypt(frame, b"RNE1/body" + h[:24] + h[184:216], nonce, key)
nonce = bytes(range(168, 192))
h += nonce
h += encrypt(b"", b"RNE1/header" + h, nonce, key)
print(image.hex())
print((h + body).hex())
