//! One HTTP/1.1 transport for both sides of the TLS comparison.
use axum::body::Bytes;
use http_body_util::{BodyExt, Empty, Full};
use hyper::{Request, Response, body::Incoming, server::conn::http1, service::service_fn};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::{TokioExecutor, TokioIo},
};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::{convert::Infallible, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::Barrier, task::JoinHandle, task::JoinSet};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        self, RootCertStore, ServerConfig,
        pki_types::{CertificateDer, PrivatePkcs8KeyDer},
    },
};

#[derive(Clone)]
pub enum Transport {
    Original(SocketAddr, reqwest::Client),
    Profile(
        SocketAddr,
        bool,
        Client<HttpsConnector<HttpConnector>, Empty<Bytes>>,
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
    ) -> (Self, JoinHandle<()>, Arc<AtomicUsize>) {
        assert!(!prime || tls == Some(true));
        let connections = Arc::new(AtomicUsize::new(0));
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
            let server = ServerConfig::builder_with_provider(Arc::new(
                rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key.into())
            .unwrap();
            TlsAcceptor::from(Arc::new(server))
        });
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
        let connector = HttpsConnectorBuilder::new()
            .with_tls_config(config)
            .https_or_http()
            .enable_http1()
            .build();
        let client = Client::builder(TokioExecutor::new())
            .pool_max_idle_per_host(slots)
            .retry_canceled_requests(false)
            .build(connector);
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
                        if let Ok(Ok(io)) =
                            tokio::time::timeout(Duration::from_secs(2), tls.accept(stream)).await
                        {
                            count.fetch_add(1, Relaxed);
                            let service = service_fn(|request: Request<Incoming>| {
                                let gate = gate.clone();
                                async move {
                                    if prime && request.uri().path() == "/prime" {
                                        // Hold each HTTP/1.1 connection until all slots are occupied.
                                        gate.wait().await;
                                        return Ok(Response::new(Full::new(Bytes::new())));
                                    }
                                    respond(request).await
                                }
                            });
                            let _ = http1::Builder::new()
                                .serve_connection(TokioIo::new(io), service)
                                .await;
                        }
                    } else {
                        count.fetch_add(1, Relaxed);
                        let _ = http1::Builder::new()
                            .serve_connection(TokioIo::new(stream), service_fn(respond))
                            .await;
                    }
                });
            }
        });
        let transport = Self::Profile(addr, tls, client);
        // Refuse a broken fixture before counting load.
        assert_eq!(
            transport.get(0, 1).await.unwrap(),
            (200, Bytes::from(vec![0; 256]))
        );
        if prime {
            let start = std::time::Instant::now();
            tokio::time::timeout(Duration::from_secs(30), transport.prime(slots))
                .await
                .expect("HTTPS prewarm timed out");
            assert!(connections.load(Relaxed) >= slots);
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

    pub async fn get(&self, id: usize, ms: u64) -> Result<(u16, Bytes), ()> {
        match self {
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
        let (transport, server, count) = Transport::start(2, Some(tls), prime).await;
        let initial = count.load(Relaxed);
        assert_eq!(initial, if prime { 2 } else { 1 });
        let (code, body) = transport.get(42, 1).await.unwrap();
        assert_eq!(code, 200);
        assert_eq!(&body[..4], 42u32.to_le_bytes());
        assert_eq!(transport.get(1, 0).await.unwrap(), (503, Bytes::new()));
        assert_eq!(count.load(Relaxed), initial);
        server.abort();
    }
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
