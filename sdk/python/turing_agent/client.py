"""Zero-dependency Python 3.9+ client for Turing Chain (TRNG) AI Gateway."""

from __future__ import annotations

import json
import urllib.error
import urllib.parse
import urllib.request
from typing import Any, Dict, List, Optional


class TuringApiError(RuntimeError):
    """Raised when `turing-gateway` returns a non-2xx HTTP status."""

    def __init__(self, message: str, status: int, payload: Any = None) -> None:
        super().__init__(message)
        self.status = status
        self.payload = payload


class TuringAgentClient:
    """5-line client for verifiable AI inference and Native Agent guardrails."""

    def __init__(
        self,
        base_url: str = "http://127.0.0.1:8787",
        api_key: str = "tg_dev_demo_key",
        admin_token: Optional[str] = None,
        timeout: float = 20.0,
    ) -> None:
        self.base_url = base_url.rstrip("/")
        self.api_key = api_key
        self.admin_token = admin_token
        self.timeout = timeout

    def _request(
        self,
        method: str,
        path: str,
        body: Optional[Dict[str, Any]] = None,
        use_admin: bool = False,
    ) -> tuple[Any, Dict[str, str]]:
        headers: Dict[str, str] = {"Accept": "application/json"}
        if use_admin and self.admin_token:
            headers["X-Admin-Token"] = self.admin_token
        elif self.api_key:
            headers["Authorization"] = f"Bearer {self.api_key}"

        data_bytes: Optional[bytes] = None
        if body is not None:
            headers["Content-Type"] = "application/json"
            data_bytes = json.dumps(body).encode("utf-8")

        req = urllib.request.Request(
            url=f"{self.base_url}{path}",
            data=data_bytes,
            headers=headers,
            method=method,
        )
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as resp:
                raw = resp.read().decode("utf-8")
                parsed = json.loads(raw) if raw else None
                resp_headers = {k.lower(): v for k, v in resp.headers.items()}
                return parsed, resp_headers
        except urllib.error.HTTPError as exc:
            raw_err = exc.read().decode("utf-8", errors="replace")
            try:
                err_json = json.loads(raw_err)
            except json.JSONDecodeError:
                err_json = {"raw": raw_err}
            detail = err_json.get("error", f"HTTP {exc.code}")
            if isinstance(detail, dict):
                detail = detail.get("message", f"HTTP {exc.code}")
            raise TuringApiError(str(detail), exc.code, err_json) from exc

    def health(self) -> Dict[str, Any]:
        data, _ = self._request("GET", "/health")
        return data

    def list_models(self) -> Dict[str, Any]:
        data, _ = self._request("GET", "/v1/models")
        return data

    def chat_completion(
        self,
        model: str = "qwen-2.5-32b-q4",
        prompt: Optional[str] = None,
        messages: Optional[List[Dict[str, str]]] = None,
        max_tokens: Optional[int] = None,
        temperature: float = 0.0,
        agent_address: Optional[str] = None,
    ) -> Dict[str, Any]:
        resolved_messages = messages or [{"role": "user", "content": prompt or ""}]
        payload: Dict[str, Any] = {
            "model": model,
            "messages": resolved_messages,
            "temperature": temperature,
        }
        if max_tokens is not None:
            payload["max_tokens"] = max_tokens
        if agent_address is not None:
            payload["agent_address"] = agent_address
        data, headers = self._request("POST", "/v1/chat/completions", payload)
        data["_headers"] = {
            "operator_fee_bps": headers.get("x-turing-operator-fee-bps"),
            "operator_fee_usd": headers.get("x-turing-operator-fee-usd"),
            "operator_address": headers.get("x-turing-operator-address"),
            "job_id": headers.get("x-turing-job-id"),
            "l1_protocol_tax_bps": headers.get("x-turing-l1-protocol-tax-bps"),
        }
        return data

    def create_agent(
        self,
        max_per_tx_trng: float = 5.0,
        max_per_window_trng: float = 10.0,
        funding_trng: float = 25.0,
    ) -> Dict[str, Any]:
        data, _ = self._request(
            "POST",
            "/v1/agents",
            {
                "max_per_tx_trng": max_per_tx_trng,
                "max_per_window_trng": max_per_window_trng,
                "funding_trng": funding_trng,
            },
        )
        return data

    def agent_action(self, agent_address: str, action: str) -> Dict[str, Any]:
        encoded = urllib.parse.quote(agent_address, safe="")
        data, _ = self._request(
            "POST",
            f"/v1/agents/{encoded}/action",
            {"action": action},
        )
        return data

    def freeze_agent(self, agent_address: str) -> Dict[str, Any]:
        return self.agent_action(agent_address, "freeze")

    def billing_usage(self) -> Dict[str, Any]:
        data, _ = self._request("GET", "/v1/billing/usage")
        return data

    def list_alerts(self) -> Dict[str, Any]:
        data, _ = self._request("GET", "/v1/alerts")
        return data

    def topup_trng(self, tx_id: str, amount_trng: float) -> Dict[str, Any]:
        """Credit API key idempotently from a finalized on-chain TRNG deposit tx."""
        data, _ = self._request(
            "POST",
            "/v1/billing/topup/trng",
            {"tx_id": tx_id, "amount_trng": amount_trng},
        )
        return data

    def chat_completion_stream(
        self,
        model: str = "qwen-2.5-32b-q4",
        prompt: Optional[str] = None,
        messages: Optional[List[Dict[str, str]]] = None,
        max_tokens: Optional[int] = None,
        temperature: float = 0.0,
        agent_address: Optional[str] = None,
    ):
        """Yield OpenAI-compatible SSE `chat.completion.chunk` dicts until `[DONE]`."""
        resolved_messages = messages or [{"role": "user", "content": prompt or ""}]
        payload: Dict[str, Any] = {
            "model": model,
            "messages": resolved_messages,
            "temperature": temperature,
            "stream": True,
        }
        if max_tokens is not None:
            payload["max_tokens"] = max_tokens
        if agent_address is not None:
            payload["agent_address"] = agent_address
        req = urllib.request.Request(
            url=f"{self.base_url}/v1/chat/completions",
            data=json.dumps(payload).encode("utf-8"),
            headers={
                "Accept": "text/event-stream",
                "Authorization": f"Bearer {self.api_key}",
                "Content-Type": "application/json",
            },
            method="POST",
        )
        with urllib.request.urlopen(req, timeout=self.timeout) as resp:
            for raw_line in resp:
                line = raw_line.decode("utf-8").strip()
                if not line.startswith("data: "):
                    continue
                data_str = line[6:].strip()
                if data_str == "[DONE]":
                    break
                yield json.loads(data_str)
