import {
    openStore, list, row as storedRow, load, select, write, visit, remove, recall, keep, forget,
    rename, placed, drop, folders as storedFolders, addFolder, removeFolder, versions, saw,
} from "./storage.js";
import * as files from "./folders.js";
import * as opening from "./opening.js";
import * as rni from "./rni.js";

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
    oldFormat: ["Older Folio. Convert it with the desktop app first.", "Старый формат. Сначала преобразуйте его в настольной версии."],
    newer: ["This Folio needs a newer version of Inforno.", "Для этого фолио нужна более новая версия Inforno."],
    unsupported: ["Unsupported database objects or journal format. Open it on desktop.", "Неподдерживаемые объекты базы или журнал. Откройте файл на компьютере."],
    damaged: ["The Folio is damaged or incomplete.", "Фолио повреждён или неполон."],
    tooLarge: ["There isn't enough memory on this device for this Folio. Nothing was changed.", "На этом устройстве не хватает памяти для этого фолио. Ничего не изменилось."],
    memory: ["This device ran out of memory. Your notes are still open.", "Устройству не хватило памяти. Заметки остались открыты."],
    ended: ["Inforno stopped, probably because memory ran out. Reload the page.", "Inforno остановился. Вероятно, не хватило памяти. Перезагрузите страницу."],
    notOpen: ["Not open", "Не открыт"],
    unfinished: ["A Folio didn't finish opening here last time. It may be too large for this device.", "В прошлый раз один фолио не успел открыться. Возможно, он слишком велик для этого устройства."],
    read: ["Could not read this file.", "Не удалось прочитать файл."],
    busy: ["Editor busy. Please try again.", "Редактор занят. Повторите попытку."],
    wrongCode: ["Wrong code, or you are no longer a member of this Folio.", "Неверный код, или у вас больше нет доступа к этому фолио."],
    credential: ["That is not an access code or a recovery key. Check for typos.", "Это не код доступа и не ключ восстановления. Проверьте, нет ли опечаток."],
    format: ["This file is not an encrypted Inforno Folio.", "Это не зашифрованный фолио Inforno."],
    rniNewer: ["This encrypted Folio needs a newer version of Inforno.", "Для этого зашифрованного фолио нужна более новая версия Inforno."],
    rniSize: ["The encrypted file is incomplete or damaged, or too large for a browser.", "Зашифрованный файл неполон или повреждён, либо слишком велик для браузера."],
    author: ["This version was saved by someone who may only read.", "Эту версию сохранил участник, которому разрешено только чтение."],
    readOnly: ["You can read this Folio, but not save it. Save a copy to edit it.", "Вы можете читать этот фолио, но не сохранять. Чтобы редактировать, сохраните копию."],
    collection: ["This file is a collection. This version of Inforno can't open collections yet.", "Этот файл — коллекция. Эта версия Inforno пока не умеет открывать коллекции."],
    old: ["This Folio is in the old .rne format, which Inforno no longer opens.", "Этот фолио в старом формате .rne, который Inforno больше не открывает."],
    crypto: ["Encryption failed. Your Folio is still open.", "Ошибка шифрования. Фолио остался открыт."],
    worker: ["Encryption stopped. Enter the access code again to keep saving.", "Шифрование остановилось. Введите код доступа ещё раз, чтобы продолжить сохранение."],
    module: ["Could not load the encryption module. Check the connection and try again.", "Не удалось загрузить модуль шифрования. Проверьте соединение и повторите попытку."],
    downgrade: ["Refused to replace an encrypted Folio with unencrypted data.", "Отказано: зашифрованный фолио нельзя заменить незашифрованными данными."],
    lockFailed: ["Could not save, so the Folio stays unlocked. Download a copy.", "Не удалось сохранить, поэтому фолио остаётся открытым. Скачайте копию."],
    clipboard: ["Copying failed. Select the text instead.", "Не удалось скопировать. Выделите текст вручную."],
    filed: ["Saved in the folder", "Сохранено в папке"],
    filing: ["Saving in the folder…", "Сохранение в папке…"],
    permission: ["The folder isn't open. Changes stay in this browser for now.", "Папка не открыта. Изменения пока остаются в этом браузере."],
    changed: ["The file was changed elsewhere. Save a copy to keep your edits.", "Файл изменён в другом месте. Сохраните свои правки в копии."],
    gone: ["The file isn't in the folder any more. Save a copy to keep your edits.", "Файла больше нет в папке. Сохраните свои правки в копии."],
    failed: ["Could not write the file. Your changes are in this browser.", "Не удалось записать файл. Изменения остаются в этом браузере."],
    reread: ["This file was changed elsewhere. Unlock it again to see the new version.", "Этот файл изменён в другом месте. Разблокируйте его ещё раз, чтобы увидеть новую версию."],
    taken: ["There is already a file of this name.", "Файл с таким именем уже есть."],
    badName: ["A name can't have < > : \" / \\ | ? * or a dot at the start or end.", "В имени нельзя использовать < > : \" / \\ | ? * и точку в начале или в конце."],
    folder: ["Could not open this folder.", "Не удалось открыть эту папку."],
    older: ["Older or separate version", "Более ранняя или отдельная версия"],
    olderUnsaved: ["Nothing is saved in this older or separate version until you continue from it.", "В этой более ранней или отдельной версии ничего не сохраняется, пока вы не продолжите с неё."],
    separate: ["Another tab saved a version that your edits don't follow. Export a copy without encryption to keep them.", "Другая вкладка сохранила версию, с которой ваши правки не связаны. Экспортируйте копию без шифрования, чтобы сохранить их."],
    rememberFailed: ["Unlocked, but this device could not remember the code.", "Разблокировано, но устройство не смогло запомнить код."],
};
// The encryption worker reports short codes. Keep them apart from SQLite's.
const workerCodes = { unsupported: "rniNewer", size: "rniSize", locked: "worker" };
const crypt = (op, args, transfer) =>
    rni.call(op, args, transfer).catch(error => { throw workerCodes[error] ?? error; });

function fresh(name, kind) {
    const id = crypto.getRandomValues(new Uint32Array(4)).join("-");
    return kind ? { id, name, revision: 0, kind } : { id, name, revision: 0 };
}

// One record for each file, so that two tabs notice each other, and a
// remembered credential is found again.
const placeId = (folder, file) => `place:${folder}/${file}`;
// The files with changes in this browser that aren't in the file yet
const waitingIn = (folder, rows) => rows.filter(item => item.place?.folder === folder.id && item.place.pending).map(item => item.place.file);
const stem = file => file.replace(/\.rn[oi]$/i, "");
// From this size on, a remark says that some devices may not open it. As `LARGE` in
// inforno_folio/src/image.rs.
const LARGE = 64 * 1024 * 1024;
const mebibytes = size => (size / 1048576).toFixed(0);
// Memory that ran out in the page itself. A trap ends the whole module instead.
const reasonOf = error => error instanceof WebAssembly.RuntimeError ? "ended" : error instanceof RangeError ? "memory" : error;
// The locators of an encrypted file are within its first bytes.
const HEAD = 64 + 1024 * 1024;
// The container ID in a state that the encryption module gives out.
const container = state => Array.from(state.slice(1, 17), byte => byte.toString(16).padStart(2, "0")).join("");
const small = matchMedia("(max-width: 599px)");

// Autosave waits for a short break in typing. A save copies the whole Folio, on the only
// thread there is, so after a slow one it rests for about five times as long.
function pacing() {
    let took = 0, ended = 0;
    return {
        begin: () => performance.now(),
        end(begun, more = false) {
            ended = performance.now();
            took = ended - begun + (more ? took : 0);
        },
        pause() {
            const rest = took < 250 ? 0 : Math.min(5 * took, 30000);
            return Math.max(450, ended + rest - performance.now());
        },
    };
}

// Other tabs can see which Folios are open, so that none drops the browser's
// copy of a Folio that another one is using.
function holding() {
    let end = () => {}, held = Promise.resolve();
    const hold = id => {
        end();
        hold.ended = held; // when the one before is really free
        const until = new Promise(done => { end = done; });
        held = navigator.locks?.request("inforno open:" + id, { mode: "shared" }, () => until).catch(() => {});
    };
    return hold;
}

// No spaces in file names: each run of whitespace becomes one underscore.
const fileName = (name, extension) =>
    (name.trim() || "Folio").replace(/\s+|[\\/:*?"<>|]/g, "_").replace(/\.rn[oi]$/i, "") + extension;

function offer(bytes, name, type = "application/octet-stream") {
    const link = document.createElement("a");
    link.href = URL.createObjectURL(new Blob([bytes], { type }));
    link.download = name;
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 60000);
}

/** `shown` is how a file's name appears in a list, as in the desktop app. */
export async function startFolios(app, t, shown) {
    let db, meta = fresh(t("Quick tour", "Знакомство"));
    let state = "pending", problem, dirty = false, timer, tail = Promise.resolve();
    let generation = 0, downloaded = -1;
    // An encrypted record is selected but not decrypted. Nothing is saved.
    let locked = false;
    // The last Folio isn't opened by itself, because a tab ended while it was opened.
    // Then this is also locked, and not even its bytes are read.
    let halted = false;
    // How large the open Folio was when it was last opened or saved
    let size = 0;
    // What this device remembers for it: nothing, something that "fits" the
    // file, something for an "other" version, or "unknown".
    let remembered;
    // The state of the open encrypted Folio as it was last stored. And if it is an
    // older or a separate version: `{ lacks, oldList }`. Then nothing is saved
    // until the person continues from it.
    let mine, older;
    const secure = () => meta.kind === "rni";
    const say = key => t(...messages[key]);
    const sizeNote = size => size >= LARGE ? " · " + mebibytes(size) + t(" MiB", " МиБ") : "";
    const canRemember = Boolean(globalThis.crypto?.subtle);
    // For a Folio from a folder: "ok", or why its file isn't up to date.
    let folders = [], fileState = "ok", fileTimer, searching = Promise.resolve();
    const hold = holding(), pace = pacing();
    const folderOf = ({ place }) => folders.find(f => f.id === place?.folder)?.handle;

    function status() {
        if (halted) return "notOpen";
        if (locked) return "locked";
        if (older && !["conflict", "storage", "exported"].includes(state)) return "older";
        if (state !== "saved" || !meta.place) return state;
        if (fileState !== "ok") return fileState;
        return meta.place.pending ? "filing" : "filed";
    }

    function refresh() {
        el("current").textContent = meta.name;
        el("current").title = meta.name;
        el("badge").hidden = !secure();
        const now = status();
        el("status").textContent = say(now);
        el("status").dataset.state = now;
        el("copy").hidden = !["conflict", "storage", "changed", "gone", "older"].includes(now);
        el("older").hidden = !older;
        if (older) {
            const date = new Date(older.lacks * 1000).toLocaleString(document.documentElement.lang);
            el("olderWhat").textContent = [
                t(`This is an older or separate version. It lacks a save from ${date} that this browser knows.`,
                  `Это более ранняя или отдельная версия. В ней нет сохранения от ${date}, которое известно этому браузеру.`),
                older.oldList ? t("Older codes still open it, also for someone who has been removed since.",
                    "Старые коды всё ещё открывают её, в том числе тем, у кого доступа больше нет.") : "",
                t("Nothing is saved here until you continue.", "Пока вы не продолжите, здесь ничего не сохраняется."),
            ].filter(Boolean).join(" ");
        }
        el("reopen").hidden = !meta.place || fileState !== "permission";
        el("lock").hidden = !secure() || locked;
        el("download").textContent = secure() ? t("↓ Download .rni", "↓ Скачать .rni") : t("↓ Download .rno", "↓ Скачать .rno");
        el("download").disabled = el("encrypt").disabled = locked;
        el("large").hidden = locked || size < LARGE;
        el("large").textContent = t(`${mebibytes(size)} MiB. Some devices or browsers may not open it.`,
            `${mebibytes(size)} МиБ. Некоторые устройства или браузеры могут его не открыть.`);
        el("plainActions").hidden = secure();
        el("secureActions").hidden = !secure();
        for (const button of el("secureActions").querySelectorAll("button")) button.disabled = locked;
        if (older) el("newCode").disabled = el("newRecovery").disabled = true;
        el("forget").hidden = !remembered;
        el("locked").hidden = !locked || halted;
        el("lockedName").textContent = meta.name;
        el("halted").hidden = !halted;
        el("haltedName").textContent = meta.name + sizeNote(meta.size);
        app.here(meta.id, meta.name);
        el("onlyHere").hidden = Boolean(meta.place);
        el("otherVersion").hidden = remembered !== "other";
        el("unlockRemembered").hidden = remembered !== "fits";
        el("app").inert = locked;
        el("credential").placeholder = t("e.g. 7KQ3XRMV9HW2PD", "например, 7KQ3XRMV9HW2PD");
        el("unlockSubmit").textContent = t("Unlock", "Разблокировать");
        el("error").hidden = !problem;
        el("error").dataset.calm = problem === "unfinished";
        el("reason").textContent = problem ? say(problem) : "";
    }

    function report(error) {
        error = reasonOf(error);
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

    // While `work` opens the Folio `id`, a note says so, see `opening.js`. If this browser
    // has no record of it, the note only says that something is being opened.
    async function noted(id, work) {
        const about = id && db && await storedRow(db, id).catch(() => undefined) ? id : "";
        await opening.begin(db, about);
        let result;
        try {
            result = await work();
        } catch (error) {
            // After an ordinary error, it can be tried again. After this one, only in a new page.
            const reason = reasonOf(error);
            if (reason !== "ended") await opening.end(db, about);
            throw reason === "memory" ? "tooLarge" : error;
        }
        await opening.end(db, about);
        return result;
    }

    async function save() {
        if (!dirty || state === "conflict" || locked || older) return;
        const version = generation, begun = pace.begin();
        let done = false;
        try {
            if (!db) db = await openStore();
            let bytes = app.snapshot();
            size = bytes.length;
            // Drafts are part of the snapshot, so they are encrypted too.
            if (secure()) bytes = await crypt("save", [bytes], [bytes.buffer]);
            meta = await write(db, { ...meta, navigation: secure() ? "" : app.navigation() }, bytes);
            dirty = version !== generation;
            state = dirty ? "pending" : downloaded === generation && !meta.place ? "downloaded" : "saved";
            fileLater();
            done = true;
        } catch (failure) {
            const error = reasonOf(failure);
            state = error === "conflict" ? "conflict" : "storage";
            if (error !== "conflict" && error !== "storage" && typeof error === "string") report(error);
            if (error === "worker") setTimeout(resume);
        }
        pace.end(begun);
        refresh();
        if (done && secure()) await rememberSave();
    }

    // --- What this browser remembers of encrypted Folios (section 6) ---
    // If that fails, it only notices less later. Tabs take turns.
    const remembering = work =>
        (navigator.locks ? navigator.locks.request("inforno versions", work) : work()).catch(() => {});
    // A Folio from a folder is known by its file, not by the browser's copy.
    const inFile = () => !meta.place?.pending;

    // The Folio has just been opened. Is it the version that this browser knows?
    async function compareVersion() {
        await remembering(async () => {
            mine = await crypt("seen");
            if (!mine) return; // a new one
            const id = container(mine);
            const { own, newest } = await versions(db, meta.id, id);
            older = await crypt("judge", [own ?? new Uint8Array(), newest]);
            if (!older) await saw(db, meta.id, id, inFile() && mine, await crypt("newest", [newest, false]));
        });
    }

    // It has just been stored in this browser.
    async function rememberSave() {
        await remembering(async () => {
            mine = await crypt("seen");
            const id = container(mine);
            const { newest } = await versions(db, meta.id, id);
            await saw(db, meta.id, id, inFile() && mine, await crypt("newest", [newest, true]));
        });
    }

    // Its file or record has the state `mine`.
    const rememberFile = () => remembering(async () => {
        if (secure() && mine) await saw(db, meta.id, container(mine), mine);
    });

    // The browser's copy is saved first. The file follows once typing stops, so
    // that a sync program doesn't upload every word.
    function fileLater() {
        clearTimeout(fileTimer);
        if (meta.place) fileTimer = setTimeout(() => queue(saveFile), 1500);
    }

    // What is written is the stored copy, which is complete and, for an
    // encrypted Folio, encrypted already.
    async function saveFile() {
        if (!meta.place?.pending || !db || halted) return;
        const folder = folderOf(meta), begun = pace.begin();
        try {
            if (!folder) throw "gone";
            const record = await load(db, meta.id);
            if (record.meta.revision !== meta.revision) return; // another tab saved it
            const stamp = await files.save(folder, record.meta.place, record.bytes);
            meta = { ...meta, place: (await placed(db, meta, stamp))?.place ?? meta.place };
            fileState = "ok";
            await rememberFile();
        } catch (error) {
            fileState = ["permission", "changed", "gone"].includes(error) ? error : "failed";
        }
        pace.end(begun, true);
        refresh();
    }

    // Read a file and keep a copy in this browser. A copy that still matches the
    // file is used as it is: a new one would look like a change to other tabs.
    // So is one with changes that never reached the file. `saveFile` finds out
    // whether the file has changed too.
    async function readFile(folder, file) {
        const stored = await load(db, placeId(folder.id, file)).catch(() => undefined);
        const old = stored?.meta;
        if (old?.place.pending || old && await files.unchanged(folder.handle, old.place)) return stored;
        const { bytes, stamp } = await files.read(folder.handle, file);
        if (rni.isCollection(bytes, file)) throw "collection";
        const secret = rni.isEncrypted(bytes);
        if (!secret && /\.rni$/i.test(file)) throw "format";
        const id = placeId(folder.id, file);
        const next = {
            id, name: shown(stem(file)), revision: old?.revision ?? 0, ...(secret ? { kind: "rni" } : {}),
            navigation: secret ? "" : old?.navigation ?? "", place: { folder: folder.id, file, ...stamp, pending: false },
        };
        return { meta: await write(db, next, bytes, true), bytes };
    }

    async function openPlace(folder, file) {
        try {
            const id = placeId(folder.id, file);
            if (!await noted(id, async () => openRecord(await readFile(folder, file)))) return;
        } catch (error) {
            await tidy(placeId(folder.id, file));
            throw error;
        }
        await saveFile();
    }

    // --- Searching in Folios that aren't open ---

    // All that the tab "Folios" lists: keys, names and groups.
    async function searchable() {
        const places = [], large = [];
        const add = (size, ...place) => {
            places.push(place);
            if (size >= LARGE) large.push(place[0]);
        };
        if (db) {
            folders = await storedFolders(db);
            const rows = await list(db);
            for (const item of rows.filter(item => !folders.some(f => f.id === item.place?.folder))) {
                add(item.size, item.id, item.name, t("In this browser", "В этом браузере"));
            }
            for (const folder of folders) {
                const inIt = await files.list(folder.handle).catch(() => []);
                const names = [...new Set([...inIt, ...waitingIn(folder, rows)])];
                const sizes = await files.sizes(folder.handle, names);
                names.forEach((file, i) => add(sizes[i], placeId(folder.id, file), shown(stem(file)), folder.handle.name));
            }
        }
        return [...[0, 1, 2].map(i => places.map(place => place[i])), large];
    }

    function placeOf(key) {
        const folder = folders.find(f => key.startsWith(placeId(f.id, "")));
        return folder && [folder, key.slice(placeId(folder.id, "").length)];
    }

    // What is stored under this key, without keeping a copy. Nothing if it is
    // encrypted, or if the folder isn't open.
    async function peek(key) {
        const place = placeOf(key);
        const stored = await load(db, key).catch(() => undefined);
        const bytes = place && !stored?.meta.place?.pending
            ? (await files.read(place[0].handle, place[1])).bytes : stored?.bytes;
        return bytes && !stored?.meta.kind && !rni.isEncrypted(bytes) ? bytes : undefined;
    }

    // The results come along. `carried` ends that if nothing was opened.
    async function openResult(key) {
        const place = placeOf(key);
        app.carry(secure());
        try {
            if (place) await openPlace(...place);
            else await openStored(key);
        } finally {
            app.carried();
        }
    }

    // A copy that is complete in its file isn't needed, unless a tab uses it.
    async function tidy(id) {
        if (!id.startsWith("place:") || !navigator.locks) return;
        await hold.ended;
        await navigator.locks.request("inforno open:" + id, { ifAvailable: true }, lock => lock && drop(db, id));
    }

    // Has another program changed the open file? If nothing was changed here,
    // show the new version.
    async function lookAtFile() {
        if (!meta.place || !db || halted || fileState === "changed") return;
        const folder = folders.find(f => f.id === meta.place.folder);
        try {
            if (!folder) throw "gone";
            const same = await files.unchanged(folder.handle, meta.place);
            if (same || dirty || meta.place.pending) {
                fileState = same ? "ok" : "changed";
                if (same) await saveFile();
                return refresh();
            }
            const navigation = secure() ? "" : app.navigation();
            await noted(meta.id, async () => {
                const record = await readFile(folder, meta.place.file);
                fileState = "ok";
                if (record.meta.kind === "rni") {
                    const wasOpen = !locked;
                    if (wasOpen && await goOn(record)) return;
                    enterLocked(record.meta);
                    mine = undefined;
                    await lookForRemembered(record.bytes);
                    if (wasOpen) problem = "reread";
                    refresh();
                } else {
                    await use(record.meta, installing(record, navigation), false, true);
                }
            });
        } catch (failure) {
            const error = reasonOf(failure);
            if (["tooLarge", "ended"].includes(error)) problem = error;
            fileState = ["permission", "gone"].includes(error) ? error : "failed";
            refresh();
        }
    }

    // Go on with a newer version of the open Folio, for which its session needs no
    // code. Nothing is unsaved here. Returns false if the file doesn't follow
    // the version that is open. Then it is opened like any other.
    async function goOn(record) {
        if (!secure() || !mine) return false;
        const navigation = app.navigation(); // it stays in this page
        let image;
        try {
            image = await crypt("takeOver", [record.bytes, mine]);
        } catch {
            return false;
        }
        await usePending({ ...record.meta, kind: "rni" }, restoring(image, navigation), true);
        return true;
    }

    // The worker and its keys are gone, but the edits are still here. Open the
    // last stored copy only to recover the session; keep the current document.
    function resume() {
        if (!secure() || locked || el("unlockDialog").open) return;
        credentialDialog({ name: meta.name, editable: false, attempt: ({ text }) => serial(async () => {
            const record = await load(db, meta.id);
            const image = await crypt("open", [record.bytes, text], [record.bytes.buffer]);
            const newer = record.meta.revision !== meta.revision; // from another tab
            image.fill(0);
            // With the newest stored codes, so no replaced one comes back.
            await crypt("commit");
            // But the edits don't follow that tab's saves, and mustn't claim it.
            if (newer) await crypt("backTo", [mine]).catch(error => {
                rni.lock();
                throw error;
            });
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
    // A search in several Folios. The app asks from the middle of a frame, so
    // the answer waits until it is over.
    globalThis.folioSearch = () => {
        searching = searching.then(async () => {
            if (app.search_lists()) app.search_list(...await searchable());
            const clicked = app.search_clicked();
            if (clicked) queue(() => openResult(clicked));
            const next = app.search_next();
            // Nothing is lost if a very large one should end the tab.
            if (next && dirty) await queue(save);
            if (next) app.search_in(next, await peek(next).catch(() => undefined));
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
        timer = setTimeout(() => queue(save), pace.pause());
    };

    // Switch documents. A pending encryption session becomes active only
    // after its Folio is installed. Returns false if nothing changed. `file` is
    // an encrypted file that was picked.
    async function use(next, install, pending = false, stay = false, file) {
        clearTimeout(timer);
        if (dirty) await save();
        if (dirty && state === "pending") await save();
        if (!stay) await saveFile();
        if (dirty) {
            if (older) report("olderUnsaved");
            if (downloaded !== generation || !confirm(t(
                "This tab has unsaved changes. Leave only if you kept the downloaded copy.",
                "В этой вкладке есть несохранённые изменения. Продолжайте, только если сохранили скачанную копию."
            ))) return false;
        }
        // Synchronous validation and replacement. Failure keeps the old
        // connection, its identity and its revision together.
        install();
        const before = meta.id;
        // It has been read by whoever wanted something else now.
        if (halted) await opening.forget(db, before);
        meta = next;
        hold(meta.id);
        fileState = "ok";
        locked = halted = false;
        problem = undefined;
        generation++;
        dirty = !meta.revision;
        state = dirty ? "pending" : "saved";
        if (secure()) {
            if (pending) await crypt("commit");
        } else {
            rni.lock();
        }
        remembered = mine = older = undefined;
        if (pending) {
            await lookForRemembered();
            await compareVersion();
        }
        // A picked file is kept as it is. A save of its own would make a version of
        // it that nobody meant, and later ones from elsewhere would lack it.
        if (file && dirty) {
            await write(db, meta, file).then(kept => {
                meta = kept;
                dirty = false;
                state = "saved";
            }, () => { state = "storage"; });
        }
        if (!stay) showTab("chats");
        el("protect").open = false;
        refresh();
        if (dirty) await save();
        else await select(db, meta.id);
        if (before !== meta.id) await tidy(before);
        return true;
    }

    async function usePending(next, install, stay, file) {
        let done = false;
        try {
            done = await use(next, install, true, stay, file);
        } finally {
            if (!done) await rni.call("discard").catch(() => {});
        }
        return done;
    }

    // Decrypted bytes are wiped from the page after SQLite has copied them.
    const restoring = (image, navigation = "") => () => {
        try { app.restore(image, navigation); } finally { image.fill(0); }
        size = image.length;
    };

    // The record gives its bytes away, so that there is one copy less while the Folio is
    // stored again.
    const installing = (record, navigation) => () => {
        app.restore(record.bytes, navigation);
        size = record.bytes.length;
        record.bytes = undefined;
    };

    function enterLocked(record) {
        close({ ...record, kind: "rni" });
    }

    // Nothing is open, and `record` is only selected.
    function close(record) {
        rni.lock();
        app.blank();
        meta = record;
        hold(meta.id);
        locked = true;
        older = undefined;
        dirty = false;
        generation++;
        state = "saved";
    }

    async function lockNow() {
        if (!secure() || locked) return;
        clearTimeout(timer);
        if (dirty) await save();
        if (dirty) return report(older ? "olderUnsaved" : "lockFailed");
        await lookForRemembered();
        enterLocked(meta);
        refresh();
        await saveFile();
    }

    // Store the first save of a pending session, then make it active. On any
    // failure the stored copy and the active session stay as they were.
    async function storePending(next) {
        const version = generation;
        try {
            const image = app.snapshot();
            size = image.length;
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
        if (dirty) timer = setTimeout(() => queue(save), pace.pause());
        fileLater();
        refresh();
        await rememberSave();
    }

    // Remembered credentials are encrypted with a key that never leaves the
    // browser's crypto implementation. Anyone with this profile can use it.
    // The locator tells later which versions of the Folio it opens. It is the one
    // of the open session, so call this right after `text` opened or changed it.
    async function rememberCredential(id, text) {
        const kind = await crypt("kind", [text]);
        const locator = await crypt("locator");
        const key = await crypto.subtle.generateKey({ name: "AES-GCM", length: 256 }, false, ["encrypt", "decrypt"]);
        const iv = crypto.getRandomValues(new Uint8Array(12));
        const data = await crypto.subtle.encrypt({ name: "AES-GCM", iv }, key, new TextEncoder().encode(text));
        await keep(db, id, { key, iv, data, kind, locator });
    }

    async function recallCredential(id) {
        const entry = await recall(db, id);
        if (!entry) return undefined;
        const plain = await crypto.subtle.decrypt({ name: "AES-GCM", iv: entry.iv }, entry.key, entry.data);
        return new TextDecoder().decode(plain);
    }

    // Does what is remembered open this Folio? The file itself says so, and
    // nothing is tried. `bytes` is the file of a locked one.
    async function lookForRemembered(bytes) {
        remembered = undefined;
        if (!db) return;
        const entry = await recall(db, meta.id).catch(() => undefined);
        if (!entry) return;
        // From before there were locators. Nobody can tell what it opens.
        if (!entry.locator) return forget(db, meta.id).catch(() => {});
        try {
            const fits = locked ? await crypt("fitsFile", [bytes.slice(0, HEAD), bytes.length, entry.locator])
                : await crypt("fits", [entry.locator]);
            remembered = fits ? "fits" : "other";
        } catch {
            remembered = "unknown";
        }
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
                    const reason = reasonOf(error);
                    el("unlockError").textContent = say(Object.hasOwn(messages, reason) ? reason : "crypto");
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
        create: ["Keys alone can't bring back a lost Folio. Browsers can clear site data, so download the .rni file after changes you want to keep.",
                 "Одни ключи не вернут потерянный фолио. Браузер может удалить данные сайта, поэтому скачивайте файл .rni после изменений, которые хотите сохранить."],
        replace: ["Earlier downloads don't open with the new one. Download the .rni file again after this change.",
                  "Ранее скачанные копии новым не открываются. Скачайте файл .rni заново после этого изменения."],
    };

    // Show new credentials once. Resolves to the options, or null if cancelled.
    function secretsDialog(secrets, mode, name, work) {
        const dialog = el("secrets");
        const values = [["codeValue", secrets.code], ["rnikeyValue", secrets.rnikey], ["wordsValue", secrets.words]];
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
        el("recoveryBlock").hidden = !secrets.rnikey;
        el("protectNote").hidden = mode !== "create" && mode !== "convert";
        el("keepNote").textContent = t(...keepNotes[mode === "create" || mode === "convert" ? "create" : "replace"]);
        el("dropRow").hidden = mode !== "convert" || Boolean(meta.place);
        el("plainFile").hidden = mode !== "convert" || !meta.place;
        el("plainFile").textContent = meta.place ? t(
            `The encrypted copy is kept in this browser. The file ${meta.place.file} stays in the folder, and anyone can read it there until you delete it.`,
            `Зашифрованная копия хранится в этом браузере. Файл ${meta.place.file} остаётся в папке, и любой может прочитать его там, пока вы его не удалите.`) : "";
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
        el("copyKey").onclick = () => copy(secrets.rnikey);
        el("copyWords").onclick = () => copy(secrets.words);
        el("saveSecrets").onclick = () => {
            const lines = [t("Inforno encrypted Folio", "Зашифрованный фолио Inforno") + ": " + name, ""];
            if (secrets.code) lines.push(t("Access code", "Код доступа") + ": " + secrets.code, "");
            if (secrets.rnikey) lines.push(
                t("Recovery key (either line opens the Folio)", "Ключ восстановления (открывает любая из строк)") + ":",
                secrets.rnikey, secrets.words, "",
                t("This is an Inforno recovery key, not a cryptocurrency wallet phrase.",
                  "Это ключ восстановления Inforno, а не фраза криптовалютного кошелька."), "");
            lines.push(t("This file holds keys, not notes. Keep it apart from your .rni downloads.",
                         "В этом файле ключи, а не заметки. Храните его отдельно от скачанных файлов .rni."));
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
            await usePending(fresh(name, "rni"), () => app.blank());
        });
        if (!done) await rni.call("discard").catch(() => {});
    }

    async function encryptCurrent() {
        if (secure() || locked) return;
        clearTimeout(timer);
        if (dirty) await save();
        await saveFile();
        if (!db) db = await openStore();
        const secrets = await crypt("create");
        const plain = meta;
        const done = await secretsDialog(secrets, "convert", plain.name, async ({ dropPlain }) => {
            // Same connection, new identity. The plain record stays unless asked.
            await storePending(fresh(plain.name, "rni"));
            remembered = undefined;
            hold(meta.id);
            fileState = "ok";
            if (dropPlain && plain.revision) await remove(db, plain.id).catch(report);
            else await tidy(plain.id);
            refresh();
        });
        if (!done) await rni.call("discard").catch(() => {});
    }

    async function replaceCredential(mode) {
        if (!secure() || locked) return;
        clearTimeout(timer);
        if (dirty) await save();
        if (dirty) return report(state === "conflict" ? "conflict" : "lockFailed");
        const secrets = await crypt(mode === "code" ? "newCode" : "newRecovery");
        const done = await secretsDialog(secrets, mode, meta.name, async () => {
            // The new one takes the place of the old one here too, if that is
            // the one remembered. Another tab may have changed either.
            await lookForRemembered();
            const old = remembered === "fits" && await recall(db, meta.id).catch(() => undefined);
            await storePending(meta);
            if (old?.kind === mode) await rememberCredential(meta.id, secrets.code ?? secrets.rnikey).catch(() => {});
            await lookForRemembered();
            refresh();
        });
        if (!done) await rni.call("discard").catch(() => {});
    }

    async function openEncrypted(bytes, name) {
        await credentialDialog({ name, editable: true, attempt: ({ nickname, text, remember }) => serial(async () => {
            const opened = await noted("", async () => {
                const image = await decrypt([bytes, text]);
                return usePending(fresh(nickname, "rni"), restoring(image), false, bytes);
            });
            if (!opened) return;
            if (remember && canRemember) await rememberCredential(meta.id, text).then(
                () => { remembered = "fits"; refresh(); }, () => report("rememberFailed"));
            bytes.fill(0);
        }) });
    }

    // A worker that ends while it opens a file has run out of memory. The next call
    // starts another one.
    const decrypt = (args, transfer) => crypt("open", args, transfer).catch(error => { throw error === "worker" ? "tooLarge" : error; });

    async function unlockStored(text, remember, record) {
        await noted(meta.id, async () => {
            record ??= await load(db, meta.id);
            const image = await decrypt([record.bytes, text], [record.bytes.buffer]);
            await usePending({ ...record.meta, kind: "rni" }, restoring(image));
        });
        if (remember && canRemember) await rememberCredential(meta.id, text).then(
            () => { remembered = "fits"; refresh(); }, () => report("rememberFailed"));
    }

    // True if it was opened, or is waiting for its code.
    async function openRecord(record) {
        if (record.meta.kind === "rne") throw "old";
        if (record.meta.kind !== "rni" && !rni.isEncrypted(record.bytes)) {
            return use(record.meta, installing(record, record.meta.navigation));
        }
        if (!await use({ ...record.meta, kind: "rni" }, () => enterLocked(record.meta))) return false;
        locked = true;
        await lookForRemembered(record.bytes);
        refresh();
        return true;
    }

    const openStored = id => noted(id, async () => openRecord(await load(db, id)));

    // --- The tabs "Chats" and "Folios" ---

    function showTab(name) {
        const on = name === "folios";
        document.documentElement.classList.toggle("folios", on);
        el("library").hidden = !on;
        el("chatsTab").setAttribute("aria-pressed", !on);
        el("foliosTab").setAttribute("aria-pressed", on);
        app.sidebar(!on);
        if (on) {
            drawn = "";
            queue(showList);
        } else {
            options = undefined;
        }
    }
    el("chatsTab").onclick = () => {
        showTab("chats");
        if (small.matches) app.open_chats();
    };
    el("foliosTab").onclick = () => showTab("folios");

    // The row whose "…" is open, and what the list showed last.
    let options, drawn = "";

    function make(tag, props = {}, ...children) {
        const node = Object.assign(document.createElement(tag), props);
        node.append(...children);
        return node;
    }

    const again = () => { drawn = ""; return showList(); };

    // No marks: not which ones are encrypted, nor which are damaged.
    function row({ key, name, note, current, open, menu }) {
        const button = make("button", { className: "entry" }, make("b", { textContent: name }));
        if (note) button.append(make("small", { textContent: note }));
        if (current) button.setAttribute("aria-current", "true");
        button.onclick = current ? () => showTab("chats") : () => queue(open);
        const box = make("div", { className: "entry-row" }, button, more(key, name));
        return options === key ? [box, make("div", { className: "options" }, ...menu())] : [box];
    }

    function more(key, name) {
        const button = make("button", { className: "more", textContent: "…", title: t("Options", "Опции") });
        button.setAttribute("aria-label", button.title + ": " + name);
        button.setAttribute("aria-expanded", options === key);
        button.onclick = () => {
            options = options === key ? undefined : key;
            queue(again);
        };
        return button;
    }

    // A name and one button. `work` gets the name.
    function nameForm(value, label, action, work) {
        const field = make("input", { maxLength: 120, required: true, value, placeholder: label });
        field.setAttribute("aria-label", label);
        const form = make("form", { className: "inline" }, field, make("button", { textContent: action }));
        form.onsubmit = event => {
            event.preventDefault();
            const name = field.value.trim();
            if (name) queue(() => work(name));
        };
        return form;
    }

    function browserMenu(item) {
        const menu = [nameForm(item.name, t("Folio name", "Название фолио"), t("Rename", "Переименовать"), async name => {
            await rename(db, item.id, name);
            if (item.id === meta.id) meta = { ...meta, name };
            options = undefined;
            refresh();
            await again();
        })];
        if (item.id !== meta.id) {
            const gone = make("button", { className: "drop", textContent: t("Delete", "Удалить") });
            gone.onclick = () => queue(async () => {
                await remove(db, item.id);
                options = undefined;
                await again();
            });
            menu.push(make("div", { className: "remark" }, gone, make("small", {
                textContent: t("Only from this browser. Downloaded files stay. No Undo!", "Только из этого браузера. Скачанные файлы останутся. Нельзя отменить!"),
            })));
        }
        return menu;
    }

    async function newInFolder(folder, name) {
        if (/^\.|\.$|[<>:"/\\|?*\u0000-\u001f]/.test(name)) throw "badName";
        const file = name.replace(/\.rno$/i, "") + ".rno";
        const id = placeId(folder.id, file);
        await drop(db, id);
        if (await load(db, id).catch(() => undefined)) throw "taken"; // changes of a file that is gone
        const stamp = await files.create(folder.handle, file);
        await use({ id, name: shown(stem(file)), revision: 0, place: { folder: folder.id, file, ...stamp, pending: true } }, () => app.blank());
        await saveFile();
    }

    function folderMenu(folder, isOpen) {
        const menu = [];
        if (isOpen) menu.push(nameForm("", t("Folio name", "Название фолио"), t("New Folio here", "Новый фолио здесь"), name => newInFolder(folder, name)));
        const off = make("button", { className: "link", textContent: t("Remove from this list", "Убрать из списка") });
        off.onclick = () => queue(async () => {
            await save();
            await saveFile();
            await removeFolder(db, folder.id, meta.id);
            folders = await storedFolders(db);
            if (meta.place?.folder === folder.id) {
                const { place, ...rest } = meta;
                meta = rest;
            }
            options = undefined;
            refresh();
            await again();
        });
        menu.push(make("div", { className: "remark" }, off, make("small", { textContent: t("Deletes no files.", "Файлы не удаляются.") })));
        return menu;
    }

    async function showList() {
        if (!db || el("library").hidden) return;
        folders = await storedFolders(db);
        const rows = await list(db);
        const found = await Promise.all(folders.map(f => files.list(f.handle).catch(error => error)));
        const inBrowser = rows.filter(item => !folders.some(f => f.id === item.place?.folder));
        // Drawn again only if something changed, or a name being typed is lost.
        const now = JSON.stringify([rows, folders.map(f => [f.id, f.handle.name]), found, options, meta.id, document.documentElement.lang]);
        if (now === drawn) return;
        drawn = now;
        el("entries").replaceChildren(...inBrowser.flatMap(item => row({
            key: item.id, name: item.name, current: item.id === meta.id,
            note: new Date(item.modified).toLocaleString(document.documentElement.lang) + sizeNote(item.size),
            open: () => openStored(item.id),
            menu: () => browserMenu(item),
        })));
        el("folders").replaceChildren(...folders.flatMap((folder, i) => {
            const names = found[i], isOpen = Array.isArray(names);
            const name = folder.handle.name;
            const head = make("div", { className: "entry-row" }, make("h3", { textContent: name }), more(folder.id, name));
            const parts = [head];
            // Changes that aren't in a file yet are listed even if it is gone.
            const waiting = waitingIn(folder, rows);
            const shownFiles = [...new Set([...(isOpen ? names : []), ...waiting])];
            if (options === folder.id) parts.push(make("div", { className: "options" }, ...folderMenu(folder, isOpen)));
            if (names === "permission") {
                const button = make("button", { className: "reopen", textContent: t("Open the folder again", "Открыть папку снова") });
                button.onclick = () => reopen(folder);
                parts.push(button);
            } else if (!isOpen) {
                parts.push(make("p", { textContent: names === "gone" ? t("This folder isn't there now.", "Сейчас этой папки нет.") : say("folder") }));
            } else if (!shownFiles.length) {
                parts.push(make("p", { textContent: t("No Folios here yet.", "Здесь пока нет фолио.") }));
            }
            parts.push(...shownFiles.flatMap(file => {
                const id = placeId(folder.id, file);
                return row({
                    key: id, name: shown(stem(file)), current: id === meta.id,
                    note: waiting.includes(file) ? t("Has changes that aren't in the file yet", "Есть изменения, которых ещё нет в файле") : "",
                    open: () => openPlace(folder, file),
                    menu: () => [make("small", { textContent: `${name}/${file}` })],
                });
            }));
            return [make("div", { className: "folder" }, ...parts)];
        }));
    }

    // The browser only asks right after a click, so nothing comes before it.
    function reopen(folder) {
        const asked = files.ask(folder.handle);
        queue(async () => {
            if (await asked) await lookAtFile();
            await again();
        });
    }
    el("reopen").onclick = () => {
        const folder = folders.find(f => f.id === meta.place?.folder);
        if (folder) reopen(folder);
    };
    el("addFolder").hidden = !files.supported;
    el("noFolders").hidden = files.supported;
    el("addFolder").onclick = () => {
        const picked = files.pick();
        queue(async () => {
            const handle = await picked;
            if (!handle) return;
            if (!db) db = await openStore();
            for (const folder of await storedFolders(db)) if (await folder.handle.isSameEntry(handle)) return;
            await addFolder(db, { id: fresh("").id, handle });
            await again();
        });
    };

    // One click makes it a version like any other.
    el("continueOlder").onclick = () => queue(async () => {
        older = undefined;
        refresh();
        await rememberFile();
        await save();
    });
    // The canvas has a fixed place, so it makes room for the remark, and for a
    // status on a phone that needs another line.
    const bar = document.querySelector("nav");
    const room = new ResizeObserver(() => {
        const { style } = document.documentElement;
        style.setProperty("--bars", bar.offsetTop + bar.offsetHeight + "px");
        style.setProperty("--strip", el("older").offsetHeight + "px");
    });
    room.observe(bar);
    room.observe(el("older"));

    el("dismiss").onclick = () => { problem = undefined; refresh(); };
    el("new").onsubmit = event => {
        event.preventDefault();
        const name = el("name").value.trim();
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
        const name = file.name.replace(/\.rn[oi]$/i, "") || "Folio";
        const read = async part => new Uint8Array(await part.arrayBuffer().catch(() => { throw "read"; }));
        const bytes = await queue(() => noted("", async () => {
            const bytes = await read(file);
            if (rni.isCollection(bytes, file.name)) throw "collection";
            if (rni.isEncrypted(bytes)) return bytes;
            if (/\.rni$/i.test(file.name)) throw "format";
            await use(fresh(name), installing({ bytes }, ""));
        }));
        // The dialog queues its own work, so it must not wait inside the queue.
        if (bytes) await openEncrypted(bytes, name);
    };
    el("copy").onclick = () => queue(async () => {
        if (secure()) {
            // Never restore an access code that another tab replaced. A
            // damaged record must not keep the edits from being saved.
            const latest = await load(db, meta.id).catch(() => undefined);
            if (latest) {
                await crypt("takeMembers", [latest.bytes], [latest.bytes.buffer]).catch(error => {
                    if (["worker", "module"].includes(error)) throw error;
                });
            }
        }
        // From a folder: the edits move into the copy, and the file stays as it is.
        const moved = meta.place && state === "saved" && meta.id;
        older = undefined;
        meta = fresh(meta.name + t(" (copy)", " (копия)"), meta.kind);
        hold(meta.id);
        fileState = "ok";
        dirty = true;
        state = "pending";
        await save();
        if (moved && !dirty) await remove(db, moved);
        await again();
    });
    el("download").onclick = () => queue(async () => {
        if (locked) return;
        let version = generation, bytes;
        if (secure()) {
            // The stored file, if it has everything. A save that is stored
            // nowhere would be missing in every later version, and a device
            // that has seen it would say so.
            if (dirty) await save();
            const stored = dirty || !db ? undefined : await load(db, meta.id).catch(() => undefined);
            if (stored?.meta.revision === meta.revision) bytes = stored.bytes;
            version = generation;
        }
        if (!bytes) {
            bytes = app.snapshot();
            if (secure()) bytes = await crypt("save", [bytes], [bytes.buffer]);
        }
        offer(bytes, meta.place?.file ?? fileName(meta.name, secure() ? ".rni" : ".rno"));
        downloaded = version;
        if (state === "storage") state = "exported";
        else if (!dirty && !meta.place) state = "downloaded";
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
        remembered = undefined;
        el("protect").open = false;
        refresh();
    });
    el("tryAgain").onclick = () => queue(async () => {
        await openStored(meta.id);
        await lookAtFile();
    });
    el("unlock").onclick = () => credentialDialog({
        name: meta.name, editable: false,
        attempt: ({ text, remember }) => serial(() => unlockStored(text, remember)),
    });
    el("unlockRemembered").onclick = () => queue(async () => {
        el("unlockRemembered").disabled = true;
        try {
            // Another tab may have changed the Folio or what is remembered
            // since the button appeared. What doesn't fit is never tried.
            const record = await load(db, meta.id);
            await lookForRemembered(record.bytes);
            const text = remembered === "fits" && await recallCredential(meta.id).catch(() => undefined);
            if (text) await unlockStored(text, false, record);
            else refresh();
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
        if (document.hidden) {
            if (dirty) queue(save);
            queue(saveFile);
        } else {
            queue(lookAtFile);
        }
    });
    setInterval(() => {
        if (document.hidden) return;
        if (meta.place && !dirty) queue(lookAtFile);
        if (!el("library").hidden) queue(showList);
    }, 5000);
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
        folders = await storedFolders(db);
        // Nothing opens an `.rne` any more. It stays in the list, and can be deleted.
        const last = await storedRow(db).then(row => row?.kind === "rne" ? undefined : row);
        // Reading it is a large step already, so its notes come first.
        const unfinished = await opening.unfinished(db);
        if (last && unfinished.includes(last.id)) {
            close(last);
            halted = true;
        } else if (last) {
            await noted(last.id, async () => {
                const record = await load(db, last.id);
                if (record.meta.kind === "rni" || rni.isEncrypted(record.bytes)) {
                    // An encrypted Folio always starts locked.
                    enterLocked(record.meta);
                    await lookForRemembered(record.bytes);
                } else {
                    await use(record.meta, installing(record, record.meta.navigation));
                }
            }).catch(error => {
                if (error !== "tooLarge") throw error;
                close(last);
                halted = true;
                report(error);
            });
        } else {
            await use(meta, () => {});
        }
        // Another one, which nothing opens by itself. Saying it once is enough.
        const others = unfinished.filter(id => id !== last?.id);
        if (others.length) report("unfinished");
        for (const id of others) await opening.forget(db, id);
    } catch (error) {
        state = "storage";
        report(error);
    }
    queue(lookAtFile);
    refresh();
    return () => {
        refresh();
        if (!el("library").hidden) queue(showList);
    };
}
