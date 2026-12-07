param([Parameter(Mandatory)][string]$Path)

$ErrorActionPreference = 'Stop'

$thumb = $env:OPTIMIZER_SIGN_THUMBPRINT
if ([string]::IsNullOrWhiteSpace($thumb)) {
    Write-Error 'OPTIMIZER_SIGN_THUMBPRINT is not set; refusing to produce an unsigned build in signed mode.'
    exit 1
}

$url = $env:OPTIMIZER_SIGN_TIMESTAMP_URL
if ([string]::IsNullOrWhiteSpace($url)) { $url = 'http://timestamp.digicert.com' }

$signtool = $null
if ($env:OPTIMIZER_SIGNTOOL -and (Test-Path -LiteralPath $env:OPTIMIZER_SIGNTOOL)) {
    $signtool = $env:OPTIMIZER_SIGNTOOL
} else {
    $cmd = Get-Command signtool.exe -ErrorAction SilentlyContinue
    if ($cmd) {
        $signtool = $cmd.Source
    } else {
        $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
        if (Test-Path -LiteralPath $kits) {
            $found = Get-ChildItem -Path $kits -Directory |
                Sort-Object { try { [version]$_.Name } catch { [version]'0.0' } } -Descending |
                ForEach-Object { Join-Path $_.FullName 'x64\signtool.exe' } |
                Where-Object { Test-Path -LiteralPath $_ } |
                Select-Object -First 1
            if ($found) { $signtool = $found }
        }
    }
}
if (-not $signtool) {
    Write-Error 'signtool.exe not found. Install the Windows SDK or set OPTIMIZER_SIGNTOOL.'
    exit 1
}

& $signtool sign /fd sha256 /td sha256 /tr $url /sha1 $thumb $Path
exit $LASTEXITCODE
