import * as vscode from 'vscode';

import {
  DiagnosticCache,
  DIAGNOSTIC_CACHE_TTL_MS,
  DIAGNOSTIC_SETTLE_MS,
  DiagnosticSeverity,
  FIX_DIAGNOSTIC_POST_UPDATE_MS,
  formatDiagnosticsForDisplay,
  issuesNeedFixing,
  summarizeDiagnostics,
  toDiagnosticIssue,
  waitForEventOrTimeout,
  type DiagnosticIssue,
} from './diagnostics';

export { DiagnosticSeverity, type DiagnosticIssue };

/**
 * DiagnosticChecker provides functionality to check for linting errors and warnings in code.
 * KN-352: vscode adapter over `diagnostics.ts` (cache, severity, display).
 */
export class DiagnosticChecker implements vscode.Disposable {
  private static instance: DiagnosticChecker | undefined;
  private disposables: vscode.Disposable[] = [];
  private readonly cache = new DiagnosticCache(DIAGNOSTIC_CACHE_TTL_MS);

  private _onDiagnosticsUpdated = new vscode.EventEmitter<string>();
  public readonly onDiagnosticsUpdated = this._onDiagnosticsUpdated.event;

  /**
   * Get the singleton instance
   */
  public static getInstance(): DiagnosticChecker {
    if (!DiagnosticChecker.instance) {
      DiagnosticChecker.instance = new DiagnosticChecker();
    }
    return DiagnosticChecker.instance;
  }

  /**
   * Private constructor to enforce singleton pattern
   */
  private constructor() {
    this.disposables.push(
      vscode.languages.onDidChangeDiagnostics(e => {
        e.uris.forEach(uri => {
          this.cache.delete(uri.toString());
          this._onDiagnosticsUpdated.fire(uri.toString());
        });
      })
    );
  }

  public invalidate(fileUri: string | vscode.Uri): void {
    const uri = typeof fileUri === 'string' ? vscode.Uri.parse(fileUri) : fileUri;
    this.cache.delete(uri.toString());
  }

  /**
   * Wait for LSP diagnostics after a write. Invalidates the 3s cache so the
   * next read is live. One helper replaces stacked sleeps in the verify loop.
   */
  public async waitForSettle(
    fileUri: string | vscode.Uri,
    opts: {
      timeoutMs?: number;
      extraBufferMs?: number;
      abortSignal?: AbortSignal;
    } = {},
  ): Promise<'event' | 'timeout' | 'aborted'> {
    const uri = typeof fileUri === 'string' ? vscode.Uri.parse(fileUri) : fileUri;
    const uriString = uri.toString();
    this.cache.delete(uriString);
    return waitForEventOrTimeout({
      timeoutMs: opts.timeoutMs ?? DIAGNOSTIC_SETTLE_MS,
      extraBufferMs: opts.extraBufferMs ?? FIX_DIAGNOSTIC_POST_UPDATE_MS,
      abortSignal: opts.abortSignal,
      subscribe: (cb) => {
        const listener = this.onDiagnosticsUpdated((updatedUri) => {
          if (updatedUri === uriString) {
            cb();
          }
        });
        return () => listener.dispose();
      },
    });
  }

  /**
   * Get diagnostics for a file
   */
  public async getDiagnostics(
    fileUri: string | vscode.Uri,
    opts: { skipCache?: boolean } = {},
  ): Promise<DiagnosticIssue[]> {
    const uri = typeof fileUri === 'string' ? vscode.Uri.parse(fileUri) : fileUri;
    const uriString = uri.toString();

    if (opts.skipCache) {
      this.cache.delete(uriString);
    } else {
      const cached = this.cache.get(uriString);
      if (cached) {
        return cached;
      }
    }

    const issues = vscode.languages.getDiagnostics(uri).map(d => toDiagnosticIssue(uriString, d));
    this.cache.set(uriString, issues);
    return issues;
  }

  /**
   * Check a file for diagnostic issues. Does not sleep; callers that just
   * wrote should `waitForSettle` first and pass `skipCache: true`.
   */
  public async checkFile(
    fileUri: string | vscode.Uri,
    opts: { skipCache?: boolean } = {},
  ): Promise<{
    hasErrors: boolean;
    hasWarnings: boolean;
    issues: DiagnosticIssue[];
  }> {
    const issues = await this.getDiagnostics(fileUri, opts);
    return {
      issues,
      ...summarizeDiagnostics(issues),
    };
  }

  /**
   * Format diagnostic issues as a string for display
   */
  public formatDiagnosticsForDisplay(issues: DiagnosticIssue[]): string {
    return formatDiagnosticsForDisplay(issues);
  }

  /**
   * Check if a file needs fixing based on diagnostics
   */
  public async needsFixing(
    fileUri: string | vscode.Uri,
    severity: DiagnosticSeverity = DiagnosticSeverity.ERROR
  ): Promise<boolean> {
    await this.waitForSettle(fileUri);
    const { issues } = await this.checkFile(fileUri, { skipCache: true });
    return issuesNeedFixing(issues, severity);
  }

  /**
   * Dispose resources
   */
  public dispose(): void {
    this.disposables.forEach(d => d.dispose());
    this.disposables = [];
    this._onDiagnosticsUpdated.dispose();
    this.cache.clear();
    if (DiagnosticChecker.instance === this) {
      DiagnosticChecker.instance = undefined;
    }
  }
}
