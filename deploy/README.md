# Deploying the Always-On Public Testnet (`api.turingchain.org` & `rpc.turingchain.org`)

## 1. Point DNS in GoDaddy
Add two `A` records pointing to your VPS IPv4 (Hetzner / DigitalOcean / Contabo, ~\$5–\$15/mo):
- `rpc` → `<YOUR_VPS_IP>` (public explorer / RPC node)
- `api` → `<YOUR_VPS_IP>` (OpenAI-compatible `turing-gateway` + `/dashboard`)

## 2. Launch the 3-Validator BFT Mesh + Durable Gateway + Auto-HTTPS Caddy
```bash
git clone https://github.com/amrsekilly/turing-chain.git
cd turing-chain
export TURING_GATEWAY_ADMIN_TOKEN="replace-with-a-strong-random-secret"
export TURING_OPERATOR_ADDRESS="trng1youraddress..."
export TURING_OPERATOR_FEE_BPS="500"
docker compose -f deploy/docker-compose.prod.yml up -d --build
```

Caddy automatically provisions Let's Encrypt TLS certificates for:
- `https://rpc.turingchain.org/` — Live Explorer + RPC
- `https://api.turingchain.org/dashboard` — Developer & Operator Revenue Dashboard
- `https://api.turingchain.org/v1/chat/completions` — OpenAI-Compatible Verifiable AI API

## 3. Connect Real Open-Weight Models (Ollama / vLLM)
Run Ollama on the host or a GPU box and pass:
```bash
--inference-backend openai --inference-host 127.0.0.1:11434 --inference-model qwen2.5:7b
```
