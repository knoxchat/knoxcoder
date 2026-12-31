/**
 * Land stage: the Release seat puts an approved, tested change on the
 * user's working tree. Code only; no model call.
 *
 * ORG-029 landed directly under a mutex; ORG-061 replaced that with the
 * merge queue (`../mergeQueue.ts`): ordered, rebased with a 3-way merge,
 * verified on an integration tree before the user's tree is touched, then
 * landed under a checkpoint.
 *
 * Contract I-5: only this code moves a ticket into `landing` / `landed`
 * (org tools refuse both), and only a Release seat may.
 */

export { runMergeQueueStage as runLandStage, type LandStageResult } from "../mergeQueue";
