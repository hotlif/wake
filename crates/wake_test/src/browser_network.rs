use super::BrowserCleanup;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{Duration, Instant};

use wake_test_browser::{
    BrowserCancellationToken, BrowserPage, CdpEventWait, FetchFulfillResponse, FetchHeader,
    FetchRequestPaused,
};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct BrowserNetworkBridgeRequest {
    url: String,
    method: String,
    headers: Vec<BrowserNetworkBridgeHeader>,
    body: Option<Vec<u8>>,
    resource_type: String,
}

impl From<&FetchRequestPaused> for BrowserNetworkBridgeRequest {
    fn from(paused: &FetchRequestPaused) -> Self {
        Self {
            url: paused.request.url.clone(),
            method: paused.request.method.clone(),
            headers: paused
                .request
                .headers
                .iter()
                .map(|(name, value)| BrowserNetworkBridgeHeader {
                    name: name.clone(),
                    value: value.clone(),
                })
                .collect(),
            body: paused
                .request
                .post_data
                .as_ref()
                .map(|body| body.as_bytes().to_vec()),
            resource_type: paused.resource_type.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BrowserNetworkBridgeHeader {
    name: String,
    value: String,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
enum BrowserNetworkDecision {
    Continue,
    Fail {
        #[serde(rename = "errorReason")]
        error_reason: String,
        #[serde(default)]
        message: Option<String>,
    },
    Fulfill {
        status: u16,
        #[serde(rename = "statusText")]
        status_text: String,
        headers: Vec<BrowserNetworkBridgeHeader>,
        body: Vec<u8>,
    },
}

fn browser_network_bridge_expression(
    request: &BrowserNetworkBridgeRequest,
) -> Result<String, String> {
    let json = serde_json::to_string(request)
        .map_err(|error| format!("could not serialize browser network request: {error}"))?;
    let literal = serde_json::to_string(&json)
        .map_err(|error| format!("could not quote browser network request: {error}"))?;
    Ok(format!(
        "globalThis.__wakeHandleBrowserNetworkRequest(JSON.parse({literal}))"
    ))
}

fn handle_browser_network_request(
    page: &BrowserPage,
    paused: &FetchRequestPaused,
    timeout_ms: u64,
    bridge_ready: &mut bool,
    cancellation: &BrowserCancellationToken,
) -> Result<(), String> {
    let started = Instant::now();
    let budget = Duration::from_millis(timeout_ms.max(1));
    while !*bridge_ready {
        if cancellation.is_cancelled() {
            return Ok(());
        }
        let remaining = budget.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Err("browser network bridge was not ready within the request timeout".into());
        }
        *bridge_ready = page
            .evaluate_with_timeout(
                "typeof globalThis.__wakeHandleBrowserNetworkRequest === 'function'",
                Some((remaining.as_millis() as u64).max(1)),
            )
            .map_err(|error| format!("browser network bridge readiness failed: {error}"))?
            == serde_json::Value::Bool(true);
        if !*bridge_ready {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let remaining = budget.saturating_sub(started.elapsed());
    if remaining.is_zero() {
        return Err("browser network bridge exhausted the request timeout".into());
    }
    let expression = browser_network_bridge_expression(&paused.into())?;
    let value = page
        .evaluate_with_timeout(&expression, Some((remaining.as_millis() as u64).max(1)))
        .map_err(|error| format!("browser network bridge evaluation failed: {error}"))?;
    let serialized = value
        .as_str()
        .ok_or_else(|| "browser network bridge result was not a JSON string".to_string())?;
    let decision = serde_json::from_str::<BrowserNetworkDecision>(serialized)
        .map_err(|error| format!("browser network bridge returned invalid JSON: {error}"))?;
    match decision {
        BrowserNetworkDecision::Continue => page
            .continue_fetch_request(&paused.request_id)
            .map_err(|error| error.to_string()),
        BrowserNetworkDecision::Fail {
            error_reason,
            message,
        } => {
            let _ = message;
            page.fail_fetch_request(&paused.request_id, &error_reason)
                .map_err(|error| error.to_string())
        }
        BrowserNetworkDecision::Fulfill {
            status,
            status_text,
            headers,
            body,
        } => {
            let mut response = FetchFulfillResponse::new(status, body);
            response.headers = headers
                .into_iter()
                .map(|header| FetchHeader {
                    name: header.name,
                    value: header.value,
                })
                .collect();
            response.response_phrase = (!status_text.is_empty()).then_some(status_text);
            page.fulfill_fetch_request(&paused.request_id, &response)
                .map_err(|error| error.to_string())
        }
    }
}

fn service_browser_network(
    page: Arc<BrowserPage>,
    cancellation: BrowserCancellationToken,
    timeout_ms: u64,
) -> Result<(), String> {
    let mut first_error = None;
    // The runtime installs a non-configurable bridge once per page; only the first request
    // needs the readiness handshake, including browser-generated requests during bootstrap.
    let mut bridge_ready = false;
    loop {
        let paused = page
            .wait_for_fetch_request(std::time::Duration::from_millis(50), &cancellation)
            .map_err(|error| error.to_string())?;
        match paused {
            CdpEventWait::Event(paused) => {
                if cancellation.is_cancelled() {
                    return first_error.map_or(Ok(()), Err);
                }
                if first_error.is_some() {
                    let _ = page.fail_fetch_request(&paused.request_id, "Failed");
                    continue;
                }
                if let Err(error) = handle_browser_network_request(
                    &page,
                    &paused,
                    timeout_ms,
                    &mut bridge_ready,
                    &cancellation,
                ) {
                    if cancellation.is_cancelled() {
                        return Ok(());
                    }
                    let failure = match page.fail_fetch_request(&paused.request_id, "Failed") {
                        Ok(()) => error,
                        Err(resume_error) => {
                            format!("{error}; could not fail paused request: {resume_error}")
                        }
                    };
                    first_error = Some(failure);
                }
            }
            CdpEventWait::TimedOut => {}
            CdpEventWait::Cancelled => return first_error.map_or(Ok(()), Err),
        }
    }
}

/// Owns Fetch interception before and during module graph evaluation. Requests that arrive before
/// the runtime installs its bridge stay paused until it is ready, within the request timeout budget.
pub(super) struct BrowserNetworkInterception {
    page: Arc<BrowserPage>,
    cancellation: BrowserCancellationToken,
    worker: Option<std::thread::JoinHandle<Result<(), String>>>,
}

impl BrowserNetworkInterception {
    pub(super) fn start(page: Arc<BrowserPage>, timeout_ms: u64) -> Result<Self, String> {
        page.enable_network_interception()
            .map_err(|error| format!("could not enable browser network interception: {error}"))?;
        let cancellation = BrowserCancellationToken::new();
        let worker_page = Arc::clone(&page);
        let worker_cancellation = cancellation.clone();
        let worker = match std::thread::Builder::new()
            .name("wake-test-browser-network".to_string())
            .spawn(move || service_browser_network(worker_page, worker_cancellation, timeout_ms))
        {
            Ok(worker) => worker,
            Err(error) => {
                let _ = page.disable_fetch_interception();
                return Err(format!(
                    "could not start browser network interception worker: {error}"
                ));
            }
        };
        Ok(Self {
            page,
            cancellation,
            worker: Some(worker),
        })
    }

    pub(super) fn finish(mut self, cleanup: BrowserCleanup) -> Result<(), String> {
        self.stop(cleanup)
    }

    fn stop(&mut self, cleanup: BrowserCleanup) -> Result<(), String> {
        let Some(worker) = self.worker.take() else {
            return Ok(());
        };
        self.cancellation.cancel();
        if cleanup == BrowserCleanup::Finalize {
            let _ = self.page.command_with_timeout(
                "Runtime.terminateExecution",
                serde_json::json!({}),
                Duration::from_millis(500),
            );
        }
        let worker_result = worker
            .join()
            .map_err(|_| "browser network interception worker panicked".to_string())?;
        if cleanup == BrowserCleanup::DiscardContext {
            return worker_result;
        }
        let disabled = self
            .page
            .disable_fetch_interception()
            .map_err(|error| format!("could not disable browser network interception: {error}"));
        worker_result.and(disabled)
    }
}

impl Drop for BrowserNetworkInterception {
    fn drop(&mut self) {
        let _ = self.stop(BrowserCleanup::Finalize);
    }
}
