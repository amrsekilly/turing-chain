# `@turingchain/mcp-server`

Zero-dependency **Model Context Protocol (MCP)** server exposing Turing Chain (`TRNG`) verifiable AI compute and Native Agent Account guardrails to **Claude Desktop, Cursor, and Antigravity**.

## Drop-in Config

```json
{
  "mcpServers": {
    "turing-guardrails": {
      "command": "node",
      "args": ["/path/to/turing-chain/sdk/mcp/server.mjs"],
      "env": {
        "TURING_GATEWAY_URL": "http://127.0.0.1:8787",
        "TURING_API_KEY": "tg_dev_demo_key"
      }
    }
  }
}
```

### Exposed Tools
- `turing_verifiable_chat` — Deterministic AI inference with `logit_merkle_root` proof
- `turing_create_agent_guardrail` — Provision a bounded Native Agent Account on-chain
- `turing_agent_action` — Execute or test spending / prompt-injection / kill-switch actions
- `turing_list_guardrail_alerts` — Inspect blocked attack & freeze alerts
- `turing_billing_usage` — Check balance, margin paid, and `0 bps` L1 tax
