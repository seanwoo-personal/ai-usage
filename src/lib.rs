pub mod mac;
pub mod translate;
pub mod usage;

use std::sync::{Mutex, MutexGuard, TryLockError};

/// A panic in one thread must not disable every later caller. Writers replace
/// whole values, so the data behind a poisoned lock is still usable.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
/// None only while another thread holds the lock, never because it is poisoned.
pub fn try_lock<T>(m: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    match m.try_lock() {
        Ok(g) => Some(g),
        Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

#[test]
fn poisoned_locks_recover() {
    let m = std::sync::Arc::new(Mutex::new(1));
    let held = m.clone();
    let _ = std::thread::spawn(move || {
        let _g = held.lock();
        panic!("poison on purpose");
    })
    .join();
    assert!(m.is_poisoned());
    *lock(&m) += 1;
    assert_eq!(*try_lock(&m).unwrap(), 2);
    let _busy = lock(&m);
    assert!(try_lock(&m).is_none());
}
