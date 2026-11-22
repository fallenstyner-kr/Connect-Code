/**
 * Cowork Business — Document Proposal Service
 *
 * Core business logic for validating and applying AI-generated document
 * proposals against the canonical AST. Enforces:
 *  - base revision == HEAD (else conflict, no auto-apply)  [08 §7]
 *  - node-id existence checks                              [08 §5.3]
 *  - operation count cap                                   [08 §5.3]
 *  - partial application (selected opIds)                  [08 §7]
 *  - atomic apply → new ai-apply revision                  [08 §7]
 *
 * The AI never writes the canonical document directly; this service is the
 * ONLY path that mutates canonical content, and only after user approval.
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/08-cowork-document-plan.md §5, §7; GUI_Plan/21 §2
 */

import type {
  CoworkDocumentV1,
  BlockNode,
  DocumentProposalV1,
  DocumentPatchOperation,
  AllowedAttribute,
} from "../contracts/document.js";
import { MAX_OPERATIONS_PER_PROPOSAL } from "../contracts/document.js";
import type { ApplyResult } from "../contracts/project.js";
import type { JsonValue } from "../contracts/common.js";
import { generateId } from "../contracts/common.js";

export class ProposalValidationError extends Error {
  constructor(
    public readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = "ProposalValidationError";
  }
}

export interface ValidateProposalResult {
  ok: boolean;
  errors: string[];
  warnings: string[];
}

/** Index all block node ids in a document for O(1) existence checks. */
function indexNodeIds(doc: CoworkDocumentV1): Set<string> {
  const ids = new Set<string>();
  const walk = (nodes: BlockNode[]) => {
    for (const node of nodes) {
      if ("nodeId" in node && typeof node.nodeId === "string") ids.add(node.nodeId);
      // Recurse into containers.
      if (node.type === "blockquote" || node.type === "callout") walk(node.content);
      if (node.type === "bulletList" || node.type === "orderedList") {
        for (const item of node.content) {
          if ("nodeId" in item) ids.add(item.nodeId);
          walk(item.content);
        }
      }
      if (node.type === "table") {
        for (const row of node.content) {
          ids.add(row.nodeId);
          for (const cell of row.content) {
            ids.add(cell.nodeId);
            walk(cell.content);
          }
        }
      }
    }
  };
  walk(doc.doc.content);
  return ids;
}

/**
 * Validate a proposal against a base document WITHOUT mutating it.
 * Checks node references, attribute allowlist, and operation caps.
 */
export function validateProposalAgainstDoc(
  doc: CoworkDocumentV1,
  proposal: DocumentProposalV1,
): ValidateProposalResult {
  const errors: string[] = [];
  /*
   * 모델이 만든 값이므로 **형태부터 검사한다** (2026-08-22, 5회차 평가 Y-1).
   *
   * 타입은 `warnings: string[]`·`operations: […]`를 필수로 선언하지만 그것은
   * 컴파일 시간의 약속이고, 이 `proposal`은 LLM 출력이라 런타임 보장이 없다.
   * 예전에는 `[...proposal.warnings]`와 `proposal.operations.length`를 그대로
   * 만졌고, 로컬 모델이 그 필드를 빼먹자 검증기가 죽으면서
   * `proposal.warnings is not iterable` / `Cannot read properties of undefined
   * (reading 'length')`가 **사용자 화면에 원시 오류로** 떴다. Cowork 문서 작업의
   * 첫 지시가 거기서 멈췄다.
   *
   * 조용히 빈 배열로 갈음하지 않는다 — 그러면 "아무 일도 안 일어났다"가 되고,
   * 이 저장소는 삼킨 실패로 D-5·V-1을 이미 겪었다. 형태가 깨진 사실 자체를
   * `errors`에 남겨 호출자가 이유를 말할 수 있게 한다.
   *
   * 형태가 온전한 proposal에서는 이 블록이 아무것도 바꾸지 않는다.
   */
  const rawWarnings: unknown = (proposal as { warnings?: unknown }).warnings;
  const warnings: string[] = Array.isArray(rawWarnings) ? [...rawWarnings as string[]] : [];
  if (rawWarnings !== undefined && !Array.isArray(rawWarnings)) {
    errors.push("Proposal field `warnings` is not an array");
  }

  const rawOperations: unknown = (proposal as { operations?: unknown }).operations;
  if (!Array.isArray(rawOperations)) {
    errors.push("Proposal is missing the `operations` array");
    return { ok: false, errors, warnings };
  }

  const nodeIds = indexNodeIds(doc);

  if (proposal.operations.length > MAX_OPERATIONS_PER_PROPOSAL) {
    errors.push(
      `Proposal has ${proposal.operations.length} operations, exceeding cap ${MAX_OPERATIONS_PER_PROPOSAL}`,
    );
  }

  const seenOpIds = new Set<string>();
  for (const op of proposal.operations) {
    /*
     * 연산 하나하나도 모델이 만든 것이다 (5회차 Y-1 후속).
     *
     * 위에서 `operations`가 배열인지까지는 봤지만 **그 안의 원소 형태**는 보지
     * 않았고, `op.nodes.length`가 다시
     * `Cannot read properties of undefined (reading 'length')`로 터졌다 —
     * 같은 결함을 한 단계 아래에서 되풀이한 것이다. 원소가 객체가 아니면 여기서
     * 이유를 남기고 넘어간다.
     */
    if (!op || typeof op !== "object") {
      errors.push("Operation is not an object");
      continue;
    }
    if (!op.opId) {
      errors.push("Operation missing opId");
      continue;
    }
    if (seenOpIds.has(op.opId)) {
      errors.push(`Duplicate opId: ${op.opId}`);
    }
    seenOpIds.add(op.opId);

    switch (op.type) {
      case "insertBefore":
      case "insertAfter":
        if (!nodeIds.has(op.anchorNodeId)) {
          errors.push(`${op.type}: anchor node '${op.anchorNodeId}' not found`);
        }
        // `nodes`가 배열이 아닐 수 있다 — 모델 출력이므로 있다고 가정하지 않는다.
        if (!Array.isArray(op.nodes)) {
          errors.push(`${op.type}: 'nodes' is missing or not an array`);
        } else if (op.nodes.length === 0) {
          errors.push(`${op.type}: empty nodes array`);
        } else {
          collectNodeErrors(op.nodes, `${op.type} ${op.opId}`, errors);
        }
        break;
      case "replaceNode":
        if (!nodeIds.has(op.nodeId)) {
          errors.push(`replaceNode: node '${op.nodeId}' not found`);
        }
        collectNodeErrors([(op as { node?: unknown }).node], `replaceNode ${op.opId}`, errors);
        break;
      case "deleteNode":
        if (!nodeIds.has(op.nodeId)) {
          errors.push(`deleteNode: node '${op.nodeId}' not found`);
        }
        break;
      case "replaceText":
        if (!nodeIds.has(op.nodeId)) {
          errors.push(`replaceText: node '${op.nodeId}' not found`);
        }
        // 범위는 숫자여야 한다. 문자열이나 누락이면 비교가 조용히 통과한다.
        if (typeof op.from !== "number" || typeof op.to !== "number") {
          errors.push("replaceText: 'from'/'to' must be numbers");
        } else if (op.from < 0 || op.to < op.from) {
          errors.push(`replaceText: invalid range [${op.from}, ${op.to}]`);
        }
        break;
      case "setAttribute":
        if (!nodeIds.has(op.nodeId)) {
          errors.push(`setAttribute: node '${op.nodeId}' not found`);
        }
        if (!isAllowedAttribute(op.key)) {
          errors.push(`setAttribute: disallowed attribute '${op.key}'`);
        }
        break;
      default:
        errors.push(`Unknown operation type`);
    }
  }

  return { ok: errors.length === 0, errors, warnings };
}

/**
 * 연산이 **넣으려는 블록 노드**를 검사한다 (24회차 R24-2).
 *
 * 이 파일은 같은 결함을 두 번 고쳤다. 처음에는 `proposal.warnings`·`operations` 가
 * 배열인지 보지 않아 검증기가 죽었고(5회차 Y-1), 다음에는 `operations` **안의 원소**
 * 형태를 보지 않아 같은 자리에서 또 터졌다. 그런데 한 단계가 더 남아 있었다 —
 * 원소가 **넣는 노드**는 아무도 보지 않았다.
 *
 * 실측(24회차): 모델이 `heading` 을 tiptap 관례대로 `attrs: { level: 2 }` 로 냈다.
 * 이 앱의 계약은 `level` 이 최상위다. 제안은 **경고 하나 없이** 통과해 저장됐고,
 * 편집기와 Markdown 내보내기에서 제목이 본문처럼 보였다. 사용자는 구조를 잃은 문서를
 * 받고 이유를 알 방법이 없었다.
 *
 * `attrs.level` 은 tiptap 을 아는 모델이 낼 법한 **가장 그럴듯한 오답**이다. 조용히
 * 저장하는 것보다 이유를 말하고 거절하는 편이 낫다 — 도구가 던진 오류는 모델에게
 * 돌아가고, 모델은 고쳐서 다시 낼 수 있다.
 *
 * 메시지에 노드 종류와 빠진 것을 적는 이유도 그것이다. "invalid node" 로는 고칠 수 없다.
 */
const NODE_DEPTH_LIMIT = 12;

/** 컨테이너 노드와 그 자식이 담기는 자리. */
const CONTAINER_CHILDREN: Record<string, "content"> = {
  bulletList: "content", orderedList: "content", listItem: "content",
  blockquote: "content", callout: "content",
  table: "content", tableRow: "content", tableCell: "content",
};

/** 종류마다 **반드시** 있어야 하는 것. 선택 필드는 여기 넣지 않는다. */
function missingRequiredField(node: Record<string, unknown>): string | undefined {
  switch (node.type) {
    case "heading": {
      const level = node.level;
      return typeof level === "number" && Number.isInteger(level) && level >= 1 && level <= 6
        ? undefined
        : "level (1-6, at the top level of the node — not inside `attrs`)";
    }
    case "codeBlock":
      return typeof node.code === "string" ? undefined : "code (string)";
    case "image":
      return typeof node.assetId === "string" && node.assetId ? undefined : "assetId (string)";
    case "callout":
      return typeof node.kind === "string" ? undefined : "kind (info|warning|success|note)";
    case "opaque":
      return typeof node.originalType === "string" ? undefined : "originalType (string)";
    case "paragraph":
      return Array.isArray(node.content) ? undefined : "content (array of text nodes)";
    default:
      return undefined;
  }
}

const KNOWN_NODE_TYPES = new Set([
  "paragraph", "heading", "bulletList", "orderedList", "listItem", "blockquote",
  "codeBlock", "horizontalRule", "table", "tableRow", "tableCell", "image",
  "callout", "pageBreak", "opaque",
]);

function collectNodeErrors(nodes: unknown, where: string, errors: string[], depth = 0): void {
  if (depth > NODE_DEPTH_LIMIT) {
    errors.push(`${where}: nodes nested deeper than ${NODE_DEPTH_LIMIT} levels`);
    return;
  }
  if (!Array.isArray(nodes)) {
    errors.push(`${where}: expected an array of block nodes`);
    return;
  }
  for (const raw of nodes) {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      errors.push(`${where}: block node is not an object`);
      continue;
    }
    const node = raw as Record<string, unknown>;
    const type = typeof node.type === "string" ? node.type : "";
    if (!type) {
      errors.push(`${where}: block node is missing 'type'`);
      continue;
    }
    if (!KNOWN_NODE_TYPES.has(type)) {
      // 모르는 종류는 `opaque` 로 감싸는 것이 이 문서 모델의 약속이다(OpaqueNode).
      errors.push(`${where}: unknown node type '${type}' — wrap unknown nodes as { type: "opaque", originalType, raw }`);
      continue;
    }
    if (typeof node.nodeId !== "string" || !node.nodeId) {
      errors.push(`${where}: ${type} node is missing 'nodeId'`);
    }
    const missing = missingRequiredField(node);
    if (missing) errors.push(`${where}: ${type} node is missing ${missing}`);
    const childField = CONTAINER_CHILDREN[type];
    if (childField) collectNodeErrors(node[childField], `${where} > ${type}`, errors, depth + 1);
  }
}

const ALLOWED_ATTRIBUTES: AllowedAttribute[] = [
  "alt", "caption", "width", "alignment", "language", "kind", "checked", "href", "level",
];

function isAllowedAttribute(key: string): key is AllowedAttribute {
  return (ALLOWED_ATTRIBUTES as string[]).includes(key);
}

/**
 * Apply a (validated) proposal to a document, producing a NEW document.
 * Pure function — does not touch storage. Supports partial application via
 * selectedOpIds; skipped ops are reported.
 *
 * Throws ProposalValidationError if any selected op is invalid against the doc.
 */
export function applyProposalToDoc(
  doc: CoworkDocumentV1,
  proposal: DocumentProposalV1,
  selectedOpIds?: string[],
): { doc: CoworkDocumentV1; appliedOpIds: string[]; skippedOpIds: string[] } {
  const selected = selectedOpIds
    ? new Set(selectedOpIds)
    : new Set(proposal.operations.map((o) => o.opId));

  const appliedOpIds: string[] = [];
  const skippedOpIds: string[] = [];

  // Deep clone to keep the input immutable.
  let working: CoworkDocumentV1 = JSON.parse(JSON.stringify(doc)) as CoworkDocumentV1;

  for (const op of proposal.operations) {
    if (!selected.has(op.opId)) {
      skippedOpIds.push(op.opId);
      continue;
    }
    try {
      working = applySingleOp(working, op);
      appliedOpIds.push(op.opId);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      throw new ProposalValidationError(
        "APPLY_FAILED",
        `Failed to apply op '${op.opId}' (${op.type}): ${msg}`,
      );
    }
  }

  return { doc: working, appliedOpIds, skippedOpIds };
}

/** Apply one patch operation to a document, returning a new document. */
function applySingleOp(doc: CoworkDocumentV1, op: DocumentPatchOperation): CoworkDocumentV1 {
  switch (op.type) {
    case "insertBefore":
    case "insertAfter": {
      const idx = findTopLevelIndex(doc.doc.content, op.anchorNodeId);
      if (idx === -1) {
        throw new Error(`anchor '${op.anchorNodeId}' not found at top level`);
      }
      const insertAt = op.type === "insertBefore" ? idx : idx + 1;
      doc.doc.content.splice(insertAt, 0, ...op.nodes);
      return doc;
    }
    case "replaceNode": {
      const replaced = replaceNodeRecursive(doc.doc.content, op.nodeId, () => op.node);
      if (!replaced) throw new Error(`node '${op.nodeId}' not found`);
      return doc;
    }
    case "deleteNode": {
      const deleted = deleteNodeRecursive(doc.doc.content, op.nodeId);
      if (!deleted) throw new Error(`node '${op.nodeId}' not found`);
      return doc;
    }
    case "replaceText": {
      const ok = replaceTextInNode(doc.doc.content, op.nodeId, op.from, op.to, op.text);
      if (!ok) throw new Error(`text replace failed on node '${op.nodeId}'`);
      return doc;
    }
    case "setAttribute": {
      const ok = setNodeAttribute(doc.doc.content, op.nodeId, op.key, op.value);
      if (!ok) throw new Error(`setAttribute failed on node '${op.nodeId}'`);
      return doc;
    }
    default:
      throw new Error("unknown op type");
  }
}

function findTopLevelIndex(nodes: BlockNode[], nodeId: string): number {
  return nodes.findIndex((n) => "nodeId" in n && n.nodeId === nodeId);
}

function replaceNodeRecursive(
  nodes: BlockNode[],
  nodeId: string,
  factory: () => BlockNode,
): boolean {
  for (let i = 0; i < nodes.length; i++) {
    const node = nodes[i];
    if (!node) continue;
    if ("nodeId" in node && node.nodeId === nodeId) {
      nodes[i] = factory();
      return true;
    }
    if (node.type === "blockquote" || node.type === "callout") {
      if (replaceNodeRecursive(node.content, nodeId, factory)) return true;
    }
    if (node.type === "bulletList" || node.type === "orderedList") {
      for (const item of node.content) {
        if (replaceNodeRecursive(item.content, nodeId, factory)) return true;
      }
    }
    if (node.type === "table") {
      for (const row of node.content) {
        for (const cell of row.content) {
          if (replaceNodeRecursive(cell.content, nodeId, factory)) return true;
        }
      }
    }
  }
  return false;
}

function deleteNodeRecursive(nodes: BlockNode[], nodeId: string): boolean {
  for (let i = 0; i < nodes.length; i++) {
    const node = nodes[i];
    if (!node) continue;
    if ("nodeId" in node && node.nodeId === nodeId) {
      nodes.splice(i, 1);
      return true;
    }
    if (node.type === "blockquote" || node.type === "callout") {
      if (deleteNodeRecursive(node.content, nodeId)) return true;
    }
    if (node.type === "bulletList" || node.type === "orderedList") {
      for (const item of node.content) {
        if (deleteNodeRecursive(item.content, nodeId)) return true;
      }
    }
    if (node.type === "table") {
      for (const row of node.content) {
        for (const cell of row.content) {
          if (deleteNodeRecursive(cell.content, nodeId)) return true;
        }
      }
    }
  }
  return false;
}

function replaceTextInNode(
  nodes: BlockNode[],
  nodeId: string,
  from: number,
  to: number,
  text: string,
): boolean {
  for (const node of nodes) {
    if ("nodeId" in node && node.nodeId === nodeId && "content" in node) {
      const content = (node as { content: unknown }).content;
      if (Array.isArray(content)) {
        // Operate on concatenated text of text nodes for simplicity.
        const textNodes = content.filter((c) => (c as { type?: string }).type === "text");
        if (textNodes.length === 0) return false;
        const first = textNodes[0] as { type: "text"; text: string };
        const full = textNodes.map((t) => (t as { text: string }).text).join("");
        const newFull = full.slice(0, from) + text + full.slice(to);
        // Collapse into the first text node, drop the rest.
        first.text = newFull;
        (node as { content: unknown[] }).content = [first];
        return true;
      }
    }
    if (node.type === "blockquote" || node.type === "callout") {
      if (replaceTextInNode(node.content, nodeId, from, to, text)) return true;
    }
    if (node.type === "bulletList" || node.type === "orderedList") {
      for (const item of node.content) {
        if (replaceTextInNode(item.content, nodeId, from, to, text)) return true;
      }
    }
    if (node.type === "table") {
      for (const row of node.content) {
        for (const cell of row.content) {
          if (replaceTextInNode(cell.content, nodeId, from, to, text)) return true;
        }
      }
    }
  }
  return false;
}

function setNodeAttribute(
  nodes: BlockNode[],
  nodeId: string,
  key: AllowedAttribute,
  value: JsonValue,
): boolean {
  for (const node of nodes) {
    if ("nodeId" in node && node.nodeId === nodeId) {
      (node as unknown as Record<string, unknown>)[key] = value;
      return true;
    }
    if (node.type === "blockquote" || node.type === "callout") {
      if (setNodeAttribute(node.content, nodeId, key, value)) return true;
    }
    if (node.type === "bulletList" || node.type === "orderedList") {
      for (const item of node.content) {
        if (setNodeAttribute(item.content, nodeId, key, value)) return true;
      }
    }
    if (node.type === "table") {
      for (const row of node.content) {
        for (const cell of row.content) {
          if (setNodeAttribute(cell.content, nodeId, key, value)) return true;
        }
      }
    }
  }
  return false;
}

/**
 * Build a conflict ApplyResult when base != HEAD.
 */
export function buildConflictResult(
  baseRevisionId: string,
  headRevisionId: string,
  conflictingNodeIds: string[],
): ApplyResult {
  return {
    ok: false,
    appliedOpIds: [],
    skippedOpIds: [],
    conflict: { baseRevisionId, headRevisionId, conflictingNodeIds },
  };
}

/** Helper to mint a fresh opId for proposal builders. */
export function newOpId(): string {
  return generateId("op");
}
