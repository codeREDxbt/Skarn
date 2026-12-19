@echo off
setlocal EnableExtensions
rem Skarn - local native GPUI installer build.
rem
rem   installer\prebuild.bat
rem
rem Reads the workspace version from the root Cargo.toml, stages every MSVC
rem runtime DLL the release binary actually imports beside it, and runs Inno
rem Setup with /DMyAppVersion, /DMyTargetDir, and /DMyCrtDlls.
rem
rem Produces installer\output\Skarn-Setup-<version>.exe and its .sha256 sidecar.

if /i "%~1"=="--help" goto usage
if /i "%~1"=="/?" goto usage
if not "%~1"=="" (
    echo prebuild: unknown argument "%~1" 1>&2
    goto usage_error
)

cd /d "%~dp0.."
if errorlevel 1 (
    echo prebuild: could not enter the repository root 1>&2
    exit /b 1
)
set "REPO_ROOT=%CD%"
set "PSModulePath=%SystemRoot%\System32\WindowsPowerShell\v1.0\Modules"

for /f "usebackq delims=" %%v in (`powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0read-version.ps1"`) do set "VERSION=%%v"
if not defined VERSION (
    echo prebuild: could not read the workspace version from Cargo.toml 1>&2
    exit /b 1
)
echo prebuild: version %VERSION%

set "ISCC="
for /f "usebackq delims=" %%i in (`powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0find-iscc.ps1"`) do if not defined ISCC set "ISCC=%%i"
if not defined ISCC (
    echo prebuild: Inno Setup 6.3 or newer ^(or 7.x^) not found 1>&2
    echo prebuild: install it with: winget install JRSoftware.InnoSetup 1>&2
    echo prebuild: or set SKARN_ISCC to the full path of ISCC.exe 1>&2
    exit /b 1
)
echo prebuild: using "%ISCC%"

set "TARGET_DIR=target"
if defined CARGO_TARGET_DIR set "TARGET_DIR=%CARGO_TARGET_DIR%"
for %%i in ("%TARGET_DIR%\release") do set "RELEASE_DIR=%%~fi"
set "APP_EXE=%RELEASE_DIR%\skarn-gpui.exe"

if not exist "%APP_EXE%" (
    echo prebuild: %APP_EXE% is missing 1>&2
    echo prebuild: build the native GPUI release binary first: 1>&2
    echo prebuild:   cargo build --release -p skarn-gpui --locked 1>&2
    if defined CARGO_TARGET_DIR echo prebuild: CARGO_TARGET_DIR is "%CARGO_TARGET_DIR%" 1>&2
    exit /b 1
)

set "CRT_DLLS="
call :stage_crt
if errorlevel 1 exit /b 1
if not defined CRT_DLLS (
    echo prebuild: could not determine which CRT DLLs were staged 1>&2
    exit /b 1
)

set "OUTPUT_DIR=%REPO_ROOT%\installer\output"
if not exist "%OUTPUT_DIR%" mkdir "%OUTPUT_DIR%"
if errorlevel 1 (
    echo prebuild: could not create "%OUTPUT_DIR%" 1>&2
    exit /b 1
)
set "SETUP=%OUTPUT_DIR%\Skarn-Setup-%VERSION%.exe"

if exist "%SETUP%" del /q "%SETUP%" >nul 2>&1
if exist "%SETUP%.sha256" del /q "%SETUP%.sha256" >nul 2>&1

"%ISCC%" "/DMyAppVersion=%VERSION%" "/DMyTargetDir=%RELEASE_DIR%" "/DMyCrtDlls=%CRT_DLLS%" "/O%OUTPUT_DIR%" "%~dp0skarn.iss"
if errorlevel 1 (
    echo prebuild: ISCC failed 1>&2
    exit /b 1
)

if not exist "%SETUP%" (
    echo prebuild: ISCC reported success but "%SETUP%" is missing 1>&2
    exit /b 1
)

set "SKARN_SETUP=%SETUP%"
set "SKARN_SETUP_VERSION=%VERSION%"
set "SKARN_CHECKSUM=%SETUP%.sha256"
powershell -NoProfile -ExecutionPolicy Bypass -Command "$ErrorActionPreference='Stop'; $setup=$env:SKARN_SETUP; $version=$env:SKARN_SETUP_VERSION; $checksum=$env:SKARN_CHECKSUM; if (-not (Test-Path -LiteralPath $setup -PathType Leaf)) { throw ('missing ' + $setup) }; $product=([string](Get-Item -LiteralPath $setup).VersionInfo.ProductVersion).Trim(); if ($product -ne $version) { throw ('ProductVersion ' + $product + ' does not match ' + $version) }; $hash=(Get-FileHash -LiteralPath $setup -Algorithm SHA256).Hash.ToLowerInvariant(); $name=Split-Path -Leaf $setup; $line=$hash + '  ' + $name; [IO.File]::WriteAllText($checksum, $line + [char]13 + [char]10, (New-Object System.Text.ASCIIEncoding)); $written=(Get-Content -LiteralPath $checksum -Raw).Trim(); if ($written -ne $line) { throw ('checksum file holds ' + $written + ', expected ' + $line) }; if ($written -notmatch '^[0-9a-f]{64}  Skarn-Setup-\d+\.\d+\.\d+\.exe$') { throw ('checksum line has an unexpected shape: ' + $written) }; $again=(Get-FileHash -LiteralPath $setup -Algorithm SHA256).Hash.ToLowerInvariant(); if ($again -ne $hash) { throw 'the installer changed while the checksum was generated' }; $sig=Get-AuthenticodeSignature -LiteralPath $setup; if ($sig.Status -eq 'HashMismatch') { throw 'the installer hash does not match its Authenticode signature' }; Write-Output ('prebuild: product version ' + $product); Write-Output ('prebuild: sha256 ' + $hash); if ($sig.Status -eq 'Valid') { Write-Output ('prebuild: authenticode Valid (' + $sig.SignerCertificate.Subject + ')') } else { Write-Output ('prebuild: authenticode ' + $sig.Status) }"
if errorlevel 1 (
    echo prebuild: installer verification failed 1>&2
    if exist "%SETUP%.sha256" del /q "%SETUP%.sha256" >nul 2>&1
    exit /b 1
)

for %%s in ("%SETUP%") do echo prebuild: wrote "%SETUP%" (%%~zs bytes)
echo prebuild: wrote "%SETUP%.sha256"
exit /b 0


:stage_crt
set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
if not exist "%VSWHERE%" (
    echo prebuild: vswhere.exe not found 1>&2
    exit /b 1
)

set "VSPATH="
for /f "usebackq delims=" %%i in (`"%VSWHERE%" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VSPATH=%%i"
if not defined VSPATH (
    echo prebuild: no Visual Studio installation with the MSVC x64 toolset 1>&2
    exit /b 1
)

set "CRT="
for /f "delims=" %%v in ('dir /b /ad /o-n "%VSPATH%\VC\Redist\MSVC\14.*" 2^>nul') do (
    if not defined CRT (
        for /d %%c in ("%VSPATH%\VC\Redist\MSVC\%%v\x64\Microsoft.VC*.CRT") do (
            if exist "%%~fc\vcruntime140.dll" set "CRT=%%~fc"
        )
    )
)
if not defined CRT (
    echo prebuild: MSVC x64 CRT redist not found under "%VSPATH%\VC\Redist\MSVC" 1>&2
    exit /b 1
)

set "DUMPBIN="
for /f "delims=" %%d in ('dir /b /ad /o-n "%VSPATH%\VC\Tools\MSVC\14.*" 2^>nul') do (
    if not defined DUMPBIN if exist "%VSPATH%\VC\Tools\MSVC\%%d\bin\Hostx64\x64\dumpbin.exe" set "DUMPBIN=%VSPATH%\VC\Tools\MSVC\%%d\bin\Hostx64\x64\dumpbin.exe"
)
if not defined DUMPBIN (
    echo prebuild: dumpbin.exe not found under "%VSPATH%\VC\Tools\MSVC" 1>&2
    exit /b 1
)

set "SKARN_DUMPBIN=%DUMPBIN%"
set "SKARN_EXE=%APP_EXE%"
set "SKARN_OUT=%RELEASE_DIR%"
set "SKARN_CRT=%CRT%"
set "SKARN_LIST=%TEMP%\skarn-crt-dlls-%RANDOM%.txt"
if exist "%SKARN_LIST%" del /q "%SKARN_LIST%" >nul 2>&1

powershell -NoProfile -ExecutionPolicy Bypass -Command "$ErrorActionPreference='Stop'; $dumpbin=$env:SKARN_DUMPBIN; $exe=$env:SKARN_EXE; $out=$env:SKARN_OUT; $crt=$env:SKARN_CRT; if (-not (Test-Path -LiteralPath $exe)) { throw ('missing ' + $exe) }; $imports = (& $dumpbin /nologo /dependents $exe) -join ' '; if ($imports -notmatch 'VCRUNTIME140[.]dll') { throw 'the exe does not import VCRUNTIME140.dll - if the CRT became static, update installer/skarn.iss' }; $pattern = '^(VCRUNTIME140|VCRUNTIME140_1|MSVCP140|MSVCP140_[A-Z0-9_]+|CONCRT140|VCOMP140)[.]dll$'; $names = New-Object System.Collections.Generic.List[string]; foreach ($n in @('vcruntime140.dll','vcruntime140_1.dll')) { if (-not $names.Contains($n)) { $names.Add($n) } }; foreach ($t in ($imports -split '\s+')) { $name = $t.Trim(); if ($name -match $pattern) { $lower = $name.ToLowerInvariant(); if (-not $names.Contains($lower)) { $names.Add($lower) } } }; $dirs = @($crt); Get-ChildItem -LiteralPath (Split-Path -Parent $crt) -Directory | ForEach-Object { $dirs += $_.FullName }; foreach ($name in $names) { $src = $null; foreach ($d in $dirs) { $p = Join-Path $d $name; if (Test-Path -LiteralPath $p) { $src = $p; break } }; if ($null -eq $src) { throw ('the MSVC redist has no ' + $name + ', but the exe imports it') }; Copy-Item -LiteralPath $src -Destination $out -Force }; [IO.File]::WriteAllText($env:SKARN_LIST, ($names -join ','))"
if errorlevel 1 (
    echo prebuild: could not stage the CRT DLLs 1>&2
    if exist "%SKARN_LIST%" del /q "%SKARN_LIST%" >nul 2>&1
    exit /b 1
)

set /p CRT_DLLS=<"%SKARN_LIST%"
if exist "%SKARN_LIST%" del /q "%SKARN_LIST%" >nul 2>&1
if not defined CRT_DLLS (
    echo prebuild: dumpbin reported no CRT imports to stage 1>&2
    exit /b 1
)

echo prebuild: staged CRT DLLs %CRT_DLLS%
exit /b 0


:usage
echo Usage: installer\prebuild.bat
echo.
echo Builds installer\output\Skarn-Setup-^<version^>.exe from an existing
echo release binary: target\release\skarn-gpui.exe, or
echo %%CARGO_TARGET_DIR%%\release\skarn-gpui.exe when CARGO_TARGET_DIR is set.
echo Writes the matching .sha256 next to it and reports the Authenticode status.
exit /b 0


:usage_error
echo Usage: installer\prebuild.bat [--help]
exit /b 2
