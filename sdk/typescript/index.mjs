/**
 * @turingchain/agent-sdk — Zero-dependency ESM client for Turing Chain (`TRNG`)
 * OpenAI-compatible Verifiable AI Gateway & Native Agent Account guardrails.
 */

export class TuringApiError extends Error {
  /**
   * @param {string} message
   * @param {number} status
   * @param {unknown} payload
   */
  constructor(message, status, payload = null) {
    super(message);
    this.name = "TuringApiError";
    this.status = status;
    this.payload = payload;
  }
}

export class TuringAgentClient {
  /**
   * @param {{ baseUrl?: string, apiKey?: string, adminToken?: string }} [options]
   */
  constructor(options = {}) {
    this.baseUrl = (options.baseUrl || "http://127.0.0.1:8787").replace(/\/+$/, "");
    this.apiKey = options.apiKey || "tg_dev_demo_key";
    this.adminToken = options.adminToken || null;
  }

  /**
   * @param {string} method
   * @param {string} path
   * @param {unknown} [body]
   * @param {{ useAdmin?: boolean }} [opts]
   */
  async _request(method, path, body = undefined, opts = {}) {
    const headers = { Accept: "application/json" };
    if (opts.useAdmin && this.adminToken) {
      headers["X-Admin-Token"] = this.adminToken;
    } else if (this.apiKey) {
      headers["Authorization"] = `Bearer ${this.apiKey}`;
    }
    if (body !== undefined) {
      headers["Content-Type"] = "application/json";
    }
    const res = await fetch(`${this.baseUrl}${path}`, {
      method,
      headers,
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
    const text = await res.text();
    let json = null;
    if (text) {
      try {
        json = JSON.parse(text);
      } catch {
        json = { raw: text };
      }
    }
    if (!res.ok) {
      const msg =
        (json && json.error && json.error.message) ||
        (json && json.error) ||
        `HTTP ${res.status}`;
      throw new TuringApiError(String(msg), res.status, json);
    }
    return { data: json, headers: res.headers };
  }

  async health() {
    const { data } = await this._request("GET", "/health");
    return data;
  }

  async listModels() {
    const { data } = await this._request("GET", "/v1/models");
    return data;
  }

  /**
   * Runs verifiable deterministic AI inference via `/v1/chat/completions`.
   * Accepts either `prompt` (convenience) or standard OpenAI `messages`.
   */
  async chatCompletion({
    model = "qwen-2.5-32b-q4",
    prompt,
    messages,
    maxTokens,
    temperature = 0.0,
    agentAddress,
  } = {}) {
    const resolvedMessages =
      messages && messages.length > 0
        ? messages
        : [{ role: "user", content: prompt || "" }];
    const { data, headers } = await this._request("POST", "/v1/chat/completions", {
      model,
      messages: resolvedMessages,
      max_tokens: maxTokens,
      temperature,
      agent_address: agentAddress,
    });
    return {
      ...data,
      _headers: {
        operatorFeeBps: headers.get("x-turing-operator-fee-bps"),
        operatorFeeUsd: headers.get("x-turing-operator-fee-usd"),
        operatorAddress: headers.get("x-turing-operator-address"),
        jobId: headers.get("x-turing-job-id"),
        l1ProtocolTaxBps: headers.get("x-turing-l1-protocol-tax-bps"),
      },
    };
  }

  /**
   * Provisions a bounded on-chain Native Agent Account with spending guardrails.
   */
  async createAgent({
    maxPerTxTrng = 5.0,
    maxPerWindowTrng = 10.0,
    fundingTrng = 25.0,
  } = {}) {
    const { data } = await this._request("POST", "/v1/agents", {
      max_per_tx_trng: maxPerTxTrng,
      max_per_window_trng: maxPerWindowTrng,
      funding_trng: fundingTrng,
    });
    return data;
  }

  /**
   * Executes or tests an action on a Native Agent Account (`honest_spend`,
   * `prompt_injection_amount`, `prompt_injection_recipient`, `freeze`, `unfreeze`).
   */
  async agentAction(agentAddress, action) {
    const { data } = await this._request(
      "POST",
      `/v1/agents/${encodeURIComponent(agentAddress)}/action`,
      { action }
    );
    return data;
  }

  /** Instant owner kill-switch freezing the agent account immediately. */
  async freezeAgent(agentAddress) {
    return this.agentAction(agentAddress, "freeze");
  }

  async billingUsage() {
    const { data } = await this._request("GET", "/v1/billing/usage");
    return data;
  }

  async listAlerts() {
    const { data } = await this._request("GET", "/v1/alerts");
    return data;
  }

  /**
   * Permissionlessly credits the caller's API key from a finalized on-chain `TRNG` tx.
   */
  async topupTrng(txId, amountTrng) {
    const { data } = await this._request("POST", "/v1/billing/topup/trng", {
      tx_id: txId,
      amount_trng: amountTrng,
    });
    return data;
  }

  /**
   * Streams verifiable AI tokens via OpenAI-compatible Server-Sent Events (`stream: true`).
   * Yields each parsed `chat.completion.chunk` object until `data: [DONE]`.
   */
  async *chatCompletionStream({
    model = "qwen-2.5-32b-q4",
    prompt,
    messages,
    maxTokens,
    temperature = 0.0,
    agentAddress,
  } = {}) {
    const resolvedMessages =
      messages && messages.length > 0
        ? messages
        : [{ role: "user", content: prompt || "" }];
    const res = await fetch(`${this.baseUrl}/v1/chat/completions`, {
      method: "POST",
      headers: {
        Accept: "text/event-stream",
        Authorization: `Bearer ${this.apiKey}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        model,
        messages: resolvedMessages,
        max_tokens: maxTokens,
        temperature,
        agent_address: agentAddress,
        stream: true,
      }),
    });
    if (!res.ok) {
      throw new TuringApiError(`HTTP ${res.status}`, res.status, await res.text());
    }
    const reader = res.body.getReader();
    const decoder = new TextDecoder();
    let buffer = "";
    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true });
      const parts = buffer.split("\n\n");
      buffer = parts.pop() || "";
      for (const part of parts) {
        const line = part.trim();
        if (!line.startsWith("data: ")) continue;
        const payload = line.slice(6).trim();
        if (payload === "[DONE]") return;
        yield JSON.parse(payload);
      }
    }
  }
}
