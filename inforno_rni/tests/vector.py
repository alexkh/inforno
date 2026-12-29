"""Test vectors for encrypted .rni containers, written from FORMAT_RNI.md.
Shares no code with the crate. Fixed test constants, never real secrets.
Needs PyNaCl, argon2-cffi and zstandard. Prints lines of a name and hex."""
import hashlib, hmac, struct
from argon2.low_level import hash_secret_raw, Type
from nacl.bindings import crypto_aead_xchacha20poly1305_ietf_encrypt as encrypt
from nacl.signing import SigningKey
import zstandard

TIME = 1_800_000_000
count = 0


def fixed(name, n):
    """Different bytes for each use, and the same in each run."""
    global count
    count += 1
    return hashlib.sha512(f"{count} {name}".encode()).digest()[:n]


def H(data):
    return hashlib.new("sha512_256", data).digest()


def seal(key, nonce, aad, data):
    return encrypt(data, aad, nonce, key)


def box(key, aad, data):
    nonce = fixed("nonce", 24)
    return nonce + seal(key, nonce, aad, data)


class Container:
    def __init__(self, kind):
        self.F = b"RNI\0" + bytes([1, kind, 1, 1]) + fixed("id", 16) + fixed("salt", 16)

    def K(self, secret, label, n=32):
        prk = hmac.digest(self.F[8:24], secret, "sha512")
        return hmac.digest(prk, label + b"\1", "sha512")[:n]

    def stretch(self, code):
        return hash_secret_raw(code.encode(), self.F[24:40], 3, 65536, 4, 32, Type.ID, version=19)

    def tag(self, secret):
        return self.K(secret, b"RNI1/owner", 16)

    def signer(self, secret):
        return SigningKey(self.K(secret, b"RNI1/sign"))

    def slot(self, kind, x, secret):
        head = bytes([kind, 0, 0, 0]) + struct.pack("<I", 128) + self.tag(secret) + self.K(x, b"RNI1/locator")
        nonce = fixed("nonce", 24)
        return head + nonce + seal(self.K(x, b"RNI1/slot"), nonce, b"RNI1/slot" + self.F + head, secret)

    def access(self, number, slots, members, data, editors):
        """`members` starts with root. Former ones have no entry."""
        root = members[0]
        active = [m for m in members if not m["left"]]
        P8 = struct.pack("<IHH", number, len(slots), len(active))
        P = P8 + b"".join(slots)
        for m in active:
            tag = self.tag(m["secret"])
            plain = data + (bytes(32) if m["role"] == 3 else editors) + bytes(self.signer(root["secret"]).verify_key) + m["id"]
            P += tag + box(self.K(m["secret"], b"RNI1/entry"), b"RNI1/entry" + self.F + P8 + tag, plain)
        store = b"".join(m["id"] + m["secret"] for m in active[1:])
        store = box(self.K(root["secret"], b"RNI1/store"), b"RNI1/store" + self.F + P8, store)
        P += struct.pack("<I", len(store)) + store
        lines = struct.pack("<H", len(members))
        for m in members:
            name = m["name"].encode()
            lines += m["id"] + struct.pack("<BBHII", m["role"], 2 if m["left"] else 1, 0, m["joined"], m["left"])
            lines += bytes(self.signer(m["secret"]).verify_key) + struct.pack("<H", len(name)) + name
        signed = b"RNI1/access" + self.F + H(P) + lines
        self.list = H(signed)
        signature = self.signer(root["secret"]).sign(signed).signature
        lines = box(self.K(data, b"RNI1/list"), b"RNI1/list" + self.F + P8, lines + signature)
        return P + struct.pack("<I", len(lines)) + lines

    def record(self, number, author, time, list_number, compression, access, before, contents, nonce, size):
        body = struct.pack("<Q", number) + fixed("session", 16) + author["id"] + struct.pack("<qIBBBB", time, list_number, compression, 0, 0, 0)
        body += H(access) + (H(before) if before else bytes(32)) + H(contents) + nonce + struct.pack("<Q", size)
        return body + self.signer(author["secret"]).sign(b"RNI1/save" + self.F + body).signature

    def contents(self, data_key, nonce, packed):
        key = self.K(data_key, b"RNI1/content" + nonce)
        blocks = [packed[i:i + 65536] for i in range(0, len(packed), 65536)]
        return b"".join(
            seal(key, bytes(15) + struct.pack(">Q", i) + bytes([i == len(blocks) - 1]), b"", block)
            for i, block in enumerate(blocks))

    def file(self, data_key, access, records, contents):
        saves = box(self.K(data_key, b"RNI1/saves"), b"RNI1/saves" + self.F + H(access),
                    struct.pack("<H", len(records)) + b"".join(records))
        return self.F + struct.pack("<IIQ", len(access), len(saves), len(contents)) + bytes(8) + access + saves + contents


def member(role, name, joined, left=0):
    return dict(id=fixed("member", 16), role=role, name=name, joined=joined, left=left, secret=fixed("secret", 32))


def show(name, data):
    print(name, data.hex())


# A synthetic one-page SQLite image, not a Folio.
image = bytearray(512)
image[:16] = b"SQLite format 3\x00"
image[16:24] = bytes.fromhex("0200010100402020")
for offset, value in [(24, 1), (28, 1), (44, 4), (56, 1), (92, 1), (96, 3046000)]:
    image[offset:offset + 4] = value.to_bytes(4, "big")
image[100:108] = bytes.fromhex("0d00000000020000")
image = bytes(image)
show("image", image)

# One Folio, one member, one save.
c = Container(1)
root = member(1, "Alex", 1)
recovery = fixed("recovery", 32)
x = c.stretch("AEUXM36KYSG899")
data, nonce = fixed("data key", 32), fixed("contents", 32)
access = c.access(1, [c.slot(1, x, root["secret"]), c.slot(2, recovery, root["secret"])], [root], data, fixed("editors", 32))
contents = c.contents(data, nonce, zstandard.ZstdCompressor(level=3).compress(image))
show("one", c.file(data, access, [c.record(1, root, TIME, 1, 1, access, None, contents, nonce, len(image))], contents))
show("one_recovery", recovery)
show("one_stretched", x)
show("one_locator", c.K(x, b"RNI1/locator"))
show("one_tag", c.tag(root["secret"]))
show("one_public", bytes(c.signer(root["secret"]).verify_key))

# A collection with everything: an editor, a reader, a former editor whose save
# is still there, an unknown kind of slot, no compression, and wrong clocks.
c = Container(2)
root, boris, vera = member(1, "Alex", 1), member(2, "Борис", 1), member(3, "Vera", 2)
eva = member(2, "Eva", 1, left=2)
recovery = fixed("recovery", 32)
slots = [c.slot(1, c.stretch(code), m["secret"]) for m, code in [(root, "RRRRRRRRRRRRRR"), (boris, "BBBBBBBBBBBBBB"), (vera, "VVVVVVVVVVVVVV")]]
unknown = bytes([77, 1, 2, 3]) + struct.pack("<I", 160) + c.tag(boris["secret"]) + fixed("unknown", 64) + bytes(72)
slots = [slots[0], c.slot(2, recovery, root["secret"]), slots[1], unknown, slots[2]]
data, nonce = fixed("data key", 32), fixed("contents", 32)
access = c.access(2, slots, [root, boris, vera, eva], data, fixed("editors", 32))
contents = c.contents(data, nonce, image)
first = c.record(3, eva, TIME + 9 * 31_536_000, 1, 1, b"an earlier access block", None, b"earlier contents", fixed("contents", 32), 4096)
second = c.record(4, root, TIME, 2, 1, access, first, b"other contents", fixed("contents", 32), 4096)
third = c.record(9, boris, -1, 2, 0, access, second, contents, nonce, len(image))
show("many", c.file(data, access, [first, second, third], contents))
show("many_recovery", recovery)
show("many_list", c.list)

# Only the fingerprint of sealed contents at the edges of a block.
F = b"RNI\0" + bytes([1, 1, 1, 1]) + bytes(range(32))
c.F = F
for size in (1, 65535, 65536, 65537, 131072, 131073):
    show(f"blocks_{size}", H(c.contents(bytes(range(32)), bytes(range(32, 64)), bytes(i % 251 for i in range(size)))))
