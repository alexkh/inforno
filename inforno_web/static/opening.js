// A phone often ends the tab when memory runs out, and reports nothing. So a note is
// stored before a Folio opens, and it goes away once the Folio is open, or can't be opened
// for an ordinary reason. A note that is left over says that its tab ended meanwhile. The
// next start then doesn't open that Folio by itself, or it could end every time.
//
// localStorage is written at once, and what is in it survives the end of a tab. If it is
// full or blocked, IndexedDB takes the note.
import { jot, jotted, unjot } from "./storage.js";

const PREFIX = "inforno.opening:";
const mine = PREFIX + crypto.getRandomValues(new Uint32Array(4)).join("-");

// This tab holds a lock with the name of its note for as long as it lives. Without locks,
// nobody can tell a living tab from a dead one. Then every note counts, since one click
// too many is better than a tab that ends every time.
const locks = new Promise(ready => {
    if (!navigator.locks) return ready(false);
    navigator.locks.request(mine, () => {
        ready(true);
        return new Promise(() => {});
    }).catch(() => ready(false));
});

function local() {
    try {
        return Object.entries(localStorage).filter(([key]) => key.startsWith(PREFIX));
    } catch {
        return [];
    }
}

/** From now on, `id` is being opened. Without any storage, there is no note. */
export async function begin(db, id) {
    await locks; // held before anyone can see the note
    try {
        localStorage.setItem(mine, id);
    } catch {
        if (db) await jot(db, mine, id).catch(() => {});
    }
}

async function drop(db, key) {
    try {
        if (localStorage.getItem(key) !== null) return localStorage.removeItem(key);
    } catch { /* then it isn't there */ }
    if (db) await unjot(db, key).catch(() => {});
}

/** The notes of tabs that ended, as `[key, id]`. */
async function left(db) {
    const notes = [...local(), ...db ? await jotted(db, PREFIX).catch(() => []) : []].filter(([key]) => key !== mine);
    if (!notes.length || !await locks) return notes;
    const living = new Set((await navigator.locks.query()).held.map(lock => lock.name));
    return notes.filter(([key]) => !living.has(key));
}

/** What tabs were opening when they ended. */
export const unfinished = async db => (await left(db)).map(([, id]) => id);

/** `id` is open, or can't be opened. Nothing about it is left over any more. */
export async function end(db, id) {
    await drop(db, mine);
    await forget(db, id);
}

/** Drop the notes about `id` that ended tabs have left. */
export async function forget(db, id) {
    for (const [key, about] of await left(db)) if (about === id) await drop(db, key);
}
