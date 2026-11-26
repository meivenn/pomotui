use crate::{AppCore, Command};
use serde::{Deserialize, Serialize};
use std::path::Path;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream, unix::OwnedReadHalf},
};
pub const PROTOCOL_VERSION: u16 = 3;
/// What this build's daemon understands beyond the wire protocol. Raised whenever shared data
/// gains fields (such as a task's note source), so a client can tell that a running daemon
/// is older than itself. Daemons from before this field report 0.
pub const FEATURE_LEVEL: u32 = 3;
#[derive(Serialize, Deserialize)]
pub struct Request {
    pub version: u16,
    pub command: Command,
    #[serde(default)]
    pub subscribe_events: bool,
    #[serde(default)]
    pub application: Option<crate::application::ApplicationRequest>,
}
#[derive(Serialize, Deserialize)]
pub struct Response {
    pub version: u16,
    pub success: bool,
    pub status: Option<crate::Status>,
    pub error: Option<String>,
    #[serde(default)]
    pub event: Option<crate::CoreEvent>,
    #[serde(default)]
    pub application: Option<crate::application::ApplicationResponse>,
    #[serde(default)]
    pub features: u32,
}
pub async fn bind(path: &Path) -> anyhow::Result<UnixListener> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    if path.exists() {
        if UnixStream::connect(path).await.is_ok() {
            anyhow::bail!(
                "another Pomotui daemon is already listening on {}",
                path.display()
            );
        }
        std::fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(listener)
}
pub async fn serve(
    listener: UnixListener,
    core: std::sync::Arc<AppCore>,
    shutdown: tokio::sync::watch::Sender<bool>,
) -> anyhow::Result<()> {
    let mut signal = shutdown.subscribe();
    // Task/config/history files are shared by every daemon client. Serialize
    // application requests so two clients cannot read-modify-write the same
    // JSON document concurrently and lose one another's updates.
    let application_lock = std::sync::Arc::new(tokio::sync::Mutex::new(()));
    loop {
        tokio::select! {r=listener.accept()=>{let (stream,_)=r?;let c=core.clone();let shut=shutdown.clone();let app_lock=application_lock.clone();tokio::spawn(async move{let _=serve_one(stream,c,shut,app_lock).await;});},_=signal.changed()=>break}
    }
    Ok(())
}
async fn serve_one(
    stream: UnixStream,
    core: std::sync::Arc<AppCore>,
    shutdown: tokio::sync::watch::Sender<bool>,
    application_lock: std::sync::Arc<tokio::sync::Mutex<()>>,
) -> anyhow::Result<()> {
    let (r, mut w) = stream.into_split();
    let mut r = BufReader::new(r);
    let mut line = String::new();
    r.read_line(&mut line).await?;
    let response = match serde_json::from_str::<Request>(&line) {
        Ok(req) if req.version == PROTOCOL_VERSION => {
            if req.subscribe_events {
                if req.application.is_some() || !matches!(req.command, Command::Status) {
                    Response {
                        version: PROTOCOL_VERSION,
                        features: FEATURE_LEVEL,
                        success: false,
                        status: None,
                        error: Some("event subscriptions require a status request".into()),
                        event: None,
                        application: None,
                    }
                } else {
                    let mut events = core.subscribe();
                    let initial = Response {
                        version: PROTOCOL_VERSION,
                        features: FEATURE_LEVEL,
                        success: true,
                        status: Some(core.status().await),
                        error: None,
                        event: None,
                        application: None,
                    };
                    w.write_all(format!("{}\n", serde_json::to_string(&initial)?).as_bytes())
                        .await?;
                    loop {
                        let event = match events.recv().await {
                            Ok(event) => Some(event),
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => None,
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        };
                        let update = Response {
                            version: PROTOCOL_VERSION,
                            features: FEATURE_LEVEL,
                            success: true,
                            status: Some(core.status().await),
                            error: None,
                            event,
                            application: None,
                        };
                        if w.write_all(format!("{}\n", serde_json::to_string(&update)?).as_bytes())
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    return Ok(());
                }
            } else if req.application.is_some() && !matches!(req.command, Command::Status) {
                Response {
                    version: PROTOCOL_VERSION,
                    features: FEATURE_LEVEL,
                    success: false,
                    status: None,
                    error: Some("application requests must use the status command field".into()),
                    event: None,
                    application: None,
                }
            } else if let Some(application_request) = req.application {
                let _guard = application_lock.lock().await;
                match crate::application::execute(Some(core.as_ref()), application_request).await {
                    Ok(application) => Response {
                        version: PROTOCOL_VERSION,
                        features: FEATURE_LEVEL,
                        success: true,
                        status: Some(core.status().await),
                        error: None,
                        event: None,
                        application: Some(application),
                    },
                    Err(error) => Response {
                        version: PROTOCOL_VERSION,
                        features: FEATURE_LEVEL,
                        success: false,
                        status: None,
                        error: Some(error.to_string()),
                        event: None,
                        application: None,
                    },
                }
            } else {
                let stopping = matches!(req.command, Command::Shutdown);
                let result = core.command(req.command).await;
                if stopping {
                    let _ = shutdown.send(true);
                }
                match result {
                    Ok(s) => Response {
                        version: PROTOCOL_VERSION,
                        features: FEATURE_LEVEL,
                        success: true,
                        status: Some(s),
                        error: None,
                        event: None,
                        application: None,
                    },
                    Err(e) => Response {
                        version: PROTOCOL_VERSION,
                        features: FEATURE_LEVEL,
                        success: false,
                        status: None,
                        error: Some(e.to_string()),
                        event: None,
                        application: None,
                    },
                }
            }
        }
        Ok(_) => Response {
            version: PROTOCOL_VERSION,
            features: FEATURE_LEVEL,
            success: false,
            status: None,
            error: Some("unsupported protocol version".into()),
            event: None,
            application: None,
        },
        Err(e) => Response {
            version: PROTOCOL_VERSION,
            features: FEATURE_LEVEL,
            success: false,
            status: None,
            error: Some(format!("invalid request: {e}")),
            event: None,
            application: None,
        },
    };
    w.write_all(format!("{}\n", serde_json::to_string(&response)?).as_bytes())
        .await?;
    Ok(())
}
pub async fn request(path: &Path, command: Command) -> anyhow::Result<Response> {
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        request_inner(path, command),
    )
    .await
    .map_err(|_| anyhow::anyhow!("timed out waiting for Pomotui daemon"))?
}
async fn request_inner(path: &Path, command: Command) -> anyhow::Result<Response> {
    let mut stream = UnixStream::connect(path)
        .await
        .map_err(|e| anyhow::anyhow!("Pomotui daemon is unavailable: {e}"))?;
    stream
        .write_all(
            format!(
                "{}\n",
                serde_json::to_string(&Request {
                    version: PROTOCOL_VERSION,
                    command,
                    subscribe_events: false,
                    application: None,
                })?
            )
            .as_bytes(),
        )
        .await?;
    let mut r = BufReader::new(stream);
    let mut line = String::new();
    r.read_line(&mut line).await?;
    Ok(serde_json::from_str(&line)?)
}

pub async fn request_application(
    path: &Path,
    application: crate::application::ApplicationRequest,
) -> anyhow::Result<Response> {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        let mut stream = UnixStream::connect(path)
            .await
            .map_err(|error| anyhow::anyhow!("Pomotui daemon is unavailable: {error}"))?;
        stream
            .write_all(
                format!(
                    "{}\n",
                    serde_json::to_string(&Request {
                        version: PROTOCOL_VERSION,
                        command: Command::Status,
                        subscribe_events: false,
                        application: Some(application),
                    })?
                )
                .as_bytes(),
            )
            .await?;
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        anyhow::ensure!(
            reader.read_line(&mut line).await? > 0,
            "daemon closed the response stream"
        );
        Ok(serde_json::from_str(&line)?)
    })
    .await
    .map_err(|_| anyhow::anyhow!("timed out waiting for Pomotui daemon"))?
}

/// A long-lived IPC stream. Each received line contains a current status snapshot and, when
/// available, the core event which caused it.
pub struct EventStream {
    reader: BufReader<OwnedReadHalf>,
}
impl EventStream {
    pub async fn next(&mut self) -> anyhow::Result<Response> {
        let mut line = String::new();
        anyhow::ensure!(
            self.reader.read_line(&mut line).await? > 0,
            "daemon event stream closed"
        );
        Ok(serde_json::from_str(&line)?)
    }
}

pub async fn subscribe(path: &Path) -> anyhow::Result<(Response, EventStream)> {
    let stream = UnixStream::connect(path)
        .await
        .map_err(|e| anyhow::anyhow!("Pomotui daemon is unavailable: {e}"))?;
    let (read, mut write) = stream.into_split();
    write
        .write_all(
            format!(
                "{}\n",
                serde_json::to_string(&Request {
                    version: PROTOCOL_VERSION,
                    command: Command::Status,
                    subscribe_events: true,
                    application: None,
                })?
            )
            .as_bytes(),
        )
        .await?;
    let mut reader = BufReader::new(read);
    let mut line = String::new();
    anyhow::ensure!(
        reader.read_line(&mut line).await? > 0,
        "daemon closed event stream"
    );
    let initial: Response = serde_json::from_str(&line)?;
    anyhow::ensure!(
        initial.success,
        "{}",
        initial
            .error
            .as_deref()
            .unwrap_or("event subscription failed")
    );
    Ok((initial, EventStream { reader }))
}

pub async fn socket_is_active(path: &Path) -> bool {
    UnixStream::connect(path).await.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SessionKind, TimerConfig};
    use std::time::Duration;
    #[tokio::test]
    async fn clients_share_one_engine_and_stop_through_ipc() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("engine.sock");
        let listener = bind(&path).await.unwrap();
        assert!(bind(&path).await.is_err());
        let core = AppCore::new(TimerConfig::default(), None);
        let (tx, _rx) = tokio::sync::watch::channel(false);
        let server = tokio::spawn(serve(listener, core, tx));
        let (initial, mut events) = subscribe(&path).await.unwrap();
        let (second_initial, mut second_events) = subscribe(&path).await.unwrap();
        assert!(!initial.status.unwrap().running);
        assert!(!second_initial.status.unwrap().running);
        let first = request(&path, Command::Start).await.unwrap();
        assert!(first.status.unwrap().running);
        let update = tokio::time::timeout(Duration::from_secs(1), events.next())
            .await
            .unwrap()
            .unwrap();
        assert!(update.status.unwrap().running);
        assert!(matches!(
            update.event,
            Some(crate::CoreEvent::SessionStarted {
                session: SessionKind::Work,
                ..
            })
        ));
        let second_update = tokio::time::timeout(Duration::from_secs(1), second_events.next())
            .await
            .unwrap()
            .unwrap();
        assert!(second_update.status.unwrap().running);
        assert!(matches!(
            second_update.event,
            Some(crate::CoreEvent::SessionStarted {
                session: SessionKind::Work,
                ..
            })
        ));
        drop(events);
        let second = request(&path, Command::Pause).await.unwrap();
        assert!(!second.status.unwrap().running);
        let paused = tokio::time::timeout(Duration::from_secs(1), second_events.next())
            .await
            .unwrap()
            .unwrap();
        assert!(!paused.status.unwrap().running);
        assert!(matches!(
            paused.event,
            Some(crate::CoreEvent::SessionPaused)
        ));
        drop(second_events);
        let status = request(&path, Command::Status)
            .await
            .unwrap()
            .status
            .unwrap();
        assert_eq!(status.session, SessionKind::Work);
        request(&path, Command::Shutdown).await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(1), server)
                .await
                .unwrap()
                .unwrap()
                .is_ok()
        );
    }

    #[tokio::test]
    async fn stale_socket_is_removed_and_rebound_securely() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stale.sock");
        let stale = UnixListener::bind(&path).unwrap();
        drop(stale);
        let listener = bind(&path).await.unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(UnixStream::connect(&path).await.is_ok());
        drop(listener);
    }
}
