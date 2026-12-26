import { openStore, list, load, select, write, visit, remove, recall, keep, forget } from "./storage.js";
import * as rne from "./rne.js";

const el = id => document.getElementById(id);
const messages = {
    saved: ["Saved in this browser", "Сохранено в браузере"],
    pending: ["Saving…", "Сохранение…"],
    locked: ["Locked", "Заблокировано"],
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
    authentication: ["Wrong access code or recovery key, or the file is damaged.", "Неверный код доступа или ключ восстановления, либо файл повреждён."],
    credential: ["That is not an access code or a recovery key. Check for typos.", "Это не код доступа и не ключ восстановления. Проверьте, нет ли опечаток."],
    format: ["This file is not an encrypted Inforno Folio.", "Это не зашифрованный фолио Inforno."],
    rneNewer: ["This encrypted Folio needs a newer version of Inforno.", "Для этого зашифрованного фолио нужна более новая версия Inforno."],
    rneSize: ["The encrypted file is too large, truncated or damaged.", "Зашифрованный файл слишком велик, обрезан или повреждён."],
    crypto: ["Encryption failed. Your Folio is still open.", "Ошибка шифрования. Фолио остался открыт."],
    worker: ["Encryption stopped. Enter the access code again to keep saving.", "Шифрование остановилось. Введите код доступа ещё раз, чтобы продолжить сохранение."],
    module: ["Could not load the encryption module. Check the connection and try again.", "Не удалось загрузить модуль шифрования. Проверьте соединение и повторите попытку."],
    downgrade: ["Refused to replace an encrypted Folio with unencrypted data.", "Отказано: зашифрованный фолио нельзя заменить незашифрованными данными."],
    lockFailed: ["Could not save, so the Folio stays unlocked. Download a copy.", "Не удалось сохранить, поэтому фолио остаётся открытым. Скачайте копию."],
    clipboard: ["Copying failed. Select the text instead.", "Не удалось скопировать. Выделите текст вручную."],
    rememberFailed: ["Unlocked, but this device could not remember the code.", "Разблокировано, но устройство не смогло запомнить код."],
};
// The encryption worker reports short codes. Keep them apart from SQLite's.
const workerCodes = { unsupported: "rneNewer", size: "rneSize", locked: "worker" };
const crypt = (op, args, transfer) =>
    rne.call(op, args, transfer).catch(error => { throw workerCodes[error] ?? error; });

function fresh(name, kind) {
    const id = crypto.getRandomValues(new Uint32Array(4)).join("-");
    return kind ? { id, name, revision: 0, kind } : { id, name, revision: 0 };
}

// No spaces in file names: each run of whitespace becomes one underscore.
const fileName = (name, extension) =>
    (name.trim() || "Folio").replace(/\s+|[\\/:*?"<>|]/g, "_").replace(/\.rn[oe]$/i, "") + extension;

function offer(bytes, name, type = "application/octet-stream") {
    const link = document.createElement("a");
    link.href = URL.createObjectURL(new Blob([bytes], { type }));
    link.download = name;
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 60000);
}

export async function startFolios(app, t) {
    let db, meta = fresh(t("Quick tour", "Знакомство"));
    let state = "pending", problem, dirty = false, timer, tail = Promise.resolve();
    let generation = 0, downloaded = -1;
    // An encrypted record is selected but not decrypted. Nothing is saved.
    let locked = false, remembered = false;
    const secure = () => meta.kind === "rne";
    const say = key => t(...messages[key]);
    const canRemember = Boolean(globalThis.crypto?.subtle);

    function refresh() {
        el("current").textContent = meta.name;
        el("current").title = meta.name;
        el("badge").hidden = !secure();
        el("status").textContent = say(locked ? "locked" : state);
        el("status").dataset.state = locked ? "locked" : state;
        el("copy").hidden = locked || (state !== "conflict" && state !== "storage");
        el("lock").hidden = !secure() || locked;
        el("download").textContent = secure() ? t("↓ Download .rne", "↓ Скачать .rne") : t("↓ Download .rno", "↓ Скачать .rno");
        el("download").disabled = locked;
        el("rename").disabled = locked;
        el("plainActions").hidden = secure();
        el("secureActions").hidden = !secure();
        for (const button of el("secureActions").querySelectorAll("button")) button.disabled = locked;
        el("forget").hidden = !remembered;
        el("locked").hidden = !locked;
        el("lockedName").textContent = meta.name;
        el("unlockRemembered").hidden = !remembered;
        el("app").inert = locked;
        el("credential").placeholder = t("e.g. 7KQ3XRMV9HW2PD", "например, 7KQ3XRMV9HW2PD");
        el("unlockSubmit").textContent = t("Unlock", "Разблокировать");
        el("error").hidden = !problem;
        el("reason").textContent = problem ? say(problem) : "";
    }

    function report(error) {
        problem = Object.hasOwn(messages, error) ? error : "storage";
        refresh();
    }

    // Serialize saves and switches within this tab. An edit arriving during a
    // write remains dirty until its own transaction completes.
    function serial(work) {
        const run = tail.then(work);
        tail = run.catch(() => {});
        return run;
    }
    const queue = work => serial(work).catch(report);

    async function save() {
        if (!dirty || state === "conflict" || locked) return;
        const version = generation;
        try {
            if (!db) db = await openStore();
            let bytes = app.snapshot();
            // Drafts are part of the snapshot, so they are encrypted too.
            if (secure()) bytes = await crypt("save", [bytes], [bytes.buffer]);
            meta = await write(db, { ...meta, navigation: secure() ? "" : app.navigation() }, bytes);
            dirty = version !== generation;
            state = dirty ? "pending" : downloaded === generation ? "downloaded" : "saved";
        } catch (error) {
            state = error === "conflict" ? "conflict" : "storage";
            if (error !== "conflict" && error !== "storage" && typeof error === "string") report(error);
            if (error === "worker") setTimeout(resume);
        }
        refresh();
    }

    // The worker and its keys are gone, but the edits are still here. Open the
    // last stored copy only to recover the session; keep the current document.
    function resume() {
        if (!secure() || locked || el("unlockDialog").open) return;
        credentialDialog({ name: meta.name, editable: false, attempt: ({ text }) => serial(async () => {
            const record = await load(db, meta.id);
            const image = await crypt("open", [record.bytes, text], [record.bytes.buffer]);
            image.fill(0);
            // The newest stored slots, so no replaced code comes back.
            await crypt("commit");
            problem = undefined;
            if (dirty) await save();
            refresh();
        }) });
    }

    // Another chat was opened. Nothing about it is kept for encrypted Folios.
    // A pending save stores it as well, and it's only a hint, so no errors.
    globalThis.folioVisited = () => {
        serial(async () => {
            if (!db || !meta.revision || secure() || locked || dirty) return;
            await visit(db, meta, app.navigation());
        }).catch(() => {});
    };
    globalThis.folioChanged = () => {
        if (locked) return;
        dirty = true;
        generation++;
        if (state === "conflict") return;
        state = "pending";
        refresh();
        clearTimeout(timer);
        timer = setTimeout(() => queue(save), 450);
    };

    // Switch documents. A pending encryption session becomes active only
    // after its Folio is installed. Returns false if nothing changed.
    async function use(next, install, pending = false) {
        clearTimeout(timer);
        if (dirty) await save();
        if (dirty && state === "pending") await save();
        if (dirty) {
            el("library").open = false;
            if (downloaded !== generation || !confirm(t(
                "This tab has unsaved changes. Leave only if you kept the downloaded copy.",
                "В этой вкладке есть несохранённые изменения. Продолжайте, только если сохранили скачанную копию."
            ))) return false;
        }
        // Synchronous validation and replacement. Failure keeps the old
        // connection, its identity and its revision together.
        install();
        meta = next;
        locked = false;
        problem = undefined;
        generation++;
        dirty = !meta.revision;
        state = dirty ? "pending" : "saved";
        if (secure()) {
            if (pending) await crypt("commit");
        } else {
            rne.lock();
        }
        remembered = Boolean(secure() && db && await recall(db, meta.id).catch(() => undefined));
        el("library").open = false;
        el("protect").open = false;
        refresh();
        if (dirty) await save();
        else await select(db, meta.id);
        return true;
    }

    async function usePending(next, install) {
        let done = false;
        try {
            done = await use(next, install, true);
        } finally {
            if (!done) await rne.call("discard").catch(() => {});
        }
        return done;
    }

    // Decrypted bytes are wiped from the page after SQLite has copied them.
    const restoring = image => () => {
        try { app.restore(image, ""); } finally { image.fill(0); }
    };

    function enterLocked(record) {
        rne.lock();
        app.blank();
        meta = { ...record, kind: "rne" };
        locked = true;
        dirty = false;
        generation++;
        state = "saved";
    }

    async function lockNow() {
        if (!secure() || locked) return;
        clearTimeout(timer);
        if (dirty) await save();
        if (dirty) return report("lockFailed");
        enterLocked(meta);
        refresh();
    }

    // Store the first save of a pending session, then make it active. On any
    // failure the stored copy and the active session stay as they were.
    async function storePending(next) {
        const version = generation;
        try {
            const image = app.snapshot();
            const bytes = await crypt("savePending", [image], [image.buffer]);
            meta = await write(db, { ...next, navigation: "" }, bytes);
        } catch (error) {
            // The caller discards the pending session if the user cancels.
            if (error === "conflict") state = "conflict";
            refresh();
            throw error;
        }
        await crypt("commit");
        dirty = version !== generation;
        state = dirty ? "pending" : "saved";
        if (dirty) timer = setTimeout(() => queue(save), 450);
        refresh();
    }

    // Remembered credentials are encrypted with a key that never leaves the
    // browser's crypto implementation. Anyone with this profile can use it.
    async function rememberCredential(id, text) {
        const kind = await crypt("kind", [text]);
        const key = await crypto.subtle.generateKey({ name: "AES-GCM", length: 256 }, false, ["encrypt", "decrypt"]);
        const iv = crypto.getRandomValues(new Uint8Array(12));
        const data = await crypto.subtle.encrypt({ name: "AES-GCM", iv }, key, new TextEncoder().encode(text));
        await keep(db, id, { key, iv, data, kind });
    }

    async function recallCredential(id) {
        const entry = await recall(db, id);
        if (!entry) return undefined;
        const plain = await crypto.subtle.decrypt({ name: "AES-GCM", iv: entry.iv }, entry.key, entry.data);
        return { text: new TextDecoder().decode(plain), kind: entry.kind };
    }

    function credentialDialog({ name, editable, attempt }) {
        const dialog = el("unlockDialog");
        let busy = false;
        el("nickname").value = name;
        el("nickname").readOnly = !editable;
        el("credential").value = "";
        el("credential").type = "password";
        el("showCredential").checked = false;
        el("remember").checked = false;
        for (const id of ["rememberRow", "rememberTip", "rememberNote"]) el(id).hidden = !canRemember;
        el("unlockError").textContent = "";
        el("showCredential").onchange = () => {
            el("credential").type = el("showCredential").checked ? "text" : "password";
        };
        return new Promise(resolve => {
            function finish(result) {
                el("credential").value = "";
                dialog.close();
                resolve(result);
            }
            el("unlockForm").onsubmit = async event => {
                event.preventDefault();
                const nickname = el("nickname").value.trim();
                const text = el("credential").value;
                if (busy || !nickname || !text.trim()) return;
                busy = true;
                el("unlockSubmit").disabled = el("unlockCancel").disabled = true;
                el("unlockSubmit").textContent = t("Unlocking…", "Разблокировка…");
                el("unlockError").textContent = "";
                try {
                    await attempt({ nickname, text, remember: el("remember").checked });
                    finish(true);
                } catch (error) {
                    el("unlockError").textContent = say(Object.hasOwn(messages, error) ? error : "crypto");
                    el("credential").select();
                } finally {
                    busy = false;
                    el("unlockSubmit").disabled = el("unlockCancel").disabled = false;
                    el("unlockSubmit").textContent = t("Unlock", "Разблокировать");
                }
            };
            el("unlockCancel").onclick = () => finish(false);
            dialog.oncancel = event => {
                event.preventDefault();
                if (!busy) finish(false);
            };
            dialog.showModal();
            (editable ? el("nickname") : el("credential")).focus();
        });
    }

    const titles = {
        create: ["Your new encrypted Folio", "Новый зашифрованный фолио"],
        convert: ["Encrypt this Folio", "Шифрование фолио"],
        code: ["New access code", "Новый код доступа"],
        recovery: ["New recovery key", "Новый ключ восстановления"],
    };
    const storedLabels = {
        create: ["I stored the access code and the recovery key", "Я сохранил(а) код доступа и ключ восстановления"],
        code: ["I stored the new access code. The old one keeps opening earlier copies.", "Я сохранил(а) новый код доступа. Старый по-прежнему открывает прежние копии."],
        recovery: ["I stored the new recovery key. The old one keeps opening earlier copies.", "Я сохранил(а) новый ключ восстановления. Старый по-прежнему открывает прежние копии."],
    };
    // Keys and the Folio are kept apart. The app never knows whether a
    // download was kept, so these notes only say what each copy can do.
    const keepNotes = {
        create: ["Keys alone can't bring back a lost Folio. Browsers can clear site data, so download the .rne file after changes you want to keep.",
                 "Одни ключи не вернут потерянный фолио. Браузер может удалить данные сайта, поэтому скачивайте файл .rne после изменений, которые хотите сохранить."],
        replace: ["Earlier downloads don't open with the new one. Download the .rne file again after this change.",
                  "Ранее скачанные копии новым не открываются. Скачайте файл .rne заново после этого изменения."],
    };

    // Show new credentials once. Resolves to the options, or null if cancelled.
    function secretsDialog(secrets, mode, name, work) {
        const dialog = el("secrets");
        const values = [["codeValue", secrets.code], ["rnekeyValue", secrets.rnekey], ["wordsValue", secrets.words]];
        let shown = false, busy = false;
        // Hidden credentials are not in the page at all: nothing to read,
        // select, announce or recover from a screenshot. Copy and save read
        // `secrets` directly, so they work while hidden.
        function render() {
            for (const [id, value] of values) {
                const field = el(id);
                field.classList.toggle("hidden", !shown);
                if (shown) {
                    field.textContent = value ?? "";
                } else {
                    const mask = document.createElement("span");
                    mask.setAttribute("aria-hidden", "true");
                    mask.textContent = "••••••••••••";
                    const label = document.createElement("span");
                    label.className = "sr";
                    label.textContent = t("Hidden", "Скрыто");
                    field.replaceChildren(mask, label);
                }
            }
        }
        render();
        el("secretsTitle").textContent = t(...titles[mode]);
        el("codeBlock").hidden = !secrets.code;
        el("recoveryBlock").hidden = !secrets.rnekey;
        el("protectNote").hidden = mode !== "create" && mode !== "convert";
        el("keepNote").textContent = t(...keepNotes[mode === "create" || mode === "convert" ? "create" : "replace"]);
        el("dropRow").hidden = mode !== "convert";
        el("dropPlain").checked = false;
        el("stored").checked = false;
        el("storedLabel").textContent = t(...storedLabels[mode === "convert" ? "create" : mode]);
        el("secretsOk").disabled = true;
        el("secretsError").textContent = "";
        el("reveal").textContent = t("Show", "Показать");
        el("stored").onchange = () => { el("secretsOk").disabled = !el("stored").checked; };
        el("reveal").onclick = () => {
            shown = !shown;
            render();
            el("reveal").textContent = shown ? t("Hide", "Скрыть") : t("Show", "Показать");
        };
        const copy = value => navigator.clipboard.writeText(value).catch(() => {
            el("secretsError").textContent = say("clipboard");
        });
        el("copyCode").onclick = () => copy(secrets.code);
        el("copyKey").onclick = () => copy(secrets.rnekey);
        el("copyWords").onclick = () => copy(secrets.words);
        el("saveSecrets").onclick = () => {
            const lines = [t("Inforno encrypted Folio", "Зашифрованный фолио Inforno") + ": " + name, ""];
            if (secrets.code) lines.push(t("Access code", "Код доступа") + ": " + secrets.code, "");
            if (secrets.rnekey) lines.push(
                t("Recovery key (either line opens the Folio)", "Ключ восстановления (открывает любая из строк)") + ":",
                secrets.rnekey, secrets.words, "",
                t("This is an Inforno recovery key, not a cryptocurrency wallet phrase.",
                  "Это ключ восстановления Inforno, а не фраза криптовалютного кошелька."), "");
            lines.push(t("This file holds keys, not notes. Keep it apart from your .rne downloads.",
                         "В этом файле ключи, а не заметки. Храните его отдельно от скачанных файлов .rne."));
            offer(lines.join("\n") + "\n", fileName(name, t("_Inforno_keys.txt", "_ключи_Inforno.txt")), "text/plain");
        };
        return new Promise(resolve => {
            function finish(result) {
                for (const [id] of values) el(id).textContent = "";
                dialog.close();
                resolve(result);
            }
            el("secretsForm").onsubmit = async event => {
                event.preventDefault();
                if (busy || !el("stored").checked) return;
                busy = true;
                el("secretsOk").disabled = el("secretsCancel").disabled = true;
                try {
                    await work({ dropPlain: el("dropPlain").checked });
                    finish(true);
                } catch (error) {
                    el("secretsError").textContent = say(Object.hasOwn(messages, error) ? error : "storage");
                } finally {
                    busy = false;
                    el("secretsOk").disabled = !el("stored").checked;
                    el("secretsCancel").disabled = false;
                }
            };
            el("secretsCancel").onclick = () => finish(false);
            dialog.oncancel = event => {
                event.preventDefault();
                if (!busy) finish(false);
            };
            dialog.showModal();
        });
    }

    async function createSecure(name) {
        const secrets = await crypt("create");
        const done = await secretsDialog(secrets, "create", name, async () => {
            await usePending(fresh(name, "rne"), () => app.blank());
        });
        if (!done) await rne.call("discard").catch(() => {});
    }

    async function encryptCurrent() {
        if (secure() || locked) return;
        clearTimeout(timer);
        if (dirty) await save();
        if (!db) db = await openStore();
        const secrets = await crypt("create");
        const plain = meta;
        const done = await secretsDialog(secrets, "convert", plain.name, async ({ dropPlain }) => {
            // Same connection, new identity. The plain record stays unless asked.
            await storePending(fresh(plain.name, "rne"));
            remembered = false;
            if (dropPlain && plain.revision) await remove(db, plain.id).catch(report);
            refresh();
        });
        if (!done) await rne.call("discard").catch(() => {});
    }

    async function replaceCredential(mode) {
        if (!secure() || locked) return;
        clearTimeout(timer);
        if (dirty) await save();
        if (dirty) return report(state === "conflict" ? "conflict" : "lockFailed");
        const secrets = await crypt(mode === "code" ? "newCode" : "newRecovery");
        const done = await secretsDialog(secrets, mode, meta.name, async () => {
            await storePending(meta);
            const saved = canRemember && await recallCredential(meta.id).catch(() => undefined);
            if (saved?.kind === (mode === "code" ? "code" : "recovery")) {
                await rememberCredential(meta.id, mode === "code" ? secrets.code : secrets.rnekey).catch(() => {});
            }
        });
        if (!done) await rne.call("discard").catch(() => {});
    }

    async function openEncrypted(bytes, name) {
        await credentialDialog({ name, editable: true, attempt: ({ nickname, text, remember }) => serial(async () => {
            const image = await crypt("open", [bytes.slice(), text]);
            if (!await usePending(fresh(nickname, "rne"), restoring(image))) return;
            if (remember && canRemember) await rememberCredential(meta.id, text).then(
                () => { remembered = true; refresh(); }, () => report("rememberFailed"));
            bytes.fill(0);
        }) });
    }

    async function unlockStored(text, remember) {
        const record = await load(db, meta.id);
        const image = await crypt("open", [record.bytes, text], [record.bytes.buffer]);
        await usePending({ ...record.meta, kind: "rne" }, restoring(image));
        if (remember && canRemember) await rememberCredential(meta.id, text).then(
            () => { remembered = true; refresh(); }, () => report("rememberFailed"));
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
            name.textContent = (row.kind === "rne" ? "🔒 " : "") + row.name;
            const time = document.createElement("small");
            time.textContent = new Date(row.modified).toLocaleString(document.documentElement.lang);
            button.append(name, time);
            button.onclick = () => queue(async () => {
                const record = await load(db, row.id);
                if (row.kind === "rne" || rne.isEncrypted(record.bytes)) {
                    await use({ ...record.meta, kind: "rne" }, () => enterLocked(record.meta));
                    locked = true;
                    remembered = Boolean(await recall(db, row.id).catch(() => undefined));
                    refresh();
                } else {
                    await use(record.meta, () => app.restore(record.bytes, record.meta.navigation));
                }
            });
            const line = document.createElement("div");
            line.className = "entry-row";
            line.append(button);
            if (row.id !== meta.id) {
                const drop = document.createElement("button");
                drop.className = "drop";
                drop.textContent = t("Delete", "Удалить");
                drop.title = t("Delete from this browser", "Удалить из этого браузера");
                drop.onclick = () => {
                    if (!confirm(t(
                        `Delete “${row.name}” from this browser? Downloaded files are not affected.`,
                        `Удалить «${row.name}» из этого браузера? Скачанные файлы не затрагиваются.`))) return;
                    queue(async () => { await remove(db, row.id); await showList(); });
                };
                line.append(drop);
            }
            target.append(line);
        }
    }

    el("library").ontoggle = () => {
        if (el("library").open) queue(showList);
    };
    el("dismiss").onclick = () => { problem = undefined; refresh(); };
    el("new").onsubmit = event => {
        event.preventDefault();
        const name = el("name").value.trim();
        el("library").open = false;
        if (name && el("secure").checked) queue(() => createSecure(name));
        else if (name) queue(() => use(fresh(name), () => app.blank()));
        el("name").value = "";
        el("secure").checked = false;
    };
    el("open").onclick = () => el("file").click();
    el("file").onchange = async () => {
        const file = el("file").files[0];
        if (!file) return;
        el("file").value = "";
        el("library").open = false;
        const name = file.name.replace(/\.rn[oe]$/i, "") || "Folio";
        let bytes;
        try {
            if (file.size > rne.MAX_FILE) throw "size";
            bytes = new Uint8Array(await file.arrayBuffer().catch(() => { throw "read"; }));
        } catch (error) {
            return report(error);
        }
        // The dialog queues its own work, so it must not wait inside the queue.
        if (rne.isEncrypted(bytes)) return openEncrypted(bytes, name);
        queue(async () => {
            if (file.size > 64 * 1024 * 1024) throw "size";
            await use(fresh(name), () => app.restore(bytes, ""));
        });
    };
    el("rename").onclick = () => {
        if (locked) return;
        const name = prompt(t("Nickname for this Folio in this browser:", "Название фолио в этом браузере:"), meta.name)?.trim();
        if (!name || name === meta.name) return;
        meta = { ...meta, name: name.slice(0, 120) };
        el("library").open = false;
        refresh();
        globalThis.folioChanged();
    };
    el("copy").onclick = () => queue(async () => {
        if (secure()) {
            // Never restore an access code that another tab replaced.
            const latest = await load(db, meta.id).catch(() => undefined);
            if (latest && rne.isEncrypted(latest.bytes)) {
                await crypt("adopt", [latest.bytes], [latest.bytes.buffer]).catch(error => {
                    if (error !== "authentication") throw error;
                });
            }
        }
        meta = fresh(meta.name + t(" (copy)", " (копия)"), meta.kind);
        dirty = true;
        state = "pending";
        await save();
    });
    el("download").onclick = () => queue(async () => {
        if (locked) return;
        const version = generation;
        let bytes = app.snapshot();
        if (secure()) bytes = await crypt("save", [bytes], [bytes.buffer]);
        offer(bytes, fileName(meta.name, secure() ? ".rne" : ".rno"));
        downloaded = version;
        if (state === "storage") state = "exported";
        else if (!dirty) state = "downloaded";
        refresh();
    });
    el("exportPlain").onclick = () => {
        el("protect").open = false;
        if (locked || !confirm(t(
            "Export an unencrypted copy? Anyone who can read the downloaded .rno file can read this Folio, including any logins in it.",
            "Экспортировать незашифрованную копию? Любой, кто сможет прочитать скачанный файл .rno, прочтёт и этот фолио, включая сохранённые в нём пароли."))) return;
        queue(() => offer(app.snapshot(), fileName(meta.name, ".rno")));
    };
    el("encrypt").onclick = () => { el("protect").open = false; queue(encryptCurrent); };
    el("lock").onclick = () => queue(lockNow);
    el("newCode").onclick = () => {
        el("protect").open = false;
        if (confirm(t(
            "Create a new access code? After the next save, only the new code and the recovery key open this Folio. Earlier downloads still open with the old code.",
            "Создать новый код доступа? После следующего сохранения фолио откроют только новый код и ключ восстановления. Ранее скачанные копии по-прежнему открываются старым кодом."
        ))) queue(() => replaceCredential("code"));
    };
    el("newRecovery").onclick = () => {
        el("protect").open = false;
        if (confirm(t(
            "Create a new recovery key? After the next save, the old recovery key no longer opens this Folio. Earlier downloads still open with it.",
            "Создать новый ключ восстановления? После следующего сохранения старый ключ больше не откроет фолио. Ранее скачанные копии по-прежнему открываются им."
        ))) queue(() => replaceCredential("recovery"));
    };
    el("forget").onclick = () => queue(async () => {
        await forget(db, meta.id);
        remembered = false;
        el("protect").open = false;
        refresh();
    });
    el("unlock").onclick = () => credentialDialog({
        name: meta.name, editable: false,
        attempt: ({ text, remember }) => serial(() => unlockStored(text, remember)),
    });
    el("unlockRemembered").onclick = () => queue(async () => {
        const saved = await recallCredential(meta.id).catch(() => undefined);
        if (!saved) {
            remembered = false;
            refresh();
            return;
        }
        el("unlockRemembered").disabled = true;
        try {
            await unlockStored(saved.text, false);
        } finally {
            el("unlockRemembered").disabled = false;
        }
    });

    // Optional auto-lock after inactivity. Off by default.
    let active = Date.now();
    for (const type of ["pointerdown", "keydown", "wheel"]) {
        window.addEventListener(type, () => { active = Date.now(); }, { capture: true, passive: true });
    }
    try { el("autolock").value = localStorage.getItem("inforno.autolock") ?? "0"; } catch { /* keep Never */ }
    el("autolock").onchange = () => {
        try { localStorage.setItem("inforno.autolock", el("autolock").value); } catch { /* session only */ }
    };
    setInterval(() => {
        const minutes = Number(el("autolock").value);
        if (minutes && secure() && !locked && Date.now() - active > minutes * 60000) queue(lockNow);
    }, 15000);

    document.addEventListener("visibilitychange", () => {
        if (document.hidden && dirty) queue(save);
    });
    // A page restored from the back/forward cache must not show decrypted data.
    window.addEventListener("pageshow", event => {
        if (event.persisted && secure() && !locked) queue(lockNow);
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
        if (last && (last.meta.kind === "rne" || rne.isEncrypted(last.bytes))) {
            // An encrypted Folio always starts locked.
            enterLocked(last.meta);
            remembered = Boolean(await recall(db, meta.id).catch(() => undefined));
        } else if (last) {
            await use(last.meta, () => app.restore(last.bytes, last.meta.navigation));
        } else {
            await use(meta, () => {});
        }
    } catch (error) {
        state = "storage";
        report(error);
    }
    refresh();
    return refresh;
}
