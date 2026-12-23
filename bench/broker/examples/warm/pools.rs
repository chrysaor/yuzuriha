//! Bounded, tenant-local HTTP/2 client groups for the loopback fixture.
use super::soak::{capacity, profile};
use axum::body::Bytes;
use http_body_util::{BodyExt, Empty};
use hyper::{
    Request,
    header::{AUTHORIZATION, HeaderValue},
};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};
use std::{
    net::SocketAddr,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
};
use tokio_rustls::rustls::{ClientConfig, client::Resumption};

type Lane = Client<HttpsConnector<HttpConnector>, Empty<Bytes>>;

struct Usage {
    active: Vec<usize>,
    peak: usize,
}

struct Pool {
    connector: HttpsConnector<HttpConnector>,
    token: HeaderValue,
    streams: usize,
    clients: Vec<OnceLock<Lane>>,
    usage: Mutex<Usage>,
}

struct Lease<'a> {
    pool: &'a Pool,
    index: usize,
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        self.pool.usage.lock().unwrap().active[self.index] -= 1;
    }
}

impl Pool {
    fn reserve(&self) -> Option<Lease<'_>> {
        let mut usage = self.usage.lock().unwrap();
        let index = usage.active.iter().position(|&n| n < self.streams)?;
        usage.active[index] += 1;
        usage.peak = usage.peak.max(usage.active[index]);
        Some(Lease { pool: self, index })
    }
}

fn token(tenant: usize) -> HeaderValue {
    let mut value = HeaderValue::from_str(&format!("Bearer fixture-{tenant}")).unwrap();
    value.set_sensitive(true);
    value
}

// The server derives the expected identity independently from the trace ID.
// Bind each connection to the first valid tenant, even for concurrent streams.
pub fn authorized<B>(request: &Request<B>, tenants: usize, owner: &AtomicUsize) -> bool {
    let Some(id) = request
        .uri()
        .path()
        .strip_prefix('/')
        .and_then(|p| p.split_once('/'))
        .and_then(|(id, _)| id.parse::<u32>().ok())
    else {
        return false;
    };
    let tenant = profile(id as usize, tenants).0;
    if request.headers().get(AUTHORIZATION) != Some(&token(tenant)) {
        return false;
    }
    match owner.compare_exchange(usize::MAX, tenant, Relaxed, Relaxed) {
        Ok(_) => true,
        Err(bound) => bound == tenant,
    }
}

pub struct Pools {
    addr: SocketAddr,
    pools: Vec<Pool>,
}

impl Pools {
    pub fn new(addr: SocketAddr, config: &ClientConfig, tenants: usize, streams: usize) -> Self {
        let pools = (0..tenants)
            .map(|tenant| {
                let mut config = config.clone();
                // Cloning a config alone would share the TLS session cache.
                config.resumption = Resumption::in_memory_sessions(1);
                let connector = HttpsConnectorBuilder::new()
                    .with_tls_config(config)
                    .https_only()
                    .enable_http2()
                    .build();
                let limit = capacity(tenant, tenants).div_ceil(streams);
                Pool {
                    connector,
                    token: token(tenant),
                    streams,
                    clients: (0..limit).map(|_| OnceLock::new()).collect(),
                    usage: Mutex::new(Usage {
                        active: vec![0; limit],
                        peak: 0,
                    }),
                }
            })
            .collect();
        Self { addr, pools }
    }

    pub async fn get(&self, tenant: usize, id: usize, ms: u64) -> Result<(u16, Bytes), ()> {
        let pool = &self.pools[tenant];
        let lease = pool
            .reserve()
            .expect("scheduler exceeded tenant stream budget");
        let client = pool.clients[lease.index].get_or_init(|| {
            Client::builder(TokioExecutor::new())
                .http2_only(true)
                .retry_canceled_requests(false)
                .build(pool.connector.clone())
        });
        let request = Request::get(format!("https://{}/{id}/{ms}", self.addr))
            .header(AUTHORIZATION, pool.token.clone())
            .body(Empty::new())
            .unwrap();
        let response = client.request(request).await.map_err(|_| ())?;
        let status = response.status().as_u16();
        let body = response
            .into_body()
            .collect()
            .await
            .map_err(|_| ())?
            .to_bytes();
        drop(lease);
        Ok((status, body))
    }

    pub fn report(&self) {
        for (tenant, pool) in self.pools.iter().enumerate() {
            let used = pool.clients.iter().filter(|c| c.get().is_some()).count();
            let usage = pool.usage.lock().unwrap();
            assert!(usage.active.iter().all(|&n| n == 0));
            assert!(usage.peak <= pool.streams);
            let peak = usage.peak;
            drop(usage);
            println!(
                "pool,{tenant},{},{},{used},{peak}",
                pool.streams,
                pool.clients.len()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_missing_wrong_and_cross_tenant_credentials() {
        let owner = AtomicUsize::new(usize::MAX);
        let request = |id, t| {
            Request::get(format!("/{id}/500"))
                .header(AUTHORIZATION, token(t))
                .body(())
                .unwrap()
        };
        assert!(!authorized(
            &Request::get("/0/500").body(()).unwrap(),
            2,
            &owner
        ));
        assert!(!authorized(&request(0, 1), 2, &owner));
        assert!(authorized(&request(0, 0), 2, &owner));
        assert!(!authorized(&request(3, 1), 2, &owner));
        assert!(authorized(&request(1, 0), 2, &owner));
    }
}
