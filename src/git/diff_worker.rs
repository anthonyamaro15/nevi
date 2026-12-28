//! Background thread that computes git gutter diffs off the UI loop.
//!
//! The editor sends a snapshot of a buffer (its rope, which clones in O(1),
//! plus the cached HEAD text) and polls for results without blocking. Jobs
//! that queue up while a diff is running are coalesced per path, so a burst
//! of keystrokes costs one diff, not one per key.

use std::collections::HashMap;
use std::sync::{Arc, mpsc};

use ropey::Rope;

use super::{GitDiff, compute_diff};

/// One diff request: everything the worker needs, owned, so it can move
/// across the thread boundary.
pub struct DiffJob {
    pub path: String,
    /// Buffer version the snapshot was taken at; echoed back so the editor
    /// can drop results that are older than the buffer.
    pub version: u64,
    /// Git-state epoch at submit time; results from before a HEAD change
    /// are dropped even when the buffer version still matches.
    pub epoch: u64,
    pub head: Arc<str>,
    pub text: Rope,
}

pub struct DiffResult {
    pub path: String,
    pub version: u64,
    pub epoch: u64,
    pub diff: GitDiff,
}

pub struct DiffWorker {
    jobs: mpsc::Sender<DiffJob>,
    results: mpsc::Receiver<DiffResult>,
    /// Jobs sent so far, so tests can check that nothing was queued
    /// without sleeping.
    #[cfg(test)]
    submitted: usize,
}

impl DiffWorker {
    pub fn spawn() -> Self {
        let (job_tx, job_rx) = mpsc::channel::<DiffJob>();
        let (res_tx, res_rx) = mpsc::channel::<DiffResult>();

        std::thread::Builder::new()
            .name("git-diff".into())
            .spawn(move || {
                // recv() blocks until a job arrives and returns Err once the
                // editor drops its Sender, which ends the thread.
                while let Ok(first) = job_rx.recv() {
                    for job in drain_latest(&job_rx, first) {
                        let current = job.text.to_string();
                        let diff = compute_diff(&job.head, &current);
                        let result = DiffResult {
                            path: job.path,
                            version: job.version,
                            epoch: job.epoch,
                            diff,
                        };
                        if res_tx.send(result).is_err() {
                            return; // editor gone
                        }
                    }
                }
            })
            .expect("failed to spawn git-diff worker thread");

        Self {
            jobs: job_tx,
            results: res_rx,
            #[cfg(test)]
            submitted: 0,
        }
    }

    pub fn submit(&mut self, job: DiffJob) {
        #[cfg(test)]
        {
            self.submitted += 1;
        }
        // Only fails if the worker thread died; the gutter then just stops
        // updating live, which is no worse than before.
        let _ = self.jobs.send(job);
    }

    /// Next finished diff, if any. Never blocks.
    pub fn try_recv(&self) -> Option<DiffResult> {
        self.results.try_recv().ok()
    }

    /// Number of jobs submitted so far.
    #[cfg(test)]
    pub fn submitted(&self) -> usize {
        self.submitted
    }

    /// Block until the next finished diff arrives, or the timeout passes.
    #[cfg(test)]
    pub fn recv_timeout(&self, timeout: std::time::Duration) -> Option<DiffResult> {
        self.results.recv_timeout(timeout).ok()
    }
}

/// Drain jobs already queued from `rx`, keeping only the newest per path.
///
/// `first` is the job that woke the worker (already taken off the channel);
/// everything else that piled up in the channel while the worker was busy is
/// coalesced on top of it, so a burst of keystrokes on one file costs a single
/// diff rather than one per key. Returned order is unspecified.
fn drain_latest(rx: &mpsc::Receiver<DiffJob>, first: DiffJob) -> Vec<DiffJob> {
    let mut latest: HashMap<String, DiffJob> = HashMap::new();
    latest.insert(first.path.clone(), first);
    while let Ok(job) = rx.try_recv() {
        latest.insert(job.path.clone(), job);
    }
    latest.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::GitLineStatus;
    use std::time::Duration;

    fn wait_result(worker: &DiffWorker) -> DiffResult {
        for _ in 0..200 {
            if let Some(result) = worker.try_recv() {
                return result;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("git-diff worker produced no result");
    }

    #[test]
    fn worker_computes_diff_and_echoes_job_identity() {
        let mut worker = DiffWorker::spawn();
        worker.submit(DiffJob {
            path: "a.rs".into(),
            version: 7,
            epoch: 3,
            head: Arc::from("one\ntwo\n"),
            text: Rope::from_str("one\ntwo\nthree\n"),
        });

        let result = wait_result(&worker);
        assert_eq!(result.path, "a.rs");
        assert_eq!(result.version, 7);
        assert_eq!(result.epoch, 3);
        assert_eq!(result.diff.status_for_line(2), Some(GitLineStatus::Added));
    }

    #[test]
    fn coalescing_keeps_only_the_newest_job_per_path() {
        let (tx, rx) = mpsc::channel::<DiffJob>();
        let job = |path: &str, version: u64| DiffJob {
            path: path.into(),
            version,
            epoch: 0,
            head: Arc::from(""),
            text: Rope::from_str(""),
        };

        // `first` is what wakes the worker; the rest pile up in the channel
        // while it is busy. Two of the queued jobs target the same file.
        let first = job("a.rs", 1);
        tx.send(job("b.rs", 1)).expect("send b");
        tx.send(job("a.rs", 2)).expect("send a v2");
        tx.send(job("a.rs", 3)).expect("send a v3");

        let batch = drain_latest(&rx, first);

        // One job per path, and for a.rs only the newest version survives:
        // a burst of keystrokes on one file costs a single diff, not one
        // per key. Fully deterministic — no worker thread involved.
        let by_path: HashMap<String, u64> =
            batch.into_iter().map(|j| (j.path, j.version)).collect();
        assert_eq!(by_path.len(), 2);
        assert_eq!(by_path.get("a.rs"), Some(&3));
        assert_eq!(by_path.get("b.rs"), Some(&1));
    }
}
