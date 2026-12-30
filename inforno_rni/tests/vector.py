"""An independent writer and reader of encrypted .rni containers.
Written from FORMAT_RNI.md alone. Shares no code with the crate.
Needs PyNaCl, argon2-cffi and zstandard.

vector.py        prints the test vectors, as lines of a name and hex. They are
                 made from fixed test constants, never from real secrets.
vector.py read   opens what `cargo run --example interop` writes."""
import hashlib, hmac, re, struct, sys
from argon2.low_level import hash_secret_raw, Type
from nacl.bindings import crypto_aead_xchacha20poly1305_ietf_decrypt as decrypt
from nacl.bindings import crypto_aead_xchacha20poly1305_ietf_encrypt as encrypt
from nacl.exceptions import CryptoError
from nacl.signing import SigningKey, VerifyKey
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
    def __init__(self, F):
        self.F = F

    @classmethod
    def new(cls, kind):
        return cls(b"RNI\0" + bytes([1, kind, 1, 1]) + fixed("id", 16) + fixed("salt", 16))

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
        """`members` starts with owner. Former ones have no entry."""
        owner = members[0]
        active = [m for m in members if not m["left"]]
        P8 = struct.pack("<IHH", number, len(slots), len(active))
        P = P8 + b"".join(slots)
        for m in active:
            tag = self.tag(m["secret"])
            plain = data + (bytes(32) if m["role"] == 3 else editors) + bytes(self.signer(owner["secret"]).verify_key) + m["id"]
            P += tag + box(self.K(m["secret"], b"RNI1/entry"), b"RNI1/entry" + self.F + P8 + tag, plain)
        store = b"".join(m["id"] + m["secret"] for m in active[1:])
        store = box(self.K(owner["secret"], b"RNI1/store"), b"RNI1/store" + self.F + P8, store)
        P += struct.pack("<I", len(store)) + store
        lines = struct.pack("<H", len(members))
        for m in members:
            name = m["name"].encode()
            lines += m["id"] + struct.pack("<BBHII", m["role"], 2 if m["left"] else 1, 0, m["joined"], m["left"])
            lines += bytes(self.signer(m["secret"]).verify_key) + struct.pack("<H", len(name)) + name
        signed = b"RNI1/access" + self.F + H(P) + lines
        self.list = H(signed)
        signature = self.signer(owner["secret"]).sign(signed).signature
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


class Refused(Exception):
    pass


def need(condition, why):
    if not condition:
        raise Refused(why)


def unbox(key, aad, data, why):
    try:
        return decrypt(data[24:], aad, data[:24], key)
    except (CryptoError, ValueError):
        raise Refused(why)


def check(public, message, signature, why):
    """libsodium refuses small-order keys and second spellings by itself."""
    try:
        VerifyKey(public).verify(message, signature)
    except (CryptoError, ValueError):
        raise Refused(why)


class Bytes:
    """Reads from the front, and never past the end."""
    def __init__(self, data):
        self.data, self.at = data, 0

    def take(self, n):
        need(self.at + n <= len(self.data), "too short")
        self.at += n
        return self.data[self.at - n:self.at]

    def number(self, form):
        return struct.unpack("<" + form, self.take(struct.calcsize("<" + form)))[0]

    def end(self):
        need(self.at == len(self.data), "bytes left over")


def bech32m(text):
    """The 32 bytes of a recovery key, BIP-350."""
    need(text in (text.lower(), text.upper()), "mixed case")
    name, _, rest = text.lower().rpartition("1")
    symbols = ["qpzry9x8gf2tvdw0s3jn54khce6mua7l".find(c) for c in rest]
    need(name == "rnikey" and -1 not in symbols and len(symbols) == 58, "not a recovery key")
    state = 1
    for value in [ord(c) >> 5 for c in name] + [0] + [ord(c) & 31 for c in name] + symbols:
        top = state >> 25
        state = (state & 0x1ffffff) << 5 ^ value
        for bit, generator in enumerate((0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3)):
            state ^= generator if top >> bit & 1 else 0
    need(state == 0x2bc830a3, "typing error")
    bits = int("".join(f"{symbol:05b}" for symbol in symbols[:-6]), 2)
    need(bits & 15 == 0, "wrong padding")
    return (bits >> 4).to_bytes(32, "big")


def credential(text):
    """Kind of slot, and what a person typed in its canonical form. Section 3.6."""
    text = "".join(text.split()).replace("-", "")
    if text.lower().startswith("rnikey"):
        return 2, bech32m(text)
    text = text.upper().replace("I", "1").replace("L", "1")
    need(len(text) == 14 and set(text) <= set("ABCDEFGHJKMNPQRSTUVWXYZ123456789"), "not an access code")
    return 1, text


def nickname(name):
    """Section 3.2, for everyone except the owner."""
    alike = name.replace(b"_", b"").translate(bytes.maketrans(b"03", b"oe")).replace(b"vv", b"w")
    return len(name) <= 60 and re.fullmatch(rb"[a-z0-9]+(_[a-z0-9]+)*", name) and b"owner" not in alike


class Opened:
    """Section 4, step by step. With `secret`, steps 3 and 4 are left out."""
    def __init__(self, file, text=None, secret=None):
        # 1: the start.
        need(file[:4] == b"RNI\0" and len(file) >= 64, "not an encrypted .rni")
        need(file[4] == 1 and file[5] in (1, 2) and file[6:8] == b"\1\1" and file[56:64] == bytes(8), "a newer version")
        A, S, C = struct.unpack("<IIQ", file[40:56])
        need(A <= 1 << 20 and (S - 42) % 256 == 0 and 1 <= (S - 42) // 256 <= 512, "length")
        need(C and (C % 65552 == 0 or C % 65552 > 16) and 64 + A + S + C == len(file), "length")
        c = self.container = Container(file[:40])
        F, block = c.F, file[64:64 + A]
        saves, contents = file[64 + A:64 + A + S], file[64 + A + S:]
        # 2: the access block.
        walk = Bytes(block)
        self.number, slot_count, count = walk.number("I"), walk.number("H"), walk.number("H")
        need(self.number and 1 <= slot_count <= 1024 and 1 <= count <= 256, "counts")
        P8, slots = block[:8], []
        for _ in range(slot_count):
            head = walk.take(8)
            length, = struct.unpack("<I", head[4:])
            need(24 <= length <= 4096 and length % 8 == 0, "length of a slot")
            need(head[0] not in (1, 2) or length == 128 and head[1:4] == bytes(3), "slot")
            slots.append(head + walk.take(length - 8))
        entries = [walk.take(168) for _ in range(count)]
        length = walk.number("I")
        need(length == 40 + 48 * (count - 1), "length of the owner's store")
        store = walk.take(length)
        P = block[:walk.at]
        sealed = walk.take(walk.number("I"))
        walk.end()
        # 3 and 4: the credential and its slot.
        if secret is None:
            kind, x = credential(text)
            x = c.stretch(x) if kind == 1 else x
            slot = [slot for slot in slots if slot[0] == kind and slot[24:56] == c.K(x, b"RNI1/locator")]
            need(slot, "wrong code, or no longer a member")
            slot, = slot
            secret = unbox(c.K(x, b"RNI1/slot"), b"RNI1/slot" + F + slot[:56], slot[56:], "slot")
            need(slot[8:24] == c.tag(secret), "tag of the slot")
        # 5: the entry and the list.
        self.secret, tag = secret, c.tag(secret)
        entry = [entry for entry in entries if entry[:16] == tag]
        need(entry, "wrong code, or no longer a member")
        entry, = entry
        entry = unbox(c.K(secret, b"RNI1/entry"), b"RNI1/entry" + F + P8 + tag, entry[16:], "entry")
        data, self.editors, owner_key, self.me = entry[:32], entry[32:64], entry[64:96], entry[96:]
        lines = unbox(c.K(data, b"RNI1/list"), b"RNI1/list" + F + P8, sealed, "list")
        lines, signature = lines[:-64], lines[-64:]
        signed = b"RNI1/access" + F + H(P) + lines
        check(owner_key, signed, signature, "list not signed by owner")
        self.members = self.read_list(lines, count)
        active = [m for m in self.members.values() if not m["left"]]
        owner, = [m for m in active if m["role"] == 1]
        me = self.members.get(self.me)
        need(me in active, "no longer a member")
        need(owner["key"] == owner_key and me["key"] == bytes(c.signer(secret).verify_key), "key")
        need((self.editors == bytes(32)) == (me["role"] == 3), "editors' key")
        if me is owner:
            self.check_store(P8, store, active, slots, entries)
        # 6: the list of saves.
        saves = unbox(c.K(data, b"RNI1/saves"), b"RNI1/saves" + F + H(block), saves, "saves")
        need(len(saves) == 2 + 256 * struct.unpack("<H", saves[:2])[0], "number of saves")
        self.records = [saves[at:at + 256] for at in range(2, len(saves), 256)]
        need(len(self.records) == 512 or self.records[0][88:120] == bytes(32), "the first saves are missing")
        before = None
        for record in self.records:
            number, list_number = struct.unpack("<Q", record[:8])[0], struct.unpack("<I", record[48:52])[0]
            author = self.members.get(record[24:40])
            need(author and author["role"] != 3, "saved by someone who may not save")
            need(author["joined"] <= list_number and (not author["left"] or list_number < author["left"]), "saved by someone who may not save")
            check(author["key"], b"RNI1/save" + F + record[:192], record[192:], "save not signed by its author")
            need(record[52] <= 1 and record[53:56] == bytes(3), "record")
            if before:
                need(record[88:120] == H(before[0]) and number > before[1] and list_number >= before[2], "order of the saves")
            before = record, number, list_number
        # 7: the newest save.
        need(list_number == self.number and record[56:88] == H(block) and record[120:152] == H(contents), "newest save")
        # 8: the contents.
        self.image = self.read_contents(data, record, contents)
        # 9: the marker. Whether it is a Folio isn't checked here.
        need(self.image.startswith(b"SQLite format 3\0"), "not a database")
        # What a device remembers, section 6, in the bytes that the crate stores.
        self.seen = b"\1" + F[8:24] + struct.pack("<I", self.number) + H(signed) + record

    def read_list(self, lines, count):
        walk, members = Bytes(lines), {}
        total = walk.number("H")
        for _ in range(total):
            id, role, status = walk.take(16), walk.number("B"), walk.number("B")
            zero, joined, left = walk.take(2), walk.number("I"), walk.number("I")
            key, name = walk.take(32), walk.take(walk.number("H"))
            need(role in (1, 2, 3) and zero == bytes(2), "line of the list")
            need(name == b"owner" if role == 1 else nickname(name), "nickname")
            need(1 <= joined <= self.number and (status, left) == (1, 0) or status == 2 and 1 <= joined < left <= self.number, "joined and left")
            members[id] = dict(role=role, joined=joined, left=left, key=key, name=name.decode())
        walk.end()
        active = [m["role"] for m in members.values() if not m["left"]]
        need(len({m["name"] for m in members.values() if not m["left"]}) == len(active), "the same nickname twice")
        need(len(members) == total and len(active) == count and active.count(1) == 1 and total - count <= 1024, "list")
        return members

    def check_store(self, P8, store, active, slots, entries):
        """Only for owner: does everyone in the list have a secret, an entry and a slot?"""
        c = self.container
        store = unbox(c.K(self.secret, b"RNI1/store"), b"RNI1/store" + c.F + P8, store, "owner's store")
        secrets = {store[at:at + 16]: store[at + 16:at + 48] for at in range(0, len(store), 48)}
        secrets[self.me] = self.secret
        for id, secret in secrets.items():
            need(self.members.get(id) in active and self.members[id]["key"] == bytes(c.signer(secret).verify_key), "owner's store")
        tags = sorted(map(c.tag, secrets.values()))
        need(len(tags) == len(active) and sorted(entry[:16] for entry in entries) == tags, "entries")
        need(sorted({slot[8:24] for slot in slots}) == tags, "slots")

    def read_contents(self, data, record, contents):
        c, nonce, size = self.container, record[152:184], struct.unpack("<Q", record[184:192])[0]
        key = c.K(data, b"RNI1/content" + nonce)
        blocks = [contents[at:at + 65552] for at in range(0, len(contents), 65552)]
        packed = b"".join(
            unbox(key, b"", bytes(15) + struct.pack(">Q", n) + bytes([n == len(blocks) - 1]) + block, "contents")
            for n, block in enumerate(blocks))
        if record[52] == 0:
            need(len(packed) == size, "length of the image")
            return packed
        try:
            frame = zstandard.get_frame_parameters(packed)
            need(frame.dict_id == 0 and frame.window_size <= 8 << 20, "frame")
            unpack = zstandard.ZstdDecompressor(max_window_size=8 << 20).decompressobj()
            image = unpack.decompress(packed)
        except zstandard.ZstdError:
            raise Refused("frame")
        need(unpack.eof and not unpack.unused_data and len(image) == size, "one frame of the right length")
        return image


def refused(*args, **kwargs):
    try:
        Opened(*args, **kwargs)
    except Refused as why:
        return str(why)


def read(lines):
    count = 0
    for line in lines:
        what, file, image, good, bad, members, seen = line.rstrip("\n").split("|")
        file = bytes.fromhex(file)
        for pair in good.split(","):
            text, name = pair.split("=")
            opened = Opened(file, text)
            assert opened.image.hex() == image, what
            assert opened.seen.hex() == seen, what
            assert opened.members[opened.me]["name"] == name, what
            listed = [f"{m['name']}:{m['role']}:{m['joined']}:{m['left']}" for m in opened.members.values()]
            assert listed == members.split(","), (what, listed, members)
        for text in filter(None, bad.split(",")):
            assert refused(file, text) == "wrong code, or no longer a member", what
        # A reader that takes anything would prove nothing.
        for at in range(0, len(file), max(1, len(file) // 200)):
            damaged = bytearray(file)
            damaged[at] ^= 1
            assert refused(bytes(damaged), secret=opened.secret), (what, at)
            assert refused(file[:at], secret=opened.secret), (what, at)
        count += 1
        print(f"{what}: list {opened.number}, {len(opened.records)} saves, {len(image) // 2} bytes")
    assert count, "nothing to read"
    print(f"All {count} containers are as FORMAT_RNI.md says.")


def write():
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
    c = Container.new(1)
    owner = member(1, "owner", 1)
    recovery = fixed("recovery", 32)
    x = c.stretch("AEUXM36KYSG899")
    data, nonce = fixed("data key", 32), fixed("contents", 32)
    access = c.access(1, [c.slot(1, x, owner["secret"]), c.slot(2, recovery, owner["secret"])], [owner], data, fixed("editors", 32))
    contents = c.contents(data, nonce, zstandard.ZstdCompressor(level=3).compress(image))
    show("one", c.file(data, access, [c.record(1, owner, TIME, 1, 1, access, None, contents, nonce, len(image))], contents))
    show("one_recovery", recovery)
    show("one_stretched", x)
    show("one_locator", c.K(x, b"RNI1/locator"))
    show("one_tag", c.tag(owner["secret"]))
    show("one_public", bytes(c.signer(owner["secret"]).verify_key))

    # A collection with everything: an editor, a reader, a former editor whose save
    # is still there, an unknown kind of slot, no compression, and wrong clocks.
    c = Container.new(2)
    owner, boris, vera = member(1, "owner", 1), member(2, "boris", 1), member(3, "vera", 2)
    eva = member(2, "eva", 1, left=2)
    recovery = fixed("recovery", 32)
    slots = [c.slot(1, c.stretch(code), m["secret"]) for m, code in [(owner, "RRRRRRRRRRRRRR"), (boris, "BBBBBBBBBBBBBB"), (vera, "VVVVVVVVVVVVVV")]]
    unknown = bytes([77, 1, 2, 3]) + struct.pack("<I", 160) + c.tag(boris["secret"]) + fixed("unknown", 64) + bytes(72)
    slots = [slots[0], c.slot(2, recovery, owner["secret"]), slots[1], unknown, slots[2]]
    data, nonce = fixed("data key", 32), fixed("contents", 32)
    access = c.access(2, slots, [owner, boris, vera, eva], data, fixed("editors", 32))
    contents = c.contents(data, nonce, image)
    first = c.record(3, eva, TIME + 9 * 31_536_000, 1, 1, b"an earlier access block", None, b"earlier contents", fixed("contents", 32), 4096)
    second = c.record(4, owner, TIME, 2, 1, access, first, b"other contents", fixed("contents", 32), 4096)
    third = c.record(9, boris, -1, 2, 0, access, second, contents, nonce, len(image))
    show("many", c.file(data, access, [first, second, third], contents))
    show("many_recovery", recovery)
    show("many_list", c.list)

    # Only the fingerprint of sealed contents at the edges of a block.
    F = b"RNI\0" + bytes([1, 1, 1, 1]) + bytes(range(32))
    c = Container(F)
    for size in (1, 65535, 65536, 65537, 131072, 131073):
        show(f"blocks_{size}", H(c.contents(bytes(range(32)), bytes(range(32, 64)), bytes(i % 251 for i in range(size)))))


if sys.argv[1:] == ["read"]:
    read(sys.stdin)
else:
    write()
