param(
    [string]$Destination = "",
    [string]$StagingDirectory = ""
)
$ErrorActionPreference = "Stop"
$stage = $null
$temporaryRoot = $null

function Stage-CuaDriver {
    param(
        [Parameter(Mandatory = $true)][string]$DestinationRoot,
        [Parameter(Mandatory = $true)][string]$StagingRoot
    )
    $version = "0.76.3"
    $releaseCommit = "c41cbc0c629bcf7eafea959a6ed4919b9717eecf"
    $url = "https://github.com/trycua/cua/releases/download/cua-driver-rs-v$version/cua-driver-rs-$version-windows-x86_64-binary.zip"
    $archiveSha256 = "be2aee04a0cb2b9167910f1a34e5a42c7d01d6493dd3123de315cd63ad0899a4"
    $archive = Join-Path $StagingRoot "cua-driver-$version.zip"
    $unpacked = Join-Path $StagingRoot "cua-driver-$version-unpacked"

    Write-Host "Fetching pinned cua-driver $version"
    Invoke-WebRequest -Uri $url -OutFile $archive -UseBasicParsing
    $actualArchiveSha256 = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actualArchiveSha256 -ne $archiveSha256) {
        throw "Pinned cua-driver archive checksum mismatch: $actualArchiveSha256"
    }
    if (Test-Path -LiteralPath $unpacked) { Remove-Item -LiteralPath $unpacked -Recurse -Force }
    Expand-Archive -LiteralPath $archive -DestinationPath $unpacked -Force

    $driverCandidates = @(Get-ChildItem -LiteralPath $unpacked -Filter "cua-driver.exe" -File -Recurse)
    if ($driverCandidates.Count -ne 1) { throw "Pinned cua-driver archive must contain exactly one cua-driver.exe" }
    $payload = $driverCandidates[0].Directory.FullName
    $required = @(
        "cua-driver.exe",
        "cua-driver-uia.exe",
        "cua-cursor-theme.exe",
        "cua_driver_sdk.dll",
        "cua_driver_node_runtime.node"
    )
    foreach ($name in $required) {
        $path = Join-Path $payload $name
        if (!(Test-Path -LiteralPath $path -PathType Leaf)) { throw "Pinned cua-driver payload is missing $name" }
    }

    $signedFiles = @(Get-ChildItem -LiteralPath $payload -File -Recurse |
        Where-Object { $_.Extension.ToLowerInvariant() -in @(".exe", ".dll", ".node") })
    foreach ($file in $signedFiles) {
        $signature = Get-AuthenticodeSignature -LiteralPath $file.FullName
        if ($signature.Status -ne "Valid" -or !$signature.SignerCertificate -or
            $signature.SignerCertificate.Subject -notmatch "Cua AI, Inc\.") {
            throw "Pinned cua-driver file is not a valid Cua AI, Inc. signed payload: $($file.Name)"
        }
    }
    $versionProbe = & $driverCandidates[0].FullName --version 2>&1
    if ($LASTEXITCODE -ne 0) { throw "Pinned cua-driver --version probe failed: $versionProbe" }

    $destination = Join-Path $DestinationRoot "cua-driver"
    if (Test-Path -LiteralPath $destination) { Remove-Item -LiteralPath $destination -Recurse -Force }
    $null = New-Item -ItemType Directory -Path $destination -Force
    Copy-Item -Path (Join-Path $payload "*") -Destination $destination -Recurse -Force

    $files = [ordered]@{}
    foreach ($file in Get-ChildItem -LiteralPath $destination -File -Recurse) {
        $relative = $file.FullName.Substring($destination.Length).TrimStart([char]92, [char]47)
        $files[$relative] = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    }
    $receipt = [ordered]@{
        package = "cua-driver"
        version = $version
        binary = "cua-driver.exe"
        archive_sha256 = $archiveSha256
        release_commit = $releaseCommit
        files = $files
    }
    $receiptJson = $receipt | ConvertTo-Json -Depth 6
    [System.IO.File]::WriteAllText(
        (Join-Path $destination "mercury-cua-driver.json"),
        $receiptJson,
        [System.Text.UTF8Encoding]::new($false)
    )

    $noticeBase = "https://raw.githubusercontent.com/trycua/cua/$releaseCommit/libs/cua-driver/rust"
    Invoke-WebRequest -Uri "$noticeBase/../../../LICENSE.md" -OutFile (Join-Path $destination "LICENSE") -UseBasicParsing
    Invoke-WebRequest -Uri "$noticeBase/THIRD_PARTY_NOTICES.md" -OutFile (Join-Path $destination "THIRD_PARTY_NOTICES.md") -UseBasicParsing
    Write-Host "Staged verified cua-driver payload and receipt under $destination"
}

Push-Location (Join-Path $PSScriptRoot "..")
try {
    if (!$Destination) { $Destination = Join-Path $PWD "dist" }
    # An explicit staging directory is retained for package inspection.
    $temporaryRoot = if (!$StagingDirectory) {
        Get-Item -LiteralPath ([System.IO.Path]::GetTempPath())
    }
    $stagePath = if ($temporaryRoot) {
        Join-Path $temporaryRoot.FullName ([guid]::NewGuid().ToString())
    } else {
        $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($StagingDirectory)
    }
    $stage = (New-Item -ItemType Directory -Path $stagePath).FullName
    $root = Join-Path $stage "Mercury"
    $null = New-Item -ItemType Directory -Path "$root/Notices" -Force
    $null = New-Item -ItemType Directory -Path $Destination -Force
    # mercury-python-host embeds this exact CPython; it ships in python\ with its DLLs beside the host.
    # An explicit target keeps Zen 4 flags on the shipped binaries while Cargo leaves build scripts
    # and proc-macros at the runner-safe host target.
    $target = "x86_64-pc-windows-msvc"
    if (!$env:PYO3_PYTHON) { $env:PYO3_PYTHON = & (Join-Path $PSScriptRoot "python-runtime.ps1") }
    cargo build --locked --release --target $target -p mercury-cliproxyapi-launcher --features embedded-herdr --bin mercury-cliproxyapi-desktop
    if ($LASTEXITCODE -ne 0) { throw "Cargo build failed ($LASTEXITCODE)" }
    cargo build --locked --release --target $target -p mercury-python-host
    if ($LASTEXITCODE -ne 0) { throw "Cargo build failed ($LASTEXITCODE)" }
    $meta = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw "Cargo metadata failed" }
    Copy-Item "$($meta.target_directory)/$target/release/mercury-cliproxyapi-desktop.exe" "$root/Mercury.exe"
    $fixture = & (Join-Path $PSScriptRoot "prepare-herdr.ps1")
    $fixtureDir = Split-Path -Parent $fixture
    Copy-Item (Join-Path $fixtureDir "conpty") $root -Recurse
    Copy-Item (Join-Path $fixtureDir "THIRD-PARTY-NOTICES") "$root/Notices/Herdr-THIRD-PARTY-NOTICES" -Recurse
    Copy-Item (Join-Path $fixtureDir "LICENSE") "$root/Notices/Herdr-LICENSE"
    Copy-Item "$($meta.target_directory)/$target/release/mercury-python-host.exe" $root
    $prefix = & $env:PYO3_PYTHON -c "import sys; print(sys.base_prefix)"
    # Everything plugins can use; not tests, IDLE, Tk, headers, import libraries or the interpreter executables.
    robocopy $prefix (Join-Path $root "python") /E /NFL /NDL /NJH /NJS /NP /XD (Join-Path $prefix "Lib/test") (Join-Path $prefix "Lib/idlelib") (Join-Path $prefix "Lib/tkinter") (Join-Path $prefix "Lib/turtledemo") (Join-Path $prefix "tcl") (Join-Path $prefix "include") (Join-Path $prefix "libs") (Join-Path $prefix "Scripts") /XF python.exe pythonw.exe _tkinter.pyd tcl*.dll tk*.dll
    if ($LASTEXITCODE -ge 8) { throw "Could not copy the Python runtime ($LASTEXITCODE)" }
    $global:LASTEXITCODE = 0
    # The loader finds python3XX.dll and the VC runtime next to the executable.
    Get-ChildItem $prefix -File | Where-Object { $_.Name -match '^(python3\d*|vcruntime140(_1)?)\.dll$' } | Copy-Item -Destination $root
    $hostExe = Join-Path $root "mercury-python-host.exe"
    # The staged host can be tuned for a CPU the packaging machine does not have (Zen 4
    # builds run on hosted Intel runners), so MERCURY_PYTHON_PROBE_HOST can point at a
    # baseline build: the probe only checks that the bundled Python resolves next to the
    # host, which is target-independent. The tuned binary always ships.
    $probeHost = if ($env:MERCURY_PYTHON_PROBE_HOST) { $env:MERCURY_PYTHON_PROBE_HOST } else { $hostExe }
    if ($probeHost -ne $hostExe) { Copy-Item -LiteralPath $probeHost -Destination $hostExe -Force }
    $probeStdout = Join-Path $stage "mercury-python-host-version.stdout.txt"
    $probeStderr = Join-Path $stage "mercury-python-host-version.stderr.txt"
    $probe = Start-Process -FilePath $hostExe -ArgumentList "--version" -NoNewWindow -Wait -PassThru `
        -RedirectStandardOutput $probeStdout -RedirectStandardError $probeStderr
    $reported = [System.String]::Empty
    if (Test-Path -LiteralPath $probeStdout) {
        $reported = [System.IO.File]::ReadAllText($probeStdout)
    }
    $probeError = [System.String]::Empty
    if (Test-Path -LiteralPath $probeStderr) {
        $probeError = [System.IO.File]::ReadAllText($probeStderr)
    }
    $reported = $reported.Trim()
    $probeError = $probeError.Trim()
    if ($probe.ExitCode -ne 0 -or $reported -notmatch '\\Mercury\\python$') {
        throw "mercury-python-host bundled-Python probe failed (exit code $($probe.ExitCode)); stdout: $reported; stderr: $probeError"
    }
    Write-Host "Bundled Python probe: $reported"
    if ($probeHost -ne $hostExe) {
        Copy-Item -LiteralPath "$($meta.target_directory)/$target/release/mercury-python-host.exe" -Destination $hostExe -Force
    }
    Copy-Item "assets/icon.ico" "$root/Mercury.ico"
    New-Item -ItemType Directory -Path "$root/Notices" -Force | Out-Null
    & $env:PYO3_PYTHON "scripts/reliquary-notices.py" stage "$root/Notices" "$root/Mercury.exe" --no-verify
    if ($LASTEXITCODE -ne 0) { Write-Warning "Notice staging exited $LASTEXITCODE; continuing Windows packaging" }
    & $env:PYO3_PYTHON "scripts/stage-whatsapp-bridge.py" "$root/whatsapp-bridge"
    if ($LASTEXITCODE -ne 0) { throw "Could not stage the WhatsApp bridge ($LASTEXITCODE)" }
    Get-ChildItem "crates/desktop/assets/fonts" -File | Where-Object { $_.Name -match '(NOTICE|LICENSE).*\.txt$' } | Copy-Item -Destination "$root/Notices"
    Stage-CuaDriver -DestinationRoot $root -StagingRoot $stage
    # Authenticode, when a certificate is given (a .pfx path and its password).
    if ($env:WINDOWS_CERTIFICATE) {
        $signtool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" | Sort-Object FullName | Select-Object -Last 1
        if (!$signtool) { throw "signtool is not installed" }
        function Sign($file) {
            & $signtool.FullName sign /f $env:WINDOWS_CERTIFICATE /p $env:WINDOWS_CERTIFICATE_PASSWORD /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 $file
            if ($LASTEXITCODE -ne 0) { throw "Could not sign $file" }
        }
        Sign "$root/Mercury.exe"; Sign "$root/mercury-python-host.exe"
    }
    $iscc = @(
        "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
        "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
    ) | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
    if (!$iscc) {
        $iscc = Get-Command ISCC.exe -CommandType Application -ErrorAction SilentlyContinue |
            Select-Object -First 1 -ExpandProperty Path
    }
    if ($iscc) {
        $version = ($meta.packages | Where-Object { $_.name -eq "mercury-desktop" }).version
        & $iscc /Qp "/DSourceDir=$root" "/DOutputDir=$((Resolve-Path $Destination).Path)" "/DAppVersion=$version" packaging/windows/mercury.iss
        if ($LASTEXITCODE -ne 0) { throw "Could not build the installer ($LASTEXITCODE)" }
        if ($env:WINDOWS_CERTIFICATE) { Sign (Join-Path $Destination "Mercury-windows-AMD64-setup.exe") }
        Copy-Item "$Destination/Mercury-windows-AMD64-setup.exe" "$Destination/Hermes-windows-AMD64-setup.exe" -Force
    } else { Write-Warning "Inno Setup 6 is not installed; no installer was built" }
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $archive = Join-Path $stage "Mercury.zip"
    [System.IO.Compression.ZipFile]::CreateFromDirectory(
        $root, $archive, [System.IO.Compression.CompressionLevel]::Optimal, $true)
    Copy-Item -LiteralPath $archive -Destination (Join-Path $Destination "Mercury-windows-$env:PROCESSOR_ARCHITECTURE.zip") -Force
    # Preserve the launch path older scripted installers expect in the ZIP.
    $legacy = Join-Path $stage "Hermes"
    Copy-Item -LiteralPath $root -Destination $legacy -Recurse
    Rename-Item -LiteralPath "$legacy/Mercury.exe" -NewName "Hermes.exe"
    $legacyZip = Join-Path $stage "Hermes.zip"
    [System.IO.Compression.ZipFile]::CreateFromDirectory(
        $legacy, $legacyZip, [System.IO.Compression.CompressionLevel]::Optimal, $true)
    Copy-Item -LiteralPath $legacyZip -Destination "$Destination/Hermes-windows-$env:PROCESSOR_ARCHITECTURE.zip" -Force
} finally {
    try {
        if ($temporaryRoot -and $stage -and (Test-Path -LiteralPath $stage)) {
            $ownedStage = Get-Item -LiteralPath $stage -Force
            if ($ownedStage.PSIsContainer -and
                $ownedStage.Parent.FullName.TrimEnd([char]'\') -eq $temporaryRoot.FullName.TrimEnd([char]'\') -and
                !$ownedStage.Attributes.HasFlag([System.IO.FileAttributes]::ReparsePoint)) {
                Remove-Item -LiteralPath $ownedStage.FullName -Recurse -Force
            } else {
                Write-Warning "Skipping cleanup of unexpected staging path: $stage"
            }
        }
    } finally {
        Pop-Location
    }
}
