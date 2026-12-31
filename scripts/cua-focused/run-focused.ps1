param(
    [Parameter(Mandatory=$true)]
    [ValidateSet('Build','Measure','Verify')]
    [string]$Stage,
    [Parameter(Mandatory=$true)][string]$Repo,
    [Parameter(Mandatory=$true)][string]$Output,
    [string]$Python = $env:PYO3_PYTHON
)
$ErrorActionPreference = 'Stop'
if (-not [System.IO.Path]::IsPathFullyQualified($Repo) -or -not [System.IO.Path]::IsPathFullyQualified($Output)) {
    throw 'Absolute Repo and new, run-owned Output paths are required'
}
if (-not $Python -or -not (Test-Path -LiteralPath $Python -PathType Leaf)) {
    throw 'Pass the pinned interpreter from scripts/python-runtime.ps1 as -Python; no implicit install'
}
if ($Stage -ne 'Verify' -and ($env:GITHUB_ACTIONS -ne 'true' -or $env:OS -ne 'Windows_NT')) {
    throw 'Build/Measure are explicit hosted-Windows actions only; never compile locally or set a fake hosted flag'
}
$manifest = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'runner-manifest.json') | ConvertFrom-Json
if ($manifest.kind -ne 'focused-postmerge-cua-timing-v1') { throw 'Wrong reviewed runner manifest' }
foreach ($entry in $manifest.derived_runner_sha256.PSObject.Properties) {
    $file = Join-Path (Join-Path $PSScriptRoot 'runner') $entry.Name
    $observed = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($observed -cne $entry.Value) { throw "Reviewed runner source changed: $($entry.Name)" }
}
$entrypoint = Join-Path (Join-Path $PSScriptRoot 'runner') 'cua_wrapper_perf.py'
$overlay = Join-Path $Repo 'scripts/cua_wrapper_perf_overlay.json'
$arguments = @('-B', $entrypoint, '--stage', $Stage.ToLowerInvariant(), '--repo', $Repo,
    '--base', 'aefd73e97b35ac14609ce793649243578d1956ba',
    '--candidate', 'd4222982e3c8c19e5de6f81812d2bebe16e2ddd8',
    '--overlay-dir', $Repo, '--overlay-manifest', $overlay, '--output', $Output)
& $Python @arguments
if ($LASTEXITCODE -ne 0) { throw "Focused $Stage failed ($LASTEXITCODE); preserve the first evidence and stop, no retries" }
