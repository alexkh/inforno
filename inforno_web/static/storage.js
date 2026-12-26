// All state is origin-local. Listing names does not pull the images into RAM.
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

export function list(db) {
    return transaction(db, ["folios"], "readonly", store => {
        const rows = store("folios").getAll();
        return () => rows.result.sort((a, b) => b.modified - a.modified);
    });
}

export function load(db, id) {
    return transaction(db, ["state", "folios", "images"], "readonly", (store, abort) => {
        let result;
        function read(key) {
            if (!key) return;
            const meta = store("folios").get(key);
            const image = store("images").get(key);
            image.onsuccess = () => {
                if (!meta.result || !image.result) return abort("missing");
                result = { meta: meta.result, bytes: image.result };
            };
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

const encrypted = bytes =>
    bytes?.length >= 4 && bytes[0] === 82 && bytes[1] === 78 && bytes[2] === 69 && bytes[3] === 0;

// IndexedDB serializes overlapping read/write transactions across tabs.
// Compare and advance the revision in the SAME transaction as the image.
// A record marked encrypted only ever receives an encrypted container.
export function write(db, meta, bytes) {
    return transaction(db, ["folios", "images", "state"], "readwrite", (store, abort) => {
        const rows = store("folios");
        const current = rows.get(meta.id);
        const next = { ...meta, revision: meta.revision + 1, modified: Date.now() };
        current.onsuccess = () => {
            if ((current.result?.revision ?? 0) !== meta.revision) return abort("conflict");
            const secure = meta.kind === "rne" || current.result?.kind === "rne";
            if (secure && (meta.kind !== "rne" || !encrypted(bytes))) return abort("downgrade");
            try {
                rows.put(next);
                store("images").put(bytes, meta.id);
                if (!meta.revision) store("state").put(meta.id, "last");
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
            if (row?.revision === meta.revision && row.kind !== "rne") rows.put({ ...row, navigation });
        };
    });
}

// Delete one browser copy, including any credential remembered for it.
export function remove(db, id) {
    return transaction(db, ["folios", "images", "state"], "readwrite", store => {
        store("folios").delete(id);
        store("images").delete(id);
        store("state").delete("remember:" + id);
        const last = store("state").get("last");
        last.onsuccess = () => {
            if (last.result === id) store("state").delete("last");
        };
    });
}

// A remembered credential: ciphertext under a non-extractable WebCrypto key.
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
