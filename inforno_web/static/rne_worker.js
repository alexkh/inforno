// Encryption worker. Its own WASM instance holds the access code, recovery
// key and document key. The page never receives the document key.
import * as rne from "./inforno_rne_web.js";

const ops = {
    create: rne.create, open: rne.open, commit: rne.commit, discard: rne.discard,
    save: rne.save, savePending: rne.save_pending, adopt: rne.adopt,
    newCode: rne.new_code, newRecovery: rne.new_recovery, kind: rne.kind,
};

self.onmessage = ({ data }) => {
    if (data instanceof WebAssembly.Module) {
        rne.initSync({ module: data });
        return;
    }
    const { id, op, args } = data;
    let result;
    try {
        result = ops[op](...args);
    } catch (error) {
        // A trap leaves the instance unusable. The page starts a new worker.
        postMessage({ id, error: typeof error === "string" ? error : "worker" });
        if (typeof error !== "string") self.close();
        return;
    }
    postMessage({ id, result }, result instanceof Uint8Array ? [result.buffer] : []);
};
