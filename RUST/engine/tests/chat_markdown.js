// 대화 화면의 마크다운 표 — `tests/chat_markdown.rs` 가 node 로 돌린다. 인자: formatter.js 의 경로.
const fs = require("node:fs");
const vm = require("node:vm");

const sandbox = { window: {}, URL };
vm.runInNewContext(fs.readFileSync(process.argv[2], "utf8"), sandbox);
const md = sandbox.window.ConnectFormatter.formatMarkdown;

const CASES = [
  // 짝이 없는 `*` 는 글자다.
  ["2 * 3 * 4", "2 * 3 * 4"],
  ["*.ts 와 *.js", "*.ts 와 *.js"],
  ["a*b*c", "a*b*c"],
  ["2**10 and 3**4", "2**10 and 3**4"],
  ["**", "**"],
  ["a ** b", "a ** b"],
  ["src/**/*.ts", "src/**/*.ts"],
  ["src/**/*.ts and lib/**/*.js", "src/**/*.ts and lib/**/*.js"],
  ["**/*.ts, **/*.js", "**/*.ts, **/*.js"],
  ["foo_*.log 와 bar_*.log", "foo_*.log 와 bar_*.log"],
  ["int *p, *q;", "int *p, *q;"],
  ["f(*args, **kwargs)", "f(*args, **kwargs)"],
  ["(a*b)*c", "(a*b)*c"],
  ["5 * (3 + 2) * 4", "5 * (3 + 2) * 4"],
  // `_` 가 든 이름.
  ["my_file_name", "my_file_name"],
  ["__init__ 과 __main__", "__init__ 과 __main__"],
  ["_private_member", "_private_member"],
  ["a _b_c d", "a _b_c d"],
  ["_build_/out", "_build_/out"],
  ["MAX_RETRY_COUNT = 3", "MAX_RETRY_COUNT = 3"],
  // 탈출 문자.
  ["\\*not italic\\*", "*not italic*"],
  ["a \\`b\\` c", "a `b` c"],
  ["\\`code` here", "\\<code>code</code> here"],
  ["a\\\\*b*", "a\\\\<em>b</em>"],
  ["\\*\\*not bold\\*\\*", "**not bold**"],
  ["\\_name\\_", "_name_"],
  ["a\\`b`c", "a\\<code>b</code>c"],
  // Windows 경로의 `\` 는 남는다.
  ["C:\\temp\\*.log", "C:\\temp\\*.log"],
  ["src\\engine\\*.rs", "src\\engine\\*.rs"],
  ["\\\\server\\share\\_tmp", "\\\\server\\share\\_tmp"],
  [".\\_scripts\\run.ps1", ".\\_scripts\\run.ps1"],
  ["`a\\*b`", "<code>a\\*b</code>"],
  // 진짜 강조는 그대로.
  ["*italic*", "<em>italic</em>"],
  ["**bold**", "<strong>bold</strong>"],
  ["***both***", "<em><strong>both</strong></em>"],
  ["**bold *nested* end**", "<strong>bold <em>nested</em> end</strong>"],
  ["*a **b** c*", "<em>a <strong>b</strong> c</em>"],
  ["this is _italic_ text", "this is <em>italic</em> text"],
  ["(*참고*)", "(<em>참고</em>)"],
  ["**중요**합니다", "<strong>중요</strong>합니다"],
  ["이것은*강조*입니다", "이것은<em>강조</em>입니다"],
  ["**'설정'**을 누르세요", "<strong>&#039;설정&#039;</strong>을 누르세요"],
  ["**(중요)**합니다", "<strong>(중요)</strong>합니다"],
  ["설정은**\"자동\"**입니다", "설정은<strong>&quot;자동&quot;</strong>입니다"],
  ["**Note:** see *the file*.", "<strong>Note:</strong> see <em>the file</em>."],
  ["~~old~~ new", "<del>old</del> new"],
  ["**a** and **b**", "<strong>a</strong> and <strong>b</strong>"],
  ["*a _b* c_", "<em>a _b</em> c_"],
  // 목록 · 표 · 코드 · 링크.
  ["* one\n* two", "<ul class=\"md-list\"><li>one</li><li>two</li></ul>"],
  ["- 2 * 3 * 4\n- **x**", "<ul class=\"md-list\"><li>2 * 3 * 4</li><li><strong>x</strong></li></ul>"],
  ["| a*b | cd |\n|---|---|\n| *x* | 1 |", "<table class=\"md-table\"><thead><tr><th>a*b</th><th>cd</th></tr></thead><tbody><tr><td><em>x</em></td><td>1</td></tr></tbody></table>"],
  ["## *제목* 2*3", "<h2 class=\"md-h\"><em>제목</em> 2*3</h2>"],
  ["`2 * 3` 과 `*x*`", "<code>2 * 3</code> 과 <code>*x*</code>"],
  ["[**doc**](https://example.com/a_b_*c)", "<a href=\"https://example.com/a_b_*c\"><strong>doc</strong></a>"],
    // HTML 은 끼워 넣지 못한다.
  ["<img src=x onerror=alert(1)>", "&lt;img src=x onerror=alert(1)&gt;"],
  ["*<script>*", "<em>&lt;script&gt;</em>"],
  ["\\<script>", "\\&lt;script&gt;"],
  ["**\" onmouseover=\"x**", "<strong>&quot; onmouseover=&quot;x</strong>"],
  ["[a](javascript:alert(1))", "[a](javascript:alert(1))"],
  ["[a](https://e.com/\"onclick=\"x)", "<a href=\"https://e.com/&amp;quot;onclick=&amp;quot;x\">a</a>"],
];

// `\` 는 글자다 — 강조를 막는 자리가 아니면 한 글자도 사라지지 않는다. 넣은 글과 보이는 글이 같아야 한다.
const S = String.raw;
const VERBATIM = [
  S`RUST\.cargo`, S`node_modules\.bin`, S`src\__tests__`, S`dist\_next`, S`$HOME\.cargo`, S`~\.ssh`, S`$env:APPDATA\.npm`,
  S`C:\Users\a\.claude\settings.json`, S`C:\temp\*.log`, S`\\server\share\_tmp`, S`foo\bar\.env`, S`.\.git`, S`src\*.rs 와 tests\*.rs`,
  S`dir /s *.tmp .\*`, S`my\-file`, S`app\(group)\page`, S`100\% 보장`,
  S`\( x^2 + y^2 \)`, S`\[ \sum_{i=1}^{n} a_i \]`, S`$a\_b$`, S`x_{i}\_{j}`,
  S`^\d+\.\d+$`, S`\s*\(\w+\)\s*`, S`split(/\./)`, S`[\w.\-]+\.js`, S`sed 's/\$/x/'`, S`\bword\b \n \t \\`,
  S`{"path":"C:\\Users\\a","re":"\\d+\\*"}`, S`{\"name\":\"a_b\",\"n\":\"\\n\"}`, S`printf("%s\n")`,
  // PowerShell 의 `$_` 와 이름의 `_`.
  S`Where-Object { $_.Name } 과 { $_.Length }`, S`$_ 는 현재 항목이고 $_ 를 씁니다`, S`{_} 와 {_}`, S`_.map(_.x) 와 (_.y)`,
  S`_ => _`, S`(_) => _.id`, S`__init__ 과 __main__`, S`_private 필드와 _cache 필드`, S`?a=_x_`, S`-_- 와 ^_^`, S`1_000_000 과 _build/`,
  S`perl 의 $_ 와 @_ 변수`, S`2**10 = 1024, 2**3**4`, S`f(*args, **kwargs)`,
];
for (const input of VERBATIM) CASES.push([input, md_escape(input)]);
CASES.push(
  ["**API**s 와 **PR**s", "<strong>API</strong>s 와 <strong>PR</strong>s"],
  ["foo**bar**", "foo<strong>bar</strong>"],
  ["_시작_ 그리고 (_끝_)", "<em>시작</em> 그리고 (<em>끝</em>)"],
  ["_snake_case_", "_snake_case_"],
  ["The **C#**language, **Note:**text", "The <strong>C#</strong>language, <strong>Note:</strong>text"],
  ["**skill_mcp_* 3종**", "<strong>skill_mcp_* 3종</strong>"],
  ["**validate*…", "**validate*…"],
  ["코드펜스(\\`\\`\\`)", "코드펜스(```)"],
  ["`f(\\`a ${b}\\`, c)` 호출", "<code>f(\\</code>a ${b}\\<code>, c)</code> 호출"],
  ["C:\\dir\\`cmd` 실행", "C:\\dir\\<code>cmd</code> 실행"],
  ["**C:\\tmp\\** 와 **D:\\**", "<strong>C:\\tmp\\</strong> 와 <strong>D:\\</strong>"],
);
function md_escape(text) {
  return text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;").replace(/'/g, "&#039;");
}

// 걸리는 시간은 글 길이에 비례한다 — 기호 · `\` 가 가득한 200KB 도 같은 길이의 보통 글의 몇 배 안에 끝난다.
function millis(input) {
  const from = process.hrtime.bigint();
  md(input);
  return Number(process.hrtime.bigint() - from) / 1e6;
}
const SIZE = 200000;
const fill = (piece) => piece.repeat(Math.ceil(SIZE / piece.length));
const plain = Math.max(millis(fill("abc ")), 5);
const slow = [];
for (const piece of ["*a ", "a* ", "_", "*", "\\_", "\\*", "`", "\\`", "\\", "*a_ ", "\\*a* ", "x\\_", "\\\"a\\\":1,", "**a ", "_a ", "a_ *b ", "**a** _b_ \\* `c` "]) {
  const took = millis(fill(piece));
  if (took > plain * 40 + 500) slow.push(`${JSON.stringify(piece)} ${took.toFixed(0)}ms (보통 글 ${plain.toFixed(0)}ms)`);
}

const failed = slow.map((actual) => ({ input: "속도", expected: "글 길이에 비례", actual }));
for (const [input, expected] of CASES) {
  const actual = md(input);
  if (actual !== expected) failed.push({ input, expected, actual });
}
// 무작위 조합에서도 허용한 태그 밖의 태그는 나오지 않는다.
const PIECES = ["*", "**", "_", "__", "\\", "`", "<", ">", "\"", "'", " ", "a", "1", "가", "/", ".", "[", "](https://e.com/", ")", "|", "~~", "\n", "- ", "# "];
let seed = 7;
const pick = () => PIECES[(seed = (seed * 48271) % 2147483647) % PIECES.length];
const ALLOWED = /^<\/?(em|strong|del|code|a|br|hr|ul|ol|li|h[1-6]|blockquote|table|thead|tbody|tr|th|td|div|span|pre|button)(\s|>)/;
for (let n = 0; n < 3000; n++) {
  const input = Array.from({ length: 2 + (n % 30) }, pick).join("");
  const html = md(input);
  const bad = (html.match(/<[^>]*>?/g) || []).filter((tag) => !ALLOWED.test(tag) || /\son\w+=/i.test(tag));
  const open = (name) => (html.match(new RegExp(`<${name}>`, "g")) || []).length - (html.match(new RegExp(`</${name}>`, "g")) || []).length;
  if (bad.length || open("em") || open("strong")) { failed.push({ input, expected: "허용한 태그만 · 짝이 맞게", actual: html }); break; }
}

if (failed.length) {
  console.error(`${failed.length} 건 실패 / ${CASES.length}`);
  for (const f of failed) console.error(JSON.stringify(f));
  process.exit(1);
}
console.log(`ok ${CASES.length}`);
