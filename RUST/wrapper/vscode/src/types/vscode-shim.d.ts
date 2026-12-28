declare module "vscode" {
  export type Thenable<T> = PromiseLike<T>;

  export interface SecretStorage {
    get(key: string): Thenable<string | undefined>;
    store(key: string, value: string): Thenable<void>;
    delete(key: string): Thenable<void>;
  }

  export interface ExtensionContext {
    subscriptions: Array<{ dispose(): unknown }>;
    globalState: { get<T>(key: string): T | undefined; update(key: string, value: unknown): Thenable<void> };
    globalStorageUri: Uri;
    workspaceState: { get<T>(key: string): T | undefined; update(key: string, value: unknown): Thenable<void> };
    secrets: SecretStorage;
    extensionUri: Uri;
    extension: { readonly packageJSON: unknown };
  }

  export interface Uri {
    fsPath: string;
    toString(): string;
  }

  export interface Disposable {
    dispose(): unknown;
  }

  export interface OutputChannel extends Disposable {
    append(value: string): void;
    appendLine(value: string): void;
  }

  export interface Webview {
    html: string;
    cspSource: string;
    options: { enableScripts?: boolean; localResourceRoots?: unknown[] };
    asWebviewUri(uri: Uri): Uri;
    onDidReceiveMessage(callback: (message: unknown) => unknown): { dispose(): void };
    postMessage(message: unknown): Thenable<boolean>;
  }

  export interface WebviewView {
    webview: Webview;
    visible?: boolean;
    /** 뷰 머리글의 제목 옆에 흐리게 붙는 글(VS Code API `WebviewView.description`). 지금 대화 이름을 싣는다. */
    description?: string;
    onDidDispose?(callback: () => void): { dispose(): void };
  }

  export interface WebviewViewProvider {
    resolveWebviewView(view: WebviewView): void | Thenable<void>;
  }

  export interface TextDocument {
    uri: Uri;
    languageId: string;
    getText(selection?: Selection): string;
  }

  export interface Selection {
    isEmpty: boolean;
  }

  export interface TextEditor {
    document: TextDocument;
    selection: Selection;
  }

  export interface QuickPickItem {
    label: string;
    description?: string;
    detail?: string;
    picked?: boolean;
  }

  export interface InputBoxOptions {
    prompt?: string;
    value?: string;
    ignoreFocusOut?: boolean;
    password?: boolean;
    validateInput?(value: string): string | undefined | null;
  }

  export interface QuickPickOptions {
    placeHolder?: string;
    canPickMany?: boolean;
  }

  export const commands: {
    registerCommand(command: string, callback: (...args: unknown[]) => unknown): { dispose(): void };
    executeCommand(command: string, ...rest: unknown[]): Thenable<unknown>;
  };

  /*
   * 10회차 R10-3이 찾은 결함의 기계적 원인이 여기 있었다.
   *
   * 설정 설명은 두 언어 모두 "auto는 호스트 환경을 따릅니다"라고 적는데, `vscode.env.language`는
   * 저장소 어디에서도 읽히지 않았다 — **이 shim이 `env`를 선언한 적이 없기 때문**이다.
   * 이 파일은 `src/`가 실제로 쓰는 것만 담는 의도적 부분 집합이라, 쓰이지 않는 API가
   * 없는 것 자체는 정상이다. 다만 그 결과로 "호스트를 따른다"는 약속이 컴파일조차 되지
   * 않는 상태였고, 그것이 구현되지 않은 채로 남은 이유다.
   *
   * `language`만 선언한다 — 이 shim의 규칙대로 실제로 쓰는 것만.
   */
  export const env: {
    /** VS Code의 표시 언어(`"en"`, `"ko"` 등). 언어 팩이 없으면 `"en"`. */
    readonly language: string;
    openExternal(target: Uri): Thenable<boolean>;
  };

  export const window: {
    showInformationMessage(message: string, ...items: string[]): Thenable<string | undefined>;
    showWarningMessage(message: string, ...items: string[]): Thenable<string | undefined>;
    showWarningMessage(message: string, options: { modal?: boolean; detail?: string }, ...items: string[]): Thenable<string | undefined>;
    showWarningMessage<T extends { title: string; isCloseAffordance?: boolean }>(message: string, options: { modal?: boolean; detail?: string }, ...items: T[]): Thenable<T | undefined>;
    showErrorMessage(message: string, ...items: string[]): Thenable<string | undefined>;
    /** 상태 표시줄에 잠깐 남기는 낮은 강도의 안내 (실제 API: `window.setStatusBarMessage(text, hideAfterTimeout)`). */
    setStatusBarMessage(text: string, hideAfter: number | PromiseLike<unknown>): { dispose(): void };
    showQuickPick(items: string[], options?: QuickPickOptions & { canPickMany?: false }): Thenable<string | undefined>;
    showQuickPick(items: string[], options: QuickPickOptions & { canPickMany: true }): Thenable<string[] | undefined>;
    showQuickPick<T extends QuickPickItem>(items: T[], options?: QuickPickOptions & { canPickMany?: false }): Thenable<T | undefined>;
    showQuickPick<T extends QuickPickItem>(items: T[], options: QuickPickOptions & { canPickMany: true }): Thenable<T[] | undefined>;
    showInputBox(options?: InputBoxOptions): Thenable<string | undefined>;
    showOpenDialog(options: { title?: string; canSelectFiles?: boolean; canSelectFolders?: boolean; canSelectMany?: boolean; openLabel?: string; filters?: Record<string, string[]>; defaultUri?: Uri }): Thenable<Uri[] | undefined>;
    showSaveDialog(options: { title?: string; saveLabel?: string; defaultUri?: Uri; filters?: Record<string, string[]> }): Thenable<Uri | undefined>;
    registerWebviewViewProvider(viewId: string, provider: WebviewViewProvider, options?: { webviewOptions?: { retainContextWhenHidden?: boolean } }): { dispose(): void };
    activeTextEditor: TextEditor | undefined;
    createOutputChannel(name: string): OutputChannel;
    showTextDocument(doc: TextDocument, options?: { preview?: boolean }): Thenable<TextEditor>;
  };

  export enum ConfigurationTarget {
    Global = 1,
    Workspace = 2,
    WorkspaceFolder = 3,
  }

  export const workspace: {
    getConfiguration(section?: string): {
      get<T>(key: string): T | undefined;
      inspect<T>(key: string): { defaultValue?: T; globalValue?: T; workspaceValue?: T; workspaceFolderValue?: T } | undefined;
      update(key: string, value: unknown, target?: boolean | ConfigurationTarget): Thenable<void>;
    };
    workspaceFolders?: Array<{ uri: { fsPath: string } }>;
    onDidChangeConfiguration(callback: (event: { affectsConfiguration(section: string): boolean }) => unknown): { dispose(): void };
    onDidChangeWorkspaceFolders(callback: () => unknown): { dispose(): void };
    openTextDocument(options: { language?: string; content?: string }): Thenable<TextDocument>;
    fs: {
      readFile(uri: Uri): Thenable<Uint8Array>;
      writeFile(uri: Uri, content: Uint8Array): Thenable<void>;
    };
  };

  export const Uri: {
    joinPath(base: Uri, ...pathSegments: string[]): Uri;
    parse(value: string): Uri;
    file(path: string): Uri;
  };

  export class Position {
    constructor(line: number, character: number);
    readonly line: number;
    readonly character: number;
  }

  export class Range {
    constructor(start: Position, end: Position);
    readonly start: Position;
    readonly end: Position;
  }

  export interface Location {
    uri: Uri;
    range: Range;
  }

  export enum DiagnosticSeverity {
    Error = 0,
    Warning = 1,
    Information = 2,
    Hint = 3,
  }

  export interface Diagnostic {
    range: Range;
    message: string;
    severity: DiagnosticSeverity;
    source?: string;
  }

  export interface DocumentSymbol {
    name: string;
    detail: string;
    kind: SymbolKind;
    range: Range;
    selectionRange: Range;
    children: DocumentSymbol[];
  }

  export enum SymbolKind {
    File = 0, Module = 1, Namespace = 2, Package = 3, Class = 4,
    Method = 5, Property = 6, Field = 7, Constructor = 8, Enum = 9,
    Interface = 10, Function = 11, Variable = 12, Constant = 13,
    String = 14, Number = 15, Boolean = 16, Array = 17, Object = 18,
    Key = 19, Null = 20, EnumMember = 21, Struct = 22, Event = 23,
    Operator = 24, TypeParameter = 25,
  }

  export interface TextEdit {
    range: Range;
    newText: string;
  }

  export interface WorkspaceEdit {
    entries(): Array<[Uri, TextEdit[]]>;
  }

  export const languages: {
    getDiagnostics(): Array<[Uri, Diagnostic[]]>;
    getDiagnostics(uri: Uri): Diagnostic[];
  };
}
