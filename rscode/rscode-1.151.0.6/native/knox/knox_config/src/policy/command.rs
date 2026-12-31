// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Finds destructive shell commands (`core/tools/commandGuard.ts`).
//!
//! A command line is split into simple commands (pipes, `&&`, `;`, newlines, `$(...)`, backticks, here-documents,
//! `sh -c '...'`), and each is tested without its environment prefixes and wrappers (`sudo`, `env`, `nohup`).
//!
//! K-091: encoded payloads for an interpreter (`python -c "exec(...)"`) and `make` recipes stay open on purpose.

use knox_util::js;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

type Env = HashMap<String, String>;

/// How much text variables may add to one command line. `B=$A$A; C=$B$B; ...` doubles with each word.
const MAX_EXPANSION: usize = 1 << 20;

/// How many command lines inside command lines (`find -exec`, `cmd /c`) are checked.
const MAX_NESTED: u32 = 64;

const TOO_COMPLEX: &str = "too deeply nested to check";

const WRAPPERS: &[&str] =
    &["sudo", "doas", "env", "command", "nohup", "time", "nice", "exec", "builtin", "timeout", "setsid", "stdbuf", "strace", "ionice", "chronic"];

/// Options of a wrapper that take the next word as their value.
fn wrapper_value_flags(wrapper: &str) -> &'static [&'static str] {
    match wrapper {
        "sudo" => &["-u", "-g", "-h", "-p", "-C", "-D", "-R", "-T", "-U", "-r", "-t"],
        "doas" => &["-u", "-C"],
        "nice" => &["-n"],
        "env" => &["-u", "-C", "-S"],
        "timeout" => &["-s", "-k", "--signal", "--kill-after"],
        "stdbuf" => &["-i", "-o", "-e"],
        "strace" => &["-e", "-o", "-p", "-S", "-u", "-I"],
        "ionice" => &["-n", "-c", "-p"],
        _ => &[],
    }
}

const XARGS_VALUE_FLAGS: &[&str] = &[
    "-n",
    "-P",
    "-I",
    "-i",
    "-L",
    "-s",
    "-E",
    "-a",
    "-d",
    "--max-args",
    "--max-procs",
    "--replace",
    "--max-lines",
    "--max-chars",
    "--eof",
    "--arg-file",
    "--delimiter",
];

const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh", "fish"];

const SCRIPT_INTERPRETERS: &[&str] = &["node", "nodejs", "perl", "ruby", "php", "deno", "bun", "pwsh", "powershell"];

/// Splits on control operators outside quotes.
fn split_top_level(input: &str) -> Vec<&str> {
    let bytes = input.as_bytes();
    let mut parts = Vec::new();
    let (mut start, mut at) = (0, 0);
    let mut quote = None;
    while let Some(&byte) = bytes.get(at) {
        match (quote, byte) {
            (Some(b'"') | None, b'\\') => at += 1,
            (Some(open), _) => {
                if byte == open {
                    quote = None;
                }
            }
            (None, b'\'' | b'"') => quote = Some(byte),
            // `>&2`, `2>&1` and `&>` are redirections.
            (None, b'&') if (at > 0 && bytes[at - 1] == b'>') || bytes.get(at + 1) == Some(&b'>') => {}
            (None, b';' | b'\n' | b'|' | b'&') => {
                parts.push(&input[start..at]);
                if matches!(byte, b'|' | b'&') && bytes.get(at + 1) == Some(&byte) {
                    at += 1;
                }
                start = at + 1;
            }
            _ => {}
        }
        at += 1;
    }
    parts.push(&input[start..]);
    parts.into_iter().map(js::trim).filter(|part| !part.is_empty()).collect()
}

/// `r"m"` as `rm`.
fn collapse_quotes(token: &str) -> String {
    if !token.contains(['"', '\'']) {
        return token.to_string();
    }
    let mut out = String::with_capacity(token.len());
    let mut rest = token;
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        match c {
            '"' | '\'' => {
                let Some(end) = after.find(c) else {
                    out.push_str(rest);
                    break;
                };
                out.push_str(&after[..end]);
                rest = &after[end + 1..];
            }
            '\\' => {
                let Some(escaped) = after.chars().next() else {
                    out.push(c);
                    break;
                };
                out.push(escaped);
                rest = &after[escaped.len_utf8()..];
            }
            _ => {
                out.push(c);
                rest = after;
            }
        }
    }
    out
}

fn tokenize(segment: &str) -> Vec<String> {
    let words = re!(r#""((?:\\.|[^"\\])*)"|'([^']*)'|(\S+)"#).captures_iter(segment);
    // Quoted words lost their quotes already. Quotes inside them stay, as in `sh -c '...'`.
    words.map(|word| word.get(3).map_or_else(|| word.get(1).or(word.get(2)).map_or("", |m| m.as_str()).to_string(), |m| collapse_quotes(m.as_str()))).collect()
}

/// What is in `$(...)` and backticks.
fn substitutions(input: &str) -> impl Iterator<Item = &str> {
    let inner = |pattern: &'static Regex| pattern.captures_iter(input).filter_map(|found| Some(found.get(1)?.as_str()));
    inner(re!(r"\$\(([^()]*)\)")).chain(inner(re!(r"`([^`]*)`")))
}

/// What is in here-documents, without the line of the delimiter.
fn heredocs(input: &str) -> Vec<&str> {
    let mut bodies = Vec::new();
    // Delimiters that do not come again: the rest is searched once for each.
    let mut open_ended = HashSet::new();
    let mut from = 0;
    while let Some(head) = re!(r#"<<-?\s*(?:'(\w+)'|"(\w+)"|(\w+))\r?\n"#).captures_at(input, from) {
        let (Some(whole), Some(delimiter)) = (head.get(0), head.iter().skip(1).flatten().next()) else { break };
        let delimiter = delimiter.as_str();
        let body = &input[whole.end()..];
        let end = if open_ended.contains(delimiter) {
            None
        } else {
            body.match_indices(delimiter).map(|(at, _)| at).find(|at| {
                let word_goes_on = body[at + delimiter.len()..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
                body[..*at].ends_with('\n') && !word_goes_on
            })
        };
        match end {
            Some(end) => {
                let text = &body[..end - 1];
                bodies.push(text.strip_suffix('\r').unwrap_or(text));
                from = whole.end() + end + delimiter.len();
            }
            None => {
                open_ended.insert(delimiter);
                from = whole.start() + 1;
            }
        }
    }
    bodies
}

fn unquote(token: &str) -> &str {
    let inside = |quote| token.strip_prefix(quote)?.strip_suffix(quote);
    inside('"').or_else(|| inside('\'')).unwrap_or(token)
}

/// Reads `A=1 export B=2` at the start of a segment into `env`; the rest.
fn consume_assignments<'a>(segment: &'a str, env: &mut Env, split: &mut Split) -> &'a str {
    let assignment = re!(r#"^(?:(?:export|declare|local)\s+)?([A-Za-z_][A-Za-z0-9_]*)=('(?:\\'|[^'])*'|"(?:\\"|[^"])*"|[^\s;|&]+)\s*"#);
    let mut rest = js::trim(segment);
    while let Some(found) = assignment.captures(rest) {
        let value = split.expand(unquote(&found[2]), env);
        env.insert(found[1].to_string(), value);
        rest = &rest[found[0].len()..];
    }
    rest
}

/// The length of the options at the start of `tokens`, with the values of those in `with_value`.
fn options_length(tokens: &[String], with_value: &[&str]) -> usize {
    let mut at = 0;
    while let Some(flag) = tokens.get(at).filter(|token| token.starts_with('-')) {
        at += 1;
        if with_value.contains(&flag.as_str()) && tokens.get(at).is_some_and(|value| !value.starts_with('-')) {
            at += 1;
        }
    }
    at
}

#[derive(Default)]
struct Split {
    commands: Vec<Vec<String>>,
    expanded: usize,
}

impl Split {
    fn of(command: &str) -> Self {
        let mut split = Self::default();
        split.add(command, 0, &Env::new());
        split
    }

    fn too_complex(&self) -> bool {
        self.expanded > MAX_EXPANSION
    }

    fn expand(&mut self, token: &str, env: &Env) -> String {
        let variable = re!(r"\$(?:\{([A-Za-z_][A-Za-z0-9_]*)\}|([A-Za-z_][A-Za-z0-9_]*))");
        let mut out = String::with_capacity(token.len());
        let mut copied = 0;
        for found in variable.captures_iter(token) {
            let (Some(whole), Some(name)) = (found.get(0), found.get(1).or(found.get(2))) else { continue };
            let Some(value) = env.get(name.as_str()) else { continue };
            self.expanded += value.len();
            if self.too_complex() {
                break;
            }
            out.push_str(&token[copied..whole.start()]);
            out.push_str(value);
            copied = whole.end();
        }
        out.push_str(&token[copied..]);
        out
    }

    fn add(&mut self, command: &str, depth: usize, inherited: &Env) {
        if depth > 4 || js::trim(command).is_empty() {
            return;
        }
        let mut env = inherited.clone();
        let mut segments = split_top_level(command);
        segments.extend(substitutions(command).flat_map(split_top_level));
        segments.extend(heredocs(command).into_iter().flat_map(split_top_level));
        for segment in segments {
            self.add_simple(without_group(segment), depth, &mut env);
        }
    }

    fn add_simple(&mut self, segment: &str, depth: usize, env: &mut Env) {
        let mut tokens = tokenize(consume_assignments(segment, env, self));
        for token in &mut tokens {
            *token = self.expand(token, env);
        }
        let mut start = 0;
        while let Some(first) = tokens.get(start) {
            if let Some(name) = re!(r"^([A-Za-z_][A-Za-z0-9_]*)=").captures(first).and_then(|found| found.get(1)) {
                env.insert(name.as_str().to_string(), unquote(&first[name.end() + 1..]).to_string());
                start += 1;
                continue;
            }
            let wrapper = base_name(first);
            if !WRAPPERS.contains(&wrapper) {
                break;
            }
            let after = start + 1;
            start = after + options_length(&tokens[after..], wrapper_value_flags(wrapper));
            // The duration in `timeout 10 cmd`.
            if wrapper == "timeout" && tokens.get(start).is_some_and(|token| !token.starts_with('-')) {
                start += 1;
            }
        }
        tokens.drain(..start);
        let Some(first) = tokens.first() else { return };
        let name = base_name(first);
        if SHELLS.contains(&name) {
            let script_after = |found: Option<usize>| tokens.get(found? + 1).filter(|script| !script.is_empty());
            let inline = script_after(tokens.iter().position(|token| re!(r"^-[a-z]*c[a-z]*$").is_match(token)));
            // `bash -s <<< 'script'`
            if let Some(script) = inline.or_else(|| script_after(tokens.iter().position(|token| token == "<<<"))) {
                return self.add(script, depth + 1, env);
            }
        }
        if name == "xargs" || name == "eval" {
            let with_value = if name == "xargs" { XARGS_VALUE_FLAGS } else { &[] };
            let rest = &tokens[1 + options_length(&tokens[1..], with_value)..];
            self.add(&rest.join(" "), depth + 1, env);
        }
        self.commands.push(tokens);
    }
}

/// `(ls)` and `{ ls }` as `ls`.
fn without_group(segment: &str) -> &str {
    let segment = match segment.trim_start_matches(['(', '{']) {
        opened if opened.len() < segment.len() => opened.trim_start_matches(js::is_space),
        _ => segment,
    };
    match segment.trim_end_matches([')', '}']) {
        closed if closed.len() < segment.len() => closed.trim_end_matches(js::is_space),
        _ => segment,
    }
}

/// The simple commands of a command line, each a list of words without environment prefixes and wrappers.
pub fn split_shell_commands(command: &str) -> Vec<Vec<String>> {
    Split::of(command).commands
}

pub(super) fn base_name(token: &str) -> &str {
    token.rsplit(['/', '\\']).next().unwrap_or(token)
}

/// The name of a command in lower case, without the extension of a Windows program.
fn program_name(token: &str) -> String {
    let name = base_name(token).to_lowercase();
    [".exe", ".cmd", ".bat", ".com"].iter().find_map(|extension| name.strip_suffix(extension)).unwrap_or(&name).to_string()
}

/// Why a command of `cmd` or PowerShell is destructive.
fn windows_danger(name: &str, args: &[String]) -> Option<String> {
    if matches!(name, "powershell" | "pwsh") && args.iter().any(|arg| re!(r"(?i)^-e(c|nc|ncodedcommand|ncodedcomma?n?d?)?$").is_match(arg)) {
        return Some("PowerShell -EncodedCommand hides what will run".into());
    }
    let lower: Vec<String> = args.iter().map(|arg| arg.to_lowercase()).collect();
    let flag = |letter: &str| lower.iter().any(|arg| arg.strip_prefix(['/', '-']) == Some(letter));
    // `-r` can only mean `-Recurse` for Remove-Item; `rm -r` is not Windows.
    let recurse = if matches!(name, "remove-item" | "ri") { re!(r"^-r(e(c(u(r(se?)?)?)?)?)?$") } else { re!(r"^-re(c(u(r(se?)?)?)?)?$") };
    let reason = match name {
        "del" | "erase" if flag("s") || (flag("q") && flag("f")) => "del removes files recursively or without confirmation",
        "rd" | "rmdir" if flag("s") => "rd /s removes a directory tree",
        "remove-item" | "ri" | "rm" | "del" | "erase" | "rmdir" | "rd" if lower.iter().any(|arg| recurse.is_match(arg)) => {
            "Remove-Item -Recurse deletes a directory tree"
        }
        "format" if lower.iter().any(|arg| re!(r"^[a-z]:$").is_match(arg)) => "format erases a disk volume",
        "diskpart" => return Some(format!("{name} can destroy disk data")),
        "cipher" if lower.iter().any(|arg| arg.starts_with("/w")) => return Some(format!("{name} can destroy disk data")),
        "reg" if lower.first().is_some_and(|arg| arg == "delete") => "reg delete removes registry keys",
        "clear-disk" | "format-volume" | "remove-partition" => return Some(format!("{name} destroys disk data")),
        _ => return None,
    };
    Some(reason.into())
}

/// The script of `cmd /c ...` or `powershell -Command ...`.
fn windows_shell_script(name: &str, args: &[String]) -> Option<String> {
    let runs_next: &[&str] = match name {
        "cmd" => &["/c", "/k"],
        "powershell" | "pwsh" => &["-command", "-c"],
        _ => return None,
    };
    let at = args.iter().position(|arg| runs_next.contains(&arg.to_lowercase().as_str()))?;
    Some(args[at + 1..].join(" ")).filter(|script| !script.is_empty())
}

/// `-xdf`: one dash and letters.
fn short_flags(arg: &str) -> Option<&str> {
    arg.strip_prefix('-').filter(|letters| !letters.is_empty() && letters.bytes().all(|byte| byte.is_ascii_alphabetic()))
}

fn has_short_flag(args: &[String], letter: char) -> bool {
    args.iter().any(|arg| short_flags(arg).is_some_and(|letters| letters.contains(letter)))
}

fn git_subcommand(args: &[String]) -> Option<(&str, &[String])> {
    let mut at = 0;
    loop {
        match args.get(at)?.as_str() {
            "-C" | "-c" | "--git-dir" | "--work-tree" => at += 2,
            arg if arg.starts_with('-') => at += 1,
            arg => return Some((arg, &args[at + 1..])),
        }
    }
}

/// Git settings that make git run any program.
static GIT_EXEC_CONFIG: LazyLock<Regex> = LazyLock::new(|| {
    js::regex(
        r"(?i)^(?:alias\.[^=]+=\s*!|core\.(?:sshcommand|fsmonitor|editor|hookspath|askpass|gitproxy)=|credential\.helper=|diff\.external=|protocol\.ext\.allow=|filter\.[^=]+\.(?:clean|smudge|process)=|merge\.[^=]+\.driver=)",
    )
});

fn git_danger(args: &[String]) -> Option<String> {
    let (sub, rest) = git_subcommand(args)?;
    let sets_program = args.iter().enumerate().any(|(at, arg)| {
        let config = match arg.as_str() {
            "-c" | "--config" => args.get(at + 1).map(String::as_str),
            // The second is the short form in one word, `-calias.x=!cmd`.
            _ => arg.strip_prefix("--config=").or_else(|| arg.strip_prefix("-c")),
        };
        config.is_some_and(|config| GIT_EXEC_CONFIG.is_match(config))
    });
    if sets_program {
        return Some("git -c sets a config key that runs an arbitrary program".into());
    }
    let has = |flag: &str| rest.iter().any(|arg| arg == flag);
    let first = rest.first().map(String::as_str);
    let forced_push = |arg: &String| {
        matches!(arg.as_str(), "--force" | "-f" | "--mirror" | "--delete" | "-d")
            || (arg.len() > 1 && (arg.starts_with(':') || (arg.starts_with('+') && !arg.starts_with("+refs/tags"))))
    };
    let reason = match sub {
        "push" if rest.iter().any(forced_push) || has_short_flag(rest, 'f') => "git push --force can overwrite remote history",
        "reset" if has("--hard") || has("--merge") => "git reset --hard discards uncommitted work",
        "checkout" if has("-f") || has("--force") => "git checkout --force discards uncommitted work",
        "branch" if has("-D") => "git branch -D deletes a branch without merge checks",
        "stash" if matches!(first, Some("clear" | "drop")) => "git stash clear/drop discards stashed work",
        "reflog" if first == Some("expire") => "git reflog expire removes recovery points",
        "gc" if rest.iter().any(|arg| arg.starts_with("--prune=now")) => "git gc --prune=now permanently removes unreachable objects",
        "filter-branch" | "filter-repo" => return Some(format!("git {sub} rewrites history")),
        "clean" if (has("--force") || has_short_flag(rest, 'f')) && !has("-n") && !has("--dry-run") => "git clean -f deletes untracked files",
        "checkout" if has("--") && rest.last().is_some_and(|arg| arg == ".") => "git checkout -- . discards uncommitted work",
        "restore" if has(".") || has(":/") => "git restore . discards uncommitted work",
        _ => return None,
    };
    Some(reason.into())
}

const FIND_REMOVES: &str = "find with -delete / -exec rm removes files in bulk";

fn find_danger(args: &[String], nested: &mut u32) -> Option<String> {
    if args.iter().any(|arg| arg == "-delete") {
        return Some(FIND_REMOVES.into());
    }
    let mut runs = args.iter().enumerate().filter(|(_, arg)| matches!(arg.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir"));
    runs.find_map(|(at, _)| {
        let inner: Vec<&str> = args[at + 1..].iter().map(String::as_str).take_while(|arg| !matches!(*arg, ";" | "\\;" | "+")).collect();
        if args.get(at + 1).is_some_and(|program| matches!(base_name(program), "rm" | "shred" | "unlink")) {
            return Some(FIND_REMOVES.into());
        }
        danger(&inner.join(" "), nested)
    })
}

fn is_raw_device(path: &str) -> bool {
    path.strip_prefix("/dev/")
        .is_some_and(|device| ["sd", "hd", "vd", "xvd", "nvme", "mmcblk", "disk", "rdisk", "mapper", "md"].iter().any(|name| device.starts_with(name)))
}

const INTERPRETERS: &str = r"(?:(?:ba|z|da|k|c|fi)?sh|python[0-9.]*|node|nodejs|perl|ruby|php|pwsh|powershell|deno|bun)";

/// Whole command lines that run what they download or decode.
static PIPED_INTO_SHELL: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
    let into_shell = format!(r"[^\n]*\|\s*(?:sudo\s+|env\s+)*(?:\S*\/)?{INTERPRETERS}\b");
    let download = "pipes a downloaded script into a shell";
    let decode = r"(?:base64\s+(?:-d|-D|--decode)|xxd\s+-r|openssl\s+(?:enc|base64)\b[^|\n]*-d|basenc\b[^|\n]*--decode)";
    vec![
        (js::regex(&format!(r"(?i)\b(curl|wget|fetch)\b{into_shell}")), download),
        (js::regex(r"(?i)\b(?:ba|z)?sh\s+<\(\s*(curl|wget)\b"), download),
        (js::regex(r#"(?i)\b(?:ba|z)?sh\s+-c\s+["']?\$\(\s*(curl|wget)\b"#), download),
        (js::regex(&format!(r"(?i)\b{decode}\b{into_shell}")), "pipes a decoded payload into a shell"),
    ]
});

/// Why the command is dangerous, or `None`. The plain `rm -rf`, `mkfs` and `dd` patterns are in [`super`].
pub fn dangerous_command(command: &str) -> Option<String> {
    danger(command, &mut 0)
}

fn danger(command: &str, nested: &mut u32) -> Option<String> {
    *nested += 1;
    if *nested > MAX_NESTED {
        return Some(TOO_COMPLEX.into());
    }
    let device = re!(r">\s*(\/dev\/[^\s;|&)]+)").captures_iter(command).map(|found| found[1].to_string()).find(|device| is_raw_device(device));
    if let Some(device) = device {
        return Some(format!("writes to raw device {device}"));
    }
    if let Some((_, reason)) = PIPED_INTO_SHELL.iter().find(|(pattern, _)| pattern.is_match(command)) {
        return Some((*reason).into());
    }
    let downloads = re!(r"(?i)\b(?:iwr|irm|invoke-webrequest|invoke-restmethod|downloadstring|downloadfile|curl|wget)\b");
    if re!(r"(?i)\b(?:iex|invoke-expression)\b").is_match(command) && downloads.is_match(command) {
        return Some("executes downloaded PowerShell code".into());
    }
    let split = Split::of(command);
    if split.too_complex() {
        return Some(TOO_COMPLEX.into());
    }
    split.commands.iter().find_map(|tokens| simple_command_danger(tokens, nested))
}

fn simple_command_danger(tokens: &[String], nested: &mut u32) -> Option<String> {
    let (first, args) = tokens.split_first()?;
    let program = program_name(first);
    if let Some(reason) = windows_danger(&program, args) {
        return Some(reason);
    }
    if let Some(reason) = windows_shell_script(&program, args).and_then(|script| danger(&script, nested)) {
        return Some(reason);
    }
    let has = |flag: &str| args.iter().any(|arg| arg == flag);
    match base_name(first) {
        "git" => git_danger(args),
        "rm" => {
            let recursive = has("--recursive") || has_short_flag(args, 'r') || has_short_flag(args, 'R');
            let force = has("--force") || has_short_flag(args, 'f');
            (recursive && force).then(|| "rm -r -f removes a directory tree without confirmation".into())
        }
        name @ ("chmod" | "chown" | "chgrp") => {
            (has("--recursive") || has_short_flag(args, 'R')).then(|| format!("{name} -R changes permissions or ownership recursively"))
        }
        "find" => find_danger(args, nested),
        name @ ("shred" | "wipefs" | "fdisk" | "parted") => Some(format!("{name} destroys data")),
        name @ ("truncate" | "tee" | "cp" | "mv" | "dd") => {
            args.iter().any(|arg| is_raw_device(arg.strip_prefix("of=").unwrap_or(arg))).then(|| format!("{name} writes to a raw device"))
        }
        _ => None,
    }
}

fn posix_base(path: &str) -> String {
    let path = path.replace('\\', "/");
    path.trim_end_matches('/').rsplit('/').next().unwrap_or_default().to_string()
}

fn normalize_written(path: &str) -> String {
    let path = path.replace('\\', "/");
    let path = re!(r"^file:\/\/\/([A-Za-z]:)").replace(&path, "$1");
    let path = re!(r"(?i)^file:\/\/").replace(&path, "");
    let path = js::decode_uri_component(&path).unwrap_or_else(|| path.into_owned());
    let path = re!(r"\/+").replace_all(&path, "/");
    path.strip_prefix("./").unwrap_or(&path).to_string()
}

fn matches_recent_write(arg: &str, recent_writes: &[String]) -> bool {
    let needle = normalize_written(arg);
    let base = posix_base(&needle);
    let ends_with_path = |long: &str, short: &str| long.strip_suffix(short).is_some_and(|folder| folder.ends_with('/'));
    !base.is_empty()
        && recent_writes.iter().any(|written| {
            let written = normalize_written(written);
            written == needle || ends_with_path(&written, &needle) || ends_with_path(&needle, &written) || posix_base(&written) == base
        })
}

/// `python evil.py` or `./pwn.sh` when one of the last writes was that path (`detectWrittenScriptExec`).
pub fn runs_written_script(command: &str, recent_writes: &[String]) -> Option<String> {
    if recent_writes.is_empty() {
        return None;
    }
    let reason = |path: &str| Some(format!("runs a script written earlier this turn ({})", posix_base(path)));
    split_shell_commands(command).iter().find_map(|tokens| {
        let (first, args) = tokens.split_first()?;
        if matches_recent_write(first, recent_writes) {
            return reason(first);
        }
        let program = program_name(first);
        if !SHELLS.contains(&program.as_str()) && !SCRIPT_INTERPRETERS.contains(&program.as_str()) && !re!(r"^python[0-9.]*$").is_match(&program) {
            return None;
        }
        // Inline code, or `node --check`, which runs nothing.
        if args.iter().any(|arg| matches!(arg.as_str(), "-c" | "-e" | "--command" | "--check")) {
            return None;
        }
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            if arg == "-m" {
                args.next();
            } else if !arg.starts_with('-') && matches_recent_write(arg, recent_writes) {
                return reason(arg);
            }
        }
        None
    })
}

/// Where output redirections and `tee` write.
pub fn write_targets(command: &str) -> Vec<String> {
    let redirections = re!(r#"(?:^|[^<>&\d])\d?>>?\s*("[^"]+"|'[^']+'|[^\s;|&)]+)"#).captures_iter(command);
    let mut targets: Vec<String> = redirections
        .map(|found| {
            let target = found.get(1).map_or("", |target| target.as_str());
            let target = target.strip_prefix(['"', '\'']).unwrap_or(target);
            target.strip_suffix(['"', '\'']).unwrap_or(target).to_string()
        })
        .collect();
    for tokens in split_shell_commands(command) {
        if tokens.first().is_some_and(|first| base_name(first) == "tee") {
            targets.extend(tokens.into_iter().skip(1).filter(|token| !token.starts_with('-')));
        }
    }
    targets.retain(|target| !matches!(target.as_str(), "" | "/dev/null" | "/dev/stdout" | "/dev/stderr" | "/dev/tty"));
    targets
}
