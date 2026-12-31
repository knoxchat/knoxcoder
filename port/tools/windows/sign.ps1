param([Parameter(Mandatory)][ValidateSet('app', 'setup')][string]$Stage)
$ErrorActionPreference = 'Stop'
if (!$env:CERTUM_EMAIL -or !$env:CERTUM_OTP) { throw 'Missing Certum environment secrets' }

$patterns = if ($Stage -eq 'app') { 'native/target/KnoxCoder-win32-x64/KnoxCoder.exe' }
            else { 'release/x64/KnoxCoder-*-win32-x64-user-setup.exe', 'release/x64/KnoxCoder-*-win32-x64-system-setup.exe' }
$files = @(foreach ($pattern in $patterns) {
    $match = @(Get-Item $pattern)
    if ($match.Count -ne 1) { throw "Expected one x64 artifact for $pattern" }
    $match[0].FullName
})

# Keep the cached signing session local to this step.
$env:XDG_RUNTIME_DIR = Join-Path $env:RUNNER_TEMP (New-Guid).ToString()
try {
    & ./signer/ssign.exe --name KnoxCoder @files
    if ($LASTEXITCODE -ne 0) { throw "Signing failed for $Stage" }
} finally {
    if (Test-Path $env:XDG_RUNTIME_DIR) { Remove-Item -Recurse -Force $env:XDG_RUNTIME_DIR }
}
# Verify both outputs independently; the signer uses one session for the setup batch.
foreach ($file in $files) {
    $signature = Get-AuthenticodeSignature -LiteralPath $file
    if ($signature.Status -ne 'Valid' -or !$signature.TimeStamperCertificate) {
        throw "Invalid or missing timestamped signature for $file ($($signature.Status))"
    }
    # SHA-256 of the public DER certificate. Update on renewal.
    if ($signature.SignerCertificate.GetCertHashString([System.Security.Cryptography.HashAlgorithmName]::SHA256) -ne '90D130BA4B51EDDE66FDDC971B92D3D2A5563585CFB5352F2849CAB868F3F5A1') {
        throw "Unexpected signing certificate for $file"
    }
}
