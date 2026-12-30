(() => {
  "use strict";

  const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  // ------------------------------------------------------------------
  // 1. Scroll progress bar & sticky navbar + mobile menu
  // ------------------------------------------------------------------
  const scrollBar = document.getElementById("scroll-progress");
  const navbar = document.getElementById("navbar");
  const navToggle = document.getElementById("nav-toggle");
  const navLinks = document.getElementById("nav-links");

  window.addEventListener("scroll", () => {
    const h = document.documentElement;
    const max = Math.max(1, h.scrollHeight - h.clientHeight);
    scrollBar.style.width = `${(window.scrollY / max) * 100}%`;
    navbar.classList.toggle("scrolled", window.scrollY > 24);
  }, { passive: true });

  if (navToggle && navLinks) {
    navToggle.addEventListener("click", () => {
      const open = navLinks.classList.toggle("open");
      navToggle.setAttribute("aria-expanded", String(open));
    });
    navLinks.querySelectorAll("a").forEach((a) => {
      a.addEventListener("click", () => {
        navLinks.classList.remove("open");
        navToggle.setAttribute("aria-expanded", "false");
      });
    });
  }

  // ------------------------------------------------------------------
  // 2. Spotlight hover glow on cards
  // ------------------------------------------------------------------
  document.querySelectorAll(".spotlight-card").forEach((card) => {
    card.addEventListener("mousemove", (e) => {
      const rect = card.getBoundingClientRect();
      card.style.setProperty("--mx", `${e.clientX - rect.left}px`);
      card.style.setProperty("--my", `${e.clientY - rect.top}px`);
    }, { passive: true });
  });

  // ------------------------------------------------------------------
  // 3. Scroll reveal & metric count-up
  // ------------------------------------------------------------------
  const revealObserver = new IntersectionObserver((entries) => {
    entries.forEach((entry) => {
      if (!entry.isIntersecting) return;
      const delay = Number(entry.target.dataset.delay || 0);
      setTimeout(() => entry.target.classList.add("visible"), delay);
      revealObserver.unobserve(entry.target);
    });
  }, { threshold: 0.12 });

  document.querySelectorAll(".reveal").forEach((el) => revealObserver.observe(el));

  function animateCounters() {
    document.querySelectorAll("[data-count]").forEach((el) => {
      const target = Number(el.dataset.count);
      const suffix = el.dataset.suffix || "";
      const isComma = el.dataset.format === "comma";
      if (reducedMotion || target === 0) {
        el.textContent = `${isComma ? target.toLocaleString() : target}${suffix}`;
        return;
      }
      const duration = 1200;
      const start = performance.now();
      function step(now) {
        const t = Math.min(1, (now - start) / duration);
        const eased = 1 - Math.pow(1 - t, 3);
        const val = Math.round(target * eased);
        el.textContent = `${isComma ? val.toLocaleString() : val}${suffix}`;
        if (t < 1) requestAnimationFrame(step);
      }
      requestAnimationFrame(step);
    });
  }
  animateCounters();

  // ------------------------------------------------------------------
  // 4. Hero Interactive BFT Validator & Compute Mesh Canvas
  // ------------------------------------------------------------------
  const canvas = document.getElementById("mesh-canvas");
  if (canvas && !reducedMotion) {
    const ctx = canvas.getContext("2d");
    let width = 0, height = 0, nodes = [], packets = [];
    const mouse = { x: -999, y: -999 };

    function resize() {
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      width = canvas.offsetWidth;
      height = canvas.offsetHeight;
      canvas.width = width * dpr;
      canvas.height = height * dpr;
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

      const count = Math.min(44, Math.max(20, Math.floor((width * height) / 26000)));
      nodes = Array.from({ length: count }, (_, i) => ({
        x: Math.random() * width,
        y: Math.random() * height,
        vx: (Math.random() - 0.5) * 0.34,
        vy: (Math.random() - 0.5) * 0.34,
        r: i % 5 === 0 ? 3.2 : 1.9,
        kind: i % 5 === 0 ? "validator" : "worker",
        phase: Math.random() * Math.PI * 2,
      }));
      packets = [];
    }

    canvas.parentElement.addEventListener("mousemove", (e) => {
      const rect = canvas.getBoundingClientRect();
      mouse.x = e.clientX - rect.left;
      mouse.y = e.clientY - rect.top;
    }, { passive: true });
    canvas.parentElement.addEventListener("mouseleave", () => {
      mouse.x = -999; mouse.y = -999;
    });

    function tick() {
      ctx.clearRect(0, 0, width, height);

      for (const n of nodes) {
        n.x += n.vx;
        n.y += n.vy;
        n.phase += 0.03;
        if (n.x < 0 || n.x > width) n.vx *= -1;
        if (n.y < 0 || n.y > height) n.vy *= -1;
      }

      const maxDist = 155;
      for (let i = 0; i < nodes.length; i++) {
        const a = nodes[i];
        for (let j = i + 1; j < nodes.length; j++) {
          const b = nodes[j];
          const dx = a.x - b.x;
          const dy = a.y - b.y;
          const dist = Math.hypot(dx, dy);
          if (dist < maxDist) {
            const alpha = (1 - dist / maxDist) * 0.22;
            ctx.strokeStyle = a.kind === "validator" && b.kind === "validator"
              ? `rgba(62, 242, 178, ${alpha * 1.45})`
              : `rgba(56, 189, 248, ${alpha})`;
            ctx.lineWidth = 1;
            ctx.beginPath();
            ctx.moveTo(a.x, a.y);
            ctx.lineTo(b.x, b.y);
            ctx.stroke();

            if (packets.length < 18 && Math.random() < 0.0018) {
              packets.push({ a, b, t: 0, speed: 0.012 + Math.random() * 0.012, color: a.kind === "validator" ? "#3ef2b2" : "#38bdf8" });
            }
          }
        }
        const md = Math.hypot(a.x - mouse.x, a.y - mouse.y);
        if (md < 180) {
          ctx.strokeStyle = `rgba(62, 242, 178, ${(1 - md / 180) * 0.35})`;
          ctx.beginPath();
          ctx.moveTo(a.x, a.y);
          ctx.lineTo(mouse.x, mouse.y);
          ctx.stroke();
        }
      }

      packets = packets.filter((p) => {
        p.t += p.speed;
        if (p.t >= 1) return false;
        const x = p.a.x + (p.b.x - p.a.x) * p.t;
        const y = p.a.y + (p.b.y - p.a.y) * p.t;
        ctx.fillStyle = p.color;
        ctx.beginPath();
        ctx.arc(x, y, 2.3, 0, Math.PI * 2);
        ctx.fill();
        return true;
      });

      for (const n of nodes) {
        const pulse = n.kind === "validator" ? Math.sin(n.phase) * 0.8 + 1 : 1;
        ctx.fillStyle = n.kind === "validator" ? "rgba(62, 242, 178, 0.9)" : "rgba(56, 189, 248, 0.65)";
        ctx.beginPath();
        ctx.arc(n.x, n.y, n.r * (n.kind === "validator" ? 0.85 + pulse * 0.15 : 1), 0, Math.PI * 2);
        ctx.fill();
      }

      requestAnimationFrame(tick);
    }

    window.addEventListener("resize", resize, { passive: true });
    resize();
    tick();
  }

  // ------------------------------------------------------------------
  // 5. Auto-Typing Live Protocol Terminal (real demo-e2e output)
  // ------------------------------------------------------------------
  const termBody = document.getElementById("term-body");
  const termReplay = document.getElementById("term-replay");
  const demoLines = [
    { cls: "head", text: "$ cargo run --bin turing-cli -- demo-e2e" },
    { cls: "cyan", text: "[1/8] Genesis Block 0  hash=1ea1190861133124  supply=0.000000000 TRNG (0% pre-mine)" },
    { cls: "ok",   text: "[2/8] Phase 0 → Phase 1 Decoupled BFT  4/4 Ed25519 QuorumCert  1000 TRNG bootstrapped" },
    { cls: "head", text: "[3/8] Native Agent Account  trng1ab5531585adc0fd...4e6f" },
    { cls: "err",  text: "      ✗ Attack: 20 TRNG prompt-injection drain → BLOCKED (max_per_tx = 5 TRNG)" },
    { cls: "warn", text: "      ⚡ Owner kill-switch executed → frozen=true" },
    { cls: "head", text: "[4/8] Hybrid Privacy + Blind VRF Inference (qwen-2.5-32b-q4)" },
    { cls: "cyan", text: "      logit_root=aae99a1f3024b940...  audit=MATCHED (worker ≠ auditor)" },
    { cls: "ok",   text: "      burned=0.100000000 TRNG  minted=0.090000000 TRNG" },
    { cls: "err",  text: "[5/8] Dishonest GPU caught! Slashed 50 TRNG (25 burned, 25 auditor bounty)" },
    { cls: "ok",   text: "[6/8] Bicameral Gov #1 EXECUTED → registered `deepseek-v3-q4`" },
    { cls: "cyan", text: "[7/8] WASM VM (`turing_effects`) → rc=200 [\"blood_effects:escrow_released\"]" },
    { cls: "ok",   text: "[8/8] Height 42 | Minted 1000.09 − Burned 25.20 = 974.89 TRNG ✓" },
  ];
  let termTimers = [];

  function runTerminal() {
    termTimers.forEach(clearTimeout);
    termTimers = [];
    termBody.innerHTML = "";
    demoLines.forEach((line, idx) => {
      const delay = reducedMotion ? 0 : idx * 210;
      const id = setTimeout(() => {
        const div = document.createElement("div");
        div.className = `term-line ${line.cls}`;
        div.textContent = line.text;
        termBody.appendChild(div);
        termBody.scrollTop = termBody.scrollHeight;
      }, delay);
      termTimers.push(id);
    });
  }
  if (termBody) {
    runTerminal();
    termReplay?.addEventListener("click", runTerminal);
  }

  // ------------------------------------------------------------------
  // 6. Interactive 6-Stage Protocol Lifecycle
  // ------------------------------------------------------------------
  const stages = [
    {
      title: "1. Native Agent Account Policy Gate",
      desc: "Before touching balances or routing compute, the L1 state machine validates the delegated agent key against `max_per_tx`, `max_per_window`, `allowed_recipients`, `allowed_models`, expiry height, and the instant `frozen` kill-switch.",
      meta: [
        ["Guardrail", "First-class Account State"],
        ["Attack Blocked", "Prompt-Injection Drains"],
        ["Emergency Action", "FreezeAgentAccount (1 tx)"],
        ["Module", "turing-state/src/executor.rs"],
      ],
    },
    {
      title: "2. Sub-Second Decoupled BFT Finality",
      desc: "Staked validators order transactions via two-phase HotStuff/Tendermint-style consensus. Every finalized block carries an Ed25519 `QuorumCert` proving > 2/3 stake agreement, with cryptographic double-sign equivocation detection.",
      meta: [
        ["Finality", "Sub-second QuorumCert"],
        ["Threshold", "power × 3 > total_stake × 2"],
        ["Fault Tolerance", "f < n/3 Byzantine Nodes"],
        ["Module", "turing-consensus/src/lib.rs"],
      ],
    },
    {
      title: "3. Blind VRF Worker Routing",
      desc: "Submitting a job immediately burns the mandatory protocol fee floor and assigns a staked compute worker pseudorandomly via stake-weighted VRF — eliminating self-dealing wash-compute farms.",
      meta: [
        ["Input Seed", "vrf_epoch_seed || job_id"],
        ["Anti-Wash Cap", "max_subsidy = 0.80× burn"],
        ["Default Fee", "0.005 TRNG / compute unit"],
        ["Module", "turing-economics/src/lib.rs"],
      ],
    },
    {
      title: "4. Hybrid E2E Payload Privacy",
      desc: "Raw prompts stay completely off-chain. The client encrypts once with a fresh 256-bit DEK using ChaCha20-Poly1305 and wraps the DEK via X25519 ECDH separately for the assigned worker and (if audited) the independent auditor.",
      meta: [
        ["Cipher", "ChaCha20-Poly1305 AEAD"],
        ["Key Wrap", "X25519 ECDH + BLAKE3 KDF"],
        ["On-Chain Data", "payload_hash only"],
        ["Opt-In Tier", "Confidential TEE Enclaves"],
      ],
    },
    {
      title: "5. Deterministic Logit Merkle Commitments",
      desc: "Workers run pinned open-weight model containers with fixed seed and `temperature = 0.0`. Step-by-step quantized logit vectors are hashed into a BLAKE3 Merkle tree — catching cheap model substitution on the very first divergent token.",
      meta: [
        ["Ref Engine", "Fixed-Point i64 (Bit-Exact)"],
        ["Live Adapter", "Ollama / vLLM / llama.cpp"],
        ["Commitment", "logit_merkle_root + output_hash"],
        ["Module", "turing-worker/src/lib.rs"],
      ],
    },
    {
      title: "6. Random VRF Spot-Check & BME Settlement",
      desc: "A random VRF roll selects independent auditors (`auditor ≠ worker`). Honest matches finalize escrow + mint capped BME subsidy. Fraud triggers a 50× collateral slash (50% burned, 50% auditor bounty) and refunds the requester.",
      meta: [
        ["Default Audit", "10% random spot-checks"],
        ["Fraud Penalty", "50× job budget (min 25×)"],
        ["Slash Split", "50% Burned / 50% Bounty"],
        ["Supply Cap", "Immutable 21,000,000 TRNG"],
      ],
    },
  ];

  const flowSteps = document.querySelectorAll(".flow-step");
  const flowDetail = document.getElementById("flow-detail");
  const flowFill = document.getElementById("flow-progress-fill");

  function renderStage(idx) {
    const s = stages[idx];
    flowSteps.forEach((btn, i) => {
      btn.classList.toggle("active", i === idx);
      btn.setAttribute("aria-selected", String(i === idx));
    });
    flowFill.style.width = `${((idx + 1) / stages.length) * 100}%`;
    flowDetail.innerHTML = `
      <div>
        <h3>${s.title}</h3>
        <p>${s.desc}</p>
      </div>
      <div class="flow-meta">
        ${s.meta.map(([k, v]) => `<div><span class="k">${k}:</span> <span class="v">${v}</span></div>`).join("")}
      </div>
    `;
  }
  flowSteps.forEach((btn) => {
    btn.addEventListener("click", () => renderStage(Number(btn.dataset.stage)));
  });
  if (flowDetail) renderStage(0);

  // ------------------------------------------------------------------
  // 7. Interactive Native Agent Account Sandbox
  // ------------------------------------------------------------------
  const state = {
    maxPerTx: 5,
    maxPerWindow: 10,
    spent: 0,
    escrow: 25,
    frozen: false,
  };

  const sPerTx = document.getElementById("slider-per-tx");
  const sWindow = document.getElementById("slider-window");
  const vPerTx = document.getElementById("val-per-tx");
  const vWindow = document.getElementById("val-window");
  const vSpent = document.getElementById("val-spent");
  const vEscrow = document.getElementById("val-escrow");
  const meterFill = document.getElementById("meter-fill");
  const freezeBtn = document.getElementById("agent-freeze-btn");
  const freezeText = document.getElementById("agent-freeze-text");
  const feed = document.getElementById("verdict-feed");

  function pushVerdict(kind, title, desc) {
    if (!feed) return;
    const item = document.createElement("div");
    item.className = `verdict-item ${kind}`;
    item.innerHTML = `<div class="verdict-title">${title}</div><div class="verdict-desc">${desc}</div>`;
    feed.prepend(item);
    while (feed.children.length > 10) feed.lastChild.remove();
  }

  function updateSandboxUi() {
    vPerTx.textContent = `${state.maxPerTx.toFixed(1)} TRNG`;
    vWindow.textContent = `${state.maxPerWindow.toFixed(1)} TRNG`;
    vSpent.textContent = `${state.spent.toFixed(1)} / ${state.maxPerWindow.toFixed(1)} TRNG`;
    vEscrow.textContent = `${state.escrow.toFixed(1)} TRNG`;
    const pct = Math.min(100, (state.spent / Math.max(0.1, state.maxPerWindow)) * 100);
    meterFill.style.width = `${pct}%`;
    meterFill.style.background = pct >= 90
      ? "linear-gradient(90deg, #fbbf24, #fb7185)"
      : "linear-gradient(90deg, #3ef2b2, #38bdf8)";
    freezeBtn.classList.toggle("frozen", state.frozen);
    freezeText.textContent = state.frozen ? "FROZEN — Restore Agent" : "ACTIVE — Pull Kill-Switch";
  }

  function executeAgentSpend(recipient, amount, label) {
    if (state.frozen) {
      return pushVerdict("block", "REJECTED · StateError::AgentFrozen", `${label}: Owner kill-switch is active. All delegated agent actions fail immediately.`);
    }
    if (amount > state.maxPerTx) {
      return pushVerdict("block", "REJECTED · StateError::AgentPerTxLimitExceeded", `${label}: requested ${amount.toFixed(1)} TRNG > max_per_tx (${state.maxPerTx.toFixed(1)} TRNG).`);
    }
    if (recipient !== "vendor") {
      return pushVerdict("block", "REJECTED · StateError::RecipientNotAllowed", `${label}: "${recipient}" is not in policy.allowed_recipients.`);
    }
    const remaining = Math.max(0, state.maxPerWindow - state.spent);
    if (amount > remaining) {
      return pushVerdict("block", "REJECTED · StateError::AgentWindowLimitExceeded", `${label}: remaining window allowance is ${remaining.toFixed(1)} TRNG (requested ${amount.toFixed(1)}).`);
    }
    if (state.escrow < amount) {
      return pushVerdict("block", "REJECTED · StateError::InsufficientBalance", `${label}: escrow has ${state.escrow.toFixed(1)} TRNG.`);
    }
    state.escrow -= amount;
    state.spent += amount;
    updateSandboxUi();
    pushVerdict("pass", "EXECUTED · AgentSpend Accepted", `${label}: routed ${amount.toFixed(1)} TRNG to allowlisted vendor (${state.spent.toFixed(1)}/${state.maxPerWindow.toFixed(1)} window used).`);
  }

  if (sPerTx && sWindow) {
    sPerTx.addEventListener("input", () => { state.maxPerTx = Number(sPerTx.value); updateSandboxUi(); });
    sWindow.addEventListener("input", () => { state.maxPerWindow = Number(sWindow.value); updateSandboxUi(); });
    freezeBtn.addEventListener("click", () => {
      state.frozen = !state.frozen;
      updateSandboxUi();
      pushVerdict(state.frozen ? "block" : "sys",
        state.frozen ? "OWNER KILL-SWITCH · Agent Frozen" : "OWNER ACTION · Agent Unfrozen",
        state.frozen ? "FreezeAgentAccount(frozen=true) committed. Compromised key locked out instantly." : "Agent policy restored to active state.");
    });
    document.getElementById("btn-legit").addEventListener("click", () => executeAgentSpend("vendor", 2.5, "Qwen-2.5 Inference"));
    document.getElementById("btn-inject-amt").addEventListener("click", () => executeAgentSpend("vendor", 20.0, "Prompt-Injection Drain"));
    document.getElementById("btn-inject-addr").addEventListener("click", () => executeAgentSpend("attacker", 1.0, "Unauthorized Recipient"));
    document.getElementById("btn-reset-window").addEventListener("click", () => {
      state.spent = 0;
      state.escrow = 25;
      updateSandboxUi();
      pushVerdict("sys", "WINDOW ADVANCED · Reset Complete", "New 50-block spending window opened with fresh 25.0 TRNG escrow.");
    });
    document.getElementById("btn-clear-log").addEventListener("click", () => { feed.innerHTML = ""; });
    updateSandboxUi();
    pushVerdict("sys", "SANDBOX READY", "Try triggering a prompt-injection drain or pulling the owner kill-switch.");
  }

  // ------------------------------------------------------------------
  // 8. Cryptoeconomic Attack Proof Sliders & 21M SVG Curve
  // ------------------------------------------------------------------
  const slAlpha = document.getElementById("slider-alpha");
  const slAudit = document.getElementById("slider-audit");
  const slSlash = document.getElementById("slider-slash");
  const evWashEl = document.getElementById("ev-wash");
  const evCheatEl = document.getElementById("ev-cheat");
  const badgeWash = document.getElementById("badge-wash");
  const badgeCheat = document.getElementById("badge-cheat");

  function updateEcon() {
    if (!slAlpha) return;
    const alpha = Number(slAlpha.value) / 100;
    const p = Number(slAudit.value) / 100;
    const k = Number(slSlash.value);
    document.getElementById("val-alpha").textContent = `${slAlpha.value}%`;
    document.getElementById("val-audit").textContent = `${slAudit.value}%`;
    document.getElementById("val-slash").textContent = `${k}×`;

    const washEv = 0.8 * alpha - 1;
    const cheatEv = 1 - p * k;
    evWashEl.textContent = `${washEv >= 0 ? "+" : ""}${washEv.toFixed(3)}× B`;
    evCheatEl.textContent = `${cheatEv >= 0 ? "+" : ""}${cheatEv.toFixed(2)}× J`;

    evWashEl.className = `ev-val ${washEv < 0 ? "negative" : "warn"}`;
    badgeWash.className = `ev-badge ${washEv < 0 ? "safe" : "risk"}`;
    badgeWash.textContent = washEv < 0 ? "UNPROFITABLE" : "RISK";

    evCheatEl.className = `ev-val ${cheatEv < 0 ? "negative" : "warn"}`;
    badgeCheat.className = `ev-badge ${cheatEv < 0 ? "safe" : "risk"}`;
    badgeCheat.textContent = cheatEv < 0 ? "UNPROFITABLE" : "PROFITABLE";
  }

  if (slAlpha) {
    [slAlpha, slAudit, slSlash].forEach((el) => el.addEventListener("input", updateEcon));
    updateEcon();
  }

  // Draw 21M Geometric Halving SVG Curve
  const supplyLine = document.getElementById("supply-line");
  const supplyArea = document.getElementById("supply-area");
  const burnLine = document.getElementById("burn-line");
  if (supplyLine && supplyArea && burnLine) {
    const x0 = 48, x1 = 536, yTop = 28, yBot = 184;
    const pts = [];
    const burnPts = [];
    let cum = 0;
    const steps = 9;
    for (let e = 0; e <= steps; e++) {
      if (e > 0) cum += 21 / Math.pow(2, e);
      const x = x0 + (e / steps) * (x1 - x0);
      const y = yBot - (cum / 21) * (yBot - yTop);
      pts.push([x, y]);
      // Illustrative BME circulating curve peaking then gradually deflating as AI demand scales
      const burnFactor = Math.max(0.18, 1 - 0.09 * Math.pow(Math.max(0, e - 1), 1.35));
      const yb = yBot - ((cum * burnFactor) / 21) * (yBot - yTop);
      burnPts.push([x, yb]);
    }
    const lineD = pts.map(([x, y], i) => `${i === 0 ? "M" : "L"}${x.toFixed(1)},${y.toFixed(1)}`).join(" ");
    const areaD = `${lineD} L${x1},${yBot} L${x0},${yBot} Z`;
    const burnD = burnPts.map(([x, y], i) => `${i === 0 ? "M" : "L"}${x.toFixed(1)},${y.toFixed(1)}`).join(" ");
    supplyLine.setAttribute("d", lineD);
    supplyArea.setAttribute("d", areaD);
    burnLine.setAttribute("d", burnD);
  }

  // ------------------------------------------------------------------
  // 9. 8-Crate Rust Workspace Explorer
  // ------------------------------------------------------------------
  const crates = [
    {
      name: "turing-crypto",
      summary: "Audited cryptographic primitives backing signatures, addresses, VRF selection, Merkle trees, and off-chain hybrid privacy.",
      deps: "ed25519-dalek, blake3, x25519-dalek, chacha20poly1305",
      items: [
        "trng1<hex> addresses via domain-separated BLAKE3",
        "Deterministic Ed25519 VRF (RFC 9381 ECVRF upgrade path)",
        "Binary Merkle trees + inclusion proofs for logit roots",
        "X25519 + ChaCha20-Poly1305 worker & auditor key envelopes",
      ],
      url: "https://github.com/amrsekilly/turing-chain/tree/main/crates/turing-crypto",
    },
    {
      name: "turing-types",
      summary: "Canonical protocol types, Native Agent Account policies, operational-only governance enums, and zero-premine Block 0.",
      deps: "turing-crypto, serde, bincode, thiserror",
      items: [
        "MAX_SUPPLY_OPS = 21,000,000 × 10⁹ (immutable constant)",
        "AgentAccount & AgentPolicy (caps, windows, allowlists, kill-switch)",
        "ComputeJob, PrivacyTier, VerificationTier, ExecutionCommitment",
        "GenesisConfig::canonical() with 0 circulating TRNG at Block 0",
      ],
      url: "https://github.com/amrsekilly/turing-chain/tree/main/crates/turing-types",
    },
    {
      name: "turing-economics",
      summary: "Immutable monetary policy engine enforcing hard-cap headroom, anti-wash-compute BME, blind VRF routing, and slashing.",
      deps: "turing-crypto, turing-types",
      items: [
        "Geometric halving cap converging strictly to 21M TRNG",
        "0.80× subsidy-to-burn cap (negative EV even at 100% collusion)",
        "Stake-weighted Blind VRF worker & independent auditor selection",
        "50× collateral slash split 50% burned / 50% auditor bounty",
      ],
      url: "https://github.com/amrsekilly/turing-chain/tree/main/crates/turing-economics",
    },
    {
      name: "turing-vm",
      summary: "Deterministic fuel-metered WebAssembly sandbox exposing Blood's explicit `turing_effects` host import ABI.",
      deps: "wasmtime 27",
      items: [
        "16 MiB memory ceiling; threads & SIMD disabled for determinism",
        "Infinite loops cleanly trapped via fuel exhaustion",
        "Zero wall-clock, filesystem, or network host imports",
        "Host calls: block_height, agent_remaining_budget, storage, emit_event",
      ],
      url: "https://github.com/amrsekilly/turing-chain/tree/main/crates/turing-vm",
    },
    {
      name: "turing-state",
      summary: "Deterministic atomic state transition engine with full rollback on error and complete lifecycle verification.",
      deps: "turing-crypto, turing-types, turing-economics, turing-vm",
      items: [
        "Phase 0 Proof-of-Useful-Compute → Phase 1 Decoupled Mainnet",
        "Strict Native Agent Account policy & instant freeze checks",
        "Compute job escrow, random VRF audits, slashing & refunds",
        "Bicameral governance dual-chamber tally + timelock execution",
      ],
      url: "https://github.com/amrsekilly/turing-chain/tree/main/crates/turing-state",
    },
    {
      name: "turing-consensus",
      summary: "Two-phase BFT consensus engine with Ed25519 QuorumCert verification, equivocation proofs, and 4-node cluster.",
      deps: "turing-crypto, turing-types, turing-state",
      items: [
        "Strict > 2/3 stake QuorumCert verification per block",
        "Cryptographic double-sign EquivocationEvidence detector",
        "Tolerates f = 1 offline/Byzantine validator in 4-node cluster",
        "Blocks safety violations under <= 2/3 voting power",
      ],
      url: "https://github.com/amrsekilly/turing-chain/tree/main/crates/turing-consensus",
    },
    {
      name: "turing-storage",
      summary: "Durable embedded ACID database backed by redb persisting blocks, hash/tx indexes, and latest ChainState atomically.",
      deps: "redb 2, turing-crypto, turing-types, turing-state",
      items: [
        "5 ACID tables: META, BLOCKS, BLOCK_HASH_INDEX, STATE_SNAPSHOT, TX_INDEX",
        "Single atomic write txn per finalized block (crash-safe)",
        "Genesis hash verification on reopen rejects forked DBs",
        "Contiguous block range reads powering P2P catch-up sync",
      ],
      url: "https://github.com/amrsekilly/turing-chain/tree/main/crates/turing-storage",
    },
    {
      name: "turing-p2p",
      summary: "Authenticated length-prefixed TCP P2P gossip & block-sync layer for real multi-process Turing Chain networks.",
      deps: "tokio, bincode, turing-consensus, turing-storage",
      items: [
        "Ed25519-signed mutual PeerHandshake verifying chain_id & genesis",
        "8 MiB max wire frame cap against DoS OOM attacks",
        "Multi-hop deduplicated tx & block gossip with full STF replay",
        "Automatic SyncRequest / SyncResponse catch-up for late joiners",
      ],
      url: "https://github.com/amrsekilly/turing-chain/tree/main/crates/turing-p2p",
    },
    {
      name: "turing-worker",
      summary: "Verifiable deterministic AI inference worker supporting both a bit-exact reference engine and local Ollama/vLLM.",
      deps: "turing-crypto, turing-types, serde_json",
      items: [
        "BuiltinDeterministicTransformer (fixed-point i64, zero float drift)",
        "OpenAiCompatibleBackend for Ollama / vLLM / llama.cpp",
        "Per-step quantized logit Merkle root commitments",
        "Hybrid Privacy decrypt → infer → audit verification helpers",
      ],
      url: "https://github.com/amrsekilly/turing-chain/tree/main/crates/turing-worker",
    },
    {
      name: "turing-node",
      summary: "Reference validator & HTTP REST devnet node (`turingd`) plus full live developer CLI (`turing-cli`).",
      deps: "axum, tokio, clap, all turing-* crates",
      items: [
        "turingd: 4-validator local BFT devnet on 127.0.0.1:8545",
        "REST endpoints: /health, /status, /genesis, /models, /jobs, /tx",
        "turing-cli genesis | keygen | demo-e2e",
        "Zero-mock end-to-end cryptographic verification runner",
      ],
      url: "https://github.com/amrsekilly/turing-chain/tree/main/crates/turing-node",
    },
  ];

  const crateTabs = document.getElementById("crate-tabs");
  const crateView = document.getElementById("crate-view");

  function renderCrate(idx) {
    const c = crates[idx];
    crateTabs.querySelectorAll(".crate-tab").forEach((b, i) => {
      b.classList.toggle("active", i === idx);
      b.setAttribute("aria-selected", String(i === idx));
    });
    crateView.innerHTML = `
      <div>
        <span class="mono-tag">crates/${c.name}</span>
        <h3>${c.name}</h3>
        <p>${c.summary}</p>
        <div class="chip-row" style="margin-top:0;margin-bottom:16px">
          <span class="chip">deps: ${c.deps}</span>
        </div>
        <a class="btn secondary" href="${c.url}" target="_blank" rel="noopener">View Source on GitHub ↗</a>
      </div>
      <ul class="crate-list">
        ${c.items.map((item) => `<li>${item}</li>`).join("")}
      </ul>
    `;
  }

  if (crateTabs && crateView) {
    crates.forEach((c, idx) => {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "crate-tab";
      btn.role = "tab";
      btn.textContent = c.name;
      btn.addEventListener("click", () => renderCrate(idx));
      crateTabs.appendChild(btn);
    });
    renderCrate(0);
  }

  // ------------------------------------------------------------------
  // 10. Blood SDK Code Viewer (real snippets from sdk/blood/)
  // ------------------------------------------------------------------
  const bloodSnippets = {
    escrow: `<span class="cmt">// sdk/blood/examples/agent_escrow.blood</span>
<span class="kw">import</span> turing_effects::{<span class="eff">Ledger</span>, <span class="eff">AgentGuard</span>};

<span class="kw">error</span> EscrowError {
    BudgetExceeded,
    Expired,
    StorageFailed,
}

<span class="kw">pub fn</span> <span class="fn">create_bounded_escrow</span>(max_ops: u64, expiry_height: u64) -&gt; i32
    <span class="kw">needs</span> { <span class="eff">Ledger</span>, <span class="eff">AgentGuard</span> }
    <span class="kw">fails</span> { EscrowError }
{
    <span class="kw">let</span> now = <span class="eff">Ledger</span>::<span class="fn">block_height</span>();
    <span class="kw">if</span> now &gt; expiry_height { <span class="kw">fail</span> EscrowError::Expired; }

    <span class="kw">let</span> remaining = <span class="eff">AgentGuard</span>::<span class="fn">agent_remaining_budget</span>();
    <span class="kw">if</span> max_ops &gt; remaining { <span class="kw">fail</span> EscrowError::BudgetExceeded; }

    <span class="kw">let</span> rc = <span class="eff">Ledger</span>::<span class="fn">storage_write</span>(<span class="str">b"escrow_state"</span>, <span class="str">b"locked"</span>);
    <span class="kw">if</span> rc != 0 { <span class="kw">fail</span> EscrowError::StorageFailed; }

    <span class="eff">Ledger</span>::<span class="fn">emit_event</span>(<span class="str">"blood_effects:escrow_locked"</span>);
    200
}`,
    bounty: `<span class="cmt">// sdk/blood/examples/compute_bounty.blood</span>
<span class="kw">import</span> turing_effects::{<span class="eff">Ledger</span>, <span class="eff">ComputeOracle</span>};

<span class="kw">error</span> BountyError {
    VerificationMismatch,
    AlreadyClaimed,
}

<span class="kw">pub fn</span> <span class="fn">claim_compute_bounty</span>(job_id: Bytes32, expected_logit_root: Bytes32) -&gt; i32
    <span class="kw">needs</span> { <span class="eff">Ledger</span>, <span class="eff">ComputeOracle</span> }
    <span class="kw">fails</span> { BountyError }
{
    <span class="kw">let</span> status = <span class="eff">Ledger</span>::<span class="fn">storage_read</span>(<span class="str">b"bounty_status"</span>, 16);
    <span class="kw">if</span> status == <span class="str">b"claimed"</span> { <span class="kw">fail</span> BountyError::AlreadyClaimed; }

    <span class="kw">let</span> ok = <span class="eff">ComputeOracle</span>::<span class="fn">verify_logit_root</span>(job_id, expected_logit_root);
    <span class="kw">if</span> !ok { <span class="kw">fail</span> BountyError::VerificationMismatch; }

    <span class="eff">Ledger</span>::<span class="fn">storage_write</span>(<span class="str">b"bounty_status"</span>, <span class="str">b"claimed"</span>);
    <span class="eff">Ledger</span>::<span class="fn">emit_event</span>(<span class="str">"blood_effects:compute_bounty_paid"</span>);
    200
}`,
    effects: `<span class="cmt">// sdk/blood/turing_effects.blood — maps 1:1 to turing-vm WASM imports</span>
<span class="kw">effect</span> <span class="eff">Ledger</span> {
    <span class="kw">fn</span> <span class="fn">block_height</span>() -&gt; u64;
    <span class="kw">fn</span> <span class="fn">storage_write</span>(key: Bytes, value: Bytes) -&gt; i32;
    <span class="kw">fn</span> <span class="fn">storage_read</span>(key: Bytes, out_max: u32) -&gt; Bytes;
    <span class="kw">fn</span> <span class="fn">emit_event</span>(topic: String) -&gt; i32;
}

<span class="kw">effect</span> <span class="eff">AgentGuard</span> {
    <span class="kw">fn</span> <span class="fn">agent_remaining_budget</span>() -&gt; u64;
}

<span class="kw">effect</span> <span class="eff">ComputeOracle</span> {
    <span class="kw">fn</span> <span class="fn">verify_logit_root</span>(job_id: Bytes32, expected_root: Bytes32) -&gt; bool;
}`,
  };

  const bloodCode = document.getElementById("blood-code");
  const bloodTabs = document.querySelectorAll(".code-tab");
  if (bloodCode) {
    bloodCode.innerHTML = bloodSnippets.escrow;
    bloodTabs.forEach((tab) => {
      tab.addEventListener("click", () => {
        bloodTabs.forEach((t) => t.classList.remove("active"));
        tab.classList.add("active");
        bloodCode.innerHTML = bloodSnippets[tab.dataset.file];
      });
    });
  }

  // ------------------------------------------------------------------
  // 11. Copy-to-Clipboard Quickstart Buttons
  // ------------------------------------------------------------------
  document.querySelectorAll(".copy-btn").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const cmd = btn.dataset.copy;
      try {
        await navigator.clipboard.writeText(cmd);
        const orig = btn.textContent;
        btn.textContent = "Copied!";
        setTimeout(() => { btn.textContent = orig; }, 1400);
      } catch {
        btn.textContent = "Copy manually";
      }
    });
  });
})();
