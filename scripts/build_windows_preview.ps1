# Build the Narwhal 3D Windows x86_64 native-host engineering package (A3).
# Run from ordinary 64-bit PowerShell on Windows after the collector reports the toolchain
# ready. Every component is a Rust/MSVC native build: the modeling host narwhal-host.exe
# (features exact + dialogs, proven by its --build-features marker), the welcome
# supervisor, the launcher's native components and the cores. No runtime interpreter is
# built, bundled or executed.
#
# The engineering ZIP and the built host are returned on the Desktop. The release host
# assembler then runs:
#   narwhal-source-tools windows-release assemble --engineering-zip <zip> --native-host
#     <narwhal-host.exe> ... (see native/source_tools/src/windows_assemble.rs)
#
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\build_windows_preview.ps1 `
#     -NarwhalRevision <40-character-public-commit> -OcctInclude <dir> -OcctLib <dir>
[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)]
    [ValidatePattern('^[0-9a-f]{40}$')]
    [string]$NarwhalRevision,
    [ValidatePattern('^0\.4\.[0-9]+$')]
    [string]$Version = "0.4.15",
    [string]$Workspace = "C:\Narwhal3D-build",
    [ValidateRange(1, 8)][int]$Jobs = 4,
    # The pinned OCCT 8.0.1 SDK (headers + MSVC import libraries and DLLs) the exact
    # kernel links; the same kernel version the Linux bundle ships.
    [Parameter(Mandatory=$true)][string]$OcctInclude,
    [Parameter(Mandatory=$true)][string]$OcctLib,
    [Parameter(Mandatory=$true)][string]$OcctSource
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = "Stop"
if ([Environment]::OSVersion.Platform -ne 'Win32NT' -or -not [Environment]::Is64BitProcess) {
    throw 'build_windows_preview.ps1 requires a 64-bit Windows host'
}

$NarwhalRepository = "https://github.com/ContributionRich/Narwhal3D.git"
$Toolchain = "1.95.0"
$Target = "x86_64-pc-windows-msvc"
# narwhal_host/src/build_features.rs RELEASE_MARKER; the verifier checks the same bytes.
$HostReleaseMarker = "NARWHAL_HOST_BUILD_FEATURES_V1=exact,dialogs;"

if ($Workspace.Contains(" ")) { throw "The Windows build path cannot contain spaces: $Workspace" }
New-Item -ItemType Directory -Path $Workspace -Force | Out-Null
$Desktop = [Environment]::GetFolderPath("Desktop")
$Stamp = (Get-Date).ToUniversalTime().ToString("yyyyMMdd-HHmmss")
$ReturnDirectory = Join-Path $Desktop "Narwhal3D-Windows-Native-$Stamp"
New-Item -ItemType Directory -Path $ReturnDirectory | Out-Null
$LogPath = Join-Path $ReturnDirectory "windows-build.log"
$ResultPath = Join-Path $ReturnDirectory "windows-build-result.json"

function Log([string]$Message) {
    $Line = (Get-Date -Format "yyyy-MM-dd HH:mm:ss") + "  " + $Message
    Write-Host $Line
    Add-Content -LiteralPath $LogPath -Value $Line -Encoding UTF8
}

$script:Phase = "initialization"
trap {
    $FailureMessage = $_.Exception.Message
    try {
        Log ("FAILED phase " + $script:Phase + ": " + $FailureMessage)
        [ordered]@{
            schema = 1; product = "Narwhal 3D"; target = "windows-x86_64-native-engineering"
            completed = $false; failed_phase = $script:Phase; error = $FailureMessage
            version = $Version; narwhal_revision = $NarwhalRevision; uploaded = $false
        } | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $ResultPath -Encoding UTF8
    } catch { }
    Write-Host ("Build stopped during " + $script:Phase + ". Return the Desktop build folder.") -ForegroundColor Red
    exit 2
}

function Run-Native([string]$Program, [string[]]$Arguments, [string]$Purpose,
                    [string]$WorkingDirectory = "") {
    $script:Phase = $Purpose
    Log ("START " + $Purpose + ": " + $Program + " " + ($Arguments -join " "))
    if ($WorkingDirectory) { Push-Location -LiteralPath $WorkingDirectory }
    try {
        & $Program @Arguments 2>&1 | ForEach-Object { Log ([string]$_) }
        $Code = $LASTEXITCODE
    } finally {
        if ($WorkingDirectory) { Pop-Location }
    }
    if ($Code -ne 0) { throw "$Purpose failed with exit code $Code" }
    Log ("DONE " + $Purpose)
}

function Capture-Native([string]$Program, [string[]]$Arguments, [string]$Purpose) {
    $script:Phase = $Purpose
    $Lines = @(& $Program @Arguments 2>&1 | ForEach-Object { [string]$_ })
    if ($LASTEXITCODE -ne 0) { throw "$Purpose failed with exit code $LASTEXITCODE" }
    return $Lines
}

function Sha256([string]$Path) {
    (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant()
}

foreach ($Directory in @($OcctInclude, $OcctLib, $OcctSource)) {
    if (-not (Test-Path -LiteralPath $Directory -PathType Container)) { throw "OCCT directory is missing: $Directory" }
}
$Git = (Get-Command git.exe -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
$Cmd = Join-Path $env:SystemRoot "System32\cmd.exe"
$CargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
$Rustup = Join-Path $CargoBin "rustup.exe"
$Cargo = Join-Path $CargoBin "cargo.exe"
foreach ($Tool in @($Rustup, $Cargo)) {
    if (-not (Test-Path -LiteralPath $Tool -PathType Leaf)) { throw "Required Rust tool is missing: $Tool" }
}
Run-Native $Rustup @("target", "add", $Target, "--toolchain", $Toolchain) "install pinned native target"

$VsWhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
if (-not (Test-Path -LiteralPath $VsWhere -PathType Leaf)) { throw "vswhere.exe is required to find Visual Studio C++ tools" }
$VisualStudioRoot = [string](@(& $VsWhere -latest -version '[17.0,18.0)' -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath) | Select-Object -First 1)
if (-not $VisualStudioRoot) { throw "Visual Studio C++ build tools not found (vcvars64.bat)." }
$Vcvars64 = Join-Path $VisualStudioRoot "VC\Auxiliary\Build\vcvars64.bat"
$CargoWrapper = Join-Path $Workspace "run_cargo_with_msvc.cmd"
@"
@echo off
call "$Vcvars64" >nul
if errorlevel 1 exit /b 1
"$Cargo" +$Toolchain %*
exit /b %errorlevel%
"@ | Set-Content -LiteralPath $CargoWrapper -Encoding ASCII

# Script-owned public checkout at the requested revision.
$NarwhalSource = Join-Path $Workspace "narwhal-source"
if (-not (Test-Path -LiteralPath (Join-Path $NarwhalSource ".git") -PathType Container)) {
    Run-Native $Git @("clone", "--filter=blob:none", $NarwhalRepository, $NarwhalSource) "clone Narwhal source"
}
Run-Native $Git @("-C", $NarwhalSource, "fetch", "origin", $NarwhalRevision) "fetch requested revision"
Run-Native $Git @("-C", $NarwhalSource, "reset", "--hard", $NarwhalRevision) "reset script-owned Narwhal clone"
Run-Native $Git @("-C", $NarwhalSource, "clean", "-ffd") "clean script-owned Narwhal clone"

function Build-Crate([string]$Crate, [string[]]$Extra = @()) {
    $Manifest = Join-Path $NarwhalSource "native\$Crate\Cargo.toml"
    $Arguments = @("/d", "/c", $CargoWrapper, "build", "--release", "--locked", "--jobs", "$Jobs",
                   "--manifest-path", $Manifest, "--target", $Target) + $Extra
    Run-Native $Cmd $Arguments "build $Crate with pinned Rust MSVC" $NarwhalSource
    return (Join-Path $NarwhalSource "native\$Crate\target\$Target\release")
}

$env:NARWHAL_OCCT_INCLUDE_DIR = $OcctInclude
$env:NARWHAL_OCCT_LIB_DIR = $OcctLib
$env:NARWHAL_OCCT_SOURCE_DIR = $OcctSource

$PackageName = "Narwhal_3D-$Version-Windows-x86_64"
$PackageDirectory = Join-Path $ReturnDirectory $PackageName
$ApplicationDirectory = Join-Path $PackageDirectory "app"
$NativeDirectory = Join-Path $ApplicationDirectory "runtime\windows-x86_64\bin"
$AdjacentDirectory = Join-Path $ApplicationDirectory "narwhal3d\native"
New-Item -ItemType Directory -Path $NativeDirectory -Force | Out-Null
New-Item -ItemType Directory -Path $AdjacentDirectory -Force | Out-Null
foreach ($File in @("LICENSE", "THIRD_PARTY_NOTICES", "CHANGELOG.md", "STATUS.md")) {
    Copy-Item -LiteralPath (Join-Path $NarwhalSource $File) -Destination $ApplicationDirectory
}
Copy-Item -LiteralPath (Join-Path $NarwhalSource "licenses") -Destination $ApplicationDirectory -Recurse

# The modeling host: exact kernel + native file dialogs, refused unless its marker says so.
$HostBuilt = Join-Path (Build-Crate "narwhal_host" @("--features", "exact,dialogs")) "narwhal-host.exe"
$HostTarget = Join-Path $NativeDirectory "narwhal-host.exe"
Copy-Item -LiteralPath $HostBuilt -Destination $HostTarget
$HostFeatures = (@(Capture-Native $HostTarget @("--build-features") "read native host build features") -join "`n").Trim()
if ($HostFeatures -ne $HostReleaseMarker) {
    throw "narwhal-host.exe is not an exact + dialogs release build: $HostFeatures"
}
Copy-Item -LiteralPath $HostTarget -Destination (Join-Path $ReturnDirectory "narwhal-host.exe")

foreach ($Component in @(
    @("welcome", "narwhal-welcome.exe", $NativeDirectory),
    @("cdr_core", "narwhal_cdr_core.dll", $NativeDirectory),
    @("cdr_multiversion", "narwhal-cdr-multiversion.exe", $NativeDirectory),
    @("application_core", "narwhal_application_core.dll", $NativeDirectory),
    @("ui_core", "narwhal_ui_core.dll", $NativeDirectory),
    @("picture_trace", "narwhal-picture-trace.exe", $NativeDirectory),
    @("library_core", "narwhal-library-core.exe", $NativeDirectory),
    @("document_core", "narwhal-document-core.exe", $NativeDirectory),
    @("converter_supervisor", "narwhal-converter-supervisor.exe", $NativeDirectory),
    @("automation_core", "narwhal_automation.dll", $NativeDirectory),
    @("pure_core", "narwhal_pure_core.dll", $AdjacentDirectory),
    @("selection_core", "narwhal_selection_core.dll", $AdjacentDirectory),
    @("platform_core", "narwhal_platform_core.dll", $AdjacentDirectory),
    @("geometry_core", "narwhal_geometry_core.dll", $AdjacentDirectory)
)) {
    $Built = Join-Path (Build-Crate $Component[0]) $Component[1]
    Copy-Item -LiteralPath $Built -Destination (Join-Path $Component[2] $Component[1])
}
foreach ($Shared in @("narwhal_application_core.dll", "narwhal_ui_core.dll")) {
    Copy-Item -LiteralPath (Join-Path $NativeDirectory $Shared) -Destination (Join-Path $AdjacentDirectory $Shared)
}
# The exact kernel's OCCT DLLs sit beside the host (the Windows loader searches there first).
Get-ChildItem -LiteralPath $OcctLib -Filter "*.dll" -File | ForEach-Object {
    Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $NativeDirectory $_.Name)
}
Copy-Item -LiteralPath (Join-Path $NarwhalSource "native\application_core\OPENNURBS_LICENSE") `
    -Destination (Join-Path $ApplicationDirectory "licenses\application_core-OPENNURBS.txt")

$DocumentVersion = (@(Capture-Native (Join-Path $NativeDirectory "narwhal-document-core.exe") @("--version") "verify native document-core protocol") -join "`n").Trim()
if ($DocumentVersion -ne "narwhal-document-core 1") { throw "Native document core has the wrong protocol" }

$script:Phase = "archive"
$PackageZip = Join-Path $Desktop ($PackageName + "-engineering.zip")
if (Test-Path -LiteralPath $PackageZip) { Remove-Item -LiteralPath $PackageZip -Force }
Compress-Archive -LiteralPath $PackageDirectory -DestinationPath $PackageZip -CompressionLevel Optimal
[ordered]@{
    schema = 1
    product = "Narwhal 3D"
    target = "windows-x86_64-native-engineering"
    completed = $true
    version = $Version
    narwhal_revision = $NarwhalRevision
    host_build_features = $HostFeatures
    host_sha256 = (Sha256 $HostTarget)
    engineering_zip_sha256 = (Sha256 $PackageZip)
    physical_gpu_validation_complete = $false
    code_signed = $false
    completed_utc = (Get-Date).ToUniversalTime().ToString("o")
} | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $ResultPath -Encoding UTF8
Log "Windows native-host engineering build completed"
Write-Host ("Engineering package: " + $PackageZip)
Write-Host ("Return folder:       " + $ReturnDirectory)
Write-Host "Physical-GPU acceptance and signing remain required."
