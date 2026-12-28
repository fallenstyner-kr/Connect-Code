import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";

// 49차 BUG-119 — 함께 든 스킬의 LibreOffice 도우미를 실제 파이썬과 대역 soffice 로 돌린다.
const SKILLS = path.resolve(process.cwd(), "resources", "skills");

function skipReason(): string | false {
  if (process.platform !== "win32") return "Windows only";
  return spawnSync("python", ["--version"]).status === 0 ? false : "python is not installed";
}

const STAND_IN = `class P { static void Main(string[] a) {
  var here = System.IO.Path.GetDirectoryName(System.Reflection.Assembly.GetExecutingAssembly().Location);
  System.IO.File.AppendAllText(System.IO.Path.Combine(here, "args.txt"), string.Join(" ", a) + "\\n"); } }`;

/** 받은 인자를 적기만 하는 대역 soffice.exe 와, 그것을 PATH 앞에 둔 환경. `.cmd` 는 인자의 `&` 를 명령으로 읽는다. */
function standIn() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "cc-soffice-"));
  const log = path.join(dir, "args.txt");
  const source = path.join(dir, "standin.cs");
  fs.writeFileSync(source, STAND_IN);
  const csc = path.join(process.env["SystemRoot"] ?? "C:\\Windows", "Microsoft.NET", "Framework64", "v4.0.30319", "csc.exe");
  const built = spawnSync(csc, ["/nologo", `/out:${path.join(dir, "soffice.exe")}`, source], { encoding: "utf8" });
  assert.equal(built.status, 0, built.stdout);
  // 파이썬은 TMPDIR 를 먼저 본다(시험 실행기가 그것도 정해 둔다).
  const env: NodeJS.ProcessEnv = { ...process.env, TEMP: dir, TMP: dir, TMPDIR: dir };
  const pathKey = Object.keys(env).find((key) => key.toUpperCase() === "PATH") ?? "PATH";
  env[pathKey] = `${dir};${env[pathKey] ?? ""}`;
  return { dir, log, env, pathKey };
}

/** 본문이 `body` 인 가장 작은 DOCX. */
function writeDocx(file: string, body: string) {
  const code = "import sys, zipfile; zipfile.ZipFile(sys.argv[1], 'w').writestr('word/document.xml', '<w:document>' + sys.argv[2] + '</w:document>')";
  assert.equal(spawnSync("python", ["-B", "-c", code, file, body]).status, 0);
}

/**
 * 작업 폴더(`work`)에 심어 둔 실행 파일이 있고, PATH·Program Files 에는 `path` 에 준 것만 있는 환경.
 * 에이전트 셸은 NoDefaultCurrentDirectoryInExePath 를 켜 두어 결함이 안 보이므로 지운다.
 */
function planted(name: string, searched: (standInDir: string) => string[]) {
  const { dir, env, pathKey } = standIn();
  const work = path.join(dir, "work");
  fs.mkdirSync(work);
  fs.copyFileSync(path.join(dir, "soffice.exe"), path.join(work, name));
  const python = spawnSync("python", ["-c", "import sys; print(sys.executable)"], { encoding: "utf8" }).stdout.trim();
  for (const key of Object.keys(env)) if (/^(PROGRAM(FILES|W6432)|NoDefaultCurrentDirectoryInExePath$)/i.test(key)) delete env[key];
  env["ProgramFiles"] = env["ProgramW6432"] = path.join(dir, "no Program Files");
  env[pathKey] = searched(dir).join(";");
  const run = (args: string[]) => spawnSync(python, ["-B", ...args], { cwd: work, env, encoding: "utf8" });
  return { dir, work, run, ran: () => fs.existsSync(path.join(work, "args.txt")) };
}

test("LibreOffice is never started from the current folder", { skip: skipReason() }, () => {
  for (const skill of ["docx", "pptx", "xlsx"]) {
    const scripts = path.join(SKILLS, skill, "scripts");
    const code = "import sys; sys.path.insert(0, sys.argv[1]); from office.soffice import run_soffice; run_soffice(['--version'])";
    const missing = planted("soffice.exe", () => ["."]);
    const run = missing.run(["-c", code, scripts]);
    assert.equal(missing.ran(), false, `${skill} started the planted program`);
    assert.match(run.stderr, /FileNotFoundError: LibreOffice \(soffice\) was not found/);

    // 앞의 상대 경로 항목이 뒤의 진짜 설치를 가리지 않는다.
    const behind = planted("soffice.exe", (standInDir) => [".", "", standInDir]);
    assert.equal(behind.run(["-c", code, scripts]).status, 0);
    assert.equal(behind.ran(), false, `${skill} started the planted program`);
    assert.equal(fs.existsSync(path.join(behind.dir, "args.txt")), true);
    fs.rmSync(missing.dir, { recursive: true, force: true });
    fs.rmSync(behind.dir, { recursive: true, force: true });
  }
});

test("the other bundled scripts do not start programs from the current folder", { skip: skipReason() }, () => {
  const poppler = planted("pdftoppm.exe", () => ["."]);
  const find = "import sys; sys.path.insert(0, sys.argv[1]); from office.soffice import find_program; print(find_program('pdftoppm'))";
  assert.equal(poppler.run(["-c", find, path.join(SKILLS, "pptx", "scripts")]).stdout.trim(), "None");
  assert.match(fs.readFileSync(path.join(SKILLS, "pptx", "scripts", "thumbnail.py"), "utf8"), /pdftoppm = find_program\("pdftoppm"\)/);

  // PATH 의 "." 와 빈 항목으로도 현재 폴더의 claude 를 띄우지 않는다.
  const claude = planted("claude.exe", () => [".", ""]);
  const skill = path.join(SKILLS, "skill-creator");
  const ask = "import sys; sys.path.insert(0, sys.argv[1]); import scripts.improve_description as m\n"
    + "try: m._call_claude('x', None)\nexcept FileNotFoundError: print('not found')";
  const run = claude.run(["-c", ask, skill]);
  assert.equal(run.stdout.trim(), "not found", run.stderr);
  assert.equal(claude.ran(), false);
  // 뒤의 절대 경로에 있는 것은 찾는다.
  const installed = planted("claude.exe", (standInDir) => [".", path.join(standInDir, "bin")]);
  fs.mkdirSync(path.join(installed.dir, "bin"));
  fs.copyFileSync(path.join(installed.dir, "soffice.exe"), path.join(installed.dir, "bin", "claude.exe"));
  const found = installed.run(["-c", "import sys; sys.path.insert(0, sys.argv[1]); from scripts.utils import find_claude; print(find_claude())", skill]);
  assert.equal(found.stdout.trim(), path.join(installed.dir, "bin", "claude.exe"), found.stderr);
  const runEval = fs.readFileSync(path.join(skill, "scripts", "run_eval.py"), "utf8");
  assert.match(runEval, /find_claude\(\),\s+"-p"/);
  fs.rmSync(installed.dir, { recursive: true, force: true });
  fs.rmSync(poppler.dir, { recursive: true, force: true });
  fs.rmSync(claude.dir, { recursive: true, force: true });
});

test("accepting tracked changes succeeds only when the changes are gone", { skip: skipReason() }, () => {
  const { dir, env } = standIn();
  const script = path.join(SKILLS, "docx", "scripts", "accept_changes.py");
  const input = path.join(dir, "in.docx");
  const output = path.join(dir, "out.docx");
  writeDocx(input, '<w:p><w:ins w:id="1"><w:r><w:t>x</w:t></w:r></w:ins></w:p>');

  // LibreOffice 가 곧바로 0 으로 끝나고 파일은 그대로인 경우(이미 떠 있는 LibreOffice 가 넘겨받을 때).
  const untouched = spawnSync("python", ["-B", script, input, output], { env, encoding: "utf8" });
  assert.equal(untouched.status, 1, untouched.stdout);
  assert.match(untouched.stdout, /Error: tracked changes were NOT accepted .*<w:ins>/);

  // 시간 초과는 대역 함수로 만든다(실제 제한은 30·60초).
  const timeout = "import sys, subprocess; sys.path.insert(0, sys.argv[1]); import accept_changes as m\n"
    + "def late(cmd, **kw): raise subprocess.TimeoutExpired(cmd, kw['timeout'])\n"
    + "m.subprocess.run = late; print(m.accept_changes(sys.argv[2], sys.argv[3])[1])";
  const scripts = path.dirname(script);
  const after = spawnSync("python", ["-B", "-c", timeout, scripts, input, output], { env, encoding: "utf8" });
  assert.match(after.stdout, /Error: tracked changes were NOT accepted \(LibreOffice timed out\)/, after.stderr);

  const clean = path.join(dir, "clean.docx");
  writeDocx(clean, "<w:p><w:tbl><w:insideH/></w:tbl><w:r><w:delText/></w:r></w:p>");
  const done = spawnSync("python", ["-B", "-c", timeout, scripts, clean, output], { env, encoding: "utf8" });
  assert.match(done.stdout, /^Successfully accepted/, done.stderr);

  fs.rmSync(path.join(dir, "libreoffice_docx_profile"), { recursive: true, force: true });
  const first = spawnSync("python", ["-B", "-c", timeout, scripts, input, output], { env, encoding: "utf8" });
  assert.match(first.stdout, /Error: LibreOffice did not finish its first start/, first.stderr);
  assert.equal(first.status, 0, first.stderr);
  fs.rmSync(dir, { recursive: true, force: true });
});

test("the bundled LibreOffice helpers run on Windows", { skip: skipReason() }, () => {
  for (const skill of ["docx", "pptx", "xlsx"]) {
    const { dir, log, env } = standIn();
    const code =
      "import sys; sys.path.insert(0, sys.argv[1]); from office.soffice import run_soffice; " +
      "sys.exit(run_soffice(['--headless', '--version'], capture_output=True).returncode)";
    // -B: 스킬 폴더에 __pycache__ 가 생기면 다음 빌드에 함께 묶인다.
    const run = spawnSync("python", ["-B", "-c", code, path.join(SKILLS, skill, "scripts")], { env, encoding: "utf8" });
    assert.equal(run.status, 0, `${skill}: ${run.stderr}`);
    assert.match(fs.readFileSync(log, "utf8"), /-env:UserInstallation=file:\/\/\/[A-Za-z]:.*--headless --version/);
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("accepting tracked changes uses a Windows profile folder", { skip: skipReason() }, () => {
  const { dir, log, env } = standIn();
  const input = path.join(dir, "in.docx");
  writeDocx(input, "<w:p/>");
  const script = path.join(SKILLS, "docx", "scripts", "accept_changes.py");
  const run = spawnSync("python", ["-B", script, input, path.join(dir, "out.docx")], { env, encoding: "utf8" });
  assert.equal(run.status, 0, `${run.stdout}${run.stderr}`);
  const args = fs.readFileSync(log, "utf8");
  assert.match(args, /-env:UserInstallation=file:\/\/\/[A-Za-z]:\/.*libreoffice_docx_profile/);
  assert.equal(fs.existsSync(path.join(dir, "libreoffice_docx_profile", "user", "basic", "Standard", "Module1.xba")), true);
  fs.rmSync(dir, { recursive: true, force: true });
});

test("LibreOffice is found in its default folder when it is not on PATH", { skip: skipReason() }, () => {
  const { dir, env, pathKey } = standIn();
  const program = path.join(dir, "Program Files", "LibreOffice", "program");
  fs.mkdirSync(program, { recursive: true });
  fs.writeFileSync(path.join(program, "soffice.com"), "");
  const python = spawnSync("python", ["-c", "import sys; print(sys.executable)"], { encoding: "utf8" }).stdout.trim();
  env[pathKey] = "";
  // 환경 변수 이름은 대소문자만 다르게 둘이 들어갈 수 있다(git bash 는 대문자) — 있던 것을 지우고 넣는다.
  // 64비트 자식의 ProgramFiles 는 Windows 가 ProgramW6432 값으로 다시 채운다.
  for (const key of Object.keys(env)) if (/^PROGRAM(FILES|W6432)/i.test(key)) delete env[key];
  env["ProgramFiles"] = env["ProgramW6432"] = path.join(dir, "Program Files");
  fs.rmSync(path.join(dir, "soffice.exe"));
  const code = "import sys; sys.path.insert(0, sys.argv[1]); from office.soffice import soffice_program; print(soffice_program())";
  const run = spawnSync(python, ["-B", "-c", code, path.join(SKILLS, "xlsx", "scripts")], { env, encoding: "utf8" });
  assert.equal(run.stdout.trim().toLowerCase(), path.join(program, "soffice.com").toLowerCase(), run.stderr);
  fs.rmSync(dir, { recursive: true, force: true });
});
