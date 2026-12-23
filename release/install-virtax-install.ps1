# Leaves the release's virtax-install for Windows as .\virtax-install.exe, in the directory the person is in, once it
# matches the release's SHA256SUMS. Run as: irm <base>/install-virtax-install.ps1 | iex
# A failure is thrown, never an exit, so that a script given to iex leaves the person's shell open.
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'

    $DefaultBaseUrl = "https://storage.googleapis.com/virtax-releases"
    $BaseUrl = if ($env:VIRTAX_BASE_URL) { $env:VIRTAX_BASE_URL } else { $DefaultBaseUrl }
    $Version = $env:VIRTAX_VERSION
    $InstallDir = if ($env:VIRTAX_INSTALL_DIR) { $env:VIRTAX_INSTALL_DIR } else { (Get-Location -PSProvider FileSystem).Path }

    if (-not $BaseUrl) {
        throw "VIRTAX_BASE_URL cannot be empty"
    }
    $BaseUrl = $BaseUrl.TrimEnd('/')

    # PowerShell 7 runs on Linux and macOS too, where install-virtax-install.sh is the script to use.
    if ($PSVersionTable.PSEdition -eq 'Core' -and -not $IsWindows) {
        throw "unsupported operating system: $([System.Runtime.InteropServices.RuntimeInformation]::OSDescription)"
    }

    # A 32-bit PowerShell on 64-bit Windows says the computer's own architecture in PROCESSOR_ARCHITEW6432.
    $machine = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 }
    elseif ($env:PROCESSOR_ARCHITECTURE) { $env:PROCESSOR_ARCHITECTURE }
    else { "$([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture)".ToUpperInvariant() }
    $arch = switch ($machine) {
        { $_ -in 'AMD64', 'X64' } { 'x86_64' }
        default { throw "unsupported architecture: $machine" }
    }

    # Windows PowerShell 5.1 may not offer TLS 1.2 unless asked.
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $scratch = Join-Path ([IO.Path]::GetTempPath()) ("virtax-install-" + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $scratch | Out-Null
    try {
        function Get-ReleaseFile([string] $Url, [string] $To) {
            Invoke-WebRequest -UseBasicParsing -Uri $Url -OutFile $To
        }

        if (-not $Version) {
            Get-ReleaseFile "$BaseUrl/releases/latest" (Join-Path $scratch 'latest')
            $Version = (Get-Content -Raw (Join-Path $scratch 'latest')).Trim()
            if (-not $Version) {
                throw "could not determine latest version from $BaseUrl/releases/latest"
            }
        }

        $releaseUrl = "$BaseUrl/releases/$Version"
        $program = "virtax-install-windows-$arch.exe"

        Write-Host "Installing virtax-install $Version (windows-$arch)..."
        $sums = Join-Path $scratch 'SHA256SUMS'
        Get-ReleaseFile "$releaseUrl/SHA256SUMS" $sums

        $expected = $null
        foreach ($line in Get-Content $sums) {
            $fields = $line -split '\s+', 2
            if ($fields.Count -eq 2 -and ($fields[1] -eq $program -or $fields[1] -eq "*$program")) {
                $expected = $fields[0]
                break
            }
        }
        if (-not $expected) {
            throw "no prebuilt virtax-install for windows-$arch in release $Version"
        }

        $downloaded = Join-Path $scratch $program
        Get-ReleaseFile "$releaseUrl/$program" $downloaded
        $actual = (Get-FileHash -Algorithm SHA256 -Path $downloaded).Hash.ToLowerInvariant()
        if ($actual -ne $expected.ToLowerInvariant()) {
            throw "checksum mismatch for $downloaded (expected $expected, got $actual)"
        }

        New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
        $dest = Join-Path $InstallDir 'virtax-install.exe'
        $new = Join-Path $InstallDir 'virtax-install.exe.new'
        Copy-Item -Force -Path $downloaded -Destination $new
        # The programs are not signed (yet): the internet's mark is taken off so Windows starts it without asking.
        Unblock-File -Path $new
        Move-Item -Force -Path $new -Destination $dest

        Write-Host "Installed virtax-install $Version to $dest"

        # Only a release N.N.N is attested.
        if ($Version -match '^[0-9]+\.[0-9]+\.[0-9]+$') {
            Write-Host ""
            Write-Host "This script checks the program against the release's SHA256SUMS only. To check where it was built too, with the GitHub CLI:"
            Write-Host "  Invoke-WebRequest -UseBasicParsing -OutFile $program $releaseUrl/$program"
            Write-Host "  gh attestation verify $program --repo boxd-sh/virtax --signer-workflow boxd-sh/virtax/.github/workflows/release.yml --source-ref refs/heads/main"
        }

        Write-Host ""
        Write-Host "Write a starter cluster file beside it with:"
        Write-Host "  & '$dest' init"
    }
    finally {
        Remove-Item -Recurse -Force -Path $scratch -ErrorAction SilentlyContinue
    }
}
