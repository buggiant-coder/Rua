# ADR-0064: Model call deadline taxonomy, ownership, and phase boundaries

> **Status:** Accepted
> **Date:** 2026-12-07
> **Related:** [ADR-0009](0009-shared-agent-execution-budget.md)

## Context

The current model-call path funnels at least eight distinct time concepts into
`LlmError::Timeout { provider, timeout }` and `LlmError::RetryDeadlineExceeded`
(`libs/llm-multiplex/src/error.rs`). The resulting errors misattribute the
stage that actually failed:

- a reqwest 5 s connect timeout is reported as `request timeout after 60s`,
  because `TransportConfig.timeout` was never applied to a request (the
  pipeline kept `let _ = &config.timeout;` and reused the configured value as an
  error label);
- an HTTP 408 becomes `timeout: 0ns`;
- a `read_timeout(600s)` body error surfaces as `Connection`;
- rate-limit queue exhaustion is mapped to `LlmError::Config` and can reach the
  client as 400;
- retry budget, run deadline, acquire deadline, and model inactivity share
  similar wording.

A user therefore cannot tell whether the network failed, the provider never
sent response headers, the model stopped emitting tokens, or a queue or retry
budget ran out. ADR-0009 already requires distinct limits to remain
distinguishable in the API and in tests; the current error model does not
satisfy that contract.

## Decision

A model call is bounded by a set of named deadlines. Each deadline has one
phase, one owner, and one stable error code. This taxonomy is normative: the
HTTP transport, provider retry wrapper, rate limiter, ReAct model-call loop,
and probe caller each enforce only the deadline they own.

### 1. Deadline taxonomy and ownership

| Deadline | Phase / meaning | Owner | Configuration | Error code | HTTP |
|---|---|---|---|---|---|
| **Connect Deadline** | DNS + TCP + TLS establishment for one attempt | HTTP transport | global `llm_transport.connect_timeout_secs` (default 10 s) | `model_connect_timeout` | 503 |
| **First-Response Deadline** | from sending an attempt to receiving response headers (streaming) | HTTP transport | global `llm_transport.first_response_timeout_secs` (default 120 s) | `model_first_response_timeout` | 503 |
| **Stream Idle Deadline** | maximum gap between model events after **Model Start** | ReAct model-call loop | per-Agent `llm_stream_idle_timeout_secs` (default 120 s) | `model_stream_idle` | 503 |
| **Request Deadline** | non-stream request from send through complete response body | HTTP transport | global `llm_transport.non_stream_timeout_secs` (default 120 s) | `model_request_timeout` | 503 |
| **Retry Budget** | total elapsed time across provider attempts, backoff, and acquire wait | provider retry wrapper | per-Agent `llm_retry_budget_secs` (default 300 s; `0` = unlimited) | `model_retry_budget_exceeded` | 504 |
| **Acquire Deadline** | wait for a rate-limit execution slot | rate limiter | owned by rate-limit configuration | `model_acquire_timeout` | 429 |
| **Probe Deadline** | non-chat connectivity or multimodal probe | probe caller | existing 15 s / 30 s probe limits | `model_probe_timeout` | n/a |
| **Provider Timeout** | provider-originated HTTP timeout response such as HTTP 408 | remote provider | none (not a local deadline) | `provider_http_timeout` | 504 |
| **Run Deadline** | total wall-clock for one Conversation Turn | ReAct run | optional `run_deadline_secs` (`0` = disabled) | `agent_run_timeout` | 504 |

- Connect, First-Response, and Request are transport concepts. None of them
  bounds the gap between model events.
- Stream Idle is not a transport body-read deadline; the old `read_timeout(600s)`
  is removed.
- Acquire is a queue bound, not a model timeout; its exhaustion is not a bad
  request.
- Provider Timeout is returned by the remote provider. It is never synthesized
  from a local limit and never carries a fabricated elapsed time.
- A per-attempt deadline excludes retry backoff and rate-limit queueing. Retry
  Budget is the only bound that spans them.
- Run Deadline remains the ReAct-run bound described in ADR-0009; this ADR does
  not introduce a shared execution budget.

### 2. Phase boundaries and Model Start

`AgentEvent::Start` is the response/turn stream start used by Console to create
the in-progress response. It is **not** model start.

The taxonomy introduces an internal `AgentEvent::ModelStarted`, emitted after
response headers are received and before any content event. **Model Start** is
defined as `ModelStarted`.

- Stream Idle Deadline starts timing only after **Model Start**. It must never
  overlap or race First-Response Deadline.
- Every streaming provider emits `ModelStarted` after response headers; a
  contract test fails any provider that does not.
- `RetryStream` suppresses duplicate `Start` and `ModelStarted` events across
  attempts.
- `ModelStarted` is internal. `rua-channel` and Console do not expose it as a
  public SSE event.

### 3. Configuration placement

- Global transport policy lives in `RootConfig.llm_transport`:
  `connect_timeout_secs`, `first_response_timeout_secs`, and
  `non_stream_timeout_secs`. It applies to all providers.
- Per-Agent policy lives on the Agent profile: `llm_stream_idle_timeout_secs`
  and `llm_retry_budget_secs`. Both are snapshotted into the effective
  Turn/Running Config when the Turn is claimed.
- `0` explicitly disables the corresponding optional deadline. A missing field
  uses the documented default and never silently becomes unlimited.
- The shared HTTP client cache key includes the connect timeout, so a runtime
  configuration change cannot reuse a client built with the old timeout.
- Per-model overrides are out of scope; adding them later requires a new
  decision.

### 4. Relationship to ADR-0009

ADR-0009 establishes that execution bounds belong to their actual owners and
that no shared execution-budget ledger exists. This ADR applies that principle
to model calls: Connect, First-Response, and Request belong to the HTTP
transport; Stream Idle belongs to the ReAct model-call loop; Retry Budget
belongs to the provider retry wrapper; Acquire belongs to the rate limiter;
Probe belongs to the probe caller; and Run Deadline belongs to the ReAct run.

The deadlines remain independent guardrails. Passing a remaining Turn duration
to a nested call does not create a shared balance, and Provider Timeout is an
observation of the remote provider, not a local budget.

### 5. Typed schema removal without migration

- Provider-level `timeout` and all provider `timeout_secs` plumbing are removed
  from the typed schema and no longer read.
- `ReactConfig.model_timeout_secs` is renamed to `stream_idle_timeout_secs`;
  `total_timeout_secs` is renamed to `run_deadline_secs`.
- No backward-compatible aliases are added. Configuration preserves unknown
  extension fields, so stale keys may remain in `extra`, but they have no
  effect: there is exactly one authoritative field per deadline and no silent
  precedence.
- `LlmError::Timeout` and `LlmError::RetryDeadlineExceeded` are replaced by a
  typed `LlmError::Deadline(DeadlineExceeded)`. `DeadlineExceeded` carries the
  model identity `{provider_id, model_id}`, `DeadlineKind`, limit, elapsed,
  optional attempt, and optional request id. HTTP 408 becomes
  `LlmError::ProviderTimeout`.

## Rejected alternatives

- **One shared request timeout.** A single value cannot describe a connect
  failure, a provider that never sends headers, a stalled stream, and a queue
  wait; it reproduces exactly the misleading `request timeout after 60s` label.
- **Keep provider `timeout` as a per-provider override.** It creates a second
  authority above the global transport policy and reintroduces the field that
  was never applied. Global transport policy plus per-Agent stream and retry
  policy cover the real knobs without silent precedence.
- **Enforce Stream Idle in the transport layer.** Stream Idle measures gaps
  between model events after **Model Start**, which is a ReAct-loop phase
  boundary. The transport cannot distinguish response headers from model
  content, so a transport-level idle timer would overlap First-Response.
- **Expose `ModelStarted` as a public SSE event.** It is an internal phase
  signal for deadline ownership. Publishing it would add a protocol surface and
  a compatibility obligation without user-facing value; Console keeps using
  `Start` for the in-progress response.

## Consequences

- Timeout errors name the actual stage, carry the configured limit and real
  elapsed time, and map to distinct HTTP statuses (503, 504, 429).
- Retry classification becomes typed (`NoOutput` / `PartialOutput`). Provider
  retry never runs after partial output, where recovery belongs to the ReAct
  loop, and Retry Budget starts on first poll.
- More configuration fields exist, but each has one owner and one phase.
- Implementation lands in follow-up feats. Until then this record is the
  normative target; conformance gaps are tracked as implementation status, not
  as alternate decisions.
