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
use std::time::Duration;
use std::{
    net::SocketAddr,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
};
use tokio::time::Instant;
use tokio_rustls::rustls::{ClientConfig, client::Resumption};

type Lane = Client<HttpsConnector<HttpConnector>, Empty<Bytes>>;

#[derive(Default)]
struct Slot {
    active: usize,
    idle: Option<Instant>,
    client: Option<Arc<OnceLock<Lane>>>,
}

struct Usage {
    slots: Vec<Slot>,
    peak: usize,
}

struct Pool {
    connector: HttpsConnector<HttpConnector>,
    token: HeaderValue,
    streams: usize,
    usage: Mutex<Usage>,
}

struct Lease<'a> {
    pool: &'a Pool,
    index: usize,
    client: Arc<OnceLock<Lane>>,
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let mut usage = self.pool.usage.lock().unwrap();
        let slot = &mut usage.slots[self.index];
        slot.active -= 1;
        if slot.active == 0 {
            slot.idle = Some(Instant::now());
        }
    }
}

impl Pool {
    fn reserve(&self) -> Option<Lease<'_>> {
        let mut usage = self.usage.lock().unwrap();
        let (index, slot) = usage
            .slots
            .iter_mut()
            .enumerate()
            .find(|(_, s)| s.active < self.streams)?;
        slot.active += 1;
        slot.idle = None;
        let client = slot.client.get_or_insert_with(Default::default).clone();
        let active = slot.active;
        usage.peak = usage.peak.max(active);
        Some(Lease {
            pool: self,
            index,
            client,
        })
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
                    usage: Mutex::new(Usage {
                        slots: (0..limit).map(|_| Slot::default()).collect(),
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
        let client = lease.client.get_or_init(|| {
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

    // The load driver sweeps once per second. Never drop Hyper clients under the lock.
    pub fn evict(&self, age: Duration) -> usize {
        let now = Instant::now();
        let mut retired = Vec::new();
        for pool in &self.pools {
            let mut usage = pool.usage.lock().unwrap();
            for slot in &mut usage.slots {
                if slot.active == 0
                    && slot
                        .idle
                        .is_some_and(|at| now.saturating_duration_since(at) >= age)
                {
                    slot.idle = None;
                    retired.push(slot.client.take().unwrap());
                }
            }
        }
        retired.len()
    }

    pub fn report(&self) {
        for (tenant, pool) in self.pools.iter().enumerate() {
            let usage = pool.usage.lock().unwrap();
            let used = usage.slots.iter().filter(|s| s.client.is_some()).count();
            let limit = usage.slots.len();
            assert!(usage.slots.iter().all(|s| s.active == 0));
            assert!(usage.peak <= pool.streams);
            let peak = usage.peak;
            drop(usage);
            println!("pool,{tenant},{},{},{used},{peak}", pool.streams, limit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn eviction_only_after_last_release_and_full_idle_period() {
        let config = ClientConfig::builder_with_provider(Arc::new(
            tokio_rustls::rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(tokio_rustls::rustls::RootCertStore::empty())
        .with_no_client_auth();
        let pools = Pools::new("127.0.0.1:1".parse().unwrap(), &config, 2, 2);
        let pool = &pools.pools[0];
        let first = pool.reserve().unwrap();
        let second = pool.reserve().unwrap();
        let age = Duration::from_secs(2);
        drop(first);
        tokio::time::advance(age).await;
        assert_eq!(pools.evict(age), 0);
        drop(second);
        tokio::time::advance(age / 2).await;
        assert_eq!(pools.evict(age), 0);
        let reused = pool.reserve().unwrap();
        tokio::time::advance(age).await;
        assert_eq!(pools.evict(age), 0);
        drop(reused);
        tokio::time::advance(age).await;
        assert_eq!(pools.evict(age), 1);
        assert_eq!(pools.evict(age), 0);
    }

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
