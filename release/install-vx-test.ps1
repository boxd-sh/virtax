# The test of install-vx.ps1, on Windows, in the PowerShell that runs it: a release served from this computer, with
# the vx archive given, installed by the script run as a person runs it, in a PowerShell of its own.
# - A wrong sum stops it, and it leaves nothing: no install directory, no vx.exe, no scratch, the path as it was.
# - A good install puts vx.exe among the person's programs, without the mark of the internet, starts it, names the
#   place in the person's own path once, and says where vx is and that a new terminal finds it.
#
#   release/install-vx-test.ps1 <vx-windows-x86_64.zip>
param([Parameter(Mandatory = $true)][string]$Archive)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$script = Join-Path $PSScriptRoot 'install-vx.ps1'
$shell = (Get-Process -Id $PID).Path
$failed = 0
function Fault($said) {
    Write-Host "install-vx-test: $said"
    $script:failed++
}

function Get-UserPath {
    $environment = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment')
    try {
        [string]$environment.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    } finally {
        $environment.Close()
    }
}

function Set-UserPath($path) {
    $environment = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
    try {
        $environment.SetValue('Path', $path, [Microsoft.Win32.RegistryValueKind]::ExpandString)
    } finally {
        $environment.Close()
    }
}

function Get-Scratch {
    @(Get-ChildItem -LiteralPath ([IO.Path]::GetTempPath()) -Directory -Filter 'vx-install-*' -ErrorAction SilentlyContinue)
}

# A release on this computer: releases/latest, and the release's SHA256SUMS and archive, as the bucket has them.
$site = Join-Path ([IO.Path]::GetTempPath()) ("vx-site-" + [Guid]::NewGuid().ToString('N'))
$version = '1.2.3'
$good = Join-Path $site "releases\$version"
$bad = Join-Path $site 'releases\9.9.9'
New-Item -ItemType Directory -Force -Path $good, $bad | Out-Null
Copy-Item -LiteralPath $Archive -Destination (Join-Path $good 'vx-windows-x86_64.zip')
Copy-Item -LiteralPath $Archive -Destination (Join-Path $bad 'vx-windows-x86_64.zip')
$sum = (Get-FileHash -Algorithm SHA256 -LiteralPath $Archive).Hash.ToLowerInvariant()
$ascii = New-Object Text.UTF8Encoding $false
[IO.File]::WriteAllText((Join-Path $good 'SHA256SUMS'), "$sum  vx-windows-x86_64.zip`n", $ascii)
[IO.File]::WriteAllText((Join-Path $bad 'SHA256SUMS'), ('0' * 64) + "  vx-windows-x86_64.zip`n", $ascii)
[IO.File]::WriteAllText((Join-Path $site 'releases\latest'), "$version`n", $ascii)

$listener = New-Object Net.Sockets.TcpListener ([Net.IPAddress]::Loopback, 0)
$listener.Start()
$port = $listener.LocalEndpoint.Port
$listener.Stop()
$server = Start-Process -PassThru -WindowStyle Hidden -FilePath python -ArgumentList '-m', 'http.server', "$port", '--bind', '127.0.0.1', '--directory', "`"$site`""
$base = "http://127.0.0.1:$port"
$until = (Get-Date).AddSeconds(20)
while ($true) {
    try { Invoke-WebRequest -UseBasicParsing "$base/releases/latest" | Out-Null; break } catch {
        if ((Get-Date) -gt $until) { throw "the release's server never answered" }
        Start-Sleep -Milliseconds 200
    }
}

function Install($version, $into, [switch]$NoArchitecture, [string]$Temporary) {
    $env:VIRTAX_BASE_URL = $base
    $env:VIRTAX_VERSION = $version
    $env:VIRTAX_INSTALL_DIR = $into
    $architecture = $env:PROCESSOR_ARCHITECTURE, $env:PROCESSOR_ARCHITEW6432
    $temporaries = $env:TEMP, $env:TMP
    if ($Temporary) { $env:TEMP = $Temporary; $env:TMP = $Temporary }
    if ($NoArchitecture) { Remove-Item Env:\PROCESSOR_ARCHITECTURE, Env:\PROCESSOR_ARCHITEW6432 -ErrorAction SilentlyContinue }
    # Windows PowerShell 5.1 turns what a program writes to its errors into an error, which Stop would throw.
    $ErrorActionPreference = 'Continue'
    try {
        $said = & $shell -NoProfile -ExecutionPolicy Bypass -File $script *>&1 | Out-String
        [pscustomobject]@{ Code = $LASTEXITCODE; Said = $said }
    } finally {
        Remove-Item Env:\VIRTAX_BASE_URL, Env:\VIRTAX_VERSION, Env:\VIRTAX_INSTALL_DIR -ErrorAction SilentlyContinue
        $env:PROCESSOR_ARCHITECTURE, $env:PROCESSOR_ARCHITEW6432 = $architecture
        $env:TEMP, $env:TMP = $temporaries
    }
}

# Said, not checked: whether what Invoke-WebRequest fetches carries the mark here, which Unblock-File takes off.
$fetched = Join-Path $site 'fetched.zip'
Invoke-WebRequest -UseBasicParsing -Uri "$base/releases/$version/vx-windows-x86_64.zip" -OutFile $fetched
$streams = @(Get-Item -LiteralPath $fetched -Stream * | Where-Object { $_.Stream -ne ':$DATA' } | ForEach-Object { $_.Stream })
Write-Host "install-vx-test: what Invoke-WebRequest fetched carries: $(if ($streams) { $streams -join ', ' } else { 'no mark' })"

$pathBefore = Get-UserPath
$scratchBefore = (Get-Scratch).Count
# Where the script puts vx by default, read from its one line that says it.
$placed = Select-String -LiteralPath $script -Pattern "^\`$DefaultInstallDir = '(.+)'$"
if (-not $placed) { throw "install-vx.ps1 has no `$DefaultInstallDir line" }
$default = [Environment]::ExpandEnvironmentVariables($placed.Matches[0].Groups[1].Value)
try {
    # A wrong sum: stopped, and nothing left.
    $into = Join-Path ([IO.Path]::GetTempPath()) ("vx-into-" + [Guid]::NewGuid().ToString('N'))
    $ran = Install '9.9.9' $into
    Write-Host $ran.Said
    if ($ran.Code -eq 0) { Fault "a wrong sum did not stop the script" }
    if ($ran.Said -notmatch 'checksum mismatch for vx-windows-x86_64\.zip') { Fault "a wrong sum was not said: $($ran.Said)" }
    if (Test-Path -LiteralPath $into) { Fault "a wrong sum left $into" }
    if ((Get-Scratch).Count -ne $scratchBefore) { Fault "a wrong sum left its scratch: $((Get-Scratch) -join ', ')" }
    if ((Get-UserPath) -ne $pathBefore) { Fault "a wrong sum changed the path" }

    # A good install of the newest release, where a person's goes.
    if (Test-Path -LiteralPath $default) { throw "$default is there before the test" }
    $ran = Install '' ''
    Write-Host $ran.Said
    $vx = Join-Path $default 'vx.exe'
    if ($ran.Code -ne 0) { Fault "a good install failed: $($ran.Said)" }
    if (-not (Test-Path -LiteralPath $vx -PathType Leaf)) { Fault "a good install left no $vx" }
    if ($ran.Said -notmatch [regex]::Escape("Installed vx to $vx")) { Fault "the install did not say where vx is" }
    if ($ran.Said -notmatch 'Open a new terminal') { Fault "the install did not say a new terminal is needed" }
    $marks = @(Get-Item -LiteralPath $vx -Stream * | Where-Object { $_.Stream -ne ':$DATA' })
    if ($marks.Count -ne 0) { Fault "vx.exe carries $($marks.Stream -join ', ')" }
    $named = @((Get-UserPath) -split ';' | Where-Object { $_.TrimEnd('\') -eq $default })
    if ($named.Count -ne 1) { Fault "the path names $default $($named.Count) times: $(Get-UserPath)" }
    $started = & $vx version 2>&1 | Out-String
    if ($LASTEXITCODE -ne 0) { Fault "vx.exe did not start: $started" }
    Write-Host "vx.exe version: $started"
    if ((Get-Scratch).Count -ne $scratchBefore) { Fault "a good install left its scratch" }

    # A shell started without PROCESSOR_ARCHITECTURE, as Windows PowerShell 5.1 started from PowerShell 7 can be: .NET
    # says the system's architecture.
    $bare = Join-Path ([IO.Path]::GetTempPath()) ("vx-into-" + [Guid]::NewGuid().ToString('N'))
    $ran = Install $version $bare -NoArchitecture
    if ($ran.Code -ne 0) { Fault "a shell started without PROCESSOR_ARCHITECTURE was refused: $($ran.Said)" }
    if (-not (Test-Path -LiteralPath (Join-Path $bare 'vx.exe') -PathType Leaf)) { Fault "a shell started without PROCESSOR_ARCHITECTURE left no vx.exe" }
    Remove-Item -LiteralPath $bare -Recurse -Force -ErrorAction SilentlyContinue

    # The last move failing: the vx that was there is put back. The script's scratch is in a directory whose files may
    # not be deleted, so the new vx.exe cannot be moved out of it, while the old one can still be moved aside.
    $kept = Join-Path ([IO.Path]::GetTempPath()) ("vx-into-" + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $kept | Out-Null
    [IO.File]::WriteAllText((Join-Path $kept 'vx.exe'), "the vx that was there`n", $ascii)
    $stuck = Join-Path ([IO.Path]::GetTempPath()) ("vx-stuck-" + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $stuck | Out-Null
    $acl = Get-Acl -LiteralPath $stuck
    $me = [Security.Principal.WindowsIdentity]::GetCurrent().User
    $denied = New-Object Security.AccessControl.FileSystemAccessRule($me, 'Delete, DeleteSubdirectoriesAndFiles', 'ContainerInherit, ObjectInherit', 'None', 'Deny')
    $acl.AddAccessRule($denied)
    Set-Acl -LiteralPath $stuck -AclObject $acl
    try {
        $ran = Install $version $kept -Temporary $stuck
        if ($ran.Code -eq 0) { Fault "an install whose last move cannot be made passed" }
        if ($ran.Said -notmatch 'the vx that was there is left as it was') { Fault "a failed last move was not said: $($ran.Said)" }
        $left = Get-Content -Raw -LiteralPath (Join-Path $kept 'vx.exe') -ErrorAction SilentlyContinue
        if ($left -ne "the vx that was there`n") { Fault "a failed last move did not put the old vx back: $left" }
        if (Test-Path -LiteralPath (Join-Path $kept 'vx.exe.old')) { Fault "a failed last move left vx.exe.old" }
    } finally {
        $acl.RemoveAccessRule($denied) | Out-Null
        Set-Acl -LiteralPath $stuck -AclObject $acl
        Remove-Item -LiteralPath $stuck, $kept -Recurse -Force -ErrorAction SilentlyContinue
    }

    # Again, over the vx it put there: the path still names the place once.
    $ran = Install $version ''
    if ($ran.Code -ne 0) { Fault "an install over vx failed: $($ran.Said)" }
    $named = @((Get-UserPath) -split ';' | Where-Object { $_.TrimEnd('\') -eq $default })
    if ($named.Count -ne 1) { Fault "a second install named $default $($named.Count) times" }
} finally {
    Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue
    Set-UserPath $pathBefore
    Remove-Item -LiteralPath $default, $site -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failed -ne 0) {
    Write-Host "install-vx-test: $failed failed"
    exit 1
}
Write-Host "install-vx-test: passed in PowerShell $($PSVersionTable.PSVersion)"
