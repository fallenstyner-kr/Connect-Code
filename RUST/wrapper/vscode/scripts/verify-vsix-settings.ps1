param([Parameter(Mandatory = $true)][string]$VsixPath)
# Log contract: persists numeric verification and version only; failures affect this test only.
$ErrorActionPreference = 'Stop'
$taskRepo = Split-Path -Parent $PSScriptRoot
$taskVsix = (Resolve-Path -LiteralPath $VsixPath).Path
$taskCode = Join-Path $env:LOCALAPPDATA 'Programs/Microsoft VS Code/Code.exe'
if (-not (Test-Path -LiteralPath $taskCode)) { $taskCode = Join-Path $env:ProgramFiles 'Microsoft VS Code/Code.exe' }
if (-not (Test-Path -LiteralPath $taskCode)) { throw 'Local VS Code executable is unavailable' }
$taskRoot = Join-Path ([System.IO.Path]::GetTempPath()) ('connect-settings-probe-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $taskRoot | Out-Null
foreach ($taskDir in @('user', 'extensions', 'workspace')) { New-Item -ItemType Directory -Path (Join-Path $taskRoot $taskDir) | Out-Null }
Add-Type -AssemblyName System.IO.Compression.FileSystem
[System.IO.Compression.ZipFile]::ExtractToDirectory($taskVsix, (Join-Path $taskRoot 'vsix'))
$taskVersion = (Get-Content -LiteralPath (Join-Path $taskRepo 'package.json') -Raw | ConvertFrom-Json).version
$taskReport = Join-Path $taskRepo ('LOG/vsix-settings-' + $taskVersion + '.json')
if (Test-Path -LiteralPath $taskReport) { Remove-Item -LiteralPath $taskReport }
$taskArgs = @(
    '--new-window', '--no-sandbox', '--disable-gpu', '--skip-welcome', '--skip-release-notes', '--disable-workspace-trust',
    ('--user-data-dir=' + (Join-Path $taskRoot 'user')),
    ('--extensions-dir=' + (Join-Path $taskRoot 'extensions')),
    ('--extensionDevelopmentPath=' + (Join-Path $taskRoot 'vsix/extension')),
    ('--extensionTestsPath=' + (Join-Path $PSScriptRoot 'vsix-settings-probe.cjs')),
    (Join-Path $taskRoot 'workspace')
)
$taskProcess = Start-Process -FilePath $taskCode -ArgumentList ($taskArgs | ForEach-Object { '"' + $_ + '"' }) -WindowStyle Hidden -UseNewEnvironment -PassThru
$taskDeadline = [DateTime]::UtcNow.AddSeconds(120)
while (-not (Test-Path -LiteralPath $taskReport)) {
    if ($taskProcess.HasExited) { throw ('VS Code exited before settings verification, code: ' + $taskProcess.ExitCode) }
    if ([DateTime]::UtcNow -gt $taskDeadline) { throw 'VS Code settings probe timed out' }
    Start-Sleep -Seconds 1
}
$taskResult = Get-Content -LiteralPath $taskReport -Raw | ConvertFrom-Json
if (-not $taskResult.ok) { throw $taskResult.error }
Write-Output ('Verified VSIX ' + $taskResult.version + ': ' + $taskResult.results.Count + ' user/workspace setting round trips')
$taskResult.results | Format-Table -AutoSize
# Leave isolated host files in the system temp directory for failure investigation.
