use std::{
    path::PathBuf,
    process::{Command, Output},
};

struct IsolatedPomotui {
    binary: PathBuf,
    root: tempfile::TempDir,
}
impl IsolatedPomotui {
    fn new() -> Self {
        Self {
            binary: PathBuf::from(env!("CARGO_BIN_EXE_pomotui")),
            root: tempfile::tempdir().unwrap(),
        }
    }
    fn invoke(&self, args: &[&str]) -> Output {
        Command::new(&self.binary)
            .args(args)
            .env("XDG_CONFIG_HOME", self.root.path().join("config"))
            .env("XDG_DATA_HOME", self.root.path().join("data"))
            .env("XDG_STATE_HOME", self.root.path().join("state"))
            .output()
            .unwrap()
    }
}
impl Drop for IsolatedPomotui {
    fn drop(&mut self) {
        let _ = self.invoke(&["daemon", "stop"]);
    }
}

#[test]
fn cli_timer_control_requires_an_existing_authoritative_instance() {
    let app = IsolatedPomotui::new();
    let start = app.invoke(&["start"]);
    assert!(!start.status.success());
    assert!(String::from_utf8_lossy(&start.stderr).contains("daemon is unavailable"));
    assert!(!app.root.path().join("state/pomotui/pomotui.sock").exists());
}

#[test]
fn stats_cli_uses_real_empty_history_and_displays_daily_and_weekly_goals() {
    let app = IsolatedPomotui::new();
    let result = app.invoke(&["--stats"]);
    assert!(result.status.success());
    let output = String::from_utf8_lossy(&result.stdout);
    assert!(output.contains("0/8 Pomodoros"));
    assert!(output.contains("0/200 min"));
    assert!(output.contains("0/40 Pomodoros"));
}

#[test]
fn daemon_start_is_background_single_instance_and_cli_controls_its_engine() {
    let app = IsolatedPomotui::new();
    let started = app.invoke(&["daemon", "start"]);
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );

    let duplicate = app.invoke(&["daemon", "start"]);
    assert!(!duplicate.status.success());

    assert!(app.invoke(&["start"]).status.success());
    let status = app.invoke(&["status", "--json"]);
    assert!(status.status.success());
    let value: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(value["running"], true);

    assert!(app.invoke(&["pause"]).status.success());
    let stopped = app.invoke(&["daemon", "stop"]);
    assert!(stopped.status.success());
}

#[test]
fn daemon_start_refuses_to_compete_with_a_held_engine_lock() {
    let app = IsolatedPomotui::new();
    let state = app.root.path().join("state/pomotui");
    std::fs::create_dir_all(&state).unwrap();
    let lock_path = state.join("engine.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .unwrap();
    use std::os::fd::AsRawFd;
    assert_eq!(
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    let result = app.invoke(&["daemon", "start"]);
    unsafe {
        libc::flock(file.as_raw_fd(), libc::LOCK_UN);
    }
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("another Pomotui timer"),
        "unexpected error: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn keyboard_binding_commands_validate_and_persist_configuration() {
    let app = IsolatedPomotui::new();
    assert!(app.invoke(&["key", "set", "tasks", "j"]).status.success());
    assert!(
        app.invoke(&["key", "set", "task_add", "z"])
            .status
            .success()
    );
    let listed = app.invoke(&["key", "list"]);
    assert!(listed.status.success());
    assert!(String::from_utf8_lossy(&listed.stdout).contains("tasks=j"));
    assert!(String::from_utf8_lossy(&listed.stdout).contains("task_add=z"));

    let conflict = app.invoke(&["key", "set", "task_sort", "z"]);
    assert!(!conflict.status.success());

    let conflicting = app.invoke(&["key", "set", "quit", "x"]);
    assert!(!conflicting.status.success());
}

#[test]
fn daemon_restart_recovers_the_timer_and_exposes_a_review_state() {
    let app = IsolatedPomotui::new();
    assert!(
        app.invoke(&["config", "--work-minutes", "1"])
            .status
            .success()
    );
    assert!(app.invoke(&["daemon", "start"]).status.success());
    assert!(app.invoke(&["start"]).status.success());
    assert!(app.invoke(&["daemon", "stop"]).status.success());

    let socket = app.root.path().join("state/pomotui/pomotui.sock");
    for _ in 0..40 {
        if !socket.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    assert!(app.invoke(&["daemon", "start"]).status.success());
    let status = app.invoke(&["status", "--json"]);
    assert!(status.status.success());
    let value: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(value["running"], true);
    assert_eq!(value["recovered"], true);

    assert!(app.invoke(&["resume"]).status.success());
    let acknowledged = app.invoke(&["status", "--json"]);
    let value: serde_json::Value = serde_json::from_slice(&acknowledged.stdout).unwrap();
    assert_eq!(value["recovered"], false);
    assert!(app.invoke(&["daemon", "stop"]).status.success());
}

#[tokio::test]
async fn task_statistics_and_configuration_requests_use_the_running_daemon() {
    let app = IsolatedPomotui::new();
    assert!(app.invoke(&["daemon", "start"]).status.success());

    let socket = app.root.path().join("state/pomotui/pomotui.sock");
    let (_, mut events) = pomotui::ipc::subscribe(&socket).await.unwrap();
    assert!(app.invoke(&["task", "add", "Read a book"]).status.success());
    let update = tokio::time::timeout(std::time::Duration::from_secs(1), events.next())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        update.event,
        Some(pomotui::CoreEvent::TasksChanged {
            action,
            task: Some(name)
        }) if action == "added" && name == "Read a book"
    ));
    let tasks = app.invoke(&["task", "list"]);
    assert!(tasks.status.success());
    assert!(String::from_utf8_lossy(&tasks.stdout).contains("Read a book"));

    assert!(
        app.invoke(&["task", "select", "Read a book"])
            .status
            .success()
    );
    let status = app.invoke(&["status", "--json"]);
    let value: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(value["task"], "Read a book");

    assert!(
        app.invoke(&["task", "rename", "Read a book", "Read two books"])
            .status
            .success()
    );
    let status = app.invoke(&["status", "--json"]);
    let value: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(value["task"], "Read two books");
    assert!(
        app.invoke(&["task", "complete", "Read two books"])
            .status
            .success()
    );

    let config = app.invoke(&["config", "--show"]);
    assert!(config.status.success());
    assert!(String::from_utf8_lossy(&config.stdout).contains("auto_transition = true"));
    assert!(app.invoke(&["--stats"]).status.success());
    assert!(app.invoke(&["daemon", "stop"]).status.success());
}

#[test]
fn tasks_can_change_capitalization_but_not_collide() {
    let app = IsolatedPomotui::new();
    assert!(app.invoke(&["task", "add", "read a book"]).status.success());
    assert!(app.invoke(&["task", "add", "Write report"]).status.success());
    let recase = app.invoke(&["task", "rename", "read a book", "Read a book"]);
    assert!(recase.status.success(), "{}", String::from_utf8_lossy(&recase.stderr));
    let list = app.invoke(&["task", "list"]);
    assert!(String::from_utf8_lossy(&list.stdout).contains("Read a book"));
    let collide = app.invoke(&["task", "rename", "Read a book", "write REPORT"]);
    assert!(!collide.status.success());
}

#[test]
fn notes_folder_tasks_sync_both_ways() {
    let app = IsolatedPomotui::new();
    let vault = app.root.path().join("Vault/Tasks");
    std::fs::create_dir_all(vault.join("Projects")).unwrap();
    std::fs::create_dir_all(app.root.path().join("Vault/.obsidian")).unwrap();
    let work = vault.join("Work.md");
    std::fs::write(
        &work,
        "# Work\n- [ ] Write report 🍅 4\n- [x] Send invoice\nSome prose.\n",
    )
    .unwrap();
    std::fs::write(vault.join("Projects/Side.md"), "* [ ] Refactor parser\n").unwrap();
    // Start from a complete saved configuration, then turn notes sync on in it.
    assert!(app.invoke(&["config", "--work-minutes", "25"]).status.success());
    let config_path = app.root.path().join("config/pomotui/config.toml");
    let config = std::fs::read_to_string(&config_path)
        .unwrap()
        .replace(
            "[notes_sync]\nenabled = false",
            &format!("[notes_sync]\nenabled = true\npath = \"{}\"", vault.display()),
        );
    assert!(config.contains("enabled = true\npath"), "{config}");
    std::fs::write(&config_path, config).unwrap();
    app.invoke(&["task", "add", "Local chore"]);

    let list = String::from_utf8_lossy(&app.invoke(&["task", "list"]).stdout).to_string();
    for name in ["Write report", "Send invoice", "Refactor parser", "Local chore"] {
        assert!(list.contains(name), "{name} missing from:\n{list}");
    }
    assert!(list.contains("0/4"), "the 🍅 marker sets the target:\n{list}");

    // Completing in Pomotui ticks the checkbox and changes nothing else.
    let done = app.invoke(&["task", "complete", "write report"]);
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    assert_eq!(
        std::fs::read_to_string(&work).unwrap(),
        "# Work\n- [x] Write report 🍅 4\n- [x] Send invoice\nSome prose.\n"
    );

    // Ticking in the notes is picked up by Pomotui.
    std::fs::write(vault.join("Projects/Side.md"), "* [x] Refactor parser\n").unwrap();
    app.invoke(&["task", "list"]);
    let tasks: Vec<serde_json::Value> = serde_json::from_slice(
        &std::fs::read(app.root.path().join("data/pomotui/tasks.json")).unwrap(),
    )
    .unwrap();
    let parser = tasks
        .iter()
        .find(|task| task["name"] == "Refactor parser")
        .unwrap();
    assert_eq!(parser["completed"], true);

    // Notes own their tasks; local tasks stay editable.
    let rename = app.invoke(&["task", "rename", "Send invoice", "Other"]);
    assert!(!rename.status.success());
    assert!(String::from_utf8_lossy(&rename.stderr).contains("in your notes"));
    assert!(!app.invoke(&["task", "delete", "Send invoice"]).status.success());
    assert!(app.invoke(&["task", "rename", "Local chore", "Local task"]).status.success());

    // Removing a checkbox from the notes removes the task, but never a local one.
    std::fs::write(&work, "# Work\n- [x] Write report 🍅 4\n").unwrap();
    let list = String::from_utf8_lossy(&app.invoke(&["task", "list"]).stdout).to_string();
    assert!(!list.contains("Send invoice"), "{list}");
    assert!(list.contains("Local task"));
}

#[test]
fn note_metadata_targets_and_in_place_edits() {
    let app = IsolatedPomotui::new();
    let vault = app.root.path().join("School");
    std::fs::create_dir_all(&vault).unwrap();
    let sk = vault.join("SK.md");
    std::fs::write(
        &sk,
        "- [ ] Groepen leren 🍅 2 📅 2026-12-01\n- [ ] Oefenopgaven zoeken ⏫ 🔁 every week\n",
    )
    .unwrap();
    assert!(app.invoke(&["config", "--work-minutes", "25"]).status.success());
    let config_path = app.root.path().join("config/pomotui/config.toml");
    let config = std::fs::read_to_string(&config_path).unwrap().replace(
        "[notes_sync]\nenabled = false",
        &format!("[notes_sync]\nenabled = true\npath = \"{}\"", vault.display()),
    );
    std::fs::write(&config_path, config).unwrap();
    let tasks_file = app.root.path().join("data/pomotui/tasks.json");
    let tasks = || -> Vec<serde_json::Value> {
        serde_json::from_slice(&std::fs::read(&tasks_file).unwrap()).unwrap()
    };

    // Tasks-plugin fields are metadata: the names stay clean and the due date is read.
    let list = String::from_utf8_lossy(&app.invoke(&["task", "list"]).stdout).to_string();
    assert!(list.contains("Groepen leren  0/2"), "{list}");
    assert!(list.contains("Oefenopgaven zoeken  0"), "{list}");
    let groepen = tasks().into_iter().find(|task| task["name"] == "Groepen leren").unwrap();
    assert_eq!(groepen["due"], "2026-12-01");

    // Moving the deadline keeps the same task.
    let original_id = groepen["id"].clone();
    std::fs::write(
        &sk,
        "- [ ] Groepen leren 🍅 2 📅 2026-12-08\n- [ ] Oefenopgaven zoeken ⏫ 🔁 every week\n",
    )
    .unwrap();
    app.invoke(&["task", "list"]);
    let groepen = tasks().into_iter().find(|task| task["name"] == "Groepen leren").unwrap();
    assert_eq!(groepen["id"], original_id);
    assert_eq!(groepen["due"], "2026-12-08");

    // Setting a target in Pomotui writes it into the note, before the Tasks-plugin fields.
    let target = app.invoke(&["task", "target", "Oefenopgaven zoeken", "4"]);
    assert!(target.status.success(), "{}", String::from_utf8_lossy(&target.stderr));
    let note = std::fs::read_to_string(&sk).unwrap();
    assert!(note.contains("- [ ] Oefenopgaven zoeken 🍅 4 ⏫ 🔁 every week\n"), "{note}");
    app.invoke(&["task", "list"]);
    let list = String::from_utf8_lossy(&app.invoke(&["task", "list"]).stdout).to_string();
    assert!(list.contains("Oefenopgaven zoeken  0/4"), "the next sync keeps it:\n{list}");

    // Editing a task's text in the note keeps its identity (and so its history).
    std::fs::write(
        &sk,
        "- [ ] Karakteristieke groepen leren 🍅 2 📅 2026-12-08\n- [ ] Oefenopgaven zoeken 🍅 4 ⏫\n",
    )
    .unwrap();
    app.invoke(&["task", "list"]);
    let all = tasks();
    assert!(all.iter().all(|task| task["name"] != "Groepen leren"));
    let renamed = all
        .iter()
        .find(|task| task["name"] == "Karakteristieke groepen leren")
        .unwrap();
    assert_eq!(renamed["id"], original_id);
}
