import { openStore, list, load, select, write } from "./storage.js";

const el = id => document.getElementById(id);
const messages = {
    saved: ["Saved in this browser", "Сохранено в браузере"],
    pending: ["Saving…", "Сохранение…"],
    downloaded: ["Download started · Saved in browser", "Скачивание начато · Сохранено в браузере"],
    exported: ["Download started · No autosave", "Скачивание начато · Без автосохранения"],
    conflict: ["Changed in another tab. Save a copy to keep your edits.", "В другой вкладке есть изменения. Сохраните свои правки в копии."],
    storage: ["In memory only. Browser save failed. Download a copy.", "Только в памяти. Сохранение не удалось. Скачайте копию."],
    snapshot: ["Could not create a copy. Your notes are still open.", "Не удалось создать копию. Заметки остались открыты."],
    missing: ["Browser copy missing. Your current Folio is unchanged.", "Копия в браузере не найдена. Текущий фолио не изменён."],
    notFolio: ["This file is not an Inforno Folio.", "Это не файл фолио Inforno."],
    older: ["Older Folio. Convert it with the desktop app first.", "Старый формат. Сначала преобразуйте его в настольной версии."],
    newer: ["This Folio needs a newer version of Inforno.", "Для этого фолио нужна более новая версия Inforno."],
    unsupported: ["Unsupported database objects or journal format. Open it on desktop.", "Неподдерживаемые объекты базы или журнал. Откройте файл на компьютере."],
    damaged: ["The Folio is damaged or incomplete.", "Фолио повреждён или неполон."],
    size: ["The browser import limit is 64 MiB.", "Ограничение на импорт в браузере — 64 МиБ."],
    read: ["Could not read this file.", "Не удалось прочитать файл."],
    busy: ["Editor busy. Please try again.", "Редактор занят. Повторите попытку."],
};

function fresh(name) {
    const id = crypto.getRandomValues(new Uint32Array(4)).join("-");
    return { id, name, revision: 0 };
}

export async function startFolios(app, t) {
    let db, meta = fresh(t("Quick tour", "Знакомство"));
    let state = "pending", problem, dirty = false, timer, tail = Promise.resolve();
    let generation = 0, downloaded = -1;

    function refresh() {
        el("current").textContent = meta.name;
        el("current").title = meta.name;
        el("status").textContent = t(...messages[state]);
        el("status").dataset.state = state;
        el("copy").hidden = state !== "conflict" && state !== "storage";
        el("error").hidden = !problem;
        el("reason").textContent = problem ? t(...messages[problem]) : "";
    }

    function report(error) {
        problem = Object.hasOwn(messages, error) ? error : "storage";
        refresh();
    }

    // Serialize saves and switches within this tab. An edit arriving during a
    // write remains dirty until its own transaction completes.
    function queue(work) {
        tail = tail.then(work).catch(report);
        return tail;
    }

    async function save() {
        if (!dirty || state === "conflict") return;
        const version = generation;
        try {
            if (!db) db = await openStore();
            const bytes = app.snapshot();
            meta = await write(db, { ...meta, navigation: app.navigation() }, bytes);
            dirty = version !== generation;
            state = dirty ? "pending" : downloaded === generation ? "downloaded" : "saved";
        } catch (error) {
            state = error === "conflict" ? "conflict" : "storage";
            if (error === "snapshot") report(error);
        }
        refresh();
    }

    globalThis.folioChanged = () => {
        dirty = true;
        generation++;
        if (state === "conflict") return;
        state = "pending";
        refresh();
        clearTimeout(timer);
        timer = setTimeout(() => queue(save), 450);
    };

    async function use(next, install) {
        clearTimeout(timer);
        if (dirty) await save();
        if (dirty && state === "pending") await save();
        if (dirty) {
            el("library").open = false;
            if (downloaded !== generation || !confirm(t(
                "This tab has unsaved changes. Leave only if you kept the downloaded copy.",
                "В этой вкладке есть несохранённые изменения. Продолжайте, только если сохранили скачанную копию."
            ))) return;
        }
        // Synchronous validation and replacement. Failure keeps the old
        // connection, its identity and its revision together.
        install();
        meta = next;
        problem = undefined;
        generation++;
        dirty = !meta.revision;
        state = dirty ? "pending" : "saved";
        el("library").open = false;
        refresh();
        if (dirty) await save();
        else await select(db, meta.id);
    }

    async function showList() {
        const target = el("entries");
        target.replaceChildren();
        if (!db) return;
        const rows = await list(db);
        for (const row of rows) {
            const button = document.createElement("button");
            button.className = "entry";
            button.disabled = row.id === meta.id;
            const name = document.createElement("b");
            name.textContent = row.name;
            const time = document.createElement("small");
            time.textContent = new Date(row.modified).toLocaleString(document.documentElement.lang);
            button.append(name, time);
            button.onclick = () => queue(async () => {
                const record = await load(db, row.id);
                await use(record.meta, () => app.restore(record.bytes, record.meta.navigation));
            });
            target.append(button);
        }
    }

    el("library").ontoggle = () => {
        if (el("library").open) queue(showList);
    };
    el("dismiss").onclick = () => { problem = undefined; refresh(); };
    el("new").onsubmit = event => {
        event.preventDefault();
        const name = el("name").value.trim();
        if (name) queue(() => use(fresh(name), () => app.blank()));
        el("name").value = "";
    };
    el("open").onclick = () => el("file").click();
    el("file").onchange = () => {
        const file = el("file").files[0];
        if (!file) return;
        el("file").value = "";
        el("library").open = false;
        queue(async () => {
            if (file.size > 64 * 1024 * 1024) throw "size";
            const bytes = await file.arrayBuffer().catch(() => { throw "read"; });
            const name = file.name.replace(/\.rno$/i, "") || "Folio";
            await use(fresh(name), () => app.restore(new Uint8Array(bytes), ""));
        });
    };
    el("copy").onclick = () => queue(async () => {
        meta = fresh(meta.name + t(" (copy)", " (копия)"));
        dirty = true;
        state = "pending";
        await save();
    });
    el("download").onclick = () => {
        try {
            const link = document.createElement("a");
            link.href = URL.createObjectURL(new Blob([app.snapshot()], { type: "application/octet-stream" }));
            link.download = meta.name.replace(/[\\/:*?"<>|]/g, "_").replace(/\.rno$/i, "") + ".rno";
            link.click();
            setTimeout(() => URL.revokeObjectURL(link.href), 60000);
            downloaded = generation;
            if (state === "storage") state = "exported";
            else if (!dirty) state = "downloaded";
            refresh();
        } catch (error) { report(error); }
    };
    document.addEventListener("visibilitychange", () => {
        if (document.hidden && dirty) queue(save);
    });
    window.addEventListener("beforeunload", event => {
        if (dirty) {
            event.preventDefault();
            event.returnValue = true;
        }
    });

    try {
        db = await openStore();
        const last = await load(db);
        if (last) await use(last.meta, () => app.restore(last.bytes, last.meta.navigation));
        else await use(meta, () => {});
    } catch (error) {
        state = "storage";
        report(error);
    }
    refresh();
    return refresh;
}
