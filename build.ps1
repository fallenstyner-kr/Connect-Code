# CONNECT Code — 빌드 디스패처 (desktop · vscode · vs2022)
#
# 각 타깃은 이미 자기 빌드 스크립트를 갖고 있다 (cargo workspace / wrapper/vscode/scripts/
# build-vsix-win.mjs / vs2022/build.ps1). 이 파일은 그 셋을 한 자리에서 부르는 얇은 래퍼다 —
# 로직은 각 스크립트에 두고, 여기서는 경로만 잡는다. 상세는 BUILD.md.
param(
    [ValidateSet('desktop', 'vscode', 'vs2022', 'all')][string]$Target = 'all',
    [ValidateSet('Debug', 'Release')][string]$Configuration = 'Release'
)

# cargo/node 는 stderr 로 진행 출력을 쓴다 — Stop 으로 두면 stderr 라인에서
# NativeCommandError 로 스크립트가 죽는다 (실패 판정은 $LASTEXITCODE 로 한다).
$ErrorActionPreference = 'Continue'
$rust = Join-Path $PSScriptRoot 'RUST'
$dist = Join-Path $PSScriptRoot 'dist'

# 빌드 산출물을 dist\ 에 복사한다 (dist 는 사본 폴더 — 원본은 각 빌드 경로에 둔다:
# cargo 는 target\ 을 자기가 재링크할 수 있고 MSBuild 는 bin\ 을 매 빌드 다시 만든다).
function Copy-Dist([string]$pattern) {
    $found = @(Get-ChildItem $pattern -File -ErrorAction SilentlyContinue)
    if ($found.Count -eq 0) { Write-Warning "dist 복사 대상 없음: $pattern"; return }
    foreach ($f in $found) {
        Copy-Item $f.FullName -Destination $dist -Force
        Write-Host "dist\$($f.Name) <- $([math]::Round($f.Length / 1KB, 1)) KB"
    }
}

function Run-Cargo {
    Push-Location $rust
    try {
        $flags = if ($Configuration -eq 'Release') { @('build', '-p', 'connect-desktop', '--release') } else { @('build', '-p', 'connect-desktop') }
        Write-Host "cargo $($flags -join ' ')"
        & cargo @flags
        if ($LASTEXITCODE -ne 0) { throw "cargo build 실패 ($LASTEXITCODE)" }
        Copy-Dist (Join-Path $rust "target\$Configuration\connect-desktop.exe")
    } finally { Pop-Location }
}

function Run-VsCode {
    Push-Location (Join-Path $rust 'wrapper\vscode')
    try {
        Write-Host 'node scripts\build-vsix-win.mjs'
        & node scripts\build-vsix-win.mjs
        if ($LASTEXITCODE -ne 0) { throw "vscode 빌드 실패 ($LASTEXITCODE)" }
        Copy-Dist (Join-Path $rust 'wrapper\vscode\vsix\connect-code-*.vsix')
    } finally { Pop-Location }
}

function Run-Vs2022 {
    Push-Location (Join-Path $rust 'wrapper\vs2022')
    try {
        Write-Host ".\build.ps1 -Configuration $Configuration"
        & .\build.ps1 -Configuration $Configuration
        if ($LASTEXITCODE -ne 0) { throw "vs2022 빌드 실패 ($LASTEXITCODE)" }
        Copy-Dist (Join-Path $rust "wrapper\vs2022\ConnectCode.Vs2022\bin\$Configuration\*.vsix")
    } finally { Pop-Location }
}

switch ($Target) {
    'desktop' { Run-Cargo }
    'vscode'  { Run-VsCode }
    'vs2022'  { Run-Vs2022 }
    'all'     { Run-Cargo; Run-VsCode; Run-Vs2022 }
}
