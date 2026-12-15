# Build _narwhal_document_adapter.pyd (Windows x86_64) against the SAME pinned inputs as the
# Windows document observer: the hash-verified rhino3dm 8.35.0 sdist tree, its pybind11 and
# openNURBS headers, MSVC /MD openNURBS + zlib (built from that sdist, see
# native/document_observer/README.md) and CPython 3.13 headers/import library.
# Windows counterpart of build.sh; the compile flags are the observer's (observer-qualify).
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File native\document_adapter\build.ps1 `
#       -SourceTree <dir>\rhino3dm-8.35.0 -Sdist <rhino3dm-8.35.0.tar.gz> -Vcvars <vcvars64.bat> `
#       -OpenNurbsLibDir <dir with opennurbsStatic.lib, zlib.lib> `
#       -PythonInclude <CPython 3.13 include> -PythonLib <python313.lib> `
#       [-Fault after_insert|at_publish|compensation] [-Source FILE] [-Out DIR]
#
# Output defaults to %TEMP%\nw-document-adapter\build[-<fault>]\ -- never inside the project.
# -Fault builds are qualification-only and must never be staged. -Source compiles a different
# copy of adapter.cpp (mutation testing; the production file is never edited).
# Each input defaults to an environment variable so mutate.sh can pass only -Source/-Out:
# NARWHAL_RHINO3DM_TREE, NARWHAL_RHINO3DM_SDIST, NARWHAL_VCVARS64, NARWHAL_OPENNURBS_MD_LIBS,
# NARWHAL_PYTHON_INCLUDE, NARWHAL_PYTHON_LIB.
param(
    [string]$SourceTree = $env:NARWHAL_RHINO3DM_TREE,
    [string]$Sdist = $env:NARWHAL_RHINO3DM_SDIST,
    [string]$Vcvars = $env:NARWHAL_VCVARS64,
    [string]$OpenNurbsLibDir = $env:NARWHAL_OPENNURBS_MD_LIBS,
    [string]$PythonInclude = $env:NARWHAL_PYTHON_INCLUDE,
    [string]$PythonLib = $env:NARWHAL_PYTHON_LIB,
    [ValidateSet('', 'after_insert', 'at_publish', 'compensation')][string]$Fault = '',
    [string]$Source = '',
    [string]$Out = ''
)
Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'
$SdistSha256 = '8315ec0c177ad4c69e8cc4e6d331c584110e8e8cc9bad294f121f18b4b7ec81a'
$Here = $PSScriptRoot
$Root = [IO.Path]::GetFullPath((Join-Path $Here '..\..'))
if (-not $Source) { $Source = Join-Path $Here 'adapter.cpp' }
$Define = @{ '' = $null; after_insert = '/DADAPTER_FAULT=1'; at_publish = '/DADAPTER_FAULT=2'; compensation = '/DADAPTER_FAULT=3' }[$Fault]
$Suffix = if ($Fault) { "-$Fault" } else { '' }
if (-not $Out) { $Out = Join-Path $env:TEMP "nw-document-adapter\build$Suffix" }
$Out = [IO.Path]::GetFullPath($Out)

foreach ($Name in 'SourceTree', 'Sdist', 'Vcvars', 'OpenNurbsLibDir', 'PythonInclude', 'PythonLib') {
    if (-not (Get-Variable -Name $Name -ValueOnly)) { throw "-$Name (or its environment variable) is required" }
}
function Hash([string]$Path) { (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant() }

if ([Environment]::OSVersion.Platform -ne 'Win32NT' -or -not [Environment]::Is64BitProcess) {
    throw 'build.ps1 builds the Windows x86_64 adapter only; use build.sh on Linux'
}
if (($Out.TrimEnd('\') + '\').StartsWith($Root.TrimEnd('\') + '\', [StringComparison]::OrdinalIgnoreCase)) {
    throw "build output must be outside the project: $Out"
}
foreach ($Needed in @((Join-Path $PythonInclude 'Python.h'), $PythonLib, $Vcvars, $Sdist,
                      (Join-Path $SourceTree 'src\bindings\bindings.h'),
                      (Join-Path $OpenNurbsLibDir 'opennurbsStatic.lib'), (Join-Path $OpenNurbsLibDir 'zlib.lib'))) {
    if (-not (Test-Path -LiteralPath $Needed -PathType Leaf)) { throw "missing build input: $Needed" }
}
if ((Hash $Sdist) -ne $SdistSha256) { throw 'rhino3dm sdist hash mismatch' }

# Every upstream header we include must match the pinned sdist byte-for-byte.
$Check = Join-Path ([IO.Path]::GetTempPath()) ("nw-adapter-sdist-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $Check | Out-Null
try {
    $Members = @('rhino3dm-8.35.0/src/bindings', 'rhino3dm-8.35.0/src/lib/opennurbs', 'rhino3dm-8.35.0/src/lib/pybind11')
    # Windows' own bsdtar: under Git Bash a bare tar.exe resolves to GNU tar, which reads C: as a host.
    & (Join-Path $env:SystemRoot 'System32\tar.exe') -xzf $Sdist -C $Check @Members
    if ($LASTEXITCODE -ne 0) { throw 'cannot extract the pinned sdist for verification' }
    $Base = Join-Path $Check 'rhino3dm-8.35.0'
    $Mismatch = @(Get-ChildItem -LiteralPath $Base -Recurse -File | Where-Object {
        $Relative = $_.FullName.Substring($Base.Length + 1)
        $Have = Join-Path $SourceTree $Relative
        -not (Test-Path -LiteralPath $Have -PathType Leaf) -or (Hash $Have) -ne (Hash $_.FullName)
    } | Select-Object -First 5 | ForEach-Object { $_.FullName.Substring($Base.Length + 1) })
    if ($Mismatch.Count) { throw ('upstream source mismatch: ' + ($Mismatch -join ', ')) }
} finally {
    Remove-Item -LiteralPath $Check -Recurse -Force -ErrorAction SilentlyContinue
}

New-Item -ItemType Directory -Path $Out -Force | Out-Null
$Library = Join-Path $Out '_narwhal_document_adapter.pyd'
$Temporary = Join-Path $Out '_narwhal_document_adapter.tmp.pyd'
$Log = Join-Path $Out 'build.log'
$Flags = @('/nologo', '/LD', '/MD', '/O2', '/EHsc', '/std:c++17', '/bigobj', '/W3',
           '/DNOMINMAX', '/DUNICODE', '/D_UNICODE')
if ($Define) { $Flags += $Define }
$Includes = @($PythonInclude, (Join-Path $SourceTree 'src\bindings'), (Join-Path $SourceTree 'src\lib\pybind11\include'),
              (Join-Path $SourceTree 'src\lib\opennurbs'), (Join-Path $Root 'native\command_core\include'))
$Libraries = @((Join-Path $OpenNurbsLibDir 'opennurbsStatic.lib'), (Join-Path $OpenNurbsLibDir 'zlib.lib'), $PythonLib)
$System = @('shlwapi.lib', 'usp10.lib', 'shell32.lib', 'ole32.lib', 'rpcrt4.lib', 'advapi32.lib', 'user32.lib', 'gdi32.lib')
$Command = @('call', "`"$Vcvars`"", '>nul', '&&', 'cl') + $Flags + ($Includes | ForEach-Object { "`"/I$_`"" }) +
           @("`"$([IO.Path]::GetFullPath($Source))`"", "`"/Fo$(Join-Path $Out 'adapter.obj')`"", '/link',
             "`"/OUT:$Temporary`"") + ($Libraries | ForEach-Object { "`"$_`"" }) + $System

# One bounded compiler job under a PRIVATE lock (never a shared heavy-build/GUI lock).
$LockPath = Join-Path $env:TEMP 'nw-document-adapter\compile.lock'
New-Item -ItemType Directory -Path (Split-Path $LockPath) -Force | Out-Null
$Deadline = (Get-Date).AddSeconds(300)
$Lock = $null
while (-not $Lock) {
    try { $Lock = [IO.File]::Open($LockPath, 'OpenOrCreate', 'ReadWrite', 'None') }
    catch { if ((Get-Date) -gt $Deadline) { throw 'compile lock timeout' }; Start-Sleep -Milliseconds 500 }
}
try {
    if (Test-Path -LiteralPath $Temporary) { Remove-Item -LiteralPath $Temporary -Force }
    $Process = Start-Process cmd.exe -ArgumentList (@('/d', '/c') + $Command) -NoNewWindow -PassThru `
        -RedirectStandardOutput $Log -RedirectStandardError "$Log.err"
    $null = $Process.Handle
    if (-not $Process.WaitForExit(240000)) { & taskkill.exe /PID $Process.Id /T /F | Out-Null; throw 'compiler timeout' }
    $Process.WaitForExit()
    if ($Process.ExitCode -ne 0 -or -not (Test-Path -LiteralPath $Temporary -PathType Leaf)) {
        Get-Content -LiteralPath $Log, "$Log.err" | Write-Host
        throw "MSVC build failed ($($Process.ExitCode))"
    }
} finally {
    $Lock.Dispose()
}
Move-Item -LiteralPath $Temporary -Destination $Library -Force
Select-String -LiteralPath $Log -Pattern 'adapter\.cpp.*(warning|error)' | ForEach-Object { Write-Host $_.Line }
$FaultLabel = if ($Fault) { $Fault } else { 'none' }
$LibraryHash = Hash $Library
if (-not $Fault) {
    $ClBanner = (& cmd.exe /d /c "call `"$Vcvars`" >nul && cl 2>&1" | Select-Object -First 1)
    $Sys32 = Join-Path $env:SystemRoot 'System32'
    $UcrtPath = Join-Path $Sys32 'ucrtbase.dll'
    $VcruntimePath = Join-Path $Sys32 'vcruntime140.dll'
    if (-not (Test-Path -LiteralPath $UcrtPath -PathType Leaf)) {
        throw "cannot record CRT identity: missing $UcrtPath"
    }
    if (-not (Test-Path -LiteralPath $VcruntimePath -PathType Leaf)) {
        throw "cannot record CRT identity: missing $VcruntimePath"
    }
    $UcrtHash = Hash $UcrtPath
    $VcruntimeHash = Hash $VcruntimePath
    $ReceiptPath = Join-Path $Out 'build.json'
    $Receipt = [ordered]@{
        schema        = 1
        platform      = 'windows-x86_64'
        target_triple = 'x86_64-pc-windows-msvc'
        compiler      = [ordered]@{
            msvc_cl_version = [string]$ClBanner
        }
        crt           = [ordered]@{
            linkage             = 'dynamic-release (/MD)'
            ucrtbase_sha256     = $UcrtHash
            vcruntime140_sha256 = $VcruntimeHash
        }
        inputs        = [ordered]@{
            rhino3dm_sdist_sha256 = $SdistSha256
            source_sha256         = (Hash $Source)
        }
        library       = [ordered]@{
            filename = '_narwhal_document_adapter.pyd'
            size     = (Get-Item -LiteralPath $Library).Length
            sha256   = $LibraryHash
        }
        fault         = 'none'
    }
    $Receipt | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $ReceiptPath -Encoding UTF8
    Write-Output "ADAPTER_RECEIPT $ReceiptPath $(Hash $ReceiptPath)"
}
Write-Output "ADAPTER_LIBRARY $Library $LibraryHash fault=$FaultLabel"
