// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! From a call of the model to its result (`core/tools/callTool.ts`, `middleware.ts`), in this order:
//!
//! 1. The name; the arguments: repaired, with the names and types of the schema ([`crate::args`]).
//! 2. `PreToolUse` hooks, which may refuse the call or change its arguments.
//! 3. Required arguments and types.
//! 4. The policy, with what a Department seat may do. It sees the arguments that the tool gets.
//! 5. The circuit breaker, then the locks of the files to write.
//! 6. The tool, with a time limit; again when it failed for a passing reason and has changed nothing.
//! 7. Secrets out of the result, then `PostToolUse` hooks.

pub mod breaker;
mod http;
pub(crate) mod locks;

use crate::args::{self, Parsed};
use crate::context::ToolContext;
use crate::registry;
use crate::tool::{Args, BuiltinTool, Effect};
use knox_config::hooks::{HookEvent, HookInput};
use knox_config::permissions::turn_writes;
use knox_config::policy::{self, Narrowing, PolicyInput, paths};
use knox_config::tool_names;
use knox_types::{ContextItem, Tool, ToolCallError, ToolCallErrorCode};
use knox_util::log::Logger;
use knox_util::{js, redact};
use serde_json::Value;
use std::pin::pin;
use std::time::Duration;
use tokio::time::{Instant, sleep, timeout};

const LOG: Logger = Logger("ToolCall");
const MAX_RETRY_DELAY: Duration = Duration::from_secs(10);
/// An edit that is stopped may be between two files: it gets this long to finish or to undo.
const EDIT_GRACE: Duration = Duration::from_secs(2);
const MAX_HOOK_RESULT: usize = 20_000;

/// Runs one call of `tool`, a built-in one or one of the config. `raw` is what the model sent: an object or its text.
pub async fn call_tool(tool: &Tool, raw: &Value, cx: &ToolContext) -> Result<Vec<ContextItem>, ToolCallError> {
    // The policy, the hooks and the locks know tools by one name each.
    let given = tool.uri.as_deref().unwrap_or(&tool.function.name);
    let resolved = if tool.uri.is_some() { given.into() } else { tool_names::resolve(given) };
    let name = if resolved.is_empty() { given } else { &*resolved };
    let builtin = if tool.uri.is_some() { None } else { registry::find(name) };
    let schema = tool.function.parameters.clone().filter(|schema| schema.is_object()).or_else(|| builtin.map(|builtin| builtin.spec().parameters));
    let call = Call { name, builtin, schema };
    let started = Instant::now();
    LOG.debug(format_args!("{name}: started"));
    let result = call.run(raw, cx).await;
    let ms = started.elapsed().as_millis();
    match &result {
        Ok(items) => LOG.debug(format_args!("{name}: done in {ms} ms, {} items", items.len())),
        Err(error) => LOG.error(format_args!("{name}: failed after {ms} ms, {} ({:?}): {}", error.code, error.category(), error.message)),
    }
    result
}

/// A call of a built-in tool by a tool, checked like one of the model.
pub async fn call_builtin(name: &str, args: &Value, cx: &ToolContext) -> Result<Vec<ContextItem>, ToolCallError> {
    let tool = registry::find(name).ok_or_else(|| ToolCallError::new(ToolCallErrorCode::ToolNotFound, name, tool_names::unknown_tool_error(name)))?;
    call_tool(&tool.definition(), args, cx).await
}

struct Call<'a> {
    name: &'a str,
    builtin: Option<&'static dyn BuiltinTool>,
    schema: Option<Value>,
}

impl Call<'_> {
    fn effect(&self) -> Effect {
        self.builtin.map_or(Effect::None, |tool| tool.effect())
    }

    fn cancelled(&self) -> ToolCallError {
        ToolCallError::cancelled(self.name, format!("Tool \"{}\" cancelled", self.name))
    }

    async fn run(&self, raw: &Value, cx: &ToolContext) -> Result<Vec<ContextItem>, ToolCallError> {
        let Parsed { args, repaired } = args::parse(raw, self.name)?;
        let args = args::normalize(self.builtin, args, &cx.options);
        let args = match &self.schema {
            Some(schema) => args::schema::coerce(args, Some(schema)),
            None => args,
        };
        let args = self.pre_hooks(args, cx).await?;
        self.validate(&args, repaired)?;
        let dirs = match &cx.options.workspace_dirs {
            Some(dirs) => dirs.clone(),
            // Without them the policy could not tell what is outside.
            None => cx.ide.workspace_dirs().await.map_err(|error| ToolCallError::from_error(&error, self.name))?,
        };
        let mut known_outside = self.check_policy(&args, &dirs, cx)?;
        let breakers = Some(&cx.services.breakers).filter(|_| cx.options.circuit_breaker);
        if let Some(breakers) = breakers {
            breakers.check(self.name)?;
        }

        let written = self.builtin.filter(|tool| tool.effect().edits()).map(|tool| tool.written_paths(&args)).unwrap_or_default();
        let held = tokio::select! {
            held = locks::acquire(&written, &dirs, &cx.held_locks) => held,
            () = cx.cancel.cancelled() => return Err(self.cancelled()),
        };
        known_outside.extend_from_slice(&cx.known_outside);
        let inner = ToolContext { known_outside: known_outside.into(), held_locks: held.keys.as_slice().into(), ..cx.clone() };
        let result = self.with_retries(&args, &inner).await;
        drop(held);

        if let Some(breakers) = breakers {
            match &result {
                Ok(_) => breakers.succeeded(self.name),
                Err(error) if !error.code.is_input_error() => breakers.failed(self.name),
                Err(_) => {}
            }
        }
        let mut items = result?;
        // K-006: secrets never reach the transcript, memory, checkpoints or logs.
        redact::redact_context_items(&mut items);
        self.post_hooks(args, &mut items, cx).await;
        Ok(items)
    }

    async fn pre_hooks(&self, args: Args, cx: &ToolContext) -> Result<Args, ToolCallError> {
        let Some(hooks) = cx.options.hooks.as_ref().filter(|hooks| hooks.has(HookEvent::PreToolUse)) else { return Ok(args) };
        let input = HookInput { tool_name: Some(self.name.into()), args: Some(Value::Object(args.clone())), ..HookInput::default() };
        let outcome = hooks.run(HookEvent::PreToolUse, input).await;
        let Some(denied) = outcome.denied else { return Ok(outcome.args.unwrap_or(args)) };
        let reason = if denied.reason == "Blocked by hook" {
            "The hook gave no reason (it exited 2 without writing to stderr). Edit or remove it in .knoxcoder/hooks.json or the config.yaml `hooks:` block."
                .to_string()
        } else {
            format!("Reason: {}", denied.reason)
        };
        let message = format!(
            "Denied by a PreToolUse hook before \"{}\" ran (the tool itself was not executed). Hook command: `{}`. {reason}",
            self.name, denied.command
        );
        Err(ToolCallError::new(ToolCallErrorCode::PermissionDenied, self.name, message))
    }

    fn validate(&self, args: &Args, repaired: bool) -> Result<(), ToolCallError> {
        args::require(self.name, args, self.schema.as_ref()).map_err(|error| if repaired { args::cut_off_error(self.name, &error) } else { error })?;
        match &self.schema {
            Some(schema) if !self.builtin.is_some_and(|tool| tool.accepts_loose_types()) => args::schema::validate(self.name, args, Some(schema)),
            _ => Ok(()),
        }
    }

    /// Asking is the part of the agent loop; here a denial is final. The paths that lead out of the workspace and that nothing forbids.
    fn check_policy(&self, args: &Args, dirs: &[String], cx: &ToolContext) -> Result<Vec<String>, ToolCallError> {
        let args = Value::Object(args.clone());
        policy::assert_allowed(&PolicyInput {
            tool_name: self.name,
            args: Some(&args),
            policy: cx.options.policy.as_ref(),
            workspace_dirs: dirs,
            recent_writes: &turn_writes::recent(cx.soul.session_id.as_deref()),
            narrowing: cx.options.narrowing.as_deref().map(|narrowing| narrowing as Narrowing),
            ..PolicyInput::default()
        })?;
        let home = paths::home_dir();
        let named = policy::policy_targets(self.name, Some(&args)).paths;
        Ok(named.iter().filter(|path| paths::is_outside_workspace(path, dirs, &home)).map(|path| locks::key(path, dirs)).collect())
    }

    async fn with_retries(&self, args: &Args, cx: &ToolContext) -> Result<Vec<ContextItem>, ToolCallError> {
        let limit = cx.options.has_time_limit.then(|| self.builtin.and_then(|tool| tool.timeout(args)).unwrap_or(cx.options.timeout));
        let mut attempt = 0;
        loop {
            if cx.cancel.is_cancelled() {
                return Err(self.cancelled());
            }
            let error = match self.attempt(args.clone(), cx, limit).await {
                Ok(items) => return Ok(items),
                Err(error) => error,
            };
            let may_repeat = error.retryable && error.code != ToolCallErrorCode::Cancelled;
            // What a call that ran out of time has changed is not known.
            let has_changed = error.code == ToolCallErrorCode::ExecutionTimeout && self.effect().is_change();
            if attempt >= cx.options.retries || !may_repeat || has_changed {
                return Err(error);
            }
            let delay = cx.options.retry_delay.saturating_mul(1 << attempt.min(16)).min(MAX_RETRY_DELAY).mul_f64(fastrand::f64());
            attempt += 1;
            LOG.warn(format_args!("{}: retry {attempt} of {} after {}", self.name, cx.options.retries, error.code));
            tokio::select! {
                () = sleep(delay) => {}
                () = cx.cancel.cancelled() => return Err(self.cancelled()),
            }
        }
    }

    /// One try, whose processes and requests end with it.
    async fn attempt(&self, args: Args, cx: &ToolContext, limit: Option<Duration>) -> Result<Vec<ContextItem>, ToolCallError> {
        let this_try = cx.cancel.child_token();
        let _ends_with_the_try = this_try.clone().drop_guard();
        let inner = ToolContext { cancel: this_try.clone(), ..cx.clone() };
        let mut work = pin!(async {
            match self.builtin {
                Some(tool) => tool.run(args, &inner).await,
                None => http::call(self.name, args, &inner).await,
            }
        });
        let time_is_over = async {
            match limit {
                Some(limit) => sleep(limit).await,
                None => std::future::pending().await,
            }
        };
        let stopped = tokio::select! {
            biased;
            result = &mut work => return result.map_err(|error| ToolCallError::from_error(&error, self.name)),
            () = cx.cancel.cancelled() => self.cancelled(),
            () = time_is_over => {
                let ms = limit.unwrap_or_default().as_millis();
                ToolCallError::new(ToolCallErrorCode::ExecutionTimeout, self.name, format!("Tool \"{}\" timed out after {ms}ms", self.name))
                    .retryable(!self.effect().is_change())
                    .with("timeoutMs", u64::try_from(ms).unwrap_or(u64::MAX))
            }
        };
        if self.effect().edits() {
            this_try.cancel();
            // The files are written after all: saying otherwise would make the model write them again.
            if let Ok(Ok(items)) = timeout(EDIT_GRACE, work).await {
                return Ok(items);
            }
        }
        Err(stopped)
    }

    async fn post_hooks(&self, args: Args, items: &mut Vec<ContextItem>, cx: &ToolContext) {
        let Some(hooks) = cx.options.hooks.as_ref().filter(|hooks| hooks.has(HookEvent::PostToolUse)) else { return };
        let text = items.iter().map(|item| item.content.as_str()).collect::<Vec<_>>().join("\n");
        let input = HookInput {
            tool_name: Some(self.name.into()),
            args: Some(Value::Object(args)),
            result: Some(js::truncate(&text, MAX_HOOK_RESULT).into()),
            ..HookInput::default()
        };
        let context = hooks.run(HookEvent::PostToolUse, input).await.additional_context;
        if !context.is_empty() {
            items.push(ContextItem::new("PostToolUse hook", "Context added by a PostToolUse hook", context.join("\n")));
        }
    }
}

#[cfg(test)]
mod tests;
