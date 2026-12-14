use std::future::Future;

pub struct Runtime {
    inner: tokio::runtime::Runtime,
}

impl Default for Runtime {
    fn default() -> Self {
        Self::new()
    }
}

impl Runtime {
    pub fn new() -> Self {
        let inner = tokio::runtime::Builder::new_multi_thread()
            // A desktop database tool is I/O-bound: queries wait on the server, not on CPU.
            // The default worker count (one per core — 16 threads on a 16-core machine) buys
            // nothing there and costs each worker a thread plus its stack; four workers already
            // keep a handful of concurrent queries and refreshes moving.
            .worker_threads(4)
            .enable_all()
            .build()
            .expect("failed to start the tokio runtime");
        Self { inner }
    }

    pub fn spawn<F>(&self, future: F) -> tokio::task::JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.inner.handle().spawn(future)
    }

    /// Run a blocking task (file I/O, spreadsheet parsing) on tokio's blocking pool, so it never
    /// stalls the async workers.
    pub fn spawn_blocking<F, R>(&self, function: F) -> tokio::task::JoinHandle<R>
    where
        F: FnOnce() -> R + Send + 'static,
        R: Send + 'static,
    {
        self.inner.handle().spawn_blocking(function)
    }
}
