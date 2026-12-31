# The Store signs each MSIX and owns updates. Work on a copy of the stable portable release.
param(
    [Parameter(Mandatory)][ValidateSet('x64','arm64')][string]$Arch,
    [Parameter(Mandatory)][version]$Version
)
$ErrorActionPreference = 'Stop'
foreach ($name in 'STORE_IDENTITY_NAME','STORE_PUBLISHER','STORE_PUBLISHER_DISPLAY_NAME') {
    if ([string]::IsNullOrWhiteSpace([Environment]::GetEnvironmentVariable($name))) { throw "Missing $name from Partner Center" }
}
# The Store reserves the fourth number, which KnoxCoder's versions do not have.
if ($Version.Build -lt 0 -or $Version.Revision -ge 0) { throw "Expected a version of three numbers, not $Version" }
$storeVersion = [version]::new($Version.Major, $Version.Minor, $Version.Build, 0)
$makeappx = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\makeappx.exe" |
    Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1
if (!$makeappx) { throw 'Windows SDK MakeAppx missing' }
$dir = Join-Path $env:RUNNER_TEMP "store-$Arch"
7z x app.zip "-o$dir" -bso0
if ($LASTEXITCODE) { throw 'Extraction failed' }
$productPath = "$dir/resources/app/product.json"
$product = Get-Content -Raw $productPath | ConvertFrom-Json -AsHashtable
if ($product.quality -ne 'stable' -or $product.knoxcoderVersion -ne "$Version" -or $product.target) {
    throw 'Unexpected portable product metadata'
}
$product.Remove('updateUrl')
$product | ConvertTo-Json -Depth 100 | Set-Content -Encoding utf8NoBOM $productPath
Add-Type -AssemblyName System.Drawing
New-Item -ItemType Directory "$dir/StoreAssets" | Out-Null
$icon = [Drawing.Image]::FromFile((Resolve-Path port/AppIcon.png).Path)
try {
    foreach ($size in 44,50,150) {
        $bitmap = [Drawing.Bitmap]::new($icon, $size, $size)
        try { $bitmap.Save("$dir/StoreAssets/logo$size.png", [Drawing.Imaging.ImageFormat]::Png) }
        finally { $bitmap.Dispose() }
    }
} finally { $icon.Dispose() }

[xml]$manifest = @"
<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"
 xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10"
 xmlns:uap5="http://schemas.microsoft.com/appx/manifest/uap/windows10/5"
 xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities"
 IgnorableNamespaces="uap uap5 rescap">
  <Identity Name="" Publisher="" Version="$storeVersion" ProcessorArchitecture="$Arch"/>
  <Properties>
    <DisplayName>KnoxCoder</DisplayName>
    <PublisherDisplayName/>
    <Logo>StoreAssets\logo50.png</Logo>
  </Properties>
  <Dependencies>
    <TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.17763.0" MaxVersionTested="10.0.26100.0"/>
  </Dependencies>
  <Resources><Resource Language="en-US"/></Resources>
  <Applications>
    <Application Id="KnoxCoder" Executable="KnoxCoder.exe" EntryPoint="Windows.FullTrustApplication">
      <uap:VisualElements DisplayName="KnoxCoder" Description="Code editor with the Knox coding agent" BackgroundColor="transparent"
        Square44x44Logo="StoreAssets\logo44.png" Square150x150Logo="StoreAssets\logo150.png"/>
      <Extensions>
        <uap5:Extension Category="windows.appExecutionAlias">
          <uap5:AppExecutionAlias><uap5:ExecutionAlias Alias="knoxcoder.exe"/></uap5:AppExecutionAlias>
        </uap5:Extension>
      </Extensions>
    </Application>
  </Applications>
  <Capabilities><rescap:Capability Name="runFullTrust"/></Capabilities>
</Package>
"@
$manifest.Package.Identity.SetAttribute('Name', $env:STORE_IDENTITY_NAME)
$manifest.Package.Identity.SetAttribute('Publisher', $env:STORE_PUBLISHER)
$manifest.Package.Properties.PublisherDisplayName = $env:STORE_PUBLISHER_DISPLAY_NAME
$manifest.Save("$dir/AppxManifest.xml")
$file = "KnoxCoder-$Version-$Arch.msix"
& $makeappx.FullName pack /d $dir /p $file /o
if ($LASTEXITCODE) { throw 'MakeAppx pack failed' }
$check = "$dir-check"
& $makeappx.FullName unpack /p $file /d $check /o
if ($LASTEXITCODE) { throw 'MakeAppx unpack failed' }
$packed = Get-Content -Raw "$check/resources/app/product.json" | ConvertFrom-Json -AsHashtable
if ($packed.updateUrl -or !(Test-Path "$check/KnoxCoder.exe") -or !(Test-Path "$check/bun.exe")) { throw 'Invalid Store payload' }
