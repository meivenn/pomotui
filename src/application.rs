//! Application-level operations that coordinate the timer core with persisted app data.
use crate::{AppCore, analytics, core::CoreEvent, storage};
use chrono::{Duration, Local};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum TaskCommand {
    List,
    Add { name: String },
    Rename { name: String, new_name: String },
    Delete { name: String },
    Complete { name: String, completed: bool },
    Target { name: String, pomodoros: u32 },
    Select { name: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "query", content = "value", rename_all = "snake_case")]
pub enum ApplicationRequest {
    Tasks(TaskCommand),
    Configuration,
    Statistics,
    ResetStatistics,
    DeleteSession(uuid::Uuid),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "result", content = "value", rename_all = "snake_case")]
pub enum ApplicationResponse {
    Tasks(Vec<storage::Task>),
    Configuration(Box<storage::AppConfig>),
    Statistics(StatisticsReport),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatisticsReport {
    pub today: analytics::Summary,
    pub week: analytics::Summary,
    pub month: analytics::Summary,
    pub current_streak: u32,
}

pub async fn execute(
    core: Option<&AppCore>,
    request: ApplicationRequest,
) -> anyhow::Result<ApplicationResponse> {
    match request {
        ApplicationRequest::Tasks(command) => execute_task(core, command).await,
        ApplicationRequest::Configuration => Ok(ApplicationResponse::Configuration(Box::new(
            storage::load_app_config()?,
        ))),
        ApplicationRequest::Statistics => Ok(ApplicationResponse::Statistics(statistics_report()?)),
        ApplicationRequest::ResetStatistics => {
            storage::clear_history()?;
            if let Some(core) = core {
                core.publish_event(CoreEvent::StatisticsChanged);
            }
            Ok(ApplicationResponse::Statistics(statistics_report()?))
        }
        ApplicationRequest::DeleteSession(session_id) => {
            anyhow::ensure!(
                storage::delete_session(session_id)?,
                "That session is no longer in the history"
            );
            if let Some(core) = core {
                core.publish_event(CoreEvent::StatisticsChanged);
            }
            Ok(ApplicationResponse::Statistics(statistics_report()?))
        }
    }
}

fn statistics_report() -> anyhow::Result<StatisticsReport> {
    let history = storage::history()?;
    let today = Local::now().date_naive();
    Ok(StatisticsReport {
        today: analytics::summarize(&history, today, today),
        week: analytics::summarize(&history, today - Duration::days(6), today),
        month: analytics::summarize(&history, analytics::month_start(), today),
        current_streak: analytics::current_streak(&history),
    })
}

/// Background notes sync for task listings. When a note edit renames the task the timer is
/// on, the timer follows it so the session is recorded under the new name.
pub async fn sync_notes(core: Option<&AppCore>, config: &crate::notes::NotesSyncConfig) {
    let Some(report) = crate::notes::sync_quietly(config) else {
        return;
    };
    let Some(core) = core else {
        return;
    };
    let active = core.status().await.task;
    for (old, new) in report.renamed {
        if active.as_deref().is_some_and(|task| task.eq_ignore_ascii_case(&old)) {
            let _ = core.command(crate::Command::SetTask(Some(new))).await;
        }
    }
}

async fn execute_task(
    core: Option<&AppCore>,
    command: TaskCommand,
) -> anyhow::Result<ApplicationResponse> {
    match command {
        TaskCommand::List => {
            if let Ok(config) = storage::load_app_config() {
                sync_notes(core, &config.notes_sync).await;
            }
        }
        TaskCommand::Add { name } => {
            storage::add_task(name.clone())?;
            publish_task_change(core, "added", Some(name));
        }
        TaskCommand::Rename { name, new_name } => {
            let active = if let Some(core) = core {
                core.status()
                    .await
                    .task
                    .is_some_and(|task| task.eq_ignore_ascii_case(&name))
            } else {
                false
            };
            storage::rename_task(&name, new_name.clone())?;
            if active {
                core.expect("active task implies a core")
                    .command(crate::Command::SetTask(Some(new_name.clone())))
                    .await?;
            }
            publish_task_change(core, "renamed", Some(new_name));
        }
        TaskCommand::Delete { name } => {
            let active = if let Some(core) = core {
                core.status()
                    .await
                    .task
                    .is_some_and(|task| task.eq_ignore_ascii_case(&name))
            } else {
                false
            };
            storage::delete_task(&name)?;
            if active {
                core.expect("active task implies a core")
                    .command(crate::Command::SetTask(None))
                    .await?;
            }
            publish_task_change(core, "deleted", Some(name));
        }
        TaskCommand::Complete { name, completed } => {
            storage::complete_task(&name, completed)?;
            publish_task_change(
                core,
                if completed { "completed" } else { "reopened" },
                Some(name),
            );
        }
        TaskCommand::Target { name, pomodoros } => {
            storage::target_task(&name, pomodoros)?;
            publish_task_change(core, "target_changed", Some(name));
        }
        TaskCommand::Select { name } => {
            anyhow::ensure!(
                storage::tasks()?
                    .iter()
                    .any(|task| task.name.eq_ignore_ascii_case(&name)),
                "no saved task named '{name}'"
            );
            let core = core.ok_or_else(|| {
                anyhow::anyhow!("active task selection requires a running timer instance")
            })?;
            core.command(crate::Command::SetTask(Some(name.clone())))
                .await?;
            publish_task_change(Some(core), "selected", Some(name));
        }
    }
    Ok(ApplicationResponse::Tasks(storage::tasks()?))
}

fn publish_task_change(core: Option<&AppCore>, action: &str, name: Option<String>) {
    if let Some(core) = core {
        core.publish_event(CoreEvent::TasksChanged {
            action: action.into(),
            task: name,
        });
    }
}
