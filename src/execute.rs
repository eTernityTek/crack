//! `execute`: a short JavaScript program that calls mage's tools, so the model can do
//! in one step what would take many (search, read each hit, filter, count).
//!
//! The script runs in an embedded engine (QuickJS) on a thread of its own, with a
//! memory and a time limit and no access to files, the network or processes except
//! through `tools`. Each `tools.<name>(input)` call goes back to the turn, which checks
//! it against the permission rules (asking when they say so) and runs it like any other
//! call; the script gets the tool's output as a string, or an exception when it fails.

use rquickjs::{Context, Function, Promise, Runtime, Value};
use serde_json::{Value as Json, json};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// How long a script may run (time spent waiting on tools and approvals counts).
const TIME_LIMIT: Duration = Duration::from_secs(300);
const MEMORY_LIMIT: usize = 128 << 20;

/// What a script that threw something other than an error or a string gets.
const THREW: &str = "the script threw";
/// What the script prints, kept up to this many characters.
const MAX_OUTPUT: usize = 30_000;
/// Tool calls one script may make.
pub const MAX_CALLS: usize = 200;

/// A tool call the script makes: answered with the tool's output, or why it failed.
pub struct Call {
    pub name: String,
    pub input: Json,
    pub reply: mpsc::Sender<Result<String, String>>,
}

pub fn spec() -> crate::providers::ToolSpec {
    crate::providers::ToolSpec {
        name: "execute".into(),
        description: "Run a short JavaScript program that calls the other tools, to do in one step what would \
            take many: search, read each match, filter, count, summarize. Call tools as \
            `tools.<name>({...input})`; each returns the tool's output as a string (JSON.parse it when the \
            output is JSON) and throws when the tool fails or isn't allowed. `console.log` (or `print`) output \
            and the value the program returns come back to you. `await` works but isn't needed. There's no \
            file, network or process access except through `tools`. Example:\n\
            const files = tools.glob({pattern: \"src/**/*.rs\"}).split(\"\\n\");\n\
            let n = 0; for (const f of files) if (tools.read({path: f}).includes(\"unsafe\")) n++;\n\
            return `${n} of ${files.length} files use unsafe`;"
            .into(),
        schema: json!({"type": "object", "properties": {
            "code": {"type": "string", "description": "The program (the body of an async function: `return` a value to report it)."}
        }, "required": ["code"]}),
    }
}

/// Runs `code` on a thread of its own. Tool calls come out of the receiver; the
/// handle gives what the script printed and returned, or its error.
pub fn start(
    code: String,
) -> (
    std::thread::JoinHandle<Result<String, String>>,
    tokio::sync::mpsc::UnboundedReceiver<Call>,
) {
    start_with(code, TIME_LIMIT)
}

fn start_with(
    code: String,
    limit: Duration,
) -> (
    std::thread::JoinHandle<Result<String, String>>,
    tokio::sync::mpsc::UnboundedReceiver<Call>,
) {
    let (calls_tx, calls_rx) = tokio::sync::mpsc::unbounded_channel();
    let handle = std::thread::Builder::new()
        .name("mage-execute".into())
        .spawn(move || run(&code, calls_tx, limit))
        .expect("can start a thread");
    (handle, calls_rx)
}

fn run(
    code: &str,
    calls: tokio::sync::mpsc::UnboundedSender<Call>,
    limit: Duration,
) -> Result<String, String> {
    let runtime = Runtime::new().map_err(|e| e.to_string())?;
    runtime.set_memory_limit(MEMORY_LIMIT);
    let deadline = Instant::now() + limit;
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() > deadline)));
    let context = Context::full(&runtime).map_err(|e| e.to_string())?;
    let output = Arc::new(Mutex::new(String::new()));
    let printed = output.clone();
    let ran = context.with(|ctx| {
        let fail = |ctx: &rquickjs::Ctx, error: rquickjs::Error| -> String {
            if matches!(error, rquickjs::Error::Exception) {
                let thrown = ctx.catch();
                let message = thrown
                    .as_exception()
                    .map(|e| {
                        let message = e.message().unwrap_or_default();
                        match e.stack() {
                            Some(stack) if !stack.trim().is_empty() => format!("{message}\n{stack}"),
                            _ => message,
                        }
                    })
                    .or_else(|| thrown.as_string().and_then(|s| s.to_string().ok()))
                    .unwrap_or_else(|| {
                        // Out of memory, QuickJS can't make an error and throws nothing.
                        if thrown.is_null() || thrown.is_undefined() {
                            format!(
                                "the script ran out of memory, or threw nothing (its memory limit is {} MB)",
                                MEMORY_LIMIT >> 20
                            )
                        } else {
                            THREW.into()
                        }
                    });
                if Instant::now() > deadline {
                    return format!("the script ran past its {}s limit", limit.as_secs().max(1));
                }
                message
            } else {
                error.to_string()
            }
        };
        let globals = ctx.globals();
        let print = Function::new(ctx.clone(), move |text: String| {
            let mut out = printed.lock().unwrap_or_else(|e| e.into_inner());
            if out.len() < MAX_OUTPUT {
                out.push_str(&text);
                out.push('\n');
            }
        })
        .map_err(|e| e.to_string())?;
        globals.set("__print", print).map_err(|e| e.to_string())?;
        let call = Function::new(
            ctx.clone(),
            move |ctx: rquickjs::Ctx, name: String, input: String| -> rquickjs::Result<String> {
                let input: Json = serde_json::from_str(&input).unwrap_or(json!({}));
                let (reply, answer) = mpsc::channel();
                if calls.send(Call { name, input, reply }).is_err() {
                    return Err(rquickjs::Exception::throw_message(&ctx, "the turn ended"));
                }
                match answer.recv() {
                    Ok(Ok(output)) => Ok(output),
                    Ok(Err(why)) => Err(rquickjs::Exception::throw_message(&ctx, &why)),
                    Err(_) => Err(rquickjs::Exception::throw_message(&ctx, "the turn ended")),
                }
            },
        )
        .map_err(|e| e.to_string())?;
        globals.set("__call", call).map_err(|e| e.to_string())?;
        let prelude = r#"
            globalThis.__show = (v) => typeof v === "string" ? v : (() => { try { return JSON.stringify(v); } catch { return String(v); } })();
            globalThis.print = (...a) => __print(a.map(__show).join(" "));
            globalThis.console = { log: print, info: print, warn: print, error: print, debug: print };
            globalThis.tools = new Proxy({}, {
                get: (_, name) => (input = {}) => __call(String(name), JSON.stringify(input)),
            });
        "#;
        ctx.eval::<(), _>(prelude).map_err(|e| fail(&ctx, e))?;
        let wrapped = format!("(async () => {{\n{code}\n}})()");
        let promise: Promise = ctx.eval(wrapped).map_err(|e| fail(&ctx, e))?;
        let result: Value = promise.finish().map_err(|e| fail(&ctx, e))?;
        if !result.is_undefined() {
            let shown: String = ctx
                .globals()
                .get::<_, Function>("__show")
                .and_then(|f| f.call((result,)))
                .unwrap_or_default();
            let mut out = output.lock().unwrap_or_else(|e| e.into_inner());
            out.push_str(&format!("=> {shown}\n"));
        }
        Ok::<(), String>(())
    });
    // Out of memory, QuickJS may not manage to make an error to throw.
    if let Err(error) = &ran
        && error == THREW
        && runtime.memory_usage().malloc_size as usize > MEMORY_LIMIT / 10 * 8
    {
        return Err(format!(
            "the script ran out of memory (its limit is {} MB)",
            MEMORY_LIMIT >> 20
        ));
    }
    ran?;
    let out = output.lock().unwrap_or_else(|e| e.into_inner()).clone();
    Ok(crate::tools::truncate_middle(&out, MAX_OUTPUT))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `code`, answering tool calls with `answer`.
    fn run_with(
        code: &str,
        answer: impl Fn(&str, &Json) -> Result<String, String>,
    ) -> Result<String, String> {
        let (handle, mut calls) = start(code.to_owned());
        while let Some(call) = calls.blocking_recv() {
            let _ = call.reply.send(answer(&call.name, &call.input));
        }
        handle.join().unwrap()
    }

    #[test]
    fn scripts_call_tools_print_and_return() {
        let out = run_with(
            r#"const files = tools.glob({pattern: "*.rs"}).split("\n");
               let n = 0;
               for (const f of files) { if (tools.read({path: f}).includes("unsafe")) n++; }
               console.log("checked", files.length);
               return { n, files };"#,
            |name, input| match name {
                "glob" => Ok("a.rs\nb.rs".into()),
                "read" if input["path"] == "a.rs" => Ok("unsafe { }".into()),
                "read" => Ok("fn main() {}".into()),
                _ => Err("no such tool".into()),
            },
        )
        .unwrap();
        assert_eq!(
            out,
            "checked 2\n=> {\"n\":1,\"files\":[\"a.rs\",\"b.rs\"]}\n"
        );
    }

    #[test]
    fn tool_failures_throw_and_errors_come_back() {
        let out = run_with(
            r#"try { tools.bash({command: "rm -rf /"}); } catch (e) { print("refused:", e.message); }"#,
            |_, _| Err("Not allowed: denied by the rule".into()),
        )
        .unwrap();
        assert_eq!(out, "refused: Not allowed: denied by the rule\n");
        let error = run_with("throw new Error('boom');", |_, _| Ok(String::new())).unwrap_err();
        assert!(error.contains("boom"), "{error}");
        let error = run_with("throw null;", |_, _| Ok(String::new())).unwrap_err();
        assert!(error.contains("threw nothing"), "{error}");
        let error = run_with("this is not javascript", |_, _| Ok(String::new())).unwrap_err();
        assert!(
            error.to_lowercase().contains("syntax") || error.contains("expecting"),
            "{error}"
        );
    }

    #[test]
    fn runaway_scripts_are_stopped() {
        let (handle, _calls) = start_with("while (true) {}".into(), Duration::from_millis(300));
        let error = handle.join().unwrap().unwrap_err();
        assert!(error.contains("limit"), "{error}");
        let error = run_with(
            "const a = []; while (true) a.push(new Array(1e6).fill(1));",
            |_, _| Ok(String::new()),
        )
        .unwrap_err();
        assert!(error.to_lowercase().contains("memory"), "{error}");
    }

    #[test]
    fn no_way_out_but_tools() {
        // No require, fetch, process or file access in the engine itself.
        let out = run_with(
            "return [typeof require, typeof fetch, typeof process, typeof std, typeof os].join(',');",
            |_, _| Ok(String::new()),
        )
        .unwrap();
        assert_eq!(
            out,
            "=> undefined,undefined,undefined,undefined,undefined\n"
        );
    }
}
