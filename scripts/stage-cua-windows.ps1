# Only payload staging/verification. Dot-sourcing performs no download or execution.
function Get-CuaPython {
    if ($env:PYO3_PYTHON) { return $env:PYO3_PYTHON }
    return (Get-Command python -CommandType Application -ErrorAction Stop).Path
}

function Test-CuaDriver {
    param([Parameter(Mandatory = $true)][string]$DriverRoot)
    $python = Get-CuaPython
    & $python -B (Join-Path $PSScriptRoot "cua_payload.py") verify $DriverRoot
    if ($LASTEXITCODE -ne 0) { throw "CUA receipt/layout validation failed ($LASTEXITCODE)" }
    # cua_payload.py requires exactly all four runtime PE files plus the ABI header/notices.
    foreach ($name in "cua-driver.exe", "cua-driver-uia.exe", "cua_driver_sdk.dll", "cua_driver_node_runtime.node") {
        $signature = Get-AuthenticodeSignature -LiteralPath (Join-Path $DriverRoot $name)
        if ($signature.Status -ne "Valid" -or !$signature.SignerCertificate -or
            $signature.SignerCertificate.Subject -notmatch "Cua AI, Inc\.") {
            throw "CUA file is not a valid Cua AI, Inc. signed payload: $name"
        }
    }
    & $python -B (Join-Path $PSScriptRoot "probe-cua-windows.py") --driver-root $DriverRoot
    if ($LASTEXITCODE -ne 0) { throw "Bounded exact CUA --version check failed ($LASTEXITCODE)" }
}

function Stage-CuaDriver {
    param(
        [Parameter(Mandatory = $true)][string]$DestinationRoot,
        [Parameter(Mandatory = $true)][string]$StagingRoot
    )
    if ($env:GITHUB_ACTIONS -ne "true") { throw "CUA staging is hosted-Windows-only" }
    $destination = Join-Path $DestinationRoot "cua-driver"
    if (Test-Path -LiteralPath $destination) { throw "Refusing existing CUA destination: $destination" }
    # A unique new directory, never replacement/deletion of an existing payload.
    $verified = Join-Path $StagingRoot ("cua-verified-" + [guid]::NewGuid().ToString())
    $python = Get-CuaPython
    & $python -B (Join-Path $PSScriptRoot "cua_payload.py") stage $verified
    if ($LASTEXITCODE -ne 0) { throw "Pinned CUA payload staging failed ($LASTEXITCODE)" }
    try {
        Test-CuaDriver -DriverRoot $verified
        [System.IO.Directory]::Move($verified, $destination)
        & $python -B (Join-Path $PSScriptRoot "cua_payload.py") verify $destination
        if ($LASTEXITCODE -ne 0) { throw "CUA post-move receipt verification failed ($LASTEXITCODE)" }
        Write-Host "Staged hash/signature/version-verified CUA 0.88.2 payload under $destination"
    } finally {
        if (Test-Path -LiteralPath $verified) { Remove-Item -LiteralPath $verified -Recurse -Force }
    }
}