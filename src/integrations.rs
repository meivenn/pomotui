//! Optional Linux desktop notifications and audio. These helpers never run in the timer engine.
use crate::{
    core::{CoreEvent, SessionKind},
    storage::AppConfig,
};
use std::{path::PathBuf, time::Duration};
use tokio::{process::Command, sync::broadcast};

pub fn spawn_idle_monitor(
    core: std::sync::Arc<crate::AppCore>,
    config: crate::storage::IdleDetectionConfig,
    daemon: bool,
) {
    if !config.enabled {
        return;
    }
    let session_type = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
    let desktop = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let hyprland =
        std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() || desktop.contains("hyprland");
    if session_type.eq_ignore_ascii_case("x11") {
        tokio::spawn(run_x11_idle(core, config));
    } else if daemon
        && (session_type.eq_ignore_ascii_case("wayland")
            || hyprland
            || std::env::var_os("SWAYSOCK").is_some())
    {
        if hyprland {
            tokio::spawn(run_hyprland_idle(config));
        } else {
            tokio::spawn(run_wayland_idle(config));
        }
    } else {
        tracing::warn!(
            "idle detection is enabled, but no supported X11/Wayland idle monitor is available"
        );
    }
}
async fn run_hyprland_idle(config: crate::storage::IdleDetectionConfig) {
    let executable = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            tracing::warn!(%error, "cannot locate Pomotui for Hyprland idle callbacks");
            return;
        }
    };
    let config_path = crate::storage::state_dir().join("hypridle-pomotui.conf");
    let generated = hypridle_config(&executable, &config);
    let write_result = (|| -> anyhow::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let directory = crate::storage::state_dir();
        std::fs::create_dir_all(&directory)?;
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))?;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&config_path)?;
        file.write_all(generated.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_result {
        tracing::warn!(%error, "could not write Pomotui hypridle configuration");
        return;
    }
    loop {
        let child = Command::new("hypridle")
            .arg("--config")
            .arg(&config_path)
            .kill_on_drop(true)
            .status();
        match tokio::time::timeout(Duration::from_secs(24 * 60 * 60), child).await {
            Ok(Ok(status)) => tracing::warn!(%status, "hypridle stopped; retrying idle monitor"),
            Ok(Err(error)) => {
                tracing::warn!(%error, "hypridle unavailable; Hyprland idle pausing disabled");
                return;
            }
            Err(_) => {}
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}

fn hypridle_config(
    executable: &std::path::Path,
    config: &crate::storage::IdleDetectionConfig,
) -> String {
    let quoted = format!("'{}'", executable.to_string_lossy().replace('\'', "'\\''"));
    let pause = format!("{quoted} idle pause");
    let seconds = config.pause_after_minutes * 60;
    let resume = if config.resume_after_idle {
        format!("\n  on-resume = {quoted} idle resume")
    } else {
        String::new()
    };
    format!("listener {{\n  timeout = {seconds}\n  on-timeout = {pause}{resume}\n}}\n")
}

async fn run_x11_idle(
    core: std::sync::Arc<crate::AppCore>,
    config: crate::storage::IdleDetectionConfig,
) {
    let threshold = u64::from(config.pause_after_minutes) * 60_000;
    let mut paused_for_idle = false;
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let output = Command::new("xprintidle").output().await;
        let idle_ms = match output {
            Ok(output) if output.status.success() => String::from_utf8_lossy(&output.stdout)
                .trim()
                .parse::<u64>()
                .ok(),
            Ok(_) => None,
            Err(error) => {
                tracing::warn!(%error,"xprintidle unavailable; idle pausing disabled");
                return;
            }
        };
        let Some(idle_ms) = idle_ms else { continue };
        if idle_ms >= threshold && !paused_for_idle {
            if core.status().await.running {
                if let Err(error) = core.command(crate::Command::IdlePause).await {
                    tracing::warn!(%error,"could not pause Pomotui after inactivity")
                } else {
                    paused_for_idle = true;
                }
            }
        } else if idle_ms < threshold && paused_for_idle {
            if let Err(error) = core
                .command(crate::Command::IdleResume {
                    resume: config.resume_after_idle,
                })
                .await
            {
                tracing::warn!(%error,"could not restore Pomotui idle state")
            }
            paused_for_idle = false;
        }
    }
}
async fn run_wayland_idle(config: crate::storage::IdleDetectionConfig) {
    let executable = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            tracing::warn!(%error,"cannot locate pomotui for swayidle callbacks");
            return;
        }
    };
    let quoted = format!("'{}'", executable.to_string_lossy().replace('\'', "'\\''"));
    let pause = format!("{quoted} idle pause");
    let resume = format!("{quoted} idle resume");
    let seconds = (config.pause_after_minutes * 60).to_string();
    loop {
        let child = Command::new("swayidle")
            .arg("-w")
            .arg("timeout")
            .arg(&seconds)
            .arg(&pause)
            .arg("resume")
            .arg(&resume)
            .kill_on_drop(true)
            .status();
        match tokio::time::timeout(Duration::from_secs(60 * 60 * 24), child).await {
            Ok(Ok(status)) => tracing::warn!(%status,"swayidle stopped; retrying idle monitor"),
            Ok(Err(error)) => {
                tracing::warn!(%error,"swayidle unavailable; idle pausing disabled");
                return;
            }
            Err(_) => {}
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}

/// How long to wait for the rest of a transition's events. A session that ends and auto-starts
/// the next one emits the next session's start and the previous session's completion back to
/// back; they are delivered well inside this window.
const TRANSITION_WINDOW: Duration = Duration::from_millis(250);

pub async fn run_events(mut events: broadcast::Receiver<CoreEvent>) {
    loop {
        let first = match events.recv().await {
            Ok(event) => event,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => break,
        };
        let mut batch = vec![first];
        let mut closed = false;
        let deadline = tokio::time::Instant::now() + TRANSITION_WINDOW;
        loop {
            match tokio::time::timeout_at(deadline, events.recv()).await {
                Ok(Ok(event)) => batch.push(event),
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(broadcast::error::RecvError::Closed)) => {
                    closed = true;
                    break;
                }
                Err(_) => break,
            }
        }
        let config = crate::storage::load_app_config().unwrap_or_default();
        for (title, body) in notifications(&batch, &config) {
            notify(&title, &body, &config).await;
        }
        for event in batch {
            match event {
                CoreEvent::SessionCompleted { record } => {
                    let sound = completion_sound(&config, record.session);
                    let hook = if record.session == SessionKind::Work {
                        config.hooks.on_work_complete.clone()
                    } else {
                        config.hooks.on_break_complete.clone()
                    };
                    if let Some(path) = hook {
                        tokio::spawn(run_hook(path, record));
                    }
                    if config.notifications.sound_enabled
                        && let Some(path) = sound
                    {
                        play(path, config.audio.volume).await;
                    }
                }
                CoreEvent::SessionStarted {
                    session,
                    session_id,
                    duration_seconds,
                    task,
                } => {
                    if let Some(path) = config.hooks.on_session_start.clone() {
                        tokio::spawn(run_start_hook(
                            path,
                            session,
                            session_id,
                            duration_seconds,
                            task,
                        ));
                    }
                }
                _ => {}
            }
        }
        if closed {
            break;
        }
    }
}

fn completion_text(session: SessionKind) -> (&'static str, &'static str) {
    match session {
        SessionKind::Work => (
            "Pomodoro complete",
            "Focus session finished. Time for a break.",
        ),
        SessionKind::ShortBreak => ("Short break finished", "Ready to focus again?"),
        SessionKind::LongBreak => ("Long break finished", "Ready to focus again?"),
    }
}

fn start_text(session: SessionKind) -> (&'static str, &'static str) {
    match session {
        SessionKind::Work => ("Focus session started", "Time to focus."),
        SessionKind::ShortBreak => ("Short break started", "Take a few minutes to recharge."),
        SessionKind::LongBreak => ("Long break started", "Step away and take a longer break."),
    }
}

/// Desktop notifications for one batch of events. A completion and the automatic start of the
/// next session are one transition and produce one notification.
fn notifications(batch: &[CoreEvent], config: &AppConfig) -> Vec<(String, String)> {
    let settings = &config.notifications;
    let mut out = Vec::new();
    if !settings.enabled {
        return out;
    }
    let completed = batch.iter().find_map(|event| match event {
        CoreEvent::SessionCompleted { record } => Some(record.session),
        _ => None,
    });
    // Breaks announce themselves through `BreakStarted`; their `SessionStarted` is not separate.
    let started = batch.iter().find_map(|event| match event {
        CoreEvent::BreakStarted { session } => Some(*session),
        CoreEvent::SessionStarted {
            session: SessionKind::Work,
            ..
        } => Some(SessionKind::Work),
        _ => None,
    });
    match (completed, started) {
        (Some(done), Some(next)) => {
            let (title, _) = completion_text(done);
            let (next_title, next_body) = start_text(next);
            out.push((title.to_string(), format!("{next_title}. {next_body}")));
        }
        (Some(done), None) => {
            let (title, body) = completion_text(done);
            out.push((title.to_string(), body.to_string()));
        }
        (None, Some(next)) => {
            let (title, body) = start_text(next);
            out.push((title.to_string(), body.to_string()));
        }
        (None, None) => {}
    }
    for event in batch {
        match event {
            CoreEvent::TimerWarning { remaining_seconds } if settings.countdown_warnings => {
                let label = match remaining_seconds {
                    300 => "5 minutes".to_string(),
                    60 => "1 minute".to_string(),
                    30 => "30 seconds".to_string(),
                    value => format!("{value} seconds"),
                };
                out.push(("Pomodoro timer".into(), format!("{label} remaining.")));
            }
            CoreEvent::TimerRecovered => out.push((
                "Pomotui timer recovered".into(),
                "The previous timer state was restored.".into(),
            )),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod notification_tests {
    use super::*;
    use crate::core::{SessionOutcome, SessionRecord};

    fn completed(session: SessionKind) -> CoreEvent {
        CoreEvent::SessionCompleted {
            record: SessionRecord {
                session_id: uuid::Uuid::new_v4(),
                session,
                started_at: None,
                ended_at: chrono::Utc::now(),
                actual_duration_seconds: 60,
                configured_duration_seconds: 60,
                outcome: SessionOutcome::Completed,
                task: None,
            },
        }
    }

    fn started(session: SessionKind) -> CoreEvent {
        CoreEvent::SessionStarted {
            session,
            session_id: uuid::Uuid::new_v4(),
            duration_seconds: 60,
            task: None,
        }
    }

    #[test]
    fn an_automatic_transition_sends_one_notification() {
        let config = AppConfig::default();
        // The engine emits the next session's start before the previous session's completion.
        let into_break = [
            CoreEvent::BreakStarted {
                session: SessionKind::ShortBreak,
            },
            started(SessionKind::ShortBreak),
            completed(SessionKind::Work),
        ];
        assert_eq!(
            notifications(&into_break, &config),
            vec![(
                "Pomodoro complete".to_string(),
                "Short break started. Take a few minutes to recharge.".to_string()
            )]
        );
        let into_work = [started(SessionKind::Work), completed(SessionKind::ShortBreak)];
        assert_eq!(
            notifications(&into_work, &config),
            vec![(
                "Short break finished".to_string(),
                "Focus session started. Time to focus.".to_string()
            )]
        );
    }

    #[test]
    fn single_events_keep_their_own_notification() {
        let config = AppConfig::default();
        assert_eq!(notifications(&[completed(SessionKind::LongBreak)], &config).len(), 1);
        let manual_break = [
            CoreEvent::BreakStarted {
                session: SessionKind::LongBreak,
            },
            started(SessionKind::LongBreak),
        ];
        assert_eq!(
            notifications(&manual_break, &config),
            vec![(
                "Long break started".to_string(),
                "Step away and take a longer break.".to_string()
            )]
        );
        let mut disabled = AppConfig::default();
        disabled.notifications.enabled = false;
        assert!(notifications(&manual_break, &disabled).is_empty());
    }
}

fn completion_sound(config: &AppConfig, session: SessionKind) -> Option<String> {
    match session {
        SessionKind::Work => config.audio.work_complete.clone(),
        SessionKind::ShortBreak => config.audio.break_complete.clone(),
        SessionKind::LongBreak => config
            .audio
            .long_break_complete
            .clone()
            .or(config.audio.break_complete.clone()),
    }
}

async fn run_hook(path: String, record: crate::core::SessionRecord) {
    let mut command = hook_command(path, record.session, record.session_id, record.task);
    command
        .env(
            "POMOTUI_ACTUAL_DURATION_SECONDS",
            record.actual_duration_seconds.to_string(),
        )
        .env(
            "POMOTUI_CONFIGURED_DURATION_SECONDS",
            record.configured_duration_seconds.to_string(),
        );
    execute_hook(command).await;
}

async fn run_start_hook(
    path: String,
    session: SessionKind,
    session_id: uuid::Uuid,
    duration_seconds: u64,
    task: Option<String>,
) {
    let mut command = hook_command(path, session, session_id, task);
    command.env("POMOTUI_ACTUAL_DURATION_SECONDS", "0").env(
        "POMOTUI_CONFIGURED_DURATION_SECONDS",
        duration_seconds.to_string(),
    );
    execute_hook(command).await;
}

fn hook_command(
    path: String,
    session: SessionKind,
    session_id: uuid::Uuid,
    task: Option<String>,
) -> Command {
    let executable = expand_path(path);
    let session = match session {
        SessionKind::Work => "work",
        SessionKind::ShortBreak => "short_break",
        SessionKind::LongBreak => "long_break",
    };
    let mut command = Command::new(executable);
    command
        .env("POMOTUI_SESSION_TYPE", session)
        .env("POMOTUI_SESSION_ID", session_id.to_string())
        .env("POMOTUI_TASK", task.unwrap_or_default())
        .kill_on_drop(true);
    command
}

async fn execute_hook(mut command: Command) {
    let child = command.status();
    match tokio::time::timeout(Duration::from_secs(15), child).await {
        Ok(Ok(status)) if status.success() => {}
        Ok(Ok(status)) => tracing::warn!(%status,"Pomotui completion hook failed"),
        Ok(Err(error)) => tracing::warn!(%error,"could not start Pomotui completion hook"),
        Err(_) => tracing::warn!("Pomotui completion hook timed out"),
    }
}

async fn notify(title: &str, body: &str, config: &AppConfig) -> bool {
    let urgency = match config.notifications.urgency.as_str() {
        "low" => "low",
        "critical" => "critical",
        _ => "normal",
    };
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        Command::new("notify-send")
            .arg("--app-name=Pomotui")
            .arg("--icon=alarm")
            .arg(format!("--urgency={urgency}"))
            .arg(title)
            .arg(body)
            .kill_on_drop(true)
            .status(),
    )
    .await;
    match result {
        Ok(Ok(status)) if status.success() => true,
        Ok(Ok(status)) => {
            tracing::debug!(%status,"desktop notification command failed");
            false
        }
        Ok(Err(error)) => {
            tracing::debug!(%error,"desktop notifications unavailable");
            false
        }
        Err(_) => {
            tracing::debug!("desktop notification timed out");
            false
        }
    }
}
async fn play(path: String, volume: u8) -> bool {
    let path = expand_path(path);
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        Command::new("paplay")
            .arg(format!(
                "--volume={}",
                u32::from(volume.min(100)) * 65536 / 100
            ))
            .arg(path)
            .kill_on_drop(true)
            .status(),
    )
    .await;
    match result {
        Ok(Ok(status)) if status.success() => true,
        Ok(Ok(status)) => {
            tracing::debug!(%status,"audio playback failed");
            false
        }
        Ok(Err(error)) => {
            tracing::debug!(%error,"paplay unavailable");
            false
        }
        Err(_) => {
            tracing::debug!("audio playback timed out");
            false
        }
    }
}
pub async fn test_notification() -> bool {
    let config = crate::storage::load_app_config().unwrap_or_default();
    notify(
        "Pomotui test",
        "Desktop notifications are working.",
        &config,
    )
    .await
}
pub async fn test_audio(path: Option<String>) -> bool {
    let config = crate::storage::load_app_config().unwrap_or_default();
    match path.or(config.audio.work_complete) {
        Some(path) => play(path, config.audio.volume).await,
        None => false,
    }
}

#[cfg(test)]
mod audio_tests {
    use super::*;

    #[test]
    fn completion_sounds_can_be_configured_by_session_type() {
        let config = AppConfig {
            audio: crate::storage::AudioConfig {
                work_complete: Some("work.wav".into()),
                break_complete: Some("short.wav".into()),
                long_break_complete: Some("long.wav".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            completion_sound(&config, SessionKind::Work).as_deref(),
            Some("work.wav")
        );
        assert_eq!(
            completion_sound(&config, SessionKind::ShortBreak).as_deref(),
            Some("short.wav")
        );
        assert_eq!(
            completion_sound(&config, SessionKind::LongBreak).as_deref(),
            Some("long.wav")
        );
    }

    #[test]
    fn long_break_sound_falls_back_to_legacy_break_sound() {
        let config = AppConfig {
            audio: crate::storage::AudioConfig {
                break_complete: Some("break.wav".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            completion_sound(&config, SessionKind::LongBreak).as_deref(),
            Some("break.wav")
        );
    }

    #[test]
    fn hooks_receive_session_context_without_shell_parsing() {
        let id = uuid::Uuid::new_v4();
        let command = hook_command(
            "/bin/true".into(),
            SessionKind::LongBreak,
            id,
            Some("Study mathematics".into()),
        );
        assert_eq!(command.as_std().get_program(), "/bin/true");
        let env: std::collections::HashMap<_, _> = command
            .as_std()
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.map(|value| value.to_string_lossy().into_owned()),
                )
            })
            .collect();
        assert_eq!(
            env.get("POMOTUI_SESSION_TYPE").unwrap().as_deref(),
            Some("long_break")
        );
        assert_eq!(
            env.get("POMOTUI_SESSION_ID").unwrap().as_deref(),
            Some(id.to_string().as_str())
        );
        assert_eq!(
            env.get("POMOTUI_TASK").unwrap().as_deref(),
            Some("Study mathematics")
        );
    }
}
fn expand_path(value: String) -> PathBuf {
    if let Some(rest) = value.strip_prefix("~/") {
        dirs::home_dir().unwrap_or_default().join(rest)
    } else {
        PathBuf::from(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hypridle_config_uses_quoted_callbacks_and_explicit_resume_policy() {
        let executable = std::path::Path::new("/tmp/pomotui's test binary");
        let disabled = crate::storage::IdleDetectionConfig {
            enabled: true,
            pause_after_minutes: 7,
            resume_after_idle: false,
        };
        let config = hypridle_config(executable, &disabled);
        assert!(config.contains("timeout = 420"));
        assert!(config.contains("on-timeout = '/tmp/pomotui'\\''s test binary' idle pause"));
        assert!(!config.contains("on-resume"));

        let enabled = crate::storage::IdleDetectionConfig {
            resume_after_idle: true,
            ..disabled
        };
        assert!(hypridle_config(executable, &enabled).contains("on-resume ="));
    }
}
