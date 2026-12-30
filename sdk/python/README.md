# `turing-agent-sdk` (Python)

Zero-dependency Python 3.9+ SDK for **Turing Chain (`TRNG`)** verifiable AI inference and Native Agent Account guardrails.

## 5-Line Quickstart

```python
from turing_agent import TuringAgentClient

turing = TuringAgentClient(base_url="http://127.0.0.1:8787", api_key="tg_dev_demo_key")
agent = turing.create_agent(max_per_tx_trng=5.0, max_per_window_trng=10.0)
reply = turing.chat_completion(model="qwen-2.5-32b-q4", prompt="Summarize this contract", agent_address=agent["agent_address"])
print(reply["choices"][0]["message"]["content"], reply["turing_verification"]["logit_merkle_root"])
```

- **0% L1 protocol tax**: base `TRNG` has no hardcoded founder fee.
- **Transparent gateway margin**: optional `turing-gateway` routing fee is returned in `reply["turing_billing"]` and `X-Turing-Operator-Fee-*` headers.
