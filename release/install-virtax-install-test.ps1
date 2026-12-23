# install-virtax-install.ps1 against a directory served as a release is, on Windows: it leaves the release's file as
# .\virtax-install.exe with no internet mark, replacing one that is there; it takes the newest release unless told a
# version; a file whose sum is not the release's stops it with the older installer left as it was; an architecture
# the release has no file for stops it. Run with the PowerShell to test it under, as: <shell> -File this.ps1 [<shell>]
param([string] $Shell = 'pwsh')
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$script = Join-Path $PSScriptRoot 'install-virtax-install.ps1'
$scratch = Join-Path ([IO.Path]::GetTempPath()) ("install-test-" + [Guid]::NewGuid().ToString('N'))
$served = Join-Path $scratch 'served'
$failed = 0
function Ok([string] $What) { Write-Host "ok: $What" }
function Bad([string] $What) { Write-Host "FAILED: $What"; $script:failed = 1 }

function Write-Release([string] $Version, [string] $Sum) {
    $dir = Join-Path $served "releases\$Version"
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $file = Join-Path $dir 'virtax-install-windows-x86_64.exe'
    [IO.File]::WriteAllText($file, "virtax-install $Version`n")
    if (-not $Sum) { $Sum = (Get-FileHash -Algorithm SHA256 $file).Hash.ToLowerInvariant() }
    [IO.File]::WriteAllText((Join-Path $dir 'SHA256SUMS'), "$Sum  virtax-install-windows-x86_64.exe`n0000000000000000000000000000000000000000000000000000000000000000  virtax-install-linux-x86_64`n")
}
Write-Release '9.9.1'
Write-Release '9.9.2'
Write-Release '9.9.3' ('0' * 64)
[IO.File]::WriteAllText((Join-Path $served 'releases\latest'), "9.9.2`n")

$listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
$listener.Start()
$port = $listener.LocalEndpoint.Port
$listener.Stop()
$server = Start-Process -PassThru -WindowStyle Hidden -FilePath python -ArgumentList @('-m', 'http.server', "$port", '--bind', '127.0.0.1', '--directory', $served)
$base = "http://127.0.0.1:$port"
foreach ($try in 1..50) {
    try { Invoke-WebRequest -UseBasicParsing "$base/releases/latest" | Out-Null; break } catch { Start-Sleep -Milliseconds 100 }
}

# Runs the script in $Dir under $Shell with the environment given: whether it passed, and what it said.
function Invoke-Script([string] $Dir, [hashtable] $Environment) {
    $saved = @{}
    $Environment['VIRTAX_BASE_URL'] = $base
    foreach ($name in $Environment.Keys) {
        $saved[$name] = [Environment]::GetEnvironmentVariable($name)
        [Environment]::SetEnvironmentVariable($name, $Environment[$name])
    }
    try {
        Push-Location $Dir
        # Windows PowerShell 5.1 makes a child's standard error a terminating error of its own when it stops on errors.
        $ErrorActionPreference = 'Continue'
        $said = & $Shell -NoProfile -NonInteractive -Command "irm '$base/install-virtax-install.ps1' | iex" 2>&1 | Out-String
        $passed = $LASTEXITCODE -eq 0
    }
    finally {
        Pop-Location
        foreach ($name in $saved.Keys) { [Environment]::SetEnvironmentVariable($name, $saved[$name]) }
    }
    return @($passed, $said)
}

try {
    Copy-Item $script (Join-Path $served 'install-virtax-install.ps1')
    $here = Join-Path $scratch 'cluster'
    New-Item -ItemType Directory -Path $here | Out-Null
    $exe = Join-Path $here 'virtax-install.exe'

    $passed, $said = Invoke-Script $here @{}
    if ($passed -and (Get-Content -Raw $exe) -eq "virtax-install 9.9.2`n" -and $said -match [regex]::Escape("Installed virtax-install 9.9.2 to $exe")) {
        Ok "the newest release's file is left here as .\virtax-install.exe, and said"
    } else { Bad "the newest release's installer: $said" }
    if ((Get-ChildItem -Force $here).Name -join ',' -eq 'virtax-install.exe') { Ok "nothing else is left in the directory" }
    else { Bad "the directory holds $((Get-ChildItem -Force $here).Name -join ',')" }
    if (-not (Get-Item -Path $exe -Stream 'Zone.Identifier' -ErrorAction SilentlyContinue)) { Ok "the program carries no internet mark" }
    else { Bad "the program carries the internet mark" }

    $passed, $said = Invoke-Script $here @{ VIRTAX_VERSION = '9.9.1' }
    if ($passed -and (Get-Content -Raw $exe) -eq "virtax-install 9.9.1`n") { Ok "a version asked for replaces the installer that is there" }
    else { Bad "a version asked for: $said" }

    $before = (Get-FileHash $exe).Hash
    $passed, $said = Invoke-Script $here @{ VIRTAX_VERSION = '9.9.3' }
    if ($passed) { Bad "a file whose sum is not the release's was taken" }
    elseif ($said -notmatch 'checksum mismatch for') { Bad "a wrong sum stops it without saying so: $said" }
    elseif ((Get-FileHash $exe).Hash -ne $before -or (Get-ChildItem -Force $here).Count -ne 1) { Bad "a wrong sum left the installer that was there changed" }
    else { Ok "a file whose sum is not the release's stops it, and the older installer is left as it was" }

    $elsewhere = Join-Path $scratch 'elsewhere\bin'
    $passed, $said = Invoke-Script $here @{ VIRTAX_INSTALL_DIR = $elsewhere }
    if ($passed -and (Get-Content -Raw (Join-Path $elsewhere 'virtax-install.exe')) -eq "virtax-install 9.9.2`n" -and (Get-Content -Raw $exe) -eq "virtax-install 9.9.1`n") {
        Ok "VIRTAX_INSTALL_DIR names another directory"
    } else { Bad "VIRTAX_INSTALL_DIR: $said" }

    $other = Join-Path $scratch 'arm'
    New-Item -ItemType Directory -Path $other | Out-Null
    $here2 = Join-Path $scratch 'no-architecture'
    New-Item -ItemType Directory -Path $here2 | Out-Null
    $passed, $said = Invoke-Script $here2 @{ PROCESSOR_ARCHITECTURE = $null; PROCESSOR_ARCHITEW6432 = $null }
    if ($passed -and (Get-Content -Raw (Join-Path $here2 'virtax-install.exe')) -eq "virtax-install 9.9.2`n") {
        Ok "a shell started without PROCESSOR_ARCHITECTURE is told the system's architecture by .NET"
    } else { Bad "a shell started without PROCESSOR_ARCHITECTURE: $said" }

    # As a 32-bit PowerShell on Windows on ARM64 is told: Windows sets PROCESSOR_ARCHITECTURE itself for each process.
    $passed, $said = Invoke-Script $other @{ PROCESSOR_ARCHITEW6432 = 'ARM64' }
    if ($passed) { Bad "Windows on ARM64 was taken" }
    elseif ($said -notmatch 'unsupported architecture: ARM64') { Bad "ARM64 stops without saying so: $said" }
    elseif ((Get-ChildItem -Force $other).Count -ne 0) { Bad "ARM64 left something behind" }
    else { Ok "Windows on ARM64 is refused: unsupported architecture: ARM64" }
}
finally {
    Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force $scratch -ErrorAction SilentlyContinue
}
exit $failed
