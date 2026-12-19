//! Launcher mode used when Antigravity Manager starts Antigravity through
//! one of our copied launcher executables (`--manager-launch`).
//!
//! The launcher stays alive as the parent of the real Antigravity process for
//! the whole session, so the manager's strict manual-path matching finds it,
//! while child processes (`language_server` etc.) remain in the normal process
//! tree. Before starting the client it verifies the bypass without requiring
//! elevation; only when something is missing does it run the CLI `unlock`
//! command elevated through a hidden UAC request.
use super::windows_connect_launch::{spawn_tracked, LaunchedApp};
use super::{manager_config, process};
use crate::core::detector;
use crate::core::patcher::{check_target_state, BinaryState};
use crate::net::windows_connect;
use crate::system::manager_config::LauncherKind;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const CLOSE_WAIT: Duration = Duration::from_secs(6);
const GONE_WAIT: Duration = Duration::from_secs(3);
const PROBE_TIMEOUT: Duration = Duration::from_millis(150);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ReadinessSignals {
    has_targets: bool,
    all_targets_patched: bool,
    owned_relay_rules: bool,
    no_retired_rules: bool,
    service_running: bool,
    service_current: bool,
    relay_responsive: bool,
    /// VPN is active and loopback DNS is blocked, so setup runs on the
    /// verified hosts fallback instead of local NRPT rules.
    vpn_hosts_fallback: bool,
    hosts_pins_ready: bool,
    connect_required: bool,
    connect_enabled: bool,
}

impl ReadinessSignals {
    fn ready(self) -> Result<(), &'static str> {
        if !self.has_targets {
            return Err("не найдены файлы Antigravity для настройки");
        }
        if !self.all_targets_patched {
            return Err("файлы Antigravity не пропатчены");
        }
        if !self.vpn_hosts_fallback && !self.owned_relay_rules {
            return Err("DNS-правила обхода не настроены");
        }
        if !self.no_retired_rules {
            return Err("обнаружены устаревшие DNS-правила обхода");
        }
        if !self.service_running {
            return Err("фоновая DNS-служба не запущена");
        }
        if !self.service_current {
            return Err("фоновая DNS-служба устарела");
        }
        if !self.relay_responsive {
            return Err("DNS-релей обхода не отвечает");
        }
        if self.vpn_hosts_fallback && !self.hosts_pins_ready {
            return Err("резервные адреса Antigravity в hosts не настроены");
        }
        if self.connect_required && !self.connect_enabled {
            return Err("резервный канал CONNECT не включён");
        }
        Ok(())
    }
}

/// While a TUN VPN blocks loopback DNS, setup cannot install NRPT rules and
/// falls back to verified hosts pins for the Antigravity agent hosts.
fn hosts_pins_cover_agents(entries: &[(String, std::net::Ipv4Addr)]) -> bool {
    let pinned: std::collections::BTreeSet<String> = entries
        .iter()
        .map(|(host, _)| host.trim().trim_end_matches('.').to_ascii_lowercase())
        .collect();
    crate::net::provider::NRPT_AGENT
        .iter()
        .filter(|host| **host != crate::net::provider::PRIMARY_CLOUD_CODE)
        .all(|host| pinned.contains(*host))
}

fn hosts_fallback_ready() -> bool {
    crate::net::hosts::owned_entries().is_ok_and(|entries| hosts_pins_cover_agents(&entries))
}

fn gather_signals(installs: &[PathBuf]) -> ReadinessSignals {
    let targets = detector::find_installation_targets(installs);
    let has_targets = !targets.is_empty();
    let all_targets_patched = has_targets
        && targets
            .iter()
            .all(|target| check_target_state(target) == BinaryState::Patched);
    let nrpt = crate::net::nrpt::owned_nrpt_health();
    let listen_ip = crate::net::relay::listen_ipv4();
    let vpn_hosts_fallback = windows_connect::fallback_available();
    let relay_responsive = if vpn_hosts_fallback {
        crate::net::wait_for_ready(Duration::from_millis(1500), |timeout| {
            crate::net::relay_ready_on(listen_ip, timeout.min(PROBE_TIMEOUT))
        })
    } else {
        crate::net::wait_for_ready(Duration::from_millis(1500), |timeout| {
            let timeout = timeout.min(PROBE_TIMEOUT);
            crate::net::relay_ready_on(listen_ip, timeout)
                && crate::net::relay_dns_health_on(listen_ip, timeout)
        })
    };
    let connect_required = windows_connect::vpn_present() || windows_connect::fallback_available();
    ReadinessSignals {
        has_targets,
        all_targets_patched,
        owned_relay_rules: nrpt.relay_rule_count > 0,
        no_retired_rules: nrpt.retired_rule_count == 0,
        service_running: matches!(super::service::running_state(), Ok(true)),
        service_current: super::service::installed_matches_current() == Some(true),
        relay_responsive,
        vpn_hosts_fallback,
        hosts_pins_ready: vpn_hosts_fallback && hosts_fallback_ready(),
        connect_required,
        connect_enabled: windows_connect::enabled(),
    }
}

fn same_existing_file(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left
            .to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy()),
        _ => false,
    }
}

/// Locate the real Antigravity executable for the launcher kind. Classic
/// installs live in folders named `antigravity`; IDE installs live in
/// `Antigravity IDE`/`antigravity-ide` and may use either `Antigravity IDE.exe`
/// or the newer `Antigravity.exe` inside that folder.
fn find_client(kind: LauncherKind, installs: &[PathBuf], current_exe: &Path) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    for folder in installs {
        if !folder.is_dir() {
            continue;
        }
        let folder_name = folder
            .file_name()
            .map(|name| name.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let folder_is_ide = folder_name.contains("ide");
        match kind {
            LauncherKind::Classic => {
                if folder_is_ide {
                    continue;
                }
                for name in ["Antigravity.exe", "antigravity.exe"] {
                    candidates.push(folder.join(name));
                }
            }
            LauncherKind::Ide => {
                let names: &[&str] = if folder_is_ide {
                    &[
                        "Antigravity IDE.exe",
                        "antigravity-ide.exe",
                        "antigravity_ide.exe",
                        "Antigravity.exe",
                        "antigravity.exe",
                    ]
                } else {
                    &[
                        "Antigravity IDE.exe",
                        "antigravity-ide.exe",
                        "antigravity_ide.exe",
                    ]
                };
                for name in names {
                    candidates.push(folder.join(name));
                }
            }
        }
    }
    candidates.into_iter().find(|path| {
        path.is_file()
            && !same_existing_file(path, current_exe)
            && !crate::core::install_paths::is_self_binary(path)
    })
}

fn terminate_client(image: &str, client: &Path) -> Result<(), String> {
    process::terminate_image_tree(image, Some(client), CLOSE_WAIT).map_err(|error| {
        format!(
            "Не удалось закрыть запущенный {}: {error}",
            client.display()
        )
    })?;
    let deadline = Instant::now() + GONE_WAIT;
    loop {
        if !process::image_running_at(image, client)? {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "Запущенный {} не завершился; закройте его вручную и повторите",
                client.display()
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Run our own CLI `unlock` command with a hidden UAC prompt. The launcher
/// itself must not call `ensure_admin()` because that would re-enter
/// `--manager-launch` with the same arguments.
fn elevate_unlock() -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::{
            Foundation::{CloseHandle, WAIT_OBJECT_0},
            System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE},
            UI::{
                Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW},
                WindowsAndMessaging::SW_HIDE,
            },
        };

        let current_exe = std::env::current_exe()
            .map_err(|error| format!("Не удалось определить путь лаунчера: {error}"))?;
        let mut parameters: Vec<OsString> = vec![OsString::from("unlock")];
        for argument in super::user_context::elevation_arguments()? {
            let text = argument.to_string_lossy();
            if text.starts_with("--abr-origin-") {
                parameters.push(argument);
            }
        }
        let exe_wide: Vec<u16> = current_exe
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect();
        let verb: Vec<u16> = OsStr::new("runas").encode_wide().chain(Some(0)).collect();
        let parameters_wide = super::privilege::windows_arguments(
            parameters
                .iter()
                .map(|argument| argument.encode_wide().collect())
                .collect(),
        );
        let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb.as_ptr();
        info.lpFile = exe_wide.as_ptr();
        info.lpParameters = parameters_wide.as_ptr();
        info.nShow = SW_HIDE;
        let launched = unsafe { ShellExecuteExW(&mut info) };
        if launched == 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() == Some(1223) {
                return Err(
                    "Запрос прав администратора отклонён. Разрешите UAC, чтобы включить обход."
                        .into(),
                );
            }
            return Err(format!(
                "Не удалось запросить права администратора для включения обхода: {error}"
            ));
        }
        if info.hProcess.is_null() {
            return Err("Не удалось дождаться завершения включения обхода".into());
        }
        let wait = unsafe { WaitForSingleObject(info.hProcess, INFINITE) };
        let mut code: u32 = 1;
        let got_code =
            wait == WAIT_OBJECT_0 && unsafe { GetExitCodeProcess(info.hProcess, &mut code) } != 0;
        unsafe {
            CloseHandle(info.hProcess);
        }
        if !got_code {
            return Err("Не удалось получить результат включения обхода".into());
        }
        if code != 0 {
            return Err(format!(
                "Включение обхода завершилось с кодом {code}; подробности в журнале обхода"
            ));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Err("Режим лаунчера Antigravity Manager поддерживается только в Windows".into())
    }
}

fn launch_client(client: &Path, extra_args: &[OsString]) -> Result<LaunchedApp, String> {
    let vpn_fallback = windows_connect::fallback_available();
    if vpn_fallback {
        windows_connect::verify_fallback(crate::net::provider::DAILY_CLOUD_CODE)?;
    }
    let port =
        windows_connect::listen(false).map_err(|error| format!("Локальный CONNECT: {error}"))?;
    let mut command = Command::new(client);
    if let Some(directory) = client.parent() {
        command.current_dir(directory);
    }
    command
        .arg(format!("--proxy-pac-url=http://127.0.0.1:{port}/proxy.pac"))
        .arg("--disable-quic");
    for argument in extra_args {
        command.arg(argument);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let proxy = format!("http://127.0.0.1:{port}");
    command
        .env("HTTP_PROXY", &proxy)
        .env("HTTPS_PROXY", &proxy)
        .env("NO_PROXY", super::windows_connect_launch::CONNECT_NO_PROXY)
        .env_remove("ALL_PROXY");
    if vpn_fallback {
        command.env(
            "CLOUD_CODE_URL",
            "https://daily-cloudcode-pa.googleapis.com",
        );
    }
    process::no_window(&mut command);
    spawn_tracked(
        &mut command,
        "Antigravity завершил запуск сразу после старта; проверьте уже открытые экземпляры и журнал Antigravity",
    )
}

/// Show a blocking error dialog when the launcher was started without a
/// visible console (for example by Antigravity Manager).
pub fn report_error(message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    let text: Vec<u16> = message.encode_utf16().chain(Some(0)).collect();
    let caption: Vec<u16> = "Antigravity Bypass Russia"
        .encode_utf16()
        .chain(Some(0))
        .collect();
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_ICONERROR | MB_OK,
        );
    }
}

fn run_launch(extra_args: &[OsString]) -> Result<i32, String> {
    let current_exe = std::env::current_exe()
        .map_err(|error| format!("Не удалось определить путь лаунчера: {error}"))?;
    let launcher_name = current_exe
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let kind = manager_config::launcher_kind_from_file_name(&launcher_name);
    let installs = detector::find_installations();
    let client = find_client(kind, &installs, &current_exe).ok_or_else(|| {
        format!(
            "{} не найден в стандартных папках установки; установите его или укажите путь вручную",
            kind.label()
        )
    })?;
    let client_image = client
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| "Не удалось определить имя исполняемого файла Antigravity".to_string())?;
    crate::net::relay::log_event(&format!(
        "Antigravity Manager launcher: {} -> {}",
        kind.label(),
        client.display()
    ));

    // Mirror the GUI launch flow: CONNECT is enabled before Antigravity starts.
    if !windows_connect::enabled() {
        windows_connect::enable()
            .map_err(|error| format!("Не удалось включить резервный канал CONNECT: {error}"))?;
    }

    if let Err(gap) = gather_signals(&installs).ready() {
        crate::net::relay::log_event(&format!(
            "Antigravity Manager launcher: обход не готов ({gap}), запускаем unlock"
        ));
        if process::image_running_at(&client_image, &client)? {
            crate::net::relay::log_event(&format!(
                "Antigravity Manager launcher: закрываем запущенный {} перед настройкой обхода",
                client.display()
            ));
            terminate_client(&client_image, &client)?;
        }
        elevate_unlock()?;
        let fresh_installs = detector::find_installations();
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            match gather_signals(&fresh_installs).ready() {
                Ok(()) => break,
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(250));
                }
                Err(gap) => return Err(format!("Обход не готов после включения: {gap}")),
            }
        }
    }

    // The manager launches us to start or switch the client on/bypass: restart
    // a client that is already running so it inherits the local proxy too.
    if process::image_running_at(&client_image, &client)? {
        crate::net::relay::log_event(&format!(
            "Antigravity Manager launcher: перезапускаем {}",
            client.display()
        ));
        terminate_client(&client_image, &client)?;
    }

    let forwarded =
        manager_config::forwarded_client_args(extra_args.iter().map(OsString::as_os_str));
    let launched = launch_client(&client, &forwarded)?;
    crate::net::relay::log_event(&format!(
        "Antigravity Manager launcher: {} запущен с локальным прокси",
        kind.label()
    ));
    let code = launched.wait_until_tree_exits()?;
    crate::net::relay::log_event(&format!(
        "Antigravity Manager launcher: {} завершил работу (код {code})",
        kind.label()
    ));
    Ok(code)
}

pub fn run(extra_args: &[OsString]) -> Result<i32, String> {
    let previously_enabled = windows_connect::enabled();
    let result = run_launch(extra_args);
    if result.is_err() && !previously_enabled {
        let _ = windows_connect::disable();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready_signals() -> ReadinessSignals {
        ReadinessSignals {
            has_targets: true,
            all_targets_patched: true,
            owned_relay_rules: true,
            no_retired_rules: true,
            service_running: true,
            service_current: true,
            relay_responsive: true,
            vpn_hosts_fallback: false,
            hosts_pins_ready: false,
            connect_required: false,
            connect_enabled: false,
        }
    }

    fn vpn_fallback_signals() -> ReadinessSignals {
        ReadinessSignals {
            owned_relay_rules: false,
            vpn_hosts_fallback: true,
            hosts_pins_ready: true,
            connect_required: true,
            connect_enabled: true,
            ..ready_signals()
        }
    }

    #[test]
    fn readiness_requires_every_bypass_component() {
        assert!(ready_signals().ready().is_ok());

        let mut signals = ready_signals();
        signals.connect_enabled = false;
        assert!(signals.ready().is_ok(), "CONNECT only matters with a VPN");
        signals.connect_required = true;
        assert_eq!(
            signals.ready().unwrap_err(),
            "резервный канал CONNECT не включён"
        );
        signals.connect_enabled = true;
        assert!(signals.ready().is_ok());

        for (field, expected) in [
            ("has_targets", "не найдены файлы Antigravity для настройки"),
            ("all_targets_patched", "файлы Antigravity не пропатчены"),
            ("owned_relay_rules", "DNS-правила обхода не настроены"),
            (
                "no_retired_rules",
                "обнаружены устаревшие DNS-правила обхода",
            ),
            ("service_running", "фоновая DNS-служба не запущена"),
            ("service_current", "фоновая DNS-служба устарела"),
            ("relay_responsive", "DNS-релей обхода не отвечает"),
        ] {
            let mut signals = ready_signals();
            match field {
                "has_targets" => signals.has_targets = false,
                "all_targets_patched" => signals.all_targets_patched = false,
                "owned_relay_rules" => signals.owned_relay_rules = false,
                "no_retired_rules" => signals.no_retired_rules = false,
                "service_running" => signals.service_running = false,
                "service_current" => signals.service_current = false,
                "relay_responsive" => signals.relay_responsive = false,
                _ => unreachable!(),
            }
            assert_eq!(signals.ready().unwrap_err(), expected, "{field}");
        }
    }

    #[test]
    fn vpn_hosts_fallback_replaces_nrpt_requirements() {
        assert!(vpn_fallback_signals().ready().is_ok());

        let mut signals = vpn_fallback_signals();
        signals.hosts_pins_ready = false;
        assert_eq!(
            signals.ready().unwrap_err(),
            "резервные адреса Antigravity в hosts не настроены"
        );
        signals.hosts_pins_ready = true;
        signals.relay_responsive = false;
        assert_eq!(signals.ready().unwrap_err(), "DNS-релей обхода не отвечает");
        signals.relay_responsive = true;
        signals.no_retired_rules = false;
        assert_eq!(
            signals.ready().unwrap_err(),
            "обнаружены устаревшие DNS-правила обхода"
        );
        signals.no_retired_rules = true;
        signals.connect_enabled = false;
        assert_eq!(
            signals.ready().unwrap_err(),
            "резервный канал CONNECT не включён"
        );
        signals.connect_enabled = true;
        signals.service_current = false;
        assert_eq!(signals.ready().unwrap_err(), "фоновая DNS-служба устарела");
        signals.service_current = true;
        signals.all_targets_patched = false;
        assert_eq!(
            signals.ready().unwrap_err(),
            "файлы Antigravity не пропатчены"
        );
    }

    #[test]
    fn vpn_hosts_pins_require_the_non_primary_agent_hosts() {
        let ip = std::net::Ipv4Addr::new(198, 51, 100, 10);
        let mut entries: Vec<(String, std::net::Ipv4Addr)> = crate::net::provider::NRPT_AGENT
            .iter()
            .filter(|host| **host != crate::net::provider::PRIMARY_CLOUD_CODE)
            .map(|host| ((*host).to_string(), ip))
            .collect();
        assert!(hosts_pins_cover_agents(&entries));

        entries.pop();
        assert!(!hosts_pins_cover_agents(&entries));

        entries.push(("aicode.googleapis.com.".into(), ip));
        assert!(
            hosts_pins_cover_agents(&entries),
            "a trailing dot is normalized like Windows hosts parsing"
        );

        entries.push(("cloudcode-pa.googleapis.com".into(), ip));
        assert!(
            hosts_pins_cover_agents(&entries),
            "the optional primary host may be present too"
        );
    }

    #[test]
    fn find_client_selects_the_install_for_each_launcher_kind() {
        let temp = tempfile::tempdir().unwrap();
        let classic_dir = temp.path().join("antigravity");
        let ide_dir = temp.path().join("Antigravity IDE");
        std::fs::create_dir_all(&classic_dir).unwrap();
        std::fs::create_dir_all(&ide_dir).unwrap();
        std::fs::write(classic_dir.join("Antigravity.exe"), b"classic").unwrap();
        std::fs::write(ide_dir.join("Antigravity.exe"), b"ide").unwrap();
        let installs = vec![classic_dir.clone(), ide_dir.clone()];
        let current = temp.path().join("antigravity-bypass-russia.exe");
        assert_eq!(
            find_client(LauncherKind::Classic, &installs, &current).unwrap(),
            classic_dir.join("Antigravity.exe")
        );
        assert_eq!(
            find_client(LauncherKind::Ide, &installs, &current).unwrap(),
            ide_dir.join("Antigravity.exe")
        );
    }
}
