; Arch Assistant Setup - Inno Setup 6 Guided Installer (v3.1.0)
; Bundles Arch (hardened Electron + Rust backends), Nue (frozen PySide6 + Moonshine 123M STT + Kokoro-82M 10-voice TTS),
; Microsoft-signed VC++ Redistributable, and optional Ollama offline model packs (zero dev toolchains required!).

#define MyAppName        "Arch Assistant"
#define MyAppVersion     "3.2.0"
#define MyAppPublisher   "Trevor Mwengi Kising'u"
#define SetupIcon        "..\..\Arch\Arch.ico"
#define NueIcon          "..\..\Nue\assets\brand\Nue.ico"
#define RedistDir        "C:\Users\trevo\Downloads\Arch-Installer-Stage\redist"
#define ModelsReleaseBase "https://github.com/Wizzit-254/Arch-Assistant-Repo/releases/download/v3.0.0/"

[Setup]
AppId={{8E0F7A12-BFB3-4FE8-B9A5-48FD50A15A9A}}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={autopf}\Arch Assistant
DisableDirPage=no
AlwaysShowDirOnReadyPage=yes
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
AllowNoIcons=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
Compression=lzma2/fast
SolidCompression=no
WizardStyle=modern dynamic
ShowLanguageDialog=yes
ChangesAssociations=no
OutputDir=C:\Users\trevo\Downloads\Arch-Installer-Out
OutputBaseFilename=ArchAssistantSetup
SetupIconFile={#SetupIcon}
UninstallIconFile={#SetupIcon}

[Languages]
Name: "english";   MessagesFile: "compiler:Default.isl"
Name: "swahili";   MessagesFile: "lang\swahili.isl"
Name: "french";    MessagesFile: "lang\French.isl"
Name: "spanish";   MessagesFile: "lang\Spanish.isl"
Name: "german";    MessagesFile: "lang\German.isl"
Name: "portuguese";MessagesFile: "lang\Portuguese.isl"
Name: "russian";   MessagesFile: "lang\Russian.isl"
Name: "chinesesimplified"; MessagesFile: "lang\ChineseSimplified.isl"

[Files]
Source: "..\..\Config.json"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\models.json"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\prompts\*"; DestDir: "{app}\prompts"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\..\docs\*"; DestDir: "{app}\docs"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\..\packaging\runtime-dependencies.json"; DestDir: "{app}\packaging"; Flags: ignoreversion
Source: "..\..\Arch\*"; DestDir: "{app}\Arch"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\..\backend\*"; DestDir: "{app}\backend"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\..\setup\*"; DestDir: "{app}\setup"; Flags: ignoreversion recursesubdirs createallsubdirs; Excludes: "*.log,*.tmp"
Source: "..\..\Nue\*"; DestDir: "{app}\Nue"; Flags: ignoreversion recursesubdirs createallsubdirs; Excludes: "cache\*,runtime\models\llm\*.Modelfile"
Source: "..\..\ollama\*"; DestDir: "{app}\ollama"; Flags: ignoreversion recursesubdirs createallsubdirs; Excludes: "models\*"
Source: "{#RedistDir}\vc_redist.x64.exe"; DestDir: "{tmp}\redist"; Flags: deleteafterinstall

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "offlinemodels"; Description: "Download optional offline LLM pack (Terra 5.3 / Chen-Instruct 3 / Fable 5.1)"; GroupDescription: "Offline Models"

[Icons]
Name: "{autoprograms}\Arch"; Filename: "{app}\Arch\Arch.exe"; WorkingDir: "{app}\Arch"; IconFilename: "{#SetupIcon}"
Name: "{autoprograms}\Nue"; Filename: "{app}\Nue\Nue.exe"; WorkingDir: "{app}\Nue"; IconFilename: "{#NueIcon}"
Name: "{autodesktop}\Arch"; Filename: "{app}\Arch\Arch.exe"; WorkingDir: "{app}\Arch"; IconFilename: "{#SetupIcon}"; Tasks: desktopicon
Name: "{autodesktop}\Nue"; Filename: "{app}\Nue\Nue.exe"; WorkingDir: "{app}\Nue"; IconFilename: "{#NueIcon}"; Tasks: desktopicon

[Run]
Filename: "{tmp}\redist\vc_redist.x64.exe"; Parameters: "/install /quiet /norestart"; StatusMsg: "Installing Microsoft Visual C++ Runtime..."; Check: not HasVCRuntime; Flags: waituntilterminated
Filename: "{tmp}\OllamaModelsSetup.exe"; Parameters: "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /DIR=""{app}"""; StatusMsg: "Installing offline AI models..."; Check: WizardIsTaskSelected('offlinemodels') and FileExists(ExpandConstant('{tmp}\OllamaModelsSetup.exe')); Flags: waituntilterminated
Filename: "powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -File ""{app}\setup\Setup-Arch.ps1"" -Quick -SkipKey"; StatusMsg: "Configuring Arch Assistant..."; Flags: runhidden waituntilterminated
Filename: "{app}\Arch\Arch.exe"; Description: "Launch Arch"; Flags: nowait postinstall skipifsilent
Filename: "{app}\Nue\Nue.exe"; Description: "Launch Nue"; Flags: nowait postinstall skipifsilent unchecked

[Code]
var
  DownloadPage: TDownloadWizardPage;

function HasVCRuntime(): Boolean;
begin
  Result := FileExists(ExpandConstant('{sys}\vcruntime140.dll')) and FileExists(ExpandConstant('{sys}\vcruntime140_1.dll'));
end;

function OnDownloadProgress(const Url, FileName: String; const Progress, ProgressMax: Int64): Boolean;
begin
  if ProgressMax <> 0 then
    Log(Format('  %d of %d bytes done.', [Progress, ProgressMax]))
  else
    Log(Format('  %d bytes done.', [Progress]));
  Result := True;
end;

procedure InitializeWizard;
begin
  DownloadPage := CreateDownloadPage(SetupMessage(msgWizardPreparing), SetupMessage(msgPreparingDesc), @OnDownloadProgress);
end;

function NextButtonClick(CurPageID: Integer): Boolean;
begin
  if (CurPageID = wpReady) and WizardIsTaskSelected('offlinemodels') then begin
    DownloadPage.Clear;
    DownloadPage.Add('{#ModelsReleaseBase}OllamaModelsSetup.exe', 'OllamaModelsSetup.exe', '');
    DownloadPage.Add('{#ModelsReleaseBase}OllamaModelsSetup-1.bin', 'OllamaModelsSetup-1.bin', '');
    DownloadPage.Add('{#ModelsReleaseBase}OllamaModelsSetup-2.bin', 'OllamaModelsSetup-2.bin', '');
    DownloadPage.Show;
    try
      try
        DownloadPage.Download;
        Result := True;
      except
        if DownloadPage.AbortedByUser then
          Log('Aborted by user.')
        else
          SuppressibleMsgBox(AddPeriod(GetExceptionMessage) + #13#10 + 'You can also uncheck Offline Models to install offline without downloading model packs.', mbInformation, MB_OK, IDOK);
        Result := False;
      end;
    finally
      DownloadPage.Hide;
    end;
  end else
    Result := True;
end;
