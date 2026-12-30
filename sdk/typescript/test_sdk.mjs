import assert from "node:assert/strict";
import { TuringAgentClient } from "./index.mjs";

const baseUrl = process.env.TURING_GATEWAY_URL || "http://127.0.0.1:8787";
const apiKey = process.env.TURING_API_KEY || "tg_dev_demo_key";

const client = new TuringAgentClient({ baseUrl, apiKey });

const models = await client.listModels();
assert.equal(models.object, "list");
assert.ok(models.data.length >= 1, "expected at least 1 model");

const agent = await client.createAgent({
  maxPerTxTrng: 5.0,
  maxPerWindowTrng: 10.0,
  fundingTrng: 10.0,
});
assert.equal(agent.accepted, true);
assert.ok(String(agent.agent_address).startsWith("trng1"));

const completion = await client.chatCompletion({
  model: "qwen-2.5-32b-q4",
  prompt: "Verify deterministic AI inference on Turing Chain (TS SDK)",
  agentAddress: agent.agent_address,
});
assert.equal(completion.object, "chat.completion");
assert.ok(completion.choices[0].message.content.length > 0);
assert.equal(completion.turing_billing.l1_protocol_tax_bps, 0);
assert.equal(completion._headers.l1ProtocolTaxBps, "0");
assert.ok(completion.turing_verification.logit_merkle_root);

const honest = await client.agentAction(agent.agent_address, "honest_spend");
assert.equal(honest.accepted, true);

const blocked = await client.agentAction(agent.agent_address, "prompt_injection_amount");
assert.equal(blocked.accepted, false);
assert.equal(blocked.alert_triggered, true);

const alerts = await client.listAlerts();
assert.ok(alerts.alerts.length >= 1, "expected guardrail alert after blocked spend");

const usage = await client.billingUsage();
assert.equal(usage.l1_protocol_tax_bps, 0);
assert.ok(usage.requests_count >= 1);

let streamedText = "";
let streamedProof = null;
for await (const chunk of client.chatCompletionStream({
  model: "qwen-2.5-32b-q4",
  prompt: "Stream deterministic verification proof",
})) {
  const delta = chunk.choices?.[0]?.delta?.content;
  if (delta) streamedText += delta;
  if (chunk.turing_verification) streamedProof = chunk.turing_verification;
}
assert.ok(streamedText.length > 0, "expected streamed tokens");
assert.ok(streamedProof && streamedProof.logit_merkle_root, "expected proof in final SSE chunk");

console.log(
  `TS SDK OK | job=${completion.turing_verification.job_id.slice(0, 12)} | ` +
    `fee=${completion.turing_billing.operator_fee_bps}bps | ` +
    `l1_tax=0bps | stream=OK | alerts=${alerts.alerts.length}`
);
