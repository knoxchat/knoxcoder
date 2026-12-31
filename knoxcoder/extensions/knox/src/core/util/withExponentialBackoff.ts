import { t } from "../i18n/index.js";

export interface APIError extends Error {
  response?: Response;
}

export const RETRY_AFTER_HEADER = "Retry-After";

/** Inner HTTP retries. Keep this low: streamRetry is the outer loop. */
export const FETCH_MAX_TRIES = 2;

function jitteredDelaySeconds(
  baseSeconds: number,
  rng: () => number = Math.random,
): number {
  return baseSeconds * (0.5 + rng());
}

const withExponentialBackoff = async <T>(
  apiCall: () => Promise<T>,
  maxTries = FETCH_MAX_TRIES,
  initialDelaySeconds = 1,
  rng: () => number = Math.random,
) => {
  for (let attempt = 0; attempt < maxTries; attempt++) {
    try {
      const result = await apiCall();
      return result;
    } catch (error: any) {
      if ((error as APIError).response?.status === 429) {
        const retryAfter = (error as APIError).response?.headers.get(
          RETRY_AFTER_HEADER,
        );
        const delay = retryAfter
          ? parseInt(retryAfter, 10)
          : jitteredDelaySeconds(
              initialDelaySeconds * 2 ** attempt,
              rng,
            );
        console.log(
          `Hit rate limit. Retrying in ${delay} seconds (attempt ${
            attempt + 1
          })`,
        );
        await new Promise((resolve) => setTimeout(resolve, delay * 1000));
      } else {
        throw error; // Re-throw other errors
      }
    }
  }
  throw new Error(t("failedToMakeApiCall", { tries: String(maxTries) }));
};

export { withExponentialBackoff };
