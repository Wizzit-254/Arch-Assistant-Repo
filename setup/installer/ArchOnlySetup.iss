; Arch Assistant Standalone Installer (Inno Setup 6)
; Single standalone EXE strictly under 2.0 GB — installs Arch + Canto/Fennec (Canto-Fennec-1.7B)
; + Lithos (Lithos-Math-1.5B IQ4_XS) + pedagogical & reasoning skills + Rust backend
; + standalone updater.exe + silent VC++ runtime into "<dir>\Arch".

#define MyAppName      "Arch"
#define MyAppVersion   "3.5.0"
#define MyAppPublisher "Trevor Kising'u"
#define SetupIcon      "..\..\Arch\Arch.ico"
#define RedistDir      "C:\Users\trevo\Downloads\Arch-Installer-Stage\redist"

[Setup]
AppId={{4C7E91A2-82F4-4B1A-9E31-ARCH00003400}}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
UninstallDisplayName=Arch
DefaultDirName={autopf}\Arch
DisableWelcomePage=no
DisableDirPage=no
AlwaysShowDirOnReadyPage=yes
DefaultGroupName=Arch
DisableProgramGroupPage=yes
AllowNoIcons=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DiskSpanning=no
Compression=lzma2
SolidCompression=no
WizardStyle=modern dynamic
ShowLanguageDialog=yes
ChangesAssociations=no
OutputDir=C:\Users\trevo\Downloads\Arch-Installer-Out
OutputBaseFilename=ArchAssistantSetup-x64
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

[Files]
; Core config & prompts (ships clean blank default Config.json — zero personal chats, preferences, or names)
Source: "..\..\setup\Config.default.json"; DestDir: "{app}"; DestName: "Config.json"; Flags: ignoreversion
Source: "..\..\models.json"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.md";   DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\prompts\*";   DestDir: "{app}\prompts"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\..\skills\*";    DestDir: "{app}\skills";  Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\..\docs\*";      DestDir: "{app}\docs";    Flags: ignoreversion recursesubdirs createallsubdirs; Excludes: "screenshots\*"
Source: "..\..\packaging\runtime-dependencies.json"; DestDir: "{app}\packaging"; Flags: ignoreversion
Source: "..\..\setup\Setup-Arch.ps1";      DestDir: "{app}\setup"; Flags: ignoreversion
Source: "..\..\setup\SETUP.cmd";           DestDir: "{app}\setup"; Flags: ignoreversion
Source: "..\..\setup\REMOVE-KEY.cmd";      DestDir: "{app}\setup"; Flags: ignoreversion
Source: "..\..\setup\nue.env.template";    DestDir: "{app}\setup"; Flags: ignoreversion
Source: "..\..\setup\README-PORTABLE.txt"; DestDir: "{app}\setup"; Flags: ignoreversion

; Arch Rust backend binaries (lean subset — no voice/Python needed)
Source: "..\..\backend\nue_engine.exe";     DestDir: "{app}\backend"; Flags: ignoreversion
Source: "..\..\backend\nue_secure.exe";     DestDir: "{app}\backend"; Flags: ignoreversion
Source: "..\..\backend\nue_system.exe";     DestDir: "{app}\backend"; Flags: ignoreversion
Source: "..\..\backend\nue_automation.exe"; DestDir: "{app}\backend"; Flags: ignoreversion
Source: "..\..\backend\updater.exe";        DestDir: "{app}\backend"; Flags: ignoreversion

; Local llama.cpp runtime + Canto/Fennec (Canto-Fennec-1.7B) + Lithos (Lithos-Math-1.5B IQ4_XS)
Source: "..\..\Nue\runtime\vision\*";                            DestDir: "{app}\Nue\runtime\vision";     Flags: ignoreversion recursesubdirs createallsubdirs; Excludes: "ggml-vulkan.dll"
Source: "..\..\Nue\runtime\models\llm\Canto-Fennec-1.7B.gguf";   DestDir: "{app}\Nue\runtime\models\llm"; Flags: ignoreversion
Source: "..\..\Nue\runtime\models\llm\Lithos-Math-1.5B.gguf";    DestDir: "{app}\Nue\runtime\models\llm"; Flags: ignoreversion

; Arch Electron desktop application (personal chats/logs/databases and redundant loose sources excluded; loaded from app.asar)
Source: "..\..\Arch\*"; DestDir: "{app}\Arch"; Flags: ignoreversion recursesubdirs createallsubdirs; Excludes: "chats.json,settings.json,*.db,*.sqlite,*.log,*.tmp,index.html,main.js,preload.js"

; Silent VC++ 2015-2022 x64 redistributable
Source: "{#RedistDir}\vc_redist.x64.exe"; DestDir: "{tmp}\redist"; Flags: deleteafterinstall nocompression

[Icons]
Name: "{autoprograms}\Arch"; Filename: "{app}\Arch\Arch.exe"; WorkingDir: "{app}\Arch"; IconFilename: "{app}\Arch\Arch.ico"
Name: "{autoprograms}\Update Arch"; Filename: "{app}\backend\updater.exe"; Parameters: "--app arch"; WorkingDir: "{app}\backend"; IconFilename: "{app}\Arch\Arch.ico"
Name: "{autodesktop}\Arch";  Filename: "{app}\Arch\Arch.exe"; WorkingDir: "{app}\Arch"; IconFilename: "{app}\Arch\Arch.ico"; Tasks: desktopicon

[Run]
Filename: "{tmp}\redist\vc_redist.x64.exe"; Parameters: "/install /quiet /norestart"; StatusMsg: "Installing Visual C++ runtime..."; Check: not HasVCRuntime; Flags: shellexec waituntilterminated
Filename: "powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\setup\Setup-Arch.ps1"" -Quick -SkipKey -NoShortcuts"; StatusMsg: "Configuring Arch backend..."; Flags: runhidden waituntilterminated
Filename: "{app}\Arch\Arch.exe"; Description: "Launch Arch"; Flags: nowait postinstall skipifsilent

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
