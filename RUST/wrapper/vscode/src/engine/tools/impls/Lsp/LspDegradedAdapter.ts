import type { FileEdit, LspAdapter, LspDiagnostic, LspLocation, LspSymbol, Position } from "./LspAdapter.js";

const UNAVAILABLE = { ok: false, reason: "lsp_unavailable", suggestion: "LSP tools require the CONNECT-Code VS Code extension." };

export class LspDegradedAdapter implements LspAdapter {
  async getDiagnostics(_uri?: string): Promise<LspDiagnostic[]> {
    return Promise.reject(UNAVAILABLE);
  }
  async getDefinition(_uri: string, _position: Position): Promise<LspLocation[]> {
    return Promise.reject(UNAVAILABLE);
  }
  async getReferences(_uri: string, _position: Position): Promise<LspLocation[]> {
    return Promise.reject(UNAVAILABLE);
  }
  async getSymbols(_uri: string): Promise<LspSymbol[]> {
    return Promise.reject(UNAVAILABLE);
  }
  async prepareRename(_uri: string, _position: Position): Promise<{ placeholder: string } | undefined> {
    return Promise.reject(UNAVAILABLE);
  }
  async rename(_uri: string, _position: Position, _newName: string): Promise<{ changes: FileEdit[] }> {
    return Promise.reject(UNAVAILABLE);
  }
}
