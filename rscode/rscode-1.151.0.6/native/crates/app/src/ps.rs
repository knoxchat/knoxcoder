//! base/node/ps.ts `listProcesses` on macOS: `ps -ax -o pid=,ppid=,pcpu=,pmem=,command=` turned into the process
//! tree under a root pid, each process named as `findName` names it. The process explorer (processExplorerControl.ts)
//! draws this tree.

#[cfg(unix)]
use std::process::Command;

/// `ProcessItem`: CPU load in percent, memory in bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct ProcessItem {
    pub name: String,
    pub cmd: String,
    pub pid: u32,
    pub ppid: u32,
    pub load: f64,
    pub mem: f64,
    pub children: Vec<ProcessItem>,
}

/// Runs `ps` (with the `LC_NUMERIC` ps.ts sets, so `.` separates decimals) and returns the tree under `root_pid`.
#[cfg(unix)]
pub fn list_processes(root_pid: u32, total_memory: f64) -> Result<ProcessItem, String> {
    let output = Command::new("/bin/ps").args(["-ax", "-o", "pid=,ppid=,pcpu=,pmem=,command="]).env("LC_NUMERIC", "en_US.UTF-8").output().map_err(|error| error.to_string())?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    // ps.ts ignores this one (microsoft/vscode#98590).
    if !output.status.success() || !stderr.is_empty() && !stderr.contains("screen size is bogus") {
        return Err(stderr.into_owned());
    }
    process_tree(&String::from_utf8_lossy(&output.stdout), root_pid, total_memory).ok_or_else(|| format!("Root process {root_pid} not found"))
}

/// ps.ts on Windows (@vscode/windows-process-tree): the tree under `root_pid` from a process snapshot, then each
/// process's command line (its `\\?\` prefix cut, `cleanUNCPrefix`), working set in bytes and CPU load since the
/// last call (`getProcessCpuUsage`), 0 on the first.
#[cfg(windows)]
pub fn list_processes(root_pid: u32, _total_memory: f64) -> Result<ProcessItem, String> {
    let mut items: Vec<ProcessItem> = windows::snapshot()?
        .into_iter()
        .map(|(pid, ppid, name)| ProcessItem { name: find_name(&name), cmd: name, pid, ppid, load: 0., mem: 0., children: Vec::new() })
        .collect();
    let root = items.iter().position(|item| item.pid == root_pid).ok_or_else(|| format!("Root process {root_pid} not found"))?;
    let root = items.swap_remove(root);
    let mut tree = attach_children(root, &mut items);
    let mut samples = windows::CPU_SAMPLES.lock().unwrap();
    let system_time = windows::system_time();
    let mut process_times = std::collections::HashMap::new();
    fill_details(&mut tree, system_time.saturating_sub(samples.0), &samples.1, &mut process_times);
    *samples = (system_time, process_times);
    Ok(tree)
}

#[cfg(windows)]
fn fill_details(item: &mut ProcessItem, system_delta: u64, previous: &std::collections::HashMap<u32, u64>, times: &mut std::collections::HashMap<u32, u64>) {
    if let Some(details) = windows::details(item.pid) {
        if !details.command_line.is_empty() {
            item.cmd = clean_unc_prefix(&details.command_line);
            item.name = find_name(&item.cmd);
        }
        item.mem = details.working_set as f64;
        if let Some(before) = previous.get(&item.pid)
            && system_delta > 0
        {
            item.load = details.cpu_time.saturating_sub(*before) as f64 / system_delta as f64 * 100.;
        }
        times.insert(item.pid, details.cpu_time);
    }
    for child in &mut item.children {
        fill_details(child, system_delta, previous, times);
    }
}

/// ps.ts `cleanUNCPrefix`.
#[cfg(any(windows, test))]
fn clean_unc_prefix(value: &str) -> String {
    for prefix in [r"\\?\", r"\??\"] {
        if let Some(rest) = value.strip_prefix(prefix) {
            return rest.to_owned();
        }
        if let Some(rest) = value.strip_prefix('"').and_then(|value| value.strip_prefix(prefix)) {
            return format!("\"{rest}");
        }
    }
    value.to_owned()
}

/// The pids whose parent is `pid`.
#[cfg(windows)]
pub fn child_pids(pid: u32) -> Option<Vec<u32>> {
    let processes = windows::snapshot().ok()?;
    Some(processes.into_iter().filter(|(_, ppid, _)| *ppid == pid).map(|(child, _, _)| child).collect())
}

#[cfg(windows)]
pub use windows::kill;

/// windowsShellHelper.ts `getShellName`: the innermost shell under `root_pid`, or the first process in it that is
/// not a shell; none when the root is gone.
#[cfg(windows)]
pub fn shell_name(root_pid: u32) -> Option<String> {
    let processes = windows::snapshot().ok()?;
    let mut node = processes.iter().find(|(pid, _, _)| *pid == root_pid)?;
    let children = |pid: u32| processes.iter().filter(move |(_, ppid, _)| *ppid == pid);
    loop {
        let (pid, _, name) = node;
        if name == "node.exe"
            && let Some(executable) = windows::details(*pid).and_then(|details| node_agent_cli(&details.command_line))
        {
            return Some(executable.to_owned());
        }
        if !is_shell_executable(name) || children(*pid).next().is_none() {
            return Some(name.clone());
        }
        // A child whose own first child is conhost.exe is a console host's, passed over.
        let favourite = children(*pid).find(|(child, _, _)| children(*child).next().is_none_or(|(_, _, grandchild)| grandchild != "conhost.exe"));
        match favourite {
            Some(child) => node = child,
            None => return Some(name.clone()),
        }
    }
}

/// `SHELL_EXECUTABLES`; a python matching `SHELL_EXECUTABLE_REGEXES` is not in it, so it is a program here too.
#[cfg(windows)]
fn is_shell_executable(name: &str) -> bool {
    const SHELLS: [&str; 16] = [
        "cmd.exe", "powershell.exe", "pwsh.exe", "bash.exe", "git-cmd.exe", "wsl.exe", "ubuntu.exe", "ubuntu1804.exe", "kali.exe", "debian.exe", "opensuse-42.exe",
        "sles-12.exe", "julia.exe", "nu.exe", "node.exe", "xonsh.exe",
    ];
    SHELLS.contains(&name)
}

/// `NODE_AGENT_CLI_PATTERNS`: an npm-installed agent CLI is a `node.exe` whose command line holds its package folder.
#[cfg(any(windows, test))]
fn node_agent_cli(command_line: &str) -> Option<&'static str> {
    let command_line = command_line.to_lowercase().replace('/', "\\");
    let agents = [("\\claude-code\\", "claude.exe"), ("\\codex\\", "codex.exe"), ("\\command-code\\", "commandcode.exe"), ("\\copilot\\", "copilot.exe"), ("\\gemini-cli\\", "gemini.exe")];
    agents.into_iter().find(|(folder, _)| command_line.contains(folder)).map(|(_, executable)| executable)
}

#[cfg(windows)]
mod windows {
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};

    use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation};
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE, UNICODE_STRING};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::{GetProcessTimes, GetSystemTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, TerminateProcess};

    /// The system's busy time and each listed process's CPU time at the last `list_processes`, in 100 ns units.
    pub static CPU_SAMPLES: LazyLock<Mutex<(u64, HashMap<u32, u64>)>> = LazyLock::new(Mutex::default);

    pub struct Details {
        pub command_line: String,
        pub working_set: usize,
        pub cpu_time: u64,
    }

    fn ticks(time: FILETIME) -> u64 {
        u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime)
    }

    /// Kernel and user time of every CPU, idle included, as `GetSystemTimes` counts it.
    pub fn system_time() -> u64 {
        let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
        // SAFETY: three FILETIMEs alive for the call.
        if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
            return 0;
        }
        ticks(kernel) + ticks(user)
    }

    /// The command line, working set and CPU time of `pid`; none for a process this user cannot open.
    pub fn details(pid: u32) -> Option<Details> {
        // SAFETY: the handle is closed once below; every buffer is alive and of the size passed for its call.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return None;
            }
            let mut length = 0u32;
            NtQueryInformationProcess(process, ProcessCommandLineInformation, std::ptr::null_mut(), 0, &mut length);
            // u64 words keep the UNICODE_STRING at the start aligned.
            let mut buffer = vec![0u64; (length as usize).div_ceil(8)];
            let command_line = match NtQueryInformationProcess(process, ProcessCommandLineInformation, buffer.as_mut_ptr().cast(), length, &mut length) {
                0 if length as usize >= size_of::<UNICODE_STRING>() => {
                    let text = &*buffer.as_ptr().cast::<UNICODE_STRING>();
                    String::from_utf16_lossy(std::slice::from_raw_parts(text.Buffer, usize::from(text.Length) / 2))
                }
                _ => String::new(),
            };
            let mut memory: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            memory.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            let working_set = if GetProcessMemoryInfo(process, &mut memory, memory.cb) != 0 { memory.WorkingSetSize } else { 0 };
            let (mut creation, mut exit, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
            let cpu_time = if GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user) != 0 { ticks(kernel) + ticks(user) } else { 0 };
            CloseHandle(process);
            Some(Details { command_line, working_set, cpu_time })
        }
    }

    /// Every process as (pid, parent pid, executable name).
    pub fn snapshot() -> Result<Vec<(u32, u32, String)>, String> {
        // SAFETY: a snapshot of all processes, closed below.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let mut processes = Vec::new();
        let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        // SAFETY: `entry` has its size set, as Process32FirstW requires.
        let mut more = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
        while more {
            let length = entry.szExeFile.iter().position(|unit| *unit == 0).unwrap_or(entry.szExeFile.len());
            processes.push((entry.th32ProcessID, entry.th32ParentProcessID, String::from_utf16_lossy(&entry.szExeFile[..length])));
            // SAFETY: as above.
            more = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
        }
        // SAFETY: the snapshot handle is closed once.
        unsafe { CloseHandle(snapshot) };
        Ok(processes)
    }

    /// Node's `process.kill(pid, signal)` on Windows: TerminateProcess, whatever the signal.
    pub fn kill(pid: u32) -> std::io::Result<()> {
        // SAFETY: the handle OpenProcess returns is closed once.
        unsafe {
            let process = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if process.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let terminated = TerminateProcess(process, 1) != 0;
            let error = std::io::Error::last_os_error();
            CloseHandle(process);
            if terminated { Ok(()) } else { Err(error) }
        }
    }
}

/// `parsePsOutput` with `addToTree`: a process joins the tree when it is the root or its parent already joined, as
/// ps lists parents before children; children are sorted by pid.
#[cfg(any(unix, test))]
pub fn process_tree(stdout: &str, root_pid: u32, total_memory: f64) -> Option<ProcessItem> {
    let mut items: Vec<ProcessItem> = Vec::new();
    for line in stdout.lines() {
        let mut fields = line.split_whitespace();
        let (Some(pid), Some(ppid), Some(load), Some(mem)) = (fields.next(), fields.next(), fields.next(), fields.next()) else { continue };
        let (Ok(pid), Ok(ppid), Ok(load), Ok(mem)) = (pid.parse::<u32>(), ppid.parse::<u32>(), load.parse::<f64>(), mem.parse::<f64>()) else { continue };
        let cmd = fields.collect::<Vec<_>>().join(" ");
        if cmd.is_empty() || pid != root_pid && !items.iter().any(|item| item.pid == ppid) {
            continue;
        }
        items.push(ProcessItem { name: find_name(&cmd), cmd, pid, ppid, load, mem: total_memory * (mem / 100.), children: Vec::new() });
    }
    let root = items.iter().position(|item| item.pid == root_pid)?;
    let root = items.swap_remove(root);
    Some(attach_children(root, &mut items))
}

fn attach_children(mut parent: ProcessItem, rest: &mut Vec<ProcessItem>) -> ProcessItem {
    let mut children = Vec::new();
    let mut index = 0;
    while index < rest.len() {
        if rest[index].ppid == parent.pid {
            children.push(rest.remove(index));
        } else {
            index += 1;
        }
    }
    children.sort_by_key(|child| child.pid);
    parent.children = children.into_iter().map(|child| attach_children(child, rest)).collect();
    parent
}

/// ps.ts `findName`: the Electron `--type=` of a process, the `.js` files of a non-node command, else the command.
pub fn find_name(cmd: &str) -> String {
    if cmd.contains("--crashes-directory") {
        return "electron-crash-reporter".into();
    }
    if let Some(kind) = cmd.split_whitespace().find_map(|arg| arg.strip_prefix("--type=")).map(|kind| kind.split(|char: char| !(char.is_ascii_alphabetic() || char == '-')).next().unwrap_or_default()).filter(|kind| !kind.is_empty()) {
        return match kind {
            "renderer" => "window".into(),
            "utility" if cmd.to_lowercase().contains("--utility-sub-type=network") => "utility-network-service".into(),
            "utility" => "utility-process".into(),
            "extensionHost" => "extension-host".into(),
            kind => kind.into(),
        };
    }
    if !cmd.contains("node ") && !cmd.contains("node.exe") {
        // JS_FILENAME_PATTERN: /[a-zA-Z-]+\.js\b/g
        let scripts: Vec<&str> = cmd.split(|char: char| !(char.is_ascii_alphabetic() || char == '-' || char == '.')).filter(|word| word.len() > 3 && word.ends_with(".js") && word[..word.len() - 3].chars().all(|char| char.is_ascii_alphabetic() || char == '-')).collect();
        if !scripts.is_empty() {
            return format!("electron-nodejs ({})", scripts.join(" "));
        }
    }
    cmd.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// windowsShellHelper.ts `NODE_AGENT_CLI_PATTERNS`: the package folder in node's command line, either separator.
    #[test]
    fn a_node_agent_cli_is_named_by_its_package_folder() {
        assert_eq!(node_agent_cli(r#""C:\Program Files\nodejs\node.exe" C:\Users\a\AppData\Roaming\npm\node_modules\@anthropic-ai\claude-code\cli.js"#), Some("claude.exe"));
        assert_eq!(node_agent_cli("node /usr/lib/node_modules/@google/gemini-cli/dist/index.js"), Some("gemini.exe"));
        assert_eq!(node_agent_cli(r"node C:\work\server.js"), None);
    }

    #[test]
    fn the_tree_keeps_the_descendants_of_the_root_sorted_by_pid() {
        let stdout = "  1     0   0.0  0.1 /sbin/launchd\n 100     1  12.5  1.0 /Applications/RSCode.app/Contents/MacOS/rscode\n 300   100   3.0  0.5 bun out-exthost/bootstrap-exthost.js --type=extensionHost\n 200   100   0.0  0.2 /bin/zsh -l\n 400   300   0.0  0.1 node /x/server.js\n 500     1   0.0  0.1 /usr/bin/other\n";
        let root = process_tree(stdout, 100, 1000.).unwrap();
        assert_eq!((root.pid, root.load, root.mem), (100, 12.5, 10.));
        let children: Vec<(u32, &str)> = root.children.iter().map(|child| (child.pid, child.name.as_str())).collect();
        assert_eq!(children, [(200, "/bin/zsh -l"), (300, "extension-host")]);
        assert_eq!(root.children[1].children[0].name, "node /x/server.js");
        assert!(process_tree(stdout, 9, 1000.).is_none());
    }

    #[test]
    fn ps_finds_this_process() {
        let root = list_processes(std::process::id(), 1000.).unwrap();
        assert!(root.cmd.contains("knoxcoder"), "{}", root.cmd);
        #[cfg(windows)]
        assert!(root.mem > 0., "the working set");
    }

    #[test]
    fn unc_prefixes_leave_the_command_line() {
        assert_eq!(clean_unc_prefix(r"\\?\C:\app\rscode.exe --x"), r"C:\app\rscode.exe --x");
        assert_eq!(clean_unc_prefix(r#""\??\C:\a b\x.exe" --y"#), r#""C:\a b\x.exe" --y"#);
        assert_eq!(clean_unc_prefix(r"C:\x.exe"), r"C:\x.exe");
    }

    #[test]
    fn names_follow_find_name() {
        assert_eq!(find_name("Code Helper --type=renderer --foo"), "window");
        assert_eq!(find_name("Code Helper --type=utility --utility-sub-type=network.mojom.NetworkService"), "utility-network-service");
        assert_eq!(find_name("Code Helper --type=gpu-process"), "gpu-process");
        assert_eq!(find_name("electron out/cli.js --x watcher.js"), "electron-nodejs (cli.js watcher.js)");
        assert_eq!(find_name("node server.js"), "node server.js");
    }
}
