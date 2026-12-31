// Encryption worker. Its own WASM instance holds the access code, recovery
// key and all other keys. The page never receives the latter.
import * as rni from "./inforno_rni_web.js";

const ops = {
    create: rni.create, open: rni.open, commit: rni.commit, discard: rni.discard,
    save: rni.save, savePending: rni.save_pending, takeMembers: rni.take_members,
    newCode: rni.new_code, newRecovery: rni.new_recovery, kind: rni.kind,
    locator: rni.locator, fits: rni.fits, fitsFile: rni.fits_file,
    seen: rni.seen, judge: rni.judge, newest: rni.newest, takeOver: rni.take_over, backTo: rni.back_to,
};

self.onmessage = ({ data }) => {
    if (data instanceof WebAssembly.Module) {
        rni.initSync({ module: data });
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
