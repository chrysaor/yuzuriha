//! Common loopback fixture for the plain HTTP and reviewed V8 checks.
use axum::{Router, extract::Path, routing::get};
use tokio::{
    net::TcpListener,
    time::{Duration, sleep},
};
pub(super) const WARM: usize = 4;
pub(super) const LIMIT: Duration = Duration::from_secs(2);
pub(super) async fn reply(Path((id, ms)): Path<(u32, u64)>) -> (axum::http::StatusCode, Vec<u8>) {
    if ms == 0 {
        return (axum::http::StatusCode::SERVICE_UNAVAILABLE, Vec::new());
    }
    sleep(Duration::from_millis(ms.min(3000))).await;
    let mut body = vec![0; 256];
    body[..4].copy_from_slice(&id.to_le_bytes());
    (axum::http::StatusCode::OK, body)
}

pub(super) fn p99(values: &mut [u64]) -> u64 {
    if values.is_empty() {
        return 0;
    }
    values.sort_unstable();
    values[(values.len() * 99).div_ceil(100) - 1]
}

pub(super) async fn fixture(
    slots: usize,
) -> (
    std::net::SocketAddr,
    tokio::task::JoinHandle<()>,
    reqwest::Client,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, Router::new().route("/{id}/{ms}", get(reply)))
            .await
            .unwrap();
    });
    let client = reqwest::Client::builder()
        .http1_only()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .pool_max_idle_per_host(slots)
        .build()
        .unwrap();
    (addr, server, client)
}
