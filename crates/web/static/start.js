import init, {start} from "./etch.js";

const main = document.querySelector("main");
const form = document.querySelector("form");
const status = document.querySelector("output");
const input = document.querySelector("input");
const params = new URLSearchParams(location.search);
const gallery = params.has("gallery");
const encoder = new TextEncoder();
const decoder = new TextDecoder();
let socket;
let token;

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
        ws.onmessage = event => {
            finish();
            resolve(event.data);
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
                const url = new URL("/api/ws", location.href);
                url.protocol = location.protocol === "https:" ? "wss:" : "ws:";
                socket = new WebSocket(url);
                socket.binaryType = "arraybuffer";
                await new Promise((resolve, reject) => {
                    socket.onopen = resolve;
                    socket.onerror = () => reject("Сервис недоступен");
                });
                const hello = await receive(socket, encoder.encode(JSON.stringify([version, token])));
                const result = JSON.parse(decoder.decode(hello));
                if (result.Err) throw "Проверьте ключ доступа и версию приложения";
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
            headers: {Authorization: "Bearer " + token, "Content-Type": "application/json"},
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

async function openEditor() {
    form.querySelector("button").disabled = true;
    status.textContent = "Открываю…";
    try {
        await init();
        await start(document.querySelector("canvas"), location.hash.slice(1), gallery);
        main.hidden = true;
        if (!gallery) sessionStorage.setItem("etch-token", token);
        document.querySelector("canvas").focus();
    } catch (error) {
        status.textContent = String(error);
        form.querySelector("button").disabled = false;
        input.focus();
    }
}

form.onsubmit = event => {
    event.preventDefault();
    token = input.value;
    input.value = "";
    openEditor();
};
token = sessionStorage.getItem("etch-token");
if (gallery || token) openEditor();
else input.focus();
