/*---------------------------------------------------------------------------------------------
 *  Copyright (c) Microsoft Corporation. All rights reserved.
 *  Licensed under the MIT License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import { CancellationToken } from '../../../base/common/cancellation.js';
import { IDisposable } from '../../../base/common/lifecycle.js';
import { IObservable } from '../../../base/common/observable.js';
import { GitHubAccountHandle, GitHubRequestErrorKind } from './githubTypes.js';

export interface PullRequestRef extends GitHubAccountHandle {
	readonly owner: string;
	readonly repo: string;
	readonly number: number;
}

export type PullRequestPriority = 'background' | 'visible' | 'interactive';

export type PullRequestFragment =
	| 'core'
	| 'topLevelComments'
	| 'submittedReviews'
	| 'inlineComments'
	| 'reviewThreads'
	| 'checks'
	| 'mergeability'
	| 'participants';

export interface PullRequestConversationInterests {
	readonly topLevelComments?: boolean;
	readonly submittedReviews?: boolean;
	readonly inlineComments?: boolean;
	readonly reviewThreads?: boolean;
	readonly includeBodies?: boolean;
}

export interface PullRequestChecksInterests {
	readonly required?: boolean;
	readonly includeOptional?: boolean;
}

export interface PullRequestInterests {
	readonly core?: true;
	readonly conversation?: PullRequestConversationInterests;
	readonly checks?: PullRequestChecksInterests;
	readonly mergeability?: true;
	readonly participants?: true;
}

export interface PullRequestSubscriptionOptions extends PullRequestInterests {
	readonly priority: PullRequestPriority;
}

export interface GitHubFragmentError {
	readonly message: string;
	readonly kind: GitHubRequestErrorKind;
	readonly statusCode?: number;
}

export interface FragmentState<T> {
	readonly value?: T;
	readonly status: 'missing' | 'loading' | 'ready' | 'stale' | 'error';
	readonly complete: boolean;
	readonly observedAt?: string;
	readonly attemptedAt?: string;
	readonly headSha?: string;
	readonly error?: GitHubFragmentError;
}

export interface GitHubActor {
	readonly id?: string;
	readonly login: string;
	readonly association?: string;
}

export interface PullRequestCore {
	readonly id?: string;
	readonly repositoryId?: string;
	readonly repositoryNameWithOwner: string;
	readonly number: number;
	readonly title: string;
	readonly body?: string;
	readonly url: string;
	readonly state: 'open' | 'closed' | 'merged';
	readonly draft: boolean;
	readonly headSha: string;
	readonly headRef: string;
	readonly headRepositoryNameWithOwner?: string;
	readonly maintainerCanModify?: boolean;
	readonly baseSha: string;
	readonly baseRef: string;
	readonly author?: GitHubActor;
	readonly createdAt?: string;
	readonly updatedAt?: string;
	readonly closedAt?: string;
	readonly mergedAt?: string;
}

export interface PullRequestComment {
	readonly id: string;
	readonly nodeId?: string;
	readonly author?: GitHubActor;
	readonly body?: string;
	readonly url?: string;
	readonly createdAt?: string;
	readonly updatedAt?: string;
}

export interface PullRequestReview {
	readonly id: string;
	readonly nodeId?: string;
	readonly author?: GitHubActor;
	readonly state: string;
	readonly body?: string;
	readonly commitId?: string;
	readonly submittedAt?: string;
}

export interface PullRequestInlineComment extends PullRequestComment {
	readonly reviewId?: string;
	readonly replyToId?: string;
	readonly path?: string;
	readonly line?: number;
	readonly originalLine?: number;
	readonly side?: string;
	readonly commitId?: string;
	readonly originalCommitId?: string;
}

export interface PullRequestReviewThread {
	readonly id: string;
	readonly isResolved: boolean;
	readonly isOutdated?: boolean;
	readonly path?: string;
	readonly diffSide?: string;
	readonly line?: number;
	readonly originalLine?: number;
	readonly comments: readonly PullRequestInlineComment[];
}

export type PullRequestCheckType = 'checkRun' | 'statusContext';

export interface PullRequestCheck {
	readonly id: string;
	readonly type: PullRequestCheckType;
	readonly name: string;
	readonly status?: string;
	readonly conclusion?: string;
	readonly required?: boolean;
	readonly detailsUrl?: string;
	readonly workflowName?: string;
}

export interface PullRequestCheckSuite {
	readonly id: string;
	readonly name: string;
	readonly status?: string;
	readonly conclusion?: string;
	readonly checkRunsReported: boolean;
}

export interface PullRequestChecks {
	readonly headSha: string;
	readonly checks: readonly PullRequestCheck[];
	readonly requirednessComplete: boolean;
	readonly expectedSuites: readonly PullRequestCheckSuite[];
	readonly expectedSuitesComplete: boolean;
}

/** GitHub's `MergeQueueEntryState`. */
export type PullRequestMergeQueueEntryState = 'QUEUED' | 'AWAITING_CHECKS' | 'MERGEABLE' | 'UNMERGEABLE' | 'LOCKED';

/** Why and how a pull request last left its merge queue without merging, while nothing was pushed to it since. */
export interface PullRequestMergeQueueRemoval {
	/** The node ID of GitHub's `RemovedFromMergeQueueEvent`, which identifies this removal. */
	readonly id: string;
	/** GitHub's reason, such as `failed_checks`, `merge_conflict` or `manual`. */
	readonly reason: string;
	readonly removedAt: string;
	/** The login of the person or app that removed it, when it was removed by hand. */
	readonly removedBy?: string;
	/** The commit the merge queue tested the pull request in, combined with the base branch and the pull requests ahead of it. */
	readonly mergeGroupSha?: string;
	/**
	 * The checks that failed on {@link mergeGroupSha} when it was removed because checks failed. Some run only in the merge
	 * queue, so they are not among the pull request's own checks. `undefined` when they were not or could not be read.
	 */
	readonly failedChecks?: readonly PullRequestCheck[];
}

export interface PullRequestMergeability {
	readonly headSha: string;
	readonly baseSha: string;
	readonly mergeable: 'MERGEABLE' | 'CONFLICTING' | 'UNKNOWN';
	readonly mergeStateStatus?: string;
	readonly reviewDecision?: string;
	readonly viewerCanUpdate: boolean;
	readonly viewerCanMerge: boolean;
	readonly viewerCanEnableAutoMerge: boolean;
	readonly allowedMergeMethods: readonly ('MERGE' | 'SQUASH' | 'REBASE')[];
	readonly autoMergeEnabled: boolean;
	readonly mergeQueueEntryId?: string;
	/** The state of the pull request's merge queue entry, when it is queued and the host reports it. */
	readonly mergeQueueEntryState?: PullRequestMergeQueueEntryState;
	/** The 1-based position of the pull request's entry in its merge queue. */
	readonly mergeQueuePosition?: number;
	/** GitHub's estimate, in seconds, of how long the queued pull request takes to merge. */
	readonly mergeQueueEstimatedTimeToMerge?: number;
	/** The pull request's last removal from its merge queue, when it is not queued and its head has not changed since. */
	readonly mergeQueueRemoval?: PullRequestMergeQueueRemoval;
	readonly mergeQueueRequired: boolean;
	readonly queueRequirementKnown: boolean;
}

export interface PullRequestParticipant extends GitHubActor {
	readonly roles: readonly ('author' | 'commenter' | 'reviewer')[];
}

export interface PullRequestParticipants {
	readonly participants: readonly PullRequestParticipant[];
}

export interface PullRequestSnapshot {
	readonly ref: PullRequestRef;
	readonly generation: number;
	readonly headGeneration: number;
	readonly core: FragmentState<PullRequestCore>;
	readonly topLevelComments: FragmentState<readonly PullRequestComment[]>;
	readonly submittedReviews: FragmentState<readonly PullRequestReview[]>;
	readonly inlineComments: FragmentState<readonly PullRequestInlineComment[]>;
	readonly reviewThreads: FragmentState<readonly PullRequestReviewThread[]>;
	readonly checks: FragmentState<PullRequestChecks>;
	readonly mergeability: FragmentState<PullRequestMergeability>;
	readonly participants: FragmentState<PullRequestParticipants>;
}

export interface PullRequestResource {
	readonly ref: PullRequestRef;
	readonly snapshot: IObservable<PullRequestSnapshot>;
}

export interface PullRequestRefreshOptions {
	readonly authoritative?: boolean;
}

export interface PullRequestSubscription extends IDisposable {
	readonly resource: PullRequestResource;
	update(options: PullRequestSubscriptionOptions): void;
	refresh(fragment?: PullRequestFragment, token?: CancellationToken, options?: PullRequestRefreshOptions): Promise<void>;
}
