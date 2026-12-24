; KRATOS installer for Windows (Inno Setup 6.6 or newer, x64, per user, no administrator rights).
;
; CI compiles it (.github/workflows/build-windows.yml):
;   ISCC /DAppVersion=1.2.3 /DBinDir=<folder with kratos.exe, kratos.com, THIRD-PARTY-NOTICES.txt, wizard.png>
;        /DOutputDir=<folder> packaging\windows\kratos.iss
;
; Upgrades run in place: a running KRATOS from the install folder is asked to quit, then
; started again. Uninstalling keeps %APPDATA%\Kratos unless the user chooses to delete it
; (silently: /DELETEDATA). Files in the KRATOS trash are the user's own; they are never deleted.

#ifndef AppVersion
  #error Pass /DAppVersion=x.y.z
#endif
#ifndef AppNumericVersion
  #define AppNumericVersion AppVersion
#endif
#ifndef BinDir
  #error Pass /DBinDir=<folder with the built binaries>
#endif
#ifndef OutputDir
  #define OutputDir BinDir
#endif

#define AppName "KRATOS"
#define Publisher "Kratos contributors"
#define Url "https://github.com/DioEnterRight/kratos"
; Never change: upgrades and uninstall find the installation by this id.
#define AppGuid "7B0E5C52-3A1F-4C8B-9D6E-2F4A8C91D5E3"

[Setup]
AppId={{{#AppGuid}}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#Publisher}
AppPublisherURL={#Url}
AppSupportURL={#Url}/issues
AppUpdatesURL={#Url}/releases
AppCopyright=Copyright (c) {#Publisher}
VersionInfoVersion={#AppNumericVersion}
VersionInfoProductVersion={#AppNumericVersion}
VersionInfoProductTextVersion={#AppVersion}
VersionInfoCompany={#Publisher}
VersionInfoProductName={#AppName}
VersionInfoDescription={#AppName} Setup

PrivilegesRequired=lowest
DefaultDirName={autopf}\{#AppName}
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.22000

DisableWelcomePage=yes
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=yes
WizardStyle=modern dynamic
SetupIconFile=..\..\crates\kratos-app\assets\kratos.ico
WizardImageFile={#BinDir}\wizard.png
WizardImageFileDynamicDark={#BinDir}\wizard.png
WizardSmallImageFile={#BinDir}\wizard.png
WizardSmallImageFileDynamicDark={#BinDir}\wizard.png

UninstallDisplayIcon={app}\kratos.exe
UninstallDisplayName={#AppName}
Compression=lzma2/max
SolidCompression=yes
OutputDir={#OutputDir}
OutputBaseFilename=kratos-setup
SetupLogging=yes
; Running copies are closed by [Code] below, so KRATOS can quit on its own terms.
CloseApplications=no

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; Flags: unchecked
Name: "startup"; Description: "&Start KRATOS when I sign in to Windows"; Flags: unchecked

[Files]
Source: "{#BinDir}\kratos.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\kratos.com"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\kratos.exe"; WorkingDir: "{app}"; Comment: "KRATOS desktop assistant"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\kratos.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
; The installer always runs kratos.exe, never kratos.com: the launcher owns the hidden console it
; gets here and would wait for Enter forever.
; KRATOS writes its own Run entry, so the installer and Settings always agree. Skipped on an
; upgrade that already had the task: the user may have switched it off inside KRATOS since.
Filename: "{app}\kratos.exe"; Parameters: "startup enable"; Tasks: startup; Check: StartupNewlyChosen; Flags: runhidden waituntilterminated
Filename: "{app}\kratos.exe"; Parameters: "run --minimized"; WorkingDir: "{app}"; Check: WasRunning; Flags: nowait
Filename: "{app}\kratos.exe"; WorkingDir: "{app}"; Description: "&Launch KRATOS"; Check: not WasRunning; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: dirifempty; Name: "{app}"

[Code]
const
  HudWindowClass = 'KratosHud';
  { Contract with the app: the HUD window quits like the orb's Quit when it receives this
    registered window message. Versions without it are terminated after a short wait. }
  QuitMessage = 'KRATOS.Quit';
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  ApprovedKey = 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run';
  RunValue = 'Kratos';

var
  HudWasRunning, HadStartupTask, FullAccessLeft: Boolean;

function RegisterWindowMessage(Name: String): LongWord;
  external 'RegisterWindowMessageW@user32.dll stdcall';
function GetWindowThreadProcessId(Wnd: HWND; var ProcessId: DWORD): DWORD;
  external 'GetWindowThreadProcessId@user32.dll stdcall';

function WasRunning: Boolean;
begin
  Result := HudWasRunning;
end;

function StartupNewlyChosen: Boolean;
begin
  Result := not HadStartupTask;
end;

function IsUnder(const Path, Dir: String): Boolean;
begin
  Result := CompareText(Copy(Path, 1, Length(Dir) + 1), AddBackslash(Dir)) = 0;
end;

{ KRATOS processes whose program file is inside Dir. With Kill they are terminated.
  Returns their process ids as ",12,34,". }
function KratosProcesses(const Dir: String; Kill: Boolean): String;
var
  Locator, Service, Items, Item: Variant;
  Exe: String;
  I: Integer;
begin
  Result := ',';
  try
    Locator := CreateOleObject('WbemScripting.SWbemLocator');
    Service := Locator.ConnectServer('.', 'root\cimv2');
    Items := Service.ExecQuery('SELECT * FROM Win32_Process WHERE Name = ''kratos.exe'' OR Name = ''kratos.com''');
    for I := 0 to Items.Count - 1 do
    begin
      try
        Item := Items.ItemIndex(I);
        { null for processes this user may not inspect, e.g. an elevated one }
        if not VarIsNull(Item.ExecutablePath) then
        begin
          Exe := Item.ExecutablePath;
          if IsUnder(Exe, Dir) then
          begin
            Result := Result + IntToStr(Item.ProcessId) + ',';
            if Kill then
              Item.Terminate();
          end;
        end;
      except
        Log('KRATOS process skipped: ' + GetExceptionMessage);
      end;
    end;
  except
    Log('Cannot list processes: ' + GetExceptionMessage);
  end;
end;

{ A program file that cannot be opened for writing is still running. }
function InUse(const Path: String): Boolean;
var
  Stream: TFileStream;
begin
  Result := False;
  if not FileExists(Path) then
    Exit;
  try
    Stream := TFileStream.Create(Path, fmOpenReadWrite or fmShareDenyNone);
    Stream.Free;
  except
    Result := True;
  end;
end;

{ Full access is a scheduled task that starts a copy of KRATOS as administrator. The copy lives
  where only administrators can change it; versions before 0.2.6 started the installed file. }
function ProtectedDir: String;
begin
  Result := ExpandConstant('{commonpf64}\KRATOS Full Access');
end;

function FullAccessTaskUses(const Dir: String): Boolean;
var
  Service, Task: Variant;
  Xml: String;
begin
  Result := False;
  try
    Service := CreateOleObject('Schedule.Service');
    Service.Connect();
    Task := Service.GetFolder('\KRATOS').GetTask('FullAccess');
    Xml := Task.Xml;
    Result := Pos(Lowercase(AddBackslash(Dir)), Lowercase(Xml)) > 0;
  except
    { no such task }
  end;
end;

{ Full access was switched on from the installation in Dir: the first line of origin.txt says so. }
function FullAccessComesFrom(const Dir: String): Boolean;
var
  Origin: TArrayOfString;
begin
  Result := FullAccessTaskUses(Dir);
  if not Result and LoadStringsFromFile(ProtectedDir + '\origin.txt', Origin) then
    if GetArrayLength(Origin) > 0 then
      Result := IsUnder(Origin[0], Dir);
end;

{ Quit the HUD, then end what is left (MCP servers, a HUD that did not answer).
  Returns False while a program file is still locked, e.g. KRATOS runs as administrator. }
function CloseKratos(const Dir: String): Boolean;
var
  Wnd: HWND;
  Pid: DWORD;
  Id: String;
  I, ResultCode: Integer;
  Killed, Elevated: Boolean;
begin
  { With full access on, the HUD runs from the protected copy, as administrator. This setup
    usually may not look into or end that process; it can only ask it to quit. }
  Elevated := FullAccessComesFrom(Dir);
  Wnd := FindWindowByClassName(HudWindowClass);
  if Wnd <> 0 then
  begin
    GetWindowThreadProcessId(Wnd, Pid);
    Id := ',' + IntToStr(Pid) + ',';
    Elevated := Elevated and (Pos(Id, KratosProcesses(Dir, False)) = 0);
    if Elevated or (Pos(Id, KratosProcesses(Dir, False)) > 0) then
    begin
      HudWasRunning := True;
      PostMessage(Wnd, RegisterWindowMessage(QuitMessage), 0, 0);
      for I := 1 to 25 do
      begin
        if FindWindowByClassName(HudWindowClass) = 0 then
          Break;
        Sleep(200);
      end;
    end;
  end;

  Killed := KratosProcesses(Dir, True) <> ',';
  if FullAccessComesFrom(Dir) then
    Killed := (KratosProcesses(ProtectedDir, True) <> ',') or Killed;
  for I := 1 to 25 do
  begin
    if not (InUse(AddBackslash(Dir) + 'kratos.exe') or InUse(AddBackslash(Dir) + 'kratos.com')) then
      Break;
    Sleep(200);
  end;
  Result := not (InUse(AddBackslash(Dir) + 'kratos.exe') or InUse(AddBackslash(Dir) + 'kratos.com'));
  if Elevated and (FindWindowByClassName(HudWindowClass) <> 0) then
    Result := False;

  { a terminated HUD cannot restore the themed mouse cursor itself }
  if Killed and Result and FileExists(AddBackslash(Dir) + 'kratos.exe') then
    Exec(AddBackslash(Dir) + 'kratos.exe', 'cursor restore', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

function StillRunningMessage: String;
begin
  Result := 'KRATOS is still running. If it runs as administrator, hold Quit on the orb, then try again.';
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Tasks: String;
begin
  Result := '';
  if RegQueryStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{' + '{#AppGuid}' + '}_is1',
    'Inno Setup: Selected Tasks', Tasks) then
    HadStartupTask := Pos(',startup,', ',' + Tasks + ',') > 0;
  if not CloseKratos(ExpandConstant('{app}')) then
    Result := StillRunningMessage;
end;

{ Remove full access (the task and the protected copy) when it belongs to this installation.
  KRATOS does it itself: with the rights of an elevated uninstaller, or after asking for approval.
  A silent uninstall without those rights never prompts: it records what is left and carries on. }
procedure RemoveFullAccess(const Dir: String);
var
  ResultCode: Integer;
begin
  if not FullAccessComesFrom(Dir) then
    Exit;
  if IsAdmin or not UninstallSilent then
    Exec(AddBackslash(Dir) + 'kratos.exe', 'full-access off', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  if FullAccessTaskUses(Dir) or FullAccessTaskUses(ProtectedDir) then
    Exec(ExpandConstant('{sys}\schtasks.exe'), '/Delete /F /TN "KRATOS\FullAccess"', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  FullAccessLeft := FullAccessComesFrom(Dir);
  if FullAccessLeft then
    Log('Full access was not removed: that needs administrator rights.')
  else
    Log('Full access removed.');
end;

{ The last thing the user can read after an uninstall that had to leave the task behind. }
procedure ReportLeftover;
var
  Note, Data: String;
begin
  Note := 'KRATOS was uninstalled, but full access is still set up: removing it needs administrator rights.' + #13#10 +
    'Delete the task in a terminal opened as administrator:' + #13#10#13#10 +
    '    schtasks /Delete /F /TN "KRATOS\FullAccess"' + #13#10#13#10 +
    'and then delete this folder in Explorer:' + #13#10#13#10 +
    '    ' + ProtectedDir;
  Data := ExpandConstant('{userappdata}\Kratos');
  if DirExists(Data) then
  begin
    if SaveStringToFile(Data + '\uninstall-note.txt', Note + #13#10, False) then
      Log('Leftover hint written to ' + Data + '\uninstall-note.txt')
    else
      Log('Could not write the leftover hint.');
  end;
  Log(Note);
  if not UninstallSilent then
    MsgBox(Note, mbInformation, MB_OK);
end;

procedure RemoveStartupEntry(const Dir: String);
var
  Command: String;
begin
  if RegQueryStringValue(HKCU, RunKey, RunValue, Command) then
    if Pos(Lowercase(AddBackslash(Dir)), Lowercase(Command)) > 0 then
    begin
      RegDeleteValue(HKCU, RunKey, RunValue);
      RegDeleteValue(HKCU, ApprovedKey, RunValue);
    end;
end;

{ Upgrade with the sign-in task unticked: [Run] only ever switches it on. The entry stays when the
  task was not chosen before, because then the user switched it on inside KRATOS. }
procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and HadStartupTask and not WizardIsTaskSelected('startup') then
    RemoveStartupEntry(ExpandConstant('{app}'));
end;

{ KRATOS stores a trashed file as <time>-<name>. }
function OriginalName(const Trashed: String): String;
var
  I: Integer;
begin
  Result := Trashed;
  I := Pos('-', Trashed);
  if I > 1 then
    if StrToInt64Def(Copy(Trashed, 1, I - 1), -1) >= 0 then
      Result := Copy(Trashed, I + 1, Length(Trashed));
end;

{ Files KRATOS removed for the user wait in its trash, with the promise that they can be restored.
  Returns how many there are; Names gets the first few, one per line. }
function TrashedItems(const Data: String; var Names: String): Integer;
var
  Item: TFindRec;
begin
  Result := 0;
  Names := '';
  if FindFirst(Data + '\trash\*', Item) then
  try
    repeat
      if (Item.Name <> '.') and (Item.Name <> '..') and (CompareText(Item.Name, 'manifest.jsonl') <> 0) then
      begin
        Result := Result + 1;
        if Result <= 8 then
          Names := Names + '    ' + OriginalName(Item.Name) + #13#10;
      end;
    until not FindNext(Item);
  finally
    FindClose(Item);
  end;
end;

{ Move the trash to the desktop. The list of original places (manifest.jsonl) goes with it. }
function RescueTrash(const Data: String): Boolean;
var
  Wanted, Target: String;
  I: Integer;
begin
  Wanted := ExpandConstant('{userdesktop}') + '\Files deleted with KRATOS';
  Target := Wanted;
  I := 2;
  while DirExists(Target) or FileExists(Target) do
  begin
    Target := Wanted + ' (' + IntToStr(I) + ')';
    I := I + 1;
  end;
  Result := RenameFile(Data + '\trash', Target);
  if Result then
    Log('The KRATOS trash was moved to ' + Target)
  else
    Log('The KRATOS trash could not be moved to ' + Target);
end;

{ Delete the KRATOS data, never the user's own files: a trash that cannot be moved stays. }
procedure DeleteData(const Data: String);
var
  Item: TFindRec;
  Names: String;
begin
  if (TrashedItems(Data, Names) = 0) or RescueTrash(Data) then
  begin
    DelTree(Data, True, True, True);
    Exit;
  end;
  if FindFirst(Data + '\*', Item) then
  try
    repeat
      if (Item.Name <> '.') and (Item.Name <> '..') and (CompareText(Item.Name, 'trash') <> 0) then
        DelTree(Data + '\' + Item.Name, (Item.Attributes and FILE_ATTRIBUTE_DIRECTORY) <> 0, True, True);
    until not FindNext(Item);
  finally
    FindClose(Item);
  end;
  if not UninstallSilent then
    MsgBox('Your KRATOS data was deleted. The files you deleted with KRATOS could not be moved to the desktop; they are still in' + #13#10#13#10 +
      Data + '\trash', mbInformation, MB_OK);
end;

function DeleteDataQuestion(const Data: String): String;
var
  Count: Integer;
  Names: String;
begin
  Result := 'Also delete your KRATOS data?' + #13#10#13#10 +
    'Settings, memory, saved keys, voice profile, skills you taught, plugins, screenshots, the KRATOS browser profile (with its sign-ins) and logs in' + #13#10 +
    Data + #13#10#13#10;
  Count := TrashedItems(Data, Names);
  if Count = 1 then
    Result := Result + '1 file you deleted with KRATOS is still in its trash. It is not deleted: it moves to a folder on your desktop.' + #13#10 + Names + #13#10
  else if Count > 1 then
    Result := Result + IntToStr(Count) + ' files you deleted with KRATOS are still in its trash. They are not deleted: they move to a folder on your desktop.' + #13#10 + Names;
  if Count > 8 then
    Result := Result + '    and ' + IntToStr(Count - 8) + ' more' + #13#10;
  if Count > 1 then
    Result := Result + #13#10;
  Result := Result + 'This cannot be undone. Choose No to keep everything for a later reinstall.';
end;

{ /DELETEDATA answers the question for a silent uninstall, which keeps the data otherwise. }
function DeleteDataParam: Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), '/DELETEDATA') = 0 then
      Result := True;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Dir, Data: String;
  ResultCode: Integer;
begin
  Dir := ExpandConstant('{app}');
  if CurUninstallStep = usUninstall then
  begin
    while not CloseKratos(Dir) do
      if UninstallSilent or (MsgBox(StillRunningMessage, mbError, MB_RETRYCANCEL) <> IDRETRY) then
        Abort;
    if FileExists(AddBackslash(Dir) + 'kratos.exe') then
      Exec(AddBackslash(Dir) + 'kratos.exe', 'cursor restore', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
    RemoveFullAccess(Dir);
    RemoveStartupEntry(Dir);
  end
  else if CurUninstallStep = usPostUninstall then
  begin
    Data := ExpandConstant('{userappdata}\Kratos');
    if DirExists(Data) then
      if UninstallSilent then
      begin
        if DeleteDataParam then
          DeleteData(Data);
      end
      else if MsgBox(DeleteDataQuestion(Data), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
        DeleteData(Data);
  end;
  if (CurUninstallStep = usPostUninstall) and FullAccessLeft then
    ReportLeftover;
end;
