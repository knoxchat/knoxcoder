; RSCode's user and system installers, from upstream build/win32/code.iss.
; Built by port/tools/windows/user-setup for one packaged architecture.
#if InstallTarget == "system"
  #define SetupName "SystemSetup"
  #define PathFlags "; Flags: preservestringtype"
  #define AppId Arch == "arm64" ? "{{96309A7C-9550-4B14-A754-BD1BA9B82DC8}" : "{{CD9DBE94-3332-47DC-BB79-B1254C595EE0}"
  #define EnvKey "System\CurrentControlSet\Control\Session Manager\Environment"
  #define OwnershipKey "Software\" + NameShort + "\SystemSetup"
#else
  #define SetupName "UserSetup"
  #define PathFlags ""
  #define AppId Arch == "arm64" ? "{{F8F0DCDE-7FF8-4EA7-ACCD-EC89BD74389B}" : "{{E0BD6F48-F8CA-41CD-B30A-442D302CE819}"
  #define EnvKey "Environment"
#endif
#define RegValueName NameShort

[Setup]
AppId={#AppId}
AppName={#NameLong}
AppVerName={#NameLong} {#Version}
AppPublisher={#NameLong}
AppPublisherURL=https://github.com/rokartur/rscode
AppSupportURL=https://github.com/rokartur/rscode/issues
AppUpdatesURL=https://github.com/rokartur/rscode/releases
DefaultGroupName={#NameLong}
AllowNoIcons=yes
OutputDir={#OutputDir}
OutputBaseFilename={#NameShort}{#SetupName}-{#Arch}-{#Version}
Compression=lzma2
SolidCompression=yes
SetupIconFile={#RepoDir}\port\AppIcon.ico
UninstallDisplayIcon={app}\{#ApplicationName}.exe
#if InstallTarget == "system"
UninstallDisplayName={#NameLong} {#Version} (All Users)
#endif
ChangesEnvironment=true
MinVersion=10.0
SourceDir={#SourceDir}
AppVersion={#Version}
VersionInfoVersion={#RawVersion}
ArchitecturesAllowed={#Arch == "arm64" ? "arm64" : "x64compatible and not arm64"}
ArchitecturesInstallIn64BitMode={#Arch == "arm64" ? "arm64" : "x64compatible"}
WizardStyle=modern
WizardImageFile={#RepoDir}\port\assets\wizard.bmp
WizardSmallImageFile={#RepoDir}\port\assets\wizard-small.bmp
WizardImageStretch=yes
DisableWelcomePage=no
CloseApplications=force
DefaultDirName={autopf}\{#NameLong}
PrivilegesRequired={#InstallTarget == "system" ? "admin" : "lowest"}
LicenseFile={#RepoDir}\LICENSE.txt

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl,{#Upstream}\build\win32\i18n\messages.en.isl"

#if InstallTarget == "user"
[UninstallDelete]
Type: filesandordirs; Name: "{app}\bin"
#endif

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "addcontextmenufiles"; Description: "{cm:AddContextMenuFiles,{#NameShort}}"; GroupDescription: "{cm:Other}"; Flags: unchecked
Name: "addcontextmenufolders"; Description: "{cm:AddContextMenuFolders,{#NameShort}}"; GroupDescription: "{cm:Other}"; Flags: unchecked
Name: "addtopath"; Description: "{cm:AddToPath}"; GroupDescription: "{cm:Other}"
#if InstallTarget == "user"
Name: "runcode"; Description: "{cm:RunAfter,{#NameShort}}"; GroupDescription: "{cm:Other}"; Check: WizardSilent
#endif

[Files]
Source: "*"; Excludes: "\resources\app\product.json"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "{#ProductFile}"; DestDir: "{app}\resources\app"; Flags: ignoreversion

[Icons]
Name: "{group}\{#NameLong}"; Filename: "{app}\{#ApplicationName}.exe"
Name: "{autodesktop}\{#NameLong}"; Filename: "{app}\{#ApplicationName}.exe"; Tasks: desktopicon

#if InstallTarget == "user"
[Run]
Filename: "{app}\{#ApplicationName}.exe"; Description: "{cm:LaunchProgram,{#NameLong}}"; Tasks: runcode; Flags: nowait postinstall; Check: WizardSilent
Filename: "{app}\{#ApplicationName}.exe"; Description: "{cm:LaunchProgram,{#NameLong}}"; Flags: nowait postinstall; Check: not WizardSilent
#endif

[Registry]
Root: HKA; Subkey: "Software\Classes\*\shell\{#RegValueName}"; ValueType: expandsz; ValueName: ""; ValueData: "{cm:OpenWithCodeContextMenu,{#NameShort}}"; Tasks: addcontextmenufiles; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\*\shell\{#RegValueName}"; ValueType: expandsz; ValueName: "Icon"; ValueData: "{app}\{#ApplicationName}.exe"; Tasks: addcontextmenufiles
Root: HKA; Subkey: "Software\Classes\*\shell\{#RegValueName}\command"; ValueType: expandsz; ValueName: ""; ValueData: """{app}\{#ApplicationName}.exe"" ""%1"""; Tasks: addcontextmenufiles
Root: HKA; Subkey: "Software\Classes\directory\shell\{#RegValueName}"; ValueType: expandsz; ValueName: ""; ValueData: "{cm:OpenWithCodeContextMenu,{#NameShort}}"; Tasks: addcontextmenufolders; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\directory\shell\{#RegValueName}"; ValueType: expandsz; ValueName: "Icon"; ValueData: "{app}\{#ApplicationName}.exe"; Tasks: addcontextmenufolders
Root: HKA; Subkey: "Software\Classes\directory\shell\{#RegValueName}\command"; ValueType: expandsz; ValueName: ""; ValueData: """{app}\{#ApplicationName}.exe"" ""%V"""; Tasks: addcontextmenufolders
Root: HKA; Subkey: "Software\Classes\directory\background\shell\{#RegValueName}"; ValueType: expandsz; ValueName: ""; ValueData: "{cm:OpenWithCodeContextMenu,{#NameShort}}"; Tasks: addcontextmenufolders; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\directory\background\shell\{#RegValueName}"; ValueType: expandsz; ValueName: "Icon"; ValueData: "{app}\{#ApplicationName}.exe"; Tasks: addcontextmenufolders
Root: HKA; Subkey: "Software\Classes\directory\background\shell\{#RegValueName}\command"; ValueType: expandsz; ValueName: ""; ValueData: """{app}\{#ApplicationName}.exe"" ""%V"""; Tasks: addcontextmenufolders
Root: HKA; Subkey: "Software\Classes\Drive\shell\{#RegValueName}"; ValueType: expandsz; ValueName: ""; ValueData: "{cm:OpenWithCodeContextMenu,{#NameShort}}"; Tasks: addcontextmenufolders; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Drive\shell\{#RegValueName}"; ValueType: expandsz; ValueName: "Icon"; ValueData: "{app}\{#ApplicationName}.exe"; Tasks: addcontextmenufolders
Root: HKA; Subkey: "Software\Classes\Drive\shell\{#RegValueName}\command"; ValueType: expandsz; ValueName: ""; ValueData: """{app}\{#ApplicationName}.exe"" ""%V"""; Tasks: addcontextmenufolders
#if InstallTarget == "system"
; Remember the appended text, including whether we added its separator.
Root: HKA; Subkey: "{#OwnershipKey}"; ValueType: string; ValueName: "PathSuffix"; ValueData: "{code:RecordedSuffix|{app}\bin}"; Flags: uninsdeletevalue uninsdeletekeyifempty; Tasks: addtopath; Check: NeedsAddToPath(ExpandConstant('{app}\bin'))
#endif
Root: HKA; Subkey: "{#EnvKey}"; ValueType: expandsz; ValueName: "Path"; ValueData: "{code:AddToPath|{app}\bin}"; Tasks: addtopath; Check: NeedsAddToPath(ExpandConstant('{app}\bin')){#PathFlags}
; App Paths: the Run dialog and Explorer's address bar find the app by name.
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\{#ApplicationName}.exe"; ValueType: string; ValueName: ""; ValueData: "{app}\{#ApplicationName}.exe"; Flags: uninsdeletekey

[Code]
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Manifest: String;
  Product: AnsiString;
  Size: Integer;
begin
  Result := '';
  // Read the chosen destination so aliases of an occupied folder see the same manifest.
  Manifest := ExpandConstant('{app}\resources\app\product.json');
  if not FileExists(Manifest) and not FileExists(ExpandConstant('{app}\{#ApplicationName}.exe')) and
    not FileExists(ExpandConstant('{app}\unins000.dat')) then exit;
  // Both setup versions write the target as a top-level field, including legacy UserSetup.
  if FileSize(Manifest, Size) and (Size <= 65536) then
    if LoadStringFromFile(Manifest, Product) and
      (Pos(#10#9 + '"target": "{#InstallTarget}"', Product) > 0) then exit;
  Result := 'Choose a separate folder. This folder already contains a different or unrecognized RSCode installation.';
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
