//! Bridge between Antigravity Manager (`gui_config.json`) and the bypass launcher.
//!
//! The manager has no pre-launch hooks, but it can start Antigravity through
//! manually configured executables and arguments. `manager install` copies the
//! bypass binary into two launcher names, points the manager's classic/IDE
//! executable settings at them and adds `--manager-launch` to the launch args.
//! Unrelated manager settings (including proxy/account keys) are preserved and
//! `config_revision` advances exactly like a manager save so stale snapshots
//! cannot overwrite our changes.
use crate::system::fs_utils::robust_write_file;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
#[cfg(any(windows, test))]
use std::ffi::OsStr;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

pub const FLAG: &str = "--manager-launch";
pub const CLASSIC_LAUNCHER: &str = "antigravity-bypass-russia-classic.exe";
pub const IDE_LAUNCHER: &str = "antigravity-bypass-russia-ide.exe";
const STATE_VERSION: u32 = 1;
const CONFIG_FILE: &str = "gui_config.json";

#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LauncherKind {
    Classic,
    Ide,
}

#[cfg(any(windows, test))]
impl LauncherKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Classic => "Antigravity",
            Self::Ide => "Antigravity IDE",
        }
    }
}

/// Only our copied launcher names select the IDE target; everything else is
/// treated as the classic App.
#[cfg(any(windows, test))]
pub fn launcher_kind_from_file_name(name: &str) -> LauncherKind {
    let lower = name.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    if stem.ends_with("-ide") || stem.ends_with("_ide") || stem.ends_with(" ide") {
        LauncherKind::Ide
    } else {
        LauncherKind::Classic
    }
}

/// Internal flags are consumed by the launcher and must not reach Antigravity.
#[cfg(any(windows, test))]
pub fn forwarded_client_args<'a>(args: impl IntoIterator<Item = &'a OsStr>) -> Vec<OsString> {
    args.into_iter()
        .filter(|arg| {
            let text = arg.to_string_lossy();
            text != FLAG && !text.starts_with("--abr-origin-")
        })
        .map(OsStr::to_os_string)
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct FieldBackup {
    present: bool,
    #[serde(default)]
    value: Value,
}

impl Default for FieldBackup {
    fn default() -> Self {
        Self {
            present: false,
            value: Value::Null,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
struct PreviousFields {
    antigravity_executable: FieldBackup,
    antigravity_ide_executable: FieldBackup,
    antigravity_args: FieldBackup,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct LauncherPaths {
    classic: String,
    ide: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InstallState {
    version: u32,
    config_path: String,
    launchers: LauncherPaths,
    previous: PreviousFields,
}

#[cfg(any(windows, test))]
struct InstallReport {
    config_path: PathBuf,
    classic: PathBuf,
    ide: PathBuf,
    backup_path: PathBuf,
}

struct RemoveOutcome {
    config_path: PathBuf,
    previous: PreviousFields,
    warnings: Vec<String>,
}

#[cfg(any(windows, test))]
fn path_text(path: &Path) -> String {
    crate::system::env::display_path(path)
}

#[cfg(any(windows, test))]
fn capture_field(obj: &Map<String, Value>, key: &str) -> FieldBackup {
    match obj.get(key) {
        Some(value) => FieldBackup {
            present: true,
            value: value.clone(),
        },
        None => FieldBackup::default(),
    }
}

#[cfg(any(windows, test))]
fn capture_fields(obj: &Map<String, Value>) -> PreviousFields {
    PreviousFields {
        antigravity_executable: capture_field(obj, "antigravity_executable"),
        antigravity_ide_executable: capture_field(obj, "antigravity_ide_executable"),
        antigravity_args: capture_field(obj, "antigravity_args"),
    }
}

fn restore_field(obj: &mut Map<String, Value>, key: &str, backup: &FieldBackup) {
    if backup.present {
        obj.insert(key.to_string(), backup.value.clone());
    } else {
        obj.remove(key);
    }
}

fn bump_revision(obj: &mut Map<String, Value>) -> Result<(), String> {
    let current = match obj.get("config_revision") {
        None | Some(Value::Null) => 0,
        Some(value) => value
            .as_u64()
            .ok_or("Поле config_revision в gui_config.json должно быть неотрицательным числом")?,
    };
    let next = current
        .checked_add(1)
        .ok_or("Поле config_revision переполнено")?;
    obj.insert("config_revision".to_string(), json!(next));
    Ok(())
}

#[cfg(any(windows, test))]
fn build_install_args(current: Option<&Value>) -> Result<Vec<String>, String> {
    let mut args = vec![FLAG.to_string()];
    match current {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            for item in items {
                let text = item
                    .as_str()
                    .ok_or("Поле antigravity_args в gui_config.json должно быть списком строк")?;
                if text == FLAG || text.starts_with("--abr-origin-") {
                    continue;
                }
                args.push(text.to_string());
            }
        }
        Some(_) => {
            return Err("Поле antigravity_args в gui_config.json должно быть списком строк".into())
        }
    }
    Ok(args)
}

#[cfg(any(windows, test))]
fn apply_install_fields(
    obj: &mut Map<String, Value>,
    classic: &str,
    ide: &str,
) -> Result<(), String> {
    let args = build_install_args(obj.get("antigravity_args"))?;
    bump_revision(obj)?;
    obj.insert(
        "antigravity_executable".to_string(),
        Value::String(classic.to_string()),
    );
    obj.insert(
        "antigravity_ide_executable".to_string(),
        Value::String(ide.to_string()),
    );
    obj.insert("antigravity_args".to_string(), json!(args));
    Ok(())
}

fn apply_restore_fields(
    obj: &mut Map<String, Value>,
    previous: &PreviousFields,
) -> Result<(), String> {
    restore_field(
        obj,
        "antigravity_executable",
        &previous.antigravity_executable,
    );
    restore_field(
        obj,
        "antigravity_ide_executable",
        &previous.antigravity_ide_executable,
    );
    restore_field(obj, "antigravity_args", &previous.antigravity_args);
    bump_revision(obj)?;
    Ok(())
}

fn read_object(path: &Path) -> Result<(Vec<u8>, Value), String> {
    let raw = fs::read(path).map_err(|error| {
        format!(
            "Не удалось прочитать конфигурацию Antigravity Manager {}: {error}",
            path.display()
        )
    })?;
    if raw.iter().all(|byte| byte.is_ascii_whitespace()) {
        return Err(format!(
            "Файл {} пуст; запустите Antigravity Manager, чтобы он создал конфигурацию",
            path.display()
        ));
    }
    let value: Value = serde_json::from_slice(&raw)
        .map_err(|error| format!("Некорректный JSON в {}: {error}", path.display()))?;
    if !value.is_object() {
        return Err(format!(
            "Файл {} должен содержать JSON-объект настроек",
            path.display()
        ));
    }
    Ok((raw, value))
}

fn write_object(path: &Path, value: &Value) -> Result<(), String> {
    let mut text = serde_json::to_string_pretty(value)
        .map_err(|error| format!("Не удалось сериализовать gui_config.json: {error}"))?;
    text.push('\n');
    robust_write_file(path, text.as_bytes())
}

fn read_state(path: &Path) -> Result<Option<InstallState>, String> {
    match fs::read(path) {
        Ok(bytes) => {
            let state: InstallState = serde_json::from_slice(&bytes).map_err(|error| {
                format!(
                    "Файл состояния {} повреждён: {error}. Удалите его вручную, если хотите перенастроить интеграцию",
                    path.display()
                )
            })?;
            if state.version != STATE_VERSION {
                return Err(format!(
                    "Файл состояния {} имеет неподдерживаемую версию {}",
                    path.display(),
                    state.version
                ));
            }
            Ok(Some(state))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!(
            "Не удалось прочитать файл состояния {}: {error}",
            path.display()
        )),
    }
}

fn write_state(path: &Path, state: &InstallState) -> Result<(), String> {
    let text = serde_json::to_string_pretty(state)
        .map_err(|error| format!("Не удалось сериализовать состояние: {error}"))?;
    robust_write_file(path, text.as_bytes())
}

fn same_path(left: &Path, right: &Path) -> bool {
    #[cfg(windows)]
    {
        let normalize = |path: &Path| {
            path.to_string_lossy()
                .replace('/', "\\")
                .trim_end_matches('\\')
                .to_ascii_lowercase()
        };
        if normalize(left) == normalize(right) {
            return true;
        }
    }
    #[cfg(not(windows))]
    {
        if left == right {
            return true;
        }
    }
    match (fs::canonicalize(left), fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => {
            #[cfg(windows)]
            {
                left.to_string_lossy()
                    .eq_ignore_ascii_case(&right.to_string_lossy())
            }
            #[cfg(not(windows))]
            {
                left == right
            }
        }
        _ => false,
    }
}

#[cfg(any(windows, test))]
fn install_with_paths(
    config_path: &Path,
    launchers_dir: &Path,
    state_path: &Path,
    backup_path: &Path,
    source_exe: &Path,
) -> Result<InstallReport, String> {
    if !config_path.is_file() {
        return Err(format!(
            "Конфигурация Antigravity Manager не найдена: {}.\nЗапустите Antigravity Manager хотя бы один раз и повторите установку.",
            config_path.display()
        ));
    }
    let (raw_config, mut value) = read_object(config_path)?;
    let existing_state = read_state(state_path)?;
    let reuse_previous = existing_state
        .as_ref()
        .is_some_and(|state| same_path(Path::new(&state.config_path), config_path));
    let previous = if reuse_previous {
        existing_state
            .as_ref()
            .map(|state| state.previous.clone())
            .unwrap_or_default()
    } else {
        let obj = value
            .as_object()
            .ok_or("Конфигурация Antigravity Manager должна быть JSON-объектом")?;
        capture_fields(obj)
    };
    let classic = launchers_dir.join(CLASSIC_LAUNCHER);
    let ide = launchers_dir.join(IDE_LAUNCHER);
    let classic_text = path_text(&classic);
    let ide_text = path_text(&ide);
    // Validate the config update before touching any files so a malformed
    // `antigravity_args`/`config_revision` leaves both the manager config and
    // the launcher directory untouched.
    {
        let obj = value
            .as_object_mut()
            .ok_or("Конфигурация Antigravity Manager должна быть JSON-объектом")?;
        apply_install_fields(obj, &classic_text, &ide_text)?;
    }
    let root = state_path
        .parent()
        .ok_or("Не указан каталог файла состояния")?;
    fs::create_dir_all(root)
        .map_err(|error| format!("Не удалось создать каталог {}: {error}", root.display()))?;
    fs::create_dir_all(launchers_dir).map_err(|error| {
        format!(
            "Не удалось создать каталог лаунчеров {}: {error}",
            launchers_dir.display()
        )
    })?;
    let source_bytes = fs::read(source_exe).map_err(|error| {
        format!(
            "Не удалось прочитать текущий файл {}: {error}",
            source_exe.display()
        )
    })?;
    for destination in [&classic, &ide] {
        if same_path(source_exe, destination) {
            continue;
        }
        robust_write_file(destination, &source_bytes).map_err(|error| {
            format!(
                "Не удалось обновить лаунчер {}: {error}. Если Antigravity сейчас запущен через менеджер, закройте его и повторите.",
                destination.display()
            )
        })?;
    }

    if existing_state.is_some() && !reuse_previous {
        let old_state_path = state_path.with_extension("json.old");
        let _ = fs::copy(state_path, &old_state_path);
    }
    if !reuse_previous || !backup_path.is_file() {
        robust_write_file(backup_path, &raw_config).map_err(|error| {
            format!(
                "Не удалось сохранить резервную копию {}: {error}",
                backup_path.display()
            )
        })?;
    }
    let state = InstallState {
        version: STATE_VERSION,
        config_path: path_text(config_path),
        launchers: LauncherPaths {
            classic: classic_text,
            ide: ide_text,
        },
        previous,
    };
    let old_state_bytes = fs::read(state_path).ok();
    write_state(state_path, &state)?;
    if let Err(error) = write_object(config_path, &value) {
        match old_state_bytes {
            Some(bytes) => {
                let _ = robust_write_file(state_path, &bytes);
            }
            None => {
                let _ = fs::remove_file(state_path);
            }
        }
        return Err(error);
    }
    Ok(InstallReport {
        config_path: config_path.to_path_buf(),
        classic,
        ide,
        backup_path: backup_path.to_path_buf(),
    })
}

fn remove_with_paths(state_path: &Path) -> Result<Option<RemoveOutcome>, String> {
    let Some(state) = read_state(state_path)? else {
        return Ok(None);
    };
    let config_path = PathBuf::from(&state.config_path);
    if !config_path.is_file() {
        return Err(format!(
            "Конфигурация Antigravity Manager не найдена: {}. Файл состояния сохранён: {}",
            config_path.display(),
            state_path.display()
        ));
    }
    let (_, mut value) = read_object(&config_path)?;
    {
        let obj = value
            .as_object_mut()
            .ok_or("Конфигурация Antigravity Manager должна быть JSON-объектом")?;
        apply_restore_fields(obj, &state.previous)?;
    }
    write_object(&config_path, &value)?;
    let _ = fs::remove_file(state_path);
    let mut warnings = Vec::new();
    for launcher in [&state.launchers.classic, &state.launchers.ide] {
        match fs::remove_file(launcher) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                warnings.push(format!("Не удалось удалить лаунчер {}: {error}", launcher))
            }
        }
    }
    Ok(Some(RemoveOutcome {
        config_path,
        previous: state.previous,
        warnings,
    }))
}

fn normalize_data_dir_path(input: &str, home: &Path) -> PathBuf {
    let trimmed = input.trim().trim_matches('"').trim();
    let cleaned = if let Some(rest) = trimmed.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = trimmed.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        trimmed.to_string()
    };
    if cleaned == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = cleaned
        .strip_prefix("~/")
        .or_else(|| cleaned.strip_prefix("~\\"))
    {
        return home.join(rest);
    }
    PathBuf::from(cleaned)
}

fn nonempty_text(value: OsString) -> Option<String> {
    let text = value.to_string_lossy().trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn resolve_config_path<F>(get_env: F, home: &Path) -> PathBuf
where
    F: Fn(&str) -> Option<OsString>,
{
    if let Some(data_dir) = get_env("ABV_DATA_DIR").and_then(nonempty_text) {
        return normalize_data_dir_path(&data_dir, home).join(CONFIG_FILE);
    }
    let pointer_path = get_env("ABV_DATA_DIR_POINTER_FILE")
        .and_then(nonempty_text)
        .map(|value| normalize_data_dir_path(&value, home))
        .unwrap_or_else(|| home.join(".antigravity_tools_location"));
    if let Ok(raw) = fs::read_to_string(&pointer_path) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return normalize_data_dir_path(trimmed, home).join(CONFIG_FILE);
        }
    }
    home.join(".antigravity_tools").join(CONFIG_FILE)
}

fn default_home() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(value) = std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()) {
            return PathBuf::from(value);
        }
        if let (Some(drive), Some(path)) =
            (std::env::var_os("HOMEDRIVE"), std::env::var_os("HOMEPATH"))
        {
            let mut joined = drive;
            joined.push(path);
            return PathBuf::from(joined);
        }
        crate::system::env::expand_env_vars("%USERPROFILE%")
    }
    #[cfg(not(windows))]
    {
        if let Some(value) = std::env::var_os("HOME").filter(|value| !value.is_empty()) {
            return PathBuf::from(value);
        }
        crate::system::env::expand_env_vars("~")
    }
}

fn config_path() -> Result<PathBuf, String> {
    let home = default_home();
    if home.as_os_str().is_empty() || !home.is_absolute() {
        return Err("Не удалось определить домашний каталог пользователя".into());
    }
    Ok(resolve_config_path(|key| std::env::var_os(key), &home))
}

fn app_data_root() -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        let local = std::env::var_os("LOCALAPPDATA")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .ok_or("Не удалось определить каталог LOCALAPPDATA")?;
        Ok(local.join("AntigravityBypassRussia"))
    }
    #[cfg(not(windows))]
    {
        let home = default_home();
        let base = std::env::var_os("XDG_DATA_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"));
        Ok(base.join("AntigravityBypassRussia"))
    }
}

fn state_path(root: &Path) -> PathBuf {
    root.join("manager-install.json")
}

fn backup_path(root: &Path) -> PathBuf {
    root.join("manager-backup.json")
}

struct StatusInfo {
    revision: Option<u64>,
    classic: Option<String>,
    ide: Option<String>,
    args: Option<Vec<String>>,
}

fn string_field(obj: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(format!(
            "Поле {key} в gui_config.json должно быть строкой или null"
        )),
    }
}

fn args_field(obj: &Map<String, Value>) -> Result<Option<Vec<String>>, String> {
    match obj.get("antigravity_args") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str().map(str::to_string).ok_or_else(|| {
                    "Поле antigravity_args в gui_config.json должно быть списком строк".to_string()
                })
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
        Some(_) => {
            Err("Поле antigravity_args в gui_config.json должно быть списком строк".to_string())
        }
    }
}

fn read_status(config_path: &Path) -> Result<StatusInfo, String> {
    if !config_path.is_file() {
        return Err(format!(
            "Конфигурация Antigravity Manager не найдена: {}. Запустите менеджер хотя бы один раз.",
            config_path.display()
        ));
    }
    let (_, value) = read_object(config_path)?;
    let obj = value
        .as_object()
        .ok_or("Конфигурация Antigravity Manager должна быть JSON-объектом")?;
    Ok(StatusInfo {
        revision: obj.get("config_revision").and_then(Value::as_u64),
        classic: string_field(obj, "antigravity_executable")?,
        ide: string_field(obj, "antigravity_ide_executable")?,
        args: args_field(obj)?,
    })
}

fn print_usage(to_stderr: bool) {
    let text = "Использование: antigravity-bypass-russia manager <install|remove|status>\n\
        \n\
        Команды:\n\
          install  Настроить Antigravity Manager на запуск Antigravity через лаунчер обхода\n\
          remove   Вернуть прежние пути и аргументы запуска в менеджере\n\
          status   Показать текущую привязку менеджера (файлы не изменяются)\n";
    if to_stderr {
        eprint!("{text}");
    } else {
        print!("{text}");
    }
}

fn describe_backup_field(backup: &FieldBackup) -> String {
    if !backup.present {
        "поле отсутствовало (удалено)".to_string()
    } else {
        match &backup.value {
            Value::Null => "не задано (null)".to_string(),
            value => value.to_string(),
        }
    }
}

#[cfg(windows)]
fn run_install() -> i32 {
    let config_path = match config_path() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };
    let root = match app_data_root() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };
    let source = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("Не удалось определить путь к утилите: {error}");
            return 1;
        }
    };
    let launchers_dir = root.join("launchers");
    match install_with_paths(
        &config_path,
        &launchers_dir,
        &state_path(&root),
        &backup_path(&root),
        &source,
    ) {
        Ok(report) => {
            println!("Antigravity Manager настроен на запуск через обход.");
            println!("  Конфигурация: {}", report.config_path.display());
            println!("  Antigravity (classic): {}", report.classic.display());
            println!("  Antigravity IDE: {}", report.ide.display());
            println!(
                "  Аргументы запуска: маркер {FLAG} первым (прежние аргументы сохранены после него)"
            );
            println!(
                "  Резервная копия конфигурации: {}",
                report.backup_path.display()
            );
            println!(
                "\nПри следующем запуске или смене аккаунта менеджер запустит Antigravity через лаунчер:"
            );
            println!("  обход проверится и при необходимости включится (может потребоваться UAC),");
            println!("  после чего Antigravity стартует с локальным прокси и настройками обхода.");
            println!(
                "Если окно менеджера уже открыто, перезагрузите его настройки (конфигурация на диске уже обновлена)."
            );
            println!("Вернуть прежние настройки: antigravity-bypass-russia manager remove");
            0
        }
        Err(error) => {
            eprintln!("Не удалось настроить Antigravity Manager: {error}");
            1
        }
    }
}

fn run_remove() -> i32 {
    let root = match app_data_root() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };
    match remove_with_paths(&state_path(&root)) {
        Ok(None) => {
            println!("Связка с Antigravity Manager не настроена — менять нечего.");
            0
        }
        Ok(Some(outcome)) => {
            println!(
                "Прежние настройки запуска возвращены в {}.",
                outcome.config_path.display()
            );
            println!(
                "  antigravity_executable: {}",
                describe_backup_field(&outcome.previous.antigravity_executable)
            );
            println!(
                "  antigravity_ide_executable: {}",
                describe_backup_field(&outcome.previous.antigravity_ide_executable)
            );
            println!(
                "  antigravity_args: {}",
                describe_backup_field(&outcome.previous.antigravity_args)
            );
            for warning in outcome.warnings {
                eprintln!("  Предупреждение: {warning}");
            }
            println!("Если окно менеджера открыто, перезагрузите его настройки.");
            0
        }
        Err(error) => {
            eprintln!("Не удалось вернуть настройки Antigravity Manager: {error}");
            1
        }
    }
}

fn run_status() -> i32 {
    let config_path = match config_path() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };
    let root = match app_data_root() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };
    let status = match read_status(&config_path) {
        Ok(status) => status,
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };
    let launchers_dir = root.join("launchers");
    let expected_classic = launchers_dir.join(CLASSIC_LAUNCHER);
    let expected_ide = launchers_dir.join(IDE_LAUNCHER);
    let classic_ok = status
        .classic
        .as_deref()
        .is_some_and(|value| same_path(Path::new(value), &expected_classic));
    let ide_ok = status
        .ide
        .as_deref()
        .is_some_and(|value| same_path(Path::new(value), &expected_ide));
    let args_marker_ok = status
        .args
        .as_ref()
        .is_some_and(|args| args.first().map(String::as_str) == Some(FLAG));
    let files_ok = expected_classic.is_file() && expected_ide.is_file();
    let active = classic_ok && ide_ok && args_marker_ok && files_ok;
    println!("Antigravity Manager: {}", config_path.display());
    println!(
        "  Ревизия конфигурации: {}",
        status
            .revision
            .map(|value| value.to_string())
            .unwrap_or_else(|| "не задана".into())
    );
    println!(
        "  Интеграция с обходом: {}",
        if active {
            "настроена"
        } else {
            "не настроена"
        }
    );
    println!("  Antigravity (classic):");
    println!(
        "    путь в конфиге: {}",
        status.classic.as_deref().unwrap_or("не задан")
    );
    println!(
        "    ожидаемый лаунчер: {} ({})",
        expected_classic.display(),
        if expected_classic.is_file() {
            "файл есть"
        } else {
            "файл отсутствует"
        }
    );
    println!("    привязка: {}", if classic_ok { "да" } else { "нет" });
    println!("  Antigravity IDE:");
    println!(
        "    путь в конфиге: {}",
        status.ide.as_deref().unwrap_or("не задан")
    );
    println!(
        "    ожидаемый лаунчер: {} ({})",
        expected_ide.display(),
        if expected_ide.is_file() {
            "файл есть"
        } else {
            "файл отсутствует"
        }
    );
    println!("    привязка: {}", if ide_ok { "да" } else { "нет" });
    match &status.args {
        Some(args) => println!(
            "  Аргументы запуска: {}",
            serde_json::to_string(args).unwrap_or_else(|_| "[]".into())
        ),
        None => println!("  Аргументы запуска: не заданы"),
    }
    println!(
        "  Маркер {FLAG} первым аргументом: {}",
        if args_marker_ok { "да" } else { "нет" }
    );
    println!(
        "  Файл состояния: {}",
        if state_path(&root).is_file() {
            "есть"
        } else {
            "нет"
        }
    );
    println!(
        "  Резервная копия: {}",
        if backup_path(&root).is_file() {
            backup_path(&root).display().to_string()
        } else {
            "нет".to_string()
        }
    );
    if !active {
        println!("\nНастроить: antigravity-bypass-russia manager install");
    }
    0
}

/// CLI entry point for `antigravity-bypass-russia manager ...`.
/// Returns the process exit code (0 success, 1 failure, 2 usage error).
pub fn cli(subcommand: Option<&str>) -> i32 {
    match subcommand {
        Some("install") => {
            #[cfg(not(windows))]
            {
                eprintln!(
                    "Интеграция с Antigravity Manager через лаунчер поддерживается только в Windows."
                );
                1
            }
            #[cfg(windows)]
            {
                run_install()
            }
        }
        Some("remove") => run_remove(),
        Some("status") => run_status(),
        Some("-h" | "--help" | "help") => {
            print_usage(false);
            0
        }
        Some(other) => {
            eprintln!("Неизвестная подкоманда manager: {other}");
            print_usage(true);
            2
        }
        None => {
            eprintln!("Не указана подкоманда manager.");
            print_usage(true);
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_name_selects_classic_or_ide() {
        assert_eq!(
            launcher_kind_from_file_name("antigravity-bypass-russia-classic.exe"),
            LauncherKind::Classic
        );
        assert_eq!(
            launcher_kind_from_file_name("antigravity-bypass-russia-ide.exe"),
            LauncherKind::Ide
        );
        assert_eq!(
            launcher_kind_from_file_name("ANTIGRAVITY-BYPASS-RUSSIA_IDE.EXE"),
            LauncherKind::Ide
        );
        assert_eq!(
            launcher_kind_from_file_name("antigravity-bypass-russia.exe"),
            LauncherKind::Classic
        );
    }

    #[test]
    fn forwarded_args_drop_launcher_marker_and_origin_handoff() {
        let args = [
            OsStr::new(FLAG),
            OsStr::new("--foo"),
            OsStr::new("--abr-origin-process=1:2"),
            OsStr::new("--bar"),
        ];
        let forwarded: Vec<_> = forwarded_client_args(args)
            .into_iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(forwarded, ["--foo", "--bar"]);
    }

    #[test]
    fn normalize_data_dir_path_strips_windows_prefix_and_expands_home() {
        let home = Path::new("/home/tester");
        assert_eq!(
            normalize_data_dir_path(r"\\?\C:\Users\Me\data", home),
            PathBuf::from(r"C:\Users\Me\data")
        );
        assert_eq!(
            normalize_data_dir_path(r"\\?\UNC\server\share\data", home),
            PathBuf::from(r"\\server\share\data")
        );
        assert_eq!(
            normalize_data_dir_path("~/custom", home),
            PathBuf::from("/home/tester/custom")
        );
        assert_eq!(
            normalize_data_dir_path("\"  ~  \"", home),
            PathBuf::from("/home/tester")
        );
    }

    #[test]
    fn config_path_resolution_prefers_env_then_pointer_then_default() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        fs::create_dir_all(&home).unwrap();

        let env = |pairs: &[(&str, OsString)]| {
            let map: std::collections::HashMap<String, OsString> = pairs
                .iter()
                .map(|(key, value)| (key.to_string(), value.clone()))
                .collect();
            move |key: &str| map.get(key).cloned()
        };

        let data_dir = temp.path().join("env-data");
        let path = resolve_config_path(
            env(&[("ABV_DATA_DIR", data_dir.clone().into_os_string())]),
            &home,
        );
        assert_eq!(path, data_dir.join("gui_config.json"));

        let pointer = temp.path().join("pointer");
        let pointed_dir = temp.path().join("pointed-data");
        fs::write(&pointer, format!("{}\n", pointed_dir.display())).unwrap();
        let path = resolve_config_path(
            env(&[("ABV_DATA_DIR_POINTER_FILE", pointer.into_os_string())]),
            &home,
        );
        assert_eq!(path, pointed_dir.join("gui_config.json"));

        let default_pointer = home.join(".antigravity_tools_location");
        fs::write(&default_pointer, format!("{}\n", pointed_dir.display())).unwrap();
        let path = resolve_config_path(env(&[]), &home);
        assert_eq!(path, pointed_dir.join("gui_config.json"));

        fs::remove_file(&default_pointer).unwrap();
        let path = resolve_config_path(env(&[]), &home);
        assert_eq!(
            path,
            home.join(".antigravity_tools").join("gui_config.json")
        );
    }

    #[test]
    fn install_args_keep_user_arguments_after_launcher_marker() {
        let existing = json!(["--foo", FLAG, "--bar", "--abr-origin-process=1:2"]);
        assert_eq!(
            build_install_args(Some(&existing)).unwrap(),
            [FLAG, "--foo", "--bar"]
        );
        assert_eq!(build_install_args(None).unwrap(), [FLAG]);
        assert_eq!(build_install_args(Some(&Value::Null)).unwrap(), [FLAG]);
        assert!(build_install_args(Some(&json!("bad"))).is_err());
    }

    #[test]
    fn install_and_restore_preserve_unrelated_fields_and_revision() {
        let original = json!({
            "config_revision": 3,
            "theme": "dark",
            "proxy": { "port": 8045, "api_key": "secret" },
            "antigravity_executable": null,
            "antigravity_args": ["--foo"],
            "silent_mode": true
        });
        let obj = original.as_object().unwrap();
        let previous = capture_fields(obj);
        let mut updated = original.clone();
        {
            let map = updated.as_object_mut().unwrap();
            apply_install_fields(map, r"C:\launchers\classic.exe", r"C:\launchers\ide.exe")
                .unwrap();
        }
        assert_eq!(updated["config_revision"], 4);
        assert_eq!(updated["theme"], "dark");
        assert_eq!(updated["proxy"]["api_key"], "secret");
        assert_eq!(updated["silent_mode"], true);
        assert_eq!(
            updated["antigravity_executable"],
            r"C:\launchers\classic.exe"
        );
        assert_eq!(
            updated["antigravity_ide_executable"],
            r"C:\launchers\ide.exe"
        );
        assert_eq!(updated["antigravity_args"], json!([FLAG, "--foo"]));
        assert!(!original
            .as_object()
            .unwrap()
            .contains_key("antigravity_ide_executable"));

        apply_restore_fields(updated.as_object_mut().unwrap(), &previous).unwrap();
        assert_eq!(updated["config_revision"], 5);
        assert_eq!(updated["antigravity_executable"], Value::Null);
        assert_eq!(updated["antigravity_args"], json!(["--foo"]));
        assert!(!updated
            .as_object()
            .unwrap()
            .contains_key("antigravity_ide_executable"));
        assert_eq!(updated["theme"], "dark");
        assert_eq!(updated["proxy"]["api_key"], "secret");
    }

    #[test]
    fn install_and_remove_roundtrip_restores_original_values() {
        let temp = tempfile::tempdir().unwrap();
        let config_path = temp.path().join("gui_config.json");
        let original = json!({
            "config_revision": 7,
            "theme": "light",
            "antigravity_executable": null,
            "antigravity_ide_executable": "D:\\Old\\Antigravity IDE.exe",
            "proxy": { "port": 8045 },
            "silent_mode": true
        });
        fs::write(&config_path, serde_json::to_vec_pretty(&original).unwrap()).unwrap();
        let source_exe = temp.path().join("bypass.exe");
        fs::write(&source_exe, b"fake bypass binary").unwrap();
        let root = temp.path().join("appdata");
        let launchers_dir = root.join("launchers");
        let state = state_path(&root);
        let backup = backup_path(&root);

        let report =
            install_with_paths(&config_path, &launchers_dir, &state, &backup, &source_exe).unwrap();
        assert_eq!(report.classic, launchers_dir.join(CLASSIC_LAUNCHER));
        assert_eq!(report.ide, launchers_dir.join(IDE_LAUNCHER));
        assert_eq!(fs::read(&report.classic).unwrap(), b"fake bypass binary");
        assert_eq!(fs::read(&report.ide).unwrap(), b"fake bypass binary");
        assert!(backup.is_file());
        let installed: Value = serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
        assert_eq!(installed["config_revision"], 8);
        assert_eq!(installed["antigravity_args"], json!([FLAG]));
        assert_eq!(
            installed["antigravity_executable"],
            path_text(&report.classic)
        );
        assert_eq!(
            installed["antigravity_ide_executable"],
            path_text(&report.ide)
        );
        assert_eq!(installed["proxy"]["port"], 8045);
        assert_eq!(installed["theme"], "light");

        // Re-running install must keep the first snapshot instead of treating
        // the launcher paths as the user's original configuration.
        install_with_paths(&config_path, &launchers_dir, &state, &backup, &source_exe).unwrap();
        let outcome = remove_with_paths(&state).unwrap().unwrap();
        assert_eq!(outcome.config_path, config_path);
        assert!(outcome.warnings.is_empty());
        assert!(!state.exists());
        assert!(!report.classic.exists());
        assert!(!report.ide.exists());
        let restored: Value = serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
        assert_eq!(restored["config_revision"], 10);
        assert_eq!(restored["antigravity_executable"], Value::Null);
        assert_eq!(
            restored["antigravity_ide_executable"],
            "D:\\Old\\Antigravity IDE.exe"
        );
        assert!(!restored
            .as_object()
            .unwrap()
            .contains_key("antigravity_args"));
        assert_eq!(restored["proxy"]["port"], 8045);
        assert_eq!(restored["theme"], "light");

        assert!(remove_with_paths(&state).unwrap().is_none());
    }
}
