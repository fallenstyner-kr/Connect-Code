import * as VsCode from "vscode";
import type { FileEdit, LspAdapter, LspDiagnostic, LspLocation, LspSymbol, Position } from "./LspAdapter.js";

export class LspVsCodeAdapter implements LspAdapter {
  constructor(private readonly vscode: typeof VsCode) {}

  async getDiagnostics(uri?: string): Promise<LspDiagnostic[]> {
    const { vscode } = this;
    if (uri) {
      const diags = vscode.languages.getDiagnostics(vscode.Uri.parse(uri));
      return diags.map((d) => this.mapDiag(uri, d));
    }
    const entries = vscode.languages.getDiagnostics();
    return entries.flatMap(([u, diags]) => diags.map((d) => this.mapDiag(u.toString(), d)));
  }

  private mapDiag(uri: string, d: VsCode.Diagnostic): LspDiagnostic {
    const { vscode } = this;
    const sev: LspDiagnostic["severity"] =
      d.severity === vscode.DiagnosticSeverity.Error ? "error"
      : d.severity === vscode.DiagnosticSeverity.Warning ? "warning"
      : d.severity === vscode.DiagnosticSeverity.Information ? "info"
      : "hint";
    return { uri, severity: sev, message: d.message, range: this.mapRange(d.range), source: d.source };
  }

  private mapRange(r: VsCode.Range): LspDiagnostic["range"] {
    return { start: { line: r.start.line, character: r.start.character }, end: { line: r.end.line, character: r.end.character } };
  }

  private mapLocation(l: VsCode.Location): LspLocation {
    return { uri: l.uri.toString(), range: this.mapRange(l.range) };
  }

  async getDefinition(uri: string, position: Position): Promise<LspLocation[]> {
    const { vscode } = this;
    const locs = await vscode.commands.executeCommand("vscode.executeDefinitionProvider", vscode.Uri.parse(uri), new vscode.Position(position.line, position.character)) as VsCode.Location[] | undefined;
    return (locs ?? []).map((l) => this.mapLocation(l));
  }

  async getReferences(uri: string, position: Position): Promise<LspLocation[]> {
    const { vscode } = this;
    const locs = await vscode.commands.executeCommand("vscode.executeReferenceProvider", vscode.Uri.parse(uri), new vscode.Position(position.line, position.character)) as VsCode.Location[] | undefined;
    return (locs ?? []).map((l) => this.mapLocation(l));
  }

  async getSymbols(uri: string): Promise<LspSymbol[]> {
    const { vscode } = this;
    const syms = await vscode.commands.executeCommand("vscode.executeDocumentSymbolProvider", vscode.Uri.parse(uri)) as VsCode.DocumentSymbol[] | undefined;
    return (syms ?? []).map((s) => ({
      name: s.name,
      kind: VsCode.SymbolKind[s.kind] ?? String(s.kind),
      range: this.mapRange(s.range),
      containerName: s.detail || undefined,
    }));
  }

  async prepareRename(uri: string, position: Position): Promise<{ placeholder: string } | undefined> {
    const { vscode } = this;
    const result = await vscode.commands.executeCommand("vscode.executePrepareRenameProvider", vscode.Uri.parse(uri), new vscode.Position(position.line, position.character)) as { placeholder: string } | undefined;
    return result ?? undefined;
  }

  async rename(uri: string, position: Position, newName: string): Promise<{ changes: FileEdit[] }> {
    const { vscode } = this;
    const edit = await vscode.commands.executeCommand("vscode.executeDocumentRenameProvider", vscode.Uri.parse(uri), new vscode.Position(position.line, position.character), newName) as VsCode.WorkspaceEdit | undefined;
    const changes: FileEdit[] = [];
    if (edit) {
      for (const [entryUri, edits] of edit.entries()) {
        changes.push({ uri: entryUri.toString(), edits: edits.map((e) => ({ range: this.mapRange(e.range), newText: e.newText })) });
      }
    }
    return { changes };
  }
}
