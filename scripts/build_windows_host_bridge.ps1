# Reproducible Windows x86_64 MSVC build and qualification for the native host bridge
# (`native/host_core`) and DLL admission/packaging policy (`native/startup`), Issue #237.
#
# Records compiler identity (rustc + MSVC cl.exe), CRT identity (/MD, ucrtbase.dll,
# vcruntime140.dll SHA-256), and artifact provenance into `host-bridge-receipt.json`
# outside the repository.
#
# Usage:
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\build_windows_host_bridge.ps1 [-Out DIR] [-Vcvars PATH]
param(
    [string]$Out = '',
    [string]$Vcvars = $env:NARWHAL_VCVARS64,
    [string]$Toolchain = '1.95.0'
)
Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

if ([Environment]::OSVersion.Platform -ne 'Win32NT' -or -not [Environment]::Is64BitProcess) {
    throw 'build_windows_host_bridge.ps1 requires a 64-bit Windows host (cross-compilation is not qualification)'
}

$Root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
if (-not $Out) {
    $Out = Join-Path $env:TEMP 'nw-windows-host-bridge'
}
$Out = [IO.Path]::GetFullPath($Out)
if (($Out.TrimEnd('\') + '\').StartsWith($Root.TrimEnd('\') + '\', [StringComparison]::OrdinalIgnoreCase)) {
    throw "build output must be outside the repository: $Out"
}

function FileSha256([string]$Path) {
    (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

if (-not $Vcvars) {
    $VsWhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (Test-Path -LiteralPath $VsWhere -PathType Leaf) {
        $VsInstall = (& $VsWhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath | Select-Object -First 1)
        if ($VsInstall) {
            $Candidate = Join-Path $VsInstall 'VC\Auxiliary\Build\vcvars64.bat'
            if (Test-Path -LiteralPath $Candidate -PathType Leaf) {
                $Vcvars = $Candidate
            }
        }
    }
}
if (-not $Vcvars -or -not (Test-Path -LiteralPath $Vcvars -PathType Leaf)) {
    throw 'vcvars64.bat not found; install Visual Studio 2022 C++ x64 tools or pass -Vcvars'
}

New-Item -ItemType Directory -Path $Out -Force | Out-Null
$TargetDir = Join-Path $Out 'target'

$RustcVersion = ([string](& rustc "+$Toolchain" --version | Select-Object -First 1)).Trim()
if ($LASTEXITCODE -ne 0 -or -not $RustcVersion) {
    throw "pinned Rust toolchain +$Toolchain unavailable"
}
$ClBanner = ([string](& cmd.exe /d /c "call `"$Vcvars`" >nul && cl 2>&1" | Select-Object -First 1)).Trim()
if (-not $ClBanner) {
    throw 'MSVC cl.exe unavailable from vcvars64.bat'
}

# 1. Build native/host_core static archive for x86_64-pc-windows-msvc.
& cargo "+$Toolchain" build `
    --manifest-path (Join-Path $Root 'native\host_core\Cargo.toml') `
    --release --locked --target x86_64-pc-windows-msvc --target-dir $TargetDir
if ($LASTEXITCODE -ne 0) { throw 'cargo build native/host_core failed' }

$Archive = Join-Path $TargetDir 'x86_64-pc-windows-msvc\release\narwhal_host_core.lib'
if (-not (Test-Path -LiteralPath $Archive -PathType Leaf)) {
    throw "missing host_core static archive: $Archive"
}

# 2. Compile and run the C11 ABI witness with MSVC /MD /W4 /WX against narwhal_host_core.lib.
$AbiObj = Join-Path $Out 'abi.obj'
$AbiExe = Join-Path $Out 'host_core_abi_pilot.exe'
$IncludeDir = Join-Path $Root 'native\host_core\include'
$AbiSource = Join-Path $Root 'native\host_core\tests\abi.c'
$ClCmd = "call `"$Vcvars`" >nul && cl /nologo /std:c11 /W4 /WX /MD `"/I$IncludeDir`" `"$AbiSource`" `"$Archive`" `"/Fo$AbiObj`" `"/Fe$AbiExe`" /link advapi32.lib userenv.lib ws2_32.lib ntdll.lib bcrypt.lib"
& cmd.exe /d /c $ClCmd
if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $AbiExe -PathType Leaf)) {
    throw "MSVC C11 ABI witness build failed ($LASTEXITCODE)"
}
& $AbiExe
if ($LASTEXITCODE -ne 0) {
    throw "MSVC C11 ABI witness execution failed ($LASTEXITCODE)"
}

# 3. Run native/host_core and native/startup Rust qualification suites on this Windows host.
& cargo "+$Toolchain" test `
    --manifest-path (Join-Path $Root 'native\host_core\Cargo.toml') `
    --locked --target x86_64-pc-windows-msvc --target-dir $TargetDir
if ($LASTEXITCODE -ne 0) { throw 'native/host_core Rust tests failed' }

& cargo "+$Toolchain" test `
    --manifest-path (Join-Path $Root 'native\startup\Cargo.toml') `
    --locked --target x86_64-pc-windows-msvc --target-dir $TargetDir
if ($LASTEXITCODE -ne 0) { throw 'native/startup Windows qualification tests failed' }

# 4. Stage archive beside receipt and record compiler, CRT identity, and artifact provenance.
$StagedArchive = Join-Path $Out 'narwhal_host_core.lib'
Copy-Item -LiteralPath $Archive -Destination $StagedArchive -Force

$Sys32 = Join-Path $env:SystemRoot 'System32'
$UcrtPath = Join-Path $Sys32 'ucrtbase.dll'
$VcruntimePath = Join-Path $Sys32 'vcruntime140.dll'
if (-not (Test-Path -LiteralPath $UcrtPath -PathType Leaf)) {
    throw "cannot record CRT identity: missing $UcrtPath"
}
if (-not (Test-Path -LiteralPath $VcruntimePath -PathType Leaf)) {
    throw "cannot record CRT identity: missing $VcruntimePath"
}
$UcrtHash = FileSha256 $UcrtPath
$VcruntimeHash = FileSha256 $VcruntimePath

$ReceiptPath = Join-Path $Out 'host-bridge-receipt.json'
$Receipt = [ordered]@{
    schema        = 1
    platform      = 'windows-x86_64'
    target_triple = 'x86_64-pc-windows-msvc'
    compiler      = [ordered]@{
        rustc_version   = $RustcVersion
        msvc_cl_version = $ClBanner
    }
    crt           = [ordered]@{
        linkage             = 'dynamic-release (/MD)'
        ucrtbase_sha256     = $UcrtHash
        vcruntime140_sha256 = $VcruntimeHash
    }
    artifacts     = @(
        [ordered]@{
            relative_path = 'narwhal_host_core.lib'
            kind          = 'staticlib'
            size          = (Get-Item -LiteralPath $StagedArchive).Length
            sha256        = (FileSha256 $StagedArchive)
            pe_machine    = 'x86_64'
        },
        [ordered]@{
            relative_path = 'host_core_abi_pilot.exe'
            kind          = 'exe'
            size          = (Get-Item -LiteralPath $AbiExe).Length
            sha256        = (FileSha256 $AbiExe)
            pe_machine    = 'x86_64'
        }
    )
    qualification = [ordered]@{
        host_core_rust_tests = 'passed'
        host_core_msvc_c_abi = 'passed'
        startup_windows_dll  = 'passed'
    }
}
$Receipt | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $ReceiptPath -Encoding UTF8
Write-Output "HOST_BRIDGE_RECEIPT $ReceiptPath $(FileSha256 $ReceiptPath)"
