; Skarn - Windows installer (native GPUI desktop app).
;
; Build locally:
;     installer\prebuild.bat
; prebuild reads the workspace version from Cargo.toml, stages the MSVC
; runtime DLLs beside the exe, and invokes ISCC with /DMyAppVersion,
; /DMyTargetDir, /DMyCrtDlls, and an absolute /O.
; CI passes the tag's version and runs the same staging steps before calling:
;     ISCC.exe /DMyAppVersion=0.1.1 /O<repo>\installer\output installer\skarn.iss
;
; Requires Inno Setup 6.3 or newer, or 7.x (x64compatible architectures).

#ifndef MyAppVersion
  #error "MyAppVersion is not defined - build via installer\prebuild.bat or pass /DMyAppVersion=X.Y.Z"
#endif

#define RepoUrl "https://github.com/codeREDxbt/Skarn"

; Directory holding the built exe and the staged DLLs.
#ifndef MyTargetDir
  #define MyTargetDir "..\target\release"
#endif

#ifndef MyAppExe
  #define MyAppExe MyTargetDir + '\skarn-gpui.exe'
#endif

; Legacy upgrade cleanup (replaces older Tauri payloads in place).
#define LegacyAppDirName "Selora IDE" ; skarn-v1-migration-compat
#define LegacyDesktopExe "selora-desktop.exe" ; skarn-v1-migration-compat
#define LegacyTauriExe "skarn-desktop.exe"
#define LegacyIconFile "selora-ide.ico" ; skarn-v1-migration-compat
#define LegacyStartMenuLnk "Selora IDE.lnk" ; skarn-v1-migration-compat

; Comma-separated list of CRT DLLs staged beside the exe.
#ifndef MyCrtDlls
  #define MyCrtDlls "vcruntime140.dll,vcruntime140_1.dll"
#endif

[Setup]
; Stable AppId preserved so upgrading over legacy installs replaces
; Windows Add/Remove Programs cleanly with zero orphaned entries.
AppId={{7A3E9C41-5D2B-4E8F-B6A1-9C0D2E4F6A8B}
AppName=Skarn
AppVersion={#MyAppVersion}
AppVerName=Skarn {#MyAppVersion}
VersionInfoVersion={#MyAppVersion}.0
VersionInfoProductVersion={#MyAppVersion}
AppPublisher=codeREDxbt
AppPublisherURL={#RepoUrl}
AppSupportURL={#RepoUrl}/issues
DefaultDirName={localappdata}\Programs\Skarn
DefaultGroupName=Skarn
UsePreviousAppDir=yes
UsePreviousGroup=yes
AllowNoIcons=yes
DirExistsWarning=auto
; Per-user install: no admin prompt.
PrivilegesRequired=lowest
DisableDirPage=no
DisableProgramGroupPage=no
DisableReadyPage=no
AlwaysShowDirOnReadyPage=yes
AlwaysShowGroupOnReadyPage=yes
WizardStyle=modern
; In-app updates run this setup with /SILENT /CLOSEAPPLICATIONS while Skarn
; may still be writing its settings. Close the running instance before
; replacing files; the updater reopens the app itself, so Setup must not.
CloseApplications=yes
RestartApplications=no
WizardImageFile={#SourcePath}..\assets\icons\wizard_large.bmp
WizardSmallImageFile={#SourcePath}..\assets\icons\wizard_small.bmp
OutputDir={#SourcePath}output
OutputBaseFilename=Skarn-Setup-{#MyAppVersion}
Compression=lzma2/ultra64
SolidCompression=yes
SetupIconFile={#SourcePath}..\assets\icons\skarn.ico
UninstallDisplayIcon={app}\skarn.ico
UninstallDisplayName=Skarn
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Windows 10 1809 (build 17763) or newer.
MinVersion=10.0.17763
ChangesAssociations=yes

[Files]
; Native GPUI executable packaged as Skarn.exe.
Source: "{#MyAppExe}"; DestDir: "{app}"; DestName: "Skarn.exe"; Flags: ignoreversion
Source: "{#SourcePath}..\assets\icons\skarn.ico"; DestDir: "{app}"; Flags: ignoreversion

; Dynamic MSVC CRT DLLs (staged beside skarn-gpui.exe by prebuild.bat / CI).
Source: "{#MyTargetDir}\vcruntime140.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#MyTargetDir}\vcruntime140_1.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#MyTargetDir}\msvcp140.dll"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#MyTargetDir}\msvcp140_1.dll"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#MyTargetDir}\msvcp140_2.dll"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#MyTargetDir}\msvcp140_atomic_wait.dll"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#MyTargetDir}\msvcp140_codecvt_ids.dll"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#MyTargetDir}\concrt140.dll"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#MyTargetDir}\vcomp140.dll"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Icons]
Name: "{group}\Skarn"; Filename: "{app}\Skarn.exe"; IconFilename: "{app}\skarn.ico"; AppUserModelID: "app.skarn.gpui"; Comment: "Skarn"
Name: "{group}\{cm:UninstallProgram,Skarn}"; Filename: "{uninstallexe}"
Name: "{userdesktop}\Skarn"; Filename: "{app}\Skarn.exe"; IconFilename: "{app}\skarn.ico"; AppUserModelID: "app.skarn.gpui"; Comment: "Skarn"; Tasks: desktopicon

[Run]
Filename: "{app}\Skarn.exe"; Description: "{cm:LaunchProgram,Skarn}"; Flags: nowait postinstall skipifsilent

[InstallDelete]
Type: files; Name: "{app}\{#LegacyDesktopExe}"
Type: files; Name: "{app}\{#LegacyTauriExe}"
Type: files; Name: "{app}\skarn-gpui.exe"
Type: files; Name: "{app}\skarn-gpui.exe.sha256"
Type: files; Name: "{app}\{#LegacyIconFile}"
Type: files; Name: "{userappdata}\Microsoft\Windows\Start Menu\Programs\{#LegacyStartMenuLnk}"

[UninstallDelete]
Type: filesandordirs; Name: "{userappdata}\skarn"
Type: filesandordirs; Name: "{localappdata}\Skarn"
Type: filesandordirs; Name: "{localappdata}\app.skarn.desktop"

[Registry]
; ".txt opens with Skarn" via OpenWithProgids (never hijacks user default).
Root: HKCU; Subkey: "Software\Classes\.txt\OpenWithProgids"; ValueType: string; ValueName: "Skarn.txt"; ValueData: ""; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\Skarn.txt"; ValueType: string; ValueName: ""; ValueData: "Text Document"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Skarn.txt\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\skarn.ico"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Skarn.txt\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\Skarn.exe"" ""%1"""; Flags: uninsdeletekey

[Code]
{ Next comma-separated item of Rest, or '' when the list is exhausted. }
function SkarnNextCrtDll(var Rest: String): String;
var
  P: Integer;
begin
  P := Pos(',', Rest);
  if P > 0 then
  begin
    Result := Trim(Copy(Rest, 1, P - 1));
    Delete(Rest, 1, P);
  end
  else
  begin
    Result := Trim(Rest);
    Rest := '';
  end;
end;

{ Names from /DMyCrtDlls that did not land in the application directory. }
function SkarnMissingCrtDlls(): String;
var
  Rest: String;
  Dll: String;
begin
  Result := '';
  Rest := '{#MyCrtDlls}';
  while Rest <> '' do
  begin
    Dll := SkarnNextCrtDll(Rest);
    if (Dll <> '') and (not FileExists(ExpandConstant('{app}\' + Dll))) then
      Result := Result + #13#10 + Dll;
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  MissingDlls: String;
begin
  if CurStep = ssPostInstall then
  begin
    { Remove obsolete legacy .txt ProgId registration on upgrade. }
    RegDeleteValue(HKCU, 'Software\Classes\.txt\OpenWithProgids', 'SeloraIDE.txt'); // skarn-v1-migration-compat
    RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\SeloraIDE.txt'); // skarn-v1-migration-compat

    MissingDlls := SkarnMissingCrtDlls();
    if MissingDlls <> '' then
      MsgBox('The bundled Visual C++ runtime is incomplete. Missing:'
        + MissingDlls + #13#10 + #13#10
        + 'Skarn needs these DLLs beside Skarn.exe. Install the'
        + #13#10 + 'Microsoft Visual C++ 2015-2022 x64 Redistributable, then'
        + #13#10 + 'start Skarn.',
        mbInformation, MB_OK);
  end;
end;
