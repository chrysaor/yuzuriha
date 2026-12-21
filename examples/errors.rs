//! Keep startup, overload and transport failures separate.
use std::{error::Error, io};
use tokio::time::{Duration, Instant};
use yuzuriha::{Failure, Pool, Rejected};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let lane = Pool::try_new(8)?.try_lane(2)?;
    let deadline = Instant::now() + Duration::from_secs(1);
    let call = match lane.try_start(deadline, || async {
        Err::<(), _>(io::Error::from(io::ErrorKind::ConnectionRefused))
    }) {
        Ok(job) => job,
        Err(Rejected::Expired) => return Ok(()),
        Err(Rejected::LaneFull | Rejected::PoolFull) => {
            eprintln!("overloaded");
            return Ok(());
        }
    };
    match call.await {
        Ok(()) => println!("complete"),
        Err(Failure::Deadline) => eprintln!("deadline elapsed"),
        Err(Failure::Upstream(error)) => eprintln!("transport error {:?}", error.kind()),
    }
    Ok(())
}
