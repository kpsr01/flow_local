#ifndef AppVersion
#define AppVersion "2.2.0"
#endif
#define AppName "FlowLocal"
#define AppPublisher "FlowLocal"
#define AppExeName "flowlocal.exe"
#define AppId "{{C9329BA4-50BA-41F2-A88F-7A88223BEE9E}"

[Setup]
AppId={#AppId}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
UninstallDisplayName={#AppName}
DefaultDirName={localappdata}\Programs\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\artifacts\installer
OutputBaseFilename=FlowLocal-{#AppVersion}-win-x64-setup
Compression=lzma2
SolidCompression=yes
UninstallDisplayIcon={app}\app\{#AppExeName}
CloseApplications=yes
RestartApplications=no
UsePreviousTasks=yes
WizardStyle=modern

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Messages]
WelcomeLabel2=This will install [name/ver], a fast, private, local push-to-talk dictation app.%n%nSpeech recognition and neural speech cleanup run 100% locally on CPU with Peel Listen 1 and "S1-mini" by Superwhisper. Models download once on first launch.
SelectDirDesc=Where should FlowLocal be installed?
FinishedLabelNoIcons=[name] has been installed. Hold Ctrl+Win to dictate into any window.
FinishedLabel=[name] has been installed. Hold Ctrl+Win to dictate into any window.

[Tasks]
Name: "startup"; Description: "Start FlowLocal automatically when I sign in"; \
    GroupDescription: "Startup:"; Flags: checkedonce
Name: "desktopicon"; Description: "Create a &desktop shortcut"; \
    GroupDescription: "Additional icons:"; Flags: unchecked

[Files]
Source: "..\artifacts\publish\win-x64\*"; DestDir: "{app}\app"; Flags: ignoreversion recursesubdirs createallsubdirs

[InstallDelete]
Type: filesandordirs; Name: "{app}\app"
; Clean up retired models from older FlowLocal versions.
Type: files; Name: "{localappdata}\FlowLocal\Models\encoder.int8.onnx"
Type: files; Name: "{localappdata}\FlowLocal\Models\decoder_joint.int8.onnx"
Type: files; Name: "{localappdata}\FlowLocal\Models\tokenizer.model"
Type: files; Name: "{localappdata}\FlowLocal\Models\diar_streaming_sortformer_4spk-v2.1.onnx"
Type: files; Name: "{localappdata}\FlowLocal\Models\ecapa-speaker-v1.onnx"
Type: files; Name: "{localappdata}\FlowLocal\Models\fbank-80x201-f32.bin"
Type: files; Name: "{localappdata}\FlowLocal\user-embedding.json"
Type: files; Name: "{localappdata}\FlowLocal\Models\s1-mini-q4_k_m.gguf"
Type: files; Name: "{localappdata}\FlowLocal\Models\mumble-cleanup-2stage-q4_0.gguf"
Type: filesandordirs; Name: "{localappdata}\FlowLocal\Models\moonshine-streaming-medium"
Type: filesandordirs; Name: "{localappdata}\FlowLocal\Models\canary-180m-flash-gguf"
Type: files; Name: "{localappdata}\FlowLocal\Models\sotto-cleanup-lfm25-350m-q4_k_m.gguf"
Type: files; Name: "{localappdata}\FlowLocal\Models\nemotron-speech-streaming-en-0.6b-Q4_K_M.gguf"
Type: files; Name: "{localappdata}\FlowLocal\Models\LFM2.5-1.2B-Instruct-QAD-Q4_0.gguf"
Type: files; Name: "{localappdata}\FlowLocal\Models\LFM2.5-1.2B-Instruct-DSpark-Q4_K_M.gguf"

[UninstallDelete]
Type: filesandordirs; Name: "{localappdata}\FlowLocal"

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\app\{#AppExeName}"; IconFilename: "{app}\app\{#AppExeName}"; IconIndex: 0; AppUserModelID: "FlowLocal.App"
Name: "{group}\Uninstall {#AppName}"; Filename: "{uninstallexe}"
Name: "{userdesktop}\{#AppName}"; Filename: "{app}\app\{#AppExeName}"; Tasks: desktopicon
Name: "{userstartup}\{#AppName}"; Filename: "{app}\app\{#AppExeName}"; Tasks: startup

[Run]
Filename: "{app}\app\{#AppExeName}"; Description: "Launch {#AppName} now"; \
    Flags: nowait postinstall skipifsilent
Filename: "{app}\app\{#AppExeName}"; Flags: nowait skipifnotsilent
