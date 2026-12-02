// OneBot v11 mock 服务端：用于验证 openqq-rs 的 WebSocket 接入，不依赖真实 QQ。
// 用法：node tools\mock-onebot.cjs   （监听 ws://127.0.0.1:18080）
let WebSocketServer;
try {
  ({ WebSocketServer } = require('ws'));
} catch {
  console.error('[mock] 缺少依赖 ws。先在本目录安装：npm i ws');
  console.error('       或直接跑：npx -y -p ws node tools/mock-onebot.cjs');
  process.exit(1);
}

const wss = new WebSocketServer({ host: '127.0.0.1', port: 18080 });
console.log('[mock] OneBot v11 mock listening on ws://127.0.0.1:18080');

const script = [
  { post_type: 'message', message_type: 'private', time: 0, user_id: 10001,
    sender: { nickname: '小明' }, raw_message: 'OpenQQ 启动了吗？' },
  { post_type: 'message', message_type: 'group', time: 0, group_id: 20002, user_id: 10001,
    sender: { nickname: '小明' }, raw_message: '大家好，这是来自 mock 服务端的群消息' },
  { post_type: 'notice', notice_type: 'group_increase', time: 0, group_id: 20002, user_id: 30003 },
  { post_type: 'message', message_type: 'private', time: 0, user_id: 10001,
    sender: { nickname: '小明' }, raw_message: '发条消息试试，我会自动回复' },
];

let i = 0;
function push(ws, ev) {
  ev.time = Math.floor(Date.now() / 1000);
  ev.self_id = 99999;
  ws.send(JSON.stringify(ev));
}

wss.on('connection', (ws) => {
  console.log('[mock] client connected');
  push(ws, { post_type: 'meta_event', meta_event_type: 'lifecycle', sub_type: 'connect' });
  // 只播一遍脚本，之后保持安静（需要压测滚动时再改回循环）
  let n = 0;
  const timer = setInterval(() => {
    if (ws.readyState !== ws.OPEN) return;
    if (n >= script.length) { clearInterval(timer); return; }
    push(ws, { ...script[n++] });
  }, 2000);

  ws.on('message', (data) => {
    console.log('[mock] recv:', data.toString());
    let req;
    try { req = JSON.parse(data.toString()); } catch { return; }
    // 名单查询：群名 / 好友昵称
    if (req.action === 'get_group_list') {
      ws.send(JSON.stringify({ status: 'ok', retcode: 0, echo: req.echo ?? null, data: [
        { group_id: 20002, group_name: 'OpenQQ 测试群' },
        { group_id: 20003, group_name: '摸鱼闲聊群' },
      ] }));
      return;
    }
    if (req.action === 'get_friend_list') {
      ws.send(JSON.stringify({ status: 'ok', retcode: 0, echo: req.echo ?? null, data: [
        { user_id: 10001, nickname: '小明', remark: '' },
        { user_id: 10002, nickname: '小红', remark: '' },
      ] }));
      return;
    }
    // 动作回执
    ws.send(JSON.stringify({ status: 'ok', retcode: 0, data: { message_id: 424242 }, echo: req.echo ?? null }));
    // 模拟对方收到消息后 1 秒自动回复
    if (req.action === 'send_msg') {
      const p = req.params || {};
      setTimeout(() => {
        if (p.message_type === 'group') {
          push(ws, { post_type: 'message', message_type: 'group', group_id: p.group_id, user_id: 10001,
            sender: { nickname: '小明' }, raw_message: `收到：${p.message}` });
        } else {
          push(ws, { post_type: 'message', message_type: 'private', user_id: p.user_id,
            sender: { nickname: '小明' }, raw_message: `收到：${p.message}` });
        }
      }, 1000);
    }
  });
  ws.on('close', () => console.log('[mock] client disconnected'));
});
