import * as vscode from 'vscode';

import { DiagnosticChecker } from './DiagnosticChecker';
import {
  buildFixPrompt,
  computeFixedIssues,
  DiagnosticIssue,
  abortError,
  FIX_DIAGNOSTIC_WAIT_MS,
  FixAttemptTracker,
  isDiagnosticFixSuccess,
  LLM_COMPLETE_COMMAND,
  MAX_FIX_ATTEMPTS,
  normalizeDiagnosticAttemptKey,
  sanitizeLlmFixOutput,
  toFixPromptIssues,
  type DiagnosticFixPromptIssue,
} from './diagnostics';

function toDiagnosticUri(fileUri: string | vscode.Uri): vscode.Uri {
  if (typeof fileUri !== 'string') {
    return fileUri;
  }
  if (fileUri.startsWith('file://') || fileUri.includes('://')) {
    return vscode.Uri.parse(fileUri);
  }
  return vscode.Uri.file(fileUri);
}

function attemptKey(fileUri: string | vscode.Uri): string {
  if (typeof fileUri !== 'string') {
    return normalizeDiagnosticAttemptKey(fileUri.toString());
  }
  return normalizeDiagnosticAttemptKey(fileUri);
}

/**
 * DiagnosticFixManager handles automatic repair of code issues detected by linters or diagnostics.
 * KN-352: vscode adapter over `diagnostics.ts` (attempt cap, prompt, LLM sanitize).
 */
export class DiagnosticFixManager implements vscode.Disposable {
  private static instance: DiagnosticFixManager | undefined;
  private disposables: vscode.Disposable[] = [];
  private diagnosticChecker: DiagnosticChecker;
  private readonly attempts = new FixAttemptTracker(MAX_FIX_ATTEMPTS);

  private _onFixAttemptStarted = new vscode.EventEmitter<string>();
  public readonly onFixAttemptStarted = this._onFixAttemptStarted.event;

  private _onFixAttemptCompleted = new vscode.EventEmitter<{
    filePath: string;
    success: boolean;
    issues: DiagnosticIssue[];
  }>();
  public readonly onFixAttemptCompleted = this._onFixAttemptCompleted.event;

  /**
   * Get the singleton instance
   */
  public static getInstance(): DiagnosticFixManager {
    if (!DiagnosticFixManager.instance) {
      DiagnosticFixManager.instance = new DiagnosticFixManager();
    }
    return DiagnosticFixManager.instance;
  }

  /**
   * Private constructor to enforce singleton pattern
   */
  private constructor() {
    this.diagnosticChecker = DiagnosticChecker.getInstance();
  }

  /**
   * Check and fix diagnostics after a file edit
   *
   * @param fileUri The URI of the file to check
   * @param selectedModelTitle The title of the model to use for fixing
   * @returns Object with success status, fixed issues and remaining issues
   */
  public async checkAndFixDiagnostics(
    fileUri: string | vscode.Uri,
    selectedModelTitle: string,
    abortSignal?: AbortSignal,
  ): Promise<{
    success: boolean;
    fixedIssues: DiagnosticIssue[];
    remainingIssues: DiagnosticIssue[];
  }> {
    const uri = toDiagnosticUri(fileUri);
    const uriString = attemptKey(fileUri);

    if (!this.attempts.begin(uriString)) {
      return { success: false, fixedIssues: [], remainingIssues: [] };
    }

    try {
      if (abortSignal?.aborted) {
        throw abortError('Diagnostic fix aborted');
      }
      const { issues: initialIssues } = await this.diagnosticChecker.checkFile(uri, {
        skipCache: true,
      });

      if (initialIssues.length === 0) {
        return { success: true, fixedIssues: [], remainingIssues: [] };
      }

      if (this.attempts.hasReachedMax(uriString)) {
        this.attempts.reset(uriString);
        return {
          success: false,
          fixedIssues: [],
          remainingIssues: initialIssues,
        };
      }

      this.attempts.increment(uriString);
      this._onFixAttemptStarted.fire(uriString);

      const document = await vscode.workspace.openTextDocument(uri);
      const content = document.getText();

      const fixSuggestions = await this.generateFixSuggestions(
        content,
        uri.fsPath,
        toFixPromptIssues(initialIssues),
        selectedModelTitle
      );

      if (fixSuggestions.fixedContent) {
        if (abortSignal?.aborted) {
          throw abortError('Diagnostic fix aborted');
        }
        const applied = await this.applyFixEdit(uri, document, fixSuggestions.fixedContent);
        if (!applied) {
          return {
            success: false,
            fixedIssues: [],
            remainingIssues: initialIssues,
          };
        }

        const settled = await this.diagnosticChecker.waitForSettle(uri, {
          timeoutMs: FIX_DIAGNOSTIC_WAIT_MS,
          abortSignal,
        });
        if (settled === 'aborted') {
          throw abortError('Diagnostic fix aborted');
        }

        const { issues: remainingIssues } = await this.diagnosticChecker.checkFile(uri, {
          skipCache: true,
        });
        const fixedIssues = computeFixedIssues(initialIssues, remainingIssues);
        const success = isDiagnosticFixSuccess(remainingIssues);

        this._onFixAttemptCompleted.fire({
          filePath: uriString,
          success: remainingIssues.length < initialIssues.length,
          issues: remainingIssues,
        });

        return {
          success,
          fixedIssues,
          remainingIssues,
        };
      }

      return {
        success: false,
        fixedIssues: [],
        remainingIssues: initialIssues,
      };
    } finally {
      this.attempts.end(uriString);
    }
  }

  private async applyFixEdit(
    uri: vscode.Uri,
    document: vscode.TextDocument,
    fixedContent: string,
  ): Promise<boolean> {
    const edit = new vscode.WorkspaceEdit();
    const fullRange = new vscode.Range(
      document.positionAt(0),
      document.positionAt(document.getText().length),
    );
    edit.replace(uri, fullRange, fixedContent);
    const applied = await vscode.workspace.applyEdit(edit);
    if (!applied) {
      return false;
    }
    if (document.isDirty) {
      await document.save();
    }
    this.diagnosticChecker.invalidate(uri);
    return true;
  }

  /**
   * Generate fix suggestions from the AI model
   */
  private async generateFixSuggestions(
    content: string,
    filePath: string,
    issues: DiagnosticFixPromptIssue[],
    selectedModelTitle: string
  ): Promise<{
    fixedContent?: string;
    explanation?: string;
  }> {
    try {
      if (!issues.length) {
        return { fixedContent: content };
      }

      const prompt = buildFixPrompt({ filePath, content, issues });

      const completion = await vscode.commands.executeCommand<string>(
        LLM_COMPLETE_COMMAND,
        {
          prompt,
          title: selectedModelTitle || 'default',
          completionOptions: { maxTokens: 8192 },
        },
      );

      const sanitized = sanitizeLlmFixOutput(completion, content);
      if (sanitized.skipped) {
        if (!completion || typeof completion !== 'string') {
          console.warn('[DiagnosticFixManager] LLM returned empty completion, skipping fix');
        } else {
          console.warn('[DiagnosticFixManager] LLM output too short, likely invalid — skipping');
        }
        return { fixedContent: sanitized.fixedContent };
      }

      return {
        fixedContent: sanitized.fixedContent,
        explanation: `Applied AI-generated fixes for ${issues.length} diagnostic issue(s)`,
      };
    } catch (error) {
      console.error('[DiagnosticFixManager] Error generating fix suggestions:', error);
      return {};
    }
  }

  /**
   * Reset attempt counter for a file
   */
  public resetAttemptCounter(fileUri: string | vscode.Uri): void {
    this.attempts.reset(attemptKey(fileUri));
  }

  /**
   * Check if a file is has reached maximum fix attempts
   */
  public hasReachedMaxAttempts(fileUri: string | vscode.Uri): boolean {
    return this.attempts.hasReachedMax(attemptKey(fileUri));
  }

  /**
   * Get current attempt count for a file
   */
  public getAttemptCount(fileUri: string | vscode.Uri): number {
    return this.attempts.getCount(attemptKey(fileUri));
  }

  /**
   * Dispose resources
   */
  public dispose(): void {
    this.disposables.forEach(d => d.dispose());
    this.disposables = [];
    this._onFixAttemptStarted.dispose();
    this._onFixAttemptCompleted.dispose();
    this.attempts.clear();
    if (DiagnosticFixManager.instance === this) {
      DiagnosticFixManager.instance = undefined;
    }
  }
}
