using System.Reflection;

// 어셈블리 정보 — 4차 QA(2026-11-13): DLL 의 파일 버전 · 어셈블리 버전이 0.0.0.0 이었다(old-style csproj 는 이 특성을 자동으로 만들지 않는다).
// 아래 세 값은 `node scripts/sync-version.mjs` 가 package.json 의 version 에 맞춘다(매니페스트 · ConnectCodePackage.cs 와 같은 줄). 손으로 고치지 않는다.
[assembly: AssemblyTitle("Connect Code for Visual Studio 2022")]
[assembly: AssemblyProduct("Connect Code")]
[assembly: AssemblyVersion("1.2.29.0")]
[assembly: AssemblyFileVersion("1.2.29.0")]
[assembly: AssemblyInformationalVersion("1.2.29")]
