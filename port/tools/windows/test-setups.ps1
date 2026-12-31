# Installs and removes the user and the system setup side by side: neither takes over the other's folder, PATH or registration.
# It changes the installed programs of the machine: for CI runners.
#   $env:DISPOSABLE = 1; port/tools/windows/test-setups.ps1 [-Arch x64] [-Dir <folder of the setups, default the target dir>]
param([ValidateSet('x64', 'arm64')][string]$Arch = 'x64', [string]$Dir = $(if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'native/target' }))
$ErrorActionPreference = 'Stop'
if ($env:DISPOSABLE -ne '1') { throw 'test-setups.ps1 installs programs: set DISPOSABLE=1 on a machine that may break' }

$flags = '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/MERGETASKS=!runcode'
$user = "$env:LOCALAPPDATA\Programs\KnoxCoder"
$system = "$env:ProgramFiles\KnoxCoder"
$appKey = 'Software\Microsoft\Windows\CurrentVersion\App Paths\knoxcoder.exe'
$urlKey = 'Software\Classes\knoxcoder\shell\open\command'
$machineEnv = Get-Item 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment'
$machinePath = { $machineEnv.GetValue('Path', $null, 'DoNotExpandEnvironmentNames') }
$type = $machineEnv.GetValueKind('Path')
$before = & $machinePath
function Install-Setup($scope, $directory = '') {
    $setup = Get-Item "$Dir/KnoxCoder-*-win32-$Arch-$scope-setup.exe"
    $options = if ($directory) { $flags + ('/DIR="{0}"' -f $directory) } else { $flags }
    (Start-Process $setup.FullName -ArgumentList $options -PassThru -Wait).ExitCode
}
function Remove-Setup($directory) {
    if ((Start-Process "$directory\unins000.exe" -ArgumentList $flags[0..2] -PassThru -Wait).ExitCode -or
        (Test-Path "$directory\KnoxCoder.exe")) { throw "Uninstall failed in $directory" }
}
# Inno's exit code 7 means PrepareToInstall rejected the destination, before copying files.
if (Install-Setup user) { throw 'User setup failed' }
if ((Install-Setup system $user) -ne 7) { throw 'System setup did not reject the user installation folder' }
if (Install-Setup system) { throw 'System setup failed' }
$installed = & $machinePath
if ((Get-Item "HKLM:\$appKey").GetValue('') -ne "$system\KnoxCoder.exe" -or
    (Get-Item "HKLM:\$urlKey").GetValue('') -ne "`"$system\KnoxCoder.exe`" --open-url `"%1`"" -or
    ($installed -split ';') -notcontains "$system\bin" -or
    $machineEnv.GetValueKind('Path') -ne $type) { throw 'Missing system registration or PATH type changed' }
Remove-Setup $user
if ((Install-Setup user $system) -ne 7 -or (& $machinePath) -cne $installed) { throw 'User setup touched the system installation' }
if (Install-Setup user) { throw 'User setup failed beside the system setup' }
Remove-Setup $system
if ((& $machinePath) -cne $before -or $machineEnv.GetValueKind('Path') -ne $type -or (Test-Path "HKLM:\$appKey") -or (Test-Path "HKLM:\$urlKey") -or
    (Get-Item "HKCU:\$appKey").GetValue('') -ne "$user\KnoxCoder.exe") { throw 'System uninstall changed the original PATH or user registration' }
if ((Get-Item 'HKCU:\Software\Classes\KnoxCoder.ts\DefaultIcon').GetValue('') -ne "$user\resources\app\resources\win32\typescript.ico" -or
    !(Test-Path "$user\resources\app\resources\win32\typescript.ico")) { throw 'No file association' }
$env:Path = [Environment]::GetEnvironmentVariable('Path', 'User') + ';' + [Environment]::GetEnvironmentVariable('Path', 'Machine')
$version = knoxcoder --version
if ($LASTEXITCODE -ne 0 -or -not $version) { throw 'knoxcoder --version failed' }
Remove-Setup $user
if ([Environment]::GetEnvironmentVariable('Path', 'User') -like '*KnoxCoder\bin*') { throw 'the uninstall left the user PATH entry' }
if (Test-Path "HKCU:\$urlKey") { throw 'the uninstall left the knoxcoder:// registration' }
Write-Host "test-setups: ok, $($version | Select-Object -First 1)"
