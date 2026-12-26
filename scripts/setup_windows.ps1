<#
.SYNOPSIS
  Kagiroi Windows host bootstrap.

.DESCRIPTION
  Installs and configures optional native Windows host tools only.
  Native Windows/Git Bash execution is unsupported by BuildFlightBrokerV1. The
  canonical Windows-hosted development path runs inside WSL after the Linux
  bootstrap.

.PARAMETER NoElevate
  Do not request per-package UAC elevation for machine packages.

.PARAMETER SkipVS
  Do not install Visual Studio Build Tools.

.PARAMETER Force
  Install missing packages without prompting.

#>
[CmdletBinding()]
param(
  [switch]$NoElevate,
  [switch]$SkipVS,
  [switch]$Force
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

foreach ($name in @(
  'KAGIROI_REMOTE_OPS_TOKEN',
  'KAGIROI_REMOTE_OPS_FIXED_TOKEN',
  'KAGIROI_REMOTE_OPS_TOKEN_FILE',
  'KAGIROI_REMOTE_OPS_AUTHORITY_CONTRACT',
  'KAGIROI_REMOTE_OPS_AUTHORITY_FD',
  'KAGIROI_REMOTE_OPS_AUTHORITY_ID',
  'RUSTUP_TOOLCHAIN'
)) {
  Microsoft.PowerShell.Management\Remove-Item `
    -LiteralPath "Env:$name" -ErrorAction SilentlyContinue
}

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Set-Location $RepoRoot

function Write-Step([string]$Message) {
  Write-Host "[STEP] $Message" -ForegroundColor Cyan
}

function Write-Ok([string]$Message) {
  Write-Host "[OK]   $Message" -ForegroundColor Green
}

function Write-Warn([string]$Message) {
  Write-Host "[WARN] $Message" -ForegroundColor Yellow
}

function Reload-Environment {
  $machinePath = [Environment]::GetEnvironmentVariable('Path', 'Machine')
  $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
  $Env:Path = (($machinePath, $userPath) -join ';').Trim(';')
  foreach ($name in 'CARGO_HOME', 'RUSTUP_HOME') {
    $value = [Environment]::GetEnvironmentVariable($name, 'User')
    if (-not $value) {
      $value = [Environment]::GetEnvironmentVariable($name, 'Machine')
    }
    if ($value) {
      [Environment]::SetEnvironmentVariable($name, $value, 'Process')
    }
  }
}

function Test-Administrator {
  $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
  $principal = [Security.Principal.WindowsPrincipal]::new($identity)
  return $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

if (Test-Administrator) {
  throw @'
Run this bootstrap from a standard, non-Administrator PowerShell.
Machine packages are elevated individually; rustup and user configuration must
remain in the invoking user context.
'@
}

function Resolve-TrustedWinget {
  $expectedName = 'Microsoft.DesktopAppInstaller'
  $expectedPublisherId = '8wekyb3d8bbwe'
  $expectedFamilyName = 'Microsoft.DesktopAppInstaller_8wekyb3d8bbwe'
  $package = Appx\Get-AppxPackage -Name Microsoft.DesktopAppInstaller |
    Microsoft.PowerShell.Utility\Sort-Object -Property Version -Descending |
    Microsoft.PowerShell.Utility\Select-Object -First 1
  if (-not $package) {
    throw 'Microsoft Desktop App Installer (winget) is not installed.'
  }
  if (
    $package.Name -cne $expectedName -or
    $package.PublisherId -cne $expectedPublisherId -or
    $package.PackageFamilyName -cne $expectedFamilyName
  ) {
    throw @"
Desktop App Installer package identity is not canonical:
name=$($package.Name) publisher=$($package.PublisherId) family=$($package.PackageFamilyName)
"@
  }
  $candidate = Join-Path $package.InstallLocation 'winget.exe'
  if (-not (Test-Path -LiteralPath $candidate -PathType Leaf)) {
    throw "Trusted winget.exe was not found below App Installer: $candidate"
  }
  $resolved = (
    Microsoft.PowerShell.Management\Resolve-Path -LiteralPath $candidate
  ).Path
  $signature = Microsoft.PowerShell.Security\Get-AuthenticodeSignature `
    -LiteralPath $resolved
  if (
    $signature.Status -ne [System.Management.Automation.SignatureStatus]::Valid -or
    $signature.SignerCertificate.Subject -notmatch 'Microsoft'
  ) {
    throw "winget.exe does not have a valid Microsoft signature: $resolved"
  }
  return $resolved
}

function Invoke-Winget(
  [string[]]$Arguments,
  [switch]$Elevated
) {
  if (-not $Elevated) {
    & $script:WingetPath @Arguments | Out-Host
    $exitCode = $LASTEXITCODE
    return [int]$exitCode
  }

  $systemPowerShell = Join-Path ([Environment]::SystemDirectory) `
    'WindowsPowerShell\v1.0\powershell.exe'
  if (-not (Test-Path -LiteralPath $systemPowerShell -PathType Leaf)) {
    throw "Trusted system PowerShell was not found: $systemPowerShell"
  }
  $powerShellSignature = Microsoft.PowerShell.Security\Get-AuthenticodeSignature `
    -LiteralPath $systemPowerShell
  if (
    $powerShellSignature.Status -ne [System.Management.Automation.SignatureStatus]::Valid -or
    $powerShellSignature.SignerCertificate.Subject -notmatch 'Microsoft'
  ) {
    throw "System PowerShell signature is invalid: $systemPowerShell"
  }

  $payload = @{
    executable = $script:WingetPath
    arguments = $Arguments
  } | Microsoft.PowerShell.Utility\ConvertTo-Json -Compress
  $payloadBase64 = [Convert]::ToBase64String(
    [Text.Encoding]::UTF8.GetBytes($payload)
  )
  $elevatedCommand = @"
Set-StrictMode -Version Latest
`$ErrorActionPreference = 'Stop'
try {
  `$json = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('$payloadBase64'))
  `$payload = `$json | ConvertFrom-Json
  `$invokeArguments = @(`$payload.arguments)
  `$global:LASTEXITCODE = `$null
  & `$(`$payload.executable) @invokeArguments
  if (`$null -eq `$LASTEXITCODE) {
    throw 'winget did not publish a native exit code.'
  }
  exit [int]`$LASTEXITCODE
} catch {
  Write-Error `$_
  exit 70
}
"@
  $encodedCommand = [Convert]::ToBase64String(
    [Text.Encoding]::Unicode.GetBytes($elevatedCommand)
  )
  $process = Microsoft.PowerShell.Management\Start-Process `
    -FilePath $systemPowerShell -Verb RunAs `
    -ArgumentList @('-NoProfile', '-NonInteractive', '-EncodedCommand', $encodedCommand) `
    -Wait -PassThru
  return $process.ExitCode
}

function Confirm-Install([string]$DisplayName) {
  if ($Force) { return $true }
  $answer = Read-Host "Install missing $DisplayName? [Y/n]"
  return [string]::IsNullOrWhiteSpace($answer) -or $answer -match '^[Yy]'
}

function Install-WingetPackage(
  [string]$Command,
  [string]$PackageId,
  [string]$DisplayName,
  [string[]]$ExtraArguments = @(),
  [switch]$UserScoped
) {
  if (Get-Command $Command -ErrorAction SilentlyContinue) {
    Write-Ok "$DisplayName already available."
    return
  }
  if (-not (Confirm-Install $DisplayName)) {
    Write-Warn "$DisplayName installation skipped."
    return
  }
  Write-Step "Installing $DisplayName ($PackageId)."
  $arguments = @(
    'install', '--exact', '--id', $PackageId,
    '--source', 'winget',
    '--accept-package-agreements', '--accept-source-agreements',
    '--silent'
  )
  if ($UserScoped) {
    $arguments += @('--scope', 'user')
  } else {
    $arguments += @('--scope', 'machine')
  }
  $arguments += $ExtraArguments
  $elevated = -not $UserScoped -and -not $NoElevate
  $exitCode = Invoke-Winget -Arguments $arguments -Elevated:$elevated
  if ($exitCode -ne 0) {
    throw "winget failed for $DisplayName (exit=$exitCode)."
  }
  Reload-Environment
}

$script:WingetPath = Resolve-TrustedWinget
Install-WingetPackage -Command 'git' -PackageId 'Git.Git' -DisplayName 'Git'
Install-WingetPackage -Command 'nasm' -PackageId 'NASM.NASM' -DisplayName 'NASM'
Install-WingetPackage -Command 'lld-link' -PackageId 'LLVM.LLVM' -DisplayName 'LLVM'
Install-WingetPackage -Command 'qemu-system-x86_64' -PackageId 'SoftwareFreedomConservancy.QEMU' -DisplayName 'QEMU'
Install-WingetPackage -Command 'rustup' -PackageId 'Rustlang.Rustup' -DisplayName 'rustup' -UserScoped

if (-not $SkipVS) {
  $vsWhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
  $haveVCTools = $false
  if (Test-Path $vsWhere) {
    $installation = & $vsWhere -latest -products '*' `
      -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 `
      -property installationPath
    $haveVCTools = -not [string]::IsNullOrWhiteSpace(($installation | Select-Object -First 1))
  }
  if (-not $haveVCTools -and (Confirm-Install 'Visual Studio Build Tools')) {
    Write-Step 'Installing Visual Studio Build Tools (C++ workload).'
    $vsArguments = @(
      'install', '--exact', '--id', 'Microsoft.VisualStudio.2022.BuildTools',
      '--source', 'winget',
      '--scope', 'machine',
      '--accept-package-agreements', '--accept-source-agreements', '--silent',
      '--override',
      '--wait --quiet --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended'
    )
    $vsExitCode = Invoke-Winget -Arguments $vsArguments -Elevated:(-not $NoElevate)
    if ($vsExitCode -ne 0) {
      throw "winget failed for Visual Studio Build Tools (exit=$vsExitCode)."
    }
  }
}

Reload-Environment
$cargoHome = if ($env:CARGO_HOME) {
  $env:CARGO_HOME
} else {
  Join-Path $env:USERPROFILE '.cargo'
}
$rustupPath = Join-Path $cargoHome 'bin\rustup.exe'
$cargoPath = Join-Path $cargoHome 'bin\cargo.exe'
if (-not (Test-Path -LiteralPath $rustupPath -PathType Leaf)) {
  throw "rustup is not available at the trusted user path: $rustupPath"
}

$toolchainFile = Join-Path $RepoRoot 'rust-toolchain.toml'
if (-not (Test-Path -LiteralPath $toolchainFile -PathType Leaf)) {
  throw "rust-toolchain.toml is missing: $toolchainFile"
}

Write-Step 'Configuring the native rust-toolchain.toml contract.'
& $rustupPath override unset --path $RepoRoot
if ($LASTEXITCODE -ne 0) { throw 'rustup override unset failed.' }
& $rustupPath toolchain install
if ($LASTEXITCODE -ne 0) { throw 'rustup toolchain install failed.' }

if (Test-Path -LiteralPath $cargoPath -PathType Leaf) {
  & $cargoPath --version
}

$ovmfDirectory = Join-Path $RepoRoot 'ovmf'
$ovmfItem = Microsoft.PowerShell.Management\Get-Item `
  -LiteralPath $ovmfDirectory -Force -ErrorAction SilentlyContinue
if ($null -ne $ovmfItem) {
  if (
    -not $ovmfItem.PSIsContainer -or
    ($ovmfItem.Attributes -band [IO.FileAttributes]::ReparsePoint)
  ) {
    throw "ovmf must be a non-reparse repository directory: $ovmfDirectory"
  }
} else {
  Microsoft.PowerShell.Management\New-Item `
    -ItemType Directory -Path $ovmfDirectory | Out-Null
  $ovmfItem = Microsoft.PowerShell.Management\Get-Item `
    -LiteralPath $ovmfDirectory -Force
}
if (
  ($ovmfItem.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
  $ovmfItem.FullName -cne $ovmfDirectory
) {
  throw "ovmf directory identity is not canonical: $($ovmfItem.FullName)"
}
$qemuRoots = @(
  'C:\Program Files\qemu',
  'C:\ProgramData\chocolatey\lib\qemu',
  'C:\tools\qemu'
) | Where-Object { Test-Path $_ }

$destinationCode = Join-Path $ovmfDirectory 'OVMF_CODE.fd'
$destinationVars = Join-Path $ovmfDirectory 'OVMF_VARS.fd'
foreach ($destination in @($destinationCode, $destinationVars)) {
  $destinationItem = Microsoft.PowerShell.Management\Get-Item `
    -LiteralPath $destination -Force -ErrorAction SilentlyContinue
  if ($null -ne $destinationItem) {
    if (
      $destinationItem.PSIsContainer -or
      ($destinationItem.Attributes -band [IO.FileAttributes]::ReparsePoint)
    ) {
      throw "OVMF destination must be a non-reparse regular file: $destination"
    }
  }
}
$codeReady = Test-Path -LiteralPath $destinationCode -PathType Leaf
$varsReady = Test-Path -LiteralPath $destinationVars -PathType Leaf

if (-not $codeReady -and -not $varsReady) {
  $firmwarePairs = @(
    @{ Code = 'edk2-x86_64-code.fd'; Vars = 'edk2-i386-vars.fd' },
    @{ Code = 'OVMF_CODE_4M.fd'; Vars = 'OVMF_VARS_4M.fd' },
    @{ Code = 'OVMF_CODE.fd'; Vars = 'OVMF_VARS.fd' }
  )
  :firmwareSearch foreach ($root in $qemuRoots) {
    foreach ($pair in $firmwarePairs) {
      $codeSources = Get-ChildItem -Path $root -Filter $pair.Code -File `
        -Recurse -ErrorAction SilentlyContinue
      foreach ($codeSource in $codeSources) {
        $varsSource = Join-Path $codeSource.DirectoryName $pair.Vars
        if (-not (Test-Path -LiteralPath $varsSource -PathType Leaf)) {
          continue
        }
        Copy-Item -LiteralPath $codeSource.FullName -Destination $destinationCode
        Copy-Item -LiteralPath $varsSource -Destination $destinationVars
        $codeReady = $true
        $varsReady = $true
        break firmwareSearch
      }
    }
  }
} elseif ($codeReady -ne $varsReady) {
  Write-Warn 'Only one OVMF file exists. Supply a matching size/version firmware pair.'
}
if (-not ($codeReady -and $varsReady)) {
  Write-Warn 'OVMF firmware was not fully detected. Copy OVMF_CODE.fd and OVMF_VARS.fd into ovmf/.'
}

Write-Ok 'bootstrap/install/configuration completed.'
Write-Host @'

Native Windows/Git Bash broker execution is unsupported.

Canonical Windows-hosted development uses a checkout in the WSL Linux
filesystem. Inside WSL, run scripts/setup_linux.sh and then the exact broker
entrypoints documented in docs/howto/windows_setup.md.

PowerShell-installed Rust/QEMU/OVMF tools are not WSL prerequisites and do not
make native Windows execution acceptance eligible.
'@
