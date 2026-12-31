# updateService.win32.ts on a CI runner: a build of a lower version, installed and reading a local feed that names the user
# setup in the target dir, checks, downloads, restarts to update and comes back as that setup's version.
# Needs the packages of package-windows and user-setup.
#   $env:DISPOSABLE = 1; port/tools/windows/test-update.ps1 [-Arch x64]
param([ValidateSet('x64', 'arm64')][string]$Arch = 'x64')
$ErrorActionPreference = 'Stop'
if ($env:DISPOSABLE -ne '1') { throw 'test-update.ps1 installs programs: set DISPOSABLE=1 on a machine that may break' }
$dir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'native/target' }
$temp = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { $env:TEMP }
$version = (Get-Content port/product.json | ConvertFrom-Json).knoxcoderVersion
$lowerVersion = '2.99.0'
$env:OUT = "$temp\update-base"; $env:KNOXCODER_VERSION = $lowerVersion; $env:UPDATE_URL = 'http://127.0.0.1:47321'
bun port/tools/windows/user-setup
if ($LASTEXITCODE) { throw 'the setup of the lower version failed' }
Remove-Item Env:OUT, Env:KNOXCODER_VERSION, Env:UPDATE_URL
$feed = "$temp\update-feed"
New-Item -ItemType Directory -Force "$feed\latest\download", "$feed\download\pre-release" | Out-Null
Copy-Item (Get-Item "$dir/KnoxCoder-*-win32-$Arch-user-setup.exe").FullName "$feed\setup.exe"
$entry = Get-Content "$dir/latest-win32-$Arch-user-prerelease.json" | ConvertFrom-Json
$entry.url = 'http://127.0.0.1:47321/setup.exe'
$entry | ConvertTo-Json | Set-Content "$feed\latest\download\latest-win32-$Arch-user.json"
$entry | ConvertTo-Json | Set-Content "$feed\download\pre-release\latest-win32-$Arch-user-prerelease.json"
$server = Start-Process bun -ArgumentList 'port/tools/release/update-feed', $feed, '47321' -PassThru -NoNewWindow
$lower = Get-Item "$temp\update-base\KnoxCoder-*-win32-$Arch-user-setup.exe"
$setup = Start-Process $lower.FullName -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/MERGETASKS=!runcode' -PassThru
if (-not $setup.WaitForExit(300000)) { throw 'the setup of the lower version did not finish in 5 minutes' }
$app = "$env:LOCALAPPDATA\Programs\KnoxCoder"
$installed = { try { (Get-Content "$app\resources\app\product.json" -Raw | ConvertFrom-Json).knoxcoderVersion } catch { $null } }
if ((& $installed) -ne $lowerVersion) { throw "installed version $(& $installed), not $lowerVersion" }
Write-Host "installed version $(& $installed), starting the update"
$tests = "$PWD\port\fixtures\extensions\update-tests"
$log = "$temp\update.log"
$run = Start-Process "$app\KnoxCoder.exe" -PassThru -RedirectStandardOutput $log -RedirectStandardError "$log.err" -ArgumentList `
    '--user-data-dir', "$temp\update-data", '--skip-welcome', "--extensionDevelopmentPath=`"$tests`"", "--extensionTestsPath=`"$tests\tests`""
$exited = $run.WaitForExit(300000)
Get-Content $log, "$log.err" | Select-String '\[update\]|error' | Select-Object -Last 40
# The setup's `runcode` task starts the new version once installed: its window is the update's end.
$relaunched = $null
for ($i = 0; $exited -and $i -lt 300 -and -not $relaunched; $i++) {
    Start-Sleep 1
    $relaunched = Get-Process KnoxCoder -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$app\*" }
}
Get-ChildItem $env:TEMP -Filter 'Setup Log*.txt' | Sort-Object LastWriteTime | Select-Object -Last 1 | Get-Content -Tail 15
Write-Host "relaunched: $($relaunched.Path), installed version $(& $installed)"
Get-Process | Where-Object { $_.Path -like "$app\*" } | Stop-Process -Force
Stop-Process $server
if (-not $exited) { throw 'the app did not restart to update in 5 minutes' }
if (-not $relaunched) { throw 'the setup did not start the new version in 5 minutes' }
if ((& $installed) -ne $version) { throw "the update left version $(& $installed), not $version" }
$uninstall = Start-Process "$app\unins000.exe" -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -PassThru
if (-not $uninstall.WaitForExit(300000)) { throw 'the uninstall did not finish in 5 minutes' }
Write-Host "test-update: $lowerVersion became $version"
