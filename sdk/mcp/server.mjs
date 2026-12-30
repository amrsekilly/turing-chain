#!/usr/bin/env node
/**
 * @turingchain/mcp-server — Zero-dependency stdio MCP server exposing Turing Chain
 * verifiable AI compute & Native Agent Account guardrails as native AI tools.
 */

import readline from "node:readline";
import { TuringAgentClient } from "../typescript/index.mjs";

const baseUrl = process.env.TURING_GATEWAY_URL || "http://127.0.0.1:8787";
const apiKey = process.env.TURING_API_KEY || "tg_dev_demo_key";
const client = new TuringAgentClient({ baseUrl, apiKey });

const TOOLS = [
  {
    name: "turing_verifiable_chat",
    description:
      "Run deterministic verifiable open-weight AI inference on Turing Chain (TRNG) and return text plus cryptographic logit_merkle_root proof and transparent fee breakdown.",
    inputSchema: {
      type: "object",
      properties: {
        model: { type: "string", description: "Model ID (default: qwen-2.5-32b-q4)" },
        prompt: { type: "string", description: "Prompt to evaluate deterministically" },
        agent_address: { type: "string", description: "Optional bound Native Agent Account address" },
      },
      required: ["prompt"],
    },
  },
  {
    name: "turing_create_agent_guardrail",
    description:
      "Create an on-chain Native Agent Account with protocol-enforced per-tx caps, rate-limit windows, allowlists, and an instant owner kill-switch.",
    inputSchema: {
      type: "object",
      properties: {
        max_per_tx_trng: { type: "number", description: "Max spend per transaction in TRNG (default 5)" },
        max_per_window_trng: { type: "number", description: "Max spend per 50-block window in TRNG (default 10)" },
        funding_trng: { type: "number", description: "Initial funding in TRNG (default 10)" },
      },
    },
  },
  {
    name: "turing_agent_action",
    description:
      "Execute or test an action on a Native Agent Account (`honest_spend`, `prompt_injection_amount`, `prompt_injection_recipient`, `freeze`, `unfreeze`).",
    inputSchema: {
      type: "object",
      properties: {
        agent_address: { type: "string", description: "Target trng1... agent account address" },
        action: { type: "string", description: "Action name" },
      },
      required: ["agent_address", "action"],
    },
  },
  {
    name: "turing_list_guardrail_alerts",
    description: "List blocked prompt-injection and kill-switch freeze alerts recorded by turing-gateway.",
    inputSchema: { type: "object", properties: {} },
  },
  {
    name: "turing_billing_usage",
    description: "Return API key credit balance, total spend, transparent operator fee margin, and L1 protocol tax (always 0 bps).",
    inputSchema: { type: "object", properties: {} },
  },
];

function send(msg) {
  process.stdout.write(`${JSON.stringify(msg)}\n`);
}

async function handleToolCall(name, args = {}) {
  switch (name) {
    case "turing_verifiable_chat":
      return client.chatCompletion({
        model: args.model || "qwen-2.5-32b-q4",
        prompt: String(args.prompt || ""),
        agentAddress: args.agent_address,
      });
    case "turing_create_agent_guardrail":
      return client.createAgent({
        maxPerTxTrng: args.max_per_tx_trng ?? 5.0,
        maxPerWindowTrng: args.max_per_window_trng ?? 10.0,
        fundingTrng: args.funding_trng ?? 10.0,
      });
    case "turing_agent_action":
      return client.agentAction(String(args.agent_address), String(args.action));
    case "turing_list_guardrail_alerts":
      return client.listAlerts();
    case "turing_billing_usage":
      return client.billingUsage();
    default:
      throw new Error(`Unknown tool: ${name}`);
  }
}

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on("line", async (line) => {
  const trimmed = line.trim();
  if (!trimmed) return;
  let req;
  try {
    req = JSON.parse(trimmed);
  } catch {
    return;
  }
  const { id, method, params } = req;
  if (method === "notifications/initialized") return;

  try {
    if (method === "initialize") {
      send({
        jsonrpc: "2.0",
        id,
        result: {
          protocolVersion: "2024-11-05",
          capabilities: { tools: {} },
          serverInfo: { name: "turing-guardrails-mcp", version: "0.5.0" },
        },
      });
    } else if (method === "ping") {
      send({ jsonrpc: "2.0", id, result: {} });
    } else if (method === "tools/list") {
      send({ jsonrpc: "2.0", id, result: { tools: TOOLS } });
    } else if (method === "tools/call") {
      const data = await handleToolCall(params.name, params.arguments);
      send({
        jsonrpc: "2.0",
        id,
        result: {
          content: [{ type: "text", text: JSON.stringify(data, null, 2) }],
        },
      });
    } else if (id !== undefined) {
      send({
        jsonrpc: "2.0",
        id,
        error: { code: -32601, message: `Method not found: ${method}` },
      });
    }
  } catch (err) {
    if (id !== undefined) {
      send({
        jsonrpc: "2.0",
        id,
        result: {
          isError: true,
          content: [{ type: "text", text: String(err.message || err) }],
        },
      });
    }
  }
});
