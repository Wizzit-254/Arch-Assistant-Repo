; Arch Assistant Setup - Inno Setup script
; Guided Tor-style offline wizard: language -> location -> install.

#define MyAppName        "Arch Assistant"
#define MyAppVersion     "1.0"
#define MyAppPublisher   "Trevor Mwengi Kising'u"
#define SetupIcon        "..\..\Arch\Arch.ico"
#define RedistDir        "C:\Users\trevo\Downloads\Arch-Installer-Stage\redist"

[Setup]
AppId={{8E0F7A12-BFB3-4FE8-B9A5-48FD50A15A9A}}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={autopf}\Arch Assistant
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
AllowNoIcons=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DiskSpanning=yes
DiskSliceSize=1900000000
SlicesPerDisk=1
Compression=lzma2/fast
SolidCompression=no
WizardStyle=modern
ShowLanguageDialog=yes
ChangesAssociations=no
OutputDir=C:\Users\trevo\Downloads\Arch-Installer-Out
OutputBaseFilename=ArchSetup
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

[CustomMessages]
SpaceRequired   = Space required: %1 GB
CopyingStatus   = Installing Arch Assistant...
RuntimeStatus   = Installing runtimes: %1
ConfigStatus    = Configuring...
ShortcutStatus  = Creating shortcuts...
DoneStatus      = Installation complete.
LaunchCheckbox  = &Launch Arch Assistant
MissingPayload  = The Arch-Assistant-App folder was not found next to this installer. Keep the folder and this installer together and run it again.
NoSpace         = There is not enough free space on this drive. Choose another folder.
RuntimeCacheDir = %TEMP%\archsetup_runtime
SetupLogFile    = %TEMP%\arch_setup.log

[Dirs]

[Files]
Source: "..\..\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs; Excludes: "src\target\*,*.log,*.tmp"
Source: "{#RedistDir}\*"; DestDir: "{tmp}\redist"; Flags: deleteafterinstall

[Icons]
Name: "{autoprograms}\Arch"; Filename: "{app}\Arch\Arch.exe"; WorkingDir: "{app}\Arch"; IconFilename: "{#SetupIcon}"
Name: "{autoprograms}\Nue"; Filename: "{app}\Nue\Nue.exe"; WorkingDir: "{app}\Nue"; IconFilename: "{#SetupIcon}"
Name: "{autodesktop}\Arch"; Filename: "{app}\Arch\Arch.exe"; WorkingDir: "{app}\Arch"; IconFilename: "{#SetupIcon}"
Name: "{autodesktop}\Nue"; Filename: "{app}\Nue\Nue.exe"; WorkingDir: "{app}\Nue"; IconFilename: "{#SetupIcon}"

[Run]
Filename: "{tmp}\redist\vc_redist.x64.exe"; Parameters: "/install /quiet /norestart"; StatusMsg: "Installing Microsoft Visual C++ Runtime..."; Check: not HasVCRuntime; Flags: waituntilterminated
Filename: "{tmp}\redist\python-3.12.10-amd64.exe"; Parameters: "/quiet InstallAllUsers=1 PrependPath=1 Include_test=0"; StatusMsg: "Installing Python 3.12..."; Check: not HasPython; Flags: waituntilterminated
Filename: "msiexec.exe"; Parameters: "/i ""{tmp}\redist\node-v20.18.1-x64.msi"" /qn /norestart"; StatusMsg: "Installing Node.js 20..."; Check: not HasNode; Flags: waituntilterminated
Filename: "{tmp}\redist\rustup-init.exe"; Parameters: "-y --default-toolchain stable --profile minimal"; StatusMsg: "Installing Rust toolchain..."; Check: not HasRust; Flags: waituntilterminated
Filename: "powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -File ""{app}\setup\Setup-Arch.ps1"" -Quick -SkipKey"; StatusMsg: "{cm:ConfigStatus}"; Flags: runhidden waituntilterminated
Filename: "{app}\Arch\Arch.exe"; Description: "Launch Arch"; Flags: nowait postinstall skipifsilent
Filename: "{app}\Nue\Nue.exe"; Description: "Launch Nue"; Flags: nowait postinstall skipifsilent unchecked

[Code]
function HasVCRuntime(): Boolean;
begin
  Result := FileExists(ExpandConstant('{sys}\vcruntime140.dll')) and FileExists(ExpandConstant('{sys}\vcruntime140_1.dll'));
end;

function HasPython(): Boolean;
begin
  Result := FileExists(ExpandConstant('{pf}\Python312\python.exe')) or
            FileExists(ExpandConstant('{localappdata}\Programs\Python\Python312\python.exe'));
end;

function HasNode(): Boolean;
begin
  Result := FileExists(ExpandConstant('{pf}\nodejs\node.exe'));
end;

function HasRust(): Boolean;
begin
  Result := FileExists(ExpandConstant('{%USERPROFILE}\.cargo\bin\cargo.exe'));
end;
