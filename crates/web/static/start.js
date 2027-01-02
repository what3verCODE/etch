import init, {start} from "./etch.js";

const main = document.querySelector("main");
const form = document.querySelector("form");
const status = document.querySelector("output");
const input = document.querySelector("input");
const params = new URLSearchParams(location.search);
const connecting = location.pathname === "/authorize";
const gallery = !connecting && params.has("gallery");
const encoder = new TextEncoder();
const decoder = new TextDecoder();
// Keep in sync with etch_core::transport::{WS_CHUNK, MAX_JSON}.
const chunkSize = 64 * 1024;
const maxJson = 128 * 1024 * 1024;
let socket;


function receive(ws, data) {
    return new Promise((resolve, reject) => {
        const timer = setTimeout(() => { ws.close(); finish(); reject("Истекло время ожидания ответа Etch"); }, 35000);
        const finish = () => {
            clearTimeout(timer);
            ws.onmessage = ws.onclose = ws.onerror = null;
        };
        ws.onclose = ws.onerror = () => {
            finish();
            reject("Соединение с Etch прервано");
        };
        let reply;
        let offset = 0;
        const invalid = () => {
            finish();
            reject("Некорректный ответ Etch");
        };
        ws.onmessage = ({data: part}) => {
            if (!(part instanceof ArrayBuffer) || part.byteLength > maxJson) return invalid();
            if (reply) {
                if (part.byteLength !== Math.min(chunkSize, reply.length - offset)) return invalid();
                reply.set(new Uint8Array(part), offset);
                offset += part.byteLength;
                if (offset < reply.length) return;
            } else if (part.byteLength === 5 && new DataView(part).getUint8(0) === 0) {
                const length = new DataView(part).getUint32(1, true);
                if (length <= chunkSize || length > maxJson) return invalid();
                reply = new Uint8Array(length);
                return;
            }
            finish();
            resolve(reply?.buffer ?? part);
        };
        ws.send(data);
    });
}

window.etch = {
    delay: ms => new Promise(resolve => setTimeout(resolve, ms)),
    async exchange(version, data) {
        const bytes = data.slice();
        try {
            if (socket?.readyState !== WebSocket.OPEN) {
                const url = new URL("/api/ws?chunks=1", location.href);
                url.protocol = location.protocol === "https:" ? "wss:" : "ws:";
                socket = new WebSocket(url);
                socket.binaryType = "arraybuffer";
                await new Promise((resolve, reject) => {
                    socket.onopen = resolve;
                    socket.onerror = () => reject("Сервис недоступен");
                });
                const hello = await receive(socket, encoder.encode(JSON.stringify([version, ""])));
                const result = JSON.parse(decoder.decode(hello));
                if (result.Err) throw "Сессия истекла. Обнови страницу для входа.";
            }
            return await receive(socket, bytes);
        } catch (error) {
            socket?.close();
            socket = undefined;
            throw String(error);
        }
    },
    async upload(path, data) {
        const response = await fetch("/api/" + path, {
            method: "POST",
            redirect: "error",
            headers: {"Content-Type": "application/json"},
            body: data.slice(),
        });
        if (!response.ok) throw await response.text() || "Ошибка сервиса " + response.status;
        return response.arrayBuffer();
    },
    pick(imagesOnly) {
        return new Promise(resolve => {
            const picker = document.createElement("input");
            picker.type = "file";
            picker.accept = (imagesOnly ? "" : ".etch,.penpot,.svg,") + ".png,.jpg,.jpeg,.webp";
            picker.onchange = () => resolve(picker.files[0]);
            picker.oncancel = () => resolve(null);
            picker.click();
        });
    },
    save(name, bytes) {
        const link = document.createElement("a");
        link.href = URL.createObjectURL(new Blob([bytes.slice()]));
        link.download = name;
        link.click();
        setTimeout(() => URL.revokeObjectURL(link.href), 60000);
    },
};

const get = id => document.getElementById(id);
const password = get("password");
const dialog = document.querySelector("dialog");
const loading = get("loading");
const primary = form.querySelector(".primary");
const roles = {owner:"Владелец", admin:"Администратор", editor:"Редактор", viewer:"Наблюдатель"};
let mode;
let profile;
const channel = new BroadcastChannel("etch-account");
channel.onmessage = () => location.reload();

async function account(action, fields = {}) {
    const response = await fetch("/api/account", {
        method:"POST", cache:"no-store", redirect:"error",
        headers:{"Content-Type":"application/json"},
        body: JSON.stringify({action,...fields})
    });
    if (response.status === 429) throw "Слишком много попыток. Подожди немного.";
    const result = await response.json();
    if (!response.ok) throw result.error || "Не удалось выполнить запрос";
    return result;
}

function showForm(action) {
    mode = action;
    const existing = mode === "login";
    const setup = mode === "setup";
    form.hidden = false;
    loading.hidden = true;
    form.querySelector("h1").textContent = setup ? "Создай аккаунт владельца" : existing ? "С возвращением" : "Создать аккаунт";
    get("intro").textContent = setup ? "Первый аккаунт получит доступ к существующим макетам этой установки." : existing ? "Введи логин и пароль, чтобы продолжить." : "У тебя будет своё личное пространство для макетов.";
    primary.textContent = setup ? "Создать и открыть Etch" : existing ? "Войти" : "Зарегистрироваться";
    get("toggle").textContent = existing ? "Создать аккаунт" : "Уже есть аккаунт? Войти";
    get("hint").hidden = existing;
    password.autocomplete = existing ? "current-password" : "new-password";
    password.minLength = existing ? 1 : 12;
    password.value = "";
    status.textContent = "";
    input.focus();
}

async function change(action, fields) {
    const output = dialog.querySelector("output");
    output.textContent = "";
    try {
        await account(action, fields);
        if (action === "member") {
            const result = await account("status");
            showProfile(result.profile);
            get("invite").reset();
        } else {
            if (!connecting) channel.postMessage("changed");
            history.replaceState(null,"",location.pathname);
            location.reload();
        }
    } catch (error) {
        output.textContent = String(error);
    }
}

function showProfile(data) {
    profile = data;
    const current = data.spaces.find(s => s.id === data.active);
    get("account").textContent = data.login + "  ▾";
    get("space").textContent = current.name;
    get("spaces").replaceChildren(...data.spaces.map(s => new Option(s.name + " · " + roles[s.role],s.id,false,s.id === data.active)));
    dialog.querySelector("section").hidden = current.personal;
    const admin = ["owner","admin"].includes(current.role);
    get("invite").hidden = !admin;
    get("invite").querySelector('[value="admin"]').disabled = current.role !== "owner";
    const members = get("members");
    members.replaceChildren();
    for (const [login,role] of Object.entries(data.members)) {
        const row = document.createElement("div");
        row.className = "row";
        const label = document.createElement("span");
        label.textContent = login;
        row.append(label);
        if (admin && role !== "owner" && (role !== "admin" || current.role === "owner")) {
            const select = document.createElement("select");
            select.setAttribute("aria-label","Роль " + login);
            for (const [id,title] of Object.entries(roles)) {
                if (id !== "owner" && (id !== "admin" || current.role === "owner")) select.add(new Option(title,id,false,id === role));
            }
            select.onchange = () => change("member",{login,role:select.value});
            const remove = document.createElement("button");
            remove.textContent = "Убрать";
            remove.onclick = () => change("member",{login,role:null});
            row.append(select,remove);
        } else row.append(roles[role]);
        members.append(row);
    }
}

async function connect() {
    const consent = get("consent");
    const fields = Object.fromEntries(params);
    async function request(approve, login) {
        const response = await fetch("/api/oauth", {
            method:"POST", cache:"no-store", redirect:"error",
            headers:{"Content-Type":"application/json"},
            body:JSON.stringify({...fields,approve,login})
        });
        if (!response.ok) throw "Ссылка недействительна или устарела. Начни подключение заново.";
        return response.json();
    }
    const info = await request(false);
    const callback = new URL(fields.redirect_uri);
    if (fields.state) callback.searchParams.set("state",fields.state);
    get("client").textContent = info.client || "локальное приложение";
    get("user").textContent = info.login;
    loading.hidden = true;
    consent.hidden = false;
    get("deny").onclick = () => {
        callback.searchParams.set("error","access_denied");
        location.replace(callback.href);
    };
    get("allow").onclick = async () => {
        get("allow").disabled = get("deny").disabled = true;
        try {
            const result = await request(true,info.login);
            callback.searchParams.set("code",result.code);
            location.replace(callback.href);
        } catch (error) {
            consent.querySelector("output").textContent = String(error);
            get("deny").disabled = false;
        }
    };
}

async function launch() {
    try {
        if (!gallery) {
            const result = await account("status");
            if (!result.profile) {
                get("toggle").hidden = result.setup || !result.registration;
                showForm(result.setup ? "setup" : "login");
                return;
            }
            if (connecting) { await connect(); return; }
            showProfile(result.profile);
            document.querySelector("header").hidden = false;
        }
        await init();
        await start(get("canvas"), location.hash.slice(1), gallery);
        main.hidden = true;
        get("canvas").focus();
    } catch (error) {
        loading.hidden = false;
        loading.textContent = String(error);
        const retry = document.createElement("button");
        retry.textContent = "Открыть заново";
        retry.onclick = () => { history.replaceState(null,"",location.pathname); location.reload(); };
        loading.append(document.createElement("br"),retry);
        if (profile) {
            const logout = document.createElement("button");
            logout.textContent = "Выйти";
            logout.onclick = () => change("logout");
            loading.append(logout);
        }
    }
}

form.onsubmit = async event => {
    event.preventDefault();
    primary.disabled = true;
    status.textContent = "";
    try {
        await account(mode,{login:input.value,password:password.value});
        password.value = "";
        if (!connecting) channel.postMessage("changed");
        form.hidden = true;
        loading.hidden = false;
        await launch();
    } catch (error) {
        status.textContent = String(error);
        password.focus();
    } finally {
        primary.disabled = false;
    }
};
get("toggle").onclick = () => showForm(mode === "login" ? "register" : "login");
get("close").onclick = () => dialog.close();
const linkField = get("mcp-url");
const linkStatus = get("mcp-status");
const showLink = get("show-mcp");
function clearLink() {
    showLink.hidden = linkField.hidden = linkStatus.hidden = true;
    linkField.value = linkStatus.textContent = "";
}
dialog.onclose = clearLink;
function selectLink() {
    linkField.hidden = linkStatus.hidden = false;
    showLink.hidden = true;
    linkField.focus();
    linkField.select();
    linkStatus.textContent = "Скопируй выделенную ссылку вручную.";
}
showLink.onclick = selectLink;
linkField.oncopy = event => event.stopPropagation();
async function copyLink(url) {
    if (navigator.clipboard?.writeText) {
        try {
            await navigator.clipboard.writeText(url);
            return true;
        } catch { /* Try selection-based copy on restricted browsers. */ }
    }
    // The Clipboard API is unavailable over HTTP on a LAN address.
    selectLink();
    try { return document.execCommand("copy"); } catch { return false; }
}
get("copy-mcp").onclick = async () => {
    clearLink();
    const copy = get("copy-mcp");
    copy.disabled = true;
    try {
        const result = await account("mcp_link");
        if (!dialog.open) return;
        const url = new URL("/mcp", location.origin);
        url.searchParams.set("token", result.token);
        linkField.value = url.href;
        if (await copyLink(url.href)) {
            linkField.hidden = true;
            showLink.hidden = false;
            linkStatus.textContent = "Ссылка скопирована";
        }
    } catch (error) {
        linkStatus.textContent = String(error);
    } finally {
        copy.disabled = false;
        if (dialog.open) linkStatus.hidden = false;
        else clearLink();
    }
};
get("account").onclick = async () => {
    dialog.showModal();
    try {
        const result = await account("status");
        if (!result.profile || result.profile.active !== profile.active) location.reload();
        else showProfile(result.profile);
    } catch (error) { dialog.querySelector("output").textContent = String(error); }
};
get("logout").onclick = () => change("logout");
get("spaces").onchange = e => change("switch",{id:e.target.value});
get("team").onsubmit = e => {
    e.preventDefault();
    change("create_team",{name:e.target.querySelector("input").value});
};
get("invite").onsubmit = e => {
    e.preventDefault();
    change("member",{login:e.target.querySelector("input").value,role:e.target.querySelector("select").value});
};
launch();
