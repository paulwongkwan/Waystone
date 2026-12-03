#ifndef MyAppVersion
  #define MyAppVersion "0.1.0-beta.5"
#endif

[Setup]
AppId={{8F6E2A5C-4D91-4B3C-A7E9-5F0218C9D4A1}
AppName=Waystone
AppVersion={#MyAppVersion}
AppVerName=Waystone {#MyAppVersion}
AppPublisher=Waystone Contributors
AppPublisherURL=https://github.com/paulwongkwan/Waystone
AppSupportURL=https://github.com/paulwongkwan/Waystone/issues
AppUpdatesURL=https://github.com/paulwongkwan/Waystone/releases
DefaultDirName={autopf}\Waystone
DefaultGroupName=Waystone
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dist
OutputBaseFilename=Waystone-{#MyAppVersion}-x64-setup
SetupIconFile=..\assets\waystone.ico
UninstallDisplayIcon={app}\waystone.exe
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=force
CloseApplicationsFilter=waystone.exe
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "startup"; Description: "Start Waystone minimized to system tray on Windows sign-in"; GroupDescription: "Startup:"; Flags: unchecked

[Files]
Source: "..\target\release\waystone.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.zh-HK.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Waystone"; Filename: "{app}\waystone.exe"
Name: "{group}\Uninstall Waystone"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Waystone"; Filename: "{app}\waystone.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Waystone"; ValueData: """{app}\waystone.exe"" --minimized"; Flags: uninsdeletevalue; Tasks: startup

[Run]
Filename: "{app}\waystone.exe"; Description: "{cm:LaunchProgram,Waystone}"; Flags: nowait postinstall skipifsilent runasoriginaluser

[Code]
procedure StopRunningWaystone();
var
  ResultCode: Integer;
begin
  Exec('taskkill.exe', '/F /T /IM waystone.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Sleep(400);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopRunningWaystone();
  Result := '';
end;

function InitializeUninstall(): Boolean;
begin
  StopRunningWaystone();
  Result := True;
end;
