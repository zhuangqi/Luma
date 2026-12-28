use super::*;
use luma_core::{sweep_unless_cancelled, Sweep};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

struct Worker {
    cancelled: Arc<AtomicBool>,
    result: mpsc::Receiver<Sweep>,
    thread: thread::JoinHandle<()>,
}

#[derive(Default)]
pub(super) struct Cleanup {
    due: Option<Instant>,
    worker: Option<Worker>,
    warned: bool,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.cancelled.store(true, Ordering::Release);
            let _ = worker.thread.join();
        }
    }
}

impl Cleanup {
    // Adding a screenshot cannot postpone an earlier expiration or retry.
    pub(super) unsafe fn schedule(&mut self, hwnd: HWND, seconds: u64) {
        if seconds == 0 {
            return;
        }
        let delay = Duration::from_secs(seconds.min(86400));
        let due = Instant::now() + delay;
        if self.due.is_some_and(|old| old <= due) {
            return;
        }
        if SetTimer(hwnd, EXPIRY, delay.as_millis() as u32, None) != 0 {
            self.due = Some(due);
        }
    }

    pub(super) unsafe fn refresh(&mut self, hwnd: HWND, lib: &Library, ttl: u64) {
        KillTimer(hwnd, EXPIRY);
        self.due = None;
        if let Some(worker) = &self.worker {
            // poll() will start one replacement with the latest settings.
            worker.cancelled.store(true, Ordering::Release);
            return;
        }
        if ttl == 0 {
            self.warned = false;
            return;
        }
        let owner = hwnd as usize;
        let lib = lib.clone();
        let (tx, result) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        let thread = thread::Builder::new()
            .name("luma-cleanup".into())
            .spawn(move || {
                let report = if CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32) >= 0 {
                    let report = sweep_unless_cancelled(
                        &lib.root,
                        &lib.receipts(),
                        ttl,
                        || flag.load(Ordering::Acquire),
                        |p| recycle(p),
                    );
                    CoUninitialize();
                    report
                } else {
                    Sweep {
                        failures: 1,
                        next_secs: 300,
                        ..Sweep::default()
                    }
                };
                if tx.send(report).is_ok() {
                    PostMessageW(owner as HWND, WM_NULL, 0, 0);
                }
            });
        match thread {
            Ok(thread) => {
                self.worker = Some(Worker {
                    cancelled,
                    result,
                    thread,
                })
            }
            Err(_) => self.schedule(hwnd, 300),
        }
    }

    pub(super) unsafe fn poll(&mut self, hwnd: HWND, lib: &Library, ttl: u64) -> bool {
        let Some(worker) = &self.worker else {
            return false;
        };
        let report = match worker.result.try_recv() {
            Ok(report) => report,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(_) => Sweep {
                failures: 1,
                next_secs: 300,
                ..Sweep::default()
            },
        };
        let cancelled = worker.cancelled.load(Ordering::Acquire);
        self.worker = None;
        if cancelled {
            self.refresh(hwnd, lib, ttl);
            return false;
        }
        self.schedule(hwnd, report.next_secs);
        let warn = report.failures > 0 && !self.warned;
        self.warned = report.failures > 0;
        warn
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::SystemTime};

    #[test]
    fn saves_preserve_the_first_deadline_and_policy_changes_replace_inflight_work() {
        unsafe {
            let hwnd = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                null(),
                0,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!hwnd.is_null());
            let nonce = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!("luma-cleanup-{nonce}"));
            fs::create_dir(&dir).unwrap();
            let lib = Library {
                root: dir.join("shots"),
                private: dir.join("private"),
            };
            let mut cleanup = Cleanup::default();
            cleanup.schedule(hwnd, 3600);
            let first = cleanup.due.unwrap();
            for _ in 0..1000 {
                cleanup.schedule(hwnd, 3600);
            }
            assert_eq!(first, cleanup.due.unwrap());
            cleanup.schedule(hwnd, 300);
            assert!(cleanup.due.unwrap() < first);

            // Use a new, non-expired screenshot, never the user's Recycle Bin.
            let saved = lib.save(&[1, 2, 3], 1, 1).unwrap();
            assert!(saved.tracked);
            let drain = |c: &mut Cleanup, ttl| {
                let start = Instant::now();
                while c.worker.is_some() {
                    assert!(!c.poll(hwnd, &lib, ttl));
                    assert!(start.elapsed() < Duration::from_secs(10));
                    thread::sleep(Duration::from_millis(1));
                }
            };
            cleanup.refresh(hwnd, &lib, 3600);
            cleanup.refresh(hwnd, &lib, 0);
            drain(&mut cleanup, 0);
            assert!(cleanup.due.is_none());

            cleanup.refresh(hwnd, &lib, 3600);
            cleanup.refresh(hwnd, &lib, 600);
            cleanup.refresh(hwnd, &lib, 900);
            drain(&mut cleanup, 900);
            assert!((880..=900).contains(
                &cleanup
                    .due
                    .unwrap()
                    .saturating_duration_since(Instant::now())
                    .as_secs()
            ));
            assert!(saved.path.is_file());
            cleanup.refresh(hwnd, &lib, 0);
            DestroyWindow(hwnd);
            fs::remove_dir_all(&dir).unwrap();
        }
    }
}
