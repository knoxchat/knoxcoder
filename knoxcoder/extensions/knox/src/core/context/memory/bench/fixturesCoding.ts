/**
 * Coding-shaped fixtures for the memory benchmark (docs/mem-impl.md, FIX-43).
 *
 * `fixtures.ts` and `fixturesRealWorld.ts` ask tidy questions about project
 * conventions. A coding agent is asked differently: by an identifier, a file
 * path, an error string pasted from a terminal, "how did we fix X last time",
 * or a request whose only shared words with unrelated notes are verbs like
 * "use", "add", "run" and "fix". These cases are what the first two sets
 * could not see:
 *
 *   id      the query names a camelCase / snake_case / dotted identifier
 *   path    the query names a file path
 *   error   the query pastes an error message or a stack frame
 *   fix     "how did we fix …" for an earlier bug
 *   part    the query uses one word of a compound identifier
 *   noise   a coding request that shares only generic words with the store
 *   none    nothing in the store is about this
 *
 * Hand-written, not captured from user data.
 */
import type { BenchMemory, BenchQuery } from "./fixtures";

export const CODING_MEMORIES: BenchMemory[] = [
  { key: "cd-retry-backoff", category: "fact", title: "fetchWithRetry backs off exponentially", content: "fetchWithRetry in src/net/http.ts retries 3 times with 200ms, 400ms and 800ms delays and only on 502, 503 and 504.", keywords: "fetchWithRetry, retry, backoff, http", importance: 0.6 },
  { key: "cd-econnreset", category: "fact", title: "ECONNRESET on upload was the proxy idle timeout", content: "Uploads failed with `Error: read ECONNRESET` after 60 seconds. The nginx proxy_read_timeout was 60s. Fixed by raising it to 300s in deploy/nginx/upload.conf.", keywords: "ECONNRESET, upload, nginx, proxy_read_timeout, timeout", importance: 0.7 },
  { key: "cd-null-ledger", category: "fact", title: "TypeError in LedgerService.postEntry came from a missing account", content: "`TypeError: Cannot read properties of undefined (reading 'currency')` at LedgerService.postEntry: accounts created before the 2024 import have no currency. Fixed with a backfill and a guard that throws AccountNotConfiguredError.", keywords: "LedgerService, postEntry, TypeError, currency, AccountNotConfiguredError", importance: 0.75 },
  { key: "cd-migration-lock", category: "fact", title: "Migration 0042 deadlocked on the orders table", content: "0042_add_order_index.sql took an ACCESS EXCLUSIVE lock and blocked checkout. Re-run as CREATE INDEX CONCURRENTLY outside a transaction.", keywords: "migration, 0042, deadlock, orders, index, concurrently", importance: 0.7 },
  { key: "cd-parse-config", category: "fact", title: "parse_config_file ignores unknown keys", content: "parse_config_file in tools/cfg/loader.py drops unknown keys silently. Pass strict=True to make it raise ConfigKeyError.", keywords: "parse_config_file, config, strict, ConfigKeyError, loader", importance: 0.55 },
  { key: "cd-auth-middleware", category: "decision", title: "requireScope runs in the gateway, not in handlers", content: "The requireScope middleware in gateway/src/auth/requireScope.ts checks token scopes. Handlers must not check scopes again.", keywords: "requireScope, middleware, gateway, scope, auth", importance: 0.8 },
  { key: "cd-flaky-clock", category: "fact", title: "invoiceDueDate test was flaky around midnight UTC", content: "invoiceDueDate.test.ts failed between 23:00 and 01:00 UTC because it used new Date(). Fixed by injecting a Clock and freezing it with useFakeTimers.", keywords: "invoiceDueDate, flaky, test, clock, useFakeTimers, utc", importance: 0.6 },
  { key: "cd-oom-export", category: "fact", title: "Report export ran out of memory on large tenants", content: "exportReport loaded every row into memory and the worker was killed with exit code 137. Rewritten to stream with a cursor in batches of 5000.", keywords: "exportReport, oom, memory, 137, stream, cursor", importance: 0.65 },
  { key: "cd-cors", category: "fact", title: "CORS preflight failed for the admin origin", content: "Browser showed `blocked by CORS policy: No 'Access-Control-Allow-Origin' header`. The admin origin was missing from ALLOWED_ORIGINS in config/cors.ts.", keywords: "cors, preflight, origin, ALLOWED_ORIGINS, admin", importance: 0.6 },
  { key: "cd-build-cache", category: "fact", title: "Stale turbo cache broke the docs build", content: "The docs build used stale output after a tsconfig change. Clear with `turbo run build --force` and add tsconfig.base.json to globalDependencies in turbo.json.", keywords: "turbo, cache, build, docs, tsconfig, globalDependencies", importance: 0.5 },
  { key: "cd-rate-limiter", category: "decision", title: "RateLimiter uses a sliding window in Redis", content: "RateLimiter in packages/limits/src/RateLimiter.ts uses a sorted set per key with a 60 second sliding window. The fixed window version double counted at the boundary.", keywords: "RateLimiter, sliding, window, redis, limits", importance: 0.7 },
  { key: "cd-webhook-sig", category: "fact", title: "Webhook signature check needs the raw body", content: "verifyWebhookSignature failed with `signature mismatch` because express.json() had already parsed the body. Mount express.raw() on /webhooks before the JSON parser.", keywords: "verifyWebhookSignature, webhook, signature, raw, body, express", importance: 0.7 },
  { key: "cd-tz-cron", category: "fact", title: "Nightly cron ran twice on the DST change", content: "The nightly-rollup cron is scheduled in Europe/Berlin and ran twice when clocks went back. Scheduled in UTC now, with an idempotency key per date.", keywords: "cron, nightly-rollup, dst, utc, idempotency", importance: 0.55 },
  { key: "cd-pkg-manager", category: "preference", title: "pnpm only in this repository", content: "Install with pnpm. A package-lock.json in a pull request is a mistake and must be removed.", keywords: "pnpm, install, package-lock, dependencies", importance: 0.8 },
  { key: "cd-test-cmd", category: "fact", title: "Backend tests need the test database", content: "Run backend tests with `make test-db-up && pnpm --filter api test`. Without TEST_DATABASE_URL the integration suites skip silently.", keywords: "test, backend, TEST_DATABASE_URL, make, integration", importance: 0.75 },
  { key: "cd-old-orm", category: "decision", title: "Knex query builder for reports (superseded)", content: "Old decision: report queries used Knex. Replaced by Drizzle in the reporting package.", keywords: "knex, reports, query builder, legacy", importance: 0.3 },
  { key: "cd-new-orm", category: "decision", title: "Drizzle is the query layer for reports", content: "The reporting package uses Drizzle with typed schemas in packages/reporting/src/schema.ts. No Knex in new code.", keywords: "drizzle, reports, schema, query, reporting", importance: 0.85 },
  { key: "cd-feature-flag", category: "fact", title: "checkout.v2 flag gates the new payment sheet", content: "The new payment sheet renders only when isEnabled('checkout.v2') is true. The flag is off in production until the PSP certification is done.", keywords: "checkout.v2, flag, isEnabled, payment, sheet", importance: 0.6 },
  { key: "cd-grpc-deadline", category: "fact", title: "DEADLINE_EXCEEDED from inventory was a missing index", content: "inventory.Reserve returned `rpc error: code = DeadlineExceeded` under load. The reservations table had no index on sku_id.", keywords: "DeadlineExceeded, inventory, Reserve, grpc, index, sku_id", importance: 0.65 },
  { key: "cd-lint-rule", category: "preference", title: "No default exports in packages", content: "The import/no-default-export rule is an error under packages/. Pages under apps/web/pages are exempt.", keywords: "eslint, no-default-export, exports, lint, packages", importance: 0.5 },
  { key: "cd-s3-perm", category: "fact", title: "AccessDenied on the exports bucket", content: "PutObject returned `AccessDenied` because the worker role lacked s3:PutObjectAcl. Added to infra/iam/worker.tf.", keywords: "AccessDenied, s3, PutObject, PutObjectAcl, iam, worker", importance: 0.6 },
  { key: "cd-snapshot", category: "preference", title: "Do not update snapshots blindly", content: "Run tests with --ci so snapshots are never written on CI. Review every snapshot diff in the pull request.", keywords: "snapshot, test, ci, jest, review", importance: 0.5 },
  { key: "cd-env-loader", category: "fact", title: "loadEnv reads .env.local before .env", content: "loadEnv in packages/config/src/loadEnv.ts gives .env.local precedence and throws MissingEnvError for a required key.", keywords: "loadEnv, env, MissingEnvError, config, precedence", importance: 0.55 },
  { key: "cd-docker-arm", category: "fact", title: "Image build fails on arm64 without platform", content: "`exec format error` on Apple Silicon: the base image is amd64 only. Build with docker buildx build --platform linux/amd64.", keywords: "docker, arm64, exec format error, buildx, platform", importance: 0.5 },
];

export const CODING_QUERIES: BenchQuery[] = [
  // id: the query names the identifier.
  { id: "cd-q-id-retry", message: "what delays does `fetchWithRetry` use and for which status codes", expected: ["cd-retry-backoff"] },
  { id: "cd-q-id-snake", message: "parse_config_file is silently dropping my option, why", expected: ["cd-parse-config"] },
  { id: "cd-q-id-class", message: "should I check scopes in the handler or does requireScope cover it", expected: ["cd-auth-middleware"] },
  { id: "cd-q-id-dotted", message: "is checkout.v2 enabled in production", expected: ["cd-feature-flag"] },
  // path: the query names a file.
  { id: "cd-q-path-nginx", message: "what did we change in deploy/nginx/upload.conf", expected: ["cd-econnreset"] },
  { id: "cd-q-path-limiter", message: "explain packages/limits/src/RateLimiter.ts", expected: ["cd-rate-limiter"] },
  // error: pasted from a terminal.
  { id: "cd-q-err-typeerror", message: "TypeError: Cannot read properties of undefined (reading 'currency')\n    at LedgerService.postEntry (ledger.ts:88:21)", expected: ["cd-null-ledger"] },
  { id: "cd-q-err-econnreset", message: "upload dies with Error: read ECONNRESET after about a minute", expected: ["cd-econnreset"] },
  { id: "cd-q-err-grpc", message: "seeing rpc error: code = DeadlineExceeded from inventory again", expected: ["cd-grpc-deadline"] },
  { id: "cd-q-err-137", message: "the export worker exits with code 137", expected: ["cd-oom-export"] },
  { id: "cd-q-err-cors", message: "blocked by CORS policy: No 'Access-Control-Allow-Origin' header is present", expected: ["cd-cors"] },
  { id: "cd-q-err-exec", message: "docker build says exec format error on my mac", expected: ["cd-docker-arm"] },
  // fix: how did we fix it.
  { id: "cd-q-fix-webhook", message: "how did we fix the webhook signature mismatch", expected: ["cd-webhook-sig"] },
  { id: "cd-q-fix-flaky", message: "how did we fix the flaky invoice due date test", expected: ["cd-flaky-clock"] },
  { id: "cd-q-fix-migration", message: "what went wrong with migration 0042 and how do we rerun it", expected: ["cd-migration-lock"] },
  // part: one word of a compound identifier.
  { id: "cd-q-part-limiter", message: "how does the rate limiter count requests at the window boundary", expected: ["cd-rate-limiter"] },
  { id: "cd-q-part-env", message: "which env file wins when both exist", expected: ["cd-env-loader"] },
  // current value of a changed decision.
  { id: "cd-q-orm", message: "which query layer do report queries use now", expected: ["cd-new-orm"] },
  // noise: coding requests that share only generic words with the store.
  { id: "cd-q-noise-1", message: "add a new field to the user profile form and run the build", expected: [] },
  { id: "cd-q-noise-2", message: "use a map instead of the nested loop to fix the slow sort", expected: [] },
  { id: "cd-q-noise-3", message: "rename the variable and update the test for the string helper", expected: [] },
  { id: "cd-q-noise-4", message: "write a function that returns the error message for a missing argument", expected: [] },
  // none: nothing to do with the store.
  { id: "cd-q-none-1", message: "explain the difference between a mutex and a semaphore", expected: [] },
  { id: "cd-q-none-2", message: "what is the time complexity of quicksort", expected: [] },
];
