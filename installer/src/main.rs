#![windows_subsystem = "windows"]

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::iter::once;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::System::Threading::{
    OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_TOPMOST,
    MB_YESNO, MESSAGEBOX_RESULT, MESSAGEBOX_STYLE,
};

const APP_NAME: &str = "Antigravity Taskbar Usage";
const APP_EXE_NAME: &str = "AntigravityTaskbarUsage.exe";
const UNINSTALL_EXE_NAME: &str = "Uninstall.exe";
const INSTALL_FOLDER_NAME: &str = "AntigravityTaskbarUsage";
const START_MENU_FOLDER_NAME: &str = "Antigravity Taskbar Usage";
const RUN_VALUE_NAME: &str = "AntigravityTaskbarUsage";
const RUN_KEY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const UNINSTALL_KEY_PATH: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\AntigravityTaskbarUsage";
const CREATE_NO_WINDOW: u32 = 0x08000000;

static APP_PAYLOAD: &[u8] = include_bytes!("../../target/release/antigravity-taskbar-widget.exe");

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(once(0)).collect()
}

fn pcwstr(text: &[u16]) -> PCWSTR {
    PCWSTR::from_raw(text.as_ptr())
}

fn wide_string(text: &[u16]) -> String {
    let end = text.iter().position(|ch| *ch == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..end])
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn install_dir() -> Result<PathBuf, String> {
    let local_app_data =
        env::var_os("LOCALAPPDATA").ok_or_else(|| "LOCALAPPDATA is not available".to_string())?;
    Ok(PathBuf::from(local_app_data).join(INSTALL_FOLDER_NAME))
}

fn start_menu_dir() -> Result<PathBuf, String> {
    let roaming_app_data =
        env::var_os("APPDATA").ok_or_else(|| "APPDATA is not available".to_string())?;
    Ok(PathBuf::from(roaming_app_data)
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join(START_MENU_FOLDER_NAME))
}

fn message_box(text: &str, flags: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    let text_wide = wide(text);
    let caption_wide = wide(APP_NAME);
    unsafe { MessageBoxW(None, pcwstr(&text_wide), pcwstr(&caption_wide), flags) }
}

fn show_error(text: &str) {
    let _ = message_box(text, MB_OK | MB_ICONERROR | MB_TOPMOST);
}

fn show_info(text: &str) {
    let _ = message_box(text, MB_OK | MB_ICONINFORMATION | MB_TOPMOST);
}

fn confirm(text: &str) -> bool {
    message_box(text, MB_YESNO | MB_ICONQUESTION | MB_TOPMOST) == IDYES
}

fn terminate_widget_processes() {
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return;
        };

        let mut entry = PROCESSENTRY32W::default();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let executable = wide_string(&entry.szExeFile);
                if executable.eq_ignore_ascii_case(APP_EXE_NAME) {
                    if let Ok(process) = OpenProcess(
                        PROCESS_TERMINATE | PROCESS_SYNCHRONIZE,
                        false,
                        entry.th32ProcessID,
                    ) {
                        let _ = TerminateProcess(process, 0);
                        let _ = WaitForSingleObject(process, 1500);
                        let _ = CloseHandle(process);
                    }
                }

                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
    }
}

fn write_file_with_retries(path: &Path, bytes: &[u8], description: &str) -> Result<(), String> {
    let mut last_error = String::new();
    for attempt in 0..12 {
        match fs::write(path, bytes) {
            Ok(()) => return Ok(()),
            Err(error) => {
                last_error = format!("failed to write {description}: {error}");
                if attempt < 11 {
                    thread::sleep(Duration::from_millis(180));
                }
            }
        }
    }
    Err(last_error)
}

fn copy_file_with_retries(source: &Path, target: &Path, description: &str) -> Result<(), String> {
    let mut last_error = String::new();
    for attempt in 0..12 {
        match fs::copy(source, target) {
            Ok(_) => return Ok(()),
            Err(error) => {
                last_error = format!("failed to copy {description}: {error}");
                if attempt < 11 {
                    thread::sleep(Duration::from_millis(180));
                }
            }
        }
    }
    Err(last_error)
}

fn registry_string_bytes(value: &str) -> Vec<u8> {
    let wide_value = wide(value);
    let mut bytes = Vec::with_capacity(wide_value.len() * size_of::<u16>());
    for ch in wide_value {
        bytes.extend_from_slice(&ch.to_le_bytes());
    }
    bytes
}

fn set_registry_string(key: HKEY, name: &str, value: &str) -> Result<(), String> {
    let name_wide = wide(name);
    let data = registry_string_bytes(value);
    let result = unsafe { RegSetValueExW(key, pcwstr(&name_wide), None, REG_SZ, Some(&data)) };
    if result == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!(
            "failed to write registry value {name}: win32 {}",
            result.0
        ))
    }
}

fn set_registry_dword(key: HKEY, name: &str, value: u32) -> Result<(), String> {
    let name_wide = wide(name);
    let data = value.to_le_bytes();
    let result = unsafe { RegSetValueExW(key, pcwstr(&name_wide), None, REG_DWORD, Some(&data)) };
    if result == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!(
            "failed to write registry value {name}: win32 {}",
            result.0
        ))
    }
}

fn set_startup_enabled(enabled: bool, executable: &Path) -> Result<(), String> {
    let key_path = wide(RUN_KEY_PATH);
    let mut key = HKEY::default();
    let open_result = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            pcwstr(&key_path),
            None,
            KEY_SET_VALUE,
            &mut key,
        )
    };
    if open_result != ERROR_SUCCESS {
        return Err(format!(
            "failed to open the startup registry key: win32 {}",
            open_result.0
        ));
    }

    let value_name = wide(RUN_VALUE_NAME);
    let result = unsafe {
        if enabled {
            let command = format!("\"{}\"", path_text(executable));
            let data = registry_string_bytes(&command);
            RegSetValueExW(key, pcwstr(&value_name), None, REG_SZ, Some(&data))
        } else {
            RegDeleteValueW(key, pcwstr(&value_name))
        }
    };
    let _ = unsafe { RegCloseKey(key) };

    if enabled && result != ERROR_SUCCESS {
        Err(format!(
            "failed to update startup registration: win32 {}",
            result.0
        ))
    } else {
        Ok(())
    }
}

fn write_uninstall_registry(
    install_directory: &Path,
    app_executable: &Path,
    uninstall_executable: &Path,
) -> Result<(), String> {
    let key_path = wide(UNINSTALL_KEY_PATH);
    let mut key = HKEY::default();
    let create_result = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            pcwstr(&key_path),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
    };
    if create_result != ERROR_SUCCESS {
        return Err(format!(
            "failed to create the uninstall registry key: win32 {}",
            create_result.0
        ));
    }

    let result = (|| {
        set_registry_string(key, "DisplayName", APP_NAME)?;
        set_registry_string(key, "DisplayVersion", env!("CARGO_PKG_VERSION"))?;
        set_registry_string(key, "InstallLocation", &path_text(install_directory))?;
        set_registry_string(
            key,
            "DisplayIcon",
            &format!("{},0", path_text(app_executable)),
        )?;
        set_registry_string(
            key,
            "UninstallString",
            &format!("\"{}\" --uninstall", path_text(uninstall_executable)),
        )?;
        set_registry_string(
            key,
            "QuietUninstallString",
            &format!(
                "\"{}\" --uninstall --silent",
                path_text(uninstall_executable)
            ),
        )?;
        set_registry_dword(key, "NoModify", 1)?;
        set_registry_dword(key, "NoRepair", 1)?;
        let uninstaller_size = env::current_exe()
            .and_then(|path| fs::metadata(path))
            .map(|metadata| metadata.len())
            .unwrap_or(APP_PAYLOAD.len() as u64);
        let estimated_kb = ((APP_PAYLOAD.len() as u64 + uninstaller_size) / 1024).max(1) as u32;
        set_registry_dword(key, "EstimatedSize", estimated_kb)?;
        Ok(())
    })();

    let _ = unsafe { RegCloseKey(key) };
    result
}

fn remove_uninstall_registry() {
    let key_path = wide(UNINSTALL_KEY_PATH);
    let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, pcwstr(&key_path)) };
}

fn create_shortcut(
    shortcut_path: &Path,
    target: &Path,
    arguments: Option<&str>,
    working_directory: &Path,
    description: &str,
) -> Result<(), String> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(|error| format!("failed to initialize COM: {error}"))?;
    }

    let result = (|| unsafe {
        let shell_link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
            .map_err(|error| format!("failed to create the ShellLink COM object: {error}"))?;

        let target_text = wide(&path_text(target));
        let working_text = wide(&path_text(working_directory));
        let description_text = wide(description);
        shell_link
            .SetPath(pcwstr(&target_text))
            .map_err(|error| format!("failed to set shortcut target: {error}"))?;
        shell_link
            .SetWorkingDirectory(pcwstr(&working_text))
            .map_err(|error| format!("failed to set shortcut working directory: {error}"))?;
        shell_link
            .SetDescription(pcwstr(&description_text))
            .map_err(|error| format!("failed to set shortcut description: {error}"))?;
        shell_link
            .SetIconLocation(pcwstr(&target_text), 0)
            .map_err(|error| format!("failed to set shortcut icon: {error}"))?;

        if let Some(arguments) = arguments {
            let arguments_text = wide(arguments);
            shell_link
                .SetArguments(pcwstr(&arguments_text))
                .map_err(|error| format!("failed to set shortcut arguments: {error}"))?;
        }

        let shortcut_text = wide(&path_text(shortcut_path));
        let persist_file: IPersistFile = shell_link
            .cast()
            .map_err(|error| format!("failed to access IPersistFile: {error}"))?;
        persist_file
            .Save(pcwstr(&shortcut_text), true)
            .map_err(|error| format!("failed to save shortcut: {error}"))?;
        Ok(())
    })();

    unsafe {
        CoUninitialize();
    }
    result
}

fn create_start_menu_shortcuts(
    app_executable: &Path,
    uninstall_executable: &Path,
    install_directory: &Path,
) -> Result<(), String> {
    let menu_directory = start_menu_dir()?;
    fs::create_dir_all(&menu_directory)
        .map_err(|error| format!("failed to create the Start Menu folder: {error}"))?;

    create_shortcut(
        &menu_directory.join(format!("{APP_NAME}.lnk")),
        app_executable,
        None,
        install_directory,
        "Muestra el uso de Antigravity junto a la bandeja del sistema",
    )?;
    create_shortcut(
        &menu_directory.join(format!("Desinstalar {APP_NAME}.lnk")),
        uninstall_executable,
        Some("--uninstall"),
        install_directory,
        "Desinstala Antigravity Taskbar Usage",
    )?;
    Ok(())
}

fn remove_start_menu_shortcuts() {
    if let Ok(menu_directory) = start_menu_dir() {
        let _ = fs::remove_file(menu_directory.join(format!("{APP_NAME}.lnk")));
        let _ = fs::remove_file(menu_directory.join(format!("Desinstalar {APP_NAME}.lnk")));
        let _ = fs::remove_dir(menu_directory);
    }
}

fn launch_application(app_executable: &Path) -> Result<(), String> {
    let working_directory = app_executable
        .parent()
        .ok_or_else(|| "installed executable has no parent directory".to_string())?;
    Command::new(app_executable)
        .current_dir(working_directory)
        .spawn()
        .map_err(|error| format!("failed to launch the installed application: {error}"))?;
    Ok(())
}

fn install(silent: bool) -> Result<(), String> {
    let install_directory = install_dir()?;
    let app_executable = install_directory.join(APP_EXE_NAME);
    let uninstall_executable = install_directory.join(UNINSTALL_EXE_NAME);
    let already_installed = app_executable.exists();

    if !silent {
        let prompt = if already_installed {
            format!(
                "{APP_NAME} ya está instalado en:\n{}\n\nSe actualizarán los archivos y accesos directos. Si el widget está en ejecución, se cerrará durante la instalación.\n\n¿Continuar?",
                path_text(&install_directory)
            )
        } else {
            format!(
                "Se instalará {APP_NAME} en:\n{}\n\nNo requiere permisos de administrador. Si el widget está en ejecución, se cerrará durante la instalación.\n\n¿Continuar?",
                path_text(&install_directory)
            )
        };
        if !confirm(&prompt) {
            return Ok(());
        }
    }

    terminate_widget_processes();
    fs::create_dir_all(&install_directory)
        .map_err(|error| format!("failed to create the installation directory: {error}"))?;
    write_file_with_retries(&app_executable, APP_PAYLOAD, "the application executable")?;

    let current_executable = env::current_exe()
        .map_err(|error| format!("failed to resolve the installer path: {error}"))?;
    copy_file_with_retries(
        &current_executable,
        &uninstall_executable,
        "the uninstaller",
    )?;

    create_start_menu_shortcuts(&app_executable, &uninstall_executable, &install_directory)?;
    write_uninstall_registry(&install_directory, &app_executable, &uninstall_executable)?;

    let enable_startup = silent
        || confirm(
            "¿Quieres que el widget se inicie automáticamente con Windows?\n\nTambién puedes cambiarlo después desde el menú contextual del widget.",
        );
    set_startup_enabled(enable_startup, &app_executable)?;

    if silent {
        return Ok(());
    }

    if confirm("Instalación completada correctamente.\n\n¿Quieres iniciar el widget ahora?") {
        launch_application(&app_executable)?;
    }
    Ok(())
}

fn spawn_cleanup_process(install_directory: &Path) -> Result<(), String> {
    let current_executable = env::current_exe()
        .map_err(|error| format!("failed to resolve the uninstaller path: {error}"))?;
    let temporary_uninstaller = env::temp_dir().join(format!(
        "antigravity-taskbar-usage-uninstall-{}.exe",
        std::process::id()
    ));
    fs::copy(&current_executable, &temporary_uninstaller)
        .map_err(|error| format!("failed to prepare the uninstall cleanup helper: {error}"))?;

    use std::os::windows::process::CommandExt;
    Command::new(&temporary_uninstaller)
        .arg("--uninstall-cleanup")
        .arg(install_directory.as_os_str())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|error| format!("failed to start the uninstall cleanup helper: {error}"))?;
    Ok(())
}

fn uninstall(silent: bool) -> Result<(), String> {
    let install_directory = install_dir()?;
    let app_executable = install_directory.join(APP_EXE_NAME);
    let uninstall_executable = install_directory.join(UNINSTALL_EXE_NAME);

    if !silent
        && !confirm(&format!(
            "Se desinstalará {APP_NAME} de:\n{}\n\nTambién se quitarán su entrada de inicio, accesos directos y configuración local. ¿Continuar?",
            path_text(&install_directory)
        ))
    {
        return Ok(());
    }

    terminate_widget_processes();
    set_startup_enabled(false, &app_executable)?;
    remove_start_menu_shortcuts();
    remove_uninstall_registry();

    if app_executable.exists() {
        fs::remove_file(&app_executable)
            .map_err(|error| format!("failed to remove the application executable: {error}"))?;
    }

    if uninstall_executable.exists() {
        spawn_cleanup_process(&install_directory)?;
    } else {
        let _ = fs::remove_dir_all(&install_directory);
    }

    if !silent {
        show_info("Desinstalación completada correctamente.");
    }
    Ok(())
}

fn schedule_self_delete() {
    let Ok(current_executable) = env::current_exe() else {
        return;
    };
    let path = path_text(&current_executable).replace('\'', "''");
    let script = format!(
        "for ($i = 0; $i -lt 20; $i++) {{ Start-Sleep -Milliseconds 350; Remove-Item -LiteralPath '{}' -Force -ErrorAction SilentlyContinue; if (-not (Test-Path -LiteralPath '{}')) {{ break }} }}",
        path, path
    );

    use std::os::windows::process::CommandExt;
    let _ = Command::new("powershell.exe")
        .args([
            OsStr::new("-NoProfile"),
            OsStr::new("-NonInteractive"),
            OsStr::new("-WindowStyle"),
            OsStr::new("Hidden"),
            OsStr::new("-Command"),
            OsStr::new(&script),
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

fn uninstall_cleanup(install_directory: PathBuf) -> Result<(), String> {
    let expected_directory = install_dir()?;
    if install_directory != expected_directory {
        return Err("refusing to clean an unexpected installation directory".to_string());
    }

    let mut remove_result: Result<(), String> = Ok(());
    for attempt in 0..30 {
        if !install_directory.exists() {
            break;
        }
        match fs::remove_dir_all(&install_directory) {
            Ok(()) => {
                remove_result = Ok(());
                break;
            }
            Err(error) => {
                remove_result = Err(format!(
                    "failed to remove the installation directory: {error}"
                ));
                if attempt < 29 {
                    thread::sleep(Duration::from_millis(250));
                }
            }
        }
    }

    schedule_self_delete();
    remove_result
}

fn is_silent(args: &[String]) -> bool {
    args.iter().any(|arg| {
        matches!(
            arg.as_str(),
            "--silent" | "--quiet" | "/silent" | "/quiet" | "/S"
        )
    })
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let silent = is_silent(&args);

    if let Some(position) = args.iter().position(|arg| arg == "--uninstall-cleanup") {
        let Some(path) = args.get(position + 1) else {
            return Err("missing installation directory for uninstall cleanup".to_string());
        };
        return uninstall_cleanup(PathBuf::from(path));
    }

    let explicit_uninstall = args
        .iter()
        .any(|arg| matches!(arg.as_str(), "--uninstall" | "/uninstall"));
    let current_file_name = env::current_exe()
        .ok()
        .and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_default();
    let running_as_uninstaller = current_file_name.eq_ignore_ascii_case(UNINSTALL_EXE_NAME);

    if explicit_uninstall || (running_as_uninstaller && args.is_empty()) {
        uninstall(silent)
    } else {
        install(silent)
    }
}

fn main() {
    if let Err(error) = run() {
        show_error(&error);
        std::process::exit(1);
    }
}
