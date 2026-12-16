//! Shell-agnostic async runtime helpers backed by Tokio.
//!
//! When called inside an existing Tokio runtime (such as Tauri's async runtime,
//! `#[tokio::test]`, or a future GPUI Tokio bridge), tasks spawn onto that
//! runtime handle. When called from a synchronous thread or unit test without
//! an active runtime, a shared multi-threaded Tokio runtime is initialized on
//! demand so callers never depend on `tauri::async_runtime`.

use std::future::Future;
use std::sync::OnceLock;

static FALLBACK_RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

pub fn handle() -> tokio::runtime::Handle {
    tokio::runtime::Handle::try_current().unwrap_or_else(|_| {
        FALLBACK_RUNTIME
            .get_or_init(|| {
                tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                    .expect("skarn-runtime tokio runtime")
            })
            .handle()
            .clone()
    })
}

pub fn spawn<F>(future: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    handle().spawn(future)
}

pub fn spawn_blocking<F, R>(f: F) -> tokio::task::JoinHandle<R>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    handle().spawn_blocking(f)
}

pub fn block_on<F: Future>(future: F) -> F::Output {
    handle().block_on(future)
}
