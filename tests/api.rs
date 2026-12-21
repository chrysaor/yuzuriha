use std::{error::Error, future::ready, io};
use tokio::{
    sync::Semaphore,
    time::{Duration, Instant},
};
use yuzuriha::{AdaptivePool, AdmissionError, ConfigError, Failure, Pool, Rejected, Tenant};

fn policy() -> Tenant {
    Tenant {
        base: 1,
        max: 2,
        weight: 1,
        queue: 0,
        routes: vec![2, 0],
    }
}
#[test]
fn invalid_configuration_reports_the_offending_limit_or_tenant() {
    for limit in [0, Semaphore::MAX_PERMITS + 1] {
        assert_eq!(Pool::try_new(limit).unwrap_err().0, limit);
        assert_eq!(Pool::new(1).try_lane(limit).unwrap_err().0, limit);
    }
    assert!(Pool::try_new(Semaphore::MAX_PERMITS).is_ok());
    for cfg in [
        Tenant {
            routes: vec![1],
            ..policy()
        },
        Tenant {
            weight: 0,
            ..policy()
        },
        Tenant { max: 3, ..policy() },
        Tenant {
            base: 3,
            ..policy()
        },
    ] {
        assert_eq!(
            AdaptivePool::new(2, vec![2, 2], vec![policy(), cfg]).err(),
            Some(ConfigError::InvalidTenant(1))
        );
    }
    assert_eq!(
        AdaptivePool::new(2, vec![0, 2], vec![policy()]).err(),
        Some(ConfigError::EmptyOrZero)
    );
    assert_eq!(
        AdaptivePool::new(2, vec![2, 2], vec![policy(); 3]).err(),
        Some(ConfigError::OvercommittedBases)
    );
}

#[tokio::test(start_paused = true)]
async fn rejection_precedence_and_rollback() {
    let now = Instant::now();
    let at = now + Duration::from_secs(1);
    let op = || ready(Ok::<_, ()>(()));
    let p = Pool::new(1);
    let l = p.lane(1);
    let other = p.lane(1);
    let first = l.try_start(at, op).unwrap();
    assert_eq!(l.try_start(now, op).err(), Some(Rejected::Expired));
    assert_eq!(l.try_start(at, op).err(), Some(Rejected::LaneFull));
    assert_eq!(other.try_start(at, op).err(), Some(Rejected::PoolFull));
    assert_eq!(other.available(), 1);
    drop(first);
    let p = AdaptivePool::new(2, vec![1, 1], vec![policy()]).unwrap();
    let initial = p.snapshot();
    let first = p.try_start(0, 0, at, op).unwrap();
    for (t, u, deadline, error) in [
        (4, 0, now, AdmissionError::Expired),
        (4, 0, at, AdmissionError::UnknownRoute),
        (0, 2, at, AdmissionError::UnknownRoute),
        (0, 1, at, AdmissionError::Disabled),
        (0, 0, at, AdmissionError::QueueFull),
    ] {
        assert_eq!(p.try_start(t, u, deadline, op).err(), Some(error));
    }
    drop(first);
    assert_eq!(p.snapshot(), initial);
}

#[tokio::test(start_paused = true)]
async fn caller_owns_work_independently_of_pool_handles() -> Result<(), Box<dyn Error>> {
    let at = Instant::now() + Duration::from_secs(1);
    let data = String::from("borrowed");
    let lane = Pool::try_new(1)?.try_lane(1)?;
    let p = AdaptivePool::new(2, vec![1, 1], vec![policy()])?;
    let borrow = || ready(Ok::<_, io::Error>(data.as_str()));
    assert_eq!(lane.try_start(at, borrow)?.await?, "borrowed");
    assert_eq!(p.try_start(0, 0, at, borrow)?.await?, "borrowed");
    let op = || ready(Err::<(), _>(io::Error::from(io::ErrorKind::TimedOut)));
    let fixed = lane.try_start(at, op)?;
    let adaptive = p.try_start(0, 0, at, op)?;
    drop((lane, p));
    for handle in [tokio::spawn(fixed), tokio::spawn(adaptive)] {
        let err = handle.await?.unwrap_err();
        assert!(matches!(&err,Failure::Upstream(e) if e.kind()==io::ErrorKind::TimedOut));
        assert!(err.source().unwrap().is::<io::Error>());
    }
    Ok(())
}
