/**
 * 호스트 배선 — 설정 · 작업공간 · 호스트 종류를 받아 저장소를 **지연** 연다(Plan 168 §15).
 *
 * - 저장소는 첫 sync(또는 `/context-store` 조회)에서 연다 — CLI 의 `models` 처럼 대화가 없는 명령은 DB 를 만들지 않는다.
 * - `contextStore.enabled=false`(기본)면 아무것도 열지 않고 아무것도 쓰지 않는다(Plan 166 D-14). 작업자 run 의
 *   `--context-store-disabled` 도 같다(`detailCode: 'cli-flag-off'`, D-15).
 * - 상태 사건 문구는 호스트별이다(§5.1 · §12): CLI · VS2022 는 Node 하한을 말하고, VSIX · 데스크톱은 사용자가 Node 를 고를 수
 *   없으므로 설치 안내를 하지 않는다. 문구는 영어 원문이고 한국어는 `src/i18n/runtimeMessages.ts` 규칙이 옮긴다.
 * - 같은 가용성 상태는 프로세스당 한 번만 알린다(열림 · 꺼짐 · 디스크 가득 · 자동 격리가 **바뀔 때**).
 *
 * ## 로그 계약
 *
 * 계측 없음 — 실행 로그에 쓰지 않는다. 상태 문구(`takeNotices`)를 호출자가 `status` 사건(`updateKey: "context-store"`)으로 낸다.
 * 문구에는 `reason` · `detailCode` · 상대 위치만 싣고 원문 오류 · 절대 경로는 싣지 않는다. 실패는 무해하다(꺼진 채 대화가 계속된다).
 */
import { ContextStore, type ContextStoreOpenOptions, type ProjectScope, type StoreOpenEvent, type UnavailableStore } from "./ContextStore.js";
import type { ArtifactRepository } from "./ArtifactRepository.js";
import type { ContextIndexer } from "./ContextIndexer.js";
import type { MessageLedger } from "./MessageLedger.js";
import type { CompressionLedger } from "./CompressionLedger.js";
import { validClientInstanceId, type EventJournal } from "./EventJournal.js";
import { probeSqlite } from "./SqliteDriver.js";
import type { ContextStoreHost, StoreAvailability, StoreDetailCode } from "./types.js";

/** 설정(Plan 168 §11 의 4키 + Plan 170 §10 의 색인 2키) — `ConnectSettings.contextStore` 와 같은 모양. 170 의 키는 없으면 기본값. */
export interface ContextStoreSettingsLike {
  enabled: boolean;
  directory: string;
  maxTotalMiB: number;
  inlineMessageMaxKiB: number;
  index?: { readFiles: boolean; messages: boolean };
  /** Plan 171 §8 — 저널(기본 꺼짐, D-14) · 규칙 추출 · 재개 스냅샷 주입 · 바이트 예산. 없으면 꺼짐. */
  journal?: { enabled: boolean; extractRules: boolean };
  resume?: { inject: boolean; maxBytes: number };
  /** Plan 170 §8.7 · 171 §8 — 압축 뒤 턴 경계 회상(기본 꺼짐). */
  recall?: { onTurn: boolean; maxBytes: number };
  /** Plan 173 §6.2 — 참조 없는 도구 출력 아티팩트의 보존 일수(0 = 무기한). 없으면 기본 60. */
  retentionDays?: number;
  /** Plan 173 §2.2 — 사이드카 연결 명령의 `--allow-index`. */
  mcp?: { allowIndex: boolean };
}

/** 호스트가 아는 것 — `createRuntimeEnvironment` · 슬래시 문맥이 함께 넘긴다. */
export interface ContextStoreHostInfo {
  /** Desktop host capability: consult actual foreground admission for this workspace/session. Never persisted. */
  hasRunLease?: (workspaceRoot: string, sessionId?: string) => boolean;
  host?: ContextStoreHost;
  /** 작업자 run 의 `--context-store-disabled`(Plan 166 D-15). */
  disabledByCliFlag?: boolean;
  /**
   * Plan 171 §6.3 — 재개 · 스냅샷 소비를 가르는 클라이언트 식별자(`^[a-z0-9]+:[A-Za-z0-9_-]{1,64}$`). CLI 는 `--client-instance`(VS2022 가
   * 넘긴다) 또는 없으면 `cli:<store_id>`, VSIX 는 창 세션, 데스크톱은 앱 인스턴스. 실행 lease 의 `hostInstanceId` 와 다르다.
   */
  clientInstanceId?: string;
}

export interface ContextStoreHandleOptions extends ContextStoreHostInfo {
  settings: ContextStoreSettingsLike | undefined;
  workspaceRoot: string | undefined;
  workspaceExplicit?: boolean;
  /** 시험 주입(경로 분류 · 시계 등). */
  openOverrides?: Partial<ContextStoreOpenOptions>;
}

const lastNotified = new Map<string, string>();

/** 시험 전용 — "프로세스당 한 번" 기억을 비운다. */
export function resetContextStoreNoticesForTests(): void {
  lastNotified.clear();
}

/** 꺼진 이유 문장(영어 원문) — `detailCode` 와 호스트에서 고른다. 원문 오류 · 경로를 싣지 않는다. */
export function unavailableCause(detailCode: StoreDetailCode, host: ContextStoreHost, nodeVersion: string = process.versions.node): string {
  const runtimeHint = host === "vsix"
    ? `it cannot be used in this VS Code extension host (Node ${nodeVersion})`
    : host === "desktop"
      ? `it cannot be used in this app runtime (Node ${nodeVersion})`
      : `this Node (${nodeVersion}) cannot run it. It works on Node 22.16 or later (measured on 24.15+)`;
  switch (detailCode) {
    case "node-too-old": return host === "cli" ? `this Node (${nodeVersion}) has no node:sqlite. It works on Node 22.16 or later (measured on 24.15+)` : runtimeHint;
    case "sqlite-without-fts5": return `the SQLite in this runtime has no FTS5 — ${runtimeHint}`;
    case "no-is-transaction":
    case "no-backup":
    case "busy-timeout-not-applied": return `node:sqlite lacks a required capability (${detailCode}) — ${runtimeHint}`;
    case "setting-off": return "it is turned off (contextStore.enabled)";
    case "cli-flag-off": return "it is turned off for this worker run (--context-store-disabled)";
    case "no-workspace-folder": return "no workspace folder is open";
    case "home-root": return "the workspace is the home folder; open a project folder";
    case "filesystem-root": return "the workspace is a drive or file-system root; open a project folder";
    case "unc-path":
    case "mapped-network-drive":
    case "wsl-path":
    case "posix-network-fs": return `the store path is on a network file system (${detailCode}); set contextStore.directory to a local disk`;
    case "link-escape": return "the store folder links outside the workspace (link-escape)";
    case "directory-not-absolute": return "contextStore.directory must be an absolute path (directory-not-absolute)";
    case "foreign-database": return "the store folder holds a database this app did not create (foreign-database); move it away to start a new store";
    case "tracked-by-git": return "the store database is tracked by git in this workspace (tracked-by-git); it is not opened";
    case "git-check-failed": return "Git could not verify that the store database is untracked (git-check-failed); check Git availability and repository access, then retry";
    case "not-created-yet": return "no store has been created in this workspace yet (not-created-yet); it is created on the first run";
    case "permission-denied":
    case "cannot-open": return `the store could not be opened (${detailCode}); check antivirus real-time scanning, sync-folder exclusions and long paths`;
    case "store-busy": return "the store is busy (store-busy)";
    case "disk-full": return "the disk is full (disk-full)";
    case "quota-exceeded": return "the store reached contextStore.maxTotalMiB (quota-exceeded)";
    case "corrupt-writer-alive": return "the database is damaged and another process still has it open (corrupt-writer-alive)";
    case "corrupt-quarantine-failed": return "the database is damaged and could not be set aside (corrupt-quarantine-failed)";
    case "schema-newer": return "the store was created by a newer version of CONNECT Code (schema-newer)";
    case "schema-older": return "the store has an older schema; open it once with this version of CONNECT Code to upgrade it (schema-older)";
    default: return "an unexpected error occurred (unknown)";
  }
}

export function unavailableMessage(availability: UnavailableStore, host: ContextStoreHost): string {
  return `context store unavailable — ${unavailableCause(availability.detailCode, host)}. The conversation continues as before.`;
}

export function openEventMessage(event: StoreOpenEvent): string {
  switch (event.kind) {
    case "quarantined": return `context store was damaged and has been restarted — the previous files were kept (${event.relativeFile})`;
    case "moved": return "context store: this store was created at another path — records from that path are kept read-only and are not shown here";
    case "onedrive": return "context store: the store is inside a OneDrive folder — sync clients can lock or upload the database; set contextStore.directory to a local folder outside OneDrive";
  }
}

/** 압축 직전 sync 실패의 영구 누락(§8.3 — 강등). */
export function ledgerGapMessage(missing: number, reason: string): string {
  return `original messages not kept — the originals of this compaction cannot be viewed again (${missing} messages, ${reason})`;
}

/** 두 run 연속 줄지 않은 원장 지연(§8.3 진척 감시). */
export function ledgerLagMessage(lag: number): string {
  return `context store ledger is behind by ${lag} messages for two or more runs`;
}

/** run 시작 · 종료 sync 의 건너뛰기 — 지연일 뿐 누락이 아니다(작업 뷰에 남아 있다). */
export function ledgerSkippedMessage(reason: string): string {
  return `context store: ledger sync skipped (${reason}) — it will catch up on the next sync`;
}

/**
 * 한 환경(또는 슬래시 명령)의 저장소 손잡이. 같은 경로의 저장소는 프로세스에서 하나라 손잡이가 여럿이어도 연결은 하나다.
 */
export class ContextStoreHandle {
  readonly host: ContextStoreHost;
  private opened: { store: ContextStore; scope: ProjectScope; events: StoreOpenEvent[] } | undefined;
  private failure: UnavailableStore | undefined;
  private attempted = false;
  private eventsTaken = false;

  constructor(private readonly options: ContextStoreHandleOptions) {
    this.host = options.host ?? "cli";
  }

  /** 설정이 켜져 있고 플래그로 끄지 않았다 — 저장소를 쓰려는 상태(열렸는지와 별개). */
  get active(): boolean {
    return this.options.settings?.enabled === true && this.options.disabledByCliFlag !== true;
  }

  /** Plan 171: 저장소가 켜져 있고 `contextStore.journal.enabled` 도 켜져 있다(둘 다 기본 꺼짐). */
  get journalEnabled(): boolean {
    return this.active && this.options.settings?.journal?.enabled === true;
  }

  /** 이 손잡이가 받은 저장소 설정(읽기 전용). */
  get settings(): ContextStoreSettingsLike | undefined {
    return this.options.settings;
  }

  /** 호스트가 정한 클라이언트 식별자(Plan 171 §6.3) — 없으면 `undefined`(저널이 `cli:<store_id>` 로 채운다). */
  get clientInstanceId(): string | undefined {
    return this.options.clientInstanceId;
  }

  /** Host implementation exists even when idle; actual admission is session-specific. */
  get supportsRunLease(): boolean { return this.host !== "desktop" || typeof this.options.hasRunLease === "function"; }
  hasRunLease(sessionId?: string): boolean {
    if (this.host !== "desktop") return true;
    try { return this.options.hasRunLease?.(this.options.workspaceRoot ?? "", sessionId) === true; } catch { return false; }
  }

  /** 꺼짐(설정 · 플래그)이면 열지 않는다. 켜져 있으면 처음 부를 때 연다. */
  availability(): StoreAvailability {
    if (!this.active) return { state: "unavailable", reason: "disabled-by-setting", detailCode: this.options.disabledByCliFlag ? "cli-flag-off" : "setting-off" };
    const opened = this.ensureOpen();
    if (!opened) return this.failure ?? { state: "unavailable", reason: "open-failed", detailCode: "unknown" };
    return opened.store.availability();
  }

  /** 꺼져 있어도 런타임 능력은 보인다(`/context-store status` 가 "켜면 쓸 수 있는가" 를 말하도록). */
  runtimeProbe(): StoreAvailability {
    return probeSqlite();
  }

  private ensureOpen(): { store: ContextStore; scope: ProjectScope; events: StoreOpenEvent[] } | undefined {
    if (!this.active) return undefined;
    if (this.opened && !this.opened.store.isClosed) return this.opened;
    if (this.attempted && this.failure) return undefined;
    this.attempted = true;
    const settings = this.options.settings!;
    const result = ContextStore.open({
      workspaceRoot: this.options.workspaceRoot,
      ...(this.options.workspaceExplicit !== undefined ? { workspaceExplicit: this.options.workspaceExplicit } : {}),
      directory: settings.directory,
      maxTotalMiB: settings.maxTotalMiB,
      inlineMessageMaxKiB: settings.inlineMessageMaxKiB,
      ...(settings.retentionDays !== undefined ? { retentionDays: settings.retentionDays } : {}),
      ...this.options.openOverrides,
    });
    if (!result.ok) {
      this.failure = result.availability;
      // 바쁜 저장소는 일시적이다 — 다음 호출이 다시 연다(그 밖의 사유는 이 손잡이의 수명 동안 그대로다).
      if (result.availability.detailCode === "store-busy") this.attempted = false;
      return undefined;
    }
    this.failure = undefined;
    this.opened = { store: result.store, scope: result.scope, events: result.events };
    return this.opened;
  }

  /** 범위에 묶인 원장 — 열 수 없으면 `undefined`. */
  ledger(): MessageLedger | undefined {
    const opened = this.ensureOpen();
    if (!opened || opened.store.availability().state !== "available") return undefined;
    // Plan 170 §6: 원장 sync 직후의 메시지 색인 알림을 받을 색인기를 이 손잡이의 설정으로 함께 둔다.
    this.indexer();
    return opened.store.ledgerFor(opened.scope);
  }

  /**
   * 범위에 묶인 세션 이벤트 저널(Plan 171) — 저장소가 켜져 있고 `contextStore.journal.enabled` 일 때만(둘 다 기본 꺼짐 — D-14). 열 수
   * 없으면 `undefined`. 이벤트 색인을 받을 색인기도 함께 둔다.
   */
  journal(): EventJournal | undefined {
    if (!this.journalEnabled) return undefined;
    const opened = this.ensureOpen();
    if (!opened || opened.store.availability().state !== "available") return undefined;
    this.indexer();
    return opened.store.journalFor(opened.scope);
  }

  /**
   * 범위에 묶인 압축 블록 원장(Plan 172) — 저장소를 쓸 수 있을 때만(블록 모드 여부는 호출자가 설정으로 정한다). 블록이 활성이 될 때 색인을 받을
   * 색인기도 함께 둔다.
   */
  compression(): CompressionLedger | undefined {
    const opened = this.ensureOpen();
    if (!opened || opened.store.availability().state !== "available") return undefined;
    this.indexer();
    return opened.store.compressionFor(opened.scope);
  }

  /** 이 손잡이의 클라이언트 식별자 — 호스트가 준 값(검증)이 없으면 `cli:<store_id>`(§6.3). 저널이 없으면 `undefined`. */
  resolvedClientInstanceId(): string | undefined {
    const journal = this.journal();
    if (!journal) return undefined;
    return validClientInstanceId(this.options.clientInstanceId) ?? journal.defaultClientInstanceId();
  }

  /** 범위에 묶인 아티팩트 저장소(Plan 169) — 열 수 없으면 `undefined`. */
  artifacts(): ArtifactRepository | undefined {
    const opened = this.ensureOpen();
    if (!opened || opened.store.availability().state !== "available") return undefined;
    this.indexer();
    return opened.store.artifactsFor(opened.scope);
  }

  store(): { store: ContextStore; scope: ProjectScope } | undefined {
    const opened = this.ensureOpen();
    return opened ? { store: opened.store, scope: opened.scope } : undefined;
  }

  /**
   * 범위에 묶인 색인기(Plan 170 §6) — 열 수 없으면 `undefined`. 장수 프로세스(VSIX · 데스크톱)는 유휴 시점에 큐를 계속 비우고, CLI 는
   * 종료 직전 `drain` 만 한다(§6.0).
   */
  indexer(): ContextIndexer | undefined {
    const opened = this.ensureOpen();
    if (!opened || opened.store.availability().state !== "available") return undefined;
    const index = this.options.settings?.index;
    return opened.store.indexerFor(opened.scope, {
      readFiles: index?.readFiles ?? true,
      messages: index?.messages ?? true,
      background: this.host !== "cli",
    });
  }

  private noticeKey(): string {
    const root = (this.options.workspaceRoot ?? "").replace(/\\/g, "/").toLowerCase();
    return `${root}|${this.options.settings?.directory ?? ""}`;
  }

  /**
   * 알릴 상태 문구 — 가용성이 이 프로세스에서 마지막으로 알린 것과 다를 때 한 줄, 그리고 열기 사건(격리 · 이동 · OneDrive)마다 한 줄.
   * 꺼짐(설정 · 플래그)은 알리지 않는다 — 기본 꺼짐은 화면 출력까지 바이트 동일이다(D-14).
   */
  takeNotices(): string[] {
    if (!this.active) return [];
    const availability = this.availability();
    const notices: string[] = [];
    const opened = this.opened;
    if (opened && !this.eventsTaken) {
      this.eventsTaken = true;
      for (const event of opened.events) notices.push(openEventMessage(event));
    }
    const stateKey = availability.state === "available"
      ? `available:${opened?.store.generation ?? 0}`
      : `unavailable:${availability.reason}:${availability.detailCode}`;
    const key = this.noticeKey();
    if (lastNotified.get(key) !== stateKey) {
      lastNotified.set(key, stateKey);
      notices.unshift(availability.state === "available"
        ? `context store opened (schema v${opened ? opened.store.statusSnapshot().schemaVersion : 0}, generation ${opened?.store.generation ?? 0})`
        : unavailableMessage(availability, this.host));
    }
    return notices;
  }

  /** 유휴 정리 예약(§7.4) — run 이 끝난 뒤 호출자가 부른다. */
  scheduleMaintenance(): void {
    this.opened?.store.scheduleMaintenance();
  }
}
