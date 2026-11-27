import { extractVerifiedFilePath } from 'core/tools/postEditVerification';
import * as vscode from 'vscode';

import { abortError } from './diagnostics';
import { DiagnosticChecker, DiagnosticIssue, DiagnosticSeverity } from './DiagnosticChecker';
import { DiagnosticFixManager } from './DiagnosticFixManager';

/**
 * Configuration for the verification loop.
 */
export interface VerificationConfig {
  /** Maximum number of verify→fix iterations (default: 5) */
  maxIterations: number;

  /** Whether to auto-verify after file edits (default: true) */
  enabled: boolean;

  /** Time in ms to wait for diagnostics to settle after an edit (default: 1500) */
  diagnosticSettleMs: number;

  /** Only fix errors (true) or also warnings (false) (default: true) */
  errorsOnly: boolean;
}

const DEFAULT_VERIFICATION_CONFIG: VerificationConfig = {
  maxIterations: 5,
  enabled: true,
  diagnosticSettleMs: 1500,
  errorsOnly: true,
};

/**
 * Result of a single verification cycle.
 */
export interface VerificationResult {
  /** The file that was verified */
  filePath: string;
  /** Whether the file is now clean (no errors) */
  clean: boolean;
  /** Number of iterations performed */
  iterations: number;
  /** Issues remaining after all iterations */
  remainingIssues: DiagnosticIssue[];
  /** Total issues fixed across all iterations */
  totalFixed: number;
  /** Whether the loop bailed out due to repeated errors */
  bailedOut: boolean;
}

/**
 * LSP diagnose → optional `knox.llmComplete` fix loop.
 *
 * K-082: this is not policy. Core `shouldVerifyTool` / `shouldSkipLspVerify`
 * already decided the file should use diagnostics before
 * `IDE.runPostEditVerification` is called.
 */
export class VerificationService implements vscode.Disposable {
  private static instance: VerificationService;
  private disposables: vscode.Disposable[] = [];
  private config: VerificationConfig;
  private diagnosticChecker: DiagnosticChecker;
  private diagnosticFixManager: DiagnosticFixManager;

  // Track ongoing verifications to prevent reentrancy
  private activeVerifications = new Set<string>();

  // Events
  private _onVerificationStarted = new vscode.EventEmitter<string>();
  public readonly onVerificationStarted = this._onVerificationStarted.event;

  private _onVerificationCompleted = new vscode.EventEmitter<VerificationResult>();
  public readonly onVerificationCompleted = this._onVerificationCompleted.event;

  private _onIterationCompleted = new vscode.EventEmitter<{
    filePath: string;
    iteration: number;
    fixedCount: number;
    remainingCount: number;
  }>();
  public readonly onIterationCompleted = this._onIterationCompleted.event;

  public static getInstance(): VerificationService {
    if (!VerificationService.instance) {
      VerificationService.instance = new VerificationService();
    }
    return VerificationService.instance;
  }

  private constructor() {
    this.config = { ...DEFAULT_VERIFICATION_CONFIG };
    this.diagnosticChecker = DiagnosticChecker.getInstance();
    this.diagnosticFixManager = DiagnosticFixManager.getInstance();
  }

  /**
   * Update the verification configuration.
   */
  public updateConfig(partialConfig: Partial<VerificationConfig>): void {
    this.config = { ...this.config, ...partialConfig };
  }

  /**
   * Adapter on/off. Tool eligibility is Core `shouldVerifyTool`.
   */
  public shouldVerify(_toolName?: string): boolean {
    return this.config.enabled;
  }

  /**
   * Path helper for the adapter. Policy still lives in Core.
   */
  public extractFilePath(toolName: string, toolArgs: any): string | undefined {
    return extractVerifiedFilePath(toolName, toolArgs);
  }

  /**
   * Run the verification loop on a file after an edit.
   *
   * @param filePath - Absolute path or URI string of the edited file
   * @param selectedModelTitle - Model title for LLM-based fixes
   * @returns Verification result
   */
  public async verifyAndFix(
    filePath: string,
    selectedModelTitle: string,
    abortSignal?: AbortSignal,
  ): Promise<VerificationResult> {
    // Prevent reentry for same file
    if (this.activeVerifications.has(filePath)) {
      const earlyResult: VerificationResult = {
        filePath,
        clean: false,
        iterations: 0,
        remainingIssues: [],
        totalFixed: 0,
        bailedOut: false,
      };
      this._onVerificationCompleted.fire(earlyResult);
      return earlyResult;
    }

    this.activeVerifications.add(filePath);
    this._onVerificationStarted.fire(filePath);

    const uri = filePath.startsWith('file://') || filePath.includes('://')
      ? vscode.Uri.parse(filePath)
      : vscode.Uri.file(filePath);

    // Reset with the same URI key `checkAndFixDiagnostics` uses
    this.diagnosticFixManager.resetAttemptCounter(uri);

    let iterations = 0;
    let totalFixed = 0;
    let bailedOut = false;
    let previousErrorSignatures = new Set<string>();
    let result: VerificationResult | undefined;

    try {
      // One settle after the originating edit. Later iterations rely on the
      // fix manager's post-write settle instead of stacking more sleeps.
      await this.settle(uri, abortSignal);

      while (iterations < this.config.maxIterations) {
        if (abortSignal?.aborted) {
          throw abortError('Verification aborted');
        }

        const { issues } = await this.diagnosticChecker.checkFile(uri, {
          skipCache: true,
        });

        // Filter by severity if configured
        const relevantIssues = this.config.errorsOnly
          ? issues.filter((i) => i.severity === DiagnosticSeverity.ERROR)
          : issues;

        // Clean — we're done
        if (relevantIssues.length === 0) {
          result = {
            filePath,
            clean: true,
            iterations,
            remainingIssues: [],
            totalFixed,
            bailedOut: false,
          };
          return result;
        }

        // Loop detection: if exact same errors appear again, bail out
        const currentSignatures = new Set(
          relevantIssues.map((i) => `${i.line}:${i.message}`),
        );
        const allSame =
          currentSignatures.size === previousErrorSignatures.size &&
          [...currentSignatures].every((s) => previousErrorSignatures.has(s));

        if (iterations > 0 && allSame) {
          console.warn(
            `[VerificationService] Same errors detected after iteration ${iterations}, bailing out`,
          );
          bailedOut = true;
          result = {
            filePath,
            clean: false,
            iterations,
            remainingIssues: relevantIssues,
            totalFixed,
            bailedOut: true,
          };
          return result;
        }

        previousErrorSignatures = currentSignatures;
        iterations++;

        console.log(
          `[VerificationService] Iteration ${iterations}: ${relevantIssues.length} issue(s) in ${filePath}`,
        );

        // Attempt fix via DiagnosticFixManager (which now calls the LLM)
        const fixResult = await this.diagnosticFixManager.checkAndFixDiagnostics(
          uri,
          selectedModelTitle,
          abortSignal,
        );

        totalFixed += fixResult.fixedIssues.length;

        this._onIterationCompleted.fire({
          filePath,
          iteration: iterations,
          fixedCount: fixResult.fixedIssues.length,
          remainingCount: fixResult.remainingIssues.length,
        });

        if (fixResult.success) {
          const finalRelevant = this.config.errorsOnly
            ? fixResult.remainingIssues.filter((i) => i.severity === DiagnosticSeverity.ERROR)
            : fixResult.remainingIssues;

          result = {
            filePath,
            clean: finalRelevant.length === 0,
            iterations,
            remainingIssues: finalRelevant,
            totalFixed,
            bailedOut: false,
          };
          return result;
        }

        this.diagnosticFixManager.resetAttemptCounter(uri);
      }

      const { issues: finalIssues } = await this.diagnosticChecker.checkFile(uri, {
        skipCache: true,
      });
      const finalRelevant = this.config.errorsOnly
        ? finalIssues.filter((i) => i.severity === DiagnosticSeverity.ERROR)
        : finalIssues;

      result = {
        filePath,
        clean: finalRelevant.length === 0,
        iterations,
        remainingIssues: finalRelevant,
        totalFixed,
        bailedOut: false,
      };
      return result;
    } finally {
      this.activeVerifications.delete(filePath);
      if (result) {
        this._onVerificationCompleted.fire(result);
      }
    }
  }

  private async settle(uri: vscode.Uri, abortSignal?: AbortSignal): Promise<void> {
    const reason = await this.diagnosticChecker.waitForSettle(uri, {
      timeoutMs: this.config.diagnosticSettleMs,
      abortSignal,
    });
    if (reason === 'aborted') {
      throw abortError('Verification aborted');
    }
  }

  public dispose(): void {
    this.disposables.forEach((d) => d.dispose());
    this.disposables = [];
    this._onVerificationStarted.dispose();
    this._onVerificationCompleted.dispose();
    this._onIterationCompleted.dispose();
    this.activeVerifications.clear();
  }
}
