#ifndef AppVersion
  #define AppVersion "0.2.0"
#endif

[Setup]
AppId={{8F6C4B72-5E9A-4D8E-9C1B-3A7D2E5F6A10}}
AppName=PaneDesk
AppVersion={#AppVersion}
AppPublisher=PaneDesk
AppPublisherURL=https://github.com/lzt-T/PaneDesk
AppSupportURL=https://github.com/lzt-T/PaneDesk/issues
AppUpdatesURL=https://github.com/lzt-T/PaneDesk/releases
DefaultDirName={autopf}\PaneDesk
DefaultGroupName=PaneDesk
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir=..\dist
OutputBaseFilename=PaneDesk-Setup-{#AppVersion}
SetupIconFile=..\apps\panedesk\assets\icon.ico
UninstallDisplayIcon={app}\panedesk.exe
UninstallDisplayName=PaneDesk
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
AppMutex=Local\PaneDeskSingleInstanceMutex
CloseApplications=yes
CloseApplicationsFilter=*.exe

[Languages]
; GitHub Actions windows-latest 预装的 Inno Setup 6 默认包含英文语言包
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "附加选项:"
Name: "autostart"; Description: "开机自动启动 PaneDesk"; GroupDescription: "附加选项:"

[Files]
Source: "..\target\release\panedesk.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\PaneDesk"; Filename: "{app}\panedesk.exe"
Name: "{autodesktop}\PaneDesk"; Filename: "{app}\panedesk.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "PaneDesk"; ValueData: """{app}\panedesk.exe"""; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\panedesk.exe"; Parameters: "--relaunch"; Description: "立即启动 PaneDesk"; Flags: nowait postinstall skipifsilent
Filename: "{app}\panedesk.exe"; Parameters: "--relaunch"; Flags: nowait runasoriginaluser skipifnotsilent

[Code]
const
  WM_CLOSE = $0010;
  SINGLE_INSTANCE_MUTEX = 'Local\PaneDeskSingleInstanceMutex';

// 安装或卸载前向运行中的 PaneDesk 宿主窗口发送 WM_CLOSE，确保其优雅恢复原生桌面并释放互斥锁
procedure GracefulCloseRunningPaneDesk();
var
  HostWnd: HWND;
  Attempts: Integer;
begin
  HostWnd := FindWindowByClassName('PaneDeskTrayHostClass');
  if HostWnd <> 0 then
    PostMessage(HostWnd, WM_CLOSE, 0, 0);

  Attempts := 0;
  while CheckForMutexes(SINGLE_INSTANCE_MUTEX) and (Attempts < 30) do
  begin
    Sleep(100);
    Attempts := Attempts + 1;
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  GracefulCloseRunningPaneDesk();
  Result := '';
end;

function InitializeUninstall(): Boolean;
begin
  GracefulCloseRunningPaneDesk();
  Result := True;
end;

// 卸载前兜底调用一次 --restore-desktop，防止异常情况下桌面原图标保持隐藏
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  ResultCode: Integer;
  ExePath: String;
begin
  if CurUninstallStep = usUninstall then
  begin
    ExePath := ExpandConstant('{app}\panedesk.exe');
    if FileExists(ExePath) then
      Exec(ExePath, '--restore-desktop', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  end;
end;
