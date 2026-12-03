// 管理动作与剩余命令的 mock 流水线（端口 18080）
let WebSocketServer;
try {
  ({ WebSocketServer } = require('ws'));
} catch {
  console.error('[mock] 缺少依赖 ws');
  process.exit(1);
}

const wss = new WebSocketServer({ host: '127.0.0.1', port: 18080 });
console.log('[mock] admin pipeline mock listening');

const script = [
  '/表情包色卡 今天也要加油',
  '/统计',
  '/签到榜',
  '/关键词 加 测试词|收到收到',
  '/关键词 列表',
  '/欢迎语 查看',
  '/禁言 10001 5',
  '/解禁 10001',
  '/全员禁言 开',
  '/全员禁言 关',
  '/踢人 10002',
];

wss.on('connection', (ws) => {
  console.log('[mock] client connected');
  const push = (ev) => {
    ev.time = Math.floor(Date.now() / 1000);
    ev.self_id = 99999;
    ws.send(JSON.stringify(ev));
  };
  push({ post_type: 'meta_event', meta_event_type: 'lifecycle', sub_type: 'connect' });

  let n = 0;
  const timer = setInterval(() => {
    if (ws.readyState !== ws.OPEN) { clearInterval(timer); return; }
    if (n >= script.length) { clearInterval(timer); setTimeout(() => console.log('[mock] script done'), 2500); return; }
    push({
      post_type: 'message', message_type: 'group',
      group_id: 20002, user_id: 10001,
      message_id: 800000 + n,
      sender: { nickname: '小明' }, raw_message: script[n++],
    });
  }, 1200);

  ws.on('message', (data) => {
    const s = data.toString();
    let req;
    try { req = JSON.parse(s); } catch { return; }
    if (req.action === 'get_group_list') {
      ws.send(JSON.stringify({ status: 'ok', retcode: 0, echo: req.echo ?? null, data: [
        { group_id: 20002, group_name: 'OpenQQ 测试群' },
      ] }));
      return;
    }
    if (req.action === 'get_friend_list') {
      ws.send(JSON.stringify({ status: 'ok', retcode: 0, echo: req.echo ?? null, data: [] }));
      return;
    }
    console.log('[mock] recv:', s);
    ws.send(JSON.stringify({ status: 'ok', retcode: 0, data: { message_id: 424242 }, echo: req.echo ?? null }));
  });
  ws.on('close', () => console.log('[mock] client disconnected'));
});
