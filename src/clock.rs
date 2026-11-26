use chrono::{DateTime, Duration as ChronoDuration, Utc};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// Supplies process-monotonic timer time, wall time for records, and optional boot time for recovery.
pub trait Clock: Send + Sync + 'static {
    fn monotonic_now(&self) -> Duration;
    fn wall_now(&self) -> DateTime<Utc>;
    /// Monotonic time since the current system boot, when the platform exposes it.
    fn boot_time(&self) -> Option<Duration> {
        None
    }
    /// Stable identifier for the current system boot, when available.
    fn boot_id(&self) -> Option<String> {
        None
    }
}

pub struct SystemClock {
    origin: Instant,
    boot_id: Option<String>,
}
impl Default for SystemClock {
    fn default() -> Self {
        Self {
            origin: Instant::now(),
            boot_id: std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty()),
        }
    }
}
impl Clock for SystemClock {
    fn monotonic_now(&self) -> Duration {
        self.origin.elapsed()
    }
    fn wall_now(&self) -> DateTime<Utc> {
        Utc::now()
    }
    fn boot_time(&self) -> Option<Duration> {
        #[cfg(target_os = "linux")]
        unsafe {
            let mut time = std::mem::MaybeUninit::<libc::timespec>::uninit();
            if libc::clock_gettime(libc::CLOCK_BOOTTIME, time.as_mut_ptr()) != 0 {
                return None;
            }
            let time = time.assume_init();
            if time.tv_sec < 0 || time.tv_nsec < 0 {
                return None;
            }
            return Some(Duration::new(time.tv_sec as u64, time.tv_nsec as u32));
        }
        #[allow(unreachable_code)]
        None
    }
    fn boot_id(&self) -> Option<String> {
        self.boot_id.clone()
    }
}

/// Deterministic clock for tests; advancing monotonic time never changes wall time unless requested.
#[derive(Clone)]
pub struct ManualClock {
    monotonic: Arc<Mutex<Duration>>,
    boot_time: Arc<Mutex<Duration>>,
    wall: Arc<Mutex<DateTime<Utc>>>,
}
impl ManualClock {
    pub fn new(wall: DateTime<Utc>) -> Self {
        Self {
            monotonic: Arc::new(Mutex::new(Duration::ZERO)),
            boot_time: Arc::new(Mutex::new(Duration::ZERO)),
            wall: Arc::new(Mutex::new(wall)),
        }
    }
    pub fn advance(&self, duration: Duration) {
        *self.monotonic.lock().expect("manual clock mutex poisoned") += duration;
        *self.boot_time.lock().expect("manual clock mutex poisoned") += duration;
        *self.wall.lock().expect("manual clock mutex poisoned") +=
            ChronoDuration::from_std(duration).expect("duration fits chrono");
    }
    pub fn shift_wall(&self, duration: ChronoDuration) {
        *self.wall.lock().expect("manual clock mutex poisoned") += duration;
    }
}
impl Clock for ManualClock {
    fn monotonic_now(&self) -> Duration {
        *self.monotonic.lock().expect("manual clock mutex poisoned")
    }
    fn wall_now(&self) -> DateTime<Utc> {
        *self.wall.lock().expect("manual clock mutex poisoned")
    }
    fn boot_time(&self) -> Option<Duration> {
        Some(*self.boot_time.lock().expect("manual clock mutex poisoned"))
    }
    fn boot_id(&self) -> Option<String> {
        Some("manual-boot".into())
    }
}
