import { startFolios } from "./folios.js";
import init, { Demo } from "./inforno_web.js";

const byId = id => document.getElementById(id);
const loader = byId("loading");
const notice = byId("notice");
let russian = navigator.language.startsWith("ru");
const t = (en, ru) => russian ? ru : en;
let app, refresh;

const theme = byId("theme");
const systemDark = matchMedia("(prefers-color-scheme: dark)");
const themeKey = "inforno.theme";
const isDark = () => theme.value === "dark" || (theme.value === "system" && systemDark.matches);
function applyTheme() {
    const dark = isDark();
    document.documentElement.dataset.theme = dark ? "dark" : "light";
    app?.set_dark(dark);
}
function loadTheme(value) {
    theme.value = value === "light" || value === "dark" ? value : "system";
    applyTheme();
}
try { loadTheme(localStorage.getItem(themeKey)); }
catch { loadTheme("system"); }
theme.onchange = () => {
    applyTheme();
    try { localStorage.setItem(themeKey, theme.value); }
    catch { notice.textContent = t("Settings are temporary", "Настройки временные"); }
};
systemDark.addEventListener("change", () => {
    if (theme.value === "system") applyTheme();
});
window.addEventListener("storage", event => {
    if (event.key === themeKey || event.key === null) loadTheme(event.newValue);
});

// Small screens get one menu button. It opens the same controls as a
// scrollable list. They are moved, not copied, so ids and handlers stay.
const compact = matchMedia("(max-width: 860px)");
const menu = byId("menu");
const panel = byId("menuPanel");
const movable = ["library", "download", "lock", "protect", "langs", "appearance", "fonts", "privacy", "desktop"].map(byId);
const homes = movable.map(item => {
    const mark = document.createComment("");
    item.before(mark);
    return mark;
});

function showMenu(open) {
    panel.hidden = !open;
    menu.setAttribute("aria-expanded", open);
    if (!open) for (const d of panel.querySelectorAll("details[open]")) d.open = false;
}

function layout() {
    showMenu(false);
    document.documentElement.classList.toggle("compact", compact.matches);
    if (compact.matches) panel.append(...movable);
    else movable.forEach((item, i) => homes[i].after(item));
}
compact.addEventListener("change", layout);
layout();
menu.onclick = () => showMenu(panel.hidden);
panel.addEventListener("keydown", event => {
    if (event.key !== "Escape") return;
    showMenu(false);
    menu.focus();
});
// An action closes the list once its own handler and any form submission
// have run. Language buttons and deleting a browser copy keep it open.
panel.addEventListener("click", event => {
    const target = event.target.closest("button, a");
    if (!target || target.closest("#langs") || target.classList.contains("drop")) return;
    setTimeout(() => {
        const lost = panel.contains(document.activeElement) || document.activeElement === document.body;
        showMenu(false);
        if (lost) menu.focus();
    });
});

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
    menu.title = t("Menu", "Меню");
    menu.setAttribute("aria-label", menu.title);
    app?.language(ru);
    refresh?.();
}
language(russian);
byId("en").onclick = () => language(false);
byId("ru").onclick = () => language(true);
// Popovers close on a press elsewhere. Sections in the menu list stay
// open until the list closes: collapsing one would move the button
// under the finger before the press ends.
document.addEventListener("pointerdown", e => {
    for (const d of document.querySelectorAll("details[open]")) {
        if (!d.contains(e.target) && !panel.contains(d)) d.open = false;
    }
});
// The canvas stops pointer events from bubbling, so listen while capturing.
document.addEventListener("pointerdown", e => {
    if (!panel.hidden && !panel.contains(e.target) && !menu.contains(e.target)) showMenu(false);
}, true);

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
        loader.textContent = t("Loading Inforno Web · ", "Загрузка Inforno Web · ") + mb + t(" MB", " МБ");
    });
    loader.textContent = t("Starting Inforno Web…", "Запуск Inforno Web…");
    const module = await WebAssembly.compile(bytes);
    renderer(module);
    await init({ module_or_path: module });
    app = await Demo.start(byId("app"), russian, isDark());
    applyTheme(); // The OS or another tab may have changed during startup.
    refresh = await startFolios(app, t);
    for (const item of document.querySelectorAll("[inert]")) item.inert = false;
    refresh();
    loader.remove();
    font("asian", "./NotoSansCJKsc-Regular.otf");
    font("emoji", "./NotoColorEmoji.ttf");
} catch (error) {
    loader.textContent = t("Could not start Inforno Web. ", "Не удалось запустить Inforno Web. ") + error;
    console.error(error);
}
