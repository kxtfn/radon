; Radon installer (Inno Setup 6). Build with installer/build.ps1, which passes
; AppVersion, ExeFile and IconFile.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef ExeFile
  #define ExeFile "..\target\release\radon.exe"
#endif

[Setup]
AppId={{5B8F2C3E-7A41-4D2B-9C6E-1F0A8D3B4E27}
AppName=Radon
AppVersion={#AppVersion}
AppVerName=Radon {#AppVersion}
AppPublisher=Radon
AppPublisherURL=https://github.com/kxtfn/radon
AppSupportURL=https://github.com/kxtfn/radon/issues
DefaultDirName={autopf}\Radon
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
MinVersion=10.0
WizardStyle=modern
Compression=lzma2/ultra64
SolidCompression=yes
OutputDir=..\target\installer
OutputBaseFilename=Radon-Setup-{#AppVersion}
#ifdef IconFile
SetupIconFile={#IconFile}
#endif
UninstallDisplayIcon={app}\radon.exe
UninstallDisplayName=Radon
CloseApplications=force
RestartApplications=no
UsedUserAreasWarning=no
VersionInfoVersion={#AppVersion}
VersionInfoProductName=Radon
VersionInfoDescription=Radon Setup

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "ru"; MessagesFile: "compiler:Languages\Russian.isl"

[CustomMessages]
en.ReplaceTaskMgr=Open Radon instead of Task Manager (Ctrl+Shift+Esc)
ru.ReplaceTaskMgr=Открывать Radon вместо диспетчера задач (Ctrl+Shift+Esc)
en.Integration=Integration:
ru.Integration=Интеграция:
en.RemoveSettings=Also remove Radon's data (settings, the service change log, your startup entry list)?
ru.RemoveSettings=Удалить также данные Radon (настройки, журнал изменений служб, список своих элементов автозагрузки)?

[Tasks]
Name: "taskmgr"; Description: "{cm:ReplaceTaskMgr}"; GroupDescription: "{cm:Integration}"
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#ExeFile}"; DestDir: "{app}"; DestName: "radon.exe"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Radon"; Filename: "{app}\radon.exe"
Name: "{autodesktop}\Radon"; Filename: "{app}\radon.exe"; Tasks: desktopicon

[Registry]
; Windows starts the "debugger" instead of taskmgr.exe; Radon then shows itself.
Root: HKLM; Subkey: "SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe"; ValueType: string; ValueName: "Debugger"; ValueData: """{app}\radon.exe"""; Tasks: taskmgr

[Run]
Filename: "{app}\radon.exe"; Description: "{cm:LaunchProgram,Radon}"; Flags: nowait postinstall skipifsilent

[Code]
const
  IfeoKey = 'SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe';

{ True when the Task Manager replacement points to a radon.exe. }
function DebuggerIsRadon(): Boolean;
var
  Value: String;
begin
  Result := RegQueryStringValue(HKLM, IfeoKey, 'Debugger', Value)
    and (Pos('radon.exe', Lowercase(Value)) > 0);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  { Unchecked on reinstall: turn off a replacement left by an earlier copy. }
  if (CurStep = ssPostInstall) and (not WizardIsTaskSelected('taskmgr')) and DebuggerIsRadon() then
    RegDeleteValue(HKLM, IfeoKey, 'Debugger');
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
  begin
    { Give Task Manager back, whether the installer or Radon's settings turned it on. }
    if DebuggerIsRadon() then
      RegDeleteValue(HKLM, IfeoKey, 'Debugger');
    if (not UninstallSilent) and
       (MsgBox(CustomMessage('RemoveSettings'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES) then
      DelTree(ExpandConstant('{userappdata}\Radon'), True, True, True);
  end;
end;
