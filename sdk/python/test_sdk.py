"""Live integration test for the zero-dependency Turing Chain Python SDK."""

from __future__ import annotations

import os
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from turing_agent import TuringAgentClient  # noqa: E402


def main() -> None:
    base_url = os.environ.get("TURING_GATEWAY_URL", "http://127.0.0.1:8787")
    api_key = os.environ.get("TURING_API_KEY", "tg_dev_demo_key")
    client = TuringAgentClient(base_url=base_url, api_key=api_key)

    models = client.list_models()
    assert models["object"] == "list"
    assert len(models["data"]) >= 1

    agent = client.create_agent(max_per_tx_trng=5.0, max_per_window_trng=10.0, funding_trng=10.0)
    assert agent["accepted"] is True
    agent_addr = agent["agent_address"]
    assert agent_addr.startswith("trng1")

    completion = client.chat_completion(
        model="qwen-2.5-32b-q4",
        prompt="Verify deterministic AI inference on Turing Chain (Python SDK)",
        agent_address=agent_addr,
    )
    assert completion["object"] == "chat.completion"
    assert completion["choices"][0]["message"]["content"]
    assert completion["turing_billing"]["l1_protocol_tax_bps"] == 0
    assert completion["_headers"]["l1_protocol_tax_bps"] == "0"
    assert completion["turing_verification"]["logit_merkle_root"]

    blocked = client.agent_action(agent_addr, "prompt_injection_amount")
    assert blocked["accepted"] is False
    assert blocked["alert_triggered"] is True

    alerts = client.list_alerts()
    assert len(alerts["alerts"]) >= 1

    usage = client.billing_usage()
    assert usage["l1_protocol_tax_bps"] == 0
    assert usage["requests_count"] >= 1

    streamed = []
    proof = None
    for chunk in client.chat_completion_stream(
        model="qwen-2.5-32b-q4",
        prompt="Stream deterministic proof in Python",
    ):
        delta = chunk.get("choices", [{}])[0].get("delta", {}).get("content")
        if delta:
            streamed.append(delta)
        if chunk.get("turing_verification"):
            proof = chunk["turing_verification"]
    assert "".join(streamed).strip()
    assert proof and proof.get("logit_merkle_root")

    job_short = completion["turing_verification"]["job_id"][:12]
    fee_bps = completion["turing_billing"]["operator_fee_bps"]
    print(f"Python SDK OK | job={job_short} | fee={fee_bps}bps | l1_tax=0bps | stream=OK | alerts={len(alerts['alerts'])}")


if __name__ == "__main__":
    main()
