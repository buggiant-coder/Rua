use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use futures::{FutureExt, Stream};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use tracing::{debug, warn};

use crate::error::{CallIdentity, DeadlineExceeded, DeadlineKind, LlmError};

pub(crate) mod timing;

/// Classify a transport failure without inventing a phase.
///
/// Only a request that timed out while establishing the connection is a
/// `Connect` deadline. `elapsed` is the real wall time observed for this
/// attempt; the configured limit is reported separately and is never used as
/// the elapsed value.
fn map_request_error(
    identity: &CallIdentity,
    connect_timeout: Option<Duration>,
    started_at: tokio::time::Instant,
    error: reqwest::Error,
) -> LlmError {
    if error.is_timeout() && error.is_connect() {
        return LlmError::Deadline(DeadlineExceeded {
            identity: identity.clone(),
            kind: DeadlineKind::Connect,
            limit: connect_timeout.unwrap_or(Duration::ZERO),
            elapsed: started_at.elapsed(),
            attempt: None,
            request_id: None,
        });
    }
    let transient_request_failure = error.is_request()
        && !error.is_builder()
        && !error.is_redirect()
        && std::error::Error::source(&error).is_some();
    // A timeout outside connect establishment is not yet owned by a typed
    // deadline in this slice; keep it a connection failure instead of
    // mislabelling it with a configuration value.
    if error.is_timeout() || error.is_connect() || error.is_body() || transient_request_failure {
        return LlmError::Connection {
            identity: identity.clone(),
            message: error.to_string(),
        };
    }
    LlmError::Unknown {
        identity: identity.clone(),
        message: error.to_string(),
    }
}

/// Default DNS + TCP + TLS establishment budget for one attempt. Mirrors
/// `RootConfig.llm_transport.connect_timeout_secs` (`0` disables).
pub const DEFAULT_CONNECT_TIMEOUT_SECS: u64 = 10;

/// Default bound for one non-stream request, from sending through reading the
/// complete response body. Mirrors
/// `RootConfig.llm_transport.non_stream_timeout_secs` (`0` disables).
pub const DEFAULT_NON_STREAM_TIMEOUT_SECS: u64 = 120;

/// Default bound for one streaming attempt, from sending the request through
/// receiving response headers. Mirrors
/// `RootConfig.llm_transport.first_response_timeout_secs` (`0` disables).
pub const DEFAULT_FIRST_RESPONSE_TIMEOUT_SECS: u64 = 120;

/// Resolved transport deadline policy for every provider construction path.
///
/// Providers copy this from their configuration instead of hardcoding limits,
/// so `RootConfig.llm_transport` truly controls the wire deadlines. `None`
/// means the corresponding deadline is explicitly disabled (config value `0`).
#[derive(Debug, Clone)]
pub struct TransportDeadlines {
    /// DNS + TCP + TLS establishment budget for one attempt.
    pub connect: Option<Duration>,
    /// Sending a streaming request through receiving response headers.
    pub first_response: Option<Duration>,
    /// Sending a non-stream request through reading the complete body.
    pub non_stream: Option<Duration>,
}

impl Default for TransportDeadlines {
    fn default() -> Self {
        Self {
            connect: Some(Duration::from_secs(DEFAULT_CONNECT_TIMEOUT_SECS)),
            first_response: Some(Duration::from_secs(DEFAULT_FIRST_RESPONSE_TIMEOUT_SECS)),
            non_stream: Some(Duration::from_secs(DEFAULT_NON_STREAM_TIMEOUT_SECS)),
        }
    }
}

impl TransportDeadlines {
    /// Map configured seconds to optional deadlines. `0` disables each deadline
    /// instead of silently becoming an immediate or unlimited one.
    pub fn from_secs(connect: u64, first_response: u64, non_stream: u64) -> Self {
        Self {
            connect: (connect > 0).then(|| Duration::from_secs(connect)),
            first_response: (first_response > 0).then(|| Duration::from_secs(first_response)),
            non_stream: (non_stream > 0).then(|| Duration::from_secs(non_stream)),
        }
    }
}

#[derive(Debug, Clone)]
pub struct TransportConfig {
    pub base_url: String,

    pub api_key: Option<String>,

    pub headers: HeaderMap,

    /// DNS + TCP + TLS establishment budget for one attempt. `None` disables
    /// the connect deadline explicitly.
    pub connect_timeout: Option<Duration>,

    /// Bound for one non-stream request: send plus complete body read.
    ///
    /// `None` disables the deadline. This mirrors
    /// `RootConfig.llm_transport.non_stream_timeout_secs` where `0` disables
    /// it; streaming calls must never read this field.
    pub non_stream_timeout: Option<Duration>,

    /// Bound for one streaming attempt: sending the request through receiving
    /// response headers. `None` disables the first-response deadline
    /// explicitly.
    ///
    /// This mirrors `RootConfig.llm_transport.first_response_timeout_secs`
    /// where `0` disables it. It bounds the wait for headers only; the gap
    /// between stream events is owned by Stream Idle, not by the transport.
    pub first_response_timeout: Option<Duration>,

    /// Identity reported on typed transport deadlines and provider timeouts.
    pub identity: CallIdentity,

    pub provider_name: String,
}

impl TransportConfig {
    pub fn new(base_url: impl Into<String>, provider_name: impl Into<String>) -> Self {
        let provider_id = provider_name.into();
        Self {
            base_url: base_url.into(),
            api_key: None,
            headers: HeaderMap::new(),
            connect_timeout: Some(Duration::from_secs(DEFAULT_CONNECT_TIMEOUT_SECS)),
            non_stream_timeout: Some(Duration::from_secs(DEFAULT_NON_STREAM_TIMEOUT_SECS)),
            first_response_timeout: Some(Duration::from_secs(DEFAULT_FIRST_RESPONSE_TIMEOUT_SECS)),
            // A transport is built before any model is selected, so the
            // identity starts provider-level. Request-scoped callers attach the
            // concrete model through `post_with_model`.
            identity: CallIdentity::new(provider_id.clone(), None, None),
            provider_name: provider_id,
        }
    }

    pub fn with_connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = Some(timeout);
        self
    }

    /// Explicitly disable the connect deadline (`connect_timeout_secs = 0`).
    pub fn without_connect_timeout(mut self) -> Self {
        self.connect_timeout = None;
        self
    }

    pub fn with_non_stream_timeout(mut self, timeout: Duration) -> Self {
        self.non_stream_timeout = Some(timeout);
        self
    }

    /// Configure from `RootConfig.llm_transport.non_stream_timeout_secs`.
    /// Zero explicitly disables the request deadline.
    pub fn with_non_stream_timeout_secs(mut self, secs: u64) -> Self {
        self.non_stream_timeout = (secs > 0).then(|| Duration::from_secs(secs));
        self
    }

    /// Explicitly disable the non-stream request deadline.
    pub fn without_non_stream_timeout(mut self) -> Self {
        self.non_stream_timeout = None;
        self
    }

    pub fn with_first_response_timeout(mut self, timeout: Duration) -> Self {
        self.first_response_timeout = Some(timeout);
        self
    }

    /// Configure from `RootConfig.llm_transport.first_response_timeout_secs`.
    /// Zero explicitly disables the first-response deadline.
    pub fn with_first_response_timeout_secs(mut self, secs: u64) -> Self {
        self.first_response_timeout = (secs > 0).then(|| Duration::from_secs(secs));
        self
    }

    /// Explicitly disable the first-response deadline.
    pub fn without_first_response_timeout(mut self) -> Self {
        self.first_response_timeout = None;
        self
    }

    /// Overwrite all three wire deadlines at once from a resolved policy.
    pub fn with_deadlines(mut self, deadlines: TransportDeadlines) -> Self {
        self.connect_timeout = deadlines.connect;
        self.first_response_timeout = deadlines.first_response;
        self.non_stream_timeout = deadlines.non_stream;
        self
    }

    pub fn with_model_identity(
        mut self,
        provider_id: impl Into<String>,
        model_id: impl Into<String>,
    ) -> Self {
        self.identity = CallIdentity {
            provider_id: provider_id.into(),
            model_id: Some(model_id.into()),
            display_name: None,
        };
        self
    }

    /// Fill the human-facing provider label carried by this transport's
    /// provider-level identity. It is presentation-only and never used for
    /// routing or comparison.
    pub fn with_display_name(mut self, display_name: impl Into<String>) -> Self {
        self.identity.display_name = Some(display_name.into());
        self
    }

    pub fn with_api_key(mut self, key: impl Into<String>) -> Self {
        self.api_key = Some(key.into());
        self
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        if let (Ok(n), Ok(v)) = (HeaderName::try_from(name), HeaderValue::try_from(value)) {
            self.headers.insert(n, v);
        }
        self
    }

    pub fn with_headers_from_map(
        mut self,
        headers: &serde_json::Map<String, serde_json::Value>,
    ) -> Self {
        for (key, value) in headers {
            if let Some(val_str) = value.as_str() {
                if let (Ok(n), Ok(v)) = (
                    HeaderName::try_from(key.as_str()),
                    HeaderValue::try_from(val_str),
                ) {
                    self.headers.insert(n, v);
                }
            }
        }
        self
    }
}

pub fn validate_url(url: &str) -> Result<(), LlmError> {
    let lower = url.to_ascii_lowercase();
    if !lower.starts_with("https://") && !lower.starts_with("http://") {
        return Err(LlmError::Config {
            message: format!("base_url must use http:// or https:// scheme, got: {url}"),
        });
    }
    Ok(())
}

/// One pooled client per endpoint.
///
/// Providers are constructed from the current configuration for every
/// execution, so the client (and therefore its keep-alive connection pool) must
/// outlive a single provider object. Credentials and custom headers are applied
/// per request instead of being baked into the client's default headers.
struct SharedClient {
    client: Arc<reqwest::Client>,
    connections: Arc<timing::ConnectionRegistry>,
}

const MAX_SHARED_CLIENTS: usize = 64;

/// A pooled client is only valid inside the runtime that created it, so the
/// cache is scoped per runtime as well as per endpoint. Without the runtime
/// scope, a client (and its dead keep-alive sockets) would leak into the next
/// runtime and requests could hang on a pool that belongs to a stopped runtime.
type CacheKey = (Option<tokio::runtime::Id>, String, Option<Duration>);
type ClientCache = (HashMap<CacheKey, SharedClient>, VecDeque<CacheKey>);

fn shared_clients() -> &'static Mutex<ClientCache> {
    static CLIENTS: OnceLock<Mutex<ClientCache>> = OnceLock::new();
    CLIENTS.get_or_init(|| Mutex::new((HashMap::new(), VecDeque::new())))
}

fn cache_key(base_url: &str, connect_timeout: Option<Duration>) -> CacheKey {
    (
        tokio::runtime::Handle::try_current()
            .ok()
            .map(|handle| handle.id()),
        base_url.to_string(),
        // The client bakes connect_timeout in, so a runtime configuration
        // change must not reuse a client built with the previous limit.
        connect_timeout,
    )
}

fn shared_client(
    base_url: &str,
    connect_timeout: Option<Duration>,
) -> Result<(Arc<reqwest::Client>, Arc<timing::ConnectionRegistry>), LlmError> {
    let key = cache_key(base_url, connect_timeout);
    let mut cache = shared_clients()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(found) = cache.0.get(&key) {
        return Ok((Arc::clone(&found.client), Arc::clone(&found.connections)));
    }

    let connections = Arc::new(timing::ConnectionRegistry::default());
    let mut builder = reqwest::Client::builder()
        .connector_layer(timing::ConnectionTimingLayer(Arc::clone(&connections)))
        .dns_resolver(Arc::new(timing::TimedResolver));
    if let Some(connect_timeout) = connect_timeout {
        builder = builder.connect_timeout(connect_timeout);
    }
    let client = Arc::new(
        rua_http::build_client(builder).map_err(|e| LlmError::Config {
            message: format!("failed to build HTTP client: {e}"),
        })?,
    );

    if cache.1.len() >= MAX_SHARED_CLIENTS {
        if let Some(evicted) = cache.1.pop_front() {
            cache.0.remove(&evicted);
        }
    }
    cache.1.push_back(key.clone());
    cache.0.insert(
        key,
        SharedClient {
            client: Arc::clone(&client),
            connections: Arc::clone(&connections),
        },
    );
    Ok((client, connections))
}

/// Request headers derived from the current configuration. Applied to each
/// request so a pooled client is never pinned to one provider credential.
fn request_headers(config: &TransportConfig) -> Result<HeaderMap, LlmError> {
    let mut headers = config.headers.clone();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if let Some(ref key) = config.api_key {
        let auth_value = format!("Bearer {key}");
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&auth_value).map_err(|_| LlmError::Config {
                message: "invalid API key format".into(),
            })?,
        );
    }
    Ok(headers)
}

pub struct HttpTransport {
    client: Arc<reqwest::Client>,
    config: TransportConfig,
    connections: Arc<timing::ConnectionRegistry>,
}

impl HttpTransport {
    pub fn new(config: TransportConfig) -> Result<Self, LlmError> {
        validate_url(&config.base_url)?;
        // Fail fast on an unrepresentable key instead of at request time.
        let _ = request_headers(&config)?;
        let (client, connections) = shared_client(&config.base_url, config.connect_timeout)?;

        Ok(Self {
            client,
            config,
            connections,
        })
    }

    fn headers(&self) -> Result<HeaderMap, LlmError> {
        request_headers(&self.config)
    }

    /// Provider-level identity this transport was configured with.
    pub fn identity(&self) -> &CallIdentity {
        &self.config.identity
    }

    /// Identity of a call through this transport. Passing a model id turns a
    /// provider-level identity into a model-call identity; `None` keeps it
    /// provider-level.
    pub fn call_identity(&self, model_id: Option<&str>) -> CallIdentity {
        let mut identity = self.config.identity.clone();
        if let Some(model_id) = model_id {
            identity.model_id = Some(model_id.to_string());
        }
        identity
    }

    pub async fn post(&self, path: &str, body: &serde_json::Value) -> Result<String, LlmError> {
        self.post_with_model(path, body, None).await
    }

    /// Non-stream request that knows the concrete model being called.
    ///
    /// The non-stream request deadline covers the whole exchange: sending the
    /// request and reading the complete response body. Streaming calls never
    /// pass through here; they are bounded by First-Response and Stream Idle.
    pub async fn post_with_model(
        &self,
        path: &str,
        body: &serde_json::Value,
        model_id: Option<&str>,
    ) -> Result<String, LlmError> {
        let started_at = tokio::time::Instant::now();
        let result = match self.config.non_stream_timeout {
            Some(limit) => {
                match tokio::time::timeout(limit, self.post_once(path, body, model_id)).await {
                    Ok(result) => result,
                    Err(_) => Err(LlmError::Deadline(DeadlineExceeded {
                        identity: self.call_identity(model_id),
                        kind: DeadlineKind::Request,
                        limit,
                        elapsed: started_at.elapsed(),
                        attempt: None,
                        request_id: None,
                    })),
                }
            }
            None => self.post_once(path, body, model_id).await,
        };

        result.map_err(|error| match error {
            // HTTP 408 is an observation about the remote provider. Give it the
            // concrete request model instead of a synthesized local deadline.
            LlmError::ProviderTimeout {
                mut identity,
                message,
            } => {
                if let Some(model_id) = model_id {
                    identity.model_id = Some(model_id.to_string());
                }
                LlmError::ProviderTimeout { identity, message }
            }
            other => other,
        })
    }

    async fn post_once(
        &self,
        path: &str,
        body: &serde_json::Value,
        model_id: Option<&str>,
    ) -> Result<String, LlmError> {
        let url = format!("{}{}", self.config.base_url, path);
        debug!(provider = %self.config.provider_name, path, "POST request");
        let identity = self.call_identity(model_id);

        let started_at = tokio::time::Instant::now();
        let response = self
            .client
            .post(&url)
            .headers(self.headers()?)
            .json(body)
            .send()
            .await
            .map_err(|error| {
                map_request_error(&identity, self.config.connect_timeout, started_at, error)
            })?;

        let status = response.status().as_u16();
        let retry_after_header = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_owned());
        let body_text = response
            .text()
            .await
            .map_err(|e| LlmError::InvalidResponse {
                identity: identity.clone(),
                message: format!("failed to read response body: {e}"),
            })?;

        if status >= 400 {
            return Err(LlmError::from_http_status(
                &identity,
                status,
                &body_text,
                retry_after_header.as_deref(),
            ));
        }

        Ok(body_text)
    }

    pub async fn post_stream(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<impl Stream<Item = Result<Bytes, LlmError>> + Send, LlmError> {
        self.post_stream_with_model(path, body, None).await
    }

    /// Streaming request that knows the concrete model being called, so a
    /// pre-stream HTTP failure carries a model-call identity.
    pub async fn post_stream_with_model(
        &self,
        path: &str,
        body: &serde_json::Value,
        model_id: Option<&str>,
    ) -> Result<impl Stream<Item = Result<Bytes, LlmError>> + Send, LlmError> {
        self.post_stream_traced_with_model(
            path,
            body,
            model_id,
            &mut crate::debug_capture::CaptureTrace::default(),
        )
        .await
    }

    pub(crate) async fn post_stream_traced_with_model(
        &self,
        path: &str,
        body: &serde_json::Value,
        model_id: Option<&str>,
        trace: &mut crate::debug_capture::CaptureTrace,
    ) -> Result<impl Stream<Item = Result<Bytes, LlmError>> + Send, LlmError> {
        let identity = self.call_identity(model_id);
        let url = format!("{}{}", self.config.base_url, path);
        let request = self
            .client
            .post(&url)
            .headers(self.headers()?)
            .json(body)
            .build()
            .map_err(|error| {
                map_request_error(&identity, None, tokio::time::Instant::now(), error)
            })?;
        self.send_stream_request_traced(path, request, &identity, trace)
            .await
    }

    /// Explicit replay seam. Send already-serialized bytes through the same client,
    /// preserving JSON order/whitespace, the connection pool, and body replayability.
    pub async fn post_stream_bytes_traced(
        &self,
        path: &str,
        body: Bytes,
        trace: &mut crate::debug_capture::CaptureTrace,
    ) -> Result<impl Stream<Item = Result<Bytes, LlmError>> + Send, LlmError> {
        let url = format!("{}{}", self.config.base_url, path);
        let request = self
            .client
            .post(&url)
            .headers(self.headers()?)
            .body(body)
            .build()
            .map_err(|error| {
                map_request_error(
                    &self.config.identity,
                    None,
                    tokio::time::Instant::now(),
                    error,
                )
            })?;
        trace.set("request_body_pre_serialized", true);
        let identity = self.config.identity.clone();
        self.send_stream_request_traced(path, request, &identity, trace)
            .await
    }

    async fn send_stream_request_traced(
        &self,
        path: &str,
        request: reqwest::Request,
        identity: &CallIdentity,
        trace: &mut crate::debug_capture::CaptureTrace,
    ) -> Result<impl Stream<Item = Result<Bytes, LlmError>> + Send, LlmError> {
        let body_bytes = request
            .body()
            .and_then(reqwest::Body::as_bytes)
            .map_or(0, <[u8]>::len);
        trace.set("request_body_bytes", body_bytes);
        trace.mark("request_serialized");
        let send_start = std::time::Instant::now();
        debug!(
            provider = %self.config.provider_name,
            path,
            body_bytes,
            "POST stream request: sending"
        );

        trace.checkpoint("http_send_started");
        let started_at = tokio::time::Instant::now();
        // First-Response bounds this attempt from sending through receiving
        // response headers. It is distinct from the connect deadline (which
        // only covers establishment) and from Stream Idle (which starts at
        // Model Started). See ADR-0064.
        let send = self.execute_traced(request, trace);
        let response = match self.config.first_response_timeout {
            Some(limit) => match tokio::time::timeout(limit, send).await {
                Ok(result) => result,
                Err(_) => {
                    return Err(LlmError::Deadline(DeadlineExceeded {
                        identity: identity.clone(),
                        kind: DeadlineKind::FirstResponse,
                        limit,
                        elapsed: started_at.elapsed(),
                        attempt: None,
                        request_id: None,
                    }));
                }
            },
            None => send.await,
        }
        .map_err(|error| {
            map_request_error(identity, self.config.connect_timeout, started_at, error)
        })?;

        let status = response.status().as_u16();
        trace.response_headers(status, response.headers());
        let headers_received_ms = send_start.elapsed().as_millis();
        debug!(
            provider = %self.config.provider_name,
            path,
            status,
            elapsed_ms = headers_received_ms as u64,
            "POST stream request: response headers received"
        );
        if status >= 400 {
            let retry_after_header = response
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_owned());
            let body_text = response.text().await.unwrap_or_default();
            return Err(LlmError::from_http_status(
                identity,
                status,
                &body_text,
                retry_after_header.as_deref(),
            ));
        }

        let provider_name = self.config.provider_name.clone();
        let stream_identity = identity.clone();
        let stream = response.bytes_stream();
        let bytes_received = Arc::new(AtomicU64::new(0));
        let chunks_received = Arc::new(AtomicU64::new(0));

        Ok(futures::StreamExt::map(stream, move |result| {
            result
                .inspect(|bytes| {
                    bytes_received.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                    chunks_received.fetch_add(1, Ordering::Relaxed);
                })
                .map_err(|e| {
                    let bytes = bytes_received.load(Ordering::Relaxed);
                    let chunks = chunks_received.load(Ordering::Relaxed);
                    warn!(
                        provider = %provider_name,
                        bytes_received = bytes,
                        chunks_received = chunks,
                        is_timeout = e.is_timeout(),
                        is_connect = e.is_connect(),
                        is_body = e.is_body(),
                        is_decode = e.is_decode(),
                        error = %e,
                        source = ?std::error::Error::source(&e),
                        "LLM stream read error: provider closed or sent malformed chunk after some bytes"
                    );
                    LlmError::Connection {
                        identity: stream_identity.clone(),
                        message: format!(
                            "stream read error: {e} (after {bytes} bytes / {chunks} chunks)"
                        ),
                    }
                })
        }))
    }

    async fn execute_traced(
        &self,
        request: reqwest::Request,
        trace: &mut crate::debug_capture::CaptureTrace,
    ) -> Result<reqwest::Response, reqwest::Error> {
        let Some(timing) = trace.observe_http(self.connections.clone()) else {
            return self.client.execute(request).await;
        };
        let response = timing::ACTIVE_HTTP_TIMING.scope(timing.clone(), async {
            let response = self.client.execute(request);
            tokio::pin!(response);
            let period = Duration::from_millis(250);
            let wait_started = tokio::time::Instant::now();
            let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    result = &mut response => {
                        // The response and timer can become ready during the same
                        // polling stall. Do not lose that stall when response wins.
                        if let Some(scheduled) = ticker.tick().now_or_never() {
                            timing.scheduler_tick(tokio::time::Instant::now().saturating_duration_since(scheduled));
                        }
                        break result;
                    }
                    _ = timing.changed.notified() => {
                        for (name, elapsed_ms) in timing.checkpoints() {
                            trace.checkpoint_at(name, elapsed_ms);
                        }
                    }
                    scheduled = ticker.tick() => {
                        timing.scheduler_tick(tokio::time::Instant::now().saturating_duration_since(scheduled));
                        // Bounded live snapshots, not a per-tick/per-token log.
                        for (seconds, name) in [(1, "http_wait_1s"), (10, "http_wait_10s"), (30, "http_wait_30s")] {
                            if wait_started.elapsed().as_secs() >= seconds {
                                trace.checkpoint(name);
                            }
                        }
                    }
                }
            }
        }).await;
        for (name, elapsed_ms) in timing.checkpoints() {
            trace.checkpoint_at(name, elapsed_ms);
        }
        if let Ok(response) = &response {
            timing.response(response);
        }
        response
    }

    pub async fn get(&self, path: &str) -> Result<String, LlmError> {
        let url = format!("{}{}", self.config.base_url, path);
        debug!(provider = %self.config.provider_name, path, "GET request");

        let started_at = tokio::time::Instant::now();
        let response = self
            .client
            .get(&url)
            .headers(self.headers()?)
            .send()
            .await
            .map_err(|error| {
                map_request_error(
                    &self.config.identity,
                    self.config.connect_timeout,
                    started_at,
                    error,
                )
            })?;

        let status = response.status().as_u16();
        let retry_after_header = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_owned());
        let body_text = response
            .text()
            .await
            .map_err(|e| LlmError::InvalidResponse {
                identity: self.config.identity.clone(),
                message: format!("failed to read response body: {e}"),
            })?;

        if status >= 400 {
            return Err(LlmError::from_http_status(
                &self.config.identity,
                status,
                &body_text,
                retry_after_header.as_deref(),
            ));
        }

        Ok(body_text)
    }

    pub fn provider_name(&self) -> &str {
        &self.config.provider_name
    }

    pub fn base_url(&self) -> &str {
        &self.config.base_url
    }
}

/// Incrementally decodes an SSE byte stream into text.
///
/// HTTP transports deliver bytes on TCP boundaries, not character boundaries:
/// a multi-byte UTF-8 character can be split across two chunks. Decoding each
/// chunk independently would corrupt every split character, so incomplete
/// trailing bytes must be carried into the next chunk instead of replaced.
///
/// This is the only place in the workspace allowed to call
/// `String::from_utf8_lossy`, and only for bytes that no continuation could
/// ever repair. An incomplete sequence at end of stream is dropped, matching the
/// previous behaviour for residual text that no parser consumed.
#[derive(Debug, Default)]
pub struct Utf8StreamBuffer {
    text: String,
    pending: Vec<u8>,
}

impl Utf8StreamBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends one transport chunk and returns the whole pending text.
    ///
    /// Any incomplete trailing UTF-8 sequence is held back instead of being
    /// replaced, so the returned text never ends with a broken character.
    pub fn push_bytes(&mut self, chunk: &[u8]) -> &str {
        self.pending.extend_from_slice(chunk);

        match std::str::from_utf8(&self.pending) {
            Ok(text) => {
                self.text.push_str(text);
                self.pending.clear();
            }
            Err(error) if error.error_len().is_none() => {
                // Truncated character at the end of this chunk: keep the valid
                // prefix and carry the remainder to the next chunk.
                let valid_up_to = error.valid_up_to();
                if valid_up_to > 0 {
                    self.text.push_str(
                        std::str::from_utf8(&self.pending[..valid_up_to])
                            .expect("UTF-8 validator reported a valid prefix"),
                    );
                    self.pending.drain(..valid_up_to);
                }
            }
            Err(_) => {
                // Genuinely invalid bytes: no continuation can repair them.
                self.text.push_str(&String::from_utf8_lossy(&self.pending));
                self.pending.clear();
            }
        }

        &self.text
    }

    /// Replaces the pending text with the not-yet-consumed suffix reported by a
    /// line/event parser, mirroring `buffer = remaining`.
    pub fn set_remaining(&mut self, remaining: String) {
        debug_assert!(
            remaining.len() <= self.text.len(),
            "remaining text cannot exceed the buffered text"
        );
        self.text = remaining;
    }
}

pub fn parse_sse_lines(buffer: &str) -> (Vec<String>, String) {
    let mut data_events = Vec::new();
    let mut event_start = 0;
    let mut cursor = 0;

    while let Some((line_end, next_line)) = next_sse_line(buffer, cursor) {
        if line_end == cursor {
            if let Some(data) = parse_sse_event(&buffer[event_start..cursor]) {
                data_events.push(data);
            }
            event_start = next_line;
        }
        cursor = next_line;
    }

    (data_events, buffer[event_start..].to_string())
}

fn next_sse_line(buffer: &str, start: usize) -> Option<(usize, usize)> {
    let bytes = buffer.as_bytes();
    for index in start..bytes.len() {
        match bytes[index] {
            b'\n' => return Some((index, index + 1)),
            b'\r' if index + 1 < bytes.len() => {
                let next = if bytes[index + 1] == b'\n' {
                    index + 2
                } else {
                    index + 1
                };
                return Some((index, next));
            }
            b'\r' => return None,
            _ => {}
        }
    }
    None
}

fn parse_sse_event(event: &str) -> Option<String> {
    let data = event
        .split(['\n', '\r'])
        .filter_map(|line| {
            line.strip_prefix("data:")
                .map(|value| value.strip_prefix(' ').unwrap_or(value))
        })
        .collect::<Vec<_>>();

    (!data.is_empty()).then(|| data.join("\n"))
}

pub fn parse_anthropic_sse(buffer: &str) -> (Vec<(String, String)>, String) {
    let mut events = Vec::new();
    let mut current_event = String::new();
    let mut current_data = String::new();
    let mut remaining = String::new();

    let lines: Vec<&str> = buffer.split('\n').collect();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        if let Some(event) = line.strip_prefix("event: ") {
            current_event = event.trim().to_string();
        } else if let Some(data) = line.strip_prefix("data: ") {
            current_data = data.to_string();
        } else if line.is_empty() && !current_event.is_empty() {
            events.push((current_event.clone(), current_data.clone()));
            current_event.clear();
            current_data.clear();
        }
        i += 1;
    }

    if !current_event.is_empty() || !current_data.is_empty() {
        if !current_event.is_empty() {
            remaining.push_str(&format!("event: {current_event}\n"));
        }
        if !current_data.is_empty() {
            remaining.push_str(&format!("data: {current_data}\n"));
        }
    }

    (events, remaining)
}
