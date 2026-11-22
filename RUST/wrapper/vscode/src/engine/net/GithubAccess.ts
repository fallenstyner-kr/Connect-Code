import { readFileSync } from "node:fs";
import * as path from "node:path";

/**
 * "이 동작이 GitHub 에 닿는가" 를 답하는 **한 곳** (105회차, 사용자 지시로 기본 차단).
 *
 * 판정을 한 곳에 두는 이유는 §9 다. `web_fetch` 와 `bash` 가 각자 정규식을 들고 있으면 한쪽만
 * 고쳐지고, 그때 사용자는 "GitHub 를 껐다" 고 믿는 채로 다른 문으로 나간다. 게이트가 둘이면
 * 판정은 하나여야 한다.
 *
 * 이 저장소에는 GitHub **전용** 기능이 없다(확인함). 닿는 길은 범용 도구뿐이다:
 *   web_fetch → 임의 URL
 *   bash      → `gh` CLI / `curl github.com` / GitHub 원격으로의 `git push`
 *   MCP 브리지 → 인터넷 구역 서버(브라우저 등)에 URL 을 넘기는 호출
 *
 * 세 번째는 105회차에 뒤늦게 닫았다. 처음 이 파일을 쓸 때 "닿는 길은 둘" 이라고 적었고
 * 그것이 틀렸다 — `playwright` MCP 는 `network: "remote"` · `allowExternalUrls: true` 라
 * 브라우저로 github.com 에 그대로 갈 수 있었다. 게이트를 세는 자리가 이 머리말이므로,
 * 문이 늘면 여기부터 고친다.
 */

/** GitHub 가 실제로 서비스하는 호스트들. 이름이 비슷한 남의 도메인을 막지 않도록 정확히 적는다. */
const GITHUB_HOSTS = [
  "github.com",
  "githubusercontent.com",
  "githubapp.com",
  "github.io",
  "ghcr.io",
];

/**
 * 하위 도메인까지 본다(`api.github.com`, `raw.githubusercontent.com`).
 *
 * 접미사 비교에 점을 붙이는 이유: `notgithub.com` 은 GitHub 가 아니다. `endsWith("github.com")`
 * 만 쓰면 그것까지 막고, 그러면 게이트가 신뢰를 잃는다.
 */
export function isGithubHost(hostname: string): boolean {
  const host = hostname.trim().toLowerCase().replace(/\.$/, "");
  if (!host) return false;
  return GITHUB_HOSTS.some((known) => host === known || host.endsWith(`.${known}`));
}

/** URL 문자열에서 호스트를 꺼내 판정한다. 파싱할 수 없으면 GitHub 로 보지 않는다. */
export function urlReachesGithub(rawUrl: string): boolean {
  try {
    return isGithubHost(new URL(rawUrl).hostname);
  } catch {
    return false;
  }
}

/**
 * 임의의 텍스트가 GitHub 에 닿는가 (105회차 후속 · MCP 브리지용).
 *
 * MCP 인자는 자유 형식 객체라 URL 이 어느 필드에 오는지 알 수 없다 — `playwright` 는
 * `url`, 다른 서버는 `href`·`target` 을 쓴다. 필드 이름을 믿으면 이름이 다른 서버가 그대로
 * 빠져나가므로, 인자에서 **모든 문자열을 모아** 여기에 건다.
 *
 * 판정은 셸 명령과 **같은 기준**이다: 파싱되는 URL 이거나, 호스트 이름이 박혀 있거나.
 * 호스트만 적은 `github.com/foo` 도 브라우저는 연다 — 스킴을 요구하면 그 문이 열린 채
 * 남는다. 이 기준이 인터넷 구역 서버에 대해 보수적이라는 것은 의도한 것이고, 빠져나갈
 * 길은 설정 하나(`integrations.github.enabled`)로 열어 두었다.
 */
export function textReachesGithub(text: string): boolean {
  if (!text) return false;
  for (const candidate of text.match(/\bhttps?:\/\/[^\s"'<>()\\]+/gi) ?? []) {
    if (urlReachesGithub(candidate)) return true;
  }
  return mentionsGithubHost(text);
}

/** `gh`(GitHub CLI) 호출. `ghost`·`ghc` 같은 다른 명령을 잡지 않도록 첫 토큰만 본다. */
function invokesGithubCli(command: string): boolean {
  const first = command.trim().split(/\s+/)[0] ?? "";
  const base = first.replace(/^.*[\\/]/, "").replace(/\.(exe|cmd|bat)$/i, "");
  return base === "gh";
}

/** 명령 문자열 안에 GitHub 호스트가 박혀 있는가 (`curl https://github.com/...`). */
function mentionsGithubHost(command: string): boolean {
  const lower = command.toLowerCase();
  return GITHUB_HOSTS.some((known) => lower.includes(known));
}

/** 원격을 건드리는 git 동작. 이 동작들만 원격 URL 을 확인할 값어치가 있다. */
const GIT_NETWORK_VERBS = ["push", "pull", "fetch", "clone", "ls-remote", "submodule"];

function isGitNetworkCommand(command: string): boolean {
  const tokens = command.trim().split(/\s+/);
  const first = (tokens[0] ?? "").replace(/^.*[\\/]/, "").replace(/\.(exe|cmd|bat)$/i, "");
  if (first !== "git") return false;
  return tokens.slice(1).some((token) => GIT_NETWORK_VERBS.includes(token.toLowerCase()));
}

/**
 * 워크스페이스의 원격이 GitHub 인가.
 *
 * `git push` 에는 URL 이 없다. 명령 문자열만 보고 통과시키면 **가장 흔한 GitHub 접근이 그대로
 * 열린다** — 그러면 "막았다" 는 말이 거짓이 된다. `.git/config` 를 읽는 것이 그 구멍을 닫는
 * 유일한 방법이고, 읽기 실패는 "모른다" 로 두어 관계없는 저장소를 막지 않는다.
 */
function remoteIsGithub(workspaceRoot: string | undefined): boolean {
  if (!workspaceRoot) return false;
  try {
    const config = readFileSync(path.join(workspaceRoot, ".git", "config"), "utf8");
    return config.split(/\r?\n/).some((line) => {
      const trimmed = line.trim().toLowerCase();
      return trimmed.startsWith("url") && GITHUB_HOSTS.some((known) => trimmed.includes(known));
    });
  } catch {
    return false;
  }
}

/** 이 셸 명령이 GitHub 에 닿는가. */
export function commandReachesGithub(command: string, workspaceRoot?: string): boolean {
  if (!command.trim()) return false;
  if (invokesGithubCli(command)) return true;
  if (mentionsGithubHost(command)) return true;
  return isGitNetworkCommand(command) && remoteIsGithub(workspaceRoot);
}

/**
 * 거절 문구. **무엇을 막았는지와 어떻게 켜는지**를 같이 말한다 — 둘 중 하나가 빠지면
 * 사용자는 기능이 고장 난 줄 안다.
 */
export function githubBlockedMessage(what: string): string {
  return `GitHub access is off by default in this installation, so ${what} was refused. `
    + `Turn on "connectCode.integrations.github.enabled" to allow it.`;
}
