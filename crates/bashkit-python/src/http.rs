//! `ctx.http`: bashkit's own HTTP client for Python command callbacks.
//!
//! THREAT[TM-NET-039]: a callback that opens its own sockets skips the
//! `network=` allowlist. This client is the shell's: allowlist, private-IP
//! check, credential injection, hooks and response limit apply as to `curl`,
//! and it stops working when the execution ends.
//!
//! Decision: requests run on a runtime of their own. A synchronous callback
//! blocks the thread of the shell's runtime, so nothing can make progress there.

use super::*;
use bashkit::{HttpClient, HttpMethod, HttpResponse};
use pyo3::exceptions::{PyConnectionError, PyPermissionError, PyTimeoutError};
use std::sync::mpsc::{RecvTimeoutError, sync_channel};

/// How often a blocked `request()` looks whether the execution was cancelled.
const CANCEL_POLL: Duration = Duration::from_millis(50);

type Headers = Vec<(String, String)>;

/// The runtime, made again in a forked child: threads do not survive a fork.
fn runtime() -> PyResult<Handle> {
    static RUNTIME: StdMutex<Option<(u32, Runtime)>> = StdMutex::new(None);
    let mut slot = RUNTIME.lock().unwrap_or_else(|e| e.into_inner());
    let pid = std::process::id();
    if let Some((owner, runtime)) = slot.as_ref()
        && *owner == pid
    {
        return Ok(runtime.handle().clone());
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("bashkit-http")
        .enable_all()
        .build()
        .map_err(|e| PyRuntimeError::new_err(format!("cannot start the HTTP runtime: {e}")))?;
    let handle = runtime.handle().clone();
    // The parent's runtime has no threads here to join.
    std::mem::forget(slot.replace((pid, runtime)));
    Ok(handle)
}

fn to_py_err(err: bashkit::Error) -> PyErr {
    let message = match err {
        bashkit::Error::Network(message) => message,
        other => other.to_string(),
    };
    if message.contains("access denied") {
        PyPermissionError::new_err(message)
    } else if message.contains("timed out") {
        PyTimeoutError::new_err(message)
    } else if message.starts_with("invalid URL") {
        PyValueError::new_err(message)
    } else {
        PyConnectionError::new_err(message)
    }
}

#[pyclass(name = "HttpClient", module = "bashkit", frozen)]
pub(crate) struct PyHttpClient {
    client: Arc<HttpClient>,
    budget: Option<bashkit::ExecutionCapability<bashkit::ExecutionBudget>>,
}

impl PyHttpClient {
    /// `None` in Python when the shell has no network.
    pub(crate) fn from_context(
        py: Python<'_>,
        client: Option<&Arc<HttpClient>>,
        budget: Option<bashkit::ExecutionCapability<bashkit::ExecutionBudget>>,
    ) -> PyResult<Py<PyAny>> {
        let Some(client) = client else {
            return Ok(py.None());
        };
        let client = Arc::new(client.for_other_runtime());
        Ok(Py::new(py, Self { client, budget })?.into_any())
    }

    fn send(
        &self,
        method: &str,
        url: String,
        headers: Option<&Bound<'_, PyAny>>,
        body: Option<&Bound<'_, PyAny>>,
        timeout_seconds: Option<f64>,
    ) -> PyResult<impl Future<Output = bashkit::Result<HttpResponse>> + Send + 'static> {
        let method = HttpMethod::from_name(&method.to_ascii_uppercase())
            .ok_or_else(|| PyValueError::new_err(format!("unsupported HTTP method '{method}'")))?;
        let headers = headers.map(parse_headers).transpose()?.unwrap_or_default();
        let body = body.map(parse_body).transpose()?;
        let timeout = timeout_seconds
            .map(parse_timeout_seconds)
            .transpose()?
            .map(|timeout| timeout.as_secs_f64().ceil() as u64);
        let client = self.client.clone();
        Ok(async move {
            client
                .request_with_timeout(method, &url, body.as_deref(), &headers, timeout)
                .await
        })
    }

    fn is_cancelled(&self) -> bool {
        self.budget.as_ref().is_some_and(|budget| {
            budget
                .try_with(|budget| budget.check().is_err())
                .unwrap_or(true)
        })
    }
}

fn parse_headers(headers: &Bound<'_, PyAny>) -> PyResult<Headers> {
    if let Ok(dict) = headers.cast::<PyDict>() {
        return dict
            .iter()
            .map(|(name, value)| Ok((name.extract()?, value.extract()?)))
            .collect();
    }
    headers
        .extract()
        .map_err(|_| PyTypeError::new_err("headers must be a dict or a list of (name, value)"))
}

fn parse_body(body: &Bound<'_, PyAny>) -> PyResult<Vec<u8>> {
    if let Ok(text) = body.cast::<PyString>() {
        return Ok(text.extract::<String>()?.into_bytes());
    }
    body.extract()
        .map_err(|_| PyTypeError::new_err("body must be bytes or str"))
}

#[pymethods]
impl PyHttpClient {
    /// Make a request and wait for it.
    #[pyo3(signature = (method, url, *, headers=None, body=None, timeout_seconds=None))]
    fn request(
        &self,
        py: Python<'_>,
        method: &str,
        url: String,
        headers: Option<&Bound<'_, PyAny>>,
        body: Option<&Bound<'_, PyAny>>,
        timeout_seconds: Option<f64>,
    ) -> PyResult<PyHttpResponse> {
        let request = self.send(method, url, headers, body, timeout_seconds)?;
        let runtime = runtime()?;
        let (tx, rx) = sync_channel(1);
        let rx = StdMutex::new(rx);
        let task = runtime.spawn(async move {
            let _ = tx.send(request.await);
        });
        loop {
            match py.detach(|| rx.lock().expect("one reader").recv_timeout(CANCEL_POLL)) {
                Ok(result) => return result.map(PyHttpResponse::new).map_err(to_py_err),
                Err(RecvTimeoutError::Timeout) => {
                    if self.is_cancelled() {
                        task.abort();
                        return Err(asyncio_cancelled_error(py)?);
                    }
                    if let Err(interrupt) = py.check_signals() {
                        task.abort();
                        return Err(interrupt);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(PyConnectionError::new_err("the request did not finish"));
                }
            }
        }
    }

    /// Make a request without blocking the event loop.
    #[pyo3(signature = (method, url, *, headers=None, body=None, timeout_seconds=None))]
    #[allow(clippy::too_many_arguments)]
    fn request_async<'py>(
        &self,
        py: Python<'py>,
        method: &str,
        url: String,
        headers: Option<&Bound<'_, PyAny>>,
        body: Option<&Bound<'_, PyAny>>,
        timeout_seconds: Option<f64>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = self.send(method, url, headers, body, timeout_seconds)?;
        let task = AbortOnDrop(runtime()?.spawn(request));
        future_into_py(py, async move {
            let mut task = task;
            (&mut task.0)
                .await
                .map_err(|_| PyConnectionError::new_err("the request did not finish"))?
                .map(PyHttpResponse::new)
                .map_err(to_py_err)
        })
    }

    fn __repr__(&self) -> &'static str {
        "HttpClient()"
    }
}

/// A cancelled `await` takes its request with it.
struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[pyclass(name = "HttpResponse", module = "bashkit", frozen)]
pub(crate) struct PyHttpResponse {
    #[pyo3(get)]
    status: u16,
    #[pyo3(get)]
    headers: Headers,
    body: Vec<u8>,
}

impl PyHttpResponse {
    fn new(response: HttpResponse) -> Self {
        Self {
            status: response.status,
            headers: response.headers,
            body: response.body,
        }
    }
}

#[pymethods]
impl PyHttpResponse {
    /// Whether the status is 200 to 299.
    #[getter]
    fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    #[getter]
    fn body<'py>(&self, py: Python<'py>) -> Bound<'py, PyBytes> {
        PyBytes::new(py, &self.body)
    }

    /// The first header of this name, in any case.
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The body as text; bytes that are not UTF-8 are replaced.
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn json<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        py.import("json")?.call_method1("loads", (self.body(py),))
    }

    fn __repr__(&self) -> String {
        format!(
            "HttpResponse(status={}, body={} bytes)",
            self.status,
            self.body.len()
        )
    }
}
