// Loads the encryption module only when an encrypted Folio needs it.
// Each request settles once. Ending the worker discards every key it held.
let module, worker, next = 0;
const pending = new Map();

function stop(reason) {
    worker?.terminate();
    worker = null;
    for (const request of pending.values()) request.reject(reason);
    pending.clear();
}

async function start() {
    if (!module) {
        try {
            const response = await fetch(new URL("./inforno_rne_web_bg.wasm", import.meta.url));
            if (!response.ok) throw response.status;
            module = await WebAssembly.compile(await response.arrayBuffer());
        } catch {
            throw "module";
        }
    }
    if (!worker) {
        worker = new Worker(new URL("./rne_worker.js", import.meta.url), { type: "module" });
        worker.onmessage = ({ data }) => {
            const request = pending.get(data.id);
            if (!request) return;
            pending.delete(data.id);
            if (data.error === "worker") stop("worker");
            if ("error" in data) request.reject(data.error);
            else request.resolve(data.result);
        };
        worker.onerror = worker.onmessageerror = () => stop("worker");
        worker.postMessage(module);
    }
    return worker;
}

/** Run one operation. Buffers in `transfer` move to the worker. */
export async function call(op, args = [], transfer = []) {
    const target = await start();
    return new Promise((resolve, reject) => {
        const id = ++next;
        pending.set(id, { resolve, reject });
        target.postMessage({ id, op, args }, transfer);
    });
}

/** Forget every key. The next call starts a fresh worker. */
export function lock() {
    stop("locked");
}

export const MAX_FILE = 256 + 65 * 1024 * 1024 + 16;
export const isEncrypted = bytes =>
    bytes.length >= 4 && bytes[0] === 82 && bytes[1] === 78 && bytes[2] === 69 && bytes[3] === 0;
