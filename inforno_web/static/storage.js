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

// IndexedDB serializes overlapping read/write transactions across tabs.
// Compare and advance the revision in the SAME transaction as the image.
export function write(db, meta, bytes) {
    return transaction(db, ["folios", "images", "state"], "readwrite", (store, abort) => {
        const rows = store("folios");
        const current = rows.get(meta.id);
        const next = { ...meta, revision: meta.revision + 1, modified: Date.now() };
        current.onsuccess = () => {
            if ((current.result?.revision ?? 0) !== meta.revision) return abort("conflict");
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
