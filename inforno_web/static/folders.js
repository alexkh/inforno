// Folders on the computer, in Chrome and Edge. A Folio in one is written back
// to its own file. The browser asks for permission and may forget it, so every
// step here can fail with "permission". Other reasons: "gone", "changed" (by
// another program), "failed".
import { isEncrypted } from "./rni.js";

export const supported = typeof globalThis.showDirectoryPicker === "function";

const reasons = { NotAllowedError: "permission", SecurityError: "permission", NotFoundError: "gone", TypeMismatchError: "gone" };
const why = error => { throw typeof error === "string" ? error : reasons[error?.name] ?? "failed"; };

async function allowed(folder) {
    if (await folder.queryPermission({ mode: "readwrite" }) !== "granted") throw "permission";
}

/** Asks for permission. Only works right after a click. */
export async function ask(folder) {
    return await folder.requestPermission({ mode: "readwrite" }).catch(() => "denied") === "granted";
}

/** A folder the user picks, or undefined. */
export async function pick() {
    try {
        return await showDirectoryPicker({ id: "inforno", mode: "readwrite" });
    } catch (error) {
        if (error?.name === "AbortError") return undefined;
        throw "failed";
    }
}

/** The names of the Folios right in the folder. No file is opened for this. */
export async function list(folder) {
    try {
        await allowed(folder);
        const names = [];
        for await (const entry of folder.values()) {
            if (entry.kind === "file" && /^[^.].*\.rn[oi]$/i.test(entry.name)) names.push(entry.name);
        }
        const stem = name => name.replace(/\.rn[oi]$/i, "").toLowerCase();
        return names.sort((a, b) => stem(a) < stem(b) ? -1 : stem(a) > stem(b) ? 1 : a < b ? -1 : 1);
    } catch (error) {
        return why(error);
    }
}

async function digest(bytes) {
    const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
    return Array.from(hash, b => b.toString(16).padStart(2, "0")).join("");
}

const contents = async file => new Uint8Array(await file.arrayBuffer());
const stamp = async (file, bytes) => ({ size: file.size, modified: file.lastModified, hash: await digest(bytes) });

/** How large the files are. Their contents aren't read for this. */
export async function sizes(folder, names) {
    return Promise.all(names.map(async name => {
        try {
            return (await (await folder.getFileHandle(name)).getFile()).size;
        } catch {
            return 0;
        }
    }));
}

/** A Folio's contents, and the stamp that shows later whether it changed. */
export async function read(folder, name) {
    try {
        await allowed(folder);
        const file = await (await folder.getFileHandle(name)).getFile();
        const bytes = await contents(file);
        return { bytes, stamp: await stamp(file, bytes) };
    } catch (error) {
        return why(error);
    }
}

// Whether the file still has what this browser last read or wrote. Programs
// that only touch its date change nothing.
async function same(file, place) {
    if (file.size !== place.size) return false;
    return file.lastModified === place.modified || await digest(await contents(file)) === place.hash;
}

export async function unchanged(folder, place) {
    try {
        await allowed(folder);
        return await same(await (await folder.getFileHandle(place.file)).getFile(), place);
    } catch (error) {
        return why(error);
    }
}

/** Write a complete file, unless another program changed it. The browser
 *  writes beside it and replaces it at the end. Returns the new stamp. */
export async function save(folder, place, bytes) {
    // An encrypted Folio's file never gets anything else.
    if (/\.rni$/i.test(place.file) && !isEncrypted(bytes)) throw "failed";
    const write = async () => {
        try {
            await allowed(folder);
            const handle = await folder.getFileHandle(place.file);
            if (!await same(await handle.getFile(), place)) throw "changed";
            const writer = await handle.createWritable();
            try {
                await writer.write(bytes);
                await writer.close();
            } catch (error) {
                await writer.abort().catch(() => {});
                throw error;
            }
            const file = await handle.getFile();
            if (file.size !== bytes.length) throw "changed";
            return await stamp(file, bytes);
        } catch (error) {
            return why(error);
        }
    };
    // Two tabs never write the same file at once.
    return navigator.locks ? navigator.locks.request(`inforno:${place.folder}/${place.file}`, write) : write();
}

/** An empty file for a new Folio, unless the name is taken. */
export async function create(folder, name) {
    try {
        await allowed(folder);
        const taken = await folder.getFileHandle(name).then(() => true, error => {
            if (error.name === "NotFoundError") return false;
            throw error;
        });
        if (taken) throw "taken";
        const file = await (await folder.getFileHandle(name, { create: true })).getFile();
        return await stamp(file, new Uint8Array());
    } catch (error) {
        return why(error);
    }
}
