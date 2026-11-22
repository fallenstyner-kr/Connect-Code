/**
 * 민감 경로 판정 — Plan 168 §17-3a(`PermissionPolicy.isSensitiveWriteTarget` 에서 추출).
 *
 * 규칙은 추출 전과 **같은 정규식 세 개**다:
 * - `.git/` 경로(훅 = 다음 git 동작에서 코드 실행). `.github/` 는 아니다.
 * - `.env*` 비밀 파일. `.env.example` · `.env.sample` 은 아니다.
 * - 키 · 인증서(`id_rsa` · `id_ed25519` · `id_ecdsa` · `id_dsa`, `*.pem` · `*.key` · `*.p12` · `*.pfx`).
 *
 * `rel` 은 작업공간 상대 경로이고 구분자는 `/` 다(호출자가 바꾼다). 쓰기 정책(`PermissionPolicy`)은 `caseInsensitive:false` 로
 * 불러 동작이 추출 전과 같다(V-29). 원장 저장 판정(`contextStore/LedgerRedaction`)은 win32 에서 `caseInsensitive:true` 로
 * 불러 `.ENV` · `ID_RSA` 도 민감으로 본다(Plan 168 §8.1.1). Plan 169 는 여기에 저장 판정용 추가 목록만 더한다.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 문자열 판정이다.
 */
export interface SensitivePathOptions {
  /** 대소문자를 무시하고 판정한다(win32 저장 판정). 쓰기 정책은 false. */
  caseInsensitive?: boolean;
}

export function isSensitiveRelativePath(rel: string, options: SensitivePathOptions = {}): boolean {
  const norm = options.caseInsensitive ? rel.toLowerCase() : rel;
  if (/(^|\/)\.git(\/|$)/.test(norm)) return true;                 // .git/ (hook RCE), but not .github/
  const base = norm.split("/").pop() ?? norm;
  if (/^\.env(\.|$)/.test(base) && base !== ".env.example" && base !== ".env.sample") return true; // secrets
  if (/(^id_(rsa|ed25519|ecdsa|dsa)$|\.(pem|key|p12|pfx)$)/.test(base)) return true;               // keys/certs
  return false;
}

/**
 * 저장 판정용 추가 목록(Plan 169 §6.1) — 자격 증명을 담는 것이 보통인 파일. **쓰기 정책에는 적용하지 않는다**(V-18): 쓰기 거부 목록을
 * 넓히면 지금 되던 편집이 막힌다. 저장(원장 · 아티팩트 · 색인)에만 쓴다. `rel` 의 마지막 조각(파일 이름)으로 판정한다.
 */
const STORAGE_ONLY_SENSITIVE_BASENAMES: readonly RegExp[] = [
  /\.kdbx$/,
  /^\.npmrc$/,
  /^\.pypirc$/,
  /^\.netrc$/,
  /^\.git-credentials$/,
  /^credentials.*\.json$/,
  /\.keystore$/,
];

/** 저장 판정용 대소문자 무시 기본 — Windows · macOS 의 기본 파일계(Plan 168 리뷰 권장 18 과 같은 규칙). */
function caseInsensitiveByDefault(platform: NodeJS.Platform): boolean {
  return platform === "win32" || platform === "darwin";
}

/**
 * 저장해도 되는가의 판정(Plan 169 §6.1) — `isSensitiveRelativePath` 또는 저장 판정용 추가 목록. Windows · macOS 에서는 대소문자를
 * 무시한다(`.ENV` · `ID_RSA` · `.NPMRC`). `rel` 은 작업공간 상대 경로(`/` 구분)다.
 */
export function isSensitiveForStorage(rel: string, platform: NodeJS.Platform = process.platform): boolean {
  const caseInsensitive = caseInsensitiveByDefault(platform);
  if (isSensitiveRelativePath(rel, { caseInsensitive })) return true;
  const norm = caseInsensitive ? rel.toLowerCase() : rel;
  const base = norm.split("/").pop() ?? norm;
  return STORAGE_ONLY_SENSITIVE_BASENAMES.some((pattern) => pattern.test(base));
}
