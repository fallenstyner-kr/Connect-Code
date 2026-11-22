/**
 * 컨텍스트 저장소 공개 진입점 — Plan 168.
 *
 * 호스트 · 런타임은 여기서 가져온다. `node:sqlite` 는 `SqliteDriver.ts` 밖에서 부르지 않는다.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 다시 내보내기만 한다.
 */
export * from "./types.js";
export { probeSqlite, classifySqliteError, withImmediateTransaction, withStoreRetry, nodeTierOf } from "./SqliteDriver.js";
export {
  ContextStore, ProjectScope, classifyStorePath, classifyWorkspace, closeAllContextStores,
  type ContextStoreOpenOptions, type ContextStoreOpenResult, type StoreOpenEvent, type ContextStoreStatusSnapshot,
} from "./ContextStore.js";
export {
  ContextStoreHandle, ledgerGapMessage, ledgerLagMessage, ledgerSkippedMessage, unavailableMessage,
  type ContextStoreHandleOptions, type ContextStoreHostInfo, type ContextStoreSettingsLike,
} from "./ContextStoreHost.js";
export {
  MessageLedger, UNAVAILABLE_LEDGER, ledgerCandidates, originOf, type LedgerSyncInput, type MessageLedgerPort, type SyncResult,
} from "./MessageLedger.js";
export {
  buildContextStoreStatus, formatContextStoreDoctor, formatContextStoreStatus, rebuildContextStoreFts, runContextStoreDoctor,
  type ContextStoreDoctorReport, type ContextStoreStatusReport,
} from "./ContextStoreDoctor.js";
export { createSortableId } from "./SortableId.js";
export {
  ArtifactRepository, fillArtifactBranchCoordinates, type ArtifactRow, type ArtifactRowInput, type ArtifactSourceKind, type StoredArtifact,
} from "./ArtifactRepository.js";
export { canonicalize, encodeCanonical, contentHash, originalHashOf } from "./CanonicalMessage.js";
// Plan 170 — 색인 · 검색 · 복원.
export { ContextIndexer, updateChunkBranchCoordinates, type IndexerConfig } from "./ContextIndexer.js";
export { searchContextStore, type SearchRequest, type SearchResult, type SearchError, type SearchHit } from "./ContextSearch.js";
export { restoreFromContextStore, RESTORE_PROFILE_CAP_BYTES, type RestoreResult, type RestoreError } from "./ContextRestore.js";
export { indexWorkspaceFolder, listIndexableFiles, type FolderIndexResult } from "./FolderIndexer.js";
export { drainAllContextIndexers } from "./ContextStore.js";
