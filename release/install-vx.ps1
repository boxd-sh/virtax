# Installs vx on Windows, as install-vx.sh does elsewhere: the newest release, or the one VIRTAX_VERSION names, checked
# against the release's SHA256SUMS before anything is kept, into the person's own programs, with the person's own path
# made to name the place. No administrator is needed.
#
#   irm https://storage.googleapis.com/virtax-releases/install-vx.ps1 | iex
#
# VIRTAX_BASE_URL is where releases are taken from, VIRTAX_VERSION the release, and VIRTAX_INSTALL_DIR the directory
# vx.exe goes into (by default $DefaultInstallDir, below).

$DefaultBaseUrl = "https://storage.googleapis.com/virtax-releases"
# Where vx.exe goes unless VIRTAX_INSTALL_DIR says otherwise, with Windows' %NAME% for a variable. The one place it is
# written: install-vx-test.ps1 reads it from this line.
$DefaultInstallDir = '%LOCALAPPDATA%\Programs\virtax'

& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    # PowerShell 7 runs on Linux and macOS too, where install-vx.sh is the script to use.
    if ($PSVersionTable.PSEdition -eq 'Core' -and -not $IsWindows) {
        throw "unsupported operating system: $([System.Runtime.InteropServices.RuntimeInformation]::OSDescription) (install-vx.ps1 installs vx on Windows; elsewhere, install-vx.sh does)"
    }
    # Windows PowerShell 5.1 may offer only older TLS than the bucket takes.
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $base = if ($env:VIRTAX_BASE_URL) { $env:VIRTAX_BASE_URL } else { $DefaultBaseUrl }
    if (-not $base) { throw "VIRTAX_BASE_URL cannot be empty" }
    $base = $base.TrimEnd('/')
    $into = if ($env:VIRTAX_INSTALL_DIR) { $env:VIRTAX_INSTALL_DIR } else { [Environment]::ExpandEnvironmentVariables($DefaultInstallDir) }

    # A process may be started without PROCESSOR_ARCHITECTURE (Windows PowerShell 5.1 started from PowerShell 7 can
    # be): .NET's own word for the system's architecture is asked then.
    $arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 }
    elseif ($env:PROCESSOR_ARCHITECTURE) { $env:PROCESSOR_ARCHITECTURE }
    else { "$([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture)".ToUpperInvariant() -replace '^X64$', 'AMD64' }
    if ($arch -ne 'AMD64') { throw "unsupported architecture: $arch (vx is built for Windows on x86-64)" }
    $archive = 'vx-windows-x86_64.zip'

    # Each fetched to a file and read from it: the bucket gives a file without an extension, such as latest, as bytes.
    function Get-Fetched($url, $file) {
        Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $file
        $file
    }

    $scratch = Join-Path ([IO.Path]::GetTempPath()) ("vx-install-" + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $scratch | Out-Null
    try {
        $version = $env:VIRTAX_VERSION
        if (-not $version) {
            $latest = Get-Fetched "$base/releases/latest" (Join-Path $scratch 'latest')
            $version = "$(Get-Content -Raw -LiteralPath $latest)".Trim()
            if (-not $version) { throw "could not determine latest version from $base/releases/latest" }
        }
        $release = "$base/releases/$version"

        Write-Host "Installing vx $version (windows-x86_64)..."
        $sums = Get-Fetched "$release/SHA256SUMS" (Join-Path $scratch 'SHA256SUMS')
        $expected = $null
        foreach ($line in Get-Content -LiteralPath $sums) {
            $sum, $file = $line -split '\s+', 2
            if ($file -eq $archive -or $file -eq "*$archive") { $expected = $sum; break }
        }
        if (-not $expected) { throw "no prebuilt vx archive for windows-x86_64 in release $version" }

        $zip = Get-Fetched "$release/$archive" (Join-Path $scratch $archive)
        $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash.ToLowerInvariant()
        if ($actual -ne $expected.ToLowerInvariant()) {
            throw "checksum mismatch for $archive (expected $expected, got $actual)"
        }

        $unpacked = Join-Path $scratch 'vx'
        Expand-Archive -LiteralPath $zip -DestinationPath $unpacked
        $new = Join-Path $unpacked 'vx.exe'
        if (-not (Test-Path -LiteralPath $new -PathType Leaf)) { throw "$archive holds no vx.exe" }
        # Checked above: what Windows marks as come from the internet is taken off, so that vx starts without asking.
        Unblock-File -LiteralPath $new

        New-Item -ItemType Directory -Force -Path $into | Out-Null
        $vx = Join-Path $into 'vx.exe'
        $old = Join-Path $into 'vx.exe.old'
        Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
        # A vx that is running cannot be written over, but it can be moved aside.
        if (Test-Path -LiteralPath $vx) { Move-Item -LiteralPath $vx -Destination $old -Force }
        try {
            Move-Item -LiteralPath $new -Destination $vx -Force
        } catch {
            # The vx that was there is put back, so that a failed install leaves the person the program they had.
            if (Test-Path -LiteralPath $old) { Move-Item -LiteralPath $old -Destination $vx -Force }
            throw "vx.exe could not be put in ${into}, and the vx that was there is left as it was: $_"
        }
        Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
    } finally {
        Remove-Item -LiteralPath $scratch -Recurse -Force -ErrorAction SilentlyContinue
    }
    Write-Host "Installed vx to $vx"

    # Only a release N.N.N is attested.
    if ($version -match '^[0-9]+\.[0-9]+\.[0-9]+$') {
        Write-Host ""
        Write-Host "This script checks the archive against the release's SHA256SUMS only. To check where it was built too, with the GitHub CLI:"
        Write-Host "  Invoke-WebRequest -UseBasicParsing -OutFile $archive $release/$archive"
        Write-Host "  gh attestation verify $archive --repo boxd-sh/virtax --signer-workflow boxd-sh/virtax/.github/workflows/release.yml --source-ref refs/heads/main"
    }

    # The person's own path, as the registry keeps it: names such as %USERPROFILE% stay unexpanded.
    $environment = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
    try {
        $path = [string]$environment.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        $named = $path -split ';' | Where-Object { $_ } | ForEach-Object {
            [Environment]::ExpandEnvironmentVariables($_).TrimEnd('\')
        }
        if ($named -notcontains $into.TrimEnd('\')) {
            $joined = (@($path.TrimEnd(';'), $into) | Where-Object { $_ }) -join ';'
            $environment.SetValue('Path', $joined, [Microsoft.Win32.RegistryValueKind]::ExpandString)
            # Setting a variable of the person's tells every program that their environment changed, so that a
            # terminal started from now on finds vx.
            [Environment]::SetEnvironmentVariable('VIRTAX_INSTALLED', '1', 'User')
            [Environment]::SetEnvironmentVariable('VIRTAX_INSTALLED', $null, 'User')
            Write-Host ""
            Write-Host "Added $into to your path. Open a new terminal for vx to be found there."
        } elseif (-not (($env:Path -split ';' | ForEach-Object { $_.TrimEnd('\') }) -contains $into.TrimEnd('\'))) {
            Write-Host ""
            Write-Host "Your path names $into. Open a new terminal for vx to be found there."
        }
    } finally {
        $environment.Close()
    }

    Write-Host ""
    Write-Host "Enable shell completions with:"
    Write-Host "  vx completion --help"
}
