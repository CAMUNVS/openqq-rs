// 插件流水线 mock：向 openqq-rs 推送一串命令消息，打印机器人回的 send_msg 内容。
// 用法：node tools\mock-plugins.cjs   （监听 ws://127.0.0.1:18080，配合 mock-llm.cjs 18081 测 /翻译）
let WebSocketServer;
try {
  ({ WebSocketServer } = require('ws'));
} catch {
  console.error('[mock] 缺少依赖 ws。先在本目录安装：npm i ws');
  process.exit(1);
}

const wss = new WebSocketServer({ host: '127.0.0.1', port: 18080 });
console.log('[mock] plugin pipeline mock listening on ws://127.0.0.1:18080');

// 依次推给机器人的消息（群 20002 / 小明 10001）
const script = [
  '今天天气真不错，大家来聊聊词云测试吧，词云真好玩',
  'openqq 插件测试 test cutwords 词云 词云',
  '[CQ:at,qq=99999] 在吗？想问问词云怎么玩',
  '/help',
  '/jrrp',
  '/签到',
  '/积分',
  '/表情包 上排 你好 世界',
  '/词云',
  '/热词榜',
  '/随机图',
  '/天气 资阳',
  '/翻译 把“你好世界”翻译成英文',
  '/点歌 稻香',
  '/词云图',
  '/谁艾特我',
  '/撤回',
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
    if (n >= script.length) {
      // 收尾：进群事件（欢迎语插件）
      push({ post_type: 'notice', notice_type: 'group_increase', group_id: 20002, user_id: 30003 });
      clearInterval(timer);
      setTimeout(() => { console.log('[mock] script done'); }, 3000);
      return;
    }
    push({
      post_type: 'message', message_type: 'group',
      group_id: 20002, user_id: 10001,
      message_id: 700000 + n,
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
      ws.send(JSON.stringify({ status: 'ok', retcode: 0, echo: req.echo ?? null, data: [
        { user_id: 10001, nickname: '小明', remark: '' },
      ] }));
      return;
    }
    console.log('[mock] recv:', s);
    ws.send(JSON.stringify({ status: 'ok', retcode: 0, data: { message_id: 424242 }, echo: req.echo ?? null }));
  });
  ws.on('close', () => console.log('[mock] client disconnected'));
});
