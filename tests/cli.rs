//! Smoke tests of the built program. None of them changes the system: help,
//! version and argument errors are answered before elevation or any setup.
//! CI also takes the program built for these tests for its later checks.

use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_antigravity-bypass-russia"))
        .env("ABR_NO_UPDATE_CHECK", "1")
        .args(args)
        .output()
        .expect("the program starts")
}

#[test]
fn help_lists_the_main_commands() {
    let output = run(&["--help"]);
    assert!(output.status.success(), "{output:?}");
    let help = String::from_utf8_lossy(&output.stdout);
    for command in [
        "unlock",
        "rollback",
        "status",
        "diagnostics",
        "doctor",
        "report",
        "manager",
    ] {
        assert!(help.contains(command), "--help does not mention {command}");
    }
    assert!(
        !help.contains("  speed "),
        "--help should no longer list the removed speed stub: {help}"
    );
}

#[test]
fn version_matches_the_package() {
    let output = run(&["--version"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        concat!("antigravity-bypass-russia v", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn unknown_commands_and_extra_arguments_are_refused() {
    for (args, message) in [
        (&["--no-such-command"][..], "Неизвестная команда"),
        (&["speed"][..], "Неизвестная команда"),
        (&["status", "extra"][..], "Лишние аргументы"),
        (&["", "extra"][..], "Лишние аргументы"),
        (&["doctor", "--unknown"][..], "Неизвестная опция для doctor"),
        (&["doctor", "--json", "--fix"][..], "Лишние аргументы"),
        (&["manager"][..], "Не указана подкоманда manager"),
        (&["manager", "bogus"][..], "Неизвестная подкоманда manager"),
        (&["manager", "status", "extra"][..], "Лишние аргументы"),
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(message),
            "{args:?}: {output:?}"
        );
    }
}

fn run_with_env(args: &[&str], envs: &[(&str, &std::path::Path)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_antigravity-bypass-russia"));
    command.env("ABR_NO_UPDATE_CHECK", "1").args(args);
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().expect("the program starts")
}

#[test]
fn manager_cli_explains_usage_without_touching_the_host() {
    let output = run(&["manager", "--help"]);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    for subcommand in ["install", "remove", "status"] {
        assert!(text.contains(subcommand), "{text}");
    }
}

#[test]
fn manager_cli_install_status_remove_roundtrip_in_isolated_data_dir() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let config_path = data_dir.join("gui_config.json");
    let original = serde_json::json!({
        "config_revision": 3,
        "theme": "dark",
        "proxy": { "port": 8045, "api_key": "secret" },
        "silent_mode": true,
        "antigravity_executable": null,
        "antigravity_args": null
    });
    let original_bytes = serde_json::to_vec_pretty(&original).unwrap();
    std::fs::write(&config_path, &original_bytes).unwrap();
    let app_data = temp.path().join("appdata");
    std::fs::create_dir_all(&app_data).unwrap();
    let envs: Vec<(&str, &std::path::Path)> = if cfg!(windows) {
        vec![
            ("ABV_DATA_DIR", data_dir.as_path()),
            ("LOCALAPPDATA", app_data.as_path()),
        ]
    } else {
        vec![
            ("ABV_DATA_DIR", data_dir.as_path()),
            ("XDG_DATA_HOME", app_data.as_path()),
        ]
    };

    let status = run_with_env(&["manager", "status"], &envs);
    assert!(status.status.success(), "{status:?}");
    let status_text = String::from_utf8_lossy(&status.stdout);
    assert!(status_text.contains("не настроена"), "{status_text}");
    assert_eq!(std::fs::read(&config_path).unwrap(), original_bytes);

    let install = run_with_env(&["manager", "install"], &envs);
    if cfg!(windows) {
        assert!(install.status.success(), "{install:?}");
        let installed: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&config_path).unwrap()).unwrap();
        assert_eq!(installed["config_revision"], 4);
        assert_eq!(installed["theme"], "dark");
        assert_eq!(installed["proxy"]["api_key"], "secret");
        assert_eq!(installed["silent_mode"], true);
        assert_eq!(
            installed["antigravity_args"],
            serde_json::json!(["--manager-launch"])
        );
        let classic = installed["antigravity_executable"]
            .as_str()
            .expect("classic launcher path");
        let ide = installed["antigravity_ide_executable"]
            .as_str()
            .expect("ide launcher path");
        assert!(std::path::Path::new(classic).is_file(), "{classic}");
        assert!(std::path::Path::new(ide).is_file(), "{ide}");
        let launchers_dir = app_data.join("AntigravityBypassRussia").join("launchers");
        assert!(classic.to_ascii_lowercase().contains("launchers"));
        assert!(classic
            .to_ascii_lowercase()
            .ends_with("antigravity-bypass-russia-classic.exe"));
        assert!(ide
            .to_ascii_lowercase()
            .ends_with("antigravity-bypass-russia-ide.exe"));
        assert_eq!(
            std::fs::read(classic).unwrap(),
            std::fs::read(env!("CARGO_BIN_EXE_antigravity-bypass-russia")).unwrap()
        );
        assert!(app_data
            .join("AntigravityBypassRussia")
            .join("manager-install.json")
            .is_file());
        assert!(app_data
            .join("AntigravityBypassRussia")
            .join("manager-backup.json")
            .is_file());
        assert!(launchers_dir.is_dir());

        let status = run_with_env(&["manager", "status"], &envs);
        assert!(status.status.success(), "{status:?}");
        let status_text = String::from_utf8_lossy(&status.stdout);
        assert!(
            status_text
                .lines()
                .any(|line| line.trim() == "Интеграция с обходом: настроена"),
            "{status_text}"
        );

        let remove = run_with_env(&["manager", "remove"], &envs);
        assert!(remove.status.success(), "{remove:?}");
        let restored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&config_path).unwrap()).unwrap();
        assert_eq!(restored["config_revision"], 5);
        assert_eq!(restored["antigravity_executable"], serde_json::Value::Null);
        assert_eq!(restored["antigravity_args"], serde_json::Value::Null);
        assert!(restored
            .as_object()
            .unwrap()
            .get("antigravity_ide_executable")
            .is_none());
        assert_eq!(restored["theme"], "dark");
        assert_eq!(restored["proxy"]["api_key"], "secret");
        assert_eq!(restored["silent_mode"], true);
        assert!(!std::path::Path::new(classic).exists());
        assert!(!std::path::Path::new(ide).exists());

        let remove_again = run_with_env(&["manager", "remove"], &envs);
        assert!(remove_again.status.success(), "{remove_again:?}");
    } else {
        assert_eq!(install.status.code(), Some(1), "{install:?}");
        let text = String::from_utf8_lossy(&install.stderr);
        assert!(text.contains("только в Windows"), "{text}");
        assert_eq!(std::fs::read(&config_path).unwrap(), original_bytes);
        let remove = run_with_env(&["manager", "remove"], &envs);
        assert!(remove.status.success(), "{remove:?}");
        assert_eq!(std::fs::read(&config_path).unwrap(), original_bytes);
    }
}

#[test]
fn doctor_json_emits_structured_report() {
    let output = run(&["doctor", "--json"]);
    assert!(output.status.success(), "{output:?}");
    let parsed: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "invalid JSON from `doctor --json`: {err}\n{}",
            String::from_utf8_lossy(&output.stdout)
        )
    });
    assert_eq!(parsed["bypass_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(parsed["os"], std::env::consts::OS);
    assert_eq!(parsed["architecture"], std::env::consts::ARCH);
    assert!(parsed["healthy"].is_boolean());
    assert!(parsed["model_state"].is_string());
    assert!(parsed["findings"].is_array());
    assert!(parsed["update_available"].is_boolean());
}
