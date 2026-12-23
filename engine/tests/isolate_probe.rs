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
    for invalid in [0, 5, usize::MAX] {
        assert!(matches!(
            Batch::limited(8, invalid),
            Err(Error::InvalidInput)
        ));
    }
    let mut paired = Batch::limited(16, 2).unwrap();
    for input in 0..16 {
        assert_eq!(paired.turn(input, deadline()).unwrap().0, input * 2);
    }
    assert_eq!(paired.turn(16, deadline()), Err(Error::Worker));
    assert!(Batch::serial(0).is_err());
    for turns in [1, 3, 4, 16] {
        let mut batch = Batch::serial(turns).unwrap();
        for input in 0..turns as u64 {
            assert_eq!(batch.turn(input, deadline()).unwrap().0, input * 2);
        }
        assert_eq!(batch.turn(0, deadline()), Err(Error::Worker));
    }
    let mut serial = Batch::serial(8).unwrap();
    serial.turn(0, deadline()).unwrap();
    assert_eq!(serial.turn(1, Instant::now()), Err(Error::Deadline));
    assert_eq!(serial.turn(1, deadline()), Err(Error::Worker));
    let mut drain = Batch::serial(8).unwrap();
    drain.turn(0, deadline()).unwrap();
    drop(drain);
    let mut fixed = Batch::background(6, None).unwrap();
    for input in 0..6 {
        assert_eq!(fixed.turn(input, deadline()).unwrap().0, input * 2);
        assert_eq!(fixed.budget(), (4, None));
    }
    assert_eq!(fixed.turn(6, deadline()), Err(Error::Worker));
    assert!(Batch::background(0, None).is_err());
    for bad in [None, Some(0), Some(160 * 1024 - 1)] {
        assert!(Batch::background(4, Some(Box::new(move || bad))).is_err());
    }

    let mem = std::rc::Rc::new(std::cell::Cell::new(Some(400 * 1024)));
    let sample = mem.clone();
    let mut adaptive = Batch::background(12, Some(Box::new(move || sample.get()))).unwrap();
    for (mib, target) in [(400, 4), (160, 1), (224, 2), (352, 4), (161, 1)] {
        mem.set(Some(mib * 1024));
        assert_eq!(adaptive.turn(mib, deadline()).unwrap().0, mib * 2);
        assert_eq!(adaptive.budget(), (target, mem.get()));
    }
    mem.set(None);
    assert_eq!(adaptive.turn(7, deadline()), Err(Error::Worker));
    mem.set(Some(400 * 1024));
    assert_eq!(adaptive.turn(7, deadline()), Err(Error::Worker));

    // A failed post-turn observation cannot invalidate an already computed result.
    let mut readings = [400 * 1024, 400 * 1024].into_iter();
    let mut lost = Batch::background(4, Some(Box::new(move || readings.next()))).unwrap();
    assert_eq!(lost.turn(9, deadline()).unwrap().0, 18);
    assert_eq!(lost.turn(10, deadline()), Err(Error::Worker));
    let mut cancel = Batch::background(8, None).unwrap();
    cancel.turn(5, deadline()).unwrap();
    assert_eq!(cancel.turn(6, Instant::now()), Err(Error::Deadline));
    assert_eq!(cancel.turn(7, deadline()), Err(Error::Worker));
    let mut drain = Batch::background(8, None).unwrap();
    drain.turn(1, deadline()).unwrap();
    drop(drain);
    std::thread::spawn(|| assert!(matches!(Batch::new(true), Err(Error::WrongOwner))))
        .join()
        .unwrap();
}
