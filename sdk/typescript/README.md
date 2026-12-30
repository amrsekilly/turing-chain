# `@turingchain/agent-sdk`

Zero-dependency TypeScript / ESM SDK for **Turing Chain (`TRNG`)** verifiable AI inference and Native Agent Account guardrails.

## 5-Line Quickstart

```js
import { TuringAgentClient } from "@turingchain/agent-sdk";

const turing = new TuringAgentClient({ baseUrl: "http://127.0.0.1:8787", apiKey: "tg_dev_demo_key" });
const agent = await turing.createAgent({ maxPerTxTrng: 5, maxPerWindowTrng: 10 });
const reply = await turing.chatCompletion({ model: "qwen-2.5-32b-q4", prompt: "Summarize this contract", agentAddress: agent.agent_address });
console.log(reply.choices[0].message.content, reply.turing_verification.logit_merkle_root);
```

- **0% L1 protocol tax**: base `TRNG` has no hardcoded founder fee.
- **Transparent gateway margin**: optional `turing-gateway` routing fee is exposed on every response in `reply.turing_billing` and `X-Turing-Operator-Fee-*` headers.
