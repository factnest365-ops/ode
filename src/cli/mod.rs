//! Agent CLI (`ode <cmd> --json`). Pure socket client: wakes the daemon on
//! demand, speaks one-line JSON requests, prints the standard envelope and
//! maps error codes to the spec exit codes.

use crate::config::Paths;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

pub const EXIT_OK: i32 = 0;
pub const EXIT_RUNTIME: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_AUTH: i32 = 3;
pub const EXIT_CONFIRM: i32 = 4;
pub const EXIT_NOT_FOUND: i32 = 5;

pub fn exit_code_for(code: &str) -> i32 {
    match code {
        "invalid_argument" | "usage" | "unknown_method" => EXIT_USAGE,
        "auth_required" | "auth_expired" => EXIT_AUTH,
        "confirmation_required" => EXIT_CONFIRM,
        "not_found" | "unavailable" => EXIT_NOT_FOUND,
        _ => EXIT_RUNTIME,
    }
}

#[derive(Debug, Clone)]
struct Global {
    json: bool,
    fields: Option<Vec<String>>,
    limit: Option<u64>,
    timeout_ms: u64,
}

pub(crate) struct ClientError {
    code: String,
    pub(crate) message: String,
    retryable: bool,
}

impl ClientError {
    fn new(code: &str, message: String, retryable: bool) -> Self {
        ClientError {
            code: code.to_string(),
            message,
            retryable,
        }
    }
    fn envelope(&self) -> Value {
        json!({"ok": false, "error": {"code": self.code, "message": crate::redact::redact(&self.message), "retryable": self.retryable}})
    }
    fn exit_code(&self) -> i32 {
        exit_code_for(&self.code)
    }
}

fn ok_envelope(data: Value) -> Value {
    json!({"ok": true, "data": data})
}

fn apply_fields(data: Value, fields: &[String]) -> Value {
    match data {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for f in fields {
                if let Some(v) = map.get(f) {
                    out.insert(f.clone(), v.clone());
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| apply_fields(item, fields))
                .collect(),
        ),
        other => other,
    }
}

fn writeln_stdout_safe(line: &str) -> bool {
    let mut out = std::io::stdout().lock();
    if let Err(e) = writeln!(out, "{line}") {
        if e.kind() == std::io::ErrorKind::BrokenPipe {
            return false;
        }
        return false;
    }
    if let Err(e) = out.flush() {
        if e.kind() == std::io::ErrorKind::BrokenPipe {
            return false;
        }
    }
    true
}

fn build_play_params(cmd_args: &[String]) -> Value {
    let mut replace_queue = true;
    let mut input: Option<String> = None;
    for arg in cmd_args {
        match arg.as_str() {
            "--queue" | "--append" => replace_queue = false,
            "--replace" => replace_queue = true,
            other if input.is_none() => input = Some(other.to_string()),
            _ => {}
        }
    }
    match input {
        Some(s) => json!({"input": s, "replace_queue": replace_queue}),
        None => json!({"replace_queue": replace_queue}),
    }
}

fn daemon_start_payload(pid: Value, version: Value, started: bool) -> Value {
    json!({
        "running": true,
        "started": started,
        "pid": pid,
        "version": version,
    })
}

fn print_result(global: &Global, resp: &Value) -> i32 {
    let is_ok = resp.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
    if global.json {
        let shaped = if is_ok {
            let data = resp.get("data").cloned().unwrap_or(Value::Null);
            let data = match &global.fields {
                Some(fields) => apply_fields(data, fields),
                None => data,
            };
            ok_envelope(data)
        } else {
            resp.clone()
        };
        let _ = writeln_stdout_safe(&shaped.to_string());
    } else if is_ok {
        let data = resp.get("data").cloned().unwrap_or(Value::Null);
        match &data {
            Value::Object(_) => {
                if let Some(s) = data.get("state").and_then(|v| v.as_str()) {
                    println!("state: {s}");
                }
                if let Some(pos) = data.get("position_secs").and_then(|v| v.as_f64()) {
                    println!("position: {pos:.1}s");
                }
                println!(
                    "{}",
                    serde_json::to_string_pretty(&data).unwrap_or_default()
                );
            }
            Value::Array(_) => println!(
                "{}",
                serde_json::to_string_pretty(&data).unwrap_or_default()
            ),
            other => println!("{other}"),
        }
    } else {
        let code = resp
            .pointer("/error/code")
            .and_then(|v| v.as_str())
            .unwrap_or("runtime_error");
        let msg = resp
            .pointer("/error/message")
            .and_then(|v| v.as_str())
            .unwrap_or("error");
        eprintln!("error [{code}]: {}", crate::redact::redact(msg));
    }
    if is_ok {
        EXIT_OK
    } else {
        let code = resp
            .pointer("/error/code")
            .and_then(|v| v.as_str())
            .unwrap_or("runtime_error");
        exit_code_for(code)
    }
}

fn print_client_error(global: &Global, e: &ClientError) -> i32 {
    if global.json {
        println!("{}", e.envelope());
    } else {
        eprintln!("error [{}]: {}", e.code, crate::redact::redact(&e.message));
    }
    e.exit_code()
}

// ---------------------------------------------------------------------------
// Socket client + wake-on-demand
// ---------------------------------------------------------------------------

fn connect(paths: &Paths) -> std::io::Result<UnixStream> {
    UnixStream::connect(paths.socket_path())
}

fn spawn_daemon(paths: &Paths, extra_args: &[String]) -> Result<(), ClientError> {
    let exe = std::env::current_exe().map_err(|e| {
        ClientError::new(
            "runtime_error",
            format!("cannot locate ode binary: {e}"),
            false,
        )
    })?;
    paths.ensure().map_err(|e| {
        ClientError::new(
            "runtime_error",
            format!("cannot create state dirs: {e}"),
            false,
        )
    })?;
    let log_path = paths.log_path();
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| ClientError::new("runtime_error", format!("cannot open log: {e}"), true))?;
    let log_err = log
        .try_clone()
        .unwrap_or_else(|_| std::fs::File::create("/dev/null").unwrap());
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["daemon", "start", "--foreground"]);
    for a in extra_args {
        cmd.arg(a);
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(log)
        .stderr(log_err);
    #[cfg(unix)]
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.spawn()
        .map_err(|e| ClientError::new("runtime_error", format!("cannot spawn oded: {e}"), true))?;
    Ok(())
}

/// Connect, spawning the daemon (detached) if the socket is missing/stale.
/// Waits up to `timeout_ms` for readiness.
pub(crate) fn connect_waking(
    paths: &Paths,
    timeout_ms: u64,
    extra_args: &[String],
) -> Result<UnixStream, ClientError> {
    if let Ok(s) = connect(paths) {
        return Ok(s);
    }
    spawn_daemon(paths, extra_args)?;
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(100));
    loop {
        if let Ok(s) = connect(paths) {
            return Ok(s);
        }
        if Instant::now() >= deadline {
            return Err(ClientError::new(
                "runtime_error",
                "daemon did not become ready within timeout".to_string(),
                true,
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn request_raw(
    stream: &UnixStream,
    method: &str,
    params: Value,
    timeout_ms: u64,
) -> Result<Value, ClientError> {
    let read_timeout = Duration::from_millis(timeout_ms.max(30_000));
    stream.set_nonblocking(false).ok();
    stream.set_read_timeout(Some(read_timeout)).ok();
    let mut writer = BufWriter::new(
        stream
            .try_clone()
            .map_err(|e| ClientError::new("runtime_error", format!("clone socket: {e}"), true))?,
    );
    let req = json!({"method": method, "params": params});
    writeln!(writer, "{req}")
        .map_err(|e| ClientError::new("runtime_error", format!("send: {e}"), true))?;
    writer
        .flush()
        .map_err(|e| ClientError::new("runtime_error", format!("flush: {e}"), true))?;
    drop(writer);
    let mut reader = BufReader::new(
        stream
            .try_clone()
            .map_err(|e| ClientError::new("runtime_error", format!("clone socket: {e}"), true))?,
    );
    let mut line = String::new();
    let n = reader
        .read_line(&mut line)
        .map_err(|e| ClientError::new("runtime_error", format!("read reply: {e}"), true))?;
    if n == 0 {
        return Err(ClientError::new(
            "runtime_error",
            "daemon closed connection".to_string(),
            true,
        ));
    }
    serde_json::from_str(line.trim())
        .map_err(|e| ClientError::new("runtime_error", format!("bad daemon reply: {e}"), true))
}

fn daemon_request(
    paths: &Paths,
    global: &Global,
    method: &str,
    params: Value,
    wake: bool,
    daemon_extra: &[String],
) -> Result<Value, ClientError> {
    let stream = if wake {
        connect_waking(paths, global.timeout_ms, daemon_extra)?
    } else {
        connect(paths).map_err(|_| {
            ClientError::new("not_found", "daemon is not running".to_string(), false)
        })?
    };
    request_raw(&stream, method, params, global.timeout_ms)
}

// ---------------------------------------------------------------------------
// Argument parsing helpers
// ---------------------------------------------------------------------------

fn extract_globals(args: &[String]) -> (Global, Vec<String>) {
    let mut g = Global {
        json: false,
        fields: None,
        limit: None,
        timeout_ms: 5000,
    };
    let mut rest = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => {
                g.json = true;
            }
            "--fields" if i + 1 < args.len() => {
                g.fields = Some(
                    args[i + 1]
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect(),
                );
                i += 1;
            }
            "--limit" if i + 1 < args.len() => {
                g.limit = args[i + 1].parse().ok();
                i += 1;
            }
            "--timeout" if i + 1 < args.len() => {
                g.timeout_ms = args[i + 1].parse().unwrap_or(5000);
                i += 1;
            }
            other => rest.push(other.to_string()),
        }
        i += 1;
    }
    (g, rest)
}

fn usage_err(global: &Global, msg: &str) -> i32 {
    print_client_error(
        global,
        &ClientError::new("invalid_argument", msg.to_string(), false),
    )
}

fn parse_relative_or_abs(tok: &str) -> Option<Value> {
    // Returns params fragment: {"delta": x} for +/-prefixed, {"value": x} absolute.
    if let Some(rest) = tok.strip_prefix('+') {
        rest.parse::<f64>().ok().map(|v| json!({"delta": v}))
    } else if let Some(rest) = tok.strip_prefix('-') {
        rest.parse::<f64>().ok().map(|v| json!({"delta": -v}))
    } else {
        tok.parse::<f64>().ok().map(|v| json!({"value": v}))
    }
}

fn human_help() -> String {
    "ode - agent-first music client (v1)\n\
     \n\
     ode | ode ui                                    attach ratatui TUI (0 MB detached)\n\
     ode play [<url|video_id|path>] [--json]\n\
     ode pause|resume|toggle|stop|next|prev\n\
     ode seek <sec|+10|-10> | volume <0-100|+5|-5> | speed <0.5-2.0>\n\
     ode eq <flat|bass|vocal|bright|night|off|list> | normalize <on|off> | crossfade <0-12> | sleep <min|off>\n\
     ode queue ls|add|rm|mv|clear|shuffle|repeat|save\n\
     ode search \"<query>\" [--type song|album|artist|playlist|all] [--limit 20]\n\
     ode browse playlist|album|artist|moods <id|url>\n\
     ode radio [<id|url|current>] [--replace] [--count 25] | related [<id|current>]\n\
     ode mood \"<vibe>\" [--seed <id>] [--count 25]\n\
     ode for-you [--count 25] [--explore 0.2] [--mood \"<vibe>\"] [--enqueue]\n\
     ode taste status | like [current|<id>] | dislike [current|<id>] [--skip] | reset [--propose|--confirm <token>]\n\
     ode lyrics [<id|current>] | context | history [--limit 50]\n\
     ode playlist ls|show|create|add|rm-item|rename|delete\n\
     ode import spotify <url|uri> [--save-as <name>] [--auto-accept]\n\
     ode yt status|sync|likes|history|playlists|like|unlike|playlist|apply|reject\n\
     ode proposals ls | audit [--limit 50] | logs [--tail 50] | undo [--last|<id>] | local scan <path>\n\
     ode daemon [start|stop|status|pid] | status | events | help --agent\n"
        .to_string()
}

// ---------------------------------------------------------------------------
// help --agent schema
// ---------------------------------------------------------------------------

fn agent_help() -> Value {
    json!({
        "name": "ode",
        "version": env!("CARGO_PKG_VERSION"),
        "description": "Agent-first music client CLI. All commands accept --json, --fields a,b,c, --limit <n>, --timeout <ms>. Success envelope {\"ok\":true,\"data\":{...}}; error {\"ok\":false,\"error\":{\"code\",\"message\",\"retryable\"}}.",
        "exit_codes": {"0": "ok", "1": "runtime error", "2": "usage/bad args", "3": "auth required/expired", "4": "confirmation required", "5": "not found"},
        "global_flags": ["--json", "--fields <a,b,c>", "--limit <n>", "--timeout <ms>"],
        "commands": [
            {"name": "daemon", "args": "[start|stop|status|pid]", "flags": ["--foreground (hidden)", "--audio-sink <coreaudio|null> (hidden)"], "returns": {"running": "bool", "pid": "int|null"}},
            {"name": "status", "returns": ["state", "position_secs", "duration_secs", "volume", "speed", "eq", "normalize", "crossfade_secs", "repeat", "shuffle", "queue_len", "current", "rss_kb", "decoder_rss_kb", "pid"]},
            {"name": "events", "returns": "NDJSON stream of {event,ts,data}: track_changed, state_changed, queue_updated, progress (~2-4Hz), error, human_override, proposal_created, proposal_applied, sync_complete"},
            {"name": "help", "args": "--agent", "returns": "this schema"},
            {"name": "play", "args": "[<url|video_id|path>]", "returns": "status object"},
            {"name": "pause|resume|toggle|stop|next|prev", "returns": "status object"},
            {"name": "seek", "args": "<sec|+10|-10>", "returns": {"position_secs": "number"}},
            {"name": "volume", "args": "<0-100|+5|-5>", "returns": {"volume": "int 0-100"}},
            {"name": "speed", "args": "<0.5-2.0>", "returns": {"speed": "number"}},
            {"name": "eq", "args": "<flat|bass|vocal|bright|night|off|list>", "returns": {"eq": "string"} },
            {"name": "normalize", "args": "<on|off>", "returns": {"normalize": "bool"}},
            {"name": "crossfade", "args": "<0-12>", "returns": {"crossfade_secs": "number"}},
            {"name": "sleep", "args": "<minutes|off>", "returns": {"sleep_until": "int|null"}},
            {"name": "queue ls", "returns": {"items": ["{item_id,pos,track_id,origin,track}"], "total": "int"}},
            {"name": "queue add", "args": "<url|id|path> [--next]", "returns": "queue item"},
            {"name": "queue rm", "args": "<item_id>", "returns": {"removed_item_id": "int"}},
            {"name": "queue mv", "args": "<from> <to> (1-based positions)", "returns": {"from": "int", "to": "int"}},
            {"name": "queue clear", "flags": ["--played"], "returns": {"queue_len": "int"}},
            {"name": "queue shuffle", "args": "<on|off|toggle>", "returns": {"shuffle": "bool"}},
            {"name": "queue repeat", "args": "<off|one|all>", "returns": {"repeat": "string"}},
            {"name": "queue save", "args": "<name>", "returns": {"playlist_id": "int", "name": "string", "items": "int"}},
            {"name": "history", "flags": ["--limit <n>"], "returns": {"items": ["{id,track_id,started_at,ended_at,completion_ratio,skipped,actor,title,artist}"]}},
            {"name": "playlist ls", "returns": {"items": ["{id,name,source,item_count}"]}},
            {"name": "playlist show", "args": "<id|name>", "returns": {"id": "int", "name": "string", "items": "tracks"}},
            {"name": "playlist create", "args": "<name>", "returns": {"id": "int", "name": "string"}},
            {"name": "playlist add", "args": "<playlist> <url|id|path>", "returns": {"playlist_id": "int", "track": "track"}},
            {"name": "playlist rm-item", "args": "<playlist> <index 1-based>", "returns": {"removed": "bool"}},
            {"name": "playlist rename", "args": "<playlist> <new_name>", "returns": {"id": "int", "name": "string"}},
            {"name": "playlist delete", "args": "<playlist>", "flags": ["--confirm [token]"], "returns": {"deleted": "bool"}, "note": "non-empty playlists require --confirm (exit 4 without it; a proposal token is issued)"},
            {"name": "ui", "args": "", "returns": "attaches ratatui TUI over Unix socket (same as bare `ode`)"},
            {"name": "search", "args": "<query>", "flags": ["--type <song|album|artist|playlist|all>", "--limit <n>"], "returns": {"items": "search items", "continuation": "string|null"}},
            {"name": "browse", "args": "playlist|album|artist|moods <id|url>", "flags": ["--page-token <tok>", "--category <params>"], "returns": "browse page"},
            {"name": "radio", "args": "[<id|url|current>]", "flags": ["--append|--replace", "--count <n>"], "returns": {"seed": "string", "added": "int"}},
            {"name": "related", "args": "[<id|url|current>]", "flags": ["--limit <n>"], "returns": {"seed": "string", "items": "tracks"}},
            {"name": "mood", "args": "<vibe>", "flags": ["--seed <id>", "--count <n>"], "returns": {"vibe": "string", "seed": "string", "added": "int"}},
            {"name": "for-you", "args": "", "flags": ["--count <n>", "--explore <0..1>", "--mood <vibe>", "--enqueue"], "returns": {"items": "ranked tracks", "count": "int", "entropy": "number", "time_bucket": "string", "pivot_needed": "bool", "explore": "number", "enqueued": "bool"}},
            {"name": "taste status", "args": "", "returns": "taste engine status and top affinities"},
            {"name": "taste like", "args": "[current|<id>]", "returns": {"track_id": "string", "signal": "like"}},
            {"name": "taste dislike", "args": "[current|<id>]", "flags": ["--skip"], "returns": {"track_id": "string", "signal": "dislike", "skipped": "bool"}},
            {"name": "taste reset", "args": "", "flags": ["--propose", "--confirm <token>"], "returns": {"reset": "bool"}, "note": "requires --confirm <token> (exit 4 without it; a proposal token is issued)"},
            {"name": "lyrics", "args": "[<id|url|current>]", "returns": {"synced_lrc": "string|null", "plain_text": "string|null", "cached": "bool"}},
            {"name": "context", "args": "", "returns": {"track": "track", "origin": "string", "local_play_count": "int"}},
            {"name": "import spotify", "args": "<url|uri>", "flags": ["--save-as <name>", "--auto-accept"], "returns": {"matched": "list", "low_confidence": "list", "unmatched": "list", "truncated": "bool"}},
            {"name": "yt status|sync|likes|history|playlists", "flags": ["--scope likes|history|playlists|all", "--limit <n>"], "returns": "mirror/status"},
            {"name": "yt like|unlike|playlist", "flags": ["--propose"], "returns": "exit 4 with proposal token (single-action gated writes)"},
            {"name": "yt apply|reject", "args": "--confirm <token> | <token>", "returns": "applied/rejected"},
            {"name": "proposals ls", "flags": ["--status <pending|applied|rejected|expired>"], "returns": {"items": "proposals"}},
            {"name": "audit", "flags": ["--limit <n>"], "returns": {"items": "audit entries"}},
            {"name": "logs", "flags": ["--tail <n>"], "returns": {"path": "string", "count": "int", "lines": ["string"]}},
            {"name": "undo", "args": "[--last|<id>]", "returns": {"undone_audit_id": "int"}},
            {"name": "local scan", "args": "<path>", "flags": ["--limit <n>"], "returns": {"count": "int", "items": "tracks"}}
        ]
    })
}

// ---------------------------------------------------------------------------
// Main dispatch
// ---------------------------------------------------------------------------

pub fn run(args: &[String]) -> i32 {
    let (global, rest) = extract_globals(args);
    let paths = Paths::from_env();

    if rest.is_empty() {
        if global.json {
            println!("{}", ok_envelope(agent_help()));
            return EXIT_OK;
        }
        // Bare `ode` attaches the beautiful ratatui TUI (waking oded first).
        if let Err(e) = connect_waking(&paths, global.timeout_ms, &[]) {
            return print_client_error(&global, &e);
        }
        return match crate::ui::run_tui(&paths) {
            Ok(()) => EXIT_OK,
            Err(msg) => print_client_error(&global, &ClientError::new("runtime_error", msg, false)),
        };
    }

    let cmd = rest[0].as_str();
    let cmd_args: Vec<String> = rest[1..].to_vec();

    if cmd == "-V" || cmd == "--version" || cmd == "version" {
        let _ = writeln_stdout_safe(&format!("ode {}", env!("CARGO_PKG_VERSION")));
        return EXIT_OK;
    }
    if cmd == "-h" || cmd == "--help" {
        if global.json {
            let _ = writeln_stdout_safe(&ok_envelope(agent_help()).to_string());
        } else {
            print!("{}", human_help());
        }
        return EXIT_OK;
    }
    if cmd_args.iter().any(|a| a == "-h" || a == "--help") {
        let _ = writeln_stdout_safe(&format!("ode {cmd} — see `ode help` for full usage"));
        return EXIT_OK;
    }

    match cmd {
        "help" => {
            if cmd_args.iter().any(|a| a == "--agent") || global.json {
                let _ = writeln_stdout_safe(&ok_envelope(agent_help()).to_string());
            } else {
                print!("{}", human_help());
            }
            EXIT_OK
        }
        "ui" => {
            if let Err(e) = connect_waking(&paths, global.timeout_ms, &[]) {
                return print_client_error(&global, &e);
            }
            match crate::ui::run_tui(&paths) {
                Ok(()) => EXIT_OK,
                Err(msg) => {
                    print_client_error(&global, &ClientError::new("runtime_error", msg, false))
                }
            }
        }
        "daemon" => run_daemon(&global, &paths, &cmd_args),
        "events" => run_events(&global, &paths),
        "status" => run_simple(&global, &paths, "status", json!({})),
        "play" => {
            let params = build_play_params(&cmd_args);
            run_simple(&global, &paths, "play", params)
        }
        "pause" => run_simple(&global, &paths, "pause", json!({})),
        "resume" => run_simple(&global, &paths, "resume", json!({})),
        "toggle" => run_simple(&global, &paths, "toggle", json!({})),
        "stop" => run_simple(&global, &paths, "stop", json!({})),
        "next" => run_simple(&global, &paths, "next", json!({})),
        "prev" => run_simple(&global, &paths, "prev", json!({})),
        "seek" => {
            let tok = match cmd_args.first() {
                Some(t) => t.clone(),
                None => return usage_err(&global, "seek requires <sec|+10|-10>"),
            };
            let params = if let Some(rest) = tok.strip_prefix('+') {
                match rest.parse::<f64>() {
                    Ok(v) => json!({"delta": v}),
                    Err(_) => return usage_err(&global, &format!("invalid seek value: {tok}")),
                }
            } else if let Some(rest) = tok.strip_prefix('-') {
                match rest.parse::<f64>() {
                    Ok(v) => json!({"delta": -v}),
                    Err(_) => return usage_err(&global, &format!("invalid seek value: {tok}")),
                }
            } else {
                match tok.parse::<f64>() {
                    Ok(v) => json!({"sec": v}),
                    Err(_) => return usage_err(&global, &format!("invalid seek value: {tok}")),
                }
            };
            run_simple(&global, &paths, "seek", params)
        }
        "volume" => {
            let tok = match cmd_args.first() {
                Some(t) => t.clone(),
                None => return usage_err(&global, "volume requires <0-100|+5|-5>"),
            };
            let params = match parse_relative_or_abs(&tok) {
                Some(p) => {
                    // Absolute values must be integers 0-100 at the CLI edge.
                    if let Some(v) = p.get("value") {
                        let iv = v.as_f64().unwrap_or(-1.0);
                        if iv < 0.0 || iv > 100.0 || iv.fract() != 0.0 {
                            return usage_err(&global, "volume must be 0-100 or a +/- delta");
                        }
                        json!({"value": iv as i64})
                    } else if let Some(d) = p.get("delta") {
                        json!({"delta": d.as_f64().unwrap() as i64})
                    } else {
                        p
                    }
                }
                None => return usage_err(&global, &format!("invalid volume value: {tok}")),
            };
            run_simple(&global, &paths, "volume", params)
        }
        "speed" => {
            let tok = match cmd_args.first().and_then(|t| t.parse::<f64>().ok()) {
                Some(v) => v,
                None => return usage_err(&global, "speed requires a number 0.5-2.0"),
            };
            if !(0.5..=2.0).contains(&tok) {
                return usage_err(&global, "speed must be between 0.5 and 2.0");
            }
            run_simple(&global, &paths, "speed", json!({"value": tok}))
        }
        "eq" => {
            let tok = match cmd_args.first() {
                Some(t) => t.clone(),
                None => return usage_err(&global, "eq requires <preset|off|list>"),
            };
            run_simple(&global, &paths, "eq", json!({"preset": tok}))
        }
        "normalize" => {
            let tok = match cmd_args.first() {
                Some(t) => t.clone(),
                None => return usage_err(&global, "normalize requires <on|off>"),
            };
            if tok != "on" && tok != "off" {
                return usage_err(&global, "normalize requires on|off");
            }
            run_simple(&global, &paths, "normalize", json!({"value": tok}))
        }
        "crossfade" => {
            let tok = match cmd_args.first().and_then(|t| t.parse::<f64>().ok()) {
                Some(v) => v,
                None => return usage_err(&global, "crossfade requires seconds 0-12"),
            };
            if !(0.0..=12.0).contains(&tok) {
                return usage_err(&global, "crossfade must be between 0 and 12");
            }
            run_simple(&global, &paths, "crossfade", json!({"value": tok}))
        }
        "sleep" => {
            let tok = match cmd_args.first() {
                Some(t) => t.clone(),
                None => return usage_err(&global, "sleep requires <minutes|off>"),
            };
            let params = if tok == "off" {
                json!({"minutes": null})
            } else {
                match tok.parse::<f64>() {
                    Ok(v) if v > 0.0 => json!({"minutes": v}),
                    _ => return usage_err(&global, "sleep requires minutes > 0 or off"),
                }
            };
            run_simple(&global, &paths, "sleep", params)
        }
        "queue" => run_queue(&global, &paths, &cmd_args),
        "history" => {
            let limit = global.limit.unwrap_or(50);
            run_simple(&global, &paths, "history", json!({"limit": limit}))
        }
        "playlist" => run_playlist(&global, &paths, &cmd_args),
        "search" => {
            let query = match cmd_args.first() {
                Some(q) => q.clone(),
                None => return usage_err(&global, "search requires <query>"),
            };
            let filter = flag_value(&cmd_args, "--type").unwrap_or_else(|| "song".to_string());
            let limit = global.limit.unwrap_or(20);
            run_simple(
                &global,
                &paths,
                "search",
                json!({"query": query, "type": filter, "limit": limit}),
            )
        }
        "browse" => {
            let sub = cmd_args.first().map(|s| s.as_str()).unwrap_or("");
            match sub {
                "playlist" => {
                    let id = cmd_args.get(1).cloned().unwrap_or_default();
                    let tok = flag_value(&cmd_args, "--page-token");
                    run_simple(
                        &global,
                        &paths,
                        "browse.playlist",
                        json!({"id": id, "page_token": tok}),
                    )
                }
                "album" => {
                    let id = cmd_args.get(1).cloned().unwrap_or_default();
                    run_simple(&global, &paths, "browse.album", json!({"id": id}))
                }
                "artist" => {
                    let id = cmd_args.get(1).cloned().unwrap_or_default();
                    run_simple(&global, &paths, "browse.artist", json!({"id": id}))
                }
                "moods" => {
                    let cat = flag_value(&cmd_args, "--category");
                    run_simple(&global, &paths, "browse.moods", json!({"category": cat}))
                }
                _ => usage_err(&global, "browse requires playlist|album|artist|moods <id>"),
            }
        }
        "radio" => {
            let id = cmd_args.iter().find(|a| !a.starts_with("--")).cloned();
            let replace = cmd_args.iter().any(|a| a == "--replace");
            let count = flag_value(&cmd_args, "--count")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(25);
            run_simple(
                &global,
                &paths,
                "radio",
                json!({"id": id, "replace": replace, "count": count}),
            )
        }
        "related" => {
            let id = cmd_args.iter().find(|a| !a.starts_with("--")).cloned();
            let limit = global.limit.unwrap_or(20);
            run_simple(
                &global,
                &paths,
                "related",
                json!({"id": id, "limit": limit}),
            )
        }
        "mood" => {
            let vibe = match cmd_args.first() {
                Some(v) => v.clone(),
                None => return usage_err(&global, "mood requires <vibe>"),
            };
            let seed = flag_value(&cmd_args, "--seed");
            let count = flag_value(&cmd_args, "--count")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(25);
            run_simple(
                &global,
                &paths,
                "mood",
                json!({"vibe": vibe, "seed": seed, "count": count}),
            )
        }
        "for-you" => {
            let count = flag_value(&cmd_args, "--count")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(25);
            let explore = flag_value(&cmd_args, "--explore")
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.20);
            let mood = flag_value(&cmd_args, "--mood");
            let enqueue = cmd_args.iter().any(|a| a == "--enqueue");
            run_simple(
                &global,
                &paths,
                "for_you",
                json!({"count": count, "explore": explore, "mood": mood, "enqueue": enqueue}),
            )
        }
        "taste" => match cmd_args.first().map(|s| s.as_str()) {
            Some("status") => run_simple(&global, &paths, "taste.status", json!({})),
            Some("like") => {
                let id = cmd_args.get(1).filter(|s| !s.starts_with("--")).cloned();
                run_simple(&global, &paths, "taste.like", json!({"id": id}))
            }
            Some("dislike") => {
                let id = cmd_args.get(1).filter(|s| !s.starts_with("--")).cloned();
                let skip = cmd_args.iter().any(|a| a == "--skip");
                run_simple(
                    &global,
                    &paths,
                    "taste.dislike",
                    json!({"id": id, "skip": skip}),
                )
            }
            Some("reset") => {
                let confirm = flag_value(&cmd_args, "--confirm");
                run_simple(&global, &paths, "taste.reset", json!({"confirm": confirm}))
            }
            _ => usage_err(
                &global,
                "taste requires 'status', 'like', 'dislike', or 'reset'",
            ),
        },
        "lyrics" => {
            let id = cmd_args.iter().find(|a| !a.starts_with("--")).cloned();
            run_simple(&global, &paths, "lyrics", json!({"id": id}))
        }
        "context" => run_simple(&global, &paths, "context", json!({})),
        "import" => {
            if cmd_args.first().map(|s| s.as_str()) != Some("spotify") {
                return usage_err(&global, "import requires 'spotify <url|uri>'");
            }
            let url = match cmd_args.get(1) {
                Some(u) => u.clone(),
                None => return usage_err(&global, "import spotify requires <url|uri>"),
            };
            let save_as = flag_value(&cmd_args, "--save-as");
            let auto_accept = cmd_args.iter().any(|a| a == "--auto-accept");
            let mut sp_global = global.clone();
            sp_global.timeout_ms = sp_global.timeout_ms.max(120_000);
            run_simple(
                &sp_global,
                &paths,
                "import.spotify",
                json!({"url": url, "save_as": save_as, "auto_accept": auto_accept}),
            )
        }
        "local" => {
            if cmd_args.first().map(|s| s.as_str()) != Some("scan") {
                return usage_err(&global, "local requires 'scan <path>'");
            }
            let path = match cmd_args.get(1) {
                Some(p) => p.clone(),
                None => return usage_err(&global, "local scan requires <path>"),
            };
            let limit = global.limit.unwrap_or(500);
            run_simple(
                &global,
                &paths,
                "local.scan",
                json!({"path": path, "limit": limit}),
            )
        }
        "yt" => run_yt(&global, &paths, &cmd_args),
        "proposals" => {
            let status = flag_value(&cmd_args, "--status");
            let limit = global.limit.unwrap_or(50);
            run_simple(
                &global,
                &paths,
                "proposals.ls",
                json!({"status": status, "limit": limit}),
            )
        }
        "logs" => {
            let tail = flag_value(&cmd_args, "--tail")
                .and_then(|s| s.parse::<usize>().ok())
                .or_else(|| global.limit.map(|n| n as usize))
                .unwrap_or(50);
            let lines = crate::config::read_log_tail(&paths, tail);
            let log_path = paths.log_path().to_string_lossy().into_owned();
            if global.json {
                println!(
                    "{}",
                    ok_envelope(json!({ "path": log_path, "count": lines.len(), "lines": lines }))
                );
            } else if lines.is_empty() {
                println!("(no log entries at {log_path})");
            } else {
                for l in lines {
                    println!("{l}");
                }
            }
            EXIT_OK
        }
        "audit" => {
            let limit = global.limit.unwrap_or(50);
            run_simple(&global, &paths, "audit", json!({"limit": limit}))
        }
        "undo" => {
            let id = cmd_args
                .iter()
                .find(|a| *a != "--last" && !a.starts_with("--"))
                .and_then(|s| s.parse::<i64>().ok());
            run_simple(&global, &paths, "undo", json!({"id": id}))
        }
        _ => usage_err(
            &global,
            &format!("unknown command: {cmd} (try `ode help --agent`)"),
        ),
    }
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    let mut i = 0;
    while i + 1 < args.len() {
        if args[i] == flag {
            return Some(args[i + 1].clone());
        }
        i += 1;
    }
    None
}

fn run_yt(global: &Global, paths: &Paths, args: &[String]) -> i32 {
    let sub = args.first().map(|s| s.as_str()).unwrap_or("");
    let limit = global.limit.unwrap_or(50);
    match sub {
        "status" => run_simple(global, paths, "yt.status", json!({})),
        "sync" => {
            let scope = flag_value(args, "--scope").unwrap_or_else(|| "all".to_string());
            run_simple(global, paths, "yt.sync", json!({"scope": scope}))
        }
        "likes" => run_simple(global, paths, "yt.likes", json!({"limit": limit})),
        "history" => run_simple(global, paths, "yt.history", json!({"limit": limit})),
        "playlists" => run_simple(global, paths, "yt.playlists", json!({"limit": limit})),
        "like" => {
            let vid = match args.get(1) {
                Some(v) => v.clone(),
                None => return usage_err(global, "yt like requires <video_id>"),
            };
            run_simple(
                global,
                paths,
                "yt.propose",
                json!({"action": "yt_like", "target": {"video_id": vid}, "reason": "yt like"}),
            )
        }
        "unlike" => {
            let vid = match args.get(1) {
                Some(v) => v.clone(),
                None => return usage_err(global, "yt unlike requires <video_id>"),
            };
            run_simple(
                global,
                paths,
                "yt.propose",
                json!({"action": "yt_unlike", "target": {"video_id": vid}, "reason": "yt unlike"}),
            )
        }
        "playlist" => match args.get(1).map(|s| s.as_str()) {
            Some("create") => {
                let title = args.get(2).cloned().unwrap_or_default();
                let desc = flag_value(args, "--desc");
                run_simple(
                    global,
                    paths,
                    "yt.propose",
                    json!({"action": "yt_playlist_create", "target": {"title": title, "description": desc}, "reason": "yt playlist create"}),
                )
            }
            Some("add") => {
                let pid = args.get(2).cloned().unwrap_or_default();
                let vid = args.get(3).cloned().unwrap_or_default();
                run_simple(
                    global,
                    paths,
                    "yt.propose",
                    json!({"action": "yt_playlist_add", "target": {"playlist_id": pid, "video_id": vid}, "reason": "yt playlist add"}),
                )
            }
            Some("rm") => {
                let pid = args.get(2).cloned().unwrap_or_default();
                let sid = args.get(3).cloned().unwrap_or_default();
                run_simple(
                    global,
                    paths,
                    "yt.propose",
                    json!({"action": "yt_playlist_rm", "target": {"playlist_id": pid, "set_video_id": sid}, "reason": "yt playlist rm"}),
                )
            }
            _ => usage_err(global, "yt playlist requires create|add|rm"),
        },
        "apply" => {
            let tok = match flag_value(args, "--confirm") {
                Some(t) => t,
                None => return usage_err(global, "yt apply requires --confirm <token>"),
            };
            run_simple(global, paths, "yt.apply", json!({"token": tok}))
        }
        "reject" => {
            let tok = match args.get(1) {
                Some(t) => t.clone(),
                None => return usage_err(global, "yt reject requires <token>"),
            };
            run_simple(global, paths, "yt.reject", json!({"token": tok}))
        }
        _ => usage_err(
            global,
            "yt requires status|sync|likes|history|playlists|like|unlike|playlist|apply|reject",
        ),
    }
}

fn run_simple(global: &Global, paths: &Paths, method: &str, params: Value) -> i32 {
    match daemon_request(paths, global, method, params, true, &[]) {
        Ok(resp) => print_result(global, &resp),
        Err(e) => print_client_error(global, &e),
    }
}

fn run_events(global: &Global, paths: &Paths) -> i32 {
    let stream = match connect_waking(paths, global.timeout_ms, &[]) {
        Ok(s) => s,
        Err(e) => return print_client_error(global, &e),
    };
    let mut writer = BufWriter::new(match stream.try_clone() {
        Ok(s) => s,
        Err(e) => {
            return print_client_error(
                global,
                &ClientError::new("runtime_error", format!("clone socket: {e}"), true),
            )
        }
    });
    if writeln!(
        writer,
        "{}",
        json!({"method": "events.subscribe", "params": {}})
    )
    .is_err()
    {
        return print_client_error(
            global,
            &ClientError::new("runtime_error", "send subscribe failed".to_string(), true),
        );
    }
    if writer.flush().is_err() {
        return print_client_error(
            global,
            &ClientError::new("runtime_error", "flush subscribe failed".to_string(), true),
        );
    }
    drop(writer);
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    // First line is the subscribe ack.
    match reader.read_line(&mut line) {
        Ok(0) | Err(_) => {
            return print_client_error(
                global,
                &ClientError::new(
                    "runtime_error",
                    "daemon closed events stream".to_string(),
                    true,
                ),
            )
        }
        Ok(_) => {}
    }
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => return EXIT_OK,
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if global.json {
                    if !writeln_stdout_safe(trimmed) {
                        return EXIT_OK;
                    }
                } else {
                    let formatted = match serde_json::from_str::<Value>(trimmed) {
                        Ok(v) => {
                            let ev = v.get("event").and_then(|x| x.as_str()).unwrap_or("?");
                            format!("[{ev}] {}", v.get("data").cloned().unwrap_or(Value::Null))
                        }
                        Err(_) => trimmed.to_string(),
                    };
                    if !writeln_stdout_safe(&formatted) {
                        return EXIT_OK;
                    }
                }
            }
            Err(_) => return EXIT_OK,
        }
    }
}

fn run_daemon(global: &Global, paths: &Paths, args: &[String]) -> i32 {
    let sub = args.first().map(|s| s.as_str()).unwrap_or("status");
    // Hidden flags.
    let mut audio_sink: Option<String> = None;
    let mut idle_timeout: Option<String> = None;
    let mut foreground = false;
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--audio-sink" if i + 1 < args.len() => {
                audio_sink = Some(args[i + 1].clone());
                i += 2;
                continue;
            }
            "--idle-timeout" if i + 1 < args.len() => {
                idle_timeout = Some(args[i + 1].clone());
                i += 2;
                continue;
            }
            "--foreground" => {
                foreground = true;
                i += 1;
                continue;
            }
            other => positional.push(other.to_string()),
        }
        i += 1;
    }
    let sub = positional.first().map(|s| s.as_str()).unwrap_or(sub);

    match sub {
        "start" => {
            if foreground {
                // Should be intercepted in main.rs; be forgiving here.
                let cfg = crate::daemon::DaemonConfig {
                    paths: paths.clone(),
                    idle_timeout_secs: idle_timeout
                        .and_then(|v| v.parse().ok())
                        .unwrap_or_else(crate::config::idle_timeout_secs),
                    audio_sink: audio_sink.unwrap_or_else(crate::config::audio_sink),
                };
                return match crate::daemon::run_foreground(cfg) {
                    Ok(()) => EXIT_OK,
                    Err(e) => {
                        let ce = ClientError::new("runtime_error", e, false);
                        print_client_error(global, &ce)
                    }
                };
            }
            // Already running?
            if let Ok(resp) = daemon_request(paths, global, "ping", json!({}), false, &[]) {
                let pid = resp.pointer("/data/pid").cloned().unwrap_or(Value::Null);
                let version = resp
                    .pointer("/data/version")
                    .cloned()
                    .unwrap_or_else(|| json!(env!("CARGO_PKG_VERSION")));
                return print_result(
                    global,
                    &ok_envelope(daemon_start_payload(pid, version, false)),
                );
            }
            let mut extra: Vec<String> = Vec::new();
            if let Some(sink) = &audio_sink {
                extra.push("--audio-sink".to_string());
                extra.push(sink.clone());
            }
            if let Some(idle) = &idle_timeout {
                extra.push("--idle-timeout".to_string());
                extra.push(idle.clone());
            }
            match connect_waking(paths, global.timeout_ms, &extra) {
                Ok(stream) => match request_raw(&stream, "ping", json!({}), global.timeout_ms) {
                    Ok(resp) => {
                        let pid = resp.pointer("/data/pid").cloned().unwrap_or(Value::Null);
                        let version = resp
                            .pointer("/data/version")
                            .cloned()
                            .unwrap_or_else(|| json!(env!("CARGO_PKG_VERSION")));
                        print_result(
                            global,
                            &ok_envelope(daemon_start_payload(pid, version, true)),
                        )
                    }
                    Err(e) => print_client_error(global, &e),
                },
                Err(e) => print_client_error(global, &e),
            }
        }
        "stop" => match daemon_request(paths, global, "daemon.shutdown", json!({}), false, &[]) {
            Ok(resp) => {
                if resp.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                    print_result(global, &ok_envelope(json!({"stopped": true})))
                } else {
                    print_result(global, &resp)
                }
            }
            Err(_) => {
                // Not running is a successful stop from the caller's view.
                print_result(
                    global,
                    &ok_envelope(json!({"stopped": false, "running": false})),
                )
            }
        },
        "status" => match daemon_request(paths, global, "daemon.info", json!({}), false, &[]) {
            Ok(resp) => {
                if resp.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                    let mut data = resp.get("data").cloned().unwrap_or(Value::Null);
                    if let Some(obj) = data.as_object_mut() {
                        obj.insert("running".to_string(), json!(true));
                    }
                    print_result(global, &ok_envelope(data))
                } else {
                    print_result(global, &resp)
                }
            }
            Err(_) => print_result(global, &ok_envelope(json!({"running": false, "pid": null}))),
        },
        "pid" => match daemon_request(paths, global, "ping", json!({}), false, &[]) {
            Ok(resp) => {
                let pid = resp.pointer("/data/pid").cloned().unwrap_or(Value::Null);
                print_result(global, &ok_envelope(json!({"pid": pid})))
            }
            Err(_) => print_result(global, &ok_envelope(json!({"pid": null}))),
        },
        _ => usage_err(
            global,
            &format!("unknown daemon subcommand: {sub} (start|stop|status|pid)"),
        ),
    }
}

fn run_queue(global: &Global, paths: &Paths, args: &[String]) -> i32 {
    let sub = match args.first() {
        Some(s) => s.as_str(),
        None => {
            return usage_err(
                global,
                "queue requires a subcommand (ls|add|rm|mv|clear|shuffle|repeat|save)",
            )
        }
    };
    match sub {
        "ls" => {
            let limit = global.limit.unwrap_or(50);
            run_simple(global, paths, "queue.ls", json!({"limit": limit}))
        }
        "add" => {
            let input = match args.get(1) {
                Some(s) => s.clone(),
                None => return usage_err(global, "queue add requires <url|id|path>"),
            };
            let next = args.iter().any(|a| a == "--next");
            run_simple(
                global,
                paths,
                "queue.add",
                json!({"input": input, "next": next}),
            )
        }
        "rm" => {
            let sel = match args.get(1).and_then(|s| s.parse::<i64>().ok()) {
                Some(v) => v,
                None => return usage_err(global, "queue rm requires a numeric item_id"),
            };
            run_simple(global, paths, "queue.rm", json!({"item_id": sel}))
        }
        "mv" => {
            let from = match args.get(1).and_then(|s| s.parse::<i64>().ok()) {
                Some(v) => v,
                None => return usage_err(global, "queue mv requires <from> <to>"),
            };
            let to = match args.get(2).and_then(|s| s.parse::<i64>().ok()) {
                Some(v) => v,
                None => return usage_err(global, "queue mv requires <from> <to>"),
            };
            run_simple(global, paths, "queue.mv", json!({"from": from, "to": to}))
        }
        "clear" => {
            let played = args.iter().any(|a| a == "--played");
            run_simple(global, paths, "queue.clear", json!({"played": played}))
        }
        "shuffle" => {
            let mode = args.get(1).cloned().unwrap_or_else(|| "toggle".to_string());
            if mode != "on" && mode != "off" && mode != "toggle" {
                return usage_err(global, "queue shuffle requires on|off|toggle");
            }
            run_simple(global, paths, "queue.shuffle", json!({"mode": mode}))
        }
        "repeat" => {
            let mode = match args.get(1).map(|s| s.as_str()) {
                Some("off") | Some("one") | Some("all") => args[1].clone(),
                _ => return usage_err(global, "queue repeat requires off|one|all"),
            };
            run_simple(global, paths, "queue.repeat", json!({"mode": mode}))
        }
        "save" => {
            // Name may contain spaces if quoted by the shell; join the rest.
            let name = args[1..]
                .iter()
                .filter(|a| !a.starts_with("--"))
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            if name.is_empty() {
                return usage_err(global, "queue save requires a playlist name");
            }
            run_simple(global, paths, "queue.save", json!({"name": name}))
        }
        _ => usage_err(global, &format!("unknown queue subcommand: {sub}")),
    }
}

fn run_playlist(global: &Global, paths: &Paths, args: &[String]) -> i32 {
    let sub = match args.first() {
        Some(s) => s.as_str(),
        None => {
            return usage_err(
                global,
                "playlist requires a subcommand (ls|show|create|add|rm-item|rename|delete)",
            )
        }
    };
    match sub {
        "ls" => run_simple(global, paths, "playlist.ls", json!({})),
        "show" => {
            let sel = match args.get(1) {
                Some(s) => s.clone(),
                None => return usage_err(global, "playlist show requires <id|name>"),
            };
            let limit = global.limit.unwrap_or(200);
            run_simple(
                global,
                paths,
                "playlist.show",
                json!({"playlist": sel, "limit": limit}),
            )
        }
        "create" => {
            let name = args[1..]
                .iter()
                .filter(|a| !a.starts_with("--"))
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            if name.is_empty() {
                return usage_err(global, "playlist create requires a name");
            }
            run_simple(global, paths, "playlist.create", json!({"name": name}))
        }
        "add" => {
            let pl = match args.get(1) {
                Some(s) => s.clone(),
                None => return usage_err(global, "playlist add requires <playlist> <url|id|path>"),
            };
            let input = match args.get(2) {
                Some(s) => s.clone(),
                None => return usage_err(global, "playlist add requires <playlist> <url|id|path>"),
            };
            run_simple(
                global,
                paths,
                "playlist.add",
                json!({"playlist": pl, "input": input}),
            )
        }
        "rm-item" => {
            let pl = match args.get(1) {
                Some(s) => s.clone(),
                None => return usage_err(global, "playlist rm-item requires <playlist> <index>"),
            };
            let idx = match args.get(2).and_then(|s| s.parse::<i64>().ok()) {
                Some(v) => v,
                None => return usage_err(global, "playlist rm-item requires a numeric index"),
            };
            run_simple(
                global,
                paths,
                "playlist.rm-item",
                json!({"playlist": pl, "index": idx}),
            )
        }
        "rename" => {
            let pl = match args.get(1) {
                Some(s) => s.clone(),
                None => return usage_err(global, "playlist rename requires <playlist> <new_name>"),
            };
            let new_name = args[2..]
                .iter()
                .filter(|a| !a.starts_with("--"))
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            if new_name.is_empty() {
                return usage_err(global, "playlist rename requires <playlist> <new_name>");
            }
            run_simple(
                global,
                paths,
                "playlist.rename",
                json!({"playlist": pl, "new_name": new_name}),
            )
        }
        "delete" => {
            let pl = match args.get(1) {
                Some(s) => s.clone(),
                None => return usage_err(global, "playlist delete requires <playlist>"),
            };
            // --confirm may be bare or followed by a token.
            let mut confirm: Option<Value> = None;
            let mut idx = 0;
            while idx < args.len() {
                if args[idx] == "--confirm" {
                    if idx + 1 < args.len() && !args[idx + 1].starts_with("--") {
                        confirm = Some(json!(args[idx + 1].clone()));
                    } else {
                        confirm = Some(json!(true));
                    }
                    break;
                }
                idx += 1;
            }
            let params = match confirm {
                Some(c) => json!({"playlist": pl, "confirm": c}),
                None => json!({"playlist": pl}),
            };
            run_simple(global, paths, "playlist.delete", params)
        }
        _ => usage_err(global, &format!("unknown playlist subcommand: {sub}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_filtering_keeps_only_listed() {
        let data = json!({"state": "playing", "volume": 80, "secret": "x"});
        let out = apply_fields(data, &["state".to_string(), "volume".to_string()]);
        assert_eq!(out.get("state").unwrap(), "playing");
        assert!(out.get("secret").is_none());
    }

    #[test]
    fn exit_codes_map() {
        assert_eq!(exit_code_for("invalid_argument"), EXIT_USAGE);
        assert_eq!(exit_code_for("confirmation_required"), EXIT_CONFIRM);
        assert_eq!(exit_code_for("not_found"), EXIT_NOT_FOUND);
        assert_eq!(exit_code_for("auth_expired"), EXIT_AUTH);
        assert_eq!(exit_code_for("missing_binary"), EXIT_RUNTIME);
    }

    #[test]
    fn agent_help_is_json_object() {
        let h = agent_help();
        assert!(h.get("commands").unwrap().as_array().unwrap().len() >= 20);
    }

    #[test]
    fn play_params_replace_by_default_and_respect_append() {
        let p = build_play_params(&["late night jazz".to_string()]);
        assert_eq!(p["input"], "late night jazz");
        assert_eq!(p["replace_queue"], true);

        let p2 = build_play_params(&["--append".to_string(), "song".to_string()]);
        assert_eq!(p2["input"], "song");
        assert_eq!(p2["replace_queue"], false);

        let p3 = build_play_params(&["--queue".to_string(), "song".to_string()]);
        assert_eq!(p3["replace_queue"], false);
    }

    #[test]
    fn daemon_start_payload_has_consistent_keys() {
        let started = daemon_start_payload(json!(123), json!("0.1.0"), true);
        let running = daemon_start_payload(json!(123), json!("0.1.0"), false);
        for key in ["running", "started", "pid", "version"] {
            assert!(started.get(key).is_some());
            assert!(running.get(key).is_some());
        }
        assert_eq!(started["started"], true);
        assert_eq!(running["started"], false);
    }
}
