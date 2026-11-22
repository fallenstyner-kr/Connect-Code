export interface Position {
  line: number;
  character: number;
}

export interface LspRange {
  start: Position;
  end: Position;
}

export interface LspLocation {
  uri: string;
  range: LspRange;
}

export interface LspDiagnostic {
  uri: string;
  severity: "error" | "warning" | "info" | "hint";
  message: string;
  range: LspRange;
  source?: string;
}

export interface LspSymbol {
  name: string;
  kind: string;
  range: LspRange;
  containerName?: string;
}

export interface FileEdit {
  uri: string;
  edits: Array<{ range: LspRange; newText: string }>;
}

export interface LspAdapter {
  getDiagnostics(uri?: string): Promise<LspDiagnostic[]>;
  getDefinition(uri: string, position: Position): Promise<LspLocation[]>;
  getReferences(uri: string, position: Position): Promise<LspLocation[]>;
  getSymbols(uri: string): Promise<LspSymbol[]>;
  prepareRename(uri: string, position: Position): Promise<{ placeholder: string } | undefined>;
  rename(uri: string, position: Position, newName: string): Promise<{ changes: FileEdit[] }>;
  /** Optional document synchronization for standalone hosts with open buffers. */
  didOpen?(uri: string, text: string, languageId?: string): Promise<void>;
  didChange?(uri: string, text: string, version?: number): Promise<void>;
  didClose?(uri: string): Promise<void>;
}
