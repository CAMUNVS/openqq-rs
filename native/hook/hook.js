// qqbridge 的 QQ 侧 hook（M2 靶场版）。
//
// 真身要挂在 QQ 的会话工厂上；靶场里只跑协议这一层：连命名管道 → hello → session_ready
// → 收 action 回 action_result。这样 M2 的验收（hello/ready 往返）不依赖 QQ 也能验，
// M3 再把"QQ 消息 → 事件帧"接进来，协议代码不用重写。
//
// 由 bootstrap.cpp 的引导脚本 require 进来并调用 start(native)：
//   native.stage(stage, detail) —— C++ 侧的日志通道，用来证明 env 捕获后能回调。

'use strict';

const net = require('net');

let sock = null;
let buffer = '';
let native = null;

function stage(name, detail) {
    try {
        if (native && typeof native.stage === 'function') native.stage(name, detail || '');
    } catch (_) {
        // 日志失败不能影响协议
    }
}

function send(obj) {
    if (!sock) return;
    try {
        sock.write(JSON.stringify(obj) + '\n');
    } catch (e) {
        stage('hook_failed', '写管道失败: ' + (e && e.message));
    }
}

function onFrame(frame) {
    const kind = frame && frame.type;
    if (kind === 'action') {
        const id = frame.id || '';
        const action = (frame.request && frame.request.action) || '?';
        stage('action', '收到 ' + action + ' id=' + id);
        // 靶场只验回环：真动作在 M3 接 QQ 会话后才有。
        send({
            type: 'action_result',
            id,
            response: { status: 'ok', retcode: 0, data: { action }, message: '' },
        });
        return;
    }
    if (kind === 'shutdown') {
        stage('hook', '收到 shutdown，断开');
        if (sock) sock.end();
        return;
    }
    stage('frame', '未识别的帧: ' + JSON.stringify(frame).slice(0, 200));
}

function start(nativeExports) {
    native = nativeExports;
    stage('hook_started', 'hook.js 已加载（pid ' + process.pid + '）');

    const pipe = process.env.QQBRIDGE_PIPE;
    const token = process.env.QQBRIDGE_TOKEN;
    if (!pipe) {
        stage('hook_failed', '缺少 QQBRIDGE_PIPE');
        return 'ERR 缺少 QQBRIDGE_PIPE';
    }
    if (!token) {
        stage('hook_failed', '缺少 QQBRIDGE_TOKEN');
        return 'ERR 缺少 QQBRIDGE_TOKEN';
    }

    sock = net.connect(pipe);
    sock.setEncoding('utf8');

    sock.on('connect', () => {
        stage('hook_connected', '已连上管道 ' + pipe);
        send({
            type: 'hello',
            token,
            pid: process.pid,
            protocol_version: 1,
            app_version: 'range-0.0.1',
            qq_version: 'none',
        });
        // 靶场没有 QQ 会话，就绪帧先给个空壳；M3 由会话工厂触发。
        send({ type: 'session_ready', self_id: 0, services: [] });
    });

    sock.on('data', (chunk) => {
        buffer += chunk;
        // 单帧上限 1 MiB：超了直接断，跟协议文档一致
        if (buffer.length > 1024 * 1024) {
            stage('hook_failed', '单帧超过 1 MiB，断开');
            sock.destroy();
            buffer = '';
            return;
        }
        let idx = buffer.indexOf('\n');
        while (idx >= 0) {
            const line = buffer.slice(0, idx).trim();
            buffer = buffer.slice(idx + 1);
            if (line) {
                try {
                    onFrame(JSON.parse(line));
                } catch (e) {
                    stage('hook_failed', '帧不是合法 JSON: ' + (e && e.message));
                }
            }
            idx = buffer.indexOf('\n');
        }
    });

    sock.on('error', (e) => stage('hook_failed', '管道错误: ' + (e && e.message)));
    sock.on('close', () => {
        stage('hook', '管道已关闭');
        sock = null;
    });

    return 'ok pid=' + process.pid;
}

module.exports = { start };
