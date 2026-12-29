/**
 * Background vocabulary (docs/mem-impl.md, NEW-22 "shipped priors", first part).
 *
 * How rare a word is tells how much sharing it means. A store learns that
 * from its own counts only once it is large: among twenty memories "commit"
 * and "quokka" both appear once and look equally rare. This list is the
 * prior the counts cannot give: words that are common across software work
 * in general, so that one of them alone is weak evidence that a memory is
 * about the question.
 *
 * It is not a stop list. These words are searched, ranked and counted like
 * any other; the list is consulted only by the lone-word rule in
 * `coverage.ts`. Words that say what to do rather than what about are in
 * `GENERIC_TERMS` there and are not repeated here.
 */
export const COMMON_SOFTWARE_TERMS: ReadonlySet<string> = new Set([
  // version control
  "git", "commit", "commits", "branch", "branches", "merge", "rebase", "push", "pull", "clone", "repo",
  "repository", "changes", "diff", "patch", "tag", "release", "releases", "version", "versions", "history",
  // web and network
  "http", "https", "url", "api", "request", "requests", "response", "responses", "status", "header", "headers",
  "endpoint", "endpoints", "server", "servers", "client", "clients", "port", "host", "network", "socket",
  "route", "routes", "handler", "handlers", "page", "pages", "browser", "cookie", "session", "sessions", "token",
  // data
  "data", "database", "table", "tables", "row", "rows", "column", "columns", "query", "queries", "schema",
  "record", "records", "field", "fields", "key", "keys", "cache", "store", "storage", "queue", "event", "events",
  "object", "objects", "array", "map", "type", "types", "format", "id",
  // running and shipping
  "command", "commands", "script", "scripts", "shell", "terminal", "process", "service", "services", "job", "jobs",
  "task", "tasks", "deploy", "deployment", "install", "setup", "config", "configuration", "settings", "option",
  "options", "flag", "flags", "environment", "env", "production", "staging", "local", "dev", "log", "logs",
  "output", "input", "result", "results", "time", "timeout", "start", "stop", "step", "steps",
  // code and project
  "project", "projects", "module", "modules", "package", "library", "libraries", "dependency",
  "dependencies", "import", "imports", "export", "exports", "component", "components", "interface", "api",
  "parameter", "parameters", "argument", "arguments", "path", "paths", "folder", "directory", "document",
  "docs", "comment", "comments", "style", "rule", "rules", "convention", "pattern", "example", "default",
  // people and access
  "user", "users", "account", "login", "password", "permission", "permissions", "role", "roles", "admin", "auth",
  // general
  "way", "case", "state", "point", "part", "kind", "level", "mode", "source", "target", "current", "next",
  "previous", "different", "same", "other", "long", "short", "big", "small", "full", "empty", "open", "close",
  "keep", "tree", "mean", "means", "exactly", "exact", "best", "right", "good", "bad",
]);
