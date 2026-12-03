// 群覆盖列表验证用：连上后往群 20002 依次发两条消息，看各自命中哪套规则。
// 预期（群 20002 有 rules 覆盖）：只回「本群回复」，「全局词」无回应。
const { WebSocketServer } = require('ws');
const PORT = Number(process.env.MOCK_PORT || 18080);
const wss = new WebSocketServer({ host: '127.0.0.1', port: PORT });
console.log('[mock-rules] listening on ws://127.0.0.1:' + PORT);

wss.on('connection', (ws) => {
  console.log('[mock-rules] client connected');
  ws.send(JSON.stringify({
    post_type: 'meta_event', meta_event_type: 'lifecycle', sub_type: 'connect',
    time: Math.floor(Date.now() / 1000), self_id: 99999,
  }));
  const msgs = ['全局词', '本群词'];
  let i = 0;
  const timer = setInterval(() => {
    if (ws.readyState !== ws.OPEN || i >= msgs.length) { clearInterval(timer); return; }
    const raw = msgs[i++];
    console.log('[mock-rules] push:', raw);
    ws.send(JSON.stringify({
      post_type: 'message', message_type: 'group', time: Math.floor(Date.now() / 1000),
      self_id: 99999, group_id: 20002, user_id: 10001,
      sender: { nickname: '小明' }, raw_message: raw,
    }));
  }, 2500);
  ws.on('message', (d) => {
    const s = d.toString();
    console.log('[mock-rules] recv:', s.slice(0, 400));
    let req; try { req = JSON.parse(s); } catch { return; }
    ws.send(JSON.stringify({ status: 'ok', retcode: 0, data: { message_id: 424242 }, echo: req.echo ?? null }));
  });
});
