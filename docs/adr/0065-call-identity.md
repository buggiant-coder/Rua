# ADR-0065: One call identity, family-based error codes, and flat metadata

> **Status:** Accepted
> **Date:** 2026-12-08
> **Related:** [ADR-0064](0064-model-call-deadline-taxonomy.md)

## Context

ADR-0064 gave every model-call deadline its own phase, owner, and stable error
code. It left the non-deadline failure families without the same contract:

- `LlmError` variants still carried `provider: String` instead of a shared
  identity, so a caller could see a provider but never a model.
- Only deadline errors produced an event `code` / `metadata`; every other model
  error reached the event stream as `code: None` / `metadata: Null`.
- The deadline code table was duplicated in `crates/react-agent/src/error.rs`,
  a second taxonomy that could drift from the constants in
  `agent_types::event::error_code`.
- `LlmError::provider()` returned only the provider id and invited consumers to
  write ambiguous handling that ignored the model.
- Local debug-capture timing records did not match the fields carried on the
  wire.

Without a single identity type and a single code source, the same failure can be
described differently depending on which layer observes it.

## Decision

### 1. One `CallIdentity`

`LlmError` carries `llm_multiplex::CallIdentity` on every variant that names a
provider:

```rust
pub struct CallIdentity {
    pub provider_id: String,
    pub model_id: Option<String>,
    pub display_name: Option<String>,
}
```

Exactly three helpers describe an error's identity: `identity()`,
`provider_id()`, and `model_id()`, plus `display_name()` for presentation.
There is no `provider()` alias. A method that returns only the provider id is
not an identity surface, and keeping it would let new consumers silently drop
the model.

### 2. `model_id` is optional on purpose

`model_id` is `None` when the operation never reached a model: model discovery,
connection checks, a provider-level 404, or a failure during connection
establishment. `None` means "no model id exists for this call", never "the model
id is unknown" and never "use the provider's default model". Producers must not
fabricate a model id to make the shape uniform.

A single variant may therefore carry either `model_id: None` or
`model_id: Some(_)`. For example, a `RateLimit` can fire while listing models or
during a specific model call; both are the same failure family and must map to
the same code.

### 3. Codes describe failure families, not model presence

`LlmError::code()` is the single source of the wire-facing error code. Codes are
grouped by *what failed*, not by *whether a model id was present*:

| Family | Code |
|---|---|
| Deadline (connect / first-response / stream idle / request / retry budget / acquire / probe) | `model_connect_timeout` … `model_probe_timeout` (ADR-0064) |
| Provider-observed HTTP timeout | `provider_http_timeout` |
| Auth | `provider_auth` |
| Rate limit | `provider_rate_limit` |
| Provider 5xx | `provider_server_error` |
| Connection failure | `provider_connection` |
| Malformed provider response | `provider_invalid_response` |
| Model not found | `model_not_found` |
| Other provider failure | `provider_unknown` |
| Configuration error | `config_error` |
| Cancellation | `cancelled` |

Splitting a family on `model_id.is_some()` would force Console and channels to
handle `provider_auth` and `provider_auth_model` as different cases even though
the user-facing handling is identical. The model id travels in metadata, not in
the code.

Deadline and provider-timeout codes keep their ADR-0064 strings and metadata
keys. No code is renamed by this decision.

### 4. Flat identity metadata

`LlmError::metadata()` returns the typed
`agent_types::event::ModelCallErrorMetadata`. Identity stays flat:
`provider_id`, optional `model_id`, optional `display_name`. Variant-specific
values live in `extra`:

- `Auth` / `Server`: `status` when known.
- `RateLimit`: the observed HTTP `status` (`429` for throttling, `529` for
  provider overload) and `retry_after_ms` when known.
- `ModelNotFound`: no extra fields.
- `Config` / `Cancelled`: empty metadata, serialised as `Null` on the event so
  their previous wire shape is preserved.

`LlmError::details_json()` is exactly `self.metadata().into_value()`; call sites
must not re-assemble metadata keys.

Deadline metadata keeps `deadline_kind` / `limit` / `elapsed` / `attempt` in
whole milliseconds, unchanged from ADR-0064.

### 5. Identity stops at `LlmError`

The identity contract ends at the model-error boundary. `RuaError` and the
persisted conversation history remain message-only. A model error becomes
message text at that boundary; it is not reconstructed from the message and not
persisted as structured identity. This keeps durable history stable and avoids a
second identity schema that would outlive the process.

`crates/react-agent` maps `AgentError::Model(LlmError)` to event `code` and
`metadata` only through `LlmError::code()` and `LlmError::details_json()`.
Provider-reported stream errors (`AgentError::ModelEvent`) pass their
provider-assigned code through unchanged.

## Rejected alternatives

- **A provider/model type hierarchy.** Separate `ProviderError` and
  `ModelError` types imply the same failure has two shapes and force every
  consumer to match twice. One optional `model_id` on one identity keeps the
  failure family single.
- **Fabricate a model id for provider-level errors.** Filling `model_id` with a
  placeholder or the provider's default model would make metadata look complete
  while lying about which call failed.
- **Nested metadata (`{ identity: { provider_id, model_id } }`).** Console,
  channels, and debug capture would each need to unwrap the same nesting, and
  every existing consumer of the flat deadline shape would break. Flat identity
  is the smallest compatible shape.
- **Keep `provider()` as a compatibility alias.** It reintroduces the exact
  ambiguity that identity unification removed: consumers would keep handling
  errors without the model. Callers that need the provider call `provider_id()`.

## Consequences

- Every model error reaches Console with a stable family code and flat identity
  metadata; `code: null` no longer appears for model failures.
- The deadline code table exists once, in `LlmError::code()`, backed by the
  constants in `agent_types::event::error_code`.
- Debug-capture timing records name `provider_id` and, when present, `model_id`,
  matching the wire metadata.
- `RuaError` and persisted history are intentionally unchanged; code that needs
  identity must handle `LlmError` directly.
