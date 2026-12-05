<#
.SYNOPSIS
  Installs the rfdm command on Windows.

.DESCRIPTION
  - installs the MSVC build tools if missing (via winget)
  - installs/updates Rust through rustup (Cargo >= 1.85 is required)
  - builds the project in release mode
  - copies rfdm.exe to %LOCALAPPDATA%\Programs\rfdm and adds it to the user PATH

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File .\install.ps1
  powershell -ExecutionPolicy Bypass -File .\install.ps1 -Uninstall
#>
param([switch]$Uninstall)

$ErrorActionPreference = 'Stop'

$BinName    = 'rfdm'
$MinRust    = [version]'1.85.0'
$InstallDir = Join-Path $env:LOCALAPPDATA 'Programs\rfdm'
$ScriptDir  = Split-Path -Parent $MyInvocation.MyCommand.Path

function Write-Info($Message) { Write-Host "[rfdm] $Message" -ForegroundColor Cyan }
function Write-Warn($Message) { Write-Host "[rfdm] $Message" -ForegroundColor Yellow }
function Fail($Message)       { Write-Host "[rfdm] $Message" -ForegroundColor Red; exit 1 }

function Update-SessionPath {
    $machine = [Environment]::GetEnvironmentVariable('Path', 'Machine')
    $user    = [Environment]::GetEnvironmentVariable('Path', 'User')
    $env:Path = "$env:USERPROFILE\.cargo\bin;$user;$machine"
}

function Test-MsvcTools {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (-not (Test-Path $vswhere)) { return $false }
    $path = & $vswhere -latest -products * `
        -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 `
        -property installationPath
    return [bool]$path
}

function Install-BuildTools {
    if (Test-MsvcTools) { return }
    if (-not (Get-Command winget -ErrorAction SilentlyContinue)) {
        Fail 'MSVC build tools are missing. Install "Visual Studio Build Tools" (C++ workload) from https://visualstudio.microsoft.com/downloads/ and run this script again.'
    }
    Write-Info 'Installing Visual Studio Build Tools (C++ workload), this can take a while...'
    winget install --id Microsoft.VisualStudio.2022.BuildTools -e `
        --accept-package-agreements --accept-source-agreements `
        --override '--passive --wait --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended'
}

function Install-Rust {
    Update-SessionPath
    if (Get-Command rustup -ErrorAction SilentlyContinue) {
        Write-Info 'Updating the Rust toolchain...'
        rustup update stable
        rustup default stable
    } else {
        Write-Info 'Installing Rust with rustup...'
        $arch = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { 'aarch64' } else { 'x86_64' }
        $installer = Join-Path $env:TEMP 'rustup-init.exe'
        Invoke-WebRequest -Uri "https://win.rustup.rs/$arch" -OutFile $installer -UseBasicParsing
        & $installer -y --profile minimal --default-toolchain stable
        if ($LASTEXITCODE -ne 0) { Fail 'rustup installation failed.' }
    }
    Update-SessionPath

    $raw = ((cargo --version) -split ' ')[1] -replace '-.*$', ''
    if ([version]$raw -lt $MinRust) {
        Fail "Cargo $raw found; Cargo >= $MinRust is required."
    }
    Write-Info "Using Cargo $raw"
}

function Build-Project {
    if (-not (Test-Path (Join-Path $ScriptDir 'Cargo.toml'))) {
        Fail "Cargo.toml not found in $ScriptDir"
    }
    Push-Location $ScriptDir
    try {
        Write-Info 'Building in release mode...'
        $lines = cargo build --release --message-format=json-render-diagnostics
        if ($LASTEXITCODE -ne 0) { Fail 'Build failed.' }

        $exe = $null
        foreach ($line in $lines) {
            if ($line -like '{*') {
                try { $message = $line | ConvertFrom-Json } catch { continue }
                if ($message.executable) { $exe = $message.executable }
            }
        }
        if (-not $exe -or -not (Test-Path $exe)) {
            Fail 'Could not locate the built executable (does the package define a binary target?).'
        }
        return $exe
    } finally {
        Pop-Location
    }
}

function Add-ToUserPath([string]$Dir) {
    $current = [Environment]::GetEnvironmentVariable('Path', 'User')
    $parts = @()
    if ($current) { $parts = $current -split ';' | Where-Object { $_ } }
    if ($parts -notcontains $Dir) {
        [Environment]::SetEnvironmentVariable('Path', (($parts + $Dir) -join ';'), 'User')
        Write-Info "Added $Dir to the user PATH"
    }
    $env:Path = "$Dir;$env:Path"
}

function Remove-FromUserPath([string]$Dir) {
    $current = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (-not $current) { return }
    $parts = $current -split ';' | Where-Object { $_ -and $_ -ne $Dir }
    [Environment]::SetEnvironmentVariable('Path', ($parts -join ';'), 'User')
}

if ($Uninstall) {
    if (Test-Path $InstallDir) { Remove-Item -Recurse -Force $InstallDir }
    Remove-FromUserPath $InstallDir
    Write-Info 'rfdm removed. Rust was left untouched.'
    exit 0
}

Install-BuildTools
Install-Rust
$built = Build-Project

New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
Copy-Item -Path $built -Destination (Join-Path $InstallDir "$BinName.exe") -Force
Write-Info "Installed $InstallDir\$BinName.exe"

Add-ToUserPath $InstallDir
Write-Info "Done. Open a new terminal and type: $BinName"
