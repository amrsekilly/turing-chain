export class TuringApiError extends Error {
  status: number;
  payload: unknown;
  constructor(message: string, status: number, payload?: unknown);
}

export interface TuringClientOptions {
  baseUrl?: string;
  apiKey?: string;
  adminToken?: string;
}

export interface ChatMessage {
  role: "system" | "user" | "assistant";
  content: string;
}

export interface ChatCompletionOptions {
  model?: string;
  prompt?: string;
  messages?: ChatMessage[];
  maxTokens?: number;
  temperature?: number;
  agentAddress?: string;
}

export interface TuringVerification {
  job_id: string;
  block_height: number | null;
  status: string | null;
  audit_status: string | null;
  assigned_worker: string | null;
  assigned_auditor: string | null;
  logit_merkle_root: string | null;
  burned_trng: number;
  minted_trng: number;
}

export interface TuringBilling {
  base_cost_usd: number;
  operator_fee_bps: number;
  operator_fee_usd: number;
  total_cost_usd: number;
  remaining_credits_usd: number;
  operator_address: string;
  l1_protocol_tax_bps: number;
}

export interface ChatCompletionResponse {
  id: string;
  object: "chat.completion";
  created: number;
  model: string;
  choices: Array<{
    index: number;
    message: { role: "assistant"; content: string };
    finish_reason: string;
  }>;
  usage: {
    prompt_tokens: number;
    completion_tokens: number;
    total_tokens: number;
  };
  turing_verification: TuringVerification;
  turing_billing: TuringBilling;
  _headers: {
    operatorFeeBps: string | null;
    operatorFeeUsd: string | null;
    operatorAddress: string | null;
    jobId: string | null;
    l1ProtocolTaxBps: string | null;
  };
}

export interface CreateAgentOptions {
  maxPerTxTrng?: number;
  maxPerWindowTrng?: number;
  fundingTrng?: number;
}

export interface AgentActionResponse {
  accepted: boolean;
  action: string;
  block_height?: number;
  tx_id: string;
  error?: string;
  alert_triggered: boolean;
  alert_id?: string;
}

export class TuringAgentClient {
  constructor(options?: TuringClientOptions);
  health(): Promise<Record<string, unknown>>;
  listModels(): Promise<{ object: "list"; data: Array<{ id: string; object: "model"; created: number; owned_by: string }> }>;
  chatCompletion(options?: ChatCompletionOptions): Promise<ChatCompletionResponse>;
  createAgent(options?: CreateAgentOptions): Promise<Record<string, unknown>>;
  agentAction(agentAddress: string, action: string): Promise<AgentActionResponse>;
  freezeAgent(agentAddress: string): Promise<AgentActionResponse>;
  billingUsage(): Promise<Record<string, unknown>>;
  listAlerts(): Promise<{ alerts: Array<Record<string, unknown>> }>;
  topupTrng(txId: string, amountTrng: number): Promise<Record<string, unknown>>;
  chatCompletionStream(options?: ChatCompletionOptions): AsyncGenerator<Record<string, unknown>>;
}
