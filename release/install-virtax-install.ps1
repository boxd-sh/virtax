# Installs virtax-install on Windows, as install-virtax-install.sh does elsewhere: the newest release, or the one
# VIRTAX_VERSION names, checked against the release's SHA256SUMS before anything is kept, as virtax-install.exe in the
# directory the person is in, which is where a person keeps the installer of a cluster. Nothing else is changed.
#
#   irm https://storage.googleapis.com/virtax-releases/install-virtax-install.ps1 | iex
#
# VIRTAX_BASE_URL is where releases are taken from, VIRTAX_VERSION the release, and VIRTAX_INSTALL_DIR the directory
# virtax-install.exe goes into (by default the one the person is in).

$DefaultBaseUrl = "https://storage.googleapis.com/virtax-releases"

& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    # Windows PowerShell 5.1 may offer only older TLS than the bucket takes.
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $base = if ($env:VIRTAX_BASE_URL) { $env:VIRTAX_BASE_URL } else { $DefaultBaseUrl }
    if (-not $base) { throw "VIRTAX_BASE_URL cannot be empty" }
    $base = $base.TrimEnd('/')
    $into = if ($env:VIRTAX_INSTALL_DIR) { $env:VIRTAX_INSTALL_DIR } else { (Get-Location -PSProvider FileSystem).ProviderPath }

    # PowerShell 7 runs on Linux and macOS too, where install-virtax-install.sh is the script to use.
    if ($PSVersionTable.PSEdition -eq 'Core' -and -not $IsWindows) {
        throw "unsupported operating system: $([System.Runtime.InteropServices.RuntimeInformation]::OSDescription)"
    }
    # A process may be started without PROCESSOR_ARCHITECTURE (Windows PowerShell 5.1 started from PowerShell 7 can
    # be): .NET's own word for the system's architecture is asked then.
    $arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 }
    elseif ($env:PROCESSOR_ARCHITECTURE) { $env:PROCESSOR_ARCHITECTURE }
    else { "$([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture)".ToUpperInvariant() -replace '^X64$', 'AMD64' }
    if ($arch -ne 'AMD64') { throw "unsupported architecture: $arch (virtax-install is built for Windows on x86-64)" }
    $program = 'virtax-install-windows-x86_64.exe'

    # Each fetched to a file and read from it: the bucket gives a file without an extension, such as latest, as bytes.
    function Get-Fetched($url, $file) {
        Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $file
        $file
    }

    $scratch = Join-Path ([IO.Path]::GetTempPath()) ("virtax-install-" + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $scratch | Out-Null
    try {
        $version = $env:VIRTAX_VERSION
        if (-not $version) {
            $latest = Get-Fetched "$base/releases/latest" (Join-Path $scratch 'latest')
            $version = "$(Get-Content -Raw -LiteralPath $latest)".Trim()
            if (-not $version) { throw "could not determine latest version from $base/releases/latest" }
        }
        $release = "$base/releases/$version"

        Write-Host "Installing virtax-install $version (windows-x86_64)..."
        $sums = Get-Fetched "$release/SHA256SUMS" (Join-Path $scratch 'SHA256SUMS')
        $expected = $null
        foreach ($line in Get-Content -LiteralPath $sums) {
            $sum, $file = $line -split '\s+', 2
            if ($file -eq $program -or $file -eq "*$program") { $expected = $sum; break }
        }
        if (-not $expected) { throw "no prebuilt virtax-install for windows-x86_64 in release $version" }

        $new = Get-Fetched "$release/$program" (Join-Path $scratch $program)
        $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $new).Hash.ToLowerInvariant()
        if ($actual -ne $expected.ToLowerInvariant()) {
            throw "checksum mismatch for $program (expected $expected, got $actual)"
        }
        # Checked above: what Windows marks as come from the internet is taken off, so that it starts without asking.
        Unblock-File -LiteralPath $new

        New-Item -ItemType Directory -Force -Path $into | Out-Null
        $installer = Join-Path $into 'virtax-install.exe'
        $old = Join-Path $into 'virtax-install.exe.old'
        Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
        # An installer that is running cannot be written over, but it can be moved aside.
        if (Test-Path -LiteralPath $installer) { Move-Item -LiteralPath $installer -Destination $old -Force }
        try {
            Move-Item -LiteralPath $new -Destination $installer -Force
        } catch {
            # The one moved aside is put back: a person is never left without an installer.
            if (Test-Path -LiteralPath $old) { Move-Item -LiteralPath $old -Destination $installer -Force }
            throw
        }
        Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
    } finally {
        Remove-Item -LiteralPath $scratch -Recurse -Force -ErrorAction SilentlyContinue
    }
    Write-Host "Installed virtax-install $version to $installer"

    # Only a release N.N.N is attested.
    if ($version -match '^[0-9]+\.[0-9]+\.[0-9]+$') {
        Write-Host ""
        Write-Host "This script checks the program against the release's SHA256SUMS only. To check where it was built too, with the GitHub CLI:"
        Write-Host "  Invoke-WebRequest -UseBasicParsing -OutFile $program $release/$program"
        Write-Host "  gh attestation verify $program --repo boxd-sh/virtax --signer-workflow boxd-sh/virtax/.github/workflows/release.yml --source-ref refs/heads/main"
    }

    Write-Host ""
    Write-Host "Write a starter cluster file beside it with:"
    Write-Host "  & '$installer' init"
}
