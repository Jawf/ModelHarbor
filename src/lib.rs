//! Single-instance pool. No credentials or network access.
use std::sync::{Arc, Mutex};
#[derive(Clone)]
pub struct Pool(Arc<Mutex<State>>);
struct State {
    slots: Vec<Slot>,
    cursor: usize,
}
struct Slot {
    active: u32,
    limit: u32,
    enabled: bool,
}
pub struct Lease {
    pool: Pool,
    index: usize,
}
impl Pool {
    pub fn new(limits: &[u32]) -> Self {
        Self(Arc::new(Mutex::new(State {
            slots: limits
                .iter()
                .map(|&limit| Slot {
                    limit,
                    active: 0,
                    enabled: true,
                })
                .collect(),
            cursor: 0,
        })))
    }
    pub fn enable(&self, index: usize, enabled: bool) -> bool {
        let mut s = self.0.lock().unwrap();
        let Some(slot) = s.slots.get_mut(index) else {
            return false;
        };
        slot.enabled = enabled;
        true
    }
    pub fn acquire(&self) -> Option<Lease> {
        let mut s = self.0.lock().unwrap();
        let n = s.slots.len();
        let i = (0..n)
            .map(|i| (i + s.cursor) % n)
            .filter(|&i| {
                let a = &s.slots[i];
                a.enabled && a.active < a.limit
            })
            .min_by(|&i, &j| {
                let (a, b) = (&s.slots[i], &s.slots[j]);
                (u64::from(a.active) * u64::from(b.limit))
                    .cmp(&(u64::from(b.active) * u64::from(a.limit)))
            })?;
        s.slots[i].active += 1;
        s.cursor = (i + 1) % n;
        Some(Lease {
            pool: self.clone(),
            index: i,
        })
    }
    pub fn active(&self) -> u64 {
        self.0
            .lock()
            .unwrap()
            .slots
            .iter()
            .map(|a| u64::from(a.active))
            .sum()
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.pool.0.lock().unwrap().slots[self.index].active -= 1;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty() {
        assert!(Pool::new(&[]).acquire().is_none());
        assert!(Pool::new(&[0]).acquire().is_none());
    }
    #[test]
    fn rotate() {
        let p = Pool::new(&[1, 1]);
        for i in 0..10 {
            assert_eq!(p.acquire().unwrap().index, i % 2);
        }
    }
    #[test]
    fn capacity_and_drain() {
        let p = Pool::new(&[2, 4]);
        let a = p.acquire().unwrap();
        let b = p.acquire().unwrap();
        let c = p.acquire().unwrap();
        assert_eq!(c.index, 1);
        p.enable(1, false);
        let d = p.acquire().unwrap();
        assert_eq!(d.index, 0);
        assert!(p.acquire().is_none());
        drop((a, b, c, d));
        assert_eq!(p.active(), 0);
    }
    #[test]
    fn no_oversell() {
        let p = Pool::new(&[3, 2]);
        let leases: Vec<_> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..32).map(|_| s.spawn(|| p.acquire())).collect();
            handles
                .into_iter()
                .filter_map(|h| h.join().unwrap())
                .collect()
        });
        assert_eq!(leases.len(), 5);
        drop(leases);
        assert_eq!(p.active(), 0);
    }
}
