; KnoxCoder's user and system installers, from upstream build/win32/code.iss.
; Built by port/tools/windows/user-setup for one packaged architecture.
;
; They replace an installed KnoxCoder 2.x (Electron): the same AppId, folder, shortcuts and registry names, so Windows
; keeps one entry. 2.x's updater also starts them, in one of two ways (its updateService.win32.ts):
; - system setup: /silent /mergetasks=runcode,... when the app quits;
; - user setup: /verysilent /update=<flag file> while the app still runs. The installer then says that it is ready
;   (mutex <AppMutex>-ready), waits until the app is gone and installs. If the flag file is still there, the user quit
;   without asking for the update, and the app is not started again.
#if InstallTarget == "system"
  #define PathFlags "; Flags: preservestringtype"
  #define EnvKey "System\CurrentControlSet\Control\Session Manager\Environment"
  #define OwnershipKey "Software\" + NameShort + "\SystemSetup"
#else
  #define PathFlags ""
  #define EnvKey "Environment"
#endif
; The names that upstream's file association entries use (user-setup writes them to AssociationsFile).
#define SoftwareClassesRootKey "HKA"
#define ExeBasename NameShort

[Setup]
AppId={#AppId}
AppName={#NameLong}
AppVerName={#NameVersion}
AppPublisher={#NameLong}
AppPublisherURL={#Homepage}
AppSupportURL={#Homepage}/issues
AppUpdatesURL={#Homepage}/releases
DefaultGroupName={#NameLong}
AllowNoIcons=yes
OutputDir={#OutputDir}
OutputBaseFilename={#OutputName}
Compression=lzma2
SolidCompression=yes
AppMutex={code:GetAppMutex}
SetupMutex={code:GetSetupMutex}
SetupIconFile={#RepoDir}\port\AppIcon.ico
UninstallDisplayIcon={app}\{#ExeBasename}.exe
ChangesEnvironment=true
ChangesAssociations=true
MinVersion=10.0
SourceDir={#SourceDir}
AppVersion={#Version}
VersionInfoVersion={#RawVersion}
ShowLanguageDialog=auto
ArchitecturesAllowed={#Arch == "arm64" ? "arm64" : "x64compatible and not arm64"}
ArchitecturesInstallIn64BitMode={#Arch == "arm64" ? "arm64" : "x64compatible"}
WizardStyle=modern
WizardImageFile="{#Art}\inno-big-100.bmp,{#Art}\inno-big-125.bmp,{#Art}\inno-big-150.bmp,{#Art}\inno-big-175.bmp,{#Art}\inno-big-200.bmp,{#Art}\inno-big-225.bmp,{#Art}\inno-big-250.bmp"
WizardSmallImageFile="{#Art}\inno-small-100.bmp,{#Art}\inno-small-125.bmp,{#Art}\inno-small-150.bmp,{#Art}\inno-small-175.bmp,{#Art}\inno-small-200.bmp,{#Art}\inno-small-225.bmp,{#Art}\inno-small-250.bmp"
DisableWelcomePage=no
CloseApplications=force
DefaultDirName={autopf}\{#DirName}
PrivilegesRequired={#InstallTarget == "system" ? "admin" : "lowest"}
LicenseFile={#LicensePath}

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl,{#Upstream}\build\win32\i18n\messages.en.isl"
Name: "german"; MessagesFile: "compiler:Languages\German.isl,{#Upstream}\build\win32\i18n\messages.de.isl"
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl,{#Upstream}\build\win32\i18n\messages.es.isl"
Name: "french"; MessagesFile: "compiler:Languages\French.isl,{#Upstream}\build\win32\i18n\messages.fr.isl"
Name: "italian"; MessagesFile: "compiler:Languages\Italian.isl,{#Upstream}\build\win32\i18n\messages.it.isl"
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl,{#Upstream}\build\win32\i18n\messages.ja.isl"
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl,{#Upstream}\build\win32\i18n\messages.ru.isl"
Name: "korean"; MessagesFile: "{#Upstream}\build\win32\i18n\Default.ko.isl,{#Upstream}\build\win32\i18n\messages.ko.isl"
Name: "simplifiedChinese"; MessagesFile: "{#Upstream}\build\win32\i18n\Default.zh-cn.isl,{#Upstream}\build\win32\i18n\messages.zh-cn.isl"
Name: "traditionalChinese"; MessagesFile: "{#Upstream}\build\win32\i18n\Default.zh-tw.isl,{#Upstream}\build\win32\i18n\messages.zh-tw.isl"
Name: "brazilianPortuguese"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl,{#Upstream}\build\win32\i18n\messages.pt-br.isl"
Name: "hungarian"; MessagesFile: "{#Upstream}\build\win32\i18n\Default.hu.isl,{#Upstream}\build\win32\i18n\messages.hu.isl"
Name: "turkish"; MessagesFile: "compiler:Languages\Turkish.isl,{#Upstream}\build\win32\i18n\messages.tr.isl"

[InstallDelete]
; What an older version shipped and this one does not would stay and load.
Type: filesandordirs; Name: "{app}\resources\app"; Check: ReplacesApp
; Electron's files of 2.x, by name: the folder can hold files of the user.
Type: filesandordirs; Name: "{app}\locales"; Check: ReplacesElectron
Type: filesandordirs; Name: "{app}\tools"; Check: ReplacesElectron
Type: filesandordirs; Name: "{app}\policies"; Check: ReplacesElectron
Type: filesandordirs; Name: "{app}\_"; Check: ReplacesElectron
Type: files; Name: "{app}\updating_version"; Check: ReplacesElectron
Type: files; Name: "{app}\bin\{#ApplicationName}-tunnel.exe"; Check: ReplacesElectron
Type: files; Name: "{app}\{#ExeBasename}.VisualElementsManifest.xml"; Check: ReplacesElectron
Type: files; Name: "{app}\LICENSES.chromium.html"; Check: ReplacesElectron
Type: files; Name: "{app}\chrome_100_percent.pak"; Check: ReplacesElectron
Type: files; Name: "{app}\chrome_200_percent.pak"; Check: ReplacesElectron
Type: files; Name: "{app}\d3dcompiler_47.dll"; Check: ReplacesElectron
Type: files; Name: "{app}\dxcompiler.dll"; Check: ReplacesElectron
Type: files; Name: "{app}\dxil.dll"; Check: ReplacesElectron
Type: files; Name: "{app}\ffmpeg.dll"; Check: ReplacesElectron
Type: files; Name: "{app}\icudtl.dat"; Check: ReplacesElectron
Type: files; Name: "{app}\libEGL.dll"; Check: ReplacesElectron
Type: files; Name: "{app}\libGLESv2.dll"; Check: ReplacesElectron
Type: files; Name: "{app}\resources.pak"; Check: ReplacesElectron
Type: files; Name: "{app}\snapshot_blob.bin"; Check: ReplacesElectron
Type: files; Name: "{app}\v8_context_snapshot.bin"; Check: ReplacesElectron
Type: files; Name: "{app}\vk_swiftshader.dll"; Check: ReplacesElectron
Type: files; Name: "{app}\vk_swiftshader_icd.json"; Check: ReplacesElectron
Type: files; Name: "{app}\vulkan-1.dll"; Check: ReplacesElectron

#if InstallTarget == "user"
[UninstallDelete]
Type: filesandordirs; Name: "{app}\bin"
#endif

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "addcontextmenufiles"; Description: "{cm:AddContextMenuFiles,{#NameShort}}"; GroupDescription: "{cm:Other}"; Flags: unchecked
Name: "addcontextmenufolders"; Description: "{cm:AddContextMenuFolders,{#NameShort}}"; GroupDescription: "{cm:Other}"; Flags: unchecked
Name: "associatewithfiles"; Description: "{cm:AssociateWithFiles,{#NameShort}}"; GroupDescription: "{cm:Other}"
Name: "addtopath"; Description: "{cm:AddToPath}"; GroupDescription: "{cm:Other}"
Name: "runcode"; Description: "{cm:RunAfter,{#NameShort}}"; GroupDescription: "{cm:Other}"; Check: WizardSilent

[Files]
Source: "*"; Excludes: "\resources\app\product.json"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "{#ProductFile}"; DestDir: "{app}\resources\app"; Flags: ignoreversion

[Icons]
Name: "{group}\{#NameLong}"; Filename: "{app}\{#ExeBasename}.exe"; AppUserModelID: "{#AppUserId}"
Name: "{autodesktop}\{#NameLong}"; Filename: "{app}\{#ExeBasename}.exe"; Tasks: desktopicon; AppUserModelID: "{#AppUserId}"

[Run]
Filename: "{app}\{#ExeBasename}.exe"; Parameters: "{code:GetRelaunchArgs}"; Description: "{cm:LaunchProgram,{#NameLong}}"; Tasks: runcode; Flags: nowait postinstall; Check: ShouldRunAfterUpdate; AfterInstall: DeleteRelaunchArgsFile
Filename: "{app}\{#ExeBasename}.exe"; Description: "{cm:LaunchProgram,{#NameLong}}"; Flags: nowait postinstall; Check: not WizardSilent

[Registry]
#include AssociationsFile
; knoxcoder:// links. 2.x registered the scheme itself when it ran, always for the current user.
Root: HKA; Subkey: "Software\Classes\{#UrlProtocol}"; ValueType: string; ValueName: ""; ValueData: "URL:{#UrlProtocol}"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\{#UrlProtocol}"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\{#UrlProtocol}\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\{#ExeBasename}.exe"
Root: HKA; Subkey: "Software\Classes\{#UrlProtocol}\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#ExeBasename}.exe"" --open-url ""%1"""
Root: HKA; Subkey: "Software\Classes\*\shell\{#RegValueName}"; ValueType: expandsz; ValueName: ""; ValueData: "{cm:OpenWithCodeContextMenu,{#ShellNameShort}}"; Tasks: addcontextmenufiles; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\*\shell\{#RegValueName}"; ValueType: expandsz; ValueName: "Icon"; ValueData: "{app}\{#ExeBasename}.exe"; Tasks: addcontextmenufiles
Root: HKA; Subkey: "Software\Classes\*\shell\{#RegValueName}\command"; ValueType: expandsz; ValueName: ""; ValueData: """{app}\{#ExeBasename}.exe"" ""%1"""; Tasks: addcontextmenufiles
Root: HKA; Subkey: "Software\Classes\directory\shell\{#RegValueName}"; ValueType: expandsz; ValueName: ""; ValueData: "{cm:OpenWithCodeContextMenu,{#ShellNameShort}}"; Tasks: addcontextmenufolders; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\directory\shell\{#RegValueName}"; ValueType: expandsz; ValueName: "Icon"; ValueData: "{app}\{#ExeBasename}.exe"; Tasks: addcontextmenufolders
Root: HKA; Subkey: "Software\Classes\directory\shell\{#RegValueName}\command"; ValueType: expandsz; ValueName: ""; ValueData: """{app}\{#ExeBasename}.exe"" ""%V"""; Tasks: addcontextmenufolders
Root: HKA; Subkey: "Software\Classes\directory\background\shell\{#RegValueName}"; ValueType: expandsz; ValueName: ""; ValueData: "{cm:OpenWithCodeContextMenu,{#ShellNameShort}}"; Tasks: addcontextmenufolders; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\directory\background\shell\{#RegValueName}"; ValueType: expandsz; ValueName: "Icon"; ValueData: "{app}\{#ExeBasename}.exe"; Tasks: addcontextmenufolders
Root: HKA; Subkey: "Software\Classes\directory\background\shell\{#RegValueName}\command"; ValueType: expandsz; ValueName: ""; ValueData: """{app}\{#ExeBasename}.exe"" ""%V"""; Tasks: addcontextmenufolders
Root: HKA; Subkey: "Software\Classes\Drive\shell\{#RegValueName}"; ValueType: expandsz; ValueName: ""; ValueData: "{cm:OpenWithCodeContextMenu,{#ShellNameShort}}"; Tasks: addcontextmenufolders; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Drive\shell\{#RegValueName}"; ValueType: expandsz; ValueName: "Icon"; ValueData: "{app}\{#ExeBasename}.exe"; Tasks: addcontextmenufolders
Root: HKA; Subkey: "Software\Classes\Drive\shell\{#RegValueName}\command"; ValueType: expandsz; ValueName: ""; ValueData: """{app}\{#ExeBasename}.exe"" ""%V"""; Tasks: addcontextmenufolders
#if InstallTarget == "system"
; Remember the appended text, including whether we added its separator.
Root: HKA; Subkey: "{#OwnershipKey}"; ValueType: string; ValueName: "PathSuffix"; ValueData: "{code:RecordedSuffix|{app}\bin}"; Flags: uninsdeletevalue uninsdeletekeyifempty; Tasks: addtopath; Check: NeedsAddToPath(ExpandConstant('{app}\bin'))
; 2.x added the same folder and recorded nothing: without this the uninstall would leave it.
Root: HKA; Subkey: "{#OwnershipKey}"; ValueType: string; ValueName: "PathSuffix"; ValueData: ";{app}\bin"; Flags: uninsdeletevalue uninsdeletekeyifempty; Check: AdoptsPath(ExpandConstant('{app}\bin'))
#endif
Root: HKA; Subkey: "{#EnvKey}"; ValueType: expandsz; ValueName: "Path"; ValueData: "{code:AddToPath|{app}\bin}"; Tasks: addtopath; Check: NeedsAddToPath(ExpandConstant('{app}\bin')){#PathFlags}
; App Paths: the Run dialog and Explorer's address bar find the app by name.
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\{#ApplicationName}.exe"; ValueType: string; ValueName: ""; ValueData: "{app}\{#ExeBasename}.exe"; Flags: uninsdeletekey

[Code]
var
  // What PrepareToInstall found in the destination.
  Upgrades, UpgradesElectron: Boolean;

function ReplacesApp(): Boolean;
begin
  Result := Upgrades;
end;

function ReplacesElectron(): Boolean;
begin
  Result := UpgradesElectron;
end;

// The files that 2.x's updater names: /update=, /cancel=, /sessionend= and /relaunchargs=.
function ParamFileExists(Name: String): Boolean;
var
  FileName: String;
begin
  FileName := ExpandConstant('{param:' + Name + '|}');
  Result := (FileName <> '') and FileExists(FileName);
end;

function IsBackgroundUpdate(): Boolean;
begin
  Result := ExpandConstant('{param:update|}') <> '';
end;

// Interactively, Setup asks to close a running app. An update waits for it in CurStepChanged instead.
function GetAppMutex(Value: String): String;
begin
  if WizardSilent() then
    Result := ''
  else
    Result := '{#AppMutex}';
end;

// 2.x looks at both: it starts no second setup, and shows that an update is being installed.
function GetSetupMutex(Value: String): String;
begin
  Result := '{#AppMutex}setup';
  if IsBackgroundUpdate() then Result := Result + ',{#AppMutex}-updating';
end;

function ShouldRunAfterUpdate(): Boolean;
begin
  Result := WizardSilent() and not ParamFileExists('update') and not ParamFileExists('sessionend');
end;

function MultiByteToWideChar(CodePage: Cardinal; dwFlags: Cardinal; const lpMultiByteStr: AnsiString; cbMultiByte: Integer; lpWideCharStr: String; cchWideChar: Integer): Integer;
  external 'MultiByteToWideChar@kernel32.dll stdcall';

// The arguments of the instance that restarts to update, already quoted, in UTF-8 (LoadStringFromFile answers bytes).
function GetRelaunchArgs(Value: String): String;
var
  Bytes: AnsiString;
  Count: Integer;
begin
  Result := '';
  if not ParamFileExists('relaunchargs') then exit;
  if not LoadStringFromFile(ExpandConstant('{param:relaunchargs|}'), Bytes) or (Length(Bytes) = 0) then exit;
  Count := MultiByteToWideChar(65001, 0, Bytes, Length(Bytes), '', 0);
  SetLength(Result, Count);
  MultiByteToWideChar(65001, 0, Bytes, Length(Bytes), Result, Count);
  Result := Trim(Result);
end;

procedure DeleteRelaunchArgsFile();
begin
  if ParamFileExists('relaunchargs') then DeleteFile(ExpandConstant('{param:relaunchargs|}'));
end;

#if InstallTarget == "user"
// As upstream: two installations side by side share the user's data and settings.
function InitializeSetup(): Boolean;
var
  SystemSetup: String;
begin
  Result := True;
  SystemSetup := 'SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\' + Copy('{#SystemAppId}', 2, 38) + '_is1';
  if not WizardSilent() and (RegKeyExists(HKLM64, SystemSetup) or RegKeyExists(HKLM32, SystemSetup)) then
    Result := MsgBox('{#NameShort} is already installed on this system for all users. We recommend first uninstalling that version before installing this one. Are you sure you want to continue the installation?', mbConfirmation, MB_YESNO) = IDYES;
end;
#endif

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Manifest: String;
  Product: AnsiString;
  Size: Integer;
begin
  Result := '';
  // Read the chosen destination so aliases of an occupied folder see the same manifest.
  Manifest := ExpandConstant('{app}\resources\app\product.json');
  Upgrades := FileExists(Manifest);
  UpgradesElectron := Upgrades and FileExists(ExpandConstant('{app}\chrome_100_percent.pak'));
  if not Upgrades and not FileExists(ExpandConstant('{app}\{#ExeBasename}.exe')) and
    not FileExists(ExpandConstant('{app}\unins000.dat')) then exit;
  // Every setup version, 2.x's too, writes the target as a top-level field.
  if FileSize(Manifest, Size) and (Size <= 65536) then
    if LoadStringFromFile(Manifest, Product) and
      (Pos(#10#9 + '"applicationName": "{#ApplicationName}"', Product) > 0) and
      (Pos(#10#9 + '"target": "{#InstallTarget}"', Product) > 0) then exit;
  Result := 'Choose a separate folder. This folder already contains a different or unrecognized {#NameLong} installation.';
end;

// 2.x's tunnel has no counterpart in this app. Its service is removed by the program that made it, while that is there.
procedure RemoveTunnel();
var
  Tunnel: String;
  ResultCode: Integer;
begin
  Tunnel := ExpandConstant('{app}\bin\{#ApplicationName}-tunnel.exe');
  if UpgradesElectron and FileExists(Tunnel) and CheckForMutexes('{#AppMutex}-tunnelservice') then
    Exec(Tunnel, 'tunnel service uninstall', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

// Processes that the app started and that outlive it (terminals' helpers, language servers, the tunnel) keep their
// files open, and 2.x passes /nocloseapplications.
procedure StopProcessesOfApp();
var
  Folder: String;
  ResultCode: Integer;
begin
  Folder := ExpandConstant('{app}\');
  StringChangeEx(Folder, '''', '''''', True);
  Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "$app = ''' + Folder + '''; ' +
    'Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith($app, ''OrdinalIgnoreCase'') } | ' +
    'ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }"',
    '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

procedure WaitForApp();
var
  Waited: Integer;
begin
  if IsBackgroundUpdate() then begin
    CreateMutex('{#AppMutex}-ready');
    while CheckForMutexes('{#AppMutex}') do begin
      if ParamFileExists('cancel') then Abort;
      Sleep(500);
    end;
    // Windows is shutting down: a half-replaced app would be left. The next start finds the update again.
    if ParamFileExists('cancel') or ParamFileExists('sessionend') then Abort;
  end else begin
    // The app starts Setup and quits. It gets half a minute for it.
    Waited := 0;
    while CheckForMutexes('{#AppMutex}') and (Waited < 30000) do begin
      Sleep(500);
      Waited := Waited + 500;
    end;
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  // ssInstall comes before the first file is touched; Abort there ends Setup without a message.
  if CurStep <> ssInstall then exit;
  if WizardSilent() then WaitForApp();
  if Upgrades then begin
    RemoveTunnel();
    StopProcessesOfApp();
  end;
end;

#if InstallTarget == "system"
function PathSuffix(Existing, Entry: String): String;
begin
  Result := Entry;
  if (Existing <> '') and (Existing[Length(Existing)] <> ';') then Result := ';' + Entry;
end;

function RecordedSuffix(Entry: String): String;
var
  Existing: String;
begin
  RegQueryStringValue(HKA, '{#EnvKey}', 'Path', Existing);
  Result := PathSuffix(Existing, Entry);
end;
#else
// https://stackoverflow.com/a/23838239/261019
procedure Explode(var Dest: TArrayOfString; Text: String; Separator: String);
var
  i, p: Integer;
begin
  i := 0;
  repeat
    SetArrayLength(Dest, i+1);
    p := Pos(Separator,Text);
    if p > 0 then begin
      Dest[i] := Copy(Text, 1, p-1);
      Text := Copy(Text, p + Length(Separator), Length(Text));
      i := i + 1;
    end else begin
      Dest[i] := Text;
      Text := '';
    end;
  until Length(Text)=0;
end;
#endif

function NeedsAddToPath(VSCode: string): boolean;
var
  OrigPath: string;
begin
  if not RegQueryStringValue(HKA, '{#EnvKey}', 'Path', OrigPath)
  then begin
    Result := {#InstallTarget == "user" ? "True" : "False"};
    exit;
  end;
#if InstallTarget == "system"
  if Pos(';', VSCode) > 0 then begin Result := False; exit; end;
  VSCode := Lowercase(VSCode);
  OrigPath := Lowercase(OrigPath);
#endif
  Result := Pos(';' + VSCode + ';', ';' + OrigPath + ';') = 0;
end;

function AddToPath(VSCode: string): string;
var
  OrigPath: string;
begin
  RegQueryStringValue(HKA, '{#EnvKey}', 'Path', OrigPath);

#if InstallTarget == "system"
  Result := OrigPath + PathSuffix(OrigPath, VSCode);
#else
  if (Length(OrigPath) > 0) and (OrigPath[Length(OrigPath)] = ';') then
    Result := OrigPath + VSCode
  else
    Result := OrigPath + ';' + VSCode
#endif
end;

#if InstallTarget == "system"
function AdoptsPath(Entry: String): Boolean;
begin
  Result := ReplacesElectron() and not NeedsAddToPath(Entry);
end;
#endif

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Path: string;
  VSCodePath: string;
#if InstallTarget == "system"
  Suffix: String;
#else
  Parts: TArrayOfString;
  NewPath: String;
#endif
  i: Integer;
begin
  if CurUninstallStep <> usUninstall then begin
    exit;
  end;
  if not RegQueryStringValue(HKA, '{#EnvKey}', 'Path', Path)
  then begin
    exit;
  end;
  VSCodePath := ExpandConstant('{app}\bin');
#if InstallTarget == "system"
  if not RegQueryStringValue(HKA, '{#OwnershipKey}', 'PathSuffix', Suffix) then exit;
  if (Suffix <> VSCodePath) and (Suffix <> ';' + VSCodePath) then exit;
  Path := ';' + Path + ';';
  i := Pos(';' + Lowercase(VSCodePath) + ';', Lowercase(Path));
  if i = 0 then exit;
  if i + Length(VSCodePath) + 1 < Length(Path) then
    Delete(Path, i + 1, Length(VSCodePath) + 1)
  else // The final component can be removed without losing any original separators.
    Delete(Path, i + 1 - (Length(Suffix) - Length(VSCodePath)), Length(Suffix));
  // RegWriteStringValue keeps REG_EXPAND_SZ when it already exists.
  RegWriteStringValue(HKA, '{#EnvKey}', 'Path', Copy(Path, 2, Length(Path) - 2));
#else
  NewPath := '';
  Explode(Parts, Path, ';');
  for i:=0 to GetArrayLength(Parts)-1 do begin
    if CompareText(Parts[i], VSCodePath) <> 0 then begin
      NewPath := NewPath + Parts[i];

      if i < GetArrayLength(Parts) - 1 then begin
        NewPath := NewPath + ';';
      end;
    end;
  end;
  RegWriteExpandStringValue(HKA, '{#EnvKey}', 'Path', NewPath);
#endif
end;
