// qqbridge M2 靶场：Electron 主进程里加载 qqbridge-hook.dll，验：
//   1) 注册函数能拿到 napi_env（C++ 侧 stage=env）
//   2) 引导脚本能把 hook/hook.js 拉起来（stage=hook_started）
//   3) JS 能回调 C++（stage=action 那几行是 JS 调 native.stage 打出来的）
//   4) 命名管道上 hello → session_ready → action → action_result 完整回环
//
// 刻意不碰 QQ：宿主是 electron.exe，DLL 用 process.dlopen 加载（不是注入）。
// 真注入是 M2 后半段 launcher 的事，env 捕获这一关先在这里验。
//
// 用法：cd native\range && npx electron .
// 退出码：0 = 通过，1 = 失败（失败会打印原生 stage 日志尾部）。

'use strict';

const { app } = require('electron');
const crypto = require('crypto');
const fs = require('fs');
const net = require('net');
const path = require('path');

app.disableHardwareAcceleration();

const NATIVE_DIR = path.resolve(__dirname, '..');
const DLL_SRC = path.join(NATIVE_DIR, 'bin', 'qqbridge-hook.dll');
const HOOK_JS = path.join(NATIVE_DIR, 'hook', 'hook.js');
const LOG = path.join(__dirname, 'range-native.log');
const TIMEOUT_MS = 15000;

const pipeName = '\\\\.\\pipe\\qqbridge-range-' + crypto.randomBytes(8).toString('hex');
const token = crypto.randomBytes(32).toString('hex');

const log = (...a) => console.log('[range]', ...a);
let done = false;

function finish(code, reason) {
    if (done) return;
    done = true;
    if (code !== 0) {
        console.log('[range] FAIL:', reason || '');
        try {
            const text = fs.readFileSync(LOG, 'utf8').trim().split('\n').slice(-20).join('\n');
            console.log('[range] ---- native stage log（尾部）----');
            console.log(text || '(空)');
        } catch (e) {
            console.log('[range] 读不到原生日志:', e.message);
        }
    } else {
        console.log('[range] PASS:', reason || '');
    }
    setTimeout(() => app.exit(code), 100);
}

function main() {
    if (!fs.existsSync(DLL_SRC)) {
        return finish(1, '找不到 ' + DLL_SRC + '（先跑 native\\build.ps1）');
    }
    try {
        fs.unlinkSync(LOG);
    } catch (_) {}

    // dlopen 认 .node 后缀更稳：拷一份到同目录（同目录 = SelfDir 不变，../hook/hook.js 仍然对）
    const dll = path.join(NATIVE_DIR, 'bin', 'qqbridge-hook.range.node');
    fs.copyFileSync(DLL_SRC, dll);

    process.env.QQBRIDGE_PIPE = pipeName;
    process.env.QQBRIDGE_TOKEN = token;
    process.env.QQBRIDGE_HOOK = HOOK_JS;
    process.env.QQBRIDGE_LOG = LOG;

    let helloOk = false;
    let readyOk = false;
    let actionOk = false;

    const server = net.createServer((sock) => {
        let buf = '';
        sock.setEncoding('utf8');
        sock.on('data', (chunk) => {
            buf += chunk;
            let i = buf.indexOf('\n');
            while (i >= 0) {
                const line = buf.slice(0, i).trim();
                buf = buf.slice(i + 1);
                if (line) handleFrame(line, sock);
                i = buf.indexOf('\n');
            }
        });
        sock.on('error', (e) => finish(1, '管道错误: ' + e.message));
    });

    function handleFrame(line, sock) {
        let frame;
        try {
            frame = JSON.parse(line);
        } catch (e) {
            return finish(1, '收到非法 JSON: ' + line.slice(0, 120));
        }
        if (frame.type === 'hello') {
            if (frame.token !== token) return finish(1, 'hello token 不匹配');
            helloOk = true;
            log('hello ok，pid=' + frame.pid + ' protocol=' + frame.protocol_version);
            return;
        }
        if (frame.type === 'session_ready') {
            readyOk = true;
            log('session_ready ok');
            sock.write(
                JSON.stringify({
                    type: 'action',
                    id: crypto.randomBytes(16).toString('hex'),
                    request: { action: 'send_msg', params: { message_type: 'private', user_id: 1, message: [{ type: 'text', data: { text: 'ping' } }] } },
                }) + '\n'
            );
            return;
        }
        if (frame.type === 'action_result') {
            if (!frame.response || frame.response.status !== 'ok') {
                return finish(1, 'action_result 不是 ok: ' + JSON.stringify(frame));
            }
            actionOk = true;
            log('action_result ok');
            if (helloOk && readyOk && actionOk) finish(0, 'hello / session_ready / action 回环全部通过');
            return;
        }
        log('未知帧:', line.slice(0, 160));
    }

    server.listen(pipeName, () => {
        log('管道服务端就绪:', pipeName);
        log('加载 DLL:', dll);
        try {
            process.dlopen(module, dll);
            log('dlopen 返回，napi_register_module_v1 已执行');
        } catch (e) {
            return finish(1, 'dlopen 失败: ' + (e && (e.stack || e.message)));
        }
    });

    server.on('error', (e) => finish(1, '管道服务端错误: ' + e.message));

    setTimeout(() => {
        finish(1, '15 秒超时：hello=' + helloOk + ' ready=' + readyOk + ' action=' + actionOk);
    }, TIMEOUT_MS).unref();
}

app.whenReady().then(main);
