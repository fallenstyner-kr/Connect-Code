# Connect Code — VS2022 확장 빌드 (Plan 138 §2)
#
# `dotnet build` 로는 .vsix 가 나오지 않는다. VSSDK 빌드 태스크가 .NET Framework 어셈블리라
# .NET SDK 의 MSBuild 에서 돌지 않기 때문이다. 그래서 Visual Studio 의 MSBuild 를 쓴다.
#
# VSSDK 워크로드는 필요 없다 — 타깃은 Microsoft.VSSDK.BuildTools NuGet 패키지가 준다.

param(
    [ValidateSet("Debug", "Release")]
    [string]$Configuration = "Release"
)

$ErrorActionPreference = "Stop"
$projectDir = Join-Path $PSScriptRoot "ConnectCode.Vs2022"
$project = Join-Path $projectDir "ConnectCode.Vs2022.csproj"

if (-not (Test-Path $project)) { throw "프로젝트를 찾지 못했습니다: $project" }

# vswhere 로 MSBuild 를 찾는다. 경로를 박아 두면 다른 에디션(Community/Enterprise)에서 깨진다.
$vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
$msbuild = $null
if (Test-Path $vswhere) {
    $found = & $vswhere -latest -products * -requires Microsoft.Component.MSBuild -find "MSBuild\**\Bin\MSBuild.exe" 2>$null
    if ($found) { $msbuild = @($found)[0] }
}
if (-not $msbuild -or -not (Test-Path $msbuild)) {
    throw "Visual Studio 의 MSBuild 를 찾지 못했습니다. Visual Studio 2022 가 설치되어 있어야 합니다."
}

Write-Host "MSBuild: $msbuild"
Write-Host "Configuration: $Configuration"

# Plan 164: VSIX 에 담을 Node 런타임을 먼저 준비한다. 이미 있으면 체크섬만 확인하고 넘어간다.
# 여기서 하는 이유는 배포용 산출물이 **언제나** 런타임을 담게 하기 위해서다 — csproj 는
# 없으면 경고만 하고 진행하므로(F6 로 컴파일만 하는 개발자를 막지 않으려고), 강제는 이 자리다.
$repoRoot = Split-Path -Parent $PSScriptRoot
$prepare = Join-Path $repoRoot "scripts\prepare-vs2022-node.mjs"
if (Test-Path $prepare) {
    Write-Host "Node 런타임 준비 중"
    & node $prepare
    if ($LASTEXITCODE -ne 0) { throw "Node 런타임 준비 실패 ($LASTEXITCODE)" }
} else {
    Write-Warning "준비 스크립트를 찾지 못했습니다: $prepare — 런타임 없이 진행합니다."
}

# Plan 165: 엔진이 require 하는 npm 패키지도 함께 담는다(undici 가 없으면 SafeFetch 의
# DNS pinning 이 꺼진다). 목록은 스크립트가 폐포에서 만든다.
$prepareModules = Join-Path $repoRoot "scripts\prepare-vs2022-engine-modules.mjs"
if (Test-Path $prepareModules) {
    Write-Host "엔진 npm 의존성 준비 중"
    & node $prepareModules
    if ($LASTEXITCODE -ne 0) { throw "엔진 의존성 준비 실패 ($LASTEXITCODE)" }
}

& $msbuild $project -t:Restore -v:minimal -nologo
if ($LASTEXITCODE -ne 0) { throw "restore 실패 ($LASTEXITCODE)" }

& $msbuild $project -t:Build -p:Configuration=$Configuration -v:minimal -nologo
if ($LASTEXITCODE -ne 0) { throw "build 실패 ($LASTEXITCODE)" }

$vsix = Get-ChildItem -Path (Join-Path $projectDir "bin\$Configuration") -Filter *.vsix -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $vsix) { throw "빌드는 끝났으나 .vsix 가 생성되지 않았습니다." }

Write-Host ""
Write-Host "완료: $($vsix.FullName)"
Write-Host "크기: $([math]::Round($vsix.Length / 1KB, 1)) KB"
Write-Host ""
Write-Host "설치: 파일을 두 번 누르거나 VSIXInstaller.exe 에 넘기세요."
Write-Host "사용: Visual Studio 2022 에서 보기 > 다른 창 > Connect Code"
