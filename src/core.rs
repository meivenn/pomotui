use crate::clock::{Clock, SystemClock};
use chrono::{DateTime, Local, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use std::{sync::Arc, time::Duration};
use tokio::sync::{Mutex, RwLock, broadcast, mpsc, oneshot};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    Work,
    ShortBreak,
    LongBreak,
}

impl SessionKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Work => "Focus",
            Self::ShortBreak => "Short break",
            Self::LongBreak => "Long break",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TimerConfig {
    pub work_minutes: u64,
    pub short_break_minutes: u64,
    pub long_break_minutes: u64,
    pub long_break_interval: u32,
    pub auto_start_breaks: bool,
    pub auto_start_work: bool,
    pub auto_transition: bool,
    pub countdown_warning_seconds: Vec<u64>,
    /// Start the cycle (and the completed-session count) over at the first tick of each day.
    pub reset_cycle_daily: bool,
}
impl Default for TimerConfig {
    fn default() -> Self {
        Self {
            work_minutes: 25,
            short_break_minutes: 5,
            long_break_minutes: 15,
            long_break_interval: 4,
            auto_start_breaks: false,
            auto_start_work: false,
            auto_transition: true,
            countdown_warning_seconds: vec![300, 60, 30],
            reset_cycle_daily: true,
        }
    }
}
impl TimerConfig {
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            (1..=240).contains(&self.work_minutes),
            "work_minutes must be 1..=240"
        );
        anyhow::ensure!(
            (1..=120).contains(&self.short_break_minutes),
            "short_break_minutes must be 1..=120"
        );
        anyhow::ensure!(
            (1..=180).contains(&self.long_break_minutes),
            "long_break_minutes must be 1..=180"
        );
        anyhow::ensure!(
            (1..=20).contains(&self.long_break_interval),
            "long_break_interval must be 1..=20"
        );
        anyhow::ensure!(
            self.countdown_warning_seconds.len() <= 16
                && self
                    .countdown_warning_seconds
                    .iter()
                    .all(|seconds| (1..=14_400).contains(seconds)),
            "countdown warning thresholds must contain at most 16 values from 1 to 14400 seconds"
        );
        let mut warnings = self.countdown_warning_seconds.clone();
        warnings.sort_unstable();
        warnings.dedup();
        anyhow::ensure!(
            warnings.len() == self.countdown_warning_seconds.len(),
            "countdown warning thresholds must be unique"
        );
        Ok(())
    }
    fn seconds(&self, k: SessionKind) -> u64 {
        (match k {
            SessionKind::Work => self.work_minutes,
            SessionKind::ShortBreak => self.short_break_minutes,
            SessionKind::LongBreak => self.long_break_minutes,
        }) * 60
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Status {
    pub session: SessionKind,
    pub remaining_seconds: u64,
    pub duration_seconds: u64,
    pub running: bool,
    pub completed_work_sessions: u32,
    pub cycle_position: u32,
    pub task: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub session_id: Uuid,
    #[serde(default)]
    pub recovered: bool,
    #[serde(default)]
    pub finished: bool,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionOutcome {
    Completed,
    Skipped,
    Interrupted,
    Abandoned,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRecord {
    pub session_id: Uuid,
    pub session: SessionKind,
    pub started_at: Option<DateTime<Utc>>,
    pub ended_at: DateTime<Utc>,
    pub actual_duration_seconds: u64,
    pub configured_duration_seconds: u64,
    pub outcome: SessionOutcome,
    pub task: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CoreEvent {
    SessionStarted {
        session: SessionKind,
        session_id: Uuid,
        duration_seconds: u64,
        task: Option<String>,
    },
    SessionSelected {
        session: SessionKind,
    },
    BreakStarted {
        session: SessionKind,
    },
    SessionPaused,
    SessionResumed,
    SessionReset,
    SessionSkipped {
        record: SessionRecord,
    },
    SessionCompleted {
        record: SessionRecord,
    },
    SessionInterrupted {
        record: SessionRecord,
    },
    SessionAbandoned {
        record: SessionRecord,
    },
    TaskChanged {
        task: Option<String>,
    },
    TasksChanged {
        action: String,
        task: Option<String>,
    },
    StatisticsChanged,
    TimerRecovered,
    ConfigurationChanged,
    TimerWarning {
        remaining_seconds: u64,
    },
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", content = "value", rename_all = "snake_case")]
pub enum Command {
    Start,
    Pause,
    Resume,
    Reset,
    Skip,
    Next,
    SetTask(Option<String>),
    Status,
    Shutdown,
    Configure(TimerConfig),
    SwitchSession(SessionKind),
    IdlePause,
    IdleResume { resume: bool },
    AcknowledgeRecovery,
    DiscardRecovery,
    /// Sets the completed-session count to zero, so the cycle starts again at 1.
    ResetCycle,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Persisted {
    pub session: SessionKind,
    pub remaining_seconds: u64,
    pub duration_seconds: u64,
    pub running: bool,
    pub completed_work_sessions: u32,
    pub task: Option<String>,
    #[serde(default)]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub wall_clock_changed: bool,
    pub saved_at: DateTime<Utc>,
    pub session_id: Uuid,
    #[serde(default)]
    pub recovered: bool,
    #[serde(default)]
    pub finished: bool,
    #[serde(default)]
    pub boot_id: Option<String>,
    #[serde(default)]
    pub boot_time_millis: Option<u64>,
    #[serde(default)]
    pub warnings_sent: Vec<u64>,
    /// The local day the completed-session count belongs to.
    #[serde(default)]
    pub cycle_day: Option<NaiveDate>,
}
struct State {
    session: SessionKind,
    remaining: u64,
    duration: u64,
    running: bool,
    anchor: Duration,
    completed: u32,
    cycle_interval: u32,
    task: Option<String>,
    started: Option<DateTime<Utc>>,
    id: Uuid,
    warnings_sent: Vec<u64>,
    idle_paused: bool,
    wall_clock_changed: bool,
    last_checkpoint_wall: DateTime<Utc>,
    last_checkpoint_mono: Duration,
    recovered: bool,
    finished: bool,
    cycle_day: Option<NaiveDate>,
}
impl State {
    fn status(&self, now: Duration) -> Status {
        let rem = if self.running {
            self.remaining
                .saturating_sub(now.saturating_sub(self.anchor).as_secs())
        } else {
            self.remaining
        };
        Status {
            session: self.session,
            remaining_seconds: rem,
            duration_seconds: self.duration,
            running: self.running,
            completed_work_sessions: self.completed,
            cycle_position: (self.completed % self.cycle_interval) + 1,
            task: self.task.clone(),
            started_at: self.started,
            session_id: self.id,
            recovered: self.recovered,
            finished: self.finished,
        }
    }
}
type RecordRequest = (SessionRecord, oneshot::Sender<Result<(), String>>);

/// Authoritative timer state. All changes go through `command`; time is measured from a monotonic anchor.
pub struct AppCore {
    state: Mutex<State>,
    config: RwLock<TimerConfig>,
    clock: Arc<dyn Clock>,
    startup_events: std::sync::Mutex<Vec<CoreEvent>>,
    recorder: std::sync::Mutex<Option<mpsc::Sender<RecordRequest>>>,
    events: broadcast::Sender<CoreEvent>,
}
impl AppCore {
    pub fn new(config: TimerConfig, restored: Option<Persisted>) -> Arc<Self> {
        Self::new_with_clock(config, restored, Arc::new(SystemClock::default()))
    }
    pub fn new_with_clock(
        config: TimerConfig,
        restored: Option<Persisted>,
        clock: Arc<dyn Clock>,
    ) -> Arc<Self> {
        let (events, _) = broadcast::channel(128);
        let mut startup_events = Vec::new();
        let start_wall = clock.wall_now();
        let start_mono = clock.monotonic_now();
        let mut state = State {
            session: SessionKind::Work,
            remaining: config.seconds(SessionKind::Work),
            duration: config.seconds(SessionKind::Work),
            running: false,
            anchor: start_mono,
            completed: 0,
            cycle_interval: config.long_break_interval,
            task: None,
            started: None,
            id: Uuid::new_v4(),
            warnings_sent: Vec::new(),
            idle_paused: false,
            wall_clock_changed: false,
            last_checkpoint_wall: start_wall,
            last_checkpoint_mono: start_mono,
            recovered: false,
            finished: false,
            cycle_day: None,
        };
        if let Some(p) = restored {
            let has_recoverable_session =
                !p.finished && (p.recovered || p.running || p.started_at.is_some());
            let downtime = clock.wall_now().signed_duration_since(p.saved_at);
            let current_boot_id = clock.boot_id();
            let current_boot_time = clock.boot_time();
            let boot_id_matches = p
                .boot_id
                .as_ref()
                .zip(current_boot_id.as_ref())
                .is_some_and(|(saved, current)| saved == current);
            let boot_elapsed = if boot_id_matches {
                p.boot_time_millis
                    .zip(current_boot_time)
                    .and_then(|(saved_ms, now)| now.checked_sub(Duration::from_millis(saved_ms)))
            } else {
                None
            };
            let boot_identity_unknown = match (&p.boot_id, &current_boot_id) {
                (Some(_), Some(_)) => !boot_id_matches || boot_elapsed.is_none(),
                (None, Some(_)) | (Some(_), None) => true,
                (None, None) => false,
            };
            // On Linux, CLOCK_BOOTTIME plus the kernel boot ID recovers process restarts and
            // suspend time without trusting wall time. Across a system reboot the monotonic
            // epoch changes, so pause for review instead of guessing elapsed time.
            let recovery_clock_changed = p.running
                && if boot_elapsed.is_some() {
                    false
                } else if boot_identity_unknown {
                    true
                } else {
                    p.wall_clock_changed || downtime < chrono::Duration::seconds(-5)
                };
            let elapsed = if p.running {
                if let Some(boot_elapsed) = boot_elapsed {
                    boot_elapsed.as_secs()
                } else if !recovery_clock_changed {
                    downtime.num_seconds().max(0) as u64
                } else {
                    0
                }
            } else {
                0
            };
            state.session = p.session;
            state.duration = p.duration_seconds;
            state.remaining = p.remaining_seconds.saturating_sub(elapsed);
            state.running = p.running && state.remaining > 0 && !recovery_clock_changed;
            state.completed = p.completed_work_sessions;
            state.cycle_day = p.cycle_day;
            state.task = p.task;
            state.started = p.started_at;
            state.id = p.session_id;
            state.recovered = has_recoverable_session;
            state.finished = p.finished;
            state.warnings_sent = p.warnings_sent;
            state.wall_clock_changed = recovery_clock_changed;
            state.last_checkpoint_wall = start_wall;
            state.last_checkpoint_mono = start_mono;
            if has_recoverable_session {
                startup_events.push(CoreEvent::TimerRecovered);
            }
            if p.running && !recovery_clock_changed && state.remaining == 0 {
                startup_events.push(CoreEvent::SessionCompleted {
                    record: SessionRecord {
                        session_id: p.session_id,
                        session: p.session,
                        started_at: p.started_at,
                        ended_at: clock.wall_now(),
                        actual_duration_seconds: p.duration_seconds,
                        configured_duration_seconds: p.duration_seconds,
                        outcome: SessionOutcome::Completed,
                        task: state.task.clone(),
                    },
                });
            }
            if state.remaining == 0 && p.running && !recovery_clock_changed {
                if config.auto_transition {
                    state.running = false;
                    state.session = match p.session {
                        SessionKind::Work => {
                            if state
                                .completed
                                .saturating_add(1)
                                .is_multiple_of(config.long_break_interval)
                            {
                                SessionKind::LongBreak
                            } else {
                                SessionKind::ShortBreak
                            }
                        }
                        _ => SessionKind::Work,
                    };
                    if p.session == SessionKind::Work {
                        state.completed += 1;
                    }
                    state.duration = config.seconds(state.session);
                    state.remaining = state.duration;
                    state.id = Uuid::new_v4();
                    state.started = None;
                    state.recovered = false;
                    state.finished = false;
                } else {
                    if p.session == SessionKind::Work {
                        state.completed += 1;
                    }
                    state.running = false;
                    state.finished = true;
                    state.recovered = false;
                    state.started = None;
                }
            }
        }
        Arc::new(Self {
            state: Mutex::new(state),
            config: RwLock::new(config),
            clock,
            startup_events: std::sync::Mutex::new(startup_events),
            recorder: std::sync::Mutex::new(None),
            events,
        })
    }
    pub fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
        self.events.subscribe()
    }
    pub fn flush_startup_events(&self) {
        if let Ok(mut pending) = self.startup_events.lock() {
            for event in pending.drain(..) {
                let _ = self.events.send(event);
            }
        }
    }
    pub fn take_startup_events(&self) -> Vec<CoreEvent> {
        self.startup_events
            .lock()
            .map(|mut events| std::mem::take(&mut *events))
            .unwrap_or_default()
    }
    pub fn publish_event(&self, event: CoreEvent) {
        let _ = self.events.send(event);
    }
    pub fn set_session_recorder(&self, recorder: mpsc::Sender<RecordRequest>) {
        if let Ok(mut slot) = self.recorder.lock() {
            *slot = Some(recorder);
        }
    }
    async fn persist_record(&self, record: SessionRecord) -> anyhow::Result<()> {
        let recorder = self
            .recorder
            .lock()
            .map_err(|_| anyhow::anyhow!("session recorder lock poisoned"))?
            .clone();
        if let Some(recorder) = recorder {
            let (ack, wait) = oneshot::channel();
            recorder
                .send((record, ack))
                .await
                .map_err(|_| anyhow::anyhow!("session history writer stopped"))?;
            wait.await
                .map_err(|_| anyhow::anyhow!("session history writer stopped"))?
                .map_err(anyhow::Error::msg)?;
        }
        Ok(())
    }
    pub async fn status(&self) -> Status {
        self.state.lock().await.status(self.clock.monotonic_now())
    }
    pub async fn persisted(&self) -> Persisted {
        let mut s = self.state.lock().await;
        let wall = self.clock.wall_now();
        let mono = self.clock.monotonic_now();
        let wall_delta = wall
            .signed_duration_since(s.last_checkpoint_wall)
            .num_milliseconds();
        let mono_delta = mono.saturating_sub(s.last_checkpoint_mono).as_millis() as i64;
        if (wall_delta - mono_delta).abs() > 5_000 {
            s.wall_clock_changed = true;
            tracing::warn!(
                wall_delta_ms = wall_delta,
                monotonic_delta_ms = mono_delta,
                "system wall clock changed during a Pomotui session"
            );
        }
        s.last_checkpoint_wall = wall;
        s.last_checkpoint_mono = mono;
        Persisted {
            session: s.session,
            remaining_seconds: s.status(self.clock.monotonic_now()).remaining_seconds,
            duration_seconds: s.duration,
            running: s.running,
            completed_work_sessions: s.completed,
            task: s.task.clone(),
            started_at: s.started,
            wall_clock_changed: s.wall_clock_changed,
            saved_at: wall,
            session_id: s.id,
            recovered: s.recovered,
            finished: s.finished,
            boot_id: self.clock.boot_id(),
            boot_time_millis: self
                .clock
                .boot_time()
                .map(|time| time.as_millis().min(u128::from(u64::MAX)) as u64),
            warnings_sent: s.warnings_sent.clone(),
            cycle_day: s.cycle_day,
        }
    }

    /// Starts a new cycle when the local day has changed since the count was last updated.
    /// A count without a day (from before this existed) is adopted for today, not reset.
    async fn roll_day(&self, s: &mut State) {
        let today = self.clock.wall_now().with_timezone(&Local).date_naive();
        if self.config.read().await.reset_cycle_daily && s.cycle_day.is_some_and(|day| day != today) {
            s.completed = 0;
        }
        s.cycle_day = Some(today);
    }
    pub async fn command(&self, c: Command) -> anyhow::Result<Status> {
        if let Command::Configure(config) = &c {
            config.validate()?;
        }
        let mut s = self.state.lock().await;
        self.roll_day(&mut s).await;
        let mut records = Vec::new();
        let now = s.status(self.clock.monotonic_now());
        if s.running && now.remaining_seconds == 0 {
            records.push(self.complete_current(&mut s).await);
        }
        match c {
            Command::Status | Command::Shutdown => {}
            Command::Configure(config) => {
                s.cycle_interval = config.long_break_interval;
                s.warnings_sent.clear();
                *self.config.write().await = config;
                let _ = self.events.send(CoreEvent::ConfigurationChanged);
            }
            Command::SwitchSession(session) => {
                if s.session != session && (s.started.is_some() || s.remaining < s.duration) {
                    let record = self.record(&s, SessionOutcome::Interrupted);
                    let _ = self.events.send(CoreEvent::SessionInterrupted {
                        record: record.clone(),
                    });
                    records.push(record);
                }
                s.session = session;
                s.duration = self.config.read().await.seconds(session);
                s.remaining = s.duration;
                s.running = false;
                s.started = None;
                s.anchor = self.clock.monotonic_now();
                s.warnings_sent.clear();
                s.wall_clock_changed = false;
                s.recovered = false;
                s.finished = false;
                s.id = Uuid::new_v4();
                let _ = self.events.send(CoreEvent::SessionSelected { session });
            }
            Command::IdlePause => {
                if s.running {
                    s.remaining = s.status(self.clock.monotonic_now()).remaining_seconds;
                    s.running = false;
                    s.idle_paused = true;
                    let _ = self.events.send(CoreEvent::SessionPaused);
                }
            }
            Command::IdleResume { resume } => {
                if s.idle_paused {
                    if resume {
                        s.running = true;
                        s.anchor = self.clock.monotonic_now();
                        let _ = self.events.send(CoreEvent::SessionResumed);
                    }
                    s.idle_paused = false;
                }
            }
            Command::AcknowledgeRecovery => s.recovered = false,
            Command::ResetCycle => s.completed = 0,
            Command::DiscardRecovery => {
                if s.recovered {
                    let record = self.record(&s, SessionOutcome::Abandoned);
                    records.push(record);
                    s.remaining = s.duration;
                    s.running = false;
                    s.anchor = self.clock.monotonic_now();
                    s.started = None;
                    s.id = Uuid::new_v4();
                    s.warnings_sent.clear();
                    s.recovered = false;
                    s.finished = false;
                    s.wall_clock_changed = false;
                }
            }
            Command::Start | Command::Resume => {
                s.recovered = false;
                if s.finished {
                    s.remaining = s.duration;
                    s.started = None;
                    s.id = Uuid::new_v4();
                    s.warnings_sent.clear();
                    s.finished = false;
                }
                if !s.running {
                    s.idle_paused = false;
                    let was_started = s.started.is_some();
                    s.running = true;
                    s.anchor = self.clock.monotonic_now();
                    if !was_started {
                        s.warnings_sent.clear();
                        s.started = Some(self.clock.wall_now());
                        if s.session != SessionKind::Work {
                            let _ = self
                                .events
                                .send(CoreEvent::BreakStarted { session: s.session });
                        }
                        let _ = self.events.send(CoreEvent::SessionStarted {
                            session: s.session,
                            session_id: s.id,
                            duration_seconds: s.duration,
                            task: s.task.clone(),
                        });
                    } else {
                        let _ = self.events.send(CoreEvent::SessionResumed);
                    }
                }
            }
            Command::Pause => {
                if s.running {
                    s.remaining = s.status(self.clock.monotonic_now()).remaining_seconds;
                    s.running = false;
                    let _ = self.events.send(CoreEvent::SessionPaused);
                } else {
                    s.idle_paused = false;
                }
            }
            Command::Reset => {
                if s.started.is_some() {
                    let record = self.record(&s, SessionOutcome::Interrupted);
                    let _ = self.events.send(CoreEvent::SessionInterrupted {
                        record: record.clone(),
                    });
                    records.push(record);
                }
                s.remaining = s.duration;
                s.running = false;
                s.anchor = self.clock.monotonic_now();
                s.id = Uuid::new_v4();
                s.started = None;
                s.warnings_sent.clear();
                s.wall_clock_changed = false;
                s.recovered = false;
                s.finished = false;
                let _ = self.events.send(CoreEvent::SessionReset);
            }
            Command::Skip | Command::Next => {
                if s.finished {
                    self.transition(&mut s, true).await;
                } else {
                    let record = self.record(&s, SessionOutcome::Skipped);
                    s.running = false;
                    let _ = self.events.send(CoreEvent::SessionSkipped {
                        record: record.clone(),
                    });
                    records.push(record);
                    self.advance(&mut s, false).await;
                }
            }
            Command::SetTask(t) => {
                s.task = t.clone();
                let _ = self.events.send(CoreEvent::TaskChanged { task: t });
            }
        }
        let status = s.status(self.clock.monotonic_now());
        drop(s);
        for record in records {
            let completed = record.outcome == SessionOutcome::Completed;
            let abandoned = record.outcome == SessionOutcome::Abandoned;
            self.persist_record(record.clone()).await?;
            if completed {
                let _ = self.events.send(CoreEvent::SessionCompleted { record });
            } else if abandoned {
                let _ = self.events.send(CoreEvent::SessionAbandoned { record });
            }
        }
        Ok(status)
    }
    async fn complete_current(&self, s: &mut State) -> SessionRecord {
        if self.config.read().await.auto_transition {
            return self.advance(s, true).await;
        }
        let record = self.record(s, SessionOutcome::Completed);
        if s.session == SessionKind::Work {
            s.completed += 1;
        }
        s.running = false;
        s.remaining = 0;
        s.finished = true;
        s.idle_paused = false;
        s.started = None;
        record
    }
    async fn advance(&self, s: &mut State, completed: bool) -> SessionRecord {
        let prior = s.session;
        let outcome = if completed {
            SessionOutcome::Completed
        } else {
            SessionOutcome::Skipped
        };
        let record = self.record(s, outcome);
        if completed && prior == SessionKind::Work {
            s.completed += 1;
        }
        self.transition(s, completed).await;
        record
    }
    async fn transition(&self, s: &mut State, completed: bool) {
        let prior = s.session;
        let config = self.config.read().await;
        s.session = match prior {
            SessionKind::Work => {
                if completed
                    && s.completed > 0
                    && s.completed.is_multiple_of(config.long_break_interval)
                {
                    SessionKind::LongBreak
                } else {
                    SessionKind::ShortBreak
                }
            }
            _ => SessionKind::Work,
        };
        s.duration = config.seconds(s.session);
        s.remaining = s.duration;
        s.running = if s.session == SessionKind::Work {
            config.auto_start_work
        } else {
            config.auto_start_breaks
        };
        s.anchor = self.clock.monotonic_now();
        s.started = if s.running {
            Some(self.clock.wall_now())
        } else {
            None
        };
        s.id = Uuid::new_v4();
        s.warnings_sent.clear();
        s.idle_paused = false;
        s.wall_clock_changed = false;
        s.recovered = false;
        s.finished = false;
        s.last_checkpoint_wall = self.clock.wall_now();
        s.last_checkpoint_mono = self.clock.monotonic_now();
        if s.session != SessionKind::Work && s.running {
            let _ = self
                .events
                .send(CoreEvent::BreakStarted { session: s.session });
        }
        if s.running {
            let _ = self.events.send(CoreEvent::SessionStarted {
                session: s.session,
                session_id: s.id,
                duration_seconds: s.duration,
                task: s.task.clone(),
            });
        } else {
            let _ = self
                .events
                .send(CoreEvent::SessionSelected { session: s.session });
        }
    }
    fn record(&self, s: &State, outcome: SessionOutcome) -> SessionRecord {
        SessionRecord {
            session_id: s.id,
            session: s.session,
            started_at: s.started,
            ended_at: self.clock.wall_now(),
            actual_duration_seconds: s
                .duration
                .saturating_sub(s.status(self.clock.monotonic_now()).remaining_seconds),
            configured_duration_seconds: s.duration,
            outcome,
            task: s.task.clone(),
        }
    }
    pub async fn tick(&self) -> anyhow::Result<()> {
        let mut s = self.state.lock().await;
        self.roll_day(&mut s).await;
        if s.running && s.status(self.clock.monotonic_now()).remaining_seconds == 0 {
            let record = self.complete_current(&mut s).await;
            drop(s);
            self.persist_record(record.clone()).await?;
            let _ = self.events.send(CoreEvent::SessionCompleted { record });
            return Ok(());
        } else if s.running {
            let remaining = s.status(self.clock.monotonic_now()).remaining_seconds;
            let thresholds = self.config.read().await.countdown_warning_seconds.clone();
            for threshold in thresholds {
                if s.duration > threshold
                    && remaining <= threshold
                    && !s.warnings_sent.contains(&threshold)
                {
                    s.warnings_sent.push(threshold);
                    let _ = self.events.send(CoreEvent::TimerWarning {
                        remaining_seconds: threshold,
                    });
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn controls_and_cycle() {
        let c = AppCore::new(
            TimerConfig {
                work_minutes: 1,
                short_break_minutes: 1,
                long_break_minutes: 1,
                long_break_interval: 2,
                ..Default::default()
            },
            None,
        );
        let s = c.command(Command::Start).await.unwrap();
        assert!(s.running);
        let s = c.command(Command::Pause).await.unwrap();
        assert!(!s.running);
        let s = c.command(Command::Skip).await.unwrap();
        assert_eq!(s.session, SessionKind::ShortBreak);
        assert_eq!(s.completed_work_sessions, 0);
        let s = c.command(Command::Skip).await.unwrap();
        assert_eq!(s.session, SessionKind::Work);
        assert_eq!(s.completed_work_sessions, 0);
    }
    fn idle_state(completed: u32, cycle_day: Option<NaiveDate>, now: DateTime<Utc>) -> Persisted {
        Persisted {
            session: SessionKind::Work,
            remaining_seconds: 25 * 60,
            duration_seconds: 25 * 60,
            running: false,
            completed_work_sessions: completed,
            task: None,
            started_at: None,
            wall_clock_changed: false,
            recovered: false,
            finished: false,
            boot_id: Some("manual-boot".into()),
            boot_time_millis: Some(0),
            warnings_sent: Vec::new(),
            saved_at: now,
            session_id: Uuid::new_v4(),
            cycle_day,
        }
    }

    #[tokio::test]
    async fn the_cycle_can_be_reset_and_restarts_each_day() {
        let clock = Arc::new(crate::clock::ManualClock::new(Utc::now()));
        let now = clock.wall_now();
        let today = now.with_timezone(&Local).date_naive();

        // Reset by command.
        let core = AppCore::new_with_clock(
            TimerConfig::default(),
            Some(idle_state(13, Some(today), now)),
            clock.clone(),
        );
        assert_eq!(core.status().await.cycle_position, 2);
        let status = core.command(Command::ResetCycle).await.unwrap();
        assert_eq!((status.completed_work_sessions, status.cycle_position), (0, 1));

        // A count from yesterday starts over on the first tick of a new day.
        let yesterday = today.pred_opt().unwrap();
        let core = AppCore::new_with_clock(
            TimerConfig::default(),
            Some(idle_state(6, Some(yesterday), now)),
            clock.clone(),
        );
        core.tick().await.unwrap();
        assert_eq!(core.status().await.completed_work_sessions, 0);
        assert_eq!(core.persisted().await.cycle_day, Some(today));

        // ...unless daily resets are off, and a count without a day is adopted, not reset.
        let keep = TimerConfig {
            reset_cycle_daily: false,
            ..Default::default()
        };
        let core = AppCore::new_with_clock(keep, Some(idle_state(6, Some(yesterday), now)), clock.clone());
        core.tick().await.unwrap();
        assert_eq!(core.status().await.completed_work_sessions, 6);
        let core = AppCore::new_with_clock(TimerConfig::default(), Some(idle_state(6, None, now)), clock.clone());
        core.tick().await.unwrap();
        assert_eq!(core.status().await.completed_work_sessions, 6);

        // Crossing midnight while open resets too.
        clock.shift_wall(chrono::Duration::days(1));
        core.tick().await.unwrap();
        assert_eq!(core.status().await.completed_work_sessions, 0);
    }

    #[tokio::test]
    async fn recovery_completes_once_and_schedules_long_break() {
        let clock = Arc::new(crate::clock::ManualClock::new(Utc::now()));
        let now = clock.wall_now();
        let config = TimerConfig {
            long_break_interval: 2,
            ..Default::default()
        };
        let recovered = Persisted {
            session: SessionKind::Work,
            remaining_seconds: 0,
            duration_seconds: 25 * 60,
            running: true,
            completed_work_sessions: 1,
            task: None,
            started_at: Some(now),
            wall_clock_changed: false,
            recovered: false,
            finished: false,
            boot_id: Some("manual-boot".into()),
            boot_time_millis: Some(0),
            warnings_sent: Vec::new(),
            saved_at: now,
            session_id: Uuid::new_v4(),
            cycle_day: None,
        };
        let core = AppCore::new_with_clock(config, Some(recovered), clock);
        let status = core.status().await;
        assert_eq!(status.session, SessionKind::LongBreak);
        assert_eq!(status.completed_work_sessions, 2);
        assert_eq!(status.remaining_seconds, 15 * 60);
        assert!(!status.recovered);
    }
    #[tokio::test]
    async fn monotonic_countdown_ignores_wall_clock_changes_and_warns_once() {
        let clock = Arc::new(crate::clock::ManualClock::new(Utc::now()));
        let core = AppCore::new_with_clock(
            TimerConfig {
                work_minutes: 1,
                ..Default::default()
            },
            None,
            clock.clone(),
        );
        let mut events = core.subscribe();
        core.command(Command::Start).await.unwrap();
        clock.advance(Duration::from_secs(30));
        clock.shift_wall(chrono::Duration::hours(-5));
        core.tick().await.unwrap();
        assert_eq!(core.status().await.remaining_seconds, 30);
        assert!(matches!(
            events.recv().await.unwrap(),
            CoreEvent::SessionStarted {
                session: SessionKind::Work,
                ..
            }
        ));
        assert!(matches!(
            events.recv().await.unwrap(),
            CoreEvent::TimerWarning {
                remaining_seconds: 30
            }
        ));
        clock.advance(Duration::from_secs(10));
        core.tick().await.unwrap();
        assert_eq!(core.status().await.remaining_seconds, 20);
        assert!(matches!(
            events.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        let persisted = core.persisted().await;
        assert!(persisted.wall_clock_changed);
        let recovered = AppCore::new_with_clock(
            TimerConfig {
                work_minutes: 1,
                ..Default::default()
            },
            Some(persisted),
            clock.clone(),
        );
        let mut recovered_events = recovered.subscribe();
        assert!(recovered.status().await.running);
        assert_eq!(recovered.status().await.remaining_seconds, 20);
        recovered.tick().await.unwrap();
        assert!(matches!(
            recovered_events.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
    }

    #[tokio::test]
    async fn custom_countdown_warning_thresholds_fire_at_configured_times() {
        let clock = Arc::new(crate::clock::ManualClock::new(Utc::now()));
        let core = AppCore::new_with_clock(
            TimerConfig {
                work_minutes: 1,
                countdown_warning_seconds: vec![40, 20],
                ..Default::default()
            },
            None,
            clock.clone(),
        );
        let mut events = core.subscribe();
        core.command(Command::Start).await.unwrap();
        let _ = events.recv().await.unwrap();
        clock.advance(Duration::from_secs(20));
        core.tick().await.unwrap();
        assert!(matches!(
            events.recv().await.unwrap(),
            CoreEvent::TimerWarning {
                remaining_seconds: 40
            }
        ));
        clock.advance(Duration::from_secs(20));
        core.tick().await.unwrap();
        assert!(matches!(
            events.recv().await.unwrap(),
            CoreEvent::TimerWarning {
                remaining_seconds: 20
            }
        ));
        assert_eq!(core.persisted().await.warnings_sent, vec![40, 20]);
    }

    #[tokio::test]
    async fn recovery_uses_boot_clock_when_wall_clock_moves_backwards() {
        let clock = Arc::new(crate::clock::ManualClock::new(Utc::now()));
        let config = TimerConfig {
            work_minutes: 1,
            ..Default::default()
        };
        let core = AppCore::new_with_clock(config.clone(), None, clock.clone());
        core.command(Command::Start).await.unwrap();
        clock.advance(Duration::from_secs(10));
        let checkpoint = core.persisted().await;
        assert_eq!(checkpoint.remaining_seconds, 50);

        // The same boot's monotonic clock remains trustworthy even if wall time changes.
        clock.shift_wall(chrono::Duration::hours(-1));
        let recovered = AppCore::new_with_clock(config, Some(checkpoint), clock);
        let status = recovered.status().await;
        assert!(status.running);
        assert_eq!(status.remaining_seconds, 50);
    }

    #[tokio::test]
    async fn recovery_pauses_across_reboot_instead_of_trusting_wall_downtime() {
        let clock = Arc::new(crate::clock::ManualClock::new(Utc::now()));
        let config = TimerConfig {
            work_minutes: 1,
            ..Default::default()
        };
        let core = AppCore::new_with_clock(config.clone(), None, clock.clone());
        core.command(Command::Start).await.unwrap();
        clock.advance(Duration::from_secs(10));
        let mut checkpoint = core.persisted().await;
        checkpoint.boot_id = Some("previous-system-boot".into());
        clock.shift_wall(chrono::Duration::hours(3));

        let recovered = AppCore::new_with_clock(config, Some(checkpoint), clock);
        let status = recovered.status().await;
        assert!(!status.running);
        assert!(status.recovered);
        assert_eq!(status.remaining_seconds, 50);
    }

    #[tokio::test]
    async fn recovered_session_can_be_discarded_and_is_recorded_as_abandoned() {
        let clock = Arc::new(crate::clock::ManualClock::new(Utc::now()));
        let config = TimerConfig {
            work_minutes: 1,
            ..Default::default()
        };
        let saved_at = clock.wall_now();
        let persisted = Persisted {
            session: SessionKind::Work,
            remaining_seconds: 40,
            duration_seconds: 60,
            running: true,
            completed_work_sessions: 0,
            task: Some("Read".into()),
            started_at: Some(saved_at),
            wall_clock_changed: false,
            recovered: false,
            finished: false,
            boot_id: None,
            boot_time_millis: None,
            warnings_sent: Vec::new(),
            saved_at,
            session_id: Uuid::new_v4(),
            cycle_day: None,
        };
        let core = AppCore::new_with_clock(config, Some(persisted), clock);
        assert!(core.status().await.recovered);
        let (tx, mut rx) = mpsc::channel(1);
        core.set_session_recorder(tx);
        let saved = tokio::spawn(async move {
            let (record, ack) = rx.recv().await.unwrap();
            ack.send(Ok(())).unwrap();
            record
        });
        let status = core.command(Command::DiscardRecovery).await.unwrap();
        let record = saved.await.unwrap();
        assert_eq!(record.outcome, SessionOutcome::Abandoned);
        assert_eq!(record.actual_duration_seconds, 20);
        assert!(!status.recovered);
        assert!(!status.running);
        assert_eq!(status.remaining_seconds, 60);
    }
    #[tokio::test]
    async fn completion_is_recorded_once_with_actual_duration() {
        let clock = Arc::new(crate::clock::ManualClock::new(Utc::now()));
        let core = AppCore::new_with_clock(
            TimerConfig {
                work_minutes: 1,
                ..Default::default()
            },
            None,
            clock.clone(),
        );
        let mut events = core.subscribe();
        core.command(Command::Start).await.unwrap();
        clock.advance(Duration::from_secs(60));
        core.tick().await.unwrap();
        let mut completed = 0;
        loop {
            match events.try_recv() {
                Ok(CoreEvent::SessionCompleted { record }) => {
                    completed += 1;
                    assert_eq!(record.actual_duration_seconds, 60);
                    assert_eq!(record.outcome, SessionOutcome::Completed);
                }
                Ok(_) => {}
                Err(broadcast::error::TryRecvError::Empty) => break,
                Err(error) => panic!("unexpected broadcast error: {error}"),
            }
        }
        assert_eq!(completed, 1);
        assert_eq!(core.status().await.completed_work_sessions, 1);
        core.tick().await.unwrap();
        assert_eq!(core.status().await.completed_work_sessions, 1);
    }

    #[tokio::test]
    async fn disabled_auto_transition_keeps_completed_session_until_next_or_restart() {
        let clock = Arc::new(crate::clock::ManualClock::new(Utc::now()));
        let config = TimerConfig {
            work_minutes: 1,
            auto_transition: false,
            ..Default::default()
        };
        let core = AppCore::new_with_clock(config.clone(), None, clock.clone());
        let mut events = core.subscribe();
        core.command(Command::Start).await.unwrap();
        clock.advance(Duration::from_secs(60));
        core.tick().await.unwrap();
        let status = core.status().await;
        assert!(status.finished);
        assert!(!status.running);
        assert_eq!(status.session, SessionKind::Work);
        assert_eq!(status.remaining_seconds, 0);
        assert_eq!(status.completed_work_sessions, 1);
        let mut completions = 0;
        while let Ok(event) = events.try_recv() {
            if matches!(event, CoreEvent::SessionCompleted { .. }) {
                completions += 1;
            }
        }
        assert_eq!(completions, 1);

        let restored = AppCore::new_with_clock(config, Some(core.persisted().await), clock);
        let status = restored.status().await;
        assert!(status.finished);
        assert!(!status.recovered);
        let next = restored.command(Command::Next).await.unwrap();
        assert_eq!(next.session, SessionKind::ShortBreak);
        assert!(!next.finished);

        let restart_clock = Arc::new(crate::clock::ManualClock::new(Utc::now()));
        let restart_core = AppCore::new_with_clock(
            TimerConfig {
                work_minutes: 1,
                auto_transition: false,
                ..Default::default()
            },
            None,
            restart_clock.clone(),
        );
        restart_core.command(Command::Start).await.unwrap();
        restart_clock.advance(Duration::from_secs(60));
        restart_core.tick().await.unwrap();
        let restarted = restart_core.command(Command::Start).await.unwrap();
        assert!(restarted.running);
        assert!(!restarted.finished);
        assert_eq!(restarted.remaining_seconds, 60);
    }

    #[tokio::test]
    async fn concurrent_expiry_ticks_publish_only_one_completion() {
        let clock = Arc::new(crate::clock::ManualClock::new(Utc::now()));
        let core = AppCore::new_with_clock(
            TimerConfig {
                work_minutes: 1,
                ..Default::default()
            },
            None,
            clock.clone(),
        );
        let mut events = core.subscribe();
        core.command(Command::Start).await.unwrap();
        clock.advance(Duration::from_secs(60));
        let mut jobs = tokio::task::JoinSet::new();
        for _ in 0..16 {
            let core = core.clone();
            jobs.spawn(async move { core.tick().await.unwrap() });
        }
        while jobs.join_next().await.is_some() {}
        let mut completions = 0;
        while let Ok(event) = events.try_recv() {
            if matches!(event, CoreEvent::SessionCompleted { .. }) {
                completions += 1;
            }
        }
        assert_eq!(completions, 1);
        assert_eq!(core.status().await.completed_work_sessions, 1);
    }

    #[tokio::test]
    async fn automatic_transition_starts_break_and_only_completed_work_counts() {
        let clock = Arc::new(crate::clock::ManualClock::new(Utc::now()));
        let core = AppCore::new_with_clock(
            TimerConfig {
                work_minutes: 1,
                short_break_minutes: 2,
                long_break_minutes: 3,
                long_break_interval: 1,
                auto_start_breaks: true,
                ..Default::default()
            },
            None,
            clock.clone(),
        );
        core.command(Command::Start).await.unwrap();
        clock.advance(Duration::from_secs(60));
        core.tick().await.unwrap();
        let status = core.status().await;
        assert_eq!(status.session, SessionKind::LongBreak);
        assert!(status.running);
        assert_eq!(status.completed_work_sessions, 1);

        core.command(Command::Skip).await.unwrap();
        let status = core.status().await;
        assert_eq!(status.session, SessionKind::Work);
        assert_eq!(status.completed_work_sessions, 1);
    }

    #[tokio::test]
    async fn paused_break_selection_is_not_reported_as_a_break_start() {
        let core = AppCore::new(
            TimerConfig {
                work_minutes: 1,
                auto_start_breaks: false,
                ..Default::default()
            },
            None,
        );
        let mut events = core.subscribe();
        core.command(Command::SetTask(Some("Review".into())))
            .await
            .unwrap();
        core.command(Command::Start).await.unwrap();
        let started = events.try_recv().unwrap();
        match started {
            CoreEvent::TaskChanged { .. } => {}
            other => panic!("expected task change, got {other:?}"),
        }
        match events.try_recv().unwrap() {
            CoreEvent::SessionStarted {
                session: SessionKind::Work,
                duration_seconds: 60,
                task: Some(task),
                ..
            } => assert_eq!(task, "Review"),
            other => panic!("expected work start, got {other:?}"),
        }
        core.command(Command::Skip).await.unwrap();
        assert_eq!(core.status().await.session, SessionKind::ShortBreak);
        assert!(!core.status().await.running);
        while let Ok(event) = events.try_recv() {
            assert!(!matches!(event, CoreEvent::BreakStarted { .. }));
        }
        core.command(Command::Start).await.unwrap();
        assert!(matches!(
            events.try_recv(),
            Ok(CoreEvent::BreakStarted {
                session: SessionKind::ShortBreak
            })
        ));
        assert!(matches!(
            events.try_recv(),
            Ok(CoreEvent::SessionStarted {
                session: SessionKind::ShortBreak,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn pause_excludes_paused_time_and_reset_records_interruption() {
        let clock = Arc::new(crate::clock::ManualClock::new(Utc::now()));
        let core = AppCore::new_with_clock(
            TimerConfig {
                work_minutes: 1,
                ..Default::default()
            },
            None,
            clock.clone(),
        );
        let (tx, mut rx) = mpsc::channel(2);
        core.set_session_recorder(tx);
        let saved = tokio::spawn(async move {
            let (record, ack) = rx.recv().await.unwrap();
            ack.send(Ok(())).unwrap();
            record
        });
        core.command(Command::Start).await.unwrap();
        clock.advance(Duration::from_secs(12));
        core.command(Command::Pause).await.unwrap();
        clock.advance(Duration::from_secs(600));
        assert_eq!(core.status().await.remaining_seconds, 48);
        core.command(Command::Reset).await.unwrap();
        let record = saved.await.unwrap();
        assert_eq!(record.outcome, SessionOutcome::Interrupted);
        assert_eq!(record.actual_duration_seconds, 12);
        assert_eq!(core.status().await.remaining_seconds, 60);
    }
}
