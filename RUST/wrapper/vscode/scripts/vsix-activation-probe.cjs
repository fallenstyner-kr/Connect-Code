/**
 * 확장이 실제 Extension Host에서 무엇을 하는가 (9회차 권장 7번).
 *
 * 세 호스트 중 VS Code 확장만 1~9회차 동안 한 번도 열리지 않았다. 이 파일은 그 표면의 첫
 * 게이트다 — UI를 자동화하지 않고, 이 저장소가 데스크톱에서 여러 번 잡은 결함 클래스를
 * 확장에서 확인한다: **선언은 있는데 배선이 없는 것**(`ipc-reachability-contract`가 데스크톱
 * 에서 강제하는 것과 같은 종류).
 *
 * VS Code가 `--extensionTestsPath`로 이 파일의 `run()`을 호스트 안에서 실행한다. 실패하면
 * 던지고, 결과는 사람이 읽을 수 있게 `scripts/.vsix-activation-report.txt`에도 남긴다.
 *
 * 자동 게이트에 넣지 않는다: 로컬에 VS Code가 설치돼 있어야 하고 창을 하나 연다. 실행은
 * `npm run verify:vsix`.
 */

const path = require("node:path");
const fs = require("node:fs");

const REPORT_PATH = path.join(__dirname, ".vsix-activation-report.txt");

exports.run = async function run() {
  const vscode = require("vscode");
  const repoRoot = path.resolve(__dirname, "..");
  const manifest = JSON.parse(fs.readFileSync(path.join(repoRoot, "package.json"), "utf8"));
  const id = `${manifest.publisher}.${manifest.name}`;
  const report = [];

  const extension = vscode.extensions.getExtension(id);
  if (!extension) throw new Error(`확장을 찾지 못했다: ${id}`);
  report.push(`extension: ${id} v${extension.packageJSON.version}`);

  const startedAt = Date.now();
  await extension.activate();
  report.push(`activate: ok (${Date.now() - startedAt}ms) · isActive=${extension.isActive}`);

  // 선언한 명령이 활성화 뒤에 실제로 등록되는가. 데스크톱에서 "네 계층이 다 이어져 있는데
  // 부르는 곳이 없다"를 찾아낸 것과 같은 질문이다.
  const registered = new Set(await vscode.commands.getCommands(true));
  const declared = (manifest.contributes?.commands ?? []).map((command) => command.command);
  const missing = declared.filter((command) => !registered.has(command));
  report.push(`commands: ${declared.length} declared · ${declared.length - missing.length} registered`);
  if (missing.length > 0) report.push(`  MISSING: ${missing.join(", ")}`);

  const views = [];
  for (const [container, list] of Object.entries(manifest.contributes?.views ?? {})) {
    for (const view of list) views.push(view.id);
  }
  report.push(`views declared: ${views.length}${views.length ? ` (${views.join(", ")})` : ""}`);

  /*
   * `contributes.configuration`은 이 매니페스트에서 **배열**(절 16개)이다. 객체로 가정하면
   * 0개로 세는데, 그러면 "설정 264개가 전부 안 읽힌다"와 "내 프로브가 틀렸다"가 화면에서
   * 같은 결과로 보인다 — 실제로 처음 실행에서 그렇게 나왔다.
   */
  const sections = Array.isArray(manifest.contributes?.configuration)
    ? manifest.contributes.configuration
    : [manifest.contributes?.configuration ?? {}];
  const settingKeys = sections.flatMap((section) => Object.keys(section.properties ?? {}));
  const config = vscode.workspace.getConfiguration();
  const unreadable = settingKeys.filter((key) => config.inspect(key) === undefined);
  report.push(`settings: ${settingKeys.length} declared · ${settingKeys.length - unreadable.length} readable`);
  if (unreadable.length > 0) report.push(`  UNREADABLE: ${unreadable.slice(0, 5).join(", ")}`);

  const out = report.join("\n");
  fs.writeFileSync(REPORT_PATH, `${out}\n`);
  console.log(`\n===== VSIX activation =====\n${out}\n===========================\n`);

  if (missing.length > 0) throw new Error(`선언했지만 등록되지 않은 명령 ${missing.length}건: ${missing.join(", ")}`);
  if (unreadable.length > 0) throw new Error(`선언했지만 읽히지 않는 설정 ${unreadable.length}건`);
};

exports.REPORT_PATH = REPORT_PATH;
