use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

pub struct ByteBudget {
    limit: usize,
    used: Mutex<usize>,
    changed: Condvar,
}

pub struct Reservation {
    budget: Arc<ByteBudget>,
    bytes: usize,
}

impl ByteBudget {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            used: Mutex::new(0),
            changed: Condvar::new(),
        }
    }

    pub fn reserve(self: &Arc<Self>, size: usize, canceled: &AtomicBool) -> Option<Reservation> {
        let bytes = size.min(self.limit);
        let mut used = self.used.lock().unwrap();
        while bytes > self.limit - *used {
            if canceled.load(Ordering::SeqCst) {
                return None;
            }
            used = self
                .changed
                .wait_timeout(used, Duration::from_millis(100))
                .unwrap()
                .0;
        }
        if canceled.load(Ordering::SeqCst) {
            return None;
        }
        *used += bytes;
        Some(Reservation {
            budget: Arc::clone(self),
            bytes,
        })
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut used = self.budget.used.lock().unwrap();
        *used -= self.bytes;
        self.budget.changed.notify_all();
    }
}

#[test]
fn budget_blocks_large_items_and_allows_cancellation() {
    let budget = Arc::new(ByteBudget::new(10));
    let canceled = Arc::new(AtomicBool::new(false));
    let first = budget.reserve(6, &canceled).unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    let worker_budget = Arc::clone(&budget);
    let worker_canceled = Arc::clone(&canceled);
    let worker = std::thread::spawn(move || {
        let reservation = worker_budget.reserve(20, &worker_canceled);
        sender.send(reservation.is_some()).unwrap();
    });
    assert!(receiver.recv_timeout(Duration::from_millis(150)).is_err());
    drop(first);
    assert!(receiver.recv_timeout(Duration::from_secs(2)).unwrap());
    worker.join().unwrap();

    let first = budget.reserve(10, &canceled).unwrap();
    let worker_budget = Arc::clone(&budget);
    let worker_canceled = Arc::clone(&canceled);
    let worker = std::thread::spawn(move || worker_budget.reserve(1, &worker_canceled).is_none());
    canceled.store(true, Ordering::SeqCst);
    assert!(worker.join().unwrap());
    drop(first);
}
