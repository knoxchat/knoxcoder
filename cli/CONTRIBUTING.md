# Setup

0. Clone, and then run `git submodule update --init --recursive`
1. Get the extensions: [rust-analyzer](https://marketplace.visualstudio.com/items?itemName=rust-lang.rust-analyzer) and [CodeLLDB](https://marketplace.visualstudio.com/items?itemName=vadimcn.vscode-lldb)
2. Ensure your workspace is set to the `launcher` folder being the root.

## Rust toolchain

Production CLI builds use the MSFT Rust toolchain `ms-prod-1.97`. Linux CLI checks and local OSS builds use upstream Rust `1.97.0`. To install the corresponding upstream toolchain locally without changing your default, select it explicitly when running Cargo from this directory:

```shell
rustup toolchain install 1.97.0 --profile minimal
cargo +1.97.0 build --release --locked
```

On Windows, follow the native dependency setup below before building. Keep the MSFT `channel` and upstream `rustupChannel` parameters in the POSIX and Windows Rust installer templates under `build/azure-pipelines` aligned with each other, and keep `rustupChannel` in sync with the Linux Rust test input in `.github/workflows/pr.yml`.

## Building the CLI on Windows

For the moment, we require OpenSSL on Windows, where it is not usually installed by default. To install it:

1. Follow steps 1 and 2 of [Set up vcpkg](https://learn.microsoft.com/en-us/vcpkg/get_started/get-started-msbuild?pivots=shell-powershell#1---set-up-vcpkg) to obtain the executable.
1. Add the location of the `vcpkg` directory to your system or user PATH.
1. Run`vcpkg install openssl:x64-windows-static-md` (after restarting your terminal for PATH changes to apply)
1. You should be able to then `cargo build` successfully

OpenSSL is needed for the key exchange we do when forwarding Basis tunnels. When all interested Basis clients support ED25519, we would be able to solely use libsodium. At the time of writing however, there is [no active development](https://chromestatus.com/feature/4913922408710144) on this in Chromium.

# Debug

1. You can use the Debug tasks already configured to run the launcher.

Use `code tunnel` to expose remote editor access. KnoxCoder does not include the
upstream Copilot / agent-host CLI (`code agent`, local supervisors, GitHub
environments, or sandbox CA commands).

## Tunnel request correlation

Management requests and relay WebSocket handshakes carry the
`X-Tunnels-VSCode-Session-Id`, `X-Tunnels-VSCode-Client-Operation-Id`, and
`X-Tunnels-VSCode-Client-Request-Id` headers. Each request has a fresh request ID.
VS Code passes its telemetry session and operation IDs through
`VSCODE_TUNNEL_SESSION_ID` and `VSCODE_TUNNEL_OPERATION_ID` when launching the CLI.
These IDs are preserved verbatim; telemetry session IDs are not necessarily UUIDs.
Standalone commands use a process-local session ID and a new operation ID for each
management client. Correlation IDs are sent in service headers, not written to CLI logs.
Local CLI status, login, and service-management invocations retain correlation IDs but
do not emit host-operation telemetry.
Attaching to an already-running tunnel does not replace that process's correlation IDs;
its service requests retain the IDs of the original host process.
