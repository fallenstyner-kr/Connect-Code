/**
 * Application Error — serialized error for cross-process communication.
 * MUST NOT import vscode, electron, or DOM APIs.
 */

export type ErrorCategory =
  | "VALIDATION"
  | "WORKSPACE"
  | "PROVIDER"
  | "PERMISSION"
  | "TOOL"
  | "SESSION"
  | "WORKER"
  | "COWORK"
  | "INTERNAL";

export interface SerializedAppError {
  code: string;
  category: ErrorCategory;
  message: string;
  retryable: boolean;
  detail?: string;
  diagnosisId?: string;
}

export class ApplicationError extends Error {
  readonly code: string;
  readonly category: ErrorCategory;
  readonly retryable: boolean;
  readonly detail?: string;
  readonly diagnosisId?: string;

  constructor(opts: {
    code: string;
    category: ErrorCategory;
    message: string;
    retryable?: boolean;
    detail?: string;
    diagnosisId?: string;
    cause?: unknown;
  }) {
    super(opts.message, { cause: opts.cause });
    this.name = "ApplicationError";
    this.code = opts.code;
    this.category = opts.category;
    this.retryable = opts.retryable ?? false;
    this.detail = opts.detail;
    this.diagnosisId = opts.diagnosisId;
  }

  serialize(): SerializedAppError {
    return {
      code: this.code,
      category: this.category,
      message: this.message,
      retryable: this.retryable,
      detail: this.detail,
      diagnosisId: this.diagnosisId,
    };
  }

  static fromSerialized(s: SerializedAppError): ApplicationError {
    return new ApplicationError({
      code: s.code,
      category: s.category,
      message: s.message,
      retryable: s.retryable,
      detail: s.detail,
      diagnosisId: s.diagnosisId,
    });
  }

  static fromUnknown(error: unknown): ApplicationError {
    if (error instanceof ApplicationError) return error;
    if (error instanceof Error) {
      return new ApplicationError({
        code: "INTERNAL_UNEXPECTED",
        category: "INTERNAL",
        message: error.message || "An unexpected error occurred",
        detail: error.stack,
      });
    }
    return new ApplicationError({
      code: "INTERNAL_UNEXPECTED",
      category: "INTERNAL",
      message: "An unknown error occurred",
      detail: String(error),
    });
  }
}

export const ERROR_CODES = {
  VALIDATION_PAYLOAD: { code: "VALIDATION_PAYLOAD", category: "VALIDATION" as const, retryable: false },
  VALIDATION_PATH: { code: "VALIDATION_PATH", category: "VALIDATION" as const, retryable: false },
  WORKSPACE_NOT_FOUND: { code: "WORKSPACE_NOT_FOUND", category: "WORKSPACE" as const, retryable: false },
  WORKSPACE_LOCKED: { code: "WORKSPACE_LOCKED", category: "WORKSPACE" as const, retryable: false },
  WORKSPACE_UNTRUSTED: { code: "WORKSPACE_UNTRUSTED", category: "WORKSPACE" as const, retryable: false },
  PROVIDER_AUTH: { code: "PROVIDER_AUTH", category: "PROVIDER" as const, retryable: false },
  PROVIDER_UNREACHABLE: { code: "PROVIDER_UNREACHABLE", category: "PROVIDER" as const, retryable: true },
  PROVIDER_RATE_LIMIT: { code: "PROVIDER_RATE_LIMIT", category: "PROVIDER" as const, retryable: true },
  PROVIDER_CAPABILITY: { code: "PROVIDER_CAPABILITY", category: "PROVIDER" as const, retryable: false },
  PROVIDER_TIMEOUT: { code: "PROVIDER_TIMEOUT", category: "PROVIDER" as const, retryable: true },
  PERMISSION_DENIED: { code: "PERMISSION_DENIED", category: "PERMISSION" as const, retryable: false },
  PERMISSION_EXPIRED: { code: "PERMISSION_EXPIRED", category: "PERMISSION" as const, retryable: false },
  TOOL_EXECUTION: { code: "TOOL_EXECUTION", category: "TOOL" as const, retryable: false },
  TOOL_CANCELLED: { code: "TOOL_CANCELLED", category: "TOOL" as const, retryable: false },
  SESSION_CORRUPT: { code: "SESSION_CORRUPT", category: "SESSION" as const, retryable: false },
  SESSION_VERSION: { code: "SESSION_VERSION", category: "SESSION" as const, retryable: false },
  WORKER_CRASH: { code: "WORKER_CRASH", category: "WORKER" as const, retryable: true },
  WORKER_TIMEOUT: { code: "WORKER_TIMEOUT", category: "WORKER" as const, retryable: true },
  COWORK_PROJECT_LOCKED: { code: "COWORK_PROJECT_LOCKED", category: "COWORK" as const, retryable: false },
  COWORK_REVISION_CONFLICT: { code: "COWORK_REVISION_CONFLICT", category: "COWORK" as const, retryable: false },
  COWORK_PROPOSAL_CONFLICT: { code: "COWORK_PROPOSAL_CONFLICT", category: "COWORK" as const, retryable: false },
  COWORK_PROPOSAL_INVALID: { code: "COWORK_PROPOSAL_INVALID", category: "COWORK" as const, retryable: true },
  COWORK_ASSET_TOO_LARGE: { code: "COWORK_ASSET_TOO_LARGE", category: "COWORK" as const, retryable: false },
  COWORK_ASSET_DECODE: { code: "COWORK_ASSET_DECODE", category: "COWORK" as const, retryable: false },
  COWORK_EXPORT_DEST: { code: "COWORK_EXPORT_DEST", category: "COWORK" as const, retryable: false },
  COWORK_EXPORT_EXISTS: { code: "COWORK_EXPORT_EXISTS", category: "COWORK" as const, retryable: false },
  INTERNAL_UNEXPECTED: { code: "INTERNAL_UNEXPECTED", category: "INTERNAL" as const, retryable: false },
} as const;
