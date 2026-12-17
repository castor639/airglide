//! FIFO lane for desktop mutations (`WorkLane`). Only the part that changes the shared
//! desktop is exclusive; inference and screen reading never wait here.

use std::future::Future;
use std::sync::Mutex;

use tokio::sync::oneshot;
use uuid::Uuid;

use crate::error::UserIssue;

#[derive(Default)]
struct LaneState {
    occupied: bool,
    active_worker: Option<Uuid>,
    last_changed_by: Option<Uuid>,
    revision: u64,
    next_waiter: u64,
    waiters: Vec<(u64, Option<Uuid>, oneshot::Sender<()>)>,
}

/// Fair (FIFO) exclusive section with per-worker cancellation of queued waiters.
#[derive(Default)]
pub struct WorkLane {
    lock: tokio::sync::Mutex<()>,
    state: Mutex<LaneState>,
}

impl std::fmt::Debug for WorkLane {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.state.lock().unwrap();
        f.debug_struct("WorkLane")
            .field("occupied", &state.occupied)
            .field("revision", &state.revision)
            .finish()
    }
}

/// Removes the waiter registration when the waiting future is dropped.
struct WaiterGuard<'a> {
    lane: &'a WorkLane,
    id: u64,
}

impl Drop for WaiterGuard<'_> {
    fn drop(&mut self) {
        self.lane
            .state
            .lock()
            .unwrap()
            .waiters
            .retain(|(id, _, _)| *id != self.id);
    }
}

/// Clears the occupied flag even if the operation is dropped mid-way.
struct OccupiedGuard<'a> {
    lane: &'a WorkLane,
}

impl Drop for OccupiedGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.lane.state.lock().unwrap();
        state.occupied = false;
        state.active_worker = None;
    }
}

impl WorkLane {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn occupied(&self) -> bool {
        self.state.lock().unwrap().occupied
    }

    pub fn active_worker(&self) -> Option<Uuid> {
        self.state.lock().unwrap().active_worker
    }

    pub fn last_changed_by(&self) -> Option<Uuid> {
        self.state.lock().unwrap().last_changed_by
    }

    pub fn revision(&self) -> u64 {
        self.state.lock().unwrap().revision
    }

    pub fn waiter_count(&self) -> usize {
        self.state.lock().unwrap().waiters.len()
    }

    pub fn waiting_workers(&self) -> Vec<Uuid> {
        self.state
            .lock()
            .unwrap()
            .waiters
            .iter()
            .filter_map(|(_, w, _)| *w)
            .collect()
    }

    /// Runs `operation` exclusively; fails with "Stopped." when this waiter is cancelled.
    pub async fn run<T, F, Fut>(&self, worker: Option<Uuid>, operation: F) -> Result<T, UserIssue>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        let (sender, cancelled) = oneshot::channel();
        let id = {
            let mut state = self.state.lock().unwrap();
            state.next_waiter += 1;
            let id = state.next_waiter;
            state.waiters.push((id, worker, sender));
            id
        };
        let guard = {
            let _waiter = WaiterGuard { lane: self, id };
            tokio::select! {
                biased;
                _ = cancelled => return Err(UserIssue::new("Stopped.")),
                guard = self.lock.lock() => guard,
            }
        };
        {
            let mut state = self.state.lock().unwrap();
            state.occupied = true;
            state.active_worker = worker;
        }
        let _occupied = OccupiedGuard { lane: self };
        let output = operation().await;
        drop(_occupied);
        drop(guard);
        Ok(output)
    }

    /// Cancels queued (not running) waiters of one worker; returns how many.
    pub fn cancel_waiters(&self, worker: Uuid) -> usize {
        let mut state = self.state.lock().unwrap();
        let mut cancelled = 0;
        state.waiters.retain_mut(|(_, owner, _)| {
            if *owner == Some(worker) {
                cancelled += 1;
                false
            } else {
                true
            }
        });
        cancelled
    }

    pub fn did_change_desktop(&self, worker: Option<Uuid>) {
        let mut state = self.state.lock().unwrap();
        state.revision += 1;
        if worker.is_some() {
            state.last_changed_by = worker;
        }
    }

    pub fn is_current(&self, revision: u64) -> bool {
        self.revision() == revision
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    #[tokio::test]
    async fn fifo_with_targeted_cancel() {
        let lane = Arc::new(WorkLane::new());
        let events = Arc::new(Mutex::new(Vec::<String>::new()));
        let (w1, w2, w3) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let initial = lane.revision();
        let t1 = {
            let (lane, events) = (lane.clone(), events.clone());
            tokio::spawn(async move {
                let lane2 = lane.clone();
                lane.run(Some(w1), || async move {
                    events.lock().unwrap().push("w1:start".into());
                    tokio::time::sleep(Duration::from_millis(60)).await;
                    lane2.did_change_desktop(Some(w1));
                    events.lock().unwrap().push("w1:end".into());
                })
                .await
            })
        };
        while !lane.occupied() {
            tokio::task::yield_now().await;
        }
        assert_eq!(lane.active_worker(), Some(w1));
        let t2 = {
            let (lane, events) = (lane.clone(), events.clone());
            tokio::spawn(async move {
                lane.run(Some(w2), || async move {
                    events.lock().unwrap().push("w2:start".into())
                })
                .await
            })
        };
        while lane.waiter_count() < 1 {
            tokio::task::yield_now().await;
        }
        let t3 = {
            let (lane, events) = (lane.clone(), events.clone());
            tokio::spawn(async move {
                let lane2 = lane.clone();
                lane.run(Some(w3), || async move {
                    assert!(!lane2.is_current(initial));
                    assert_eq!(lane2.last_changed_by(), Some(w1));
                    events.lock().unwrap().push("w3:start".into());
                })
                .await
            })
        };
        while lane.waiter_count() < 2 {
            tokio::task::yield_now().await;
        }
        assert_eq!(lane.waiting_workers(), vec![w2, w3]);
        assert_eq!(lane.cancel_waiters(w2), 1);
        assert!(t2.await.unwrap().is_err());
        t1.await.unwrap().unwrap();
        t3.await.unwrap().unwrap();
        assert_eq!(
            *events.lock().unwrap(),
            vec!["w1:start", "w1:end", "w3:start"]
        );
        assert!(!lane.occupied());
        assert_eq!(lane.active_worker(), None);
        assert_eq!(lane.revision(), initial + 1);
    }

    #[tokio::test]
    async fn aborted_waiter_releases_next() {
        let lane = Arc::new(WorkLane::new());
        let order = Arc::new(Mutex::new(Vec::<u32>::new()));
        let owner = {
            let (lane, order) = (lane.clone(), order.clone());
            tokio::spawn(async move {
                lane.run(None, || async move {
                    order.lock().unwrap().push(1);
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    order.lock().unwrap().push(2);
                })
                .await
            })
        };
        while !lane.occupied() {
            tokio::task::yield_now().await;
        }
        let waiter = {
            let (lane, order) = (lane.clone(), order.clone());
            tokio::spawn(async move {
                lane.run(None, || async move { order.lock().unwrap().push(3) })
                    .await
            })
        };
        let next = {
            let (lane, order) = (lane.clone(), order.clone());
            tokio::spawn(async move {
                while lane.waiter_count() < 1 {
                    tokio::task::yield_now().await;
                }
                lane.run(None, || async move { order.lock().unwrap().push(4) })
                    .await
            })
        };
        while lane.waiter_count() < 2 {
            tokio::task::yield_now().await;
        }
        waiter.abort();
        assert!(waiter.await.unwrap_err().is_cancelled());
        owner.await.unwrap().unwrap();
        next.await.unwrap().unwrap();
        assert_eq!(*order.lock().unwrap(), vec![1, 2, 4]);
        assert_eq!(lane.waiter_count(), 0);
    }
}
