# Connect Code — 빌드 디스패처 (desktop · vscode · vs2022)
#
# 각 타깃은 이미 자기 빌드 스크립트를 갖고 있다 (cargo workspace / wrapper/vscode/scripts/
# build-vsix-win.mjs / vs2022/build.ps1). 이 파일은 그 셋을 한 자리에서 부르는 얇은 래퍼다 —
# 로직은 각 스크립트에 두고, 여기서는 경로만 잡는다. 상세는 BUILD.md.
param(
    [ValidateSet('desktop', 'installer', 'vscode', 'vs2022', 'all')][string]$Target = 'all',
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
    if (-not (Test-Path -Path $dist -PathType Container)) {
        New-Item -ItemType Directory -Path $dist -Force | Out-Null
    }
    foreach ($f in $found) {
        Copy-Item $f.FullName -Destination $dist -Force
        Write-Host "dist\$($f.Name) <- $([math]::Round($f.Length / 1KB, 1)) KB"
    }
}

# 12차 QA BUG-002: 버전이 파일 이름에 박힌 산출물(설치기 · VSIX)은 새 버전을 복사해도 전
# 버전 파일이 `dist\` 에 그대로 남아, 사용자가 `dist\` 를 통째로 받으면 구버전을 고를 수
# 있었다. 새로 만들 파일과 같은 패턴이면서 이름이 다른(= 버전이 다른) 파일만 지운다 —
# `$keepName` 자신은 지우지 않는다.
function Remove-StaleVersioned([string]$globPattern, [string]$keepName) {
    Get-ChildItem (Join-Path $dist $globPattern) -File -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -ne $keepName } |
        ForEach-Object {
            Write-Host "dist\$($_.Name) 제거 (구버전)"
            Remove-Item $_.FullName -Force -ErrorAction SilentlyContinue
        }
}

function Run-Cargo {
    Push-Location $rust
    try {
        $flags = if ($Configuration -eq 'Release') { @('build', '--workspace', '--release') } else { @('build', '--workspace') }
        Write-Host "cargo $($flags -join ' ')"
        & cargo @flags
        if ($LASTEXITCODE -ne 0) { throw "cargo build 실패 ($LASTEXITCODE)" }
        Copy-Dist (Join-Path $rust "target\$Configuration\connect-*.exe")
        $wvSrc = Join-Path $rust 'webview'
        $wvDst = Join-Path $dist 'webview'
        if (Test-Path $wvSrc) {
            # 이미 있는 폴더에 Copy-Item 하면 `webview\webview` 로 겹쳐 들어가고 위 단계의 옛 파일이 남는다 (44차).
            Remove-Item -LiteralPath $wvDst -Recurse -Force -ErrorAction SilentlyContinue
            Copy-Item -Path $wvSrc -Destination $wvDst -Recurse -Force
            Write-Host "dist\webview <- (copied)"
        }
        # dist\README.md 는 받는 사람용 안내다 — 개발 문서(RUST\README.md)가 아니다 (49차 BUG-068).
        $docs = [ordered]@{ 'DIST_README.md' = 'README.md'; 'USER_GUIDE.md' = 'USER_GUIDE.md'; 'source-revision.md' = 'source-revision.md' }
        foreach ($doc in $docs.Keys) {
            $docPath = Join-Path $rust $doc
            if (Test-Path $docPath) {
                Copy-Item -Path $docPath -Destination (Join-Path $dist $docs[$doc]) -Force
                Write-Host "dist\$($docs[$doc]) <- (copied)"
            }
        }
    } finally { Pop-Location }
}

# 스테이징 폴더만 지운다 — temp\ 에는 다른 작업물이 있을 수 있어 비었을 때만 지운다.
function Remove-Stage([string]$stageDir) {
    Remove-Item -LiteralPath $stageDir -Recurse -Force -ErrorAction SilentlyContinue
    $tempRoot = Split-Path $stageDir -Parent
    if ((Test-Path -LiteralPath $tempRoot) -and (@(Get-ChildItem -LiteralPath $tempRoot -Force).Count -eq 0)) {
        Remove-Item -LiteralPath $tempRoot -Force -ErrorAction SilentlyContinue
    }
}

# VSIX 를 묶는 도구의 경로. 없으면 빌드한다 — 건너뛰면 VSIX 없이 성공으로 끝난다.
function Get-Vsixpack {
    $built = Join-Path $rust "target\$Configuration\connect-vsixpack.exe"
    foreach ($candidate in @((Join-Path $dist 'connect-vsixpack.exe'), $built)) {
        if (Test-Path $candidate) { return $candidate }
    }
    Push-Location $rust
    try {
        $flags = @('build', '-p', 'connect-vsixpack')
        if ($Configuration -eq 'Release') { $flags += '--release' }
        Write-Host "cargo $($flags -join ' ')"
        & cargo @flags | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "vsixpack 빌드 실패 ($LASTEXITCODE)" }
    } finally { Pop-Location }
    if (-not (Test-Path $built)) { throw "vsixpack 를 찾을 수 없습니다: $built" }
    return $built
}

function Run-VsCode {
    $vscRoot = Join-Path $rust 'wrapper\vscode'
    Push-Location $vscRoot
    try {
        Write-Host 'node scripts\build-vsix-win.mjs --skip-package'
        & node scripts\build-vsix-win.mjs --skip-package
        if ($LASTEXITCODE -ne 0) { throw "vscode 컴파일 실패 ($LASTEXITCODE)" }
        $vsixpack = Get-Vsixpack
        $pkg = Get-Content (Join-Path $vscRoot 'package.json') -Raw | ConvertFrom-Json
        $ver = $pkg.version
        $stageDir = Join-Path $PSScriptRoot 'temp\vsix-stage'
        Remove-Item $stageDir -Recurse -Force -ErrorAction SilentlyContinue
        New-Item -ItemType Directory -Path $stageDir -Force | Out-Null
        try {
            foreach ($item in @('package.json','package.nls.json','package.nls.ko.json','out','assets','media','scripts')) {
                $srcItem = Join-Path $vscRoot $item
                if (Test-Path $srcItem) {
                    Copy-Item -Path $srcItem -Destination (Join-Path $stageDir $item) -Recurse -Force
                }
            }
            foreach ($dep in @('undici','parse5')) {
                $depSrc = Join-Path $vscRoot "node_modules\$dep"
                if (Test-Path $depSrc) {
                    $depDst = Join-Path $stageDir "node_modules\$dep"
                    New-Item -ItemType Directory -Path (Split-Path $depDst -Parent) -Force | Out-Null
                    Copy-Item -Path $depSrc -Destination $depDst -Recurse -Force
                }
            }
            foreach ($resRel in @('resources\icons','resources\mcp\node\context-store')) {
                $resSrc = Join-Path $vscRoot $resRel
                if (Test-Path $resSrc) {
                    $resDst = Join-Path $stageDir $resRel
                    New-Item -ItemType Directory -Path (Split-Path $resDst -Parent) -Force | Out-Null
                    Copy-Item -Path $resSrc -Destination $resDst -Recurse -Force
                }
            }
            # 확장 소개 페이지는 사용자용 안내(wrapper/vscode/README.md)를 쓴다 — 개발자용 RUST/README.md 가 아니다 (35차 BUG-027).
            # Windows 에서 확장은 데스크톱 호스트(브리지)를 쓴다 — 실행 파일 두 개를 함께 싣는다.
            Push-Location $rust
            try {
                & cargo build --release -p connect-desktop -p connect-engine
                if ($LASTEXITCODE -ne 0) { throw "브리지용 cargo 빌드 실패 ($LASTEXITCODE)" }
            } finally { Pop-Location }
            $binDst = Join-Path $stageDir 'bin'
            New-Item -ItemType Directory -Path $binDst -Force | Out-Null
            foreach ($exe in @('connect-desktop.exe','connect-engine.exe')) {
                Copy-Item -Path (Join-Path $rust "target\release\$exe") -Destination $binDst -Force -ErrorAction Stop
            }
            $readmeSrc = Join-Path $vscRoot 'README.md'
            if (Test-Path $readmeSrc) {
                Copy-Item -Path $readmeSrc -Destination (Join-Path $stageDir 'readme.md') -Force
            }
            $licenseSrc = Join-Path $vscRoot 'resources\mcp\node\context-store\LICENSE.txt'
            if (Test-Path $licenseSrc) {
                Copy-Item -Path $licenseSrc -Destination (Join-Path $stageDir 'LICENSE.txt') -Force
            }
            $vsixOut = Join-Path $dist "connect-code-$ver.vsix"
            & $vsixpack --stage $stageDir --out $vsixOut
            if ($LASTEXITCODE -ne 0) { throw "vsixpack 실패 ($LASTEXITCODE)" }
            $vf = Get-Item $vsixOut
            Write-Host "dist\$($vf.Name) <- $([math]::Round($vf.Length / 1KB, 1)) KB"
            Remove-StaleVersioned 'connect-code-*.vsix' $vf.Name
        } finally {
            Remove-Stage $stageDir
        }
    } finally { Pop-Location }
}

function Run-Vs2022 {
    Push-Location (Join-Path $rust 'wrapper\vs2022')
    try {
        Write-Host ".\build.ps1 -Configuration $Configuration"
        & .\build.ps1 -Configuration $Configuration
        if ($LASTEXITCODE -ne 0) { throw "vs2022 빌드 실패 ($LASTEXITCODE)" }
        $manifestPath = Join-Path $rust 'wrapper\vs2022\ConnectCode.Vs2022\source.extension.vsixmanifest'
        $vsixPattern = '*.vsix'
        if (Test-Path $manifestPath) {
            $manifestRaw = Get-Content -Path $manifestPath -Raw -Encoding UTF8
            if ($manifestRaw -match '<Identity\b[^>]*\bVersion="([^"]+)"') {
                $vsixPattern = "ConnectCode.Vs2022-$($Matches[1]).vsix"
            }
        }
        Remove-Item (Join-Path $dist 'ConnectCode.Vs2022.vsix') -Force -ErrorAction SilentlyContinue
        Copy-Dist (Join-Path $rust "wrapper\vs2022\ConnectCode.Vs2022\bin\$Configuration\$vsixPattern")
        Remove-StaleVersioned 'ConnectCode.Vs2022-*.vsix' $vsixPattern
    } finally { Pop-Location }
}

function Get-WorkspaceVersion {
    $cargoToml = Get-Content (Join-Path $rust 'Cargo.toml') -Raw -Encoding UTF8
    if ($cargoToml -match '(?m)^version\s*=\s*"([^"]+)"') { return $Matches[1] }
    return '1.0.6'
}

function Run-Installer {
    $stub = Join-Path $rust "target\$Configuration\connect-installer.exe"
    $desktopExe = Join-Path $rust "target\$Configuration\connect-desktop.exe"
    $engineExe = Join-Path $rust "target\$Configuration\connect-engine.exe"
    # exe 가 있어도 증분 빌드한다 — 건너뛰면 옛 바이너리를 새 버전 이름으로 포장한다.
    Run-Cargo
    $ver = Get-WorkspaceVersion
    $stageDir = Join-Path $PSScriptRoot 'temp\installer-stage'
    Remove-Item $stageDir -Recurse -Force -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Path $stageDir -Force | Out-Null
    try {
        Copy-Item $desktopExe -Destination $stageDir -Force -ErrorAction Stop
        Copy-Item $engineExe -Destination $stageDir -Force -ErrorAction Stop
        $wvSrc = Join-Path $rust 'webview'
        if (Test-Path $wvSrc) {
            Copy-Item -Path $wvSrc -Destination (Join-Path $stageDir 'webview') -Recurse -Force
        }
        $outExe = Join-Path $dist "ConnectCode-Desktop-Setup-$ver.exe"
        Write-Host "connect-installer --pack -> $outExe"
        $proc = Start-Process -FilePath $stub -ArgumentList @('--pack', '--stub', "`"$stub`"", '--source', "`"$stageDir`"", '--out', "`"$outExe`"") -Wait -PassThru -NoNewWindow
        if ($proc.ExitCode -ne 0) { throw "installer 패킹 실패 ($($proc.ExitCode))" }
        $item = Get-Item $outExe
        Write-Host "dist\$($item.Name) <- $([math]::Round($item.Length / 1KB, 1)) KB"
        Remove-StaleVersioned 'ConnectCode-Desktop-Setup-*.exe' $item.Name
    } finally {
        Remove-Stage $stageDir
    }
}

switch ($Target) {
    'desktop'   { Run-Installer }
    'installer' { Run-Installer }
    'vscode'    { Run-VsCode }
    'vs2022'    { Run-Vs2022 }
    'all'       { Run-Installer; Run-VsCode; Run-Vs2022 }
}
