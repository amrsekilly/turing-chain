import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import readline from "node:readline";
import { fileURLToPath } from "node:url";
import path from "node:path";

const here = path.dirname(fileURLToPath(import.meta.url));
const serverPath = path.join(here, "server.mjs");

const child = spawn(process.execPath, [serverPath], {
  env: {
    ...process.env,
    TURING_GATEWAY_URL: process.env.TURING_GATEWAY_URL || "http://127.0.0.1:8787",
    TURING_API_KEY: process.env.TURING_API_KEY || "tg_dev_demo_key",
  },
  stdio: ["pipe", "pipe", "inherit"],
});

const rl = readline.createInterface({ input: child.stdout });
const waiters = new Map();

rl.on("line", (line) => {
  const msg = JSON.parse(line);
  const resolve = waiters.get(msg.id);
  if (resolve) {
    waiters.delete(msg.id);
    resolve(msg);
  }
});

function rpc(id, method, params = {}) {
  return new Promise((resolve) => {
    waiters.set(id, resolve);
    child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
  });
}

try {
  const init = await rpc(1, "initialize", { protocolVersion: "2024-11-05" });
  assert.equal(init.result.serverInfo.name, "turing-guardrails-mcp");

  const list = await rpc(2, "tools/list");
  assert.ok(list.result.tools.length >= 5);

  const usageCall = await rpc(3, "tools/call", {
    name: "turing_billing_usage",
    arguments: {},
  });
  const usage = JSON.parse(usageCall.result.content[0].text);
  assert.equal(usage.l1_protocol_tax_bps, 0);

  const chatCall = await rpc(4, "tools/call", {
    name: "turing_verifiable_chat",
    arguments: { prompt: "Verify MCP tool inference on Turing Chain" },
  });
  const chat = JSON.parse(chatCall.result.content[0].text);
  assert.ok(chat.turing_verification.logit_merkle_root);

  console.log(
    `MCP Server OK | tools=${list.result.tools.length} | job=${chat.turing_verification.job_id.slice(0, 12)} | l1_tax=0bps`
  );
} finally {
  child.kill();
}
