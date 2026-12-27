; Nue Desktop Companion Standalone Installer (Inno Setup 6)
; Single standalone EXE strictly under 2.0 GB — installs Nue + autonomous desktop agent
; + Nue-Vision-0.8B Vision + Kokoro-82M TTS + Parakeet STT + Silero VAD + native helper
; + standalone updater.exe + silent VC++ runtime into "<dir>\Nue".

#define MyAppName      "Nue"
#define MyAppVersion   "3.5.0"
#define MyAppPublisher "Trevor Kising'u"
#define SetupIcon      "..\..\Nue\assets\brand\Nue.ico"
#define RedistDir      "C:\Users\trevo\Downloads\Arch-Installer-Stage\redist"

[Setup]
AppId={{7B2A44D9-91E2-4C88-A104-NUE000003400}}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
UninstallDisplayName=Nue
DefaultDirName={autopf}\Nue
DisableWelcomePage=no
DisableDirPage=no
AlwaysShowDirOnReadyPage=yes
DefaultGroupName=Nue
DisableProgramGroupPage=yes
AllowNoIcons=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DiskSpanning=no
Compression=lzma2/fast
SolidCompression=no
WizardStyle=modern dynamic
ShowLanguageDialog=yes
ChangesAssociations=no
ChangesEnvironment=yes
OutputDir=C:\Users\trevo\Downloads\Arch-Installer-Out
OutputBaseFilename=NueSetup-x64
SetupIconFile={#SetupIcon}
UninstallIconFile={#SetupIcon}

[Languages]
Name: "english";           MessagesFile: "compiler:Default.isl"
Name: "swahili";           MessagesFile: "lang\swahili.isl"
Name: "french";            MessagesFile: "lang\French.isl"
Name: "spanish";           MessagesFile: "lang\Spanish.isl"
Name: "german";            MessagesFile: "lang\German.isl"
Name: "portuguese";        MessagesFile: "lang\Portuguese.isl"
Name: "russian";           MessagesFile: "lang\Russian.isl"
Name: "chinesesimplified"; MessagesFile: "lang\ChineseSimplified.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "nuestartup";  Description: "Launch Nue automatically when Windows starts"; GroupDescription: "Startup"; Flags: unchecked

[Files]
; Core config & prompts (ships clean blank default Config.json — zero personal chats, preferences, or names)
Source: "..\..\setup\Config.default.json"; DestDir: "{app}"; DestName: "Config.json"; Flags: ignoreversion
Source: "..\..\models.json"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.md";   DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\prompts\*";   DestDir: "{app}\prompts"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\..\docs\*";      DestDir: "{app}\docs";    Flags: ignoreversion recursesubdirs createallsubdirs; Excludes: "screenshots\*"
Source: "..\..\setup\Setup-Arch.ps1";      DestDir: "{app}\setup"; Flags: ignoreversion
Source: "..\..\setup\SETUP.cmd";           DestDir: "{app}\setup"; Flags: ignoreversion
Source: "..\..\setup\REMOVE-KEY.cmd";      DestDir: "{app}\setup"; Flags: ignoreversion
Source: "..\..\setup\nue.env.template";    DestDir: "{app}\setup"; Flags: ignoreversion

; Rust engine + native helper + security/automation binaries
Source: "..\..\backend\nue_engine.exe";     DestDir: "{app}\backend"; Flags: ignoreversion
Source: "..\..\backend\nue_helper.exe";     DestDir: "{app}\backend"; Flags: ignoreversion
Source: "..\..\backend\nue_secure.exe";     DestDir: "{app}\backend"; Flags: ignoreversion
Source: "..\..\backend\nue_system.exe";     DestDir: "{app}\backend"; Flags: ignoreversion
Source: "..\..\backend\nue_automation.exe";  DestDir: "{app}\backend"; Flags: ignoreversion
Source: "..\..\backend\nue_tts.exe";         DestDir: "{app}\backend"; Flags: ignoreversion
Source: "..\..\backend\updater.exe";         DestDir: "{app}\backend"; Flags: ignoreversion
Source: "..\..\backend\kokoro_tts_server.py"; DestDir: "{app}\backend"; Flags: ignoreversion
Source: "..\..\src\nue_agent\*";             DestDir: "{app}\src\nue_agent"; Flags: ignoreversion recursesubdirs createallsubdirs; Excludes: "__pycache__\*,*.pyc,tests\*"

; Local llama.cpp runtime + Nue-Vision-0.8B Vision + Silero VAD + Kokoro FP32 + Parakeet STT
Source: "..\..\Nue\runtime\vision\*";                                DestDir: "{app}\Nue\runtime\vision";          Flags: ignoreversion recursesubdirs createallsubdirs; Excludes: "ggml-vulkan.dll"
Source: "..\..\Nue\runtime\models\silero_vad.onnx";                  DestDir: "{app}\Nue\runtime\models";          Flags: ignoreversion
Source: "..\..\Nue\runtime\models\llm\Nue-Vision-0.8B.gguf";     DestDir: "{app}\Nue\runtime\models\llm";      Flags: ignoreversion
Source: "..\..\Nue\runtime\models\llm-vision\Nue-Vision-0.8B-mmproj.gguf"; DestDir: "{app}\Nue\runtime\models\llm-vision"; Flags: ignoreversion
Source: "..\..\Nue\runtime\speech\kokoro\kokoro-v1.0.onnx";          DestDir: "{app}\Nue\runtime\speech\kokoro";   Flags: ignoreversion
Source: "..\..\Nue\runtime\speech\kokoro\voices-v1.0.bin";           DestDir: "{app}\Nue\runtime\speech\kokoro";   Flags: ignoreversion
Source: "..\..\Nue\runtime\speech\parakeet\*";                       DestDir: "{app}\Nue\runtime\speech\parakeet"; Flags: ignoreversion recursesubdirs createallsubdirs
; Self-contained portable Python 3.12 runtime + backend packages (packed as single zip for fast install; extracted silently in [Run])
Source: "C:\Users\trevo\Downloads\Arch-Installer-Stage\python-bundle.zip"; DestDir: "{tmp}\py"; Flags: deleteafterinstall nocompression

; Frozen Nue desktop application (personal cache/memory/secure/chats/history excluded)
Source: "..\..\Nue\*"; DestDir: "{app}\Nue"; Flags: ignoreversion recursesubdirs createallsubdirs; Excludes: "runtime\*,cache\*,memory\*,secure\*,_internal\*,*.log,*.tmp,*.db,*.sqlite,chats.json,history.json,routines.json,settings.json"

; Silent VC++ 2015-2022 x64 redistributable
Source: "{#RedistDir}\vc_redist.x64.exe"; DestDir: "{tmp}\redist"; Flags: deleteafterinstall nocompression

[Icons]
Name: "{autoprograms}\Nue"; Filename: "{app}\Nue\Nue.exe"; WorkingDir: "{app}\Nue"; IconFilename: "{app}\Nue\assets\brand\Nue.ico"
Name: "{autoprograms}\Update Nue"; Filename: "{app}\backend\updater.exe"; Parameters: "--app nue"; WorkingDir: "{app}\backend"; IconFilename: "{app}\Nue\assets\brand\Nue.ico"
Name: "{autodesktop}\Nue";  Filename: "{app}\Nue\Nue.exe"; WorkingDir: "{app}\Nue"; IconFilename: "{app}\Nue\assets\brand\Nue.ico"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Nue"; ValueData: """{app}\Nue\Nue.exe"""; Flags: uninsdeletevalue; Tasks: nuestartup
Root: HKCU; Subkey: "Environment"; ValueType: string; ValueName: "NEXUS_DISCORD_URL"; ValueData: "none"; Flags: uninsdeletevalue

[Run]
Filename: "{tmp}\redist\vc_redist.x64.exe"; Parameters: "/install /quiet /norestart"; StatusMsg: "Installing Visual C++ runtime..."; Check: not HasVCRuntime; Flags: shellexec waituntilterminated
Filename: "powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -Command ""Remove-Item '{app}\Nue\runtime\python' -Recurse -Force -ErrorAction SilentlyContinue; Add-Type -AssemblyName System.IO.Compression.FileSystem; [System.IO.Compression.ZipFile]::ExtractToDirectory('{tmp}\py\python-bundle.zip', '{app}\Nue\runtime\python')"""; StatusMsg: "Setting up Python runtime for Nue backend..."; Flags: runhidden waituntilterminated
Filename: "powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\setup\Setup-Arch.ps1"" -Quick -SkipKey -NoShortcuts"; StatusMsg: "Configuring Nue backend..."; Flags: runhidden waituntilterminated
Filename: "{app}\Nue\Nue.exe"; Description: "Launch Nue"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: filesandordirs; Name: "{app}\Nue\runtime\python"

[Code]
function HasVCRuntime: Boolean;
var
  Installed: Cardinal;
begin
  Result := RegQueryDWordValue(HKLM, 'SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64', 'Installed', Installed)
            and (Installed = 1);
  if not Result then
    Result := FileExists(ExpandConstant('{sys}\vcruntime140.dll')) and FileExists(ExpandConstant('{sys}\msvcp140.dll'));
end;
