// 本地 mock 大模型：OpenAI 兼容 /v1/chat/completions
// 把收到的请求体追加到 llm-dump.jsonl，便于核对 system 里是否带人格提示词。
const http = require("http");
const fs = require("fs");

const DUMP = __dirname + "/../llm-dump.jsonl";

http
  .createServer((req, res) => {
    let body = "";
    req.on("data", (c) => (body += c));
    req.on("end", () => {
      let parsed = null;
      try {
        parsed = JSON.parse(body || "{}");
      } catch (e) {
        parsed = { parse_error: String(e), raw: body.slice(0, 500) };
      }
      fs.appendFileSync(
        DUMP,
        JSON.stringify({
          url: req.url,
          auth: req.headers.authorization || "",
          at: new Date().toISOString(),
          body: parsed,
        }) + "\n"
      );
      const reply = {
        id: "chatcmpl-mock",
        object: "chat.completion",
        choices: [
          {
            index: 0,
            message: {
              role: "assistant",
              content: "嘿嘿，我是大肥鱼呀，今天也要吃大白饭～",
            },
            finish_reason: "stop",
          },
        ],
      };
      req.socket.setNoDelay(true);
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify(reply));
    });
  })
  .listen(18081, () => console.log("mock llm listening 18081"));
