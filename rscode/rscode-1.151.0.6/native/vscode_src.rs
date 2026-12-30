// The VS Code tree the port reads (milestone 22): $VSCODE_SRC (relative to the repo root), else upstream/.
// Included by the build scripts of app, diff, exthost and files, which export it as env!("VSCODE_SRC");
// port/tools/lib/vscode-src.sh and port/tools/lib/vscode-src.ts resolve it the same way.
// Read at run time, not with env!: sccache serves one compiled build script to every checkout (Studio mirrors),
// and a baked-in path pointed all of them at the first checkout's upstream.
fn manifest_dir() -> std::path::PathBuf {
    std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR for build scripts").into()
}

fn emit_vscode_src() -> std::path::PathBuf {
    println!("cargo::rerun-if-env-changed=VSCODE_SRC");
    let repo = manifest_dir().join("../../..");
    let src = repo.join(std::env::var_os("VSCODE_SRC").unwrap_or_else(|| "upstream".into()));
    let src = src.canonicalize().unwrap_or_else(|error| panic!("VSCODE_SRC {}: {error} (README.md: clone VS Code into upstream/)", src.display()));
    // Windows canonicalizes to `\\?\C:\...`, where the `/` of include_str!(concat!(env!("VSCODE_SRC"), "/src/...")) is no separator.
    let src = match src.to_str().and_then(|path| path.strip_prefix(r"\\?\")) {
        Some(path) => std::path::PathBuf::from(path),
        None => src,
    };
    println!("cargo::rustc-env=VSCODE_SRC={}", src.display());
    src
}
