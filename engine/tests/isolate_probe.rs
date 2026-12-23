#![cfg(feature = "isolate-probe")]

use std::time::{Duration, Instant};
use yuzuriha_engine::{Error, isolate_probe::Batch};

#[test]
fn one_owner_consumes_fresh_slots_and_retires_failed_batches() {
    let deadline = || Instant::now() + Duration::from_secs(5);
    for prefill in [false, true] {
        let mut batch = Batch::new(prefill).unwrap();
        for input in [0, 1, 42, (1 << 52) - 1, 21] {
            assert_eq!(batch.turn(input, deadline()).unwrap().0, input * 2);
        }
        assert_eq!(batch.turn(0, Instant::now()), Err(Error::Deadline));
        assert_eq!(batch.turn(0, deadline()), Err(Error::Worker));
    }
    let mut invalid = Batch::new(true).unwrap();
    assert_eq!(invalid.turn(1 << 52, deadline()), Err(Error::InvalidInput));
    assert_eq!(invalid.turn(1, deadline()), Err(Error::Worker));
    // Cancel a whole batch before dispatch and then create a new one.
    drop(Batch::new(true).unwrap());
    assert_eq!(Batch::new(true).unwrap().turn(7, deadline()).unwrap().0, 14);
    std::thread::spawn(|| assert!(matches!(Batch::new(true), Err(Error::WrongOwner))))
        .join()
        .unwrap();
}
