#[cfg(feature = "std")]
mod fs;
#[cfg(feature = "std")]
mod http;

#[cfg(all(feature = "std", feature = "async"))]
pub use fs::{AsyncDirSnapshotObserver, AsyncFileObserver};
#[cfg(feature = "std")]
pub use fs::{DirSnapshotObserver, FileObserver};
#[cfg(all(feature = "std", feature = "ureq"))]
pub(crate) use http::fetch_http_sync_preview;
#[cfg(all(test, feature = "std", feature = "ureq"))]
pub(crate) use http::fetch_http_sync_preview_with_resolver;
#[cfg(all(feature = "std", any(feature = "ureq", feature = "async")))]
pub(crate) use http::parse_http_url;
#[cfg(all(feature = "std", feature = "async"))]
pub use http::AsyncHttpObserver;
#[cfg(feature = "std")]
pub use http::HttpObserver;

#[allow(unused_imports)]
use crate::prelude::*;

#[cfg(all(feature = "std", feature = "async"))]
use crate::error::OmegaError;
use crate::error::Result;
use crate::types::{Modality, Observation};
#[cfg(all(feature = "std", feature = "async"))]
use std::future::Future;
#[cfg(all(feature = "std", feature = "async"))]
use std::sync::{Arc, Mutex};

/// External world observation interface (synchronous).
///
/// Implement this trait to feed real sensors, files, HTTP status, or any other
/// source into the kernel. The default `MultiModalObserver` is a pure simulation.
pub trait Observer {
    /// Performs item for this type.
    fn observe(&mut self) -> Result<Vec<Observation>>;
}

/// External world observation interface (asynchronous).
///
/// Async version of [`Observer`] for use with async runtimes (tokio).
/// Requires the `async` feature (which implies `std`).
#[cfg(all(feature = "std", feature = "async"))]
#[cfg_attr(docsrs, doc(cfg(all(feature = "std", feature = "async"))))]
pub trait AsyncObserver {
    /// Performs output for this type.
    fn observe_async(&mut self) -> impl Future<Output = Result<Vec<Observation>>> + Send;
}

/// Adapter to use a synchronous [`Observer`] as an [`AsyncObserver`] by running
/// the blocking call on a thread pool (tokio).
#[cfg(all(feature = "std", feature = "async"))]
#[cfg_attr(docsrs, doc(cfg(feature = "async")))]
pub struct AsyncObserverAdapter<O> {
    inner: Arc<Mutex<Option<O>>>,
}

#[cfg(feature = "async")]
#[cfg_attr(docsrs, doc(cfg(feature = "async")))]
impl<O> AsyncObserverAdapter<O> {
    /// Creates a new value of this type.
    pub fn new(observer: O) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Some(observer))),
        }
    }
    /// Attempt to unwrap the inner observer without panicking.
    ///
    /// Returns `None` if another clone or in-flight task still holds the adapter.
    pub fn try_into_inner(self) -> Option<O> {
        Arc::try_unwrap(self.inner)
            .ok()
            .and_then(|mutex| mutex.into_inner().ok())
            .and_then(Option::from)
    }

    /// Unwrap the inner observer.
    ///
    /// # Panics
    ///
    /// Panics if another clone or in-flight task still holds the adapter.
    /// Prefer [`Self::try_into_inner`] when exclusive ownership is not guaranteed.
    pub fn into_inner(self) -> O {
        self.try_into_inner()
            .expect("AsyncObserverAdapter is still in use")
    }
}

#[cfg(feature = "async")]
#[cfg_attr(docsrs, doc(cfg(feature = "async")))]
impl<O: Observer + Send + 'static> AsyncObserver for AsyncObserverAdapter<O> {
    fn observe_async(&mut self) -> impl Future<Output = Result<Vec<Observation>>> + Send {
        let inner = Arc::clone(&self.inner);
        async move {
            tokio::task::spawn_blocking(move || {
                let mut guard = inner.lock().map_err(|_| {
                    OmegaError::ExecutionBlocked("observer adapter lock poisoned".into())
                })?;
                let observer = guard.as_mut().ok_or_else(|| {
                    OmegaError::ExecutionBlocked("AsyncObserverAdapter already consumed".into())
                })?;
                observer.observe()
            })
            .await
            .map_err(|e| OmegaError::Other(anyhow::anyhow!(e)))?
        }
    }
}

/// Blanket implementation: any sync `Observer` can be used as an `AsyncObserver`
/// by wrapping it in `AsyncObserverAdapter`.
#[cfg(feature = "async")]
#[cfg_attr(docsrs, doc(cfg(feature = "async")))]
impl<O: Observer + Send + 'static> From<O> for AsyncObserverAdapter<O> {
    fn from(observer: O) -> Self {
        Self::new(observer)
    }
}

/// Data structure representing multi modal observer.
pub struct MultiModalObserver {
    /// Step counter for this value.
    pub step_counter: u64,
}

impl MultiModalObserver {
    /// Creates a new value of this type.
    pub fn new() -> Self {
        Self { step_counter: 0 }
    }
}

impl Default for MultiModalObserver {
    fn default() -> Self {
        Self::new()
    }
}

impl Observer for MultiModalObserver {
    fn observe(&mut self) -> Result<Vec<Observation>> {
        self.step_counter += 1;
        Ok(vec![Observation {
            timestamp: crate::now_utc(),
            modality: Modality::Structured,
            content: serde_json::json!({
                "step": self.step_counter,
                "signal": "world_tick",
                "value": libm::sin(self.step_counter as f64 * 0.1)
            }),
            confidence: 0.95,
            source: "sim_sensor".into(),
        }])
    }
}

#[cfg(test)]
mod tests;
