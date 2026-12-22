import { startFolios } from "./folios.js";
import init, { Demo } from "./inforno_web.js";

const byId = id => document.getElementById(id);
const loader = byId("loading");
const notice = byId("notice");
let russian = navigator.language.startsWith("ru");
const t = (en, ru) => russian ? ru : en;
let app, refresh;

function language(ru) {
    russian = ru;
    document.documentElement.lang = ru ? "ru" : "en";
    for (const el of document.querySelectorAll("[data-ru]")) {
        el.dataset.en ??= el.textContent;
        el.textContent = t(el.dataset.en, el.dataset.ru);
    }
    byId("en").setAttribute("aria-pressed", !ru);
    byId("ru").setAttribute("aria-pressed", ru);
    byId("name").placeholder = t("New Folio name", "Название фолио");
    byId("name").setAttribute("aria-label", byId("name").placeholder);
    app?.language(ru);
    refresh?.();
}
language(russian);
byId("en").onclick = () => language(false);
byId("ru").onclick = () => language(true);
document.addEventListener("pointerdown", e => {
    for (const d of document.querySelectorAll("details[open]")) {
        if (!d.contains(e.target)) d.open = false;
    }
});

async function download(path, progress, signal) {
    const response = await fetch(new URL(path, import.meta.url), { signal });
    if (!response.ok) throw new Error(response.statusText);
    const reader = response.body.getReader();
    const parts = [];
    let size = 0;
    for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        parts.push(value);
        size += value.length;
        progress((size / 1048576).toFixed(1));
    }
    return new Blob(parts).arrayBuffer();
}

// Reuse compiled code, never memory. Keep only one job in flight so a
// crashed worker cannot lose later requests queued by other panes.
function renderer(module) {
    let worker;
    let tail = Promise.resolve();
    function run(request) {
        return new Promise(resolve => {
            if (!worker) {
                worker = new Worker(new URL("./worker.js", import.meta.url), { type: "module" });
                worker.postMessage(module);
            }
            const timeout = setTimeout(fail, 30000);
            function fail() {
                clearTimeout(timeout);
                worker.terminate();
                worker = null;
                resolve(new Uint8Array());
            }
            worker.onerror = fail;
            worker.onmessageerror = fail;
            worker.onmessage = ({ data }) => {
                if (!data) return fail();
                clearTimeout(timeout);
                resolve(data);
            };
            worker.postMessage(request);
        });
    }
    globalThis.drawRequest = request => {
        tail = tail.then(() => run(request), () => run(request));
        return tail;
    };
}

function font(id, path) {
    const box = byId(id);
    const key = "inforno." + id;
    let current;
    async function update() {
        current?.abort();
        notice.textContent = "";
        if (!box.checked) {
            app.font(id === "emoji", new Uint8Array());
            return;
        }
        const { signal } = current = new AbortController();
        try {
            const data = await download(path, mb => {
                notice.textContent = mb + t(" MB", " МБ");
            }, signal);
            if (!signal.aborted) {
                app.font(id === "emoji", new Uint8Array(data));
                notice.textContent = "";
            }
        } catch {
            if (signal.aborted) return;
            box.checked = false;
            notice.textContent = t("Font unavailable", "Шрифт недоступен");
            remember();
        }
    }
    function remember() {
        try { localStorage.setItem(key, String(box.checked)); }
        catch { notice.textContent = t("Settings are temporary", "Настройки временные"); }
    }
    try { box.checked = localStorage.getItem(key) === "true"; }
    catch { box.checked = false; }
    box.onchange = () => { update(); remember(); };
    if (box.checked) update();
}

try {
    const bytes = await download("./inforno_web_bg.wasm", mb => {
        loader.textContent = t("Loading Inforno · ", "Загрузка Inforno · ") + mb + t(" MB", " МБ");
    });
    loader.textContent = t("Starting Inforno…", "Запуск Inforno…");
    const module = await WebAssembly.compile(bytes);
    renderer(module);
    await init({ module_or_path: module });
    app = await Demo.start(byId("app"), russian);
    refresh = await startFolios(app, t);
    for (const item of document.querySelectorAll("[inert]")) item.inert = false;
    refresh();
    loader.remove();
    font("asian", "./NotoSansCJKsc-Regular.otf");
    font("emoji", "./NotoColorEmoji.ttf");
} catch (error) {
    loader.textContent = t("Could not start Inforno. ", "Не удалось запустить Inforno. ") + error;
    console.error(error);
}
