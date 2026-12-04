# Build the Vabamorf-backed Estonian language module for OfficeBuddy (Windows, MSVC).
#
# Output: <repo>\officebuddy_data\modules\et\
#   ob_lang_et.dll, et.dct, module.json, LICENSE-vabamorf.txt
#
# Usage (PowerShell 5+; Visual Studio 2019/2022 or Build Tools with the
# "Desktop development with C++" workload installed):
#   powershell -ExecutionPolicy Bypass -File modules\vabamorf\build.ps1 [-Out DIR] [-Arch x64|arm64]
#
# If cl.exe is not on PATH the script locates Visual Studio with vswhere.exe and
# imports the vcvars environment itself, so a normal PowerShell window works.
#
# NOTE: written to mirror upstream's vc2010 DLL project settings (MultiByte
# charset, /MT, /EHa, WIN32;NDEBUG;_WINDOWS;_USRDLL) but not yet run on Windows.
param(
    [string]$Out = "",
    [ValidateSet("x64", "arm64")][string]$Arch = "x64"
)
$ErrorActionPreference = "Stop"

$Here = Split-Path -Parent $MyInvocation.MyCommand.Path
$Repo = (Resolve-Path (Join-Path $Here "..\..")).Path
if (-not $Out) { $Out = Join-Path $Repo "officebuddy_data\modules\et" }
$Vendor = Join-Path $Here "vendor"

if (-not (Test-Path (Join-Path $Vendor "lib\etana"))) {
    Write-Host "Fetching Vabamorf sources into $Vendor ..."
    git clone --depth 1 https://github.com/Filosoft/vabamorf $Vendor
    if ($LASTEXITCODE -ne 0) { throw "git clone failed" }
}

function Import-VcVars {
    if (Get-Command cl.exe -ErrorAction SilentlyContinue) { return }
    $vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
    if (-not (Test-Path $vswhere)) { throw "cl.exe not on PATH and vswhere.exe not found; install Visual Studio Build Tools (C++)" }
    $vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (-not $vs) { throw "No Visual Studio installation with C++ tools found" }
    $vcvars = Join-Path $vs "VC\Auxiliary\Build\vcvarsall.bat"
    $hostArch = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "arm64" } else { "x64" }
    $target = if ($hostArch -eq $Arch) { $Arch } else { "${hostArch}_$Arch" }
    Write-Host "Importing MSVC environment ($target) from $vcvars"
    cmd /c "`"$vcvars`" $target >nul && set" | ForEach-Object {
        if ($_ -match "^([^=]+)=(.*)$") { Set-Item -Path "env:$($Matches[1])" -Value $Matches[2] }
    }
    if (-not (Get-Command cl.exe -ErrorAction SilentlyContinue)) { throw "cl.exe still not found after vcvarsall" }
}
Import-VcVars

$Obj = Join-Path $Here "build\obj-win-$Arch"
New-Item -ItemType Directory -Force -Path $Obj | Out-Null
New-Item -ItemType Directory -Force -Path $Out | Out-Null

$Sources = @(Join-Path $Here "src\ob_lang_et.cpp")
foreach ($d in "fsc", "etana", "etyhh", "proof") {
    # fs2gt.cpp is not part of any upstream Windows project and is not needed.
    $Sources += Get-ChildItem (Join-Path $Vendor "lib\$d\*.cpp") |
        Where-Object { $_.Name -ne "fs2gt.cpp" } | ForEach-Object { $_.FullName }
}

# MultiByte build (no UNICODE): Vabamorf's CFSString is then char-based; the
# wrapper converts UTF-8 paths to the ANSI code page for file names.
# /MT: static CRT, so the DLL needs no VC++ redistributable and shares no CRT
# objects with the host (the ABI only passes caller-owned buffers).
$CFlags = @("/nologo", "/c", "/O2", "/MT", "/EHa", "/GF", "/Gy", "/MP", "/W0",
    "/DWIN32", "/DNDEBUG", "/D_WINDOWS", "/D_USRDLL", "/D_CRT_SECURE_NO_WARNINGS")
Write-Host "Compiling $($Sources.Count) files ..."
# Objects go to the current directory (avoids quoting a trailing '\' in /Fo).
Push-Location $Obj
try {
    & cl.exe @CFlags @Sources
    if ($LASTEXITCODE -ne 0) { throw "compile failed" }
} finally { Pop-Location }

$Dll = Join-Path $Out "ob_lang_et.dll"
$Objs = Get-ChildItem (Join-Path $Obj "*.obj") | ForEach-Object { $_.FullName }
& link.exe /nologo /DLL /OPT:REF /OPT:ICF /MACHINE:$($Arch.ToUpper()) "/OUT:$Dll" @Objs `
    user32.lib advapi32.lib shell32.lib ole32.lib
if ($LASTEXITCODE -ne 0) { throw "link failed" }
# link.exe also writes an import library and exports file we don't ship.
Remove-Item -ErrorAction SilentlyContinue (Join-Path $Out "ob_lang_et.lib"), (Join-Path $Out "ob_lang_et.exp")

Copy-Item (Join-Path $Vendor "dct\binary\et.dct") (Join-Path $Out "et.dct") -Force
Copy-Item (Join-Path $Vendor "LICENSE") (Join-Path $Out "LICENSE-vabamorf.txt") -Force
$Rev = (git -C $Vendor rev-parse --short HEAD 2>$null)
if (-not $Rev) { $Rev = "unknown" }
$Manifest = [ordered]@{
    code        = "et"
    name        = "Estonian (Vabamorf)"
    description = "Finds Estonian words by their dictionary form (lemma) and compound parts, like 'koosolekul' -> 'koosolek', and checks Estonian spelling."
    quality     = "full"
    abi         = 1
    library     = "ob_lang_et.dll"
    license     = "LGPL (Vabamorf, Filosoft), source: https://github.com/Filosoft/vabamorf @ $Rev"
}
# UTF-8 without BOM (serde_json rejects a BOM).
$Json = $Manifest | ConvertTo-Json
[System.IO.File]::WriteAllText((Join-Path $Out "module.json"), $Json, (New-Object System.Text.UTF8Encoding $false))

$Size = [math]::Round((Get-Item $Dll).Length / 1KB)
Write-Host "Built $Dll ($Size KB) and et.dct in $Out"
