import { initSync, render } from "./inforno_web.js";

self.onmessage = ({ data }) => {
    if (data instanceof WebAssembly.Module) {
        initSync({ module: data });
        return;
    }
    try {
        const bytes = render(data);
        postMessage(bytes, [bytes.buffer]);
    } catch {
        // A trap can leave the instance unusable. The page replaces it.
        postMessage(null);
    }
};
