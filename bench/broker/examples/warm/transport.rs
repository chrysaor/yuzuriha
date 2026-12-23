//! Loopback HTTP/1.1 and verified TLS with optional HTTP/2 multiplexing.
use super::pools::{self, Pools};
use axum::body::Bytes;
use http_body_util::{BodyExt, Empty, Full};
use hyper::{
    Request, Response,
    body::Incoming,
    server::conn::{http1, http2},
    service::service_fn,
};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::{TokioExecutor, TokioIo},
};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::{convert::Infallible, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::Barrier, task::JoinHandle, task::JoinSet};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        self, RootCertStore, ServerConfig,
        pki_types::{CertificateDer, PrivatePkcs8KeyDer},
    },
};

#[derive(Default)]
pub struct Connections {
    pub opened: AtomicUsize,
    pub denied: AtomicUsize,
    pub cut: AtomicBool,
    pub closed: AtomicUsize,

    handshake_ns: AtomicU64,
    failed: AtomicUsize,
    first: AtomicUsize,
    reused: AtomicUsize,
    slow: AtomicUsize,
    cancelled: AtomicUsize,
    #[cfg(test)]
    received: tokio::sync::Notify,
    #[cfg(test)]
    dropped: tokio::sync::Notify,
}

impl Connections {
    pub fn sample(&self, second: usize) {
        println!(
            "tls,{second},{},{},{},{},{},{},{}",
            self.opened.load(Relaxed),
            self.handshake_ns.load(Relaxed),
            self.failed.load(Relaxed),
            self.first.load(Relaxed),
            self.reused.load(Relaxed),
            self.slow.load(Relaxed),
            self.cancelled.load(Relaxed)
        );
    }
}

// Only the fixture's three-second responses outlast the two-second deadline.
struct Slow(Option<Arc<Connections>>);

impl Drop for Slow {
    fn drop(&mut self) {
        if let Some(stats) = &self.0 {
            stats.cancelled.fetch_add(1, Relaxed);
            #[cfg(test)]
            stats.dropped.notify_one();
        }
    }
}

#[derive(Clone, Copy)]
pub enum H2 {
    Off,
    Shared,
    Isolated(usize),
    Delayed { cut: bool },
}

impl H2 {
    pub fn enabled(self) -> bool {
        !matches!(self, Self::Off)
    }
}

#[derive(Clone)]
pub enum Transport {
    Isolated(Arc<Pools>),
    Original(SocketAddr, reqwest::Client),
    Profile(
        SocketAddr,
        bool,
        Arc<Client<HttpsConnector<HttpConnector>, Empty<Bytes>>>,
    ),
}

async fn respond(request: Request<Incoming>) -> Result<Response<Full<Bytes>>, Infallible> {
    let (id, ms) = request.uri().path()[1..].split_once('/').unwrap();
    let (status, bytes) = super::http::reply(axum::extract::Path((
        id.parse().unwrap(),
        ms.parse().unwrap(),
    )))
    .await;
    Ok(Response::builder()
        .status(status)
        .body(Full::new(bytes.into()))
        .unwrap())
}

impl Transport {
    pub async fn start(
        slots: usize,
        tls: Option<bool>,
        prime: bool,
        protocol: H2,
        tenants: usize,
    ) -> (Self, JoinHandle<()>, Arc<Connections>) {
        let h2 = protocol.enabled();
        let streams = match protocol {
            H2::Isolated(limit) => limit,
            H2::Delayed { .. } => 100,
            _ => slots,
        };
        assert!(!h2 || (tls == Some(true) && !prime));
        assert!(!prime || tls == Some(true));
        let connections = Arc::new(Connections::default());
        let Some(tls) = tls else {
            let (addr, handle, client) = super::fixture(slots).await;
            return (Self::Original(addr, client), handle, connections);
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut roots = RootCertStore::empty();
        let acceptor = tls.then(|| {
            roots
                .add(CertificateDer::from(std::fs::read("ca.der").unwrap()))
                .unwrap();
            let cert = CertificateDer::from(std::fs::read("server.der").unwrap());
            let key = PrivatePkcs8KeyDer::from(std::fs::read("key.der").unwrap());
            let mut server = ServerConfig::builder_with_provider(Arc::new(
                rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key.into())
            .unwrap();
            if h2 {
                server.alpn_protocols = vec![b"h2".to_vec()];
            }
            TlsAcceptor::from(Arc::new(server))
        });
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
        let delayed = matches!(protocol, H2::Delayed { .. });
        let isolated = delayed || matches!(protocol, H2::Isolated(_));
        let transport = if isolated {
            Self::Isolated(Arc::new(Pools::new(addr, &config, tenants, streams)))
        } else {
            let connector = HttpsConnectorBuilder::new()
                .with_tls_config(config)
                .https_or_http();
            let connector = if h2 {
                connector.enable_http2().build()
            } else {
                connector.enable_http1().build()
            };
            let client = Client::builder(TokioExecutor::new())
                .http2_only(h2)
                .pool_max_idle_per_host(slots)
                .retry_canceled_requests(false)
                .build(connector);
            Self::Profile(addr, tls, Arc::new(client))
        };
        let count = connections.clone();
        let gate = Arc::new(Barrier::new(slots));
        let handle = tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                stream.set_nodelay(true).unwrap();
                let acceptor = acceptor.clone();
                let count = count.clone();
                let gate = gate.clone();
                tokio::spawn(async move {
                    if let Some(tls) = acceptor {
                        let started = std::time::Instant::now();
                        let Ok(Ok(io)) =
                            tokio::time::timeout(Duration::from_secs(2), tls.accept(stream)).await
                        else {
                            count.failed.fetch_add(1, Relaxed);
                            return;
                        };
                        if h2 && io.get_ref().1.alpn_protocol() != Some(b"h2") {
                            count.failed.fetch_add(1, Relaxed);
                            return;
                        }
                        count
                            .handshake_ns
                            .fetch_add(started.elapsed().as_nanos() as u64, Relaxed);
                        count.opened.fetch_add(1, Relaxed);
                        let used = AtomicBool::new(false);
                        let owner = AtomicUsize::new(usize::MAX);
                        let lifecycle = count.clone();
                        let close = Arc::new(tokio::sync::Notify::new());
                        let signal = close.clone();
                        let service = service_fn(move |request: Request<Incoming>| {
                            let gate = gate.clone();
                            if used.swap(true, Relaxed) {
                                count.reused.fetch_add(1, Relaxed);
                            } else {
                                count.first.fetch_add(1, Relaxed);
                            }
                            let denied = isolated && !pools::authorized(&request, tenants, &owner);
                            if denied {
                                count.denied.fetch_add(1, Relaxed);
                            }
                            let delay = if delayed && !denied {
                                let id = request.uri().path()[1..]
                                    .split_once('/')
                                    .unwrap()
                                    .0
                                    .parse::<usize>()
                                    .unwrap();
                                // Drop exactly one busy peer connection at the first eligible request.
                                if matches!(protocol, H2::Delayed { cut: true })
                                    && owner.load(Relaxed) == 1
                                    && id >= (super::WARM + 20) * super::soak::RATE
                                    && !count.cut.swap(true, Relaxed)
                                {
                                    signal.notify_one();
                                }
                                Some(Duration::from_millis(10 + ((id * 17) % 21) as u64))
                            } else {
                                None
                            };
                            let mut slow =
                                Slow(request.uri().path().ends_with("/3000").then(|| {
                                    count.slow.fetch_add(1, Relaxed);
                                    #[cfg(test)]
                                    count.received.notify_one();
                                    count.clone()
                                }));
                            async move {
                                if denied {
                                    return Ok(Response::builder()
                                        .status(403)
                                        .body(Full::new(Bytes::new()))
                                        .unwrap());
                                }
                                if prime && request.uri().path() == "/prime" {
                                    gate.wait().await;
                                    return Ok(Response::new(Full::new(Bytes::new())));
                                }
                                if let Some(delay) = delay {
                                    tokio::time::sleep(delay).await;
                                }
                                let response = respond(request).await;
                                slow.0 = None;
                                drop(slow);
                                response
                            }
                        });
                        if h2 {
                            let connection = http2::Builder::new(TokioExecutor::new())
                                .max_concurrent_streams(streams as u32)
                                .serve_connection(TokioIo::new(io), service);
                            if matches!(protocol, H2::Delayed { cut: true }) {
                                tokio::select! {
                                    _ = close.notified() => {},
                                    _ = connection => {},
                                }
                            } else {
                                let _ = connection.await;
                            }
                            lifecycle.closed.fetch_add(1, Relaxed);
                        } else {
                            let _ = http1::Builder::new()
                                .serve_connection(TokioIo::new(io), service)
                                .await;
                        }
                    } else {
                        count.opened.fetch_add(1, Relaxed);
                        let _ = http1::Builder::new()
                            .serve_connection(TokioIo::new(stream), service_fn(respond))
                            .await;
                    }
                });
            }
        });
        // Refuse a broken fixture before counting load.
        assert_eq!(
            transport.get(0, 0, 1).await.unwrap(),
            (200, Bytes::from(vec![0; 256]))
        );
        if prime {
            let start = std::time::Instant::now();
            tokio::time::timeout(Duration::from_secs(30), transport.prime(slots))
                .await
                .expect("HTTPS prewarm timed out");
            assert!(connections.opened.load(Relaxed) >= slots);
            println!("prime,{slots},{}", start.elapsed().as_millis());
        }
        (transport, handle, connections)
    }

    async fn prime(&self, slots: usize) {
        let Self::Profile(addr, true, client) = self else {
            unreachable!()
        };
        let mut jobs = JoinSet::new();
        for i in 0..slots {
            if i > 0 && i % 128 == 0 {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let response = client.get(format!("https://{addr}/prime").parse().unwrap());
            jobs.spawn(async move {
                let response = response.await.unwrap();
                assert_eq!(response.status(), 200);
                assert!(
                    response
                        .into_body()
                        .collect()
                        .await
                        .unwrap()
                        .to_bytes()
                        .is_empty()
                );
            });
        }
        while let Some(job) = jobs.join_next().await {
            job.unwrap();
        }
    }

    pub async fn get(&self, tenant: usize, id: usize, ms: u64) -> Result<(u16, Bytes), ()> {
        match self {
            Self::Isolated(pools) => pools.get(tenant, id, ms).await,
            Self::Original(addr, client) => {
                let response = client
                    .get(format!("http://{addr}/{id}/{ms}"))
                    .send()
                    .await
                    .map_err(|_| ())?;
                Ok((
                    response.status().as_u16(),
                    response.bytes().await.map_err(|_| ())?,
                ))
            }
            Self::Profile(addr, tls, client) => {
                let scheme = if *tls { "https" } else { "http" };
                let response = client
                    .get(format!("{scheme}://{addr}/{id}/{ms}").parse().unwrap())
                    .await
                    .map_err(|_| ())?;
                Ok((
                    response.status().as_u16(),
                    response
                        .into_body()
                        .collect()
                        .await
                        .map_err(|_| ())?
                        .to_bytes(),
                ))
            }
        }
    }
}

#[tokio::test]
#[ignore = "requires ephemeral loopback certificates and a local listener"]
async fn verified_transport() {
    for (tls, prime) in [(false, false), (true, false), (true, true)] {
        let (transport, server, count) = Transport::start(2, Some(tls), prime, H2::Off, 2).await;
        let initial = count.opened.load(Relaxed);
        assert_eq!(initial, if prime { 2 } else { 1 });
        let (code, body) = transport.get(0, 42, 1).await.unwrap();
        assert_eq!(code, 200);
        assert_eq!(&body[..4], 42u32.to_le_bytes());
        assert_eq!(transport.get(0, 1, 0).await.unwrap(), (503, Bytes::new()));
        assert_eq!(count.opened.load(Relaxed), initial);
        server.abort();
    }
}

#[tokio::test]
#[ignore = "requires ephemeral loopback certificates and a local listener"]
async fn verified_transport_h2_cancellation_reuses_connection() {
    let (transport, server, count) = Transport::start(2, Some(true), false, H2::Shared, 2).await;
    tokio::time::timeout(Duration::from_secs(2), async {
        let slow = tokio::spawn({
            let client = transport.clone();
            async move { client.get(0, 1, 3000).await }
        });
        count.received.notified().await;
        // The other stream must progress before cancelling the slow request.
        assert_eq!(transport.get(0, 2, 0).await.unwrap(), (503, Bytes::new()));
        slow.abort();
        assert!(slow.await.unwrap_err().is_cancelled());
        count.dropped.notified().await;
        let (status, body) = transport.get(0, 42, 1).await.unwrap();
        assert_eq!(status, 200);
        assert_eq!(&body[..4], 42u32.to_le_bytes());
        assert_eq!(count.opened.load(Relaxed), 1);
        assert_eq!(count.first.load(Relaxed), 1);
        assert_eq!(count.reused.load(Relaxed), 3);
        assert_eq!(count.cancelled.load(Relaxed), 1);
    })
    .await
    .unwrap();
    server.abort();
}

#[tokio::test]
#[ignore = "requires ephemeral loopback certificates and a local listener"]
async fn verified_transport_isolated_growth_and_release() {
    let (transport, server, count) =
        Transport::start(2, Some(true), false, H2::Isolated(1), 2).await;
    tokio::time::timeout(Duration::from_secs(2), async {
        assert_eq!(count.opened.load(Relaxed), 1);
        let slow = tokio::spawn({
            let client = transport.clone();
            async move { client.get(0, 1, 3000).await }
        });
        count.received.notified().await;
        assert_eq!(transport.get(0, 2, 1).await.unwrap().0, 200);
        assert_eq!(count.opened.load(Relaxed), 2);
        assert_eq!(transport.get(1, 3, 1).await.unwrap().0, 200);
        assert_eq!(count.opened.load(Relaxed), 3);
        slow.abort();
        assert!(slow.await.unwrap_err().is_cancelled());
        count.dropped.notified().await;
        assert_eq!(transport.get(0, 4, 1).await.unwrap().0, 200);
        assert_eq!(count.opened.load(Relaxed), 3);
        assert_eq!(count.denied.load(Relaxed), 0);
        assert_eq!(transport.get(1, 4, 1).await.unwrap().0, 403);
        assert_eq!(count.denied.load(Relaxed), 1);
        let Transport::Isolated(pools) = &transport else {
            unreachable!()
        };
        pools.report();
    })
    .await
    .unwrap();
    server.abort();
}

// Read the limits actually exposed to the isolated benchmark process.
pub fn counters(stage: &str, mb: u64) {
    fn read(file: &str) -> String {
        std::fs::read_to_string(format!("/sys/fs/cgroup/{file}")).unwrap()
    }
    fn number(file: &str) -> u64 {
        read(file).trim().parse().unwrap()
    }
    fn field(file: &str, name: &str) -> u64 {
        read(file)
            .lines()
            .find_map(|line| {
                let (key, value) = line.split_once(' ')?;
                (key == name).then(|| value.parse().unwrap())
            })
            .unwrap()
    }
    assert_eq!(number("memory.max"), mb * 1024 * 1024);
    assert_eq!(number("memory.swap.max"), 0);
    let cpu = read("cpu.max");
    let (quota, period) = cpu.trim().split_once(' ').unwrap();
    assert_eq!(
        quota.parse::<u64>().unwrap(),
        4 * period.parse::<u64>().unwrap()
    );
    let oom = field("memory.events", "oom_kill");
    println!(
        "cgroup,{stage},{mb},{},{},{},{},{},{oom}",
        field("cpu.stat", "usage_usec"),
        field("cpu.stat", "throttled_usec"),
        number("memory.current"),
        number("memory.peak"),
        field("memory.events", "max")
    );
    assert_eq!(oom, 0);
}

#[tokio::test]
#[ignore = "requires ephemeral loopback certificates, Node and a local listener"]
async fn verified_transport_live_settings_and_disconnect() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    let mut peer = Command::new("node")
        .args(["--input-type=module", "-e", include_str!("settings.mjs")])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut port = String::new();
    BufReader::new(peer.stdout.take().unwrap())
        .read_line(&mut port)
        .unwrap();
    let addr = SocketAddr::from(([127, 0, 0, 1], port.trim().parse::<u16>().unwrap()));
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from(std::fs::read("ca.der").unwrap()))
        .unwrap();
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    let pools = Pools::new(addr, &config, 2, 2);
    let result = tokio::time::timeout(Duration::from_secs(5), async {
        assert_eq!(pools.get(0, 0, 1).await.unwrap().1, "lowered");
        let (a, b) = tokio::join!(pools.get(0, 1, 1), pools.get(0, 2, 1));
        assert_eq!(a.unwrap().1, "pair");
        assert_eq!(b.unwrap().1, "pair");
        assert!(pools.get(0, 4, 1).await.is_err());
        assert_eq!(pools.get(0, 5, 1).await.unwrap().1, "recovered");
        pools.report();
    })
    .await;
    drop(pools);
    let _ = peer.kill();
    peer.wait().unwrap();
    result.unwrap();
}
