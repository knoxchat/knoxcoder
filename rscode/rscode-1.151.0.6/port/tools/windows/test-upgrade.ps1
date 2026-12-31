# Installs KnoxCoder 2.x and upgrades it with a setup of this app, the way 2.x's updater starts it: the user setup in the
# background while the app runs (first cancelled, then applied), the system setup silently. Then one entry in the installed
# programs, no file of Electron, and the user's data as it was. It changes the installed programs: for CI runners.
#   $env:DISPOSABLE = 1; port/tools/windows/test-upgrade.ps1 -Old <KnoxCoder-2.x setup.exe> -New <setup.exe of the same scope and arch>
param([Parameter(Mandatory)][string]$Old, [Parameter(Mandatory)][string]$New)
$ErrorActionPreference = 'Stop'
if ($env:DISPOSABLE -ne '1') { throw 'test-upgrade.ps1 installs programs: set DISPOSABLE=1 on a machine that may break' }
$Old = (Resolve-Path $Old).Path
$New = (Resolve-Path $New).Path
$scope = if ($New -like '*-user-setup.exe') { 'user' } elseif ($New -like '*-system-setup.exe') { 'system' } else { throw "No scope in the name $New" }
if ($Old -notlike "*-$scope-setup.exe") { throw "$Old is not a $scope setup" }
$app = if ($scope -eq 'user') { "$env:LOCALAPPDATA\Programs\KnoxCoder" } else { "$env:ProgramFiles\KnoxCoder" }
$product = { Get-Content "$app\resources\app\product.json" -Raw | ConvertFrom-Json }
$programs = {
    @(Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*', 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*', `
        'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*' -ErrorAction SilentlyContinue | Where-Object DisplayName -like 'KnoxCoder*')
}
if (& $programs) { throw 'KnoxCoder is installed already' }

function Start-Setup($file, $options) {
    # A cached handle: without it ExitCode stays empty after WaitForExit.
    $process = Start-Process $file -ArgumentList $options -PassThru
    $null = $process.Handle
    $process
}
function Wait-Setup($process, $what) {
    if (!$process.WaitForExit(600000)) { throw "$what did not end in 10 minutes" }
}

$setup = Start-Setup $Old ('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/MERGETASKS=!runcode')
Wait-Setup $setup 'the setup of 2.x'
if ($setup.ExitCode -or !(Test-Path "$app\chrome_100_percent.pak")) { throw "The setup of 2.x failed ($($setup.ExitCode))" }
$electronFiles = @(Get-ChildItem $app -File | Where-Object Name -notlike 'unins*' | ForEach-Object Name)
$oldVersion = @(& $programs)[0].DisplayVersion

$data = @{ "$env:APPDATA\KnoxCoder\User\settings.json" = '{ "editor.fontSize": 17 }'; "$env:USERPROFILE\.knoxcoder\test-upgrade" = 'mine'; "$app\notes of the user.txt" = 'mine' }
foreach ($file in $data.Keys) {
    New-Item -ItemType Directory -Force (Split-Path $file) | Out-Null
    [IO.File]::WriteAllText($file, $data[$file])
}

$temp = New-Item -ItemType Directory (Join-Path $env:TEMP "knoxcoder-upgrade-$(New-Guid)")
$tasks = '/mergetasks=!runcode,!desktopicon,!quicklaunchicon'
if ($scope -eq 'user') {
    foreach ($run in 'cancelled', 'applied') {
        $flag = "$temp\$run.flag"
        $cancel = "$temp\$run.cancel"
        [IO.File]::WriteAllText($flag, 'flag')
        # The mutex of a running app.
        $running = [Threading.Mutex]::new($true, 'knoxcoder')
        $setup = Start-Setup $New ('/verysilent', '/log', "/update=`"$flag`"", "/progress=`"$temp\progress`"", "/sessionend=`"$temp\sessionend`"", "/cancel=`"$cancel`"", '/nocloseapplications', $tasks)
        $ready = $null
        for ($i = 0; $i -lt 600 -and !$ready -and !$setup.HasExited; $i++) {
            Start-Sleep -Milliseconds 500
            $null = [Threading.Mutex]::TryOpenExisting('knoxcoder-ready', [ref]$ready)
        }
        if (!$ready) { throw "$run`: the setup never said that it is ready" }
        $ready.Dispose()
        Start-Sleep 3
        if (!(Test-Path "$app\chrome_100_percent.pak")) { throw "$run`: the setup changed the app while it runs" }
        if ($run -eq 'cancelled') {
            [IO.File]::WriteAllText($cancel, 'cancel')
            Wait-Setup $setup 'the cancelled setup'
            if (!(Test-Path "$app\chrome_100_percent.pak") -or @(& $programs)[0].DisplayVersion -ne $oldVersion) { throw 'the cancelled setup changed the app' }
        } else {
            Remove-Item $flag
        }
        $running.ReleaseMutex()
        $running.Dispose()
        Wait-Setup $setup "the $run setup"
    }
} else {
    $setup = Start-Setup $New ('/silent', '/log', $tasks)
    Wait-Setup $setup 'the setup'
}
if ($setup.ExitCode) { throw "The setup failed ($($setup.ExitCode))" }

$version = (& $product).knoxcoderVersion
$entries = @(& $programs)
if (!$version -or $entries.Count -ne 1 -or $entries[0].DisplayVersion -notlike "$version*") { throw "Expected one KnoxCoder $version in the installed programs: $($entries | Out-String)" }
if ((& $product).target -ne $scope) { throw 'product.json has another target' }
$shipped = 'KnoxCoder.exe', 'bun.exe', 'notes of the user.txt'
$left = @(Get-ChildItem $app -File | Where-Object { $_.Name -in $electronFiles -and $_.Name -notin $shipped } | ForEach-Object Name)
$left += @('locales', 'tools', 'policies' | Where-Object { Test-Path "$app\$_" })
if ($left) { throw "Files of 2.x are left: $($left -join ', ')" }
foreach ($file in $data.Keys) {
    if ([IO.File]::ReadAllText($file) -cne $data[$file]) { throw "$file changed" }
}
$menu = @(Get-ChildItem "$env:APPDATA\Microsoft\Windows\Start Menu\Programs", "$env:ProgramData\Microsoft\Windows\Start Menu\Programs" -Recurse -Filter 'KnoxCoder*.lnk')
if ($menu.Count -ne 1) { throw "Expected one shortcut in the start menu, not $($menu.Count)" }
$printed = & "$app\bin\knoxcoder.cmd" --version
if ($LASTEXITCODE -or !$printed) { throw 'knoxcoder --version failed' }

$uninstall = Start-Setup "$app\unins000.exe" ('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART')
Wait-Setup $uninstall 'the uninstall'
if ((& $programs) -or (Test-Path "$app\KnoxCoder.exe")) { throw 'The uninstall left the app' }
foreach ($target in 'User', 'Machine') {
    if ([Environment]::GetEnvironmentVariable('Path', $target) -like '*KnoxCoder\bin*') { throw "The uninstall left the PATH entry ($target)" }
}
Write-Host "test-upgrade: the $scope setup made $oldVersion into $version"
