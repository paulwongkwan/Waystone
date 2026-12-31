use futures_util::stream::{FuturesUnordered, StreamExt};
use rquickjs::function::Async;
use rquickjs::{AsyncContext, AsyncRuntime, CatchResultExt, CaughtError, Function, Promise};
use serde_json::{json, Value};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot, watch, Semaphore};

use crate::gateway::McpGateway;
use crate::protocol::McpCallToolResult;
use crate::scratchpad::LARGE_RESULT_THRESHOLD_CHARS;
use crate::ts_schema::SchemaFormat;

static CODE_MODE_SEM: Semaphore = Semaphore::const_new(4);

/// Resource and safety limits for a single `call_tool({ code })` QuickJS isolate run.
#[derive(Debug, Clone)]
pub struct CodeExecLimits {
    pub memory_limit_bytes: usize,
    pub max_stack_size_bytes: usize,
    pub timeout: Duration,
    pub max_tool_calls: usize,
    pub max_write_calls: usize,
    pub max_host_ops: usize,
    pub max_return_chars: usize,
    pub max_console_chars: usize,
}

impl Default for CodeExecLimits {
    fn default() -> Self {
        let timeout_ms = std::env::var("WAYSTONE_CODE_MODE_TIMEOUT_MS")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(|n| n.clamp(100, 30_000))
            .unwrap_or(15_000);
        Self {
            memory_limit_bytes: 32 * 1024 * 1024,
            max_stack_size_bytes: 512 * 1024,
            timeout: Duration::from_millis(timeout_ms),
            max_tool_calls: 25,
            max_write_calls: 5,
            max_host_ops: 100,
            max_return_chars: LARGE_RESULT_THRESHOLD_CHARS,
            max_console_chars: 8_000,
        }
    }
}

enum HostOp {
    CallTool {
        name: String,
        arguments: Value,
        reply: oneshot::Sender<std::result::Result<Value, String>>,
    },
    SearchTools {
        query: String,
        plugin: Option<String>,
        kind: String,
        limit: usize,
        reply: oneshot::Sender<std::result::Result<Value, String>>,
    },
    LoadSkill {
        qualified_name: String,
        include_files: bool,
        reply: oneshot::Sender<std::result::Result<Value, String>>,
    },
    ReadResult {
        id: String,
        reply: oneshot::Sender<std::result::Result<Value, String>>,
    },
    SaveVar {
        key: String,
        value: Value,
        reply: oneshot::Sender<std::result::Result<Value, String>>,
    },
    GetVar {
        key: String,
        reply: oneshot::Sender<std::result::Result<Value, String>>,
    },
    DeleteVar {
        key: String,
        reply: oneshot::Sender<std::result::Result<Value, String>>,
    },
    ListVars {
        reply: oneshot::Sender<std::result::Result<Value, String>>,
    },
}

#[derive(Default)]
struct LogBuffer {
    lines: Vec<String>,
    total_chars: usize,
    truncated: bool,
}

impl LogBuffer {
    fn push(&mut self, line: String, max_chars: usize) {
        if self.truncated {
            return;
        }
        let len = line.chars().count();
        if self.total_chars + len > max_chars {
            self.truncated = true;
            self.lines.push("...[console output truncated]".to_string());
            return;
        }
        self.total_chars += len;
        self.lines.push(line);
    }
}

/// Control tools that modify Waystone configuration/plugins are blocked inside Code Mode
/// scripts so a runaway loop cannot attach/delete arbitrary servers.
pub fn is_blocked_in_code_mode(raw_name: &str) -> bool {
    let norm = raw_name.trim().to_ascii_lowercase();
    matches!(
        norm.as_str(),
        "waystone__add_plugin"
            | "waystone:add_plugin"
            | "waystone__remove_plugin"
            | "waystone:remove_plugin"
            | "waystone__add_tool"
            | "waystone:add_tool"
            | "waystone__remove_tool"
            | "waystone:remove_tool"
            | "add_plugin"
            | "remove_plugin"
            | "add_tool"
            | "remove_tool"
    )
}

/// Converts an `McpCallToolResult` into a clean JS-friendly JSON `Value` (or `Err` if `is_error`).
/// Binary image payloads are summarized by byte size so screenshots do not exhaust the 32 MB JS heap.
pub fn unwrap_tool_result_for_js(out: McpCallToolResult) -> std::result::Result<Value, String> {
    if out.is_error {
        let msg = out
            .content
            .iter()
            .filter_map(|c| c.text.as_deref())
            .collect::<Vec<_>>()
            .join("\n");
        return Err(if msg.is_empty() {
            "Tool returned an error".to_string()
        } else {
            msg
        });
    }

    if let Some(sc) = out.extra.get("structuredContent").filter(|v| !v.is_null()) {
        return Ok(sc.clone());
    }

    if out.content.len() == 1 && out.content[0].kind == "text" {
        let text = out.content[0].text.as_deref().unwrap_or("");
        if let Ok(parsed) = serde_json::from_str::<Value>(text) {
            return Ok(parsed);
        }
        return Ok(Value::String(text.to_string()));
    }

    let blocks: Vec<Value> = out
        .content
        .into_iter()
        .map(|c| match c.kind.as_str() {
            "text" => json!({
                "type": "text",
                "text": c.text.unwrap_or_default()
            }),
            "image" => {
                let mime = c
                    .extra
                    .get("mimeType")
                    .and_then(|v| v.as_str())
                    .unwrap_or("application/octet-stream");
                let bytes = c
                    .extra
                    .get("data")
                    .and_then(|v| v.as_str())
                    .map(|s| s.len())
                    .unwrap_or(0);
                json!({
                    "type": "image",
                    "mimeType": mime,
                    "data_bytes": bytes
                })
            }
            _ => {
                let mut obj = serde_json::Map::new();
                obj.insert("type".into(), json!(c.kind));
                if let Some(t) = c.text {
                    obj.insert("text".into(), json!(t));
                }
                for (k, v) in c.extra {
                    obj.insert(k, v);
                }
                Value::Object(obj)
            }
        })
        .collect();
    Ok(Value::Array(blocks))
}

const JS_PRELUDE: &str = r#"
(() => {
  const __parse = JSON.parse;
  const __stringify = JSON.stringify;
  const __wsCall = globalThis.__ws_call;
  const __wsSearch = globalThis.__ws_search;
  const __wsLoadSkill = globalThis.__ws_load_skill;
  const __wsReadResult = globalThis.__ws_read_result;
  const __wsSaveVar = globalThis.__ws_save_var;
  const __wsGetVar = globalThis.__ws_get_var;
  const __wsDeleteVar = globalThis.__ws_delete_var;
  const __wsListVars = globalThis.__ws_list_vars;
  const __wsLog = globalThis.__ws_log;

  delete globalThis.__ws_call;
  delete globalThis.__ws_search;
  delete globalThis.__ws_load_skill;
  delete globalThis.__ws_read_result;
  delete globalThis.__ws_save_var;
  delete globalThis.__ws_get_var;
  delete globalThis.__ws_delete_var;
  delete globalThis.__ws_list_vars;
  delete globalThis.__ws_log;

  const __unwrap = (raw) => {
    const parsed = __parse(raw);
    if (parsed && typeof parsed.err === "string") {
      throw new Error(parsed.err);
    }
    return parsed ? parsed.ok : null;
  };

  globalThis.call = async (name, args = {}) => {
    if (typeof name !== "string" || !name.trim()) {
      throw new Error("call(name, args): `name` must be a non-empty string");
    }
    const serialized = __stringify(args ?? {});
    if (typeof serialized !== "string") {
      throw new Error("call(name, args): `args` must be JSON-serializable");
    }
    const raw = await __wsCall(name, serialized);
    return __unwrap(raw);
  };

  globalThis.search = async (query = "", opts = {}) => {
    const o = opts && typeof opts === "object" ? opts : {};
    const limit = typeof o.limit === "number" && Number.isFinite(o.limit)
      ? Math.max(1, Math.min(50, Math.trunc(o.limit)))
      : 10;
    const raw = await __wsSearch(
      String(query ?? ""),
      typeof o.plugin === "string" ? o.plugin : "",
      typeof o.kind === "string" ? o.kind : "all",
      limit
    );
    return __unwrap(raw);
  };

  globalThis.loadSkill = async (qualifiedName, includeFiles = false) => {
    if (typeof qualifiedName !== "string" || !qualifiedName.trim()) {
      throw new Error("loadSkill(name): `qualifiedName` must be a non-empty string");
    }
    const raw = await __wsLoadSkill(qualifiedName, Boolean(includeFiles));
    return __unwrap(raw);
  };

  globalThis.readResult = async (resultId) => {
    if (typeof resultId !== "string" || !resultId.trim()) {
      throw new Error("readResult(id): `resultId` must be a non-empty string");
    }
    const raw = await __wsReadResult(resultId);
    return __unwrap(raw);
  };

  globalThis.saveVar = async (key, value) => {
    if (typeof key !== "string" || !key.trim()) {
      throw new Error("saveVar(key, value): `key` must be a non-empty string");
    }
    if (typeof value === "number" && !Number.isFinite(value)) {
      throw new Error("saveVar(key, value): `value` must be a finite JSON value (NaN/Infinity are not allowed)");
    }
    if (value === undefined) {
      const raw = await __wsSaveVar(key, "null");
      return __unwrap(raw);
    }
    const serialized = __stringify(value);
    if (typeof serialized !== "string") {
      throw new Error("saveVar(key, value): `value` must be JSON-serializable");
    }
    const raw = await __wsSaveVar(key, serialized);
    return __unwrap(raw);
  };

  globalThis.getVar = async (key) => {
    if (typeof key !== "string" || !key.trim()) {
      throw new Error("getVar(key): `key` must be a non-empty string");
    }
    const raw = await __wsGetVar(key);
    return __unwrap(raw);
  };

  globalThis.deleteVar = async (key) => {
    if (typeof key !== "string" || !key.trim()) {
      throw new Error("deleteVar(key): `key` must be a non-empty string");
    }
    const raw = await __wsDeleteVar(key);
    return __unwrap(raw);
  };

  globalThis.listVars = async () => {
    const raw = await __wsListVars();
    return __unwrap(raw);
  };

  globalThis.mcp = {
    call: globalThis.call,
    search: globalThis.search,
    loadSkill: globalThis.loadSkill,
    readResult: globalThis.readResult,
    saveVar: globalThis.saveVar,
    getVar: globalThis.getVar,
    deleteVar: globalThis.deleteVar,
    listVars: globalThis.listVars,
  };

  const __fmt = (args) => args.map((a) => {
    if (typeof a === "string") return a;
    try { return __stringify(a); } catch (_) { return String(a); }
  }).join(" ");

  globalThis.console = {
    log: (...args) => __wsLog(__fmt(args)),
    info: (...args) => __wsLog(__fmt(args)),
    warn: (...args) => __wsLog("[warn] " + __fmt(args)),
    error: (...args) => __wsLog("[error] " + __fmt(args)),
  };
})();
"#;

impl McpGateway {
    /// Executes a sandboxed JavaScript snippet in QuickJS with access to `call`, `search`,
    /// `loadSkill`, `readResult`, and `console.log`, enforcing memory, timeout, and call caps.
    pub async fn execute_code(&self, code: &str, limits: CodeExecLimits) -> McpCallToolResult {
        self.execute_code_in_session("default", code, limits, None)
            .await
    }

    pub async fn execute_code_in_session(
        &self,
        session_id: &str,
        code: &str,
        limits: CodeExecLimits,
        external_cancel: Option<Arc<AtomicBool>>,
    ) -> McpCallToolResult {
        let start = Instant::now();
        if code.trim().is_empty() {
            return McpCallToolResult::error("Missing `code` for Code Mode execution.");
        }
        self.metrics()
            .code_mode_runs
            .fetch_add(1, Ordering::Relaxed);

        let Ok(_permit) = CODE_MODE_SEM.acquire().await else {
            return McpCallToolResult::error("Code Mode isolate semaphore closed.");
        };

        let (req_tx, mut req_rx) = mpsc::channel::<HostOp>(32);
        let logs = Arc::new(Mutex::new(LogBuffer::default()));
        let logs_for_js = Arc::clone(&logs);
        let code_owned = code.to_string();
        let limits_for_js = limits.clone();
        let cancel_flag = external_cancel.unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let cancel_for_js = Arc::clone(&cancel_flag);
        let (cancel_tx, cancel_rx) = watch::channel(false);

        struct IsolateCancelGuard {
            flag: Arc<AtomicBool>,
            tx: watch::Sender<bool>,
        }
        impl Drop for IsolateCancelGuard {
            fn drop(&mut self) {
                self.flag.store(true, Ordering::Relaxed);
                let _ = self.tx.send(true);
            }
        }
        let _cancel_guard = IsolateCancelGuard {
            flag: Arc::clone(&cancel_flag),
            tx: cancel_tx.clone(),
        };

        let (done_tx, done_rx) = oneshot::channel::<std::result::Result<String, String>>();
        if let Err(e) = std::thread::Builder::new()
            .name("waystone-quickjs".into())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_time()
                    .build()
                else {
                    let _ = done_tx.send(Err("Failed to create QuickJS Tokio runtime".into()));
                    return;
                };
                let res = rt.block_on(run_js_isolate(
                    code_owned,
                    limits_for_js,
                    req_tx,
                    logs_for_js,
                    cancel_for_js,
                    cancel_rx,
                ));
                let _ = done_tx.send(res);
            })
        {
            return McpCallToolResult::error(format!("Failed to spawn QuickJS thread: {e}"));
        }

        let js_fut = async move {
            done_rx
                .await
                .unwrap_or_else(|_| Err("QuickJS isolate thread terminated unexpectedly".into()))
        };

        let host_fut = async {
            let mut in_flight: FuturesUnordered<Pin<Box<dyn Future<Output = ()> + Send + '_>>> =
                FuturesUnordered::new();
            let mut tool_calls_used = 0usize;
            let mut write_calls_used = 0usize;
            let mut host_ops_used = 0usize;
            let mut rx_open = true;

            while rx_open || !in_flight.is_empty() {
                tokio::select! {
                    biased;
                    Some(()) = in_flight.next(), if !in_flight.is_empty() => {}
                    maybe_op = req_rx.recv(), if rx_open => {
                        let Some(op) = maybe_op else {
                            rx_open = false;
                            continue;
                        };
                        if host_ops_used >= limits.max_host_ops {
                            let msg = format!(
                                "Code Mode exceeded max host operations limit ({}).",
                                limits.max_host_ops
                            );
                            match op {
                                HostOp::CallTool { reply, .. }
                                | HostOp::SearchTools { reply, .. }
                                | HostOp::LoadSkill { reply, .. }
                                | HostOp::ReadResult { reply, .. }
                                | HostOp::SaveVar { reply, .. }
                                | HostOp::GetVar { reply, .. }
                                | HostOp::DeleteVar { reply, .. }
                                | HostOp::ListVars { reply } => {
                                    let _ = reply.send(Err(msg));
                                }
                            }
                            continue;
                        }
                        host_ops_used += 1;

                        match op {
                            HostOp::CallTool { name, arguments, reply } => {
                                if is_blocked_in_code_mode(&name) {
                                    let _ = reply.send(Err(format!(
                                        "Tool `{name}` cannot be invoked inside Code Mode scripts. Call it directly via call_tool({{ name: \"{name}\", arguments: ... }})."
                                    )));
                                    continue;
                                }
                                if let Err(msg) = self.preflight_validate_tool_call(&name, &arguments) {
                                    let _ = reply.send(Err(msg));
                                    continue;
                                }
                                if tool_calls_used >= limits.max_tool_calls {
                                    let _ = reply.send(Err(format!(
                                        "Code Mode exceeded max tool calls limit ({}).",
                                        limits.max_tool_calls
                                    )));
                                    continue;
                                }
                                let is_write = self.is_tool_mutating(&name);
                                if is_write && write_calls_used >= limits.max_write_calls {
                                    let _ = reply.send(Err(format!(
                                        "Code Mode exceeded max mutating/write tool calls limit ({}).",
                                        limits.max_write_calls
                                    )));
                                    continue;
                                }
                                tool_calls_used += 1;
                                if is_write {
                                    write_calls_used += 1;
                                }
                                in_flight.push(Box::pin(async move {
                                    let out = self.call_discovered_tool_inner(&name, arguments).await;
                                    let _ = reply.send(unwrap_tool_result_for_js(out));
                                }));
                            }
                            HostOp::SearchTools { query, plugin, kind, limit, reply } => {
                                let clamped = limit.clamp(1, 50);
                                let plugin_opt = plugin.filter(|s| !s.trim().is_empty());
                                let res = match kind.as_str() {
                                    "skills" => {
                                        self.metrics()
                                            .search_queries
                                            .fetch_add(1, Ordering::Relaxed);
                                        self.handle_skill_search(
                                            &json!({ "query": query, "plugin": plugin_opt }),
                                            clamped,
                                        )
                                    }
                                    "tools" => self
                                        .search_tools_with_format(
                                            &query,
                                            plugin_opt.as_deref(),
                                            clamped,
                                            SchemaFormat::Ts,
                                        )
                                        .map_err(|e| e.to_string()),
                                    _ => {
                                        let tools_res = self.search_tools_with_format(
                                            &query,
                                            plugin_opt.as_deref(),
                                            clamped,
                                            SchemaFormat::Ts,
                                        );
                                        match tools_res {
                                            Ok(mut val) => {
                                                if let Ok(skill_val) = self.handle_skill_search(
                                                    &json!({ "query": query, "plugin": plugin_opt }),
                                                    5.min(clamped),
                                                ) {
                                                    if let Some(obj) = val.as_object_mut() {
                                                        obj.insert(
                                                            "skills".into(),
                                                            skill_val.get("skills").cloned().unwrap_or_else(|| json!([])),
                                                        );
                                                    }
                                                }
                                                Ok(val)
                                            }
                                            Err(e) => Err(e.to_string()),
                                        }
                                    }
                                };
                                let _ = reply.send(res);
                            }
                            HostOp::LoadSkill { qualified_name, include_files, reply } => {
                                let out = self.execute_load_skill(&qualified_name, include_files);
                                let _ = reply.send(unwrap_tool_result_for_js(out));
                            }
                            HostOp::ReadResult { id, reply } => {
                                let res = match self.scratchpad().get_for_session(session_id, &id) {
                                    Some((raw_text, parsed_json)) => {
                                        Ok(parsed_json.unwrap_or(Value::String(raw_text)))
                                    }
                                    None => Err(format!(
                                        "Scratchpad result `{id}` not found or expired."
                                    )),
                                };
                                let _ = reply.send(res);
                            }
                            HostOp::SaveVar { key, value, reply } => {
                                let res = self
                                    .scratchpad()
                                    .set_var_for_session(session_id, &key, value)
                                    .map(|()| Value::Bool(true));
                                let _ = reply.send(res);
                            }
                            HostOp::GetVar { key, reply } => {
                                let res = crate::scratchpad::validate_var_key(&key).map(|valid| {
                                    self.scratchpad()
                                        .get_var_for_session(session_id, &valid)
                                        .unwrap_or(Value::Null)
                                });
                                let _ = reply.send(res);
                            }
                            HostOp::DeleteVar { key, reply } => {
                                let res = crate::scratchpad::validate_var_key(&key).map(|valid| {
                                    Value::Bool(
                                        self.scratchpad()
                                            .delete_var_for_session(session_id, &valid),
                                    )
                                });
                                let _ = reply.send(res);
                            }
                            HostOp::ListVars { reply } => {
                                let keys = self.scratchpad().list_vars_for_session(session_id);
                                let _ = reply.send(Ok(json!(keys)));
                            }
                        }
                    }
                }
            }
        };

        let hard_timeout = limits.timeout + Duration::from_millis(500);
        let outcome = tokio::time::timeout(hard_timeout, async move {
            tokio::pin!(js_fut);
            tokio::pin!(host_fut);
            tokio::select! {
                res = &mut js_fut => res,
                () = &mut host_fut => js_fut.await,
            }
        })
        .await;
        if outcome.is_err() {
            cancel_flag.store(true, Ordering::Relaxed);
            let _ = cancel_tx.send(true);
        }

        let ms = start.elapsed().as_millis() as i64;
        let captured_logs = logs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .lines
            .clone();

        match outcome {
            Err(_) => {
                let msg = format!(
                    "Code Mode execution timed out after {}ms.",
                    limits.timeout.as_millis()
                );
                let _ = self.db().log_audit("call_tool", "code_mode", None, ms, false, &msg);
                McpCallToolResult::error(msg)
            }
            Ok(Err(err)) => {
                let _ = self.db().log_audit("call_tool", "code_mode", None, ms, false, &err);
                if captured_logs.is_empty() {
                    McpCallToolResult::error(err)
                } else {
                    McpCallToolResult::error(format!("{err}\n\nLogs:\n{}", captured_logs.join("\n")))
                }
            }
            Ok(Ok(raw_json_str)) => {
                let _ = self.db().log_audit("call_tool", "code_mode", None, ms, true, "ok");
                let parsed: Value = serde_json::from_str(&raw_json_str)
                    .unwrap_or_else(|_| json!({ "ok": raw_json_str }));
                let is_undef = parsed.get("undef").and_then(|v| v.as_bool()).unwrap_or(false);
                let result_val = parsed.get("ok").cloned();

                let final_res = if is_undef {
                    if captured_logs.is_empty() {
                        McpCallToolResult::text("undefined")
                    } else {
                        McpCallToolResult::text(captured_logs.join("\n"))
                    }
                } else if captured_logs.is_empty() {
                    match result_val {
                        Some(Value::String(s)) => McpCallToolResult::text(s),
                        Some(v) => McpCallToolResult::json_text(&v),
                        None => McpCallToolResult::text("null"),
                    }
                } else {
                    McpCallToolResult::json_text(&json!({
                        "result": result_val.unwrap_or(Value::Null),
                        "logs": captured_logs
                    }))
                };

                self.scratchpad().guard_result_for_session(
                    session_id,
                    "code_mode",
                    final_res,
                    limits.max_return_chars,
                )
            }
        }
    }
}

fn encode_tagged_result(res: std::result::Result<Value, String>) -> String {
    match res {
        Ok(val) => serde_json::to_string(&json!({ "ok": val }))
            .unwrap_or_else(|e| json!({ "err": format!("Failed to serialize result: {e}") }).to_string()),
        Err(msg) => json!({ "err": msg }).to_string(),
    }
}

fn is_oom_message(s: &str) -> bool {
    let low = s.to_ascii_lowercase();
    low.contains("out of memory") || low.contains("allocation failed")
}

fn format_caught_error(err: CaughtError<'_>) -> String {
    match err {
        CaughtError::Exception(exc) => {
            let msg = exc.message().unwrap_or_else(|| "JavaScript exception".to_string());
            if is_oom_message(&msg) {
                return "Resource exhausted: QuickJS Code Mode memory limit exceeded (out of memory).".to_string();
            }
            if let Some(stack) = exc.stack().filter(|s| !s.trim().is_empty()) {
                format!("{msg}\n{stack}")
            } else {
                msg
            }
        }
        CaughtError::Value(val) => {
            let s = format!("{val:?}");
            if is_oom_message(&s) {
                "Resource exhausted: QuickJS Code Mode memory limit exceeded (out of memory).".to_string()
            } else {
                format!("JavaScript threw: {s}")
            }
        }
        CaughtError::Error(e) => {
            let s = e.to_string();
            if is_oom_message(&s) {
                "Resource exhausted: QuickJS Code Mode memory limit exceeded (out of memory).".to_string()
            } else {
                format!("QuickJS error: {s}")
            }
        }
    }
}

async fn run_js_isolate(
    code: String,
    limits: CodeExecLimits,
    req_tx: mpsc::Sender<HostOp>,
    logs: Arc<Mutex<LogBuffer>>,
    cancel_flag: Arc<AtomicBool>,
    mut cancel_rx: watch::Receiver<bool>,
) -> std::result::Result<String, String> {
    let rt = AsyncRuntime::new().map_err(|e| format!("Failed to create QuickJS runtime: {e}"))?;
    rt.set_memory_limit(limits.memory_limit_bytes).await;
    rt.set_max_stack_size(limits.max_stack_size_bytes).await;

    let deadline = Instant::now() + limits.timeout;
    let tokio_deadline = tokio::time::Instant::from_std(deadline);
    let timed_out_msg = format!(
        "Code Mode execution timed out after {}ms.",
        limits.timeout.as_millis()
    );
    let cancel_check = Arc::clone(&cancel_flag);
    rt.set_interrupt_handler(Some(Box::new(move || {
        cancel_check.load(Ordering::Relaxed) || Instant::now() >= deadline
    })))
    .await;

    let ctx = AsyncContext::full(&rt)
        .await
        .map_err(|e| format!("Failed to create QuickJS context: {e}"))?;

    let wrapped_user_code = format!(
        "(async () => {{\n  const __out = await (async () => {{\n{code}\n  }})();\n  if (__out === undefined) return JSON.stringify({{ undef: true }});\n  const __replacer = (_k, v) => {{\n    if (v && typeof v === 'object' && typeof v.then === 'function') {{\n      throw new Error('__WS_UNAWAITED_PROMISE__');\n    }}\n    return v;\n  }};\n  try {{ return JSON.stringify({{ ok: __out }}, __replacer); }}\n  catch (e) {{\n    if (e && e.message === '__WS_UNAWAITED_PROMISE__') {{\n      throw new Error('Unawaited Promise in return value — use `await` with async Code Mode helpers (call, search, loadSkill, readResult, saveVar, getVar, deleteVar, listVars).');\n    }}\n    return JSON.stringify({{ ok: String(__out) }});\n  }}\n}})()"
    );

    let max_console_chars = limits.max_console_chars;
    let eval_res = ctx
        .async_with(async |ctx| -> std::result::Result<String, String> {
            let globals = ctx.globals();

            let tx_call = req_tx.clone();
            let ws_call = Function::new(
                ctx.clone(),
                Async(move |name: String, args_json: String| {
                    let tx = tx_call.clone();
                    async move {
                        let arguments: Value = match serde_json::from_str(&args_json) {
                            Ok(v) => v,
                            Err(e) => {
                                return Ok::<_, rquickjs::Error>(encode_tagged_result(Err(
                                    format!("Invalid arguments JSON for `{name}`: {e}"),
                                )));
                            }
                        };
                        let (reply_tx, reply_rx) = oneshot::channel();
                        if tx
                            .send(HostOp::CallTool {
                                name,
                                arguments,
                                reply: reply_tx,
                            })
                            .await
                            .is_err()
                        {
                            return Ok::<_, rquickjs::Error>(encode_tagged_result(Err(
                                "Gateway host loop closed".into(),
                            )));
                        }
                        let res = reply_rx
                            .await
                            .unwrap_or_else(|_| Err("Host call cancelled".into()));
                        Ok(encode_tagged_result(res))
                    }
                }),
            )
            .map_err(|e| format!("Failed to bind __ws_call: {e}"))?;
            globals
                .set("__ws_call", ws_call)
                .map_err(|e| format!("Failed to set __ws_call: {e}"))?;

            let tx_search = req_tx.clone();
            let ws_search = Function::new(
                ctx.clone(),
                Async(
                    move |query: String, plugin: String, kind: String, limit: i32| {
                        let tx = tx_search.clone();
                        async move {
                            let (reply_tx, reply_rx) = oneshot::channel();
                            let plugin_opt = if plugin.trim().is_empty() {
                                None
                            } else {
                                Some(plugin)
                            };
                            if tx
                                .send(HostOp::SearchTools {
                                    query,
                                    plugin: plugin_opt,
                                    kind,
                                    limit: limit.max(1) as usize,
                                    reply: reply_tx,
                                })
                                .await
                                .is_err()
                            {
                                return Ok::<_, rquickjs::Error>(encode_tagged_result(Err(
                                    "Gateway host loop closed".into(),
                                )));
                            }
                            let res = reply_rx
                                .await
                                .unwrap_or_else(|_| Err("Host search cancelled".into()));
                            Ok(encode_tagged_result(res))
                        }
                    },
                ),
            )
            .map_err(|e| format!("Failed to bind __ws_search: {e}"))?;
            globals
                .set("__ws_search", ws_search)
                .map_err(|e| format!("Failed to set __ws_search: {e}"))?;

            let tx_skill = req_tx.clone();
            let ws_load_skill = Function::new(
                ctx.clone(),
                Async(move |qualified_name: String, include_files: bool| {
                    let tx = tx_skill.clone();
                    async move {
                        let (reply_tx, reply_rx) = oneshot::channel();
                        if tx
                            .send(HostOp::LoadSkill {
                                qualified_name,
                                include_files,
                                reply: reply_tx,
                            })
                            .await
                            .is_err()
                        {
                            return Ok::<_, rquickjs::Error>(encode_tagged_result(Err(
                                "Gateway host loop closed".into(),
                            )));
                        }
                        let res = reply_rx
                            .await
                            .unwrap_or_else(|_| Err("Host loadSkill cancelled".into()));
                        Ok(encode_tagged_result(res))
                    }
                }),
            )
            .map_err(|e| format!("Failed to bind __ws_load_skill: {e}"))?;
            globals
                .set("__ws_load_skill", ws_load_skill)
                .map_err(|e| format!("Failed to set __ws_load_skill: {e}"))?;

            let tx_read = req_tx.clone();
            let ws_read_result = Function::new(
                ctx.clone(),
                Async(move |id: String| {
                    let tx = tx_read.clone();
                    async move {
                        let (reply_tx, reply_rx) = oneshot::channel();
                        if tx
                            .send(HostOp::ReadResult { id, reply: reply_tx })
                            .await
                            .is_err()
                        {
                            return Ok::<_, rquickjs::Error>(encode_tagged_result(Err(
                                "Gateway host loop closed".into(),
                            )));
                        }
                        let res = reply_rx
                            .await
                            .unwrap_or_else(|_| Err("Host readResult cancelled".into()));
                        Ok(encode_tagged_result(res))
                    }
                }),
            )
            .map_err(|e| format!("Failed to bind __ws_read_result: {e}"))?;
            globals
                .set("__ws_read_result", ws_read_result)
                .map_err(|e| format!("Failed to set __ws_read_result: {e}"))?;

            let tx_save_var = req_tx.clone();
            let ws_save_var = Function::new(
                ctx.clone(),
                Async(move |key: String, val_json: String| {
                    let tx = tx_save_var.clone();
                    async move {
                        let value: Value = match serde_json::from_str(&val_json) {
                            Ok(v) => v,
                            Err(e) => {
                                return Ok::<_, rquickjs::Error>(encode_tagged_result(Err(
                                    format!("Invalid JSON value for saveVar(`{key}`): {e}"),
                                )));
                            }
                        };
                        let (reply_tx, reply_rx) = oneshot::channel();
                        if tx
                            .send(HostOp::SaveVar {
                                key,
                                value,
                                reply: reply_tx,
                            })
                            .await
                            .is_err()
                        {
                            return Ok::<_, rquickjs::Error>(encode_tagged_result(Err(
                                "Gateway host loop closed".into(),
                            )));
                        }
                        let res = reply_rx
                            .await
                            .unwrap_or_else(|_| Err("Host saveVar cancelled".into()));
                        Ok(encode_tagged_result(res))
                    }
                }),
            )
            .map_err(|e| format!("Failed to bind __ws_save_var: {e}"))?;
            globals
                .set("__ws_save_var", ws_save_var)
                .map_err(|e| format!("Failed to set __ws_save_var: {e}"))?;

            let tx_get_var = req_tx.clone();
            let ws_get_var = Function::new(
                ctx.clone(),
                Async(move |key: String| {
                    let tx = tx_get_var.clone();
                    async move {
                        let (reply_tx, reply_rx) = oneshot::channel();
                        if tx
                            .send(HostOp::GetVar {
                                key,
                                reply: reply_tx,
                            })
                            .await
                            .is_err()
                        {
                            return Ok::<_, rquickjs::Error>(encode_tagged_result(Err(
                                "Gateway host loop closed".into(),
                            )));
                        }
                        let res = reply_rx
                            .await
                            .unwrap_or_else(|_| Err("Host getVar cancelled".into()));
                        Ok(encode_tagged_result(res))
                    }
                }),
            )
            .map_err(|e| format!("Failed to bind __ws_get_var: {e}"))?;
            globals
                .set("__ws_get_var", ws_get_var)
                .map_err(|e| format!("Failed to set __ws_get_var: {e}"))?;

            let tx_del_var = req_tx.clone();
            let ws_delete_var = Function::new(
                ctx.clone(),
                Async(move |key: String| {
                    let tx = tx_del_var.clone();
                    async move {
                        let (reply_tx, reply_rx) = oneshot::channel();
                        if tx
                            .send(HostOp::DeleteVar {
                                key,
                                reply: reply_tx,
                            })
                            .await
                            .is_err()
                        {
                            return Ok::<_, rquickjs::Error>(encode_tagged_result(Err(
                                "Gateway host loop closed".into(),
                            )));
                        }
                        let res = reply_rx
                            .await
                            .unwrap_or_else(|_| Err("Host deleteVar cancelled".into()));
                        Ok(encode_tagged_result(res))
                    }
                }),
            )
            .map_err(|e| format!("Failed to bind __ws_delete_var: {e}"))?;
            globals
                .set("__ws_delete_var", ws_delete_var)
                .map_err(|e| format!("Failed to set __ws_delete_var: {e}"))?;

            let tx_list_vars = req_tx.clone();
            let ws_list_vars = Function::new(
                ctx.clone(),
                Async(move || {
                    let tx = tx_list_vars.clone();
                    async move {
                        let (reply_tx, reply_rx) = oneshot::channel();
                        if tx
                            .send(HostOp::ListVars { reply: reply_tx })
                            .await
                            .is_err()
                        {
                            return Ok::<_, rquickjs::Error>(encode_tagged_result(Err(
                                "Gateway host loop closed".into(),
                            )));
                        }
                        let res = reply_rx
                            .await
                            .unwrap_or_else(|_| Err("Host listVars cancelled".into()));
                        Ok(encode_tagged_result(res))
                    }
                }),
            )
            .map_err(|e| format!("Failed to bind __ws_list_vars: {e}"))?;
            globals
                .set("__ws_list_vars", ws_list_vars)
                .map_err(|e| format!("Failed to set __ws_list_vars: {e}"))?;

            let logs_cb = Arc::clone(&logs);
            let ws_log = Function::new(ctx.clone(), move |line: String| {
                if let Ok(mut guard) = logs_cb.lock() {
                    guard.push(line, max_console_chars);
                }
            })
            .map_err(|e| format!("Failed to bind __ws_log: {e}"))?;
            globals
                .set("__ws_log", ws_log)
                .map_err(|e| format!("Failed to set __ws_log: {e}"))?;

            ctx.eval::<(), _>(JS_PRELUDE)
                .catch(&ctx)
                .map_err(format_caught_error)?;

            let promise: Promise<'_> = ctx
                .eval(wrapped_user_code)
                .catch(&ctx)
                .map_err(format_caught_error)?;

            drop(req_tx);
            let cancel_flag_poll = Arc::clone(&cancel_flag);
            let poll_external_cancel = async move {
                loop {
                    if cancel_flag_poll.load(Ordering::Relaxed) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            };
            tokio::select! {
                biased;
                res = promise.into_future::<String>() => {
                    res.catch(&ctx).map_err(format_caught_error)
                }
                _ = tokio::time::sleep_until(tokio_deadline) => {
                    Err(timed_out_msg.clone())
                }
                _ = cancel_rx.wait_for(|&v| v) => {
                    Err(timed_out_msg.clone())
                }
                _ = poll_external_cancel => {
                    Err("Code Mode execution cancelled.".to_string())
                }
            }
        })
        .await;

    match eval_res {
        Ok(Ok(s)) => Ok(s),
        Ok(Err(e)) => {
            if e.to_ascii_lowercase().contains("interrupted")
                && (cancel_flag.load(Ordering::Relaxed) || Instant::now() >= deadline)
            {
                Err(timed_out_msg)
            } else {
                Err(e)
            }
        }
        Err(job_err) => {
            let msg = format!("QuickJS job error: {job_err}");
            if msg.to_ascii_lowercase().contains("interrupted")
                && (cancel_flag.load(Ordering::Relaxed) || Instant::now() >= deadline)
            {
                Err(timed_out_msg)
            } else {
                Err(msg)
            }
        }
    }
}
