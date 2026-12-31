// All state is origin-local. Listing names does not pull the images into RAM.
import { isEncrypted } from "./rni.js";

export function openStore() {
    return new Promise((resolve, reject) => {
        const request = indexedDB.open("inforno", 1);
        request.onupgradeneeded = () => {
            const db = request.result;
            db.createObjectStore("folios", { keyPath: "id" });
            db.createObjectStore("images");
            db.createObjectStore("state");
        };
        request.onerror = () => reject(request.error);
        request.onblocked = () => reject("storage");
        request.onsuccess = () => {
            const db = request.result;
            db.onversionchange = () => db.close();
            resolve(db);
        };
    });
}

function transaction(db, stores, mode, work) {
    return new Promise((resolve, reject) => {
        const tx = db.transaction(stores, mode);
        let reason;
        const abort = error => {
            reason = error;
            tx.abort();
        };
        tx.onabort = () => reject(reason || tx.error || "storage");
        const result = work(name => tx.objectStore(name), abort);
        tx.oncomplete = () => resolve(result?.());
    });
}

// Browsers limit the size of a single value, Chromium in a private window to 127 MiB. So a
// large image is in parts, under the keys `[id, 0]`, `[id, 1]` and so on. Its own key has
// only the length. One transaction has them all, or none.
const PART = 64 * 1024 * 1024;
const partsOf = id => IDBKeyRange.bound([id], [id, []]);

function putImage(images, id, bytes, abort) {
    images.delete(partsOf(id));
    if (bytes.length <= PART) return images.put(bytes, id);
    images.put({ length: bytes.length }, id);
    // One after the other, so that the page can draw in between.
    const next = at => {
        if (at * PART >= bytes.length) return;
        try {
            images.put(bytes.slice(at * PART, (at + 1) * PART), [id, at]).onsuccess = () => next(at + 1);
        } catch (error) {
            abort(error); // no memory for the part
        }
    };
    next(0);
}

function getImage(images, id, done, abort) {
    images.get(id).onsuccess = ({ target: { result } }) => {
        if (!result || result instanceof Uint8Array) return done(result);
        let bytes;
        try {
            bytes = new Uint8Array(result.length);
        } catch (error) {
            return abort(error);
        }
        const next = at => {
            if (at * PART >= bytes.length) return done(bytes);
            images.get([id, at]).onsuccess = ({ target }) => {
                if (!target.result) return abort("missing");
                bytes.set(target.result, at * PART);
                next(at + 1);
            };
        };
        next(0);
    };
}

function dropImage(images, id) {
    images.delete(id);
    images.delete(partsOf(id));
}

export function list(db) {
    return transaction(db, ["folios"], "readonly", store => {
        const rows = store("folios").getAll();
        return () => rows.result.sort((a, b) => b.modified - a.modified);
    });
}

// A record without its image, or the one that was open last.
export function row(db, id) {
    return transaction(db, ["state", "folios"], "readonly", store => {
        let found;
        const read = key => { if (key) found = store("folios").get(key); };
        if (id) read(id);
        else {
            const last = store("state").get("last");
            last.onsuccess = () => read(last.result);
        }
        return () => found?.result;
    });
}

export function load(db, id) {
    return transaction(db, ["state", "folios", "images"], "readonly", (store, abort) => {
        let result;
        function read(key) {
            if (!key) return;
            const meta = store("folios").get(key);
            getImage(store("images"), key, bytes => {
                if (!meta.result || !bytes) return abort("missing");
                result = { meta: meta.result, bytes };
            }, abort);
        }
        if (id) read(id);
        else {
            const last = store("state").get("last");
            last.onsuccess = () => read(last.result);
        }
        return () => result;
    });
}

export function select(db, id) {
    return transaction(db, ["state"], "readwrite", store => {
        store("state").put(id, "last");
    });
}

// IndexedDB serializes overlapping read/write transactions across tabs.
// Compare and advance the revision in the SAME transaction as the image.
// A record marked encrypted only ever receives an encrypted container.
// `meta.place` is there for a Folio from a folder: the file, how it looked
// last, and whether this copy has changes that aren't in it yet. `read` says
// that these bytes come from the file right now.
export async function write(db, meta, bytes, read = false) {
    // Chromium refuses its first half gigabyte or so with a `DataError`, while it still finds
    // out how much it may put on the disk. A little later it takes the same.
    for (const wait of [1000, 3000, 8000]) {
        try {
            return await writeOnce(db, meta, bytes, read);
        } catch (error) {
            if (error?.name !== "DataError" || bytes.length <= PART) throw error;
        }
        await new Promise(done => setTimeout(done, wait));
    }
    return writeOnce(db, meta, bytes, read);
}

function writeOnce(db, meta, bytes, read) {
    return transaction(db, ["folios", "images", "state"], "readwrite", (store, abort) => {
        const rows = store("folios");
        const current = rows.get(meta.id);
        const next = { ...meta, revision: meta.revision + 1, modified: Date.now(), size: bytes.length };
        current.onsuccess = () => {
            if ((current.result?.revision ?? 0) !== meta.revision) return abort("conflict");
            if (meta.place && !read) next.place = { ...meta.place, ...current.result?.place, pending: true };
            const secure = meta.kind || current.result?.kind;
            if (secure && (meta.kind !== "rni" || !isEncrypted(bytes))) return abort("downgrade");
            try {
                rows.put(next);
                putImage(store("images"), meta.id, bytes, abort);
                if (!meta.revision && !read) store("state").put(meta.id, "last");
            } catch (error) {
                abort(error);
            }
        };
        return () => next;
    });
}

// Remember which chat is open. The Folio didn't change, so its revision and
// its date stay. If another tab has saved it, that tab's choice stays too.
export function visit(db, meta, navigation) {
    return transaction(db, ["folios"], "readwrite", store => {
        const rows = store("folios");
        const current = rows.get(meta.id);
        current.onsuccess = () => {
            const row = current.result;
            if (row?.revision === meta.revision && !row.kind) rows.put({ ...row, navigation });
        };
    });
}

// The copy with this revision is in the file now. Returns the record as it is.
export function placed(db, meta, stamp) {
    return transaction(db, ["folios"], "readwrite", store => {
        const rows = store("folios");
        const current = rows.get(meta.id);
        let row;
        current.onsuccess = () => {
            row = current.result;
            if (!row?.place) return;
            row.place = { ...row.place, ...stamp, pending: row.revision !== meta.revision };
            rows.put(row);
        };
        return () => row;
    });
}

// Only the name in this browser changes, not the Folio.
export function rename(db, id, name) {
    return transaction(db, ["folios"], "readwrite", store => {
        const rows = store("folios");
        const current = rows.get(id);
        current.onsuccess = () => {
            if (current.result) rows.put({ ...current.result, name });
        };
    });
}

// Drop the copy of a Folio that is complete in its folder. A credential that
// was remembered for it stays.
export function drop(db, id) {
    return transaction(db, ["folios", "images"], "readwrite", store => {
        const current = store("folios").get(id);
        current.onsuccess = () => {
            if (!current.result?.place || current.result.place.pending) return;
            store("folios").delete(id);
            dropImage(store("images"), id);
        };
    });
}

// The folders the user opened: `{ id, handle }`. The browser keeps a handle
// here, but may ask for permission again.
export function folders(db) {
    return transaction(db, ["state"], "readonly", store => {
        const rows = store("state").get("folders");
        return () => rows.result ?? [];
    });
}

export function addFolder(db, folder) {
    return transaction(db, ["state"], "readwrite", store => {
        const rows = store("state").get("folders");
        rows.onsuccess = () => store("state").put([...rows.result ?? [], folder], "folders");
    });
}

// Take a folder off the list. No file is touched. A copy with changes that
// aren't in its file, and the open one, stay as ordinary Folios of this browser.
export function removeFolder(db, id, open) {
    return transaction(db, ["state", "folios", "images"], "readwrite", store => {
        const rows = store("state").get("folders");
        rows.onsuccess = () => store("state").put((rows.result ?? []).filter(f => f.id !== id), "folders");
        const all = store("folios").getAll();
        const kept = new Set();
        all.onsuccess = () => {
            for (const { place, ...row } of all.result) {
                if (place?.folder !== id) continue;
                if (place.pending || row.id === open) {
                    kept.add("remember:" + row.id).add("seen:" + row.id);
                    store("folios").put(row);
                } else {
                    store("folios").delete(row.id);
                    dropImage(store("images"), row.id);
                }
            }
            const keys = store("state").getAllKeys();
            keys.onsuccess = () => {
                for (const key of keys.result) {
                    if (/^(remember|seen):/.test(key) && key.includes(`:place:${id}/`) && !kept.has(key)) store("state").delete(key);
                }
            };
        };
    });
}

// Delete one browser copy, including any credential remembered for it. What was
// seen of a file in a folder stays, because the file does.
export function remove(db, id) {
    return transaction(db, ["folios", "images", "state"], "readwrite", store => {
        store("folios").delete(id);
        dropImage(store("images"), id);
        store("state").delete("remember:" + id);
        if (!id.startsWith("place:")) store("state").delete("seen:" + id);
        const last = store("state").get("last");
        last.onsuccess = () => {
            if (last.result === id) store("state").delete("last");
        };
    });
}

// A remembered credential: ciphertext under a non-extractable WebCrypto key,
// and the locator that tells which files it opens.
export function recall(db, id) {
    return transaction(db, ["state"], "readonly", store => {
        const entry = store("state").get("remember:" + id);
        return () => entry.result;
    });
}

export function keep(db, id, entry) {
    return transaction(db, ["state"], "readwrite", store => {
        store("state").put(entry, "remember:" + id);
    });
}

export function forget(db, id) {
    return transaction(db, ["state"], "readwrite", store => {
        store("state").delete("remember:" + id);
    });
}

// What this browser has seen of encrypted Folios: the state of each record or
// file, and the newest saves of each container. They tell an older version from
// a newer one, and hold no secrets.
export function versions(db, id, container) {
    return transaction(db, ["state"], "readonly", store => {
        const own = store("state").get("seen:" + id);
        const newest = store("state").get("newest:" + container);
        return () => ({ own: own.result, newest: newest.result ?? [] });
    });
}

export function saw(db, id, container, own, newest) {
    return transaction(db, ["state"], "readwrite", store => {
        if (own) store("state").put(own, "seen:" + id);
        if (newest) store("state").put(newest, "newest:" + container);
    });
}

// Notes about Folios that are being opened, if localStorage can't take them. See
// `opening.js`.
export function jot(db, key, id) {
    return transaction(db, ["state"], "readwrite", store => {
        store("state").put(id, key);
    });
}

export function jotted(db, prefix) {
    return transaction(db, ["state"], "readonly", store => {
        const range = IDBKeyRange.bound(prefix, prefix + "\uffff");
        const keys = store("state").getAllKeys(range), ids = store("state").getAll(range);
        return () => keys.result.map((key, i) => [key, ids.result[i]]);
    });
}

export function unjot(db, key) {
    return transaction(db, ["state"], "readwrite", store => {
        store("state").delete(key);
    });
}
