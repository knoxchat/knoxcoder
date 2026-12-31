//! terminalProfiles.ts `detectAvailableProfiles` for macOS and Windows and terminalProfileResolverService.ts
//! `getDefaultProfile`: the shells a terminal can launch and the one a new terminal uses.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub name: String,
    pub path: PathBuf,
    pub args: Vec<String>,
    pub env: HashMap<String, Option<String>>,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub override_name: bool,
    /// Found in /etc/shells, not configured.
    pub auto_detected: bool,
    /// `isFromPath`: the configured path was a bare name found on PATH.
    pub is_from_path: bool,
}

/// `detectAvailableUnixProfiles`: the shells of /etc/shells (named by basename, `name (2)` for the second
/// with that name), then `terminal.integrated.profiles.osx` over them; each kept only if its path exists.
pub fn detect(configured: &Value, shells_file: &str, env_path: Option<&str>) -> Vec<Profile> {
    let mut entries: Vec<(String, Value)> = Vec::new();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for line in shells_file.split('\n') {
        let line = line.split('#').next().unwrap_or_default();
        if line.trim().is_empty() {
            continue;
        }
        let base = Path::new(line).file_name().map_or(line.to_owned(), |name| name.to_string_lossy().into_owned());
        let count = counts.entry(base.clone()).or_default();
        *count += 1;
        let name = if *count > 1 { format!("{base} ({count})") } else { base };
        entries.push((name, json!({ "path": line, "isAutoDetected": true })));
    }
    apply_config_profiles(&mut entries, configured);
    entries.into_iter().filter_map(|(name, value)| validate(name, &value, env_path)).collect()
}

/// `applyConfigProfilesToMap`: null or a profile without a path or source removes it; a new one keeps the old icon.
fn apply_config_profiles(entries: &mut Vec<(String, Value)>, configured: &Value) {
    for (name, value) in configured.as_object().into_iter().flatten() {
        let position = entries.iter().position(|(known, _)| known == name);
        if !value.is_object() || (value.get("path").is_none() && value.get("source").is_none()) {
            if let Some(position) = position {
                entries.remove(position);
            }
            continue;
        }
        let mut value = value.clone();
        if value.get("icon").is_none_or(Value::is_null) {
            if let Some(icon) = position.and_then(|position| entries[position].1.get("icon").cloned()) {
                value["icon"] = icon;
            }
        }
        match position {
            Some(position) => entries[position].1 = value,
            None => entries.push((name.clone(), value)),
        }
    }
}

/// The setting `name` of this platform: `terminal.integrated.<name>.windows` on Windows, else `.osx`.
pub fn setting(name: &str) -> String {
    format!("terminal.integrated.{name}.{}", if cfg!(windows) { "windows" } else { "osx" })
}

/// `detectAvailableWindowsProfiles`: PowerShell, Windows PowerShell, Git Bash, Command Prompt, Cygwin, MSYS2 and
/// Cmder, then `terminal.integrated.profiles.windows` over them; a `source` profile takes the paths and arguments of
/// `initializeWindowsProfiles`, and `${env:NAME}` in a path is resolved. A `<distro> (WSL)` profile follows for each
/// of `wsl_distros` the settings do not name (`getWslProfiles`).
pub fn detect_windows(configured: &Value, env: &HashMap<String, String>, wsl_distros: &[String]) -> Vec<Profile> {
    let system32 = system32(env);
    let home_drive = env_var(env, "HOMEDRIVE");
    let mut entries = vec![
        ("PowerShell".to_owned(), json!({ "source": "PowerShell", "icon": "terminal-powershell", "isAutoDetected": true })),
        ("Windows PowerShell".to_owned(), json!({ "path": format!("{system32}\\WindowsPowerShell\\v1.0\\powershell.exe"), "icon": "terminal-powershell", "isAutoDetected": true })),
        ("Git Bash".to_owned(), json!({ "source": "Git Bash", "icon": "terminal-git-bash", "isAutoDetected": true })),
        ("Command Prompt".to_owned(), json!({ "path": format!("{system32}\\cmd.exe"), "icon": "terminal-cmd", "isAutoDetected": true })),
        ("Cygwin".to_owned(), json!({ "path": [format!("{home_drive}\\cygwin64\\bin\\bash.exe"), format!("{home_drive}\\cygwin\\bin\\bash.exe")], "args": ["--login"], "isAutoDetected": true })),
        // CHERE_INVOKING keeps the working directory.
        ("bash (MSYS2)".to_owned(), json!({ "path": [format!("{home_drive}\\msys64\\usr\\bin\\bash.exe")], "args": ["--login", "-i"], "env": { "CHERE_INVOKING": "1" }, "icon": "terminal-bash", "isAutoDetected": true })),
        ("Cmder".to_owned(), json!({ "path": format!("{system32}\\cmd.exe"), "args": ["/K", cmder_init(env)], "requiresPath": cmder_init(env), "isAutoDetected": true })),
    ];
    apply_config_profiles(&mut entries, configured);
    let env_path = env_var(env, "PATH");
    let env_path = Some(env_path.as_str());
    let context = crate::variables::VariableContext { env: env.clone(), ..Default::default() };
    let mut profiles = Vec::new();
    for (name, mut value) in entries {
        match value["source"].as_str() {
            Some("PowerShell") => {
                value["path"] = json!(powershell_paths(env));
                if value["icon"].is_null() {
                    value["icon"] = json!("terminal-powershell");
                }
            }
            Some("Git Bash") => {
                value["path"] = json!(git_bash_paths(env, env_path));
                if value["args"].is_null() {
                    value["args"] = json!(["--login", "-i"]);
                }
            }
            Some(_) => continue,
            None => {}
        }
        let paths: Vec<Value> = match &value["path"] {
            Value::String(path) => vec![json!(path)],
            Value::Array(paths) => paths.clone(),
            _ => continue,
        };
        let resolved: Vec<String> = paths.iter().filter_map(Value::as_str).map(|path| crate::variables::resolve(path, &context, &|_| None).unwrap_or_else(|_| path.to_owned())).collect();
        value["path"] = json!(resolved);
        let required = value["requiresPath"].as_str().or_else(|| value["requiresPath"]["path"].as_str());
        if required.is_some_and(|required| !Path::new(required).is_file()) {
            continue;
        }
        profiles.extend(validate(name, &value, env_path));
    }
    let wsl = format!("{system32}\\wsl.exe");
    for distro in wsl_distros {
        let name = format!("{distro} (WSL)");
        if configured.get(&name).is_some() {
            continue;
        }
        let icon = if distro.contains("Ubuntu") {
            "terminal-ubuntu"
        } else if distro.contains("Debian") {
            "terminal-debian"
        } else {
            "terminal-linux"
        };
        let args = vec!["-d".into(), distro.clone()];
        profiles.push(Profile { name, path: PathBuf::from(&wsl), args, env: HashMap::new(), icon: Some(icon.into()), color: None, override_name: false, auto_detected: false, is_from_path: false });
    }
    profiles
}

/// Cmder's `vscode_init.cmd`, under `CMDER_ROOT` or `<HOMEDRIVE>\cmder`.
fn cmder_init(env: &HashMap<String, String>) -> String {
    let root = Some(env_var(env, "CMDER_ROOT")).filter(|root| !root.is_empty()).unwrap_or_else(|| format!("{}\\cmder", env_var(env, "HOMEDRIVE")));
    format!("{root}\\vendor\\bin\\vscode_init.cmd")
}

/// `getWslProfiles`'s distros: the lines of `wsl.exe -l -q`, UTF-16LE, without Docker Desktop's.
#[cfg(any(windows, test))]
fn parse_wsl_distros(output: &[u8]) -> Vec<String> {
    let units: Vec<u16> = output.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
    let text = String::from_utf16_lossy(&units);
    text.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line)).filter(|line| !line.trim().is_empty() && !line.starts_with("docker-desktop")).map(str::to_owned).collect()
}

static WSL_DISTROS: OnceLock<Vec<String>> = OnceLock::new();

/// Lists the WSL distros on a thread of its own, so `wsl_distros` finds them done.
pub fn prefetch_wsl_distros() {
    std::thread::spawn(wsl_distros);
}

/// The installed WSL distros, listed once per process: a call while the prefetch runs waits for it.
/// shortcut: a distro installed while the app runs shows after a restart; upstream lists them on each profile refresh.
pub fn wsl_distros() -> Vec<String> {
    WSL_DISTROS.get_or_init(list_wsl_distros).clone()
}

#[cfg(windows)]
fn list_wsl_distros() -> Vec<String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    // terminalProfiles.ts `allowWslDiscovery`: the `-d` the profiles launch with came with build 19041.
    let version = windows_registry::LOCAL_MACHINE.open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let build = version.and_then(|key| key.get_string("CurrentBuildNumber")).ok().and_then(|build| build.parse::<u32>().ok());
    if build.is_none_or(|build| build < 19041) {
        return Vec::new();
    }
    let env: HashMap<String, String> = std::env::vars().collect();
    let mut command = Command::new(format!("{}\\wsl.exe", system32(&env)));
    // WSL_UTF8=0 keeps the output UTF-16 when the user set it (vscode#276253); 0x08000000 is CREATE_NO_WINDOW.
    command.args(["-l", "-q"]).env("WSL_UTF8", "0").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).creation_flags(0x0800_0000);
    let Ok(mut child) = command.spawn() else { return Vec::new() };
    // cp.exec's `timeout: 1000`.
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                return Vec::new();
            }
        }
    }
    let mut output = Vec::new();
    let read = std::io::Read::read_to_end(&mut child.stdout.take().expect("stdout is piped"), &mut output);
    if read.is_err() {
        return Vec::new();
    }
    parse_wsl_distros(&output)
}

#[cfg(not(windows))]
fn list_wsl_distros() -> Vec<String> {
    Vec::new()
}

/// A variable of `env`, by its name in any case as Windows reads it; empty when unset.
fn env_var(env: &HashMap<String, String>, name: &str) -> String {
    env.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.clone()).unwrap_or_default()
}

/// `system32Path`: Sysnative for a 32-bit process on 64-bit Windows, where PSReadline needs the 64-bit System32.
fn system32(env: &HashMap<String, String>) -> String {
    let folder = if env_var(env, "PROCESSOR_ARCHITEW6432").is_empty() { "System32" } else { "Sysnative" };
    format!("{}\\{folder}", env_var(env, "windir"))
}

/// windowsShellLaunch.ts of KnoxCoder 2.x: Windows starts no batch file by itself (error 193), so cmd runs one that is
/// used as a shell.
pub fn batch_file_launch(executable: &Path, args: &[String], env: &HashMap<String, String>) -> Option<(PathBuf, Vec<String>)> {
    // Not `Path::extension`, so that the tests of other systems read a Windows path too.
    let name = executable.to_string_lossy().to_lowercase();
    if !name.ends_with(".cmd") && !name.ends_with(".bat") {
        return None;
    }
    let args = ["/d".into(), "/c".into(), executable.to_string_lossy().into_owned()].into_iter().chain(args.iter().cloned());
    Some((format!("{}\\cmd.exe", system32(env)).into(), args.collect()))
}

/// powershell.ts `enumeratePowerShellInstallations`: the PowerShells that exist, PowerShell 7 before preview
/// builds and Windows PowerShell last.
fn powershell_paths(env: &HashMap<String, String>) -> Vec<String> {
    let program_files = env_var(env, "ProgramFiles");
    // `getProgramFilesPath({ useAlternateBitness })`: only an x64 process has a 32-bit Program Files beside it.
    let alternate = if cfg!(target_arch = "x86_64") { env_var(env, "ProgramFiles(x86)") } else { String::new() };
    let home = env_var(env, "USERPROFILE");
    let candidates = [
        newest_pwsh(&program_files, false),
        newest_pwsh(&alternate, false),
        msix_pwsh(env, "Microsoft.PowerShell_"),
        Some(format!("{home}\\.dotnet\\tools\\pwsh.exe")),
        newest_pwsh(&program_files, true),
        msix_pwsh(env, "Microsoft.PowerShellPreview_"),
        newest_pwsh(&alternate, true),
        Some(format!("{home}\\scoop\\apps\\pwsh\\current\\pwsh.exe")),
        Some(format!("{}\\WindowsPowerShell\\v1.0\\powershell.exe", system32(env))),
    ];
    candidates.into_iter().flatten().filter(|path| Path::new(path).symlink_metadata().is_ok()).collect()
}

/// `findPSCoreWindowsInstallation`: `<Program Files>\PowerShell\<n>\pwsh.exe` of the highest `n`, or of `n-preview`.
fn newest_pwsh(program_files: &str, preview: bool) -> Option<String> {
    if program_files.is_empty() {
        return None;
    }
    let base = Path::new(program_files).join("PowerShell");
    let mut newest: Option<(u32, PathBuf)> = None;
    for entry in std::fs::read_dir(&base).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let version = if preview { name.strip_suffix("-preview") } else { Some(name.as_str()) };
        let Some(version) = version.filter(|version| !version.is_empty() && version.bytes().all(|byte| byte.is_ascii_digit())) else { continue };
        let Ok(version) = version.parse::<u32>() else { continue };
        let exe = base.join(&name).join("pwsh.exe");
        if newest.as_ref().is_none_or(|(seen, _)| version > *seen) && exe.is_file() {
            newest = Some((version, exe));
        }
    }
    newest.map(|(_, exe)| exe.to_string_lossy().into_owned())
}

/// `findPSCoreMsix`: the Store install's app execution alias under `%LOCALAPPDATA%\Microsoft\WindowsApps`.
fn msix_pwsh(env: &HashMap<String, String>, prefix: &str) -> Option<String> {
    let local_app_data = env_var(env, "LOCALAPPDATA");
    if local_app_data.is_empty() {
        return None;
    }
    let apps = Path::new(&local_app_data).join("Microsoft").join("WindowsApps");
    let folder = std::fs::read_dir(&apps).ok()?.flatten().find(|entry| entry.file_name().to_string_lossy().starts_with(prefix))?;
    Some(folder.path().join("pwsh.exe").to_string_lossy().into_owned())
}

/// `getGitBashPaths`: the install above `git.exe` on PATH, then the usual install folders and scoop.
fn git_bash_paths(env: &HashMap<String, String>, env_path: Option<&str>) -> Vec<String> {
    let mut git_dirs: Vec<String> = Vec::new();
    // git.exe is `<install>\cmd\git.exe`.
    if let Some(install) = find_executable("git.exe", env_path).as_deref().and_then(Path::parent).and_then(Path::parent).and_then(Path::parent) {
        git_dirs.push(install.to_string_lossy().into_owned());
    }
    let local_program = format!("{}\\Program", env_var(env, "LocalAppData"));
    for dir in [env_var(env, "ProgramW6432"), env_var(env, "ProgramFiles"), env_var(env, "ProgramFiles(X86)"), local_program] {
        if !dir.is_empty() && !git_dirs.contains(&dir) {
            git_dirs.push(dir);
        }
    }
    let mut paths = Vec::new();
    for dir in &git_dirs {
        paths.extend([format!("{dir}\\Git\\bin\\bash.exe"), format!("{dir}\\Git\\usr\\bin\\bash.exe"), format!("{dir}\\usr\\bin\\bash.exe")]);
    }
    let home = env_var(env, "UserProfile");
    paths.push(format!("{home}\\scoop\\apps\\git\\current\\bin\\bash.exe"));
    paths.push(format!("{home}\\scoop\\apps\\git-with-openssh\\current\\bin\\bash.exe"));
    paths
}

/// `getValidatedProfile` and `validateProfilePaths`: the first of the profile's paths that exists, a bare name
/// looked up on PATH.
fn validate(name: String, value: &Value, env_path: Option<&str>) -> Option<Profile> {
    let paths: Vec<String> = match &value["path"] {
        Value::String(path) => vec![path.clone()],
        Value::Array(paths) => paths.iter().filter_map(|path| path.as_str().map(str::to_owned)).collect(),
        _ => return None,
    };
    let (path, is_from_path) = paths.iter().filter(|path| !path.is_empty()).find_map(|path| {
        if Path::new(path).file_name().is_some_and(|name| name == path.as_str()) {
            return find_executable(path, env_path).map(|found| (found, true));
        }
        Path::new(path).is_file().then(|| (PathBuf::from(path), false))
    })?;
    let args = match &value["args"] {
        Value::Array(args) => args.iter().filter_map(|arg| arg.as_str().map(str::to_owned)).collect(),
        _ => Vec::new(),
    };
    let env = value["env"].as_object().into_iter().flatten().map(|(key, value)| (key.clone(), value.as_str().map(str::to_owned))).collect();
    Some(Profile {
        name,
        path,
        args,
        env,
        icon: value["icon"].as_str().map(str::to_owned),
        color: value["color"].as_str().map(str::to_owned),
        override_name: value["overrideName"] == true,
        auto_detected: value["isAutoDetected"] == true,
        is_from_path,
    })
}

/// processes.ts `findExecutable` without a cwd: the first PATH entry holding the file, on Windows first with each
/// `PATHEXT` extension.
pub fn find_executable(name: &str, env_path: Option<&str>) -> Option<PathBuf> {
    let extensions = if cfg!(windows) { std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into()) } else { String::new() };
    for dir in std::env::split_paths(env_path?) {
        let full_path = dir.join(name);
        for extension in extensions.split(';').filter(|extension| !extension.is_empty()) {
            let mut with_extension = full_path.clone().into_os_string();
            with_extension.push(extension);
            let with_extension = PathBuf::from(with_extension);
            if with_extension.is_file() {
                return Some(with_extension);
            }
        }
        if full_path.is_file() {
            return Some(full_path);
        }
    }
    None
}

/// `getDefaultProfile`: the configured `terminal.integrated.defaultProfile.osx` if it names a configured profile,
/// else the profile of the system shell ($SHELL), else a generated one that launches a zsh or bash as a login
/// shell (`_getUnresolvedFallbackDefaultProfile`).
pub fn default_profile(profiles: &[Profile], default_name: Option<&str>, system_shell: &str) -> Profile {
    if let Some(profile) = default_name.and_then(|name| profiles.iter().find(|profile| profile.name == name && !profile.auto_detected)) {
        return profile.clone();
    }
    let stem = |path: &Path| path.file_stem().map(|stem| stem.to_string_lossy().into_owned());
    let shell_stem = stem(Path::new(system_shell));
    if let Some(profile) = profiles.iter().find(|profile| stem(&profile.path) == shell_stem) {
        return profile.clone();
    }
    // Only macOS launches a login shell by default.
    let login = cfg!(target_os = "macos") && shell_stem.as_deref().is_some_and(|stem| stem.contains("zsh") || stem.contains("bash"));
    Profile {
        name: "Generated".into(),
        path: PathBuf::from(system_shell),
        args: if login { vec!["--login".into()] } else { Vec::new() },
        env: HashMap::new(),
        icon: None,
        color: None,
        override_name: false,
        auto_detected: false,
        is_from_path: false,
    }
}

/// shell.ts `getSystemShell`: on Windows the first PowerShell found (`getSystemShellWindows`); elsewhere $SHELL,
/// else the user's login shell, else `sh`, with `/bin/false` meaning `/bin/bash` (`getSystemShellUnixLike`).
pub fn system_shell(env: &HashMap<String, String>) -> String {
    if cfg!(windows) {
        return powershell_paths(env).into_iter().next().unwrap_or_else(|| "powershell.exe".into());
    }
    let shell = env.get("SHELL").cloned().filter(|shell| !shell.is_empty()).or_else(login_shell).unwrap_or_else(|| "sh".into());
    if shell == "/bin/false" { "/bin/bash".into() } else { shell }
}

#[cfg(unix)]
pub(crate) fn login_shell() -> Option<String> {
    // SAFETY: passwd is integers and pointers, valid when zeroed.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buffer = vec![0; 1024];
    let mut found = std::ptr::null_mut();
    // getpwuid_r, not getpwuid: getpwuid's static buffer races with a call on another thread.
    loop {
        // SAFETY: `entry` and `found` are locals the call fills; `buffer` is writable for the length given.
        let status = unsafe { libc::getpwuid_r(libc::getuid(), &mut entry, buffer.as_mut_ptr(), buffer.len(), &mut found) };
        if status != libc::ERANGE {
            break;
        }
        buffer.resize(buffer.len() * 2, 0);
    }
    if found.is_null() || entry.pw_shell.is_null() {
        return None;
    }
    // SAFETY: getpwuid_r found the entry, so `pw_shell` is a NUL-terminated string inside `buffer`, alive here.
    Some(unsafe { std::ffi::CStr::from_ptr(entry.pw_shell) }.to_string_lossy().into_owned())
}

#[cfg(windows)]
pub(crate) fn login_shell() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // macOS only: a container's user may have no passwd entry.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_login_shell_is_the_passwd_entry() {
        assert!(login_shell().is_some_and(|shell| shell.starts_with('/')));
    }

    #[test]
    fn cmd_runs_a_batch_file() {
        let launch = |executable: &str, env: &[(&str, &str)]| {
            batch_file_launch(Path::new(executable), &["-x".into()], &env.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect())
        };
        let args = |script: &str| vec!["/d".to_owned(), "/c".into(), script.into(), "-x".into()];
        let windir = ("WINDIR", r"C:\Windows");
        assert_eq!(launch(r"C:\My Tools\dev.CMD", &[windir]), Some((r"C:\Windows\System32\cmd.exe".into(), args(r"C:\My Tools\dev.CMD"))));
        assert_eq!(launch("env.bat", &[windir, ("PROCESSOR_ARCHITEW6432", "ARM64")]), Some((r"C:\Windows\Sysnative\cmd.exe".into(), args("env.bat"))));
        assert_eq!(launch(r"C:\Windows\System32\cmd.exe", &[windir]), None);
    }

    #[test]
    fn profiles_come_from_etc_shells_and_settings() {
        let dir = std::env::temp_dir().join(format!("code-gpui-profiles-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["bash", "zsh"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        let shells = format!("# comment\n{0}/bash\n{0}/zsh\n/missing/bash\n", dir.display());
        let configured = json!({ "zsh": { "path": "zsh", "args": ["-l"] }, "bash": null, "custom": { "path": ["/missing", format!("{}/bash", dir.display())] } });
        let profiles = detect(&configured, &shells, Some(&dir.display().to_string()));
        let names: Vec<_> = profiles.iter().map(|profile| (profile.name.as_str(), profile.auto_detected, profile.args.clone())).collect();
        assert_eq!(names, [("zsh", false, vec!["-l".to_owned()]), ("custom", false, vec![])]);

        assert_eq!(default_profile(&profiles, Some("custom"), "/bin/zsh").name, "custom");
        assert_eq!(default_profile(&profiles, None, "/bin/zsh").name, "zsh");
        let generated = default_profile(&profiles, None, "/opt/bin/bash");
        assert_eq!((generated.name.as_str(), generated.args.clone()), ("custom", vec![]));
        let generated = default_profile(&[], None, "/bin/bash");
        let login = if cfg!(target_os = "macos") { vec!["--login".to_owned()] } else { vec![] };
        assert_eq!((generated.name.as_str(), generated.args), ("Generated", login));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// terminalProfiles.test.ts `detectAvailableProfiles` on Windows: the newest PowerShell 7 first, Git Bash from
    /// Program Files, `${env:windir}` in a configured path, null removing a profile.
    #[cfg(windows)]
    #[test]
    fn windows_profiles_find_powershell_git_bash_and_cmd() {
        let root = std::env::temp_dir().join(format!("code-gpui-windows-profiles-{}", std::process::id()));
        let program_files = root.join("Program Files");
        let files = ["Windows\\System32\\cmd.exe", "Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe", "Program Files\\PowerShell\\6\\pwsh.exe", "Program Files\\PowerShell\\7\\pwsh.exe", "Program Files\\Git\\bin\\bash.exe"];
        for file in files {
            std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            std::fs::write(root.join(file), "").unwrap();
        }
        let env = HashMap::from([("windir".to_owned(), root.join("Windows").display().to_string()), ("ProgramFiles".to_owned(), program_files.display().to_string())]);
        let configured = json!({ "Command Prompt": { "path": "${env:WINDIR}\\System32\\cmd.exe", "args": ["/k"] }, "Cygwin": null });
        let profiles = detect_windows(&configured, &env, &[]);
        let found: Vec<_> = profiles.iter().map(|profile| (profile.name.as_str(), profile.path.strip_prefix(&root).unwrap().display().to_string(), profile.args.clone())).collect();
        assert_eq!(
            found,
            [
                ("PowerShell", "Program Files\\PowerShell\\7\\pwsh.exe".to_owned(), vec![]),
                ("Windows PowerShell", "Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe".to_owned(), vec![]),
                ("Git Bash", "Program Files\\Git\\bin\\bash.exe".to_owned(), vec!["--login".to_owned(), "-i".to_owned()]),
                ("Command Prompt", "Windows\\System32\\cmd.exe".to_owned(), vec!["/k".to_owned()]),
            ]
        );
        assert_eq!(system_shell(&env), profiles[0].path.display().to_string());
        assert_eq!(default_profile(&profiles, None, &system_shell(&env)).name, "PowerShell");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// `detectAvailableWindowsProfiles`: Cmder once its `vscode_init.cmd` exists under `CMDER_ROOT`, and a
    /// `<distro> (WSL)` profile per distro the settings do not name, launched with `wsl.exe -d`.
    #[cfg(windows)]
    #[test]
    fn windows_profiles_add_cmder_and_the_wsl_distros() {
        let root = std::env::temp_dir().join(format!("code-gpui-windows-wsl-profiles-{}", std::process::id()));
        let system32 = root.join("Windows\\System32");
        std::fs::create_dir_all(&system32).unwrap();
        std::fs::write(system32.join("cmd.exe"), "").unwrap();
        let cmder = root.join("cmder");
        let env = HashMap::from([("windir".to_owned(), root.join("Windows").display().to_string()), ("CMDER_ROOT".to_owned(), cmder.display().to_string())]);
        let names = |profiles: Vec<Profile>| profiles.into_iter().map(|profile| profile.name).collect::<Vec<_>>();
        assert_eq!(names(detect_windows(&json!({}), &env, &[])), ["Command Prompt"]);
        std::fs::create_dir_all(cmder.join("vendor\\bin")).unwrap();
        std::fs::write(cmder.join("vendor\\bin\\vscode_init.cmd"), "").unwrap();
        let distros = ["Ubuntu-24.04".to_owned(), "Debian".to_owned(), "Alpine".to_owned()];
        let profiles = detect_windows(&json!({ "Alpine (WSL)": null }), &env, &distros);
        let cmder_profile = profiles.iter().find(|profile| profile.name == "Cmder").unwrap();
        assert_eq!(cmder_profile.args, ["/K".to_owned(), cmder.join("vendor\\bin\\vscode_init.cmd").display().to_string()]);
        let wsl: Vec<_> = profiles.iter().filter(|profile| profile.path == system32.join("wsl.exe")).map(|profile| (profile.name.as_str(), profile.args.clone(), profile.icon.as_deref(), profile.auto_detected)).collect();
        assert_eq!(wsl, [("Ubuntu-24.04 (WSL)", vec!["-d".to_owned(), "Ubuntu-24.04".to_owned()], Some("terminal-ubuntu"), false), ("Debian (WSL)", vec!["-d".to_owned(), "Debian".to_owned()], Some("terminal-debian"), false)]);
        assert_eq!(default_profile(&profiles, Some("Debian (WSL)"), "powershell.exe").args, ["-d", "Debian"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// `getWslProfiles`: `wsl.exe -l -q` writes UTF-16LE lines; blank ones and Docker Desktop's distros are left out.
    #[test]
    fn wsl_distros_are_the_utf16_lines_without_docker_desktop() {
        let output: Vec<u8> = "Ubuntu\r\ndocker-desktop\r\n\r\nDebian\r\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(parse_wsl_distros(&output), ["Ubuntu", "Debian"]);
    }
}
