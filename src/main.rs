use anyhow::Context;
use clap::{Parser, Subcommand};
use crossterm::{
    event::{
        self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
        MouseButton,
        MouseEventKind,
    },
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use pomotui::{AppCore, Command, CoreEvent, SessionKind, Status};
use ratatui::{Terminal, backend::CrosstermBackend};
use std::{
    io,
    time::{Duration, Instant},
};

mod tui;

#[derive(Parser)]
#[command(name = "pomotui", version, about = "A focused Linux Pomodoro timer")]
struct Args {
    #[arg(long)]
    compact: bool,
    #[arg(long)]
    stats: bool,
    #[arg(long)]
    config: bool,
    #[arg(long)]
    reset_stats: bool,
    #[command(subcommand)]
    command: Option<Cli>,
}
#[derive(Subcommand)]
enum Cli {
    Start,
    Pause,
    Resume,
    Reset,
    Skip,
    Next,
    Status {
        #[arg(long)]
        json: bool,
    },
    Config {
        #[arg(long)]
        show: bool,
        #[arg(long)]
        work_minutes: Option<u64>,
        #[arg(long)]
        short_break_minutes: Option<u64>,
        #[arg(long)]
        long_break_minutes: Option<u64>,
        #[arg(long)]
        long_break_interval: Option<u32>,
        #[arg(long, action=clap::ArgAction::Set)]
        auto_start_breaks: Option<bool>,
        #[arg(long, action=clap::ArgAction::Set)]
        auto_start_work: Option<bool>,
        #[arg(long, action=clap::ArgAction::Set)]
        auto_transition: Option<bool>,
        #[arg(long)]
        daily_pomodoros: Option<u32>,
        #[arg(long)]
        daily_focus_minutes: Option<u32>,
        #[arg(long)]
        weekly_pomodoros: Option<u32>,
        #[arg(long,action=clap::ArgAction::Set)]
        notifications_enabled: Option<bool>,
        #[arg(long,action=clap::ArgAction::Set)]
        countdown_warnings: Option<bool>,
        #[arg(long, value_delimiter = ',')]
        countdown_warning_seconds: Option<Vec<u64>>,
        #[arg(long,action=clap::ArgAction::Set)]
        sound_enabled: Option<bool>,
        #[arg(long)]
        audio_volume: Option<u8>,
        #[arg(long)]
        work_complete_sound: Option<String>,
        #[arg(long)]
        break_complete_sound: Option<String>,
        #[arg(long)]
        long_break_complete_sound: Option<String>,
        #[arg(long)]
        on_session_start_hook: Option<String>,
        #[arg(long)]
        urgency: Option<String>,
        #[arg(long,action=clap::ArgAction::Set)]
        idle_enabled: Option<bool>,
        #[arg(long)]
        idle_after_minutes: Option<u32>,
        #[arg(long,action=clap::ArgAction::Set)]
        idle_resume: Option<bool>,
    },
    Session {
        kind: String,
    },
    Idle {
        #[command(subcommand)]
        action: IdleCli,
    },
    History {
        #[arg(long)]
        date: Option<String>,
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        task: Option<String>,
    },
    Export {
        data: String,
        #[arg(long, default_value = "json")]
        format: String,
        #[arg(long)]
        output: Option<std::path::PathBuf>,
    },
    ImportConfig {
        file: std::path::PathBuf,
    },
    Test {
        #[command(subcommand)]
        system: TestCli,
    },
    Task {
        #[command(subcommand)]
        command: TaskCli,
    },
    Theme {
        #[command(subcommand)]
        command: ThemeCli,
    },
    Key {
        #[command(subcommand)]
        command: KeyCli,
    },
    Daemon {
        #[command(subcommand)]
        command: DaemonCli,
    },
}
#[derive(Subcommand)]
enum TaskCli {
    List,
    Add { name: String },
    Select { name: String },
    Rename { name: String, new_name: String },
    Delete { name: String },
    Complete { name: String },
    Reopen { name: String },
    Target { name: String, pomodoros: u32 },
}
#[derive(Subcommand)]
enum ThemeCli {
    List,
    Set { name: String },
}
#[derive(Subcommand)]
enum KeyCli {
    List,
    Set { action: String, key: String },
    Reset,
}
#[derive(Subcommand)]
enum DaemonCli {
    Start {
        #[arg(long)]
        foreground: bool,
    },
    Stop,
    Status,
}
#[derive(Subcommand)]
enum TestCli {
    Notifications,
    Sound {
        #[arg(long)]
        file: Option<String>,
    },
}
#[derive(Subcommand)]
enum IdleCli {
    Pause,
    Resume,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(io::stderr)
        .init();
    let a = Args::parse();
    if a.config {
        println!(
            "{}",
            pomotui::storage::config_dir().join("config.toml").display()
        );
        return Ok(());
    }
    if a.stats {
        let (report, config) = tokio::try_join!(
            cli_application_request(pomotui::application::ApplicationRequest::Statistics),
            cli_application_request(pomotui::application::ApplicationRequest::Configuration),
        )?;
        let pomotui::application::ApplicationResponse::Statistics(report) = report else {
            anyhow::bail!("unexpected statistics response")
        };
        let pomotui::application::ApplicationResponse::Configuration(config) = config else {
            anyhow::bail!("unexpected configuration response")
        };
        let daily = report.today;
        let week = report.week;
        let month = report.month;
        println!(
            "Today {:>2}/{} Pomodoros · {}/{} min · breaks {}/{} | 7 days: {}/{} Pomodoros · {} min · breaks {}/{} | This month: {} Pomodoros · {} min | Streak: {} days",
            daily.pomodoros,
            config.goals.daily_pomodoros,
            daily.focus_seconds / 60,
            config.goals.daily_focus_minutes,
            daily.short_breaks,
            daily.long_breaks,
            week.pomodoros,
            config.goals.weekly_pomodoros,
            week.focus_seconds / 60,
            week.short_breaks,
            week.long_breaks,
            month.pomodoros,
            month.focus_seconds / 60,
            report.current_streak
        );
        return Ok(());
    }
    if a.reset_stats {
        eprint!("Delete all Pomotui session history? [y/N] ");
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        if answer.trim().eq_ignore_ascii_case("y") || answer.trim().eq_ignore_ascii_case("yes") {
            let _ =
                cli_application_request(pomotui::application::ApplicationRequest::ResetStatistics)
                    .await?;
            println!("Session history cleared");
        } else {
            println!("No changes made");
        }
        return Ok(());
    }
    if let Some(cmd) = a.command {
        return cli(cmd).await;
    }
    let app_config = pomotui::storage::load_app_config()?;
    let path = pomotui::storage::socket_path();
    if path.exists() {
        match pomotui::ipc::request(&path, Command::Status).await {
            Ok(_) => {
                return tui(
                    None,
                    Some(path),
                    a.compact || app_config.appearance.compact_mode,
                    app_config,
                )
                .await;
            }
            Err(_) => {
                if pomotui::ipc::socket_is_active(&path).await {
                    anyhow::bail!(
                        "Pomotui daemon socket is active but did not respond; refusing to start a competing timer"
                    )
                }
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    // Single-instance protection: only one process may own the authoritative engine.
    let _engine_lock = acquire_engine_lock()?;
    let cfg = app_config.timer.clone();
    let state = pomotui::storage::load_state()?;
    let core = AppCore::new(cfg, state);
    persist_events(&core)?;
    pomotui::storage::save_state(&core.persisted().await)?;
    pomotui::integrations::spawn_idle_monitor(
        core.clone(),
        app_config.idle_detection.clone(),
        false,
    );
    let shutdown = core.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if let Err(error) = shutdown.tick().await {
                tracing::error!(%error,"timer session persistence failed");
            }
            if let Err(error) = pomotui::storage::save_state(&shutdown.persisted().await) {
                tracing::error!(%error, "timer state persistence failed");
            }
        }
    });
    tui(
        Some(core.clone()),
        None,
        a.compact || app_config.appearance.compact_mode,
        app_config,
    )
    .await?;
    pomotui::storage::save_state(&core.persisted().await)?;
    Ok(())
}
async fn cli(c: Cli) -> anyhow::Result<()> {
    use Cli::*;
    if let Config { show: true, .. } = &c {
        let response =
            cli_application_request(pomotui::application::ApplicationRequest::Configuration)
                .await?;
        let pomotui::application::ApplicationResponse::Configuration(config) = response else {
            anyhow::bail!("unexpected configuration response")
        };
        println!("{}", toml::to_string_pretty(&config)?);
        return Ok(());
    }
    if let ImportConfig { file } = &c {
        pomotui::storage::import_config(file)?;
        let config = pomotui::storage::load_app_config()?;
        if pomotui::ipc::socket_is_active(&pomotui::storage::socket_path()).await {
            let response = pomotui::ipc::request(
                &pomotui::storage::socket_path(),
                Command::Configure(config.timer),
            )
            .await?;
            anyhow::ensure!(response.success, "{}", response.error.unwrap_or_default());
        }
        println!("Configuration imported");
        return Ok(());
    }
    if let Export {
        data,
        format,
        output,
    } = &c
    {
        let content = match (data.as_str(), format.as_str()) {
            ("history", "json") => serde_json::to_string_pretty(&pomotui::storage::history()?)?,
            ("history", "csv") => history_csv(&pomotui::storage::history()?),
            ("tasks", "json") => serde_json::to_string_pretty(&pomotui::storage::tasks()?)?,
            ("tasks", "csv") => tasks_csv(&pomotui::storage::tasks()?),
            ("config", "toml") => toml::to_string_pretty(&pomotui::storage::load_app_config()?)?,
            _ => anyhow::bail!(
                "unsupported export: choose history/tasks with json/csv or config with toml"
            ),
        };
        if let Some(path) = output {
            std::fs::write(path, content)?;
        } else {
            println!("{content}");
        }
        return Ok(());
    }
    if let Test { system } = &c {
        let ok = match system {
            TestCli::Notifications => pomotui::integrations::test_notification().await,
            TestCli::Sound { file } => pomotui::integrations::test_audio(file.clone()).await,
        };
        anyhow::ensure!(
            ok,
            "test failed; check notify-send or paplay and the desktop notification/audio service"
        );
        println!("Test completed");
        return Ok(());
    }
    if let Task {
        command: TaskCli::List,
    } = &c
    {
        let tasks = match cli_application_request(pomotui::application::ApplicationRequest::Tasks(
            pomotui::application::TaskCommand::List,
        ))
        .await?
        {
            pomotui::application::ApplicationResponse::Tasks(tasks) => tasks,
            _ => anyhow::bail!("daemon returned an unexpected task response"),
        };
        if tasks.is_empty() {
            println!("No saved tasks.");
        }
        let history = pomotui::storage::history()?;
        for task in tasks {
            let completed = history
                .iter()
                .filter(|r| {
                    r.session == SessionKind::Work
                        && r.outcome == pomotui::core::SessionOutcome::Completed
                        && r.task.as_deref() == Some(&task.name)
                })
                .count();
            let goal = task
                .target_pomodoros
                .map(|n| format!("{completed}/{n}"))
                .unwrap_or_else(|| completed.to_string());
            println!(
                "{}  {goal} Pomodoros{}",
                task.name,
                if task.completed { "  ✓" } else { "" }
            );
        }
        return Ok(());
    }
    if let Theme {
        command: ThemeCli::List,
    } = &c
    {
        for theme in pomotui::themes::names() {
            println!("{theme}");
        }
        println!("custom");
        return Ok(());
    }
    if let Key { command } = &c {
        let mut config = pomotui::storage::load_app_config()?;
        match command {
            KeyCli::List => {
                let keys = &config.keybindings;
                println!(
                    "toggle={}\nreset={}\nskip={}\nnext={}\nwork={}\nshort_break={}\nlong_break={}\ntasks={}\nhistory={}\nstatistics={}\nsettings={}\nhelp={}\nquit={}",
                    keys.toggle,
                    keys.reset,
                    keys.skip,
                    keys.next,
                    keys.work,
                    keys.short_break,
                    keys.long_break,
                    keys.tasks,
                    keys.history,
                    keys.statistics,
                    keys.settings,
                    keys.help,
                    keys.quit
                );
                for (action, key) in &keys.extra {
                    println!("{action}={key}");
                }
            }
            KeyCli::Set { action, key } => {
                set_keybinding(&mut config.keybindings, action, key.clone())?;
                config.validate()?;
                pomotui::storage::save_app_config(&config)?;
                println!("Updated {action} shortcut");
            }
            KeyCli::Reset => {
                config.keybindings = pomotui::storage::KeyBindingsConfig::default();
                pomotui::storage::save_app_config(&config)?;
                println!("Restored default keyboard shortcuts");
            }
        }
        return Ok(());
    }
    if let Config {
        show: _,
        work_minutes,
        short_break_minutes,
        long_break_minutes,
        long_break_interval,
        auto_start_breaks,
        auto_start_work,
        auto_transition,
        daily_pomodoros,
        daily_focus_minutes,
        weekly_pomodoros,
        notifications_enabled,
        countdown_warnings,
        countdown_warning_seconds,
        sound_enabled,
        audio_volume,
        work_complete_sound,
        break_complete_sound,
        long_break_complete_sound,
        on_session_start_hook,
        urgency,
        idle_enabled,
        idle_after_minutes,
        idle_resume,
    } = &c
    {
        let mut config = pomotui::storage::load_app_config()?;
        if let Some(value) = work_minutes {
            config.timer.work_minutes = *value;
        }
        if let Some(value) = short_break_minutes {
            config.timer.short_break_minutes = *value;
        }
        if let Some(value) = long_break_minutes {
            config.timer.long_break_minutes = *value;
        }
        if let Some(value) = long_break_interval {
            config.timer.long_break_interval = *value;
        }
        if let Some(value) = auto_start_breaks {
            config.timer.auto_start_breaks = *value;
        }
        if let Some(value) = auto_start_work {
            config.timer.auto_start_work = *value;
        }
        if let Some(value) = auto_transition {
            config.timer.auto_transition = *value;
        }
        if let Some(value) = daily_pomodoros {
            config.goals.daily_pomodoros = *value;
        }
        if let Some(value) = daily_focus_minutes {
            config.goals.daily_focus_minutes = *value;
        }
        if let Some(value) = weekly_pomodoros {
            config.goals.weekly_pomodoros = *value;
        }
        if let Some(value) = notifications_enabled {
            config.notifications.enabled = *value;
        }
        if let Some(value) = countdown_warnings {
            config.notifications.countdown_warnings = *value;
        }
        if let Some(value) = countdown_warning_seconds {
            config.timer.countdown_warning_seconds = value.clone();
        }
        if let Some(value) = sound_enabled {
            config.notifications.sound_enabled = *value;
        }
        if let Some(value) = audio_volume {
            config.audio.volume = *value;
        }
        if let Some(value) = work_complete_sound {
            config.audio.work_complete = Some(value.clone());
        }
        if let Some(value) = break_complete_sound {
            config.audio.break_complete = Some(value.clone());
        }
        if let Some(value) = long_break_complete_sound {
            config.audio.long_break_complete = Some(value.clone());
        }
        if let Some(value) = on_session_start_hook {
            config.hooks.on_session_start = Some(value.clone());
        }
        if let Some(value) = urgency {
            config.notifications.urgency = value.clone();
        }
        if let Some(value) = idle_enabled {
            config.idle_detection.enabled = *value;
        }
        if let Some(value) = idle_after_minutes {
            config.idle_detection.pause_after_minutes = *value;
        }
        if let Some(value) = idle_resume {
            config.idle_detection.resume_after_idle = *value;
        }
        config.validate()?;
        pomotui::storage::save_app_config(&config)?;
        if let Ok(response) = pomotui::ipc::request(
            &pomotui::storage::socket_path(),
            Command::Configure(config.timer.clone()),
        )
        .await
            && !response.success
        {
            anyhow::bail!("{}", response.error.unwrap_or_default())
        }
        println!("Configuration saved");
        return Ok(());
    }
    if let Theme {
        command: ThemeCli::Set { name },
    } = &c
    {
        anyhow::ensure!(pomotui::themes::valid_name(name), "unknown theme '{name}'");
        let mut config = pomotui::storage::load_app_config()?;
        config.appearance.theme = name.clone();
        pomotui::storage::save_app_config(&config)?;
        if let Ok(response) = pomotui::ipc::request(
            &pomotui::storage::socket_path(),
            Command::Configure(config.timer.clone()),
        )
        .await
            && !response.success
        {
            anyhow::bail!("{}", response.error.unwrap_or_default())
        }
        println!("Theme set to {name}");
        return Ok(());
    }
    if let History {
        date,
        session,
        task,
    } = &c
    {
        let records = pomotui::storage::history()?;
        let date_filter = date
            .as_deref()
            .map(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d"))
            .transpose()?;
        let session_filter = session.as_deref().map(parse_session).transpose()?;
        if records.is_empty() {
            println!("No session history yet.");
        }
        for r in records.iter().rev() {
            if date_filter
                .is_some_and(|d| r.ended_at.with_timezone(&chrono::Local).date_naive() != d)
                || session_filter.is_some_and(|selected| r.session != selected)
                || task
                    .as_ref()
                    .is_some_and(|t| !r.task.as_deref().unwrap_or("").eq_ignore_ascii_case(t))
            {
                continue;
            }
            println!(
                "ID {}\nStarted: {}\nEnded: {}\nSession: {}\nDuration: {}s actual / {}s configured\nOutcome: {:?}\nTask: {}\n",
                r.session_id,
                r.started_at
                    .map(|value| value.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string())
                    .unwrap_or_else(|| "not started".into()),
                r.ended_at.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S"),
                r.session.label(),
                r.actual_duration_seconds,
                r.configured_duration_seconds,
                r.outcome,
                r.task.as_deref().unwrap_or("no task")
            );
        }
        return Ok(());
    }
    if let Task {
        command: TaskCli::Add { name },
    } = &c
    {
        let _ = cli_application_request(pomotui::application::ApplicationRequest::Tasks(
            pomotui::application::TaskCommand::Add { name: name.clone() },
        ))
        .await?;
        println!("Added task: {}", name);
        return Ok(());
    }
    match &c {
        Task {
            command: TaskCli::Rename { name, new_name },
        } => {
            let _ = cli_application_request(pomotui::application::ApplicationRequest::Tasks(
                pomotui::application::TaskCommand::Rename {
                    name: name.clone(),
                    new_name: new_name.clone(),
                },
            ))
            .await?;
            println!("Renamed task");
            return Ok(());
        }
        Task {
            command: TaskCli::Delete { name },
        } => {
            let _ = cli_application_request(pomotui::application::ApplicationRequest::Tasks(
                pomotui::application::TaskCommand::Delete { name: name.clone() },
            ))
            .await?;
            println!("Deleted task: {name}");
            return Ok(());
        }
        Task {
            command: TaskCli::Complete { name },
        } => {
            let _ = cli_application_request(pomotui::application::ApplicationRequest::Tasks(
                pomotui::application::TaskCommand::Complete {
                    name: name.clone(),
                    completed: true,
                },
            ))
            .await?;
            println!("Completed task: {name}");
            return Ok(());
        }
        Task {
            command: TaskCli::Reopen { name },
        } => {
            let _ = cli_application_request(pomotui::application::ApplicationRequest::Tasks(
                pomotui::application::TaskCommand::Complete {
                    name: name.clone(),
                    completed: false,
                },
            ))
            .await?;
            println!("Reopened task: {name}");
            return Ok(());
        }
        Task {
            command: TaskCli::Target { name, pomodoros },
        } => {
            let _ = cli_application_request(pomotui::application::ApplicationRequest::Tasks(
                pomotui::application::TaskCommand::Target {
                    name: name.clone(),
                    pomodoros: *pomodoros,
                },
            ))
            .await?;
            println!("Updated Pomodoro target");
            return Ok(());
        }
        _ => {}
    }
    if let Idle { action } = &c {
        let command = match action {
            IdleCli::Pause => Command::IdlePause,
            IdleCli::Resume => Command::IdleResume {
                resume: pomotui::storage::load_app_config()?
                    .idle_detection
                    .resume_after_idle,
            },
        };
        let response = pomotui::ipc::request(&pomotui::storage::socket_path(), command).await?;
        anyhow::ensure!(response.success, "{}", response.error.unwrap_or_default());
        println!("Idle command applied");
        return Ok(());
    }
    if let Daemon {
        command: DaemonCli::Start { foreground },
    } = &c
    {
        return if *foreground {
            daemon().await
        } else {
            daemon_background().await
        };
    }
    if let Task {
        command: TaskCli::Select { name },
    } = &c
    {
        let _ = cli_application_request(pomotui::application::ApplicationRequest::Tasks(
            pomotui::application::TaskCommand::Select { name: name.clone() },
        ))
        .await?;
        println!("Selected task: {name}");
        return Ok(());
    }
    if let Daemon {
        command: DaemonCli::Status,
    } = c
    {
        let p = pomotui::storage::socket_path();
        match pomotui::ipc::request(&p, Command::Status).await {
            Ok(r) => println!("{}", if r.success { "running" } else { "unavailable" }),
            Err(_) => println!("stopped"),
        };
        return Ok(());
    }
    if let Daemon {
        command: DaemonCli::Stop,
    } = c
    {
        let r = pomotui::ipc::request(&pomotui::storage::socket_path(), Command::Shutdown).await?;
        if !r.success {
            anyhow::bail!("{}", r.error.unwrap_or_default())
        }
        println!("Pomotui daemon stopped");
        return Ok(());
    }
    let json = matches!(c, Status { json: true });
    let command = match &c {
        Start => Some(Command::Start),
        Pause => Some(Command::Pause),
        Resume => Some(Command::Resume),
        Reset => Some(Command::Reset),
        Skip => Some(Command::Skip),
        Next => Some(Command::Next),
        Status { .. } => Some(Command::Status),
        Session { kind } => Some(Command::SwitchSession(parse_session(kind)?)),
        Config { .. } => None,
        Task { .. } => None,
        _ => None,
    };
    if let Some(cmd) = command {
        let r = pomotui::ipc::request(&pomotui::storage::socket_path(), cmd).await?;
        if !r.success {
            anyhow::bail!("{}", r.error.unwrap_or_default())
        }
        if let Some(s) = r.status {
            if json {
                println!("{}", serde_json::to_string_pretty(&s)?)
            } else {
                print_status(&s)
            }
        }
        return Ok(());
    }
    match c {
        Task { .. } => anyhow::bail!("unsupported task command"),
        _ => Ok(()),
    }
}
/// Short description of a history row for confirmations, e.g. `the 14:05 work session`.
fn history_label(record: &pomotui::core::SessionRecord) -> String {
    let kind = match record.session {
        SessionKind::Work => "work",
        SessionKind::ShortBreak => "short break",
        SessionKind::LongBreak => "long break",
    };
    let ended = record.ended_at.with_timezone(&chrono::Local);
    let when = if ended.date_naive() == chrono::Local::now().date_naive() {
        ended.format("%H:%M").to_string()
    } else {
        ended.format("%b %-d %H:%M").to_string()
    };
    let session = if record.session == SessionKind::Work { "session" } else { "" };
    format!("the {when} {kind} {session}").trim_end().to_string()
}

async fn cli_application_request(
    request: pomotui::application::ApplicationRequest,
) -> anyhow::Result<pomotui::application::ApplicationResponse> {
    let socket = pomotui::storage::socket_path();
    if pomotui::ipc::socket_is_active(&socket).await {
        let response = pomotui::ipc::request_application(&socket, request).await?;
        anyhow::ensure!(response.success, "{}", response.error.unwrap_or_default());
        response
            .application
            .context("daemon did not return an application response")
    } else {
        pomotui::application::execute(None, request).await
    }
}

async fn tui_application_request(
    core: Option<&std::sync::Arc<AppCore>>,
    remote: Option<&std::path::Path>,
    request: pomotui::application::ApplicationRequest,
) -> anyhow::Result<pomotui::application::ApplicationResponse> {
    if let Some(path) = remote {
        let response = pomotui::ipc::request_application(path, request).await?;
        anyhow::ensure!(response.success, "{}", response.error.unwrap_or_default());
        response
            .application
            .context("daemon did not return an application response")
    } else {
        pomotui::application::execute(core.map(|core| core.as_ref()), request).await
    }
}
fn acquire_engine_lock() -> anyhow::Result<pomotui::storage::EngineLock> {
    match pomotui::storage::try_engine_lock()? {
        Some(lock) => Ok(lock),
        None => {
            let owner = pomotui::storage::engine_lock_owner()
                .map(|pid| format!(" (pid {pid})"))
                .unwrap_or_default();
            anyhow::bail!(
                "another Pomotui timer is already running{owner}; close the other TUI or use `pomotui daemon start` to share one timer"
            )
        }
    }
}

async fn daemon_background() -> anyhow::Result<()> {
    let socket = pomotui::storage::socket_path();
    if pomotui::ipc::request(&socket, Command::Status)
        .await
        .is_ok()
    {
        anyhow::bail!("Pomotui daemon is already running");
    }
    match pomotui::storage::try_engine_lock()? {
        Some(lock) => drop(lock),
        None => {
            let owner = pomotui::storage::engine_lock_owner()
                .map(|pid| format!(" (pid {pid})"))
                .unwrap_or_default();
            anyhow::bail!(
                "another Pomotui timer is already running{owner}; stop it before starting the daemon"
            )
        }
    }
    let executable = std::env::current_exe()?;
    let log_path = pomotui::storage::state_dir().join("pomotui.log");
    std::fs::create_dir_all(log_path.parent().context("state directory has no parent")?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            log_path.parent().unwrap(),
            std::fs::Permissions::from_mode(0o700),
        )?;
    }
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        log.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    let mut child = tokio::process::Command::new(executable)
        .args(["daemon", "start", "--foreground"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(log.try_clone()?))
        .stderr(std::process::Stdio::from(log))
        .spawn()?;
    for _ in 0..60 {
        if let Ok(response) = pomotui::ipc::request(&socket, Command::Status).await
            && response.success
        {
            println!("Pomotui daemon started");
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            anyhow::bail!("Pomotui daemon exited during startup ({status})");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _ = child.start_kill();
    anyhow::bail!("Pomotui daemon did not become ready within 3 seconds")
}
async fn daemon() -> anyhow::Result<()> {
    // The daemon is the single authoritative engine. Holding this lock also prevents a
    // standalone TUI from starting a competing timer.
    let _engine_lock = acquire_engine_lock()?;
    let path = pomotui::storage::socket_path();
    let listener = pomotui::ipc::bind(&path).await?;
    let app_config = pomotui::storage::load_app_config()?;
    let cfg = app_config.timer.clone();
    let state = pomotui::storage::load_state()?;
    let core = AppCore::new(cfg, state);
    persist_events(&core)?;
    pomotui::storage::save_state(&core.persisted().await)?;
    pomotui::integrations::spawn_idle_monitor(
        core.clone(),
        app_config.idle_detection.clone(),
        true,
    );
    let c = core.clone();
    let ticker = c.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if let Err(error) = ticker.tick().await {
                tracing::error!(%error,"timer session persistence failed");
            }
            if let Err(error) = pomotui::storage::save_state(&ticker.persisted().await) {
                tracing::error!(%error, "timer state persistence failed");
            }
        }
    });
    let (tx, rx) = tokio::sync::watch::channel(false);
    let run_path = path.clone();
    tokio::select! {r=pomotui::ipc::serve(listener,core,tx)=>r?,_=tokio::signal::ctrl_c()=>{},_=wait_shutdown(rx)=>{},_=wait_terminate()=>{}}
    if let Err(error) = pomotui::storage::save_state(&c.persisted().await) {
        tracing::error!(%error, "final timer state persistence failed");
    }
    let _ = std::fs::remove_file(run_path);
    Ok(())
}
fn persist_events(core: &std::sync::Arc<AppCore>) -> anyhow::Result<()> {
    let (record_tx, mut record_rx) = tokio::sync::mpsc::channel(64);
    core.set_session_recorder(record_tx);
    let notification_events = core.subscribe();
    tokio::spawn(async move {
        while let Some((record, ack)) = record_rx.recv().await {
            let result = pomotui::storage::record_session_once(&record)
                .map(|_| ())
                .map_err(|error| error.to_string());
            let _ = ack.send(result);
        }
    });
    for event in core.take_startup_events() {
        let publish = match &event {
            pomotui::core::CoreEvent::SessionCompleted { .. }
            | pomotui::core::CoreEvent::SessionSkipped { .. }
            | pomotui::core::CoreEvent::SessionInterrupted { .. }
            | pomotui::core::CoreEvent::SessionAbandoned { .. } => {
                pomotui::storage::record_event(event.clone())?
            }
            _ => true,
        };
        if publish {
            core.publish_event(event);
        }
    }
    tokio::spawn(pomotui::integrations::run_events(notification_events));
    Ok(())
}
async fn wait_shutdown(mut rx: tokio::sync::watch::Receiver<bool>) {
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            break;
        }
    }
}
#[cfg(unix)]
async fn wait_terminate() -> anyhow::Result<()> {
    let mut signal = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    signal.recv().await;
    Ok(())
}
async fn wait_ui_shutdown() {
    #[cfg(unix)]
    {
        if let Ok(mut terminate) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {},
                _ = terminate.recv() => {},
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
#[cfg(not(unix))]
async fn wait_terminate() -> anyhow::Result<()> {
    std::future::pending().await
}
fn print_status(s: &Status) {
    let m = s.remaining_seconds / 60;
    let sec = s.remaining_seconds % 60;
    println!(
        "{} {:02}:{:02} {} | cycle {} | {}",
        s.session.label(),
        m,
        sec,
        if s.finished {
            "completed"
        } else if s.running {
            "running"
        } else {
            "paused"
        },
        s.cycle_position,
        s.task.as_deref().unwrap_or("no task")
    );
}
fn task_completed_count(history: &[pomotui::core::SessionRecord], name: &str) -> usize {
    history
        .iter()
        .filter(|record| {
            record.session == SessionKind::Work
                && record.outcome == pomotui::core::SessionOutcome::Completed
                && record
                    .task
                    .as_deref()
                    .is_some_and(|task| task.eq_ignore_ascii_case(name))
        })
        .count()
}

fn parse_session(value: &str) -> anyhow::Result<SessionKind> {
    match value.to_ascii_lowercase().as_str() {
        "work" | "focus" => Ok(SessionKind::Work),
        "short-break" | "short_break" | "short" => Ok(SessionKind::ShortBreak),
        "long-break" | "long_break" | "long" => Ok(SessionKind::LongBreak),
        _ => anyhow::bail!("session must be work, short-break, or long-break"),
    }
}
fn csv(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}
fn history_csv(records: &[pomotui::core::SessionRecord]) -> String {
    let mut out = String::from(
        "session_id,session,started_at,ended_at,actual_seconds,configured_seconds,outcome,task\n",
    );
    for r in records {
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{}\n",
            r.session_id,
            r.session.label(),
            r.started_at.map(|d| d.to_rfc3339()).unwrap_or_default(),
            r.ended_at.to_rfc3339(),
            r.actual_duration_seconds,
            r.configured_duration_seconds,
            format!("{:?}", r.outcome).to_ascii_lowercase(),
            csv(r.task.as_deref().unwrap_or(""))
        ));
    }
    out
}
fn tasks_csv(tasks: &[pomotui::storage::Task]) -> String {
    let mut out = String::from("id,name,target_pomodoros,completed,created_at\n");
    for t in tasks {
        out.push_str(&format!(
            "{},{},{},{},{}\n",
            t.id,
            csv(&t.name),
            t.target_pomodoros
                .map(|v| v.to_string())
                .unwrap_or_default(),
            t.completed,
            t.created_at.to_rfc3339()
        ));
    }
    out
}
#[allow(clippy::collapsible_if)]
async fn tui(
    core: Option<std::sync::Arc<AppCore>>,
    remote: Option<std::path::PathBuf>,
    compact: bool,
    mut app_config: pomotui::storage::AppConfig,
) -> anyhow::Result<()> {
    let terminal_guard = TerminalSession::enter()?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut term = Terminal::new(backend)?;
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        wait_ui_shutdown().await;
        let _ = shutdown_tx.send(());
    });
    let (ui_event_tx, mut ui_events) = tokio::sync::mpsc::unbounded_channel();
    if let Some(engine) = &core {
        let mut events = engine.subscribe();
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(event) => {
                        if ui_event_tx.send(event).is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    } else if let Some(path) = &remote {
        let path = path.clone();
        tokio::spawn(async move {
            loop {
                if let Ok((_, mut stream)) = pomotui::ipc::subscribe(&path).await {
                    while let Ok(update) = stream.next().await {
                        if let Some(event) = update.event
                            && ui_event_tx.send(event).is_err()
                        {
                            return;
                        }
                    }
                }
                if ui_event_tx.is_closed() {
                    break;
                }
                // The daemon may have restarted; reconnect and keep broadcasting events.
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
    }
    let result = async {
        let mut screen = Screen::Dashboard;
        let mut selected = 0usize;
        let mut task_filter = String::new();
        let mut task_sort = 0u8;
        let mut zen = false;
        let mut history_detail = false;
        let mut scroll = 0u16;
        let mut last_hits = tui::HitAreas::default();
        let mut tasks = Vec::new();
        let mut history = Vec::new();
        let mut history_date_filter: Option<chrono::NaiveDate> = None;
        let mut history_session_filter: Option<SessionKind> = None;
        let mut history_task_filter: Option<String> = None;
        let mut last_status: Option<Status> = None;
        let mut completion_flash_until: Option<Instant> = None;
        let mut connection_error: Option<String> = None;
        let mut refreshed = Instant::now() - Duration::from_secs(2);
        let mut notice: Option<Notice> = None;
        let mut pending_delete: Option<(String, Instant)> = None;
        // A task to select once the list next reloads (after adding or renaming it).
        let mut focus_task: Option<String> = None;
        // The subject folder shown on the Tasks screen (`None` is "All"), and the notes that
        // define subjects, rescanned every few seconds.
        let mut task_folder: Option<String> = None;
        let mut daemon_outdated = false;
        let mut note_files: Vec<std::path::PathBuf> = Vec::new();
        let mut note_files_at: Option<Instant> = None;
        let mut window_title: Option<String> = None;
        loop {
            if shutdown_rx.try_recv().is_ok() {
                break;
            }
            while let Ok(event) = ui_events.try_recv() {
                if matches!(&event, CoreEvent::SessionCompleted { .. }) {
                    completion_flash_until = Some(Instant::now() + Duration::from_millis(1200));
                    if app_config.notifications.terminal_bell {
                        use std::io::Write;
                        let mut stdout = io::stdout();
                        let _ = stdout.write_all(b"\x07").and_then(|()| stdout.flush());
                    }
                }
                if matches!(
                    &event,
                    CoreEvent::TasksChanged { .. }
                        | CoreEvent::StatisticsChanged
                        | CoreEvent::SessionCompleted { .. }
                        | CoreEvent::SessionSkipped { .. }
                        | CoreEvent::SessionInterrupted { .. }
                        | CoreEvent::SessionAbandoned { .. }
                ) {
                    refreshed = Instant::now() - Duration::from_secs(2);
                }
            }
            let just_refreshed = refreshed.elapsed() >= Duration::from_secs(1);
            if just_refreshed {
                app_config = pomotui::storage::load_app_config()?;
                if remote.is_some() {
                    match tui_application_request(
                        core.as_ref(),
                        remote.as_deref(),
                        pomotui::application::ApplicationRequest::Tasks(
                            pomotui::application::TaskCommand::List,
                        ),
                    )
                    .await
                    {
                        Ok(pomotui::application::ApplicationResponse::Tasks(value)) => {
                            tasks = value;
                            connection_error = None;
                        }
                        Ok(_) => connection_error = Some("unexpected task response".into()),
                        Err(error) => {
                            connection_error = Some(error.to_string());
                            tasks = pomotui::storage::tasks()?;
                        }
                    }
                } else {
                    // Standalone mode has no daemon to sync notes; do it here, skipping unchanged folders.
                    pomotui::application::sync_notes(core.as_deref(), &app_config.notes_sync).await;
                    tasks = pomotui::storage::tasks()?;
                }
                history = pomotui::storage::history()?;
                refreshed = Instant::now();
            }
            if note_files_at.is_none_or(|at| at.elapsed() >= Duration::from_secs(5)) {
                note_files_at = Some(Instant::now());
                note_files = match (&app_config.notes_sync.enabled, &app_config.notes_sync.path) {
                    (true, Some(path)) => pomotui::notes::check_path(path)
                        .and_then(|root| pomotui::notes::markdown_files(&root))
                        .unwrap_or_default(),
                    _ => Vec::new(),
                };
            }
            let subjects = tui::subjects(&tasks, &note_files);
            if task_folder.as_ref().is_some_and(|folder| {
                !subjects
                    .iter()
                    .any(|subject| subject.name.eq_ignore_ascii_case(folder))
            }) {
                task_folder = None;
            }
            let filter = task_filter.to_lowercase();
            let mut visible_tasks: Vec<_> = tasks
                .iter()
                .filter(|task| filter.is_empty() || task.name.to_lowercase().contains(&filter))
                .filter(|task| {
                    task_folder
                        .as_ref()
                        .is_none_or(|folder| task.subject().eq_ignore_ascii_case(folder))
                })
                .cloned()
                .collect();
            match task_sort {
                1 => visible_tasks.sort_by_key(|task| task.name.to_lowercase()),
                2 => visible_tasks.sort_by(|a, b| {
                    let a_count = task_completed_count(&history, &a.name);
                    let b_count = task_completed_count(&history, &b.name);
                    b_count.cmp(&a_count).then_with(|| a.name.cmp(&b.name))
                }),
                // Soonest due first; finished tasks and tasks without a date after them.
                3 => visible_tasks.sort_by_key(|task| {
                    (task.completed, task.due.is_none(), task.due, task.name.to_lowercase())
                }),
                _ => {}
            }
            let visible_history: Vec<_> = history.iter().filter(|record| {
                history_date_filter.is_none_or(|date| record.ended_at.with_timezone(&chrono::Local).date_naive() == date)
                    && history_session_filter.is_none_or(|session| record.session == session)
                    && history_task_filter.as_ref().is_none_or(|task| record.task.as_deref().is_some_and(|value| value.eq_ignore_ascii_case(task)))
            }).cloned().collect();
            if just_refreshed
                && let Some(name) = focus_task.take()
                && screen == Screen::Tasks
                && let Some(position) = visible_tasks
                    .iter()
                    .position(|task| task.name.eq_ignore_ascii_case(&name))
            {
                selected = position;
            }
            // Filters, deletions, and sort changes can shrink the currently visible list while
            // the selection still points at an old row. Keep row actions inside the list.
            if screen == Screen::Tasks {
                selected = if visible_tasks.is_empty() {
                    0
                } else {
                    selected.min(visible_tasks.len() - 1)
                };
            } else if screen == Screen::History {
                selected = if visible_history.is_empty() {
                    0
                } else {
                    selected.min(visible_history.len() - 1)
                };
            } else if screen == Screen::Settings {
                selected = selected.min(tui::setting_count().saturating_sub(1));
            }
            let s = if let Some(c) = &core {
                c.tick().await?;
                c.status().await
            } else {
                match pomotui::ipc::request(remote.as_ref().unwrap(), Command::Status).await {
                    Ok(response) if response.success=>{
                        connection_error=None;
                        let outdated = response.features < pomotui::ipc::FEATURE_LEVEL;
                        if outdated && !daemon_outdated {
                            notice = Some(Notice::error(
                                "The running daemon is an older Pomotui. Restart it: pomotui daemon stop, then pomotui daemon start",
                            ));
                        }
                        daemon_outdated = outdated;
                        response.status.context("daemon did not return status")?
                    },
                    Ok(response)=>{connection_error=response.error;last_status.clone().context("daemon disconnected before status was available")?},
                    Err(error)=>{connection_error=Some(error.to_string());last_status.clone().context("daemon disconnected before status was available")?},
                }
            };
            last_status=Some(s.clone());
            if screen == Screen::Help
                && let Some(limit) = last_hits.scroll_limit()
            {
                scroll = scroll.min(limit);
            }
            let title = terminal_title(&s);
            if window_title.as_deref() != Some(title.as_str()) {
                execute!(io::stdout(), crossterm::terminal::SetTitle(&title))?;
                window_title = Some(title);
            }
            let theme = pomotui::themes::with_custom(
                &app_config.appearance.theme,
                &app_config.appearance.custom_theme,
            );
            let icon_mode = pomotui::icons::IconMode::parse(&app_config.appearance.icon_mode);
            let icons = pomotui::icons::get(&app_config.appearance.icon_mode);
            let view = tui::View {
                status: &s,
                compact: compact || app_config.appearance.compact_mode,
                zen,
                remote: remote.is_some(),
                theme,
                icon_mode,
                icons,
                config: &app_config,
                screen,
                tasks: &visible_tasks,
                all_tasks: &tasks,
                subjects: &subjects,
                task_folder: task_folder.as_deref(),
                history: &history,
                visible_history: &visible_history,
                selected,
                connection_error: connection_error.as_deref(),
                completion_flash: completion_flash_until.is_some_and(|until| Instant::now() < until),
                history_detail,
                task_filter: &task_filter,
                task_sort,
                animation_phase: chrono::Local::now().timestamp_millis().div_euclid(600).rem_euclid(2)
                    as u8,
                now: chrono::Local::now(),
                scroll,
                history_date: history_date_filter,
                history_session: history_session_filter,
                history_task: history_task_filter.as_deref(),
                daemon_outdated,
                notice: notice
                    .as_ref()
                    .filter(|notice| notice.visible())
                    .map(|notice| (notice.text.as_str(), notice.kind)),
            };
            if tui::take_redraw_request() {
                term.clear()?;
            }
            let completed = term.draw(|f| {
                last_hits = tui::draw(f, &view);
            })?;
            tui::remember_frame(completed.buffer, theme, icon_mode);
            if event::poll(Duration::from_millis(150))? {
                let input = event::read()?;
                if let Event::Mouse(mouse) = &input {
                    let mut mouse_command = None;
                    match mouse.kind {
                        MouseEventKind::Down(MouseButton::Left) => {
                            match last_hits.hit(mouse.column, mouse.row) {
                                Some(tui::HitTarget::Nav(target)) => {
                                    screen = target;
                                    selected = 0;
                                    history_detail = false;
                                    scroll = 0;
                                }
                                Some(tui::HitTarget::Row(index)) => selected = index,
                                Some(tui::HitTarget::Folder(index)) => {
                                    task_folder = index
                                        .checked_sub(1)
                                        .and_then(|index| subjects.get(index))
                                        .map(|subject| subject.name.clone());
                                    selected = 0;
                                }
                                Some(tui::HitTarget::Session(kind)) => {
                                    mouse_command = Some(Command::SwitchSession(kind))
                                }
                                Some(tui::HitTarget::Timer) => {
                                    mouse_command = Some(if s.running {
                                        Command::Pause
                                    } else {
                                        Command::Start
                                    })
                                }
                                None => {}
                            }
                        }
                        MouseEventKind::ScrollUp => match screen {
                            Screen::Tasks | Screen::History | Screen::Settings => {
                                selected = selected.saturating_sub(1)
                            }
                            Screen::Help => scroll = scroll.saturating_sub(1),
                            _ => {}
                        },
                        MouseEventKind::ScrollDown => match screen {
                            Screen::Tasks => {
                                selected = (selected + 1).min(visible_tasks.len().saturating_sub(1))
                            }
                            Screen::History => {
                                selected = (selected + 1).min(visible_history.len().saturating_sub(1))
                            }
                            Screen::Settings => {
                                selected = (selected + 1).min(tui::setting_count().saturating_sub(1))
                            }
                            Screen::Help => scroll = scroll.saturating_add(1),
                            _ => {}
                        },
                        _ => {}
                    }
                    if let Some(cmd) = mouse_command {
                        send_timer_command(core.as_ref(), remote.as_deref(), cmd, &mut connection_error)
                            .await?;
                    }
                    continue;
                }
                if let Event::Key(mut k) = input {
                    let pending = pending_delete.take();
                    if pending.is_some() {
                        notice = None;
                    }
                    if key_matches(k.code, &app_config.keybindings.extra["nav_back"]) {
                        if history_detail {
                            history_detail = false;
                        } else if screen != Screen::Dashboard {
                            screen = Screen::Dashboard;
                            selected = 0;
                            scroll = 0;
                        } else if zen {
                            zen = false;
                        }
                        continue;
                    }
                    if key_matches(k.code, &app_config.keybindings.quit) {
                        break;
                    }
                    if k.code == KeyCode::Char('c')
                        && k.modifiers.contains(KeyModifiers::CONTROL)
                    {
                        break;
                    }
                    if s.recovered {
                        let recovery_command = if key_matches(k.code, &app_config.keybindings.reset) {
                            Some(Command::AcknowledgeRecovery)
                        } else if key_matches(k.code, &app_config.keybindings.skip) {
                            Some(Command::DiscardRecovery)
                        } else {
                            None
                        };
                        if let Some(command) = recovery_command {
                            if let Some(engine) = &core {
                                engine.command(command).await?;
                            } else if let Some(path) = &remote {
                                match pomotui::ipc::request(path, command).await {
                                    Ok(response) if response.success => {}
                                    Ok(response) => notice = Some(Notice::error(
                                        response.error.unwrap_or_else(|| "The daemon refused the request".into()),
                                    )),
                                    Err(error) => notice = Some(Notice::from_error(&error)),
                                }
                            }
                        }
                        continue;
                    }
                    if key_matches(k.code, &app_config.keybindings.extra["nav_next"])
                        || key_matches(k.code, &app_config.keybindings.extra["nav_previous"])
                    {
                        let forward = key_matches(k.code, &app_config.keybindings.extra["nav_next"]);
                        screen = match (screen, forward) {
                            (Screen::Dashboard, true) => Screen::Tasks,
                            (Screen::Tasks, true) => Screen::History,
                            (Screen::History, true) => Screen::Statistics,
                            (Screen::Statistics, true) => Screen::Settings,
                            (Screen::Settings, true) => Screen::Help,
                            (Screen::Dashboard, false) => Screen::Help,
                            (Screen::Tasks, false) => Screen::Dashboard,
                            (Screen::History, false) => Screen::Tasks,
                            (Screen::Statistics, false) => Screen::History,
                            (Screen::Settings, false) => Screen::Statistics,
                            (Screen::Help, true) => Screen::Dashboard,
                            (Screen::Help, false) => Screen::Settings,
                        };
                        history_detail = false;
                        selected = 0;
                        scroll = 0;
                        continue;
                    }
                    k.code = remap_screen_key(k.code, screen, &app_config.keybindings);
                    let mut settings_changed = false;
                    let mut command = None;
                    match screen {
                        Screen::Dashboard => {
                            let keys = &app_config.keybindings;
                            if key_matches(k.code, &keys.toggle) {
                                command = Some(if s.running {
                                    Command::Pause
                                } else {
                                    Command::Start
                                });
                            } else if key_matches(k.code, &keys.reset) {
                                command = Some(Command::Reset);
                            } else if key_matches(k.code, &keys.skip) {
                                command = Some(Command::Skip);
                            } else if key_matches(k.code, &keys.next) {
                                command = Some(Command::Next);
                            } else if key_matches(k.code, &keys.work) {
                                command = Some(Command::SwitchSession(SessionKind::Work));
                            } else if key_matches(k.code, &keys.short_break) {
                                command = Some(Command::SwitchSession(SessionKind::ShortBreak));
                            } else if key_matches(k.code, &keys.long_break) {
                                command = Some(Command::SwitchSession(SessionKind::LongBreak));
                            } else if key_matches(k.code, &keys.tasks) {
                                screen = Screen::Tasks;
                                selected = 0;
                                history_detail = false;
                                scroll = 0;
                            } else if key_matches(k.code, &keys.history) {
                                screen = Screen::History;
                                selected = 0;
                                history_detail = false;
                                scroll = 0;
                            } else if key_matches(k.code, &keys.statistics) {
                                screen = Screen::Statistics;
                                history_detail = false;
                                scroll = 0;
                            } else if key_matches(k.code, &keys.settings) {
                                screen = Screen::Settings;
                                history_detail = false;
                                selected = 0;
                                scroll = 0;
                            } else if key_matches(k.code, &keys.help) {
                                screen = Screen::Help;
                                history_detail = false;
                                scroll = 0;
                            } else if key_matches(k.code, &extra_key(&app_config, "zen", "f")) {
                                zen = !zen;
                            } else if key_matches(k.code, &extra_key(&app_config, "task_switch", "/")) {
                                let today = chrono::Local::now().date_naive();
                                let note_subjects: Vec<&str> = subjects
                                    .iter()
                                    .filter(|subject| subject.file.is_some())
                                    .map(|subject| subject.name.as_str())
                                    .collect();
                                if let Some(name) =
                                    pick_task(&tasks, &subjects, &note_subjects, s.task.as_deref(), today)?
                                {
                                    match tui_application_request(
                                        core.as_ref(),
                                        remote.as_deref(),
                                        pomotui::application::ApplicationRequest::Tasks(
                                            pomotui::application::TaskCommand::Select { name: name.clone() },
                                        ),
                                    )
                                    .await
                                    {
                                        Ok(_) => notice = Some(Notice::success(format!("Focusing on \"{name}\""))),
                                        Err(error) => notice = Some(Notice::from_error(&error)),
                                    }
                                }
                            }
                        }
                        Screen::Tasks => match k.code {
                            KeyCode::Up => selected = selected.saturating_sub(1),
                            KeyCode::Down => {
                                selected = (selected + 1).min(visible_tasks.len().saturating_sub(1))
                            }
                            KeyCode::PageUp => selected = selected.saturating_sub(10),
                            KeyCode::PageDown => {
                                selected = (selected + 10)
                                    .min(visible_tasks.len().saturating_sub(1))
                            }
                            KeyCode::Home => selected = 0,
                            KeyCode::End => {
                                selected = visible_tasks.len().saturating_sub(1)
                            }
                            KeyCode::Enter if !visible_tasks.is_empty() => {
                                let name = visible_tasks[selected].name.clone();
                                match tui_application_request(
                                    core.as_ref(),
                                    remote.as_deref(),
                                    pomotui::application::ApplicationRequest::Tasks(
                                        pomotui::application::TaskCommand::Select { name: name.clone() },
                                    ),
                                )
                                .await
                                {
                                    Ok(_) => {
                                        notice = Some(Notice::success(format!("Focusing on \"{name}\"")));
                                        screen = Screen::Dashboard;
                                    }
                                    Err(error) => notice = Some(Notice::from_error(&error)),
                                }
                            }
                            KeyCode::Char('f')=>{if let Some(value)=prompt("Task filter (empty clears)", &task_filter)?{task_filter=value;selected=0;}}
                            KeyCode::Char('o') => task_sort = (task_sort + 1) % 4,
                            KeyCode::Left | KeyCode::Right if !subjects.is_empty() => {
                                // Position 0 is "All", then each subject; wrap around.
                                let count = subjects.len() + 1;
                                let current = task_folder
                                    .as_ref()
                                    .and_then(|folder| {
                                        subjects
                                            .iter()
                                            .position(|subject| subject.name.eq_ignore_ascii_case(folder))
                                    })
                                    .map_or(0, |index| index + 1);
                                let next = if k.code == KeyCode::Right {
                                    (current + 1) % count
                                } else {
                                    (current + count - 1) % count
                                };
                                task_folder = next
                                    .checked_sub(1)
                                    .map(|index| subjects[index].name.clone());
                                selected = 0;
                            }
                            KeyCode::Char('a') => {
                                let note = task_folder.as_ref().and_then(|folder| {
                                    subjects
                                        .iter()
                                        .find(|subject| subject.name.eq_ignore_ascii_case(folder))
                                        .and_then(|subject| subject.file.clone())
                                });
                                let label = match (&task_folder, &note) {
                                    (Some(folder), Some(_)) => format!("New task in {folder}"),
                                    _ => "New task name".to_string(),
                                };
                                let name = prompt(&label, "")?.unwrap_or_default();
                                let name_taken = tasks
                                    .iter()
                                    .any(|task| task.name.eq_ignore_ascii_case(name.trim()));
                                if let Some(file) = note.filter(|_| !name.trim().is_empty()) {
                                    // Inside a subject, the task is written into that note.
                                    let file_name = file
                                        .file_name()
                                        .unwrap_or_default()
                                        .to_string_lossy()
                                        .into_owned();
                                    notice = Some(if name_taken {
                                        Notice::error("Task already exists")
                                    } else if !app_config.notes_sync.enabled {
                                        Notice::warning(format!(
                                            "Turn on notes sync in Settings to add tasks to {file_name}"
                                        ))
                                    } else {
                                        match pomotui::notes::append_task(&file, &name).and_then(|()| {
                                            pomotui::notes::sync(&app_config.notes_sync, true)
                                        }) {
                                            Ok(_) => {
                                                focus_task = Some(name.trim().to_string());
                                                refreshed = Instant::now() - Duration::from_secs(2);
                                                Notice::success(format!(
                                                    "Added \"{}\" to {file_name}",
                                                    name.trim()
                                                ))
                                            }
                                            Err(error) => Notice::from_error(&error),
                                        }
                                    });
                                } else if !name.trim().is_empty() {
                                    match tui_application_request(
                                        core.as_ref(),
                                        remote.as_deref(),
                                        pomotui::application::ApplicationRequest::Tasks(
                                            pomotui::application::TaskCommand::Add { name: name.clone() },
                                        ),
                                    )
                                    .await
                                    {
                                        Ok(_) => {
                                            notice = Some(Notice::success(format!("Added \"{}\"", name.trim())));
                                            focus_task = Some(name.trim().to_string());
                                            selected = tasks.len();
                                            refreshed = Instant::now() - Duration::from_secs(2);
                                        }
                                        Err(error) => notice = Some(Notice::from_error(&error)),
                                    }
                                }
                            }
                            KeyCode::Char('r') | KeyCode::Char('d')
                                if !visible_tasks.is_empty()
                                    && app_config.notes_sync.enabled
                                    && visible_tasks[selected].source.is_some() =>
                            {
                                // Notes own these tasks; say so before asking for anything.
                                let task = &visible_tasks[selected];
                                let file = task
                                    .source
                                    .as_ref()
                                    .and_then(|source| source.file.file_name())
                                    .map(|name| name.to_string_lossy().into_owned())
                                    .unwrap_or_default();
                                let action = if k.code == KeyCode::Char('r') { "rename" } else { "delete" };
                                notice = Some(Notice::warning(format!(
                                    "\"{}\" comes from {file}; {action} it in your notes",
                                    task.name
                                )));
                            }
                            KeyCode::Char('r') if !visible_tasks.is_empty() => {
                                let old = visible_tasks[selected].name.clone();
                                let name = prompt("Rename task", &old)?.unwrap_or_default();
                                if !name.trim().is_empty() && name.trim() != old {
                                    let new_name = name.trim().to_string();
                                    match tui_application_request(
                                        core.as_ref(),
                                        remote.as_deref(),
                                        pomotui::application::ApplicationRequest::Tasks(
                                            pomotui::application::TaskCommand::Rename {
                                                name: old,
                                                new_name: name,
                                            },
                                        ),
                                    )
                                    .await
                                    {
                                        Ok(_) => {
                                            notice = Some(Notice::success(format!("Renamed to \"{new_name}\"")));
                                            focus_task = Some(new_name.clone());
                                            refreshed = Instant::now() - Duration::from_secs(2);
                                        }
                                        Err(error) => notice = Some(Notice::from_error(&error)),
                                    }
                                }
                            }
                            KeyCode::Char('d') if !visible_tasks.is_empty() => {
                                let name = visible_tasks[selected].name.clone();
                                let confirmed = pending.as_ref().is_some_and(|(pending, at)| {
                                    *pending == name && at.elapsed() < Notice::CONFIRM_WINDOW
                                });
                                if confirmed {
                                    match tui_application_request(
                                        core.as_ref(),
                                        remote.as_deref(),
                                        pomotui::application::ApplicationRequest::Tasks(
                                            pomotui::application::TaskCommand::Delete { name: name.clone() },
                                        ),
                                    )
                                    .await
                                    {
                                        Ok(_) => {
                                            notice = Some(Notice::success(format!("Deleted \"{name}\"")));
                                            selected = selected.min(visible_tasks.len().saturating_sub(2));
                                            refreshed = Instant::now() - Duration::from_secs(2);
                                        }
                                        Err(error) => notice = Some(Notice::from_error(&error)),
                                    }
                                } else {
                                    let key = extra_key(&app_config, "task_delete", "d");
                                    notice = Some(Notice::warning(format!(
                                        "Press {key} again to delete \"{name}\""
                                    )));
                                    pending_delete = Some((name, Instant::now()));
                                }
                            }
                            KeyCode::Char('x') if !visible_tasks.is_empty() => {
                                let task = &visible_tasks[selected];
                                let completed = !task.completed;
                                match tui_application_request(
                                    core.as_ref(),
                                    remote.as_deref(),
                                    pomotui::application::ApplicationRequest::Tasks(
                                        pomotui::application::TaskCommand::Complete {
                                            name: task.name.clone(),
                                            completed,
                                        },
                                    ),
                                )
                                .await
                                {
                                    Ok(_) => {
                                        notice = Some(Notice::success(format!(
                                            "{} \"{}\"",
                                            if completed { "Completed" } else { "Reopened" },
                                            task.name
                                        )));
                                        refreshed = Instant::now() - Duration::from_secs(2);
                                    }
                                    Err(error) => notice = Some(Notice::from_error(&error)),
                                }
                            }
                            KeyCode::Char('g') if !visible_tasks.is_empty() => {
                                let current = visible_tasks[selected]
                                    .target_pomodoros
                                    .map(|target| target.to_string())
                                    .unwrap_or_default();
                                let raw = prompt("Pomodoro target", &current)?.unwrap_or_default();
                                if !raw.is_empty() {
                                    match raw.parse::<u32>() {
                                        Ok(target) => match tui_application_request(
                                            core.as_ref(),
                                            remote.as_deref(),
                                            pomotui::application::ApplicationRequest::Tasks(
                                                pomotui::application::TaskCommand::Target {
                                                    name: visible_tasks[selected].name.clone(),
                                                    pomodoros: target,
                                                },
                                            ),
                                        )
                                        .await
                                        {
                                            Ok(_) => {
                                                notice = Some(Notice::success(format!(
                                                    "Target set to {target} pomodoros"
                                                )));
                                                refreshed = Instant::now() - Duration::from_secs(2);
                                            }
                                            Err(error) => notice = Some(Notice::from_error(&error)),
                                        },
                                        Err(_) => {
                                            notice = Some(Notice::error(
                                                "The target must be a whole number, for example 8",
                                            ))
                                        }
                                    }
                                }
                            }
                            KeyCode::Tab => screen = Screen::History,
                            _ => {}
                        },
                        Screen::History => match k.code {
                            KeyCode::Up => selected = selected.saturating_sub(1),
                            KeyCode::Down => {
                                selected = (selected + 1)
                                    .min(visible_history.len().saturating_sub(1))
                            }
                            KeyCode::PageUp => selected = selected.saturating_sub(10),
                            KeyCode::PageDown => {
                                selected = (selected + 10)
                                    .min(visible_history.len().saturating_sub(1))
                            }
                            KeyCode::Home => selected = 0,
                            KeyCode::End => {
                                selected = visible_history.len().saturating_sub(1)
                            }
                            KeyCode::Enter if !visible_history.is_empty() => {
                                history_detail = !history_detail;
                            }
                            KeyCode::Char('d') if !visible_history.is_empty() => {
                                // Rows are drawn newest first, so the selection counts from the end.
                                let record = &visible_history[visible_history.len() - 1 - selected];
                                let marker = format!("session:{}", record.session_id);
                                let label = history_label(record);
                                let confirmed = pending.as_ref().is_some_and(|(pending, at)| {
                                    *pending == marker && at.elapsed() < Notice::CONFIRM_WINDOW
                                });
                                if confirmed {
                                    match tui_application_request(
                                        core.as_ref(),
                                        remote.as_deref(),
                                        pomotui::application::ApplicationRequest::DeleteSession(
                                            record.session_id,
                                        ),
                                    )
                                    .await
                                    {
                                        Ok(_) => {
                                            notice = Some(Notice::success(format!("Deleted {label}")));
                                            history_detail = false;
                                            selected = selected.min(visible_history.len().saturating_sub(2));
                                            refreshed = Instant::now() - Duration::from_secs(2);
                                        }
                                        Err(error) => notice = Some(Notice::from_error(&error)),
                                    }
                                } else {
                                    let key = extra_key(&app_config, "history_delete", "d");
                                    notice = Some(Notice::warning(format!(
                                        "Press {key} again to delete {label}"
                                    )));
                                    pending_delete = Some((marker, Instant::now()));
                                }
                            }
                            KeyCode::Char('f') => {
                                let Some(input) = prompt("History filter: date=YYYY-MM-DD, session=work|short|long, task=NAME (empty clears)", "")? else { continue };
                                if input.trim().is_empty() {
                                    history_date_filter = None;
                                    history_session_filter = None;
                                    history_task_filter = None;
                                    notice = Some(Notice::info("History filters cleared"));
                                } else if let Some((kind, value)) = input.split_once('=') {
                                    let value = value.trim();
                                    let applied = match kind.trim().to_ascii_lowercase().as_str() {
                                        "date" => match chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d") {
                                            Ok(date) => {
                                                history_date_filter = Some(date);
                                                Ok(())
                                            }
                                            Err(_) => Err("Dates use YYYY-MM-DD, for example 2026-11-15".to_string()),
                                        },
                                        "session" => match parse_session(value) {
                                            Ok(session) => {
                                                history_session_filter = Some(session);
                                                Ok(())
                                            }
                                            Err(_) => Err("Session must be work, short, or long".to_string()),
                                        },
                                        "task" if !value.is_empty() => {
                                            history_task_filter = Some(value.to_string());
                                            Ok(())
                                        }
                                        "task" => Err("Name a task after task=".to_string()),
                                        _ => Err("Filters start with date=, session=, or task=".to_string()),
                                    };
                                    match applied {
                                        Ok(()) => {
                                            selected = 0;
                                            history_detail = false;
                                            notice = Some(Notice::info(format!("Filter applied: {}", input.trim())));
                                        }
                                        Err(message) => notice = Some(Notice::error(message)),
                                    }
                                } else {
                                    notice = Some(Notice::error(
                                        "Filters start with date=, session=, or task=",
                                    ));
                                }
                            }
                            KeyCode::Tab => screen = Screen::Statistics,
                            _ => {}
                        },
                        Screen::Statistics => {
                            if k.code == KeyCode::Tab {
                                screen = Screen::Settings;
                                selected = 0;
                                scroll = 0;
                            }
                        }
                        Screen::Help => match k.code {
                            KeyCode::Up => scroll = scroll.saturating_sub(1),
                            KeyCode::Down => scroll = scroll.saturating_add(1),
                            KeyCode::PageUp => scroll = scroll.saturating_sub(10),
                            KeyCode::PageDown => scroll = scroll.saturating_add(10),
                            KeyCode::Home => scroll = 0,
                            _ => {}
                        },
                        Screen::Settings => {
                            let count = tui::setting_count();
                            if count > 0 {
                                match k.code {
                                    KeyCode::Up => selected = selected.saturating_sub(1),
                                    KeyCode::Down => selected = (selected + 1).min(count - 1),
                                    KeyCode::PageUp => selected = selected.saturating_sub(5),
                                    KeyCode::PageDown => selected = (selected + 5).min(count - 1),
                                    KeyCode::Home => selected = 0,
                                    KeyCode::End => selected = count - 1,
                                    KeyCode::Left | KeyCode::Right => {
                                        if let Some(id) = tui::setting_at(selected) {
                                            let change = if k.code == KeyCode::Left {
                                                SettingChange::Decrease
                                            } else {
                                                SettingChange::Increase
                                            };
                                            settings_changed |=
                                                apply_setting(&mut app_config, id, change, &mut notice).await?;
                                        }
                                    }
                                    KeyCode::Enter | KeyCode::Char(' ')
                                        if tui::setting_at(selected) == Some(tui::SettingId::ResetCycle) =>
                                    {
                                        command = Some(Command::ResetCycle);
                                        notice = Some(Notice::success("Cycle reset: starting at cycle 1"));
                                    }
                                    KeyCode::Enter | KeyCode::Char(' ') => {
                                        if let Some(id) = tui::setting_at(selected) {
                                            settings_changed |= apply_setting(
                                                &mut app_config,
                                                id,
                                                SettingChange::Activate,
                                                &mut notice,
                                            )
                                            .await?;
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    if settings_changed {
                        match app_config.validate() {
                            Ok(()) => {
                                pomotui::storage::save_app_config(&app_config)?;
                                command = Some(Command::Configure(app_config.timer.clone()));
                            }
                            Err(error) => {
                                notice = Some(Notice::from_error(&error));
                                app_config = pomotui::storage::load_app_config()?;
                            }
                        }
                    }
                    if let Some(cmd) = command {
                        send_timer_command(core.as_ref(), remote.as_deref(), cmd, &mut connection_error)
                            .await?;
                    }
                }
            }
        }
        Ok::<(), anyhow::Error>(())
    }
    .await;
    drop(term);
    drop(terminal_guard);
    result
}

/// Sends a timer command to the local engine or the daemon. Daemon failures are shown in the
/// header's connection status instead of ending the session.
async fn send_timer_command(
    core: Option<&std::sync::Arc<AppCore>>,
    remote: Option<&std::path::Path>,
    command: Command,
    connection_error: &mut Option<String>,
) -> anyhow::Result<()> {
    if let Some(engine) = core {
        engine.command(command).await?;
    } else if let Some(path) = remote {
        match pomotui::ipc::request(path, command).await {
            Ok(response) if response.success => *connection_error = None,
            Ok(response) => *connection_error = response.error,
            Err(error) => *connection_error = Some(error.to_string()),
        }
    }
    Ok(())
}

/// The terminal window title: remaining time first, so it stays readable in narrow tabs.
fn terminal_title(status: &Status) -> String {
    if status.recovered {
        return "Pomotui · recovered session".into();
    }
    let seconds = status.remaining_seconds;
    let time = if seconds >= 3600 {
        format!("{}:{:02}:{:02}", seconds / 3600, (seconds % 3600) / 60, seconds % 60)
    } else {
        format!("{:02}:{:02}", seconds / 60, seconds % 60)
    };
    let mut title = if status.finished {
        format!("{} complete", status.session.label())
    } else {
        format!("{time} {}", status.session.label())
    };
    if let Some(task) = &status.task {
        title.push_str(" · ");
        title.push_str(task);
    }
    if !status.running && !status.finished {
        title.push_str(" (paused)");
    }
    title
}

/// Saves and restores the window title through the xterm title stack; terminals without one
/// ignore these sequences.
const PUSH_TITLE: &str = "\x1b[22;0t";
const POP_TITLE: &str = "\x1b[23;0t";

/// Restores the user's terminal on normal errors and unwinding panics.
struct TerminalSession;
impl TerminalSession {
    fn enter() -> anyhow::Result<Self> {
        enable_raw_mode()?;
        if let Err(error) = execute!(io::stdout(), EnterAlternateScreen, EnableMouseCapture) {
            let _ = disable_raw_mode();
            return Err(error.into());
        }
        let _ = execute!(io::stdout(), crossterm::style::Print(PUSH_TITLE));
        Ok(Self)
    }
}
impl Drop for TerminalSession {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            DisableMouseCapture,
            LeaveAlternateScreen,
            crossterm::cursor::Show,
            crossterm::style::Print(POP_TITLE)
        );
    }
}
/// Collects one line of text in a themed modal drawn over the last TUI frame.
/// Returns `None` when the user cancels with Esc or Ctrl+C.
/// The task switcher: open tasks grouped by subject (in sidebar order, soonest due first), with
/// type-to-search over task and subject names. Returns the chosen task's name.
fn pick_task(
    tasks: &[pomotui::storage::Task],
    subjects: &[tui::Subject],
    note_subjects: &[&str],
    active: Option<&str>,
    today: chrono::NaiveDate,
) -> anyhow::Result<Option<String>> {
    let order = |subject: &str| {
        subjects
            .iter()
            .position(|candidate| candidate.name.eq_ignore_ascii_case(subject))
            .unwrap_or(usize::MAX)
    };
    let mut all: Vec<tui::PickerEntry> = tasks
        .iter()
        .filter(|task| !task.completed)
        .map(|task| tui::PickerEntry {
            name: task.name.clone(),
            subject: task.subject(),
            due: task.due,
            active: active.is_some_and(|name| name.eq_ignore_ascii_case(&task.name)),
        })
        .collect();
    all.sort_by_key(|entry| {
        (
            order(&entry.subject),
            entry.subject.to_lowercase(),
            entry.due.is_none(),
            entry.due,
            entry.name.to_lowercase(),
        )
    });
    let snapshot = tui::last_frame();
    let mut term = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let mut query: Vec<char> = Vec::new();
    let mut cursor = 0usize;
    let mut selected = all.iter().position(|entry| entry.active).unwrap_or(0);
    let outcome = loop {
        let text: String = query.iter().collect();
        let needle = text.to_lowercase();
        let entries: Vec<tui::PickerEntry> = all
            .iter()
            .filter(|entry| {
                needle.is_empty()
                    || entry.name.to_lowercase().contains(&needle)
                    || entry.subject.to_lowercase().contains(&needle)
            })
            .cloned()
            .collect();
        selected = selected.min(entries.len().saturating_sub(1));
        term.draw(|f| {
            tui::draw_picker(f, snapshot.as_ref(), &text, cursor, &entries, selected, note_subjects, today)
        })?;
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let before = text.clone();
        match key.code {
            KeyCode::Enter => break entries.get(selected).map(|entry| entry.name.clone()),
            KeyCode::Esc => break None,
            KeyCode::Char('c') if ctrl => break None,
            KeyCode::Up => selected = selected.saturating_sub(1),
            KeyCode::Char('p') if ctrl => selected = selected.saturating_sub(1),
            KeyCode::Down => selected = (selected + 1).min(entries.len().saturating_sub(1)),
            KeyCode::Char('n') if ctrl => selected = (selected + 1).min(entries.len().saturating_sub(1)),
            KeyCode::PageUp => selected = selected.saturating_sub(8),
            KeyCode::PageDown => selected = (selected + 8).min(entries.len().saturating_sub(1)),
            KeyCode::Char('u') if ctrl => {
                query.drain(..cursor);
                cursor = 0;
            }
            KeyCode::Char(character) if !ctrl => {
                query.insert(cursor, character);
                cursor += 1;
            }
            KeyCode::Backspace if cursor > 0 => {
                cursor -= 1;
                query.remove(cursor);
            }
            KeyCode::Left => cursor = cursor.saturating_sub(1),
            KeyCode::Right => cursor = (cursor + 1).min(query.len()),
            _ => {}
        }
        // A new search starts from the best match.
        if query.iter().collect::<String>() != before {
            selected = 0;
        }
    };
    drop(term);
    tui::request_redraw();
    Ok(outcome)
}

/// `initial` pre-fills the field (for example the current name when renaming).
fn prompt(label: &str, initial: &str) -> anyhow::Result<Option<String>> {
    let snapshot = tui::last_frame();
    let mut term = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let mut input: Vec<char> = initial.chars().collect();
    let mut cursor = input.len();
    let outcome = loop {
        let text: String = input.iter().collect();
        term.draw(|f| tui::draw_prompt(f, snapshot.as_ref(), label, &text, cursor))?;
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Enter => break Some(text.trim().to_string()),
            KeyCode::Esc => break None,
            KeyCode::Char('c') if ctrl => break None,
            KeyCode::Char('u') if ctrl => {
                input.drain(..cursor);
                cursor = 0;
            }
            KeyCode::Char('w') if ctrl => {
                let mut start = cursor;
                while start > 0 && input[start - 1].is_whitespace() {
                    start -= 1;
                }
                while start > 0 && !input[start - 1].is_whitespace() {
                    start -= 1;
                }
                input.drain(start..cursor);
                cursor = start;
            }
            KeyCode::Char('a') if ctrl => cursor = 0,
            KeyCode::Char('e') if ctrl => cursor = input.len(),
            KeyCode::Char(character) if !ctrl => {
                input.insert(cursor, character);
                cursor += 1;
            }
            KeyCode::Backspace if cursor > 0 => {
                cursor -= 1;
                input.remove(cursor);
            }
            KeyCode::Delete if cursor < input.len() => {
                input.remove(cursor);
            }
            KeyCode::Left => cursor = cursor.saturating_sub(1),
            KeyCode::Right => cursor = (cursor + 1).min(input.len()),
            KeyCode::Home => cursor = 0,
            KeyCode::End => cursor = input.len(),
            _ => {}
        }
    };
    drop(term);
    tui::request_redraw();
    Ok(outcome)
}

/// A short message shown in the TUI status line instead of interrupting the session.
struct Notice {
    text: String,
    kind: tui::NoticeKind,
    at: Instant,
}

impl Notice {
    const CONFIRM_WINDOW: Duration = Duration::from_secs(4);

    fn new(kind: tui::NoticeKind, text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            kind,
            at: Instant::now(),
        }
    }
    fn info(text: impl Into<String>) -> Self {
        Self::new(tui::NoticeKind::Info, text)
    }
    fn success(text: impl Into<String>) -> Self {
        Self::new(tui::NoticeKind::Success, text)
    }
    fn warning(text: impl Into<String>) -> Self {
        Self::new(tui::NoticeKind::Warning, text)
    }
    fn error(text: impl Into<String>) -> Self {
        Self::new(tui::NoticeKind::Error, text)
    }
    fn from_error(error: &anyhow::Error) -> Self {
        let text = error.to_string();
        let mut characters = text.chars();
        let text = match characters.next() {
            Some(first) => first.to_uppercase().chain(characters).collect(),
            None => "Something went wrong".to_string(),
        };
        Self::error(text)
    }
    fn visible(&self) -> bool {
        let lifetime = match self.kind {
            tui::NoticeKind::Error => Duration::from_secs(6),
            tui::NoticeKind::Warning => Self::CONFIRM_WINDOW,
            _ => Duration::from_millis(3500),
        };
        self.at.elapsed() < lifetime
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingChange {
    Decrease,
    Increase,
    Activate,
}

fn adjust_bool(target: &mut bool, change: SettingChange) -> bool {
    let next = match change {
        SettingChange::Decrease => false,
        SettingChange::Increase => true,
        SettingChange::Activate => !*target,
    };
    if next == *target {
        false
    } else {
        *target = next;
        true
    }
}

fn adjust_u64(target: &mut u64, change: SettingChange, step: u64, min: u64, max: u64) -> bool {
    let next = match change {
        SettingChange::Decrease => target.saturating_sub(step).max(min),
        SettingChange::Increase | SettingChange::Activate => target.saturating_add(step).min(max),
    };
    if next == *target {
        false
    } else {
        *target = next;
        true
    }
}

fn adjust_u32(target: &mut u32, change: SettingChange, step: u32, min: u32, max: u32) -> bool {
    let next = match change {
        SettingChange::Decrease => target.saturating_sub(step).max(min),
        SettingChange::Increase | SettingChange::Activate => target.saturating_add(step).min(max),
    };
    if next == *target {
        false
    } else {
        *target = next;
        true
    }
}

fn adjust_u8(target: &mut u8, change: SettingChange, step: u8, max: u8) -> bool {
    let next = match change {
        SettingChange::Decrease => target.saturating_sub(step),
        SettingChange::Increase | SettingChange::Activate => target.saturating_add(step).min(max),
    };
    if next == *target {
        false
    } else {
        *target = next;
        true
    }
}

fn cycle_urgency(value: &str, forward: bool) -> &'static str {
    const URGENCIES: [&str; 3] = ["low", "normal", "critical"];
    let index = URGENCIES
        .iter()
        .position(|item| item.eq_ignore_ascii_case(value))
        .unwrap_or(1);
    let next = if forward {
        (index + 1) % URGENCIES.len()
    } else {
        (index + URGENCIES.len() - 1) % URGENCIES.len()
    };
    URGENCIES[next]
}

async fn apply_setting(
    config: &mut pomotui::storage::AppConfig,
    id: tui::SettingId,
    change: SettingChange,
    notice: &mut Option<Notice>,
) -> anyhow::Result<bool> {
    use pomotui::themes;
    use tui::SettingId::*;

    let changed = match id {
        WorkMinutes => adjust_u64(&mut config.timer.work_minutes, change, 5, 1, 240),
        ShortBreakMinutes => adjust_u64(&mut config.timer.short_break_minutes, change, 1, 1, 120),
        LongBreakMinutes => adjust_u64(&mut config.timer.long_break_minutes, change, 1, 1, 180),
        LongBreakInterval => adjust_u32(&mut config.timer.long_break_interval, change, 1, 1, 20),
        ResetCycleDaily => adjust_bool(&mut config.timer.reset_cycle_daily, change),
        // Handled by the settings screen, which sends the engine command.
        ResetCycle => false,
        AutoStartBreaks => adjust_bool(&mut config.timer.auto_start_breaks, change),
        AutoStartWork => adjust_bool(&mut config.timer.auto_start_work, change),
        AutoTransition => adjust_bool(&mut config.timer.auto_transition, change),
        CountdownWarnings => adjust_bool(&mut config.notifications.countdown_warnings, change),
        WarningThresholds => {
            if change != SettingChange::Activate {
                false
            } else {
                let Some(value) = prompt(
                    "Warning thresholds in seconds, comma separated (e.g. 300,60,30)",
                    &config
                        .timer
                        .countdown_warning_seconds
                        .iter()
                        .map(u64::to_string)
                        .collect::<Vec<_>>()
                        .join(","),
                )? else {
                    return Ok(false);
                };
                let parsed = value
                    .split(',')
                    .map(|part| part.trim().parse::<u64>())
                    .collect::<Result<Vec<_>, _>>();
                match parsed {
                    Ok(thresholds) => {
                        config.timer.countdown_warning_seconds = thresholds;
                        true
                    }
                    Err(error) => {
                        tracing::warn!(%error, "invalid countdown warning thresholds");
                        *notice = Some(Notice::error(
                            "Use whole seconds separated by commas, for example 300,60,30",
                        ));
                        false
                    }
                }
            }
        }
        DailyPomodoros => adjust_u32(&mut config.goals.daily_pomodoros, change, 1, 1, 100),
        DailyFocusMinutes => adjust_u32(&mut config.goals.daily_focus_minutes, change, 5, 5, 1440),
        WeeklyPomodoros => adjust_u32(&mut config.goals.weekly_pomodoros, change, 1, 1, 700),
        Theme => {
            let theme = match change {
                SettingChange::Decrease => themes::previous(&config.appearance.theme),
                _ => themes::next(&config.appearance.theme),
            };
            config.appearance.theme = theme.name.into();
            true
        }
        IconMode => {
            let mode = pomotui::icons::IconMode::parse(&config.appearance.icon_mode);
            let mode = match change {
                SettingChange::Decrease => mode.previous(),
                _ => mode.next(),
            };
            config.appearance.icon_mode = mode.label().into();
            true
        }
        CustomPalette => {
            if change != SettingChange::Activate {
                false
            } else {
                let Some(field) = prompt(
                    "Custom color field: background, foreground, accent, border, success, warning, error",
                    "",
                )? else {
                    return Ok(false);
                };
                let Some(value) = prompt(
                    "Six-digit hex color, e.g. #cba6f7",
                    &custom_color(&config.appearance.custom_theme, &field).unwrap_or_default(),
                )? else {
                    return Ok(false);
                };
                match set_custom_color(&mut config.appearance.custom_theme, &field, value) {
                    Ok(()) => {
                        config.appearance.theme = "custom".into();
                        true
                    }
                    Err(error) => {
                        tracing::warn!(%error, "invalid custom theme edit");
                        *notice = Some(Notice::from_error(&error));
                        false
                    }
                }
            }
        }
        CompactLayout => adjust_bool(&mut config.appearance.compact_mode, change),
        DesktopNotifications => adjust_bool(&mut config.notifications.enabled, change),
        Urgency => {
            let next = cycle_urgency(
                &config.notifications.urgency,
                change != SettingChange::Decrease,
            );
            if next.eq_ignore_ascii_case(&config.notifications.urgency) {
                false
            } else {
                config.notifications.urgency = next.into();
                true
            }
        }
        CompletionSound => adjust_bool(&mut config.notifications.sound_enabled, change),
        TerminalBell => adjust_bool(&mut config.notifications.terminal_bell, change),
        Volume => adjust_u8(&mut config.audio.volume, change, 5, 100),
        WorkSound => {
            if change != SettingChange::Activate {
                false
            } else {
                let Some(path) = prompt(
                    "Work completion sound file (empty clears)",
                    config.audio.work_complete.as_deref().unwrap_or_default(),
                )?
                else {
                    return Ok(false);
                };
                if path.trim().is_empty() {
                    config.audio.work_complete = None;
                } else {
                    config.audio.work_complete = Some(path);
                    config.notifications.sound_enabled = true;
                }
                true
            }
        }
        BreakSound => {
            if change != SettingChange::Activate {
                false
            } else {
                let Some(path) = prompt(
                    "Break completion sound file (empty clears)",
                    config.audio.break_complete.as_deref().unwrap_or_default(),
                )? else {
                    return Ok(false);
                };
                config.audio.break_complete = (!path.trim().is_empty()).then_some(path);
                true
            }
        }
        LongBreakSound => {
            if change != SettingChange::Activate {
                false
            } else {
                let Some(path) = prompt(
                    "Long-break completion sound file (empty clears)",
                    config.audio.long_break_complete.as_deref().unwrap_or_default(),
                )? else {
                    return Ok(false);
                };
                config.audio.long_break_complete = (!path.trim().is_empty()).then_some(path);
                true
            }
        }
        TestNotification => {
            if change == SettingChange::Activate {
                if pomotui::integrations::test_notification().await {
                    *notice = Some(Notice::success("Test notification sent"));
                } else {
                    tracing::warn!(
                        "notification test failed; check notify-send and the desktop notification service"
                    );
                    *notice = Some(Notice::error(
                        "Notification test failed. Check notify-send and your notification service",
                    ));
                }
            }
            false
        }
        TestSound => {
            if change == SettingChange::Activate {
                if pomotui::integrations::test_audio(None).await {
                    *notice = Some(Notice::success("Test sound played"));
                } else {
                    tracing::warn!("audio test failed; configure a sound file and install paplay");
                    *notice = Some(Notice::error(
                        "Sound test failed. Set a work sound file and install paplay",
                    ));
                }
            }
            false
        }
        IdlePausing => adjust_bool(&mut config.idle_detection.enabled, change),
        IdleThreshold => adjust_u32(
            &mut config.idle_detection.pause_after_minutes,
            change,
            1,
            1,
            240,
        ),
        ResumeAfterIdle => adjust_bool(&mut config.idle_detection.resume_after_idle, change),
        SessionStartHook => {
            if change != SettingChange::Activate {
                false
            } else {
                let Some(path) = prompt(
                    "Session-start hook executable (empty clears)",
                    config.hooks.on_session_start.as_deref().unwrap_or_default(),
                )? else {
                    return Ok(false);
                };
                config.hooks.on_session_start = (!path.trim().is_empty()).then_some(path);
                true
            }
        }
        WorkCompleteHook => {
            if change != SettingChange::Activate {
                false
            } else {
                let Some(path) = prompt(
                    "Work-completion hook executable (empty clears)",
                    config.hooks.on_work_complete.as_deref().unwrap_or_default(),
                )? else {
                    return Ok(false);
                };
                config.hooks.on_work_complete = (!path.trim().is_empty()).then_some(path);
                true
            }
        }
        NotesSync => {
            let changed = adjust_bool(&mut config.notes_sync.enabled, change);
            if changed && config.notes_sync.enabled {
                *notice = Some(sync_notes_notice(&config.notes_sync));
            }
            changed
        }
        NotesPath => {
            if change != SettingChange::Activate {
                false
            } else {
                let Some(path) = prompt(
                    "Notes folder or Markdown file, e.g. ~/Obsidian/Tasks (empty clears)",
                    config.notes_sync.path.as_deref().unwrap_or_default(),
                )?
                else {
                    return Ok(false);
                };
                if path.trim().is_empty() {
                    config.notes_sync.path = None;
                    true
                } else {
                    match pomotui::notes::check_path(&path) {
                        Ok(_) => {
                            config.notes_sync.path = Some(path.trim().to_string());
                            if config.notes_sync.enabled {
                                *notice = Some(sync_notes_notice(&config.notes_sync));
                            } else {
                                *notice = Some(Notice::info(
                                    "Folder saved. Turn on \"Sync tasks from notes\" to start syncing",
                                ));
                            }
                            true
                        }
                        Err(error) => {
                            *notice = Some(Notice::from_error(&error));
                            false
                        }
                    }
                }
            }
        }
        NotesSyncNow => {
            if change == SettingChange::Activate {
                *notice = Some(if config.notes_sync.enabled {
                    sync_notes_notice(&config.notes_sync)
                } else {
                    Notice::warning("Turn on \"Sync tasks from notes\" first")
                });
            }
            false
        }
        BreakCompleteHook => {
            if change != SettingChange::Activate {
                false
            } else {
                let Some(path) = prompt(
                    "Break-completion hook executable (empty clears)",
                    config.hooks.on_break_complete.as_deref().unwrap_or_default(),
                )? else {
                    return Ok(false);
                };
                config.hooks.on_break_complete = (!path.trim().is_empty()).then_some(path);
                true
            }
        }
    };
    Ok(changed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Screen {
    Dashboard,
    Tasks,
    History,
    Statistics,
    Settings,
    Help,
}
fn extra_key(config: &pomotui::storage::AppConfig, action: &str, default: &str) -> String {
    config
        .keybindings
        .extra
        .get(action)
        .cloned()
        .unwrap_or_else(|| default.to_string())
}
fn key_matches(code: KeyCode, binding: &str) -> bool {
    let binding = binding.to_ascii_lowercase();
    match (code, binding.as_str()) {
        (KeyCode::Esc, "esc" | "escape")
        | (KeyCode::Tab, "tab")
        | (KeyCode::BackTab, "backtab")
        | (KeyCode::Enter, "enter")
        | (KeyCode::Up, "up")
        | (KeyCode::Down, "down")
        | (KeyCode::Left, "left")
        | (KeyCode::Right, "right")
        | (KeyCode::Home, "home")
        | (KeyCode::End, "end")
        | (KeyCode::PageUp, "pageup")
        | (KeyCode::PageDown, "pagedown") => true,
        _ => match code {
            KeyCode::Char(' ') => binding == "space",
            KeyCode::Char(value) => {
                binding.len() == 1 && binding.as_bytes()[0].eq_ignore_ascii_case(&(value as u8))
            }
            _ => false,
        },
    }
}

fn canonical_key(key: &str) -> Option<KeyCode> {
    Some(match key.to_ascii_lowercase().as_str() {
        "space" => KeyCode::Char(' '),
        "esc" | "escape" => KeyCode::Esc,
        "tab" => KeyCode::Tab,
        "backtab" => KeyCode::BackTab,
        "enter" => KeyCode::Enter,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" => KeyCode::PageUp,
        "pagedown" => KeyCode::PageDown,
        value if value.len() == 1 => KeyCode::Char(value.chars().next()?),
        _ => return None,
    })
}

fn remap_screen_key(
    code: KeyCode,
    screen: Screen,
    bindings: &pomotui::storage::KeyBindingsConfig,
) -> KeyCode {
    let actions: &[(&str, &str)] = match screen {
        Screen::Dashboard | Screen::Help => &[],
        Screen::Tasks => &[
            ("move_up", "up"),
            ("move_down", "down"),
            ("select", "enter"),
            ("task_add", "a"),
            ("task_rename", "r"),
            ("task_delete", "d"),
            ("task_complete", "x"),
            ("task_target", "g"),
            ("task_filter", "f"),
            ("task_sort", "o"),
        ],
        Screen::History => &[
            ("move_up", "up"),
            ("move_down", "down"),
            ("history_filter", "f"),
            ("history_delete", "d"),
        ],
        Screen::Statistics => &[],
        Screen::Settings => &[
            ("move_up", "up"),
            ("move_down", "down"),
            ("select", "enter"),
        ],
    };
    for (action, default) in actions {
        if bindings
            .extra
            .get(*action)
            .is_some_and(|key| key_matches(code, key))
        {
            return canonical_key(default).unwrap_or(code);
        }
    }
    code
}

fn set_keybinding(
    bindings: &mut pomotui::storage::KeyBindingsConfig,
    action: &str,
    key: String,
) -> anyhow::Result<()> {
    let action = action.to_ascii_lowercase();
    let target = match action.as_str() {
        "toggle" | "start_pause" => &mut bindings.toggle,
        "reset" => &mut bindings.reset,
        "skip" => &mut bindings.skip,
        "next" => &mut bindings.next,
        "work" => &mut bindings.work,
        "short_break" => &mut bindings.short_break,
        "long_break" => &mut bindings.long_break,
        "tasks" => &mut bindings.tasks,
        "history" => &mut bindings.history,
        "statistics" | "stats" => &mut bindings.statistics,
        "settings" => &mut bindings.settings,
        "help" => &mut bindings.help,
        "quit" => &mut bindings.quit,
        _ => {
            anyhow::ensure!(
                bindings.extra.contains_key(&action),
                "unknown key action '{action}'"
            );
            bindings.extra.get_mut(&action).unwrap()
        }
    };
    *target = if key.eq_ignore_ascii_case("space") {
        "space".into()
    } else {
        key.to_ascii_lowercase()
    };
    Ok(())
}
/// Runs a full notes sync and describes the result.
fn sync_notes_notice(config: &pomotui::notes::NotesSyncConfig) -> Notice {
    match pomotui::notes::sync(config, true) {
        Ok(Some(report)) => Notice::success(report.summary()),
        Ok(None) => Notice::info("Notes sync is off"),
        Err(error) => Notice::from_error(&error),
    }
}
fn custom_color(palette: &pomotui::themes::CustomPalette, field: &str) -> Option<String> {
    Some(
        match field.trim().to_ascii_lowercase().as_str() {
            "background" => &palette.background,
            "foreground" => &palette.foreground,
            "accent" => &palette.accent,
            "border" => &palette.border,
            "success" => &palette.success,
            "warning" => &palette.warning,
            "error" => &palette.error,
            _ => return None,
        }
        .clone(),
    )
}
fn set_custom_color(
    palette: &mut pomotui::themes::CustomPalette,
    field: &str,
    value: String,
) -> anyhow::Result<()> {
    let mut candidate = palette.clone();
    let target = match field.trim().to_ascii_lowercase().as_str() {
        "background" => &mut candidate.background,
        "foreground" => &mut candidate.foreground,
        "accent" => &mut candidate.accent,
        "border" => &mut candidate.border,
        "success" => &mut candidate.success,
        "warning" => &mut candidate.warning,
        "error" => &mut candidate.error,
        _ => anyhow::bail!(
            "choose background, foreground, accent, border, success, warning, or error"
        ),
    };
    *target = value;
    candidate.validate()?;
    *palette = candidate;
    Ok(())
}
#[cfg(test)]
mod cli_tests {
    use super::*;

    #[test]
    fn parses_json_status_and_task_commands() {
        let status = Args::try_parse_from(["pomotui", "status", "--json"]).unwrap();
        assert!(matches!(status.command, Some(Cli::Status { json: true })));

        let task = Args::try_parse_from(["pomotui", "task", "add", "Study mathematics"]).unwrap();
        assert!(matches!(
            task.command,
            Some(Cli::Task {
                command: TaskCli::Add { name }
            }) if name == "Study mathematics"
        ));
    }

    #[test]
    fn parses_config_and_history_filters() {
        let config = Args::try_parse_from([
            "pomotui",
            "config",
            "--auto-transition",
            "false",
            "--long-break-complete-sound",
            "./long.wav",
            "--countdown-warning-seconds",
            "600,120,30",
            "--on-session-start-hook",
            "./start.sh",
        ])
        .unwrap();
        assert!(matches!(
            config.command,
            Some(Cli::Config {
                auto_transition: Some(false),
                long_break_complete_sound: Some(path),
                on_session_start_hook: Some(hook),
                countdown_warning_seconds: Some(warnings),
                ..
            }) if path == "./long.wav" && hook == "./start.sh" && warnings == [600, 120, 30]
        ));
        let config = Args::try_parse_from([
            "pomotui",
            "config",
            "--work-minutes",
            "30",
            "--auto-start-breaks",
            "true",
        ])
        .unwrap();
        assert!(matches!(
            config.command,
            Some(Cli::Config {
                work_minutes: Some(30),
                auto_start_breaks: Some(true),
                ..
            })
        ));

        let history = Args::try_parse_from([
            "pomotui",
            "history",
            "--date",
            "2026-11-15",
            "--session",
            "work",
            "--task",
            "Study mathematics",
        ])
        .unwrap();
        assert!(matches!(
            history.command,
            Some(Cli::History {
                session: Some(ref session),
                task: Some(ref task),
                ..
            }) if session == "work" && task == "Study mathematics"
        ));
    }

    #[test]
    fn parses_daemon_foreground_and_keybinding_commands() {
        let foreground =
            Args::try_parse_from(["pomotui", "daemon", "start", "--foreground"]).unwrap();
        assert!(matches!(
            foreground.command,
            Some(Cli::Daemon {
                command: DaemonCli::Start { foreground: true }
            })
        ));
        let key = Args::try_parse_from(["pomotui", "key", "set", "toggle", "space"]).unwrap();
        assert!(matches!(
            key.command,
            Some(Cli::Key {
                command: KeyCli::Set { ref action, ref key }
            }) if action == "toggle" && key == "space"
        ));
    }
}
