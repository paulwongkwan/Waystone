#ifndef MyAppVersion
  #define MyAppVersion "0.1.0-beta.27"
#endif
#ifndef MyAppArch
  #define MyAppArch "x64"
#endif
#ifndef MyAppExe
  #define MyAppExe "..\target\release\waystone.exe"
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
#if MyAppArch == "arm64"
ArchitecturesAllowed=arm64
ArchitecturesInstallIn64BitMode=arm64
#else
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
#endif
OutputDir=..\dist
OutputBaseFilename=Waystone-{#MyAppVersion}-{#MyAppArch}-setup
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
#if FileExists(AddBackslash(CompilerPath) + "Languages\ChineseTraditional.isl")
Name: "chinesetraditional"; MessagesFile: "compiler:Languages\ChineseTraditional.isl"
#endif

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "startup"; Description: "Start Waystone minimized to system tray on Windows sign-in"; GroupDescription: "Startup:"; Flags: unchecked

[Files]
Source: "{#MyAppExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.zh-HK.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Waystone"; Filename: "{app}\waystone.exe"
Name: "{group}\Uninstall Waystone"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Waystone"; Filename: "{app}\waystone.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Waystone"; ValueData: """{app}\waystone.exe"" --minimized"; Flags: uninsdeletevalue; Tasks: startup

[Run]
Filename: "{win}\explorer.exe"; Parameters: """{app}\waystone.exe"""; Description: "{cm:LaunchProgram,Waystone}"; Flags: nowait postinstall skipifsilent runasoriginaluser

[Code]
procedure StopRunningWaystone();
var
  ResultCode: Integer;
  Http: Variant;
begin
  try
    Http := CreateOleObject('WinHttp.WinHttpRequest.5.1');
    Http.SetTimeouts(250, 250, 250, 500);
    Http.Open('POST', 'http://127.0.0.1:18964/app/shutdown', False);
    Http.Send('');
    Sleep(600);
  except
    // Gateway not running or WinHttp unavailable; fall back to taskkill below.
  end;
  Exec('taskkill.exe', '/F /IM waystone.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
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

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
  begin
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Waystone');
  end;
end;
