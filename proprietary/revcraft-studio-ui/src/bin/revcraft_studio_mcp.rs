#![forbid(unsafe_code)]
//! AI-Agent-Native Stdio MCP Server & CLI (`revcraft-studio-mcp`) for RevCraft Studio.
//!
//! Modes:
//! - `revcraft-studio-mcp serve-stdio [--data-dir <dir>] [--open-file <path.ifc|.rvt>] [--actor <name>] [--read-only]`
//!   Runs an MCP `2025-03-26` JSON-RPC 2.0 server over stdin/stdout (logs strictly to stderr).
//! - `revcraft-studio-mcp cli tools`
//!   Lists all 360 typed BIM & engineering MCP tools with JSON Schema Draft 2020-12 input schemas.
//! - `revcraft-studio-mcp cli call <tool_name> [--json <args>] [--data-dir <dir>] [--open-file <path>] [--actor <name>] [--read-only]`
//!   Executes a single BIM MCP tool directly from the shell and prints structured JSON to stdout.

use std::io::Read;
use std::path::{Path, PathBuf};

use revcraft_cloud_workshare::Role;
use revcraft_cloud_workshare::auth::AuthConfig;
use revcraft_cloud_workshare::blob_store::SnapshotBlobStore;
use revcraft_cloud_workshare::sqlite_store::SqliteWorkshareStore;
use revcraft_studio_ui::{
    DEFAULT_STUDIO_PROJECT_ID, MAX_IMPORT_BYTES, MAX_STUDIO_BODY_BYTES, StudioState, handle_mcp_jsonrpc, list_mcp_tools,
};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};

#[derive(Debug, Clone, PartialEq, Eq)]
enum McpCommand {
    Help,
    ServeStdio { data_dir: PathBuf, open_file: Option<PathBuf>, actor: String, read_only: bool },
    CliTools,
    CliCall { tool_name: String, args_json: String, data_dir: PathBuf, open_file: Option<PathBuf>, actor: String, read_only: bool },
}

fn validate_actor_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 || trimmed.chars().any(char::is_control) {
        return Err("invalid --actor name (must be 1..=64 printable chars)".to_string());
    }
    Ok(trimmed.to_string())
}

fn is_forbidden_secret_flag(arg: &str) -> bool {
    let lower = arg.to_ascii_lowercase();
    ["--secret", "--token", "--api-key", "--jwt", "--password"]
        .iter()
        .any(|prefix| lower == *prefix || lower.starts_with(&format!("{prefix}=")) || lower.starts_with(&format!("{prefix}-")))
}

fn parse_mcp_args(args: &[String]) -> Result<McpCommand, String> {
    if args.iter().any(|a| is_forbidden_secret_flag(a)) {
        return Err("secrets and tokens must never be passed via CLI flags (use REVCRAFT_JWT_SECRET env var)".to_string());
    }
    let Some(first) = args.first().map(String::as_str) else {
        return Ok(McpCommand::Help);
    };
    if matches!(first, "--help" | "-h" | "help") {
        return Ok(McpCommand::Help);
    }

    match first {
        "serve-stdio" => {
            let mut data_dir = PathBuf::from("./revcraft-studio-mcp-data");
            let mut open_file = None;
            let mut actor = "mcp-agent".to_string();
            let mut read_only = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--help" | "-h" => return Ok(McpCommand::Help),
                    "--read-only" => read_only = true,
                    "--data-dir" => {
                        i += 1;
                        let raw = args.get(i).ok_or_else(|| "--data-dir requires a path".to_string())?;
                        data_dir = PathBuf::from(raw);
                    }
                    "--open-file" => {
                        i += 1;
                        let raw = args.get(i).ok_or_else(|| "--open-file requires a .ifc or .rvt path".to_string())?;
                        open_file = Some(PathBuf::from(raw));
                    }
                    "--actor" => {
                        i += 1;
                        let raw = args.get(i).ok_or_else(|| "--actor requires a username".to_string())?;
                        actor = validate_actor_name(raw)?;
                    }
                    other => return Err(format!("unknown serve-stdio flag '{other}' (use --help)")),
                }
                i += 1;
            }
            Ok(McpCommand::ServeStdio { data_dir, open_file, actor, read_only })
        }
        "cli" => {
            let Some(sub) = args.get(1).map(String::as_str) else {
                return Err("cli requires a subcommand: 'tools' or 'call <tool_name>'".to_string());
            };
            match sub {
                "tools" => Ok(McpCommand::CliTools),
                "call" => {
                    let tool_name =
                        args.get(2).filter(|s| !s.starts_with('-')).ok_or_else(|| "cli call requires <tool_name>".to_string())?.clone();
                    let mut args_json = "{}".to_string();
                    let mut data_dir = PathBuf::from("./revcraft-studio-mcp-data");
                    let mut open_file = None;
                    let mut actor = "mcp-cli".to_string();
                    let mut read_only = false;
                    let mut i = 3;
                    while i < args.len() {
                        match args[i].as_str() {
                            "--help" | "-h" => return Ok(McpCommand::Help),
                            "--read-only" => read_only = true,
                            "--json" => {
                                i += 1;
                                args_json = args.get(i).ok_or_else(|| "--json requires a JSON object string".to_string())?.clone();
                            }
                            "--data-dir" => {
                                i += 1;
                                let raw = args.get(i).ok_or_else(|| "--data-dir requires a path".to_string())?;
                                data_dir = PathBuf::from(raw);
                            }
                            "--open-file" => {
                                i += 1;
                                let raw = args.get(i).ok_or_else(|| "--open-file requires a .ifc or .rvt path".to_string())?;
                                open_file = Some(PathBuf::from(raw));
                            }
                            "--actor" => {
                                i += 1;
                                let raw = args.get(i).ok_or_else(|| "--actor requires a username".to_string())?;
                                actor = validate_actor_name(raw)?;
                            }
                            other => return Err(format!("unknown cli call flag '{other}' (use --help)")),
                        }
                        i += 1;
                    }
                    Ok(McpCommand::CliCall { tool_name, args_json, data_dir, open_file, actor, read_only })
                }
                other => Err(format!("unknown cli subcommand '{other}' (expected 'tools' or 'call')")),
            }
        }
        other => Err(format!("unknown command '{other}' (expected 'serve-stdio' or 'cli'; use --help)")),
    }
}

fn generate_ephemeral_auth(env_secret: Option<String>) -> Result<AuthConfig, String> {
    if let Some(raw) = env_secret {
        return AuthConfig::new(raw.into_bytes()).map_err(|e| format!("invalid REVCRAFT_JWT_SECRET: {e}"));
    }
    let rng = SystemRandom::new();
    let mut secret = [0u8; 32];
    rng.fill(&mut secret).map_err(|_| "CSPRNG failure generating MCP JWT secret".to_string())?;
    AuthConfig::new(secret.to_vec()).map_err(|e| format!("MCP auth init failed: {e}"))
}

fn detect_import_format(path: &Path) -> Result<&'static str, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "ifc" => Ok("ifc"),
        "rvt" => Ok("rvt"),
        other => Err(format!("unsupported --open-file extension '.{other}' (expected .ifc or .rvt)")),
    }
}

fn open_regular_file_no_follow(path: &Path) -> Result<std::fs::File, String> {
    let lmeta = std::fs::symlink_metadata(path).map_err(|e| format!("failed to stat {}: {e}", path.display()))?;
    if lmeta.file_type().is_symlink() {
        return Err(format!("--open-file must not be a symlink: {}", path.display()));
    }
    if !lmeta.is_file() {
        return Err(format!("--open-file path is not a regular file: {}", path.display()));
    }
    if lmeta.len() > MAX_IMPORT_BYTES as u64 {
        return Err(format!("--open-file exceeds {MAX_IMPORT_BYTES} byte limit ({} bytes)", lmeta.len()));
    }

    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(all(unix, target_os = "linux", any(target_arch = "x86_64", target_arch = "x86")))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NOFOLLOW (0o400000) | O_NONBLOCK (0o4000) on Linux x86/x86_64.
        opts.custom_flags(0o400000 | 0o4000);
    }
    #[cfg(all(unix, target_os = "linux", target_arch = "aarch64"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NOFOLLOW (0o100000) | O_NONBLOCK (0o4000) on Linux aarch64.
        opts.custom_flags(0o100000 | 0o4000);
    }
    #[cfg(all(unix, target_os = "macos"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NOFOLLOW (0x0100) | O_NONBLOCK (0x0004) on macOS.
        opts.custom_flags(0x0100 | 0x0004);
    }

    let file = opts.open(path).map_err(|e| format!("failed to open {}: {e}", path.display()))?;
    let fd_meta = file.metadata().map_err(|e| format!("failed to fstat {}: {e}", path.display()))?;
    if !fd_meta.is_file() {
        return Err(format!("--open-file descriptor is not a regular file: {}", path.display()));
    }
    if fd_meta.len() > MAX_IMPORT_BYTES as u64 {
        return Err(format!("--open-file exceeds {MAX_IMPORT_BYTES} byte limit ({} bytes)", fd_meta.len()));
    }
    Ok(file)
}

fn preload_startup_file(state: &StudioState, path: &Path, actor: &str) -> Result<usize, String> {
    let fmt = detect_import_format(path)?;
    let file = open_regular_file_no_follow(path)?;
    let cap = file.metadata().map(|m| (m.len() as usize).min(MAX_IMPORT_BYTES)).unwrap_or(0);
    let mut bytes = Vec::with_capacity(cap);
    file.take((MAX_IMPORT_BYTES + 1) as u64).read_to_end(&mut bytes).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    if bytes.len() > MAX_IMPORT_BYTES {
        return Err(format!("--open-file exceeds {MAX_IMPORT_BYTES} byte limit"));
    }
    let filename = path.file_name().and_then(|n| n.to_str()).unwrap_or("startup");
    let res = state
        .import_file_bytes(fmt, "replace", filename, actor, &bytes)
        .map_err(|(_, msg)| format!("failed to import {}: {msg}", path.display()))?;
    Ok(res.imported_count)
}

fn build_studio_state(data_dir: &Path, actor: &str, open_file: Option<&Path>) -> Result<StudioState, String> {
    std::fs::create_dir_all(data_dir).map_err(|e| format!("failed to create data dir {}: {e}", data_dir.display()))?;
    let db_path = data_dir.join("workshare.sqlite");
    let blob_dir = data_dir.join("blobs");
    let store = SqliteWorkshareStore::open(&db_path).map_err(|e| format!("sqlite open failed: {e}"))?;
    let blobs = SnapshotBlobStore::open(&blob_dir).map_err(|e| format!("blob store open failed: {e}"))?;
    let auth = generate_ephemeral_auth(std::env::var("REVCRAFT_JWT_SECRET").ok())?;
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, actor, store, auth, blobs)
        .map_err(|e| format!("studio state init failed: {e}"))?;
    if let Some(path) = open_file {
        let count = preload_startup_file(&state, path, actor)?;
        eprintln!("revcraft-studio-mcp: preloaded {} elements from {}", count, path.display());
    }
    Ok(state)
}

/// Reads one newline-delimited line up to `max_bytes` asynchronously from `reader`,
/// returning `Ok(None)` on EOF or `Err` if a single line exceeds `max_bytes`.
async fn read_bounded_line<R: AsyncBufRead + Unpin>(reader: &mut R, max_bytes: usize) -> Result<Option<String>, String> {
    let mut buf = Vec::new();
    let mut total = 0usize;
    loop {
        let available = reader.fill_buf().await.map_err(|e| format!("stdin read failed: {e}"))?;
        if available.is_empty() {
            if total == 0 {
                return Ok(None);
            }
            break;
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let chunk_len = pos + 1;
            if total + chunk_len > max_bytes {
                reader.consume(chunk_len);
                return Err(format!("JSON-RPC line exceeds {max_bytes} byte cap"));
            }
            buf.extend_from_slice(&available[..chunk_len]);
            reader.consume(chunk_len);
            break;
        } else {
            let chunk_len = available.len();
            if total + chunk_len > max_bytes {
                reader.consume(chunk_len);
                return Err(format!("JSON-RPC line exceeds {max_bytes} byte cap"));
            }
            buf.extend_from_slice(available);
            total += chunk_len;
            reader.consume(chunk_len);
        }
    }
    let line = String::from_utf8(buf).map_err(|e| format!("invalid UTF-8 on stdin: {e}"))?;
    Ok(Some(line))
}

async fn run_stdio_loop<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin>(
    state: &StudioState,
    actor: &str,
    read_only: bool,
    reader: &mut R,
    writer: &mut W,
) -> Result<(), String> {
    while let Some(raw_line) = read_bounded_line(reader, MAX_STUDIO_BODY_BYTES).await? {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let payload: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                let line = format!("{err_resp}\n");
                writer.write_all(line.as_bytes()).await.map_err(|e| format!("stdout write failed: {e}"))?;
                writer.flush().await.map_err(|e| format!("stdout flush failed: {e}"))?;
                continue;
            }
        };
        if let Some(resp) = handle_mcp_jsonrpc(state, actor, Role::Admin, read_only, payload).await {
            let line = format!("{resp}\n");
            writer.write_all(line.as_bytes()).await.map_err(|e| format!("stdout write failed: {e}"))?;
            writer.flush().await.map_err(|e| format!("stdout flush failed: {e}"))?;
        }
    }
    Ok(())
}

fn print_help() {
    eprintln!(
        "revcraft-studio-mcp — AI-Agent-Native MCP 2025-03-26 Server & CLI for RevCraft Studio\n\
         \n\
         USAGE:\n\
           revcraft-studio-mcp serve-stdio [--data-dir <dir>] [--open-file <path.ifc|.rvt>] [--actor <name>] [--read-only]\n\
           revcraft-studio-mcp cli tools\n\
           revcraft-studio-mcp cli call <tool_name> [--json <args_json>] [--data-dir <dir>] [--open-file <path>] [--actor <name>] [--read-only]\n"
    );
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = match parse_mcp_args(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(2);
        }
    };

    match cmd {
        McpCommand::Help => print_help(),
        McpCommand::CliTools => {
            let out = serde_json::to_string_pretty(&json!({ "tools": list_mcp_tools() })).unwrap_or_else(|_| "{}".to_string());
            println!("{out}");
        }
        McpCommand::ServeStdio { data_dir, open_file, actor, read_only } => {
            let state = match build_studio_state(&data_dir, &actor, open_file.as_deref()) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("fatal: {e}");
                    std::process::exit(1);
                }
            };
            let mut reader = BufReader::new(tokio::io::stdin());
            let mut writer = tokio::io::stdout();
            if let Err(e) = run_stdio_loop(&state, &actor, read_only, &mut reader, &mut writer).await {
                eprintln!("fatal: {e}");
                std::process::exit(1);
            }
        }
        McpCommand::CliCall { tool_name, args_json, data_dir, open_file, actor, read_only } => {
            let arguments: Value = match serde_json::from_str(&args_json) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("error: invalid --json payload: {e}");
                    std::process::exit(2);
                }
            };
            let state = match build_studio_state(&data_dir, &actor, open_file.as_deref()) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("fatal: {e}");
                    std::process::exit(1);
                }
            };
            let req = json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": tool_name, "arguments": arguments }
            });
            let Some(resp) = handle_mcp_jsonrpc(&state, &actor, Role::Admin, read_only, req).await else {
                eprintln!("fatal: unexpected empty response");
                std::process::exit(1);
            };
            let is_err = resp.pointer("/result/isError").and_then(Value::as_bool).unwrap_or(false) || resp.get("error").is_some();
            println!("{}", serde_json::to_string_pretty(&resp).unwrap_or_else(|_| "{}".to_string()));
            if is_err {
                std::process::exit(1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_rejects_secret_and_token_flags_and_parses_subcommands() {
        for flag in ["--token=abc", "--SECRET", "--Api-Key=123", "--JWT", "--password=pw"] {
            let bad = vec!["serve-stdio".to_string(), flag.to_string()];
            assert!(parse_mcp_args(&bad).is_err(), "expected {flag} to be rejected");
        }

        let tools_cmd = vec!["cli".to_string(), "tools".to_string()];
        assert_eq!(parse_mcp_args(&tools_cmd).unwrap(), McpCommand::CliTools);

        let stdio = vec!["serve-stdio".to_string(), "--read-only".to_string(), "--actor".to_string(), "bot-1".to_string()];
        assert_eq!(
            parse_mcp_args(&stdio).unwrap(),
            McpCommand::ServeStdio {
                data_dir: PathBuf::from("./revcraft-studio-mcp-data"),
                open_file: None,
                actor: "bot-1".to_string(),
                read_only: true,
            }
        );

        let cli = vec![
            "cli".to_string(),
            "call".to_string(),
            "revcraft_get_scene".to_string(),
            "--json".to_string(),
            "{\"limit\":5}".to_string(),
        ];
        assert!(matches!(parse_mcp_args(&cli).unwrap(), McpCommand::CliCall { ref tool_name, .. } if tool_name == "revcraft_get_scene"));
    }

    #[tokio::test]
    async fn stdio_jsonrpc_roundtrip_and_read_only_guard() {
        let dir = tempfile::tempdir().unwrap();
        let state = build_studio_state(dir.path(), "mcp-test", None).unwrap();

        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "{not-valid-json\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\",\"params\":{}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_create_element\",\"arguments\":{\"category\":\"Wall\",\"x_m\":0,\"y_m\":0,\"z_m\":0,\"length_x_m\":3,\"width_y_m\":0.2,\"height_z_m\":3}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_create_custom_schedule\",\"arguments\":{\"name\":\"RO Check\",\"category\":\"Wall\",\"fields\":[{\"key\":\"ElementId\"}]}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_view_filters\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_view_filters\",\"arguments\":{\"action\":\"create\",\"name\":\"Blocked\",\"categories\":[\"Wall\"],\"rules\":[{\"field_name\":\"Mark\",\"op\":\"Equals\",\"value\":\"A\"}]}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_create_2d_detailing\",\"arguments\":{\"kind\":\"detail_line\",\"view_id\":6001,\"start_xy_m\":[0,0],\"end_xy_m\":[1,0]}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":8,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_analytical_model\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_analytical_model\",\"arguments\":{\"action\":\"create\",\"kind\":\"node\",\"position_m\":[0,0,0],\"support\":\"Pinned\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_electrical_circuits\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":11,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_electrical_circuits\",\"arguments\":{\"action\":\"create\",\"panel_name\":\"LP-1\",\"circuit_number\":\"1\",\"description\":\"Blocked\",\"voltage_v\":120,\"phases\":1,\"power_factor\":0.9,\"apparent_load_va\":600,\"demand_factor\":1.0,\"breaker_rating_a\":15,\"wire_size_awg\":\"#14 AWG\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":12,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_family_formulas\",\"arguments\":{\"action\":\"evaluate\",\"base_values\":{\"Width\":2.0}}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":13,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_family_formulas\",\"arguments\":{\"action\":\"create\",\"kind\":\"formula\",\"parameter_name\":\"Blocked\",\"expression\":\"Width + 1\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":14,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_sheet_details\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":15,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_sheet_details\",\"arguments\":{\"action\":\"create\",\"kind\":\"detail_component\",\"view_id\":6001,\"family_name\":\"Blocked\",\"type_name\":\"Std\",\"origin_m\":[0,0],\"width_m\":1,\"height_m\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":16,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_scope_boxes\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":17,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_scope_boxes\",\"arguments\":{\"action\":\"create\",\"name\":\"Blocked\",\"min_m\":[0,0,0],\"max_m\":[5,5,5]}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":18,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_shared_parameters\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":19,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_shared_parameters\",\"arguments\":{\"action\":\"create\",\"kind\":\"project_info\",\"project_number\":\"RO\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":20,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_linked_models\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":21,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_linked_models\",\"arguments\":{\"action\":\"create\",\"name\":\"Blocked\",\"source_path\":\"a.rvt\",\"format\":\"rvt\",\"discipline\":\"structure\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":22,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_audit_building_code\",\"arguments\":{\"strict_metric_815mm\":true,\"include_sarif\":true}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":23,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_phase_filters\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":24,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_phase_filters\",\"arguments\":{\"action\":\"create\",\"kind\":\"filter\",\"name\":\"Blocked\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":25,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_materials\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":26,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_materials\",\"arguments\":{\"action\":\"create\",\"kind\":\"material\",\"name\":\"Blocked\",\"material_class\":\"steel\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":27,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_model_warnings\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":28,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_model_warnings\",\"arguments\":{\"action\":\"update\",\"warning_key\":\"k\",\"status\":\"resolved\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":29,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_run_structural_code_check\",\"arguments\":{\"design_code\":\"both\",\"include_markdown\":true}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":30,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_water_clarifier_filtration\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":31,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_water_clarifier_filtration\",\"arguments\":{\"action\":\"create\",\"label\":\"Blocked\",\"category\":\"circular_clarifier\",\"design_flow_m3_day\":12000,\"surface_area_m2\":400,\"basin_depth_m\":3.5,\"weir_length_m\":80,\"water_temp_c\":20,\"floc_power_kw\":0.5,\"floc_time_min\":25,\"filter_media_depth_m\":0.9,\"media_effective_size_mm\":0.85,\"media_porosity\":0.45}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":32,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_wastewater_aeration_bioreactor\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":33,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_wastewater_aeration_bioreactor\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":34,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_desalination_ro_train\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":35,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_desalination_ro_train\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":36,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_solar_pv_array\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":37,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_solar_pv_array\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":38,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_bess_storage\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":39,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_bess_storage\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":40,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_substation_transformer\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":41,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_substation_transformer\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":42,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_breakwater_revetment\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":43,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_breakwater_revetment\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":44,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_quay_wall_berth\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":45,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_quay_wall_berth\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":46,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_drydock_graving_pump\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":47,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_drydock_graving_pump\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":48,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_highway_alignment\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":49,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_highway_alignment\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":50,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_bridge_girder_deck\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":51,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_bridge_girder_deck\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":52,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_pavement_subgrade\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":53,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_pavement_subgrade\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":54,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_gravity_dam\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":55,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_gravity_dam\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":56,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_tunnel_boring_lining\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":57,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_tunnel_boring_lining\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":58,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_hydro_penstock_turbine\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":59,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_hydro_penstock_turbine\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":60,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_offshore_monopile\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":61,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_offshore_monopile\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":62,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_subsea_pipeline\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":63,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_subsea_pipeline\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":64,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_geothermal_plant\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":65,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_geothermal_plant\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":66,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_offshore_monopile\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-OW\",\"foundation_class\":\"monopile_fixed\",\"water_depth_m\":35,\"hub_height_m\":115,\"pile_diameter_m\":9,\"wall_thickness_mm\":95,\"embedment_depth_m\":42,\"sig_wave_height_m\":8.5,\"wave_period_s\":11,\"rotor_thrust_kn\":2200,\"steel_yield_mpa\":355,\"soil_undrained_su_kpa\":110}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":67,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_subsea_pipeline\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-SP\",\"service_class\":\"export_gas_trunkline\",\"outer_diameter_mm\":610,\"wall_thickness_mm\":28,\"water_depth_m\":180,\"internal_pressure_mpa\":14.5,\"steel_smys_mpa\":450,\"concrete_coating_mm\":75,\"seabed_current_ms\":0.85,\"soil_friction_mu\":0.6}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":68,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_geothermal_plant\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-GT\",\"cycle_type\":\"binary_orc\",\"well_depth_m\":2400,\"reservoir_temp_c\":210,\"reinjection_temp_c\":85,\"mass_flow_kg_s\":140,\"wellhead_pressure_mpa\":3.5,\"casing_od_mm\":244.5,\"casing_thickness_mm\":12,\"casing_yield_mpa\":552,\"ambient_temp_c\":15}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":69,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_tailings_embankment\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":70,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_tailings_embankment\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":71,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_mine_ventilation\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":72,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_mine_ventilation\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":73,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_ore_comminution\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":74,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_ore_comminution\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":75,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_tailings_embankment\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-TS\",\"raise_method\":\"downstream\",\"embankment_height_m\":40,\"downstream_slope_h_to_v\":3,\"crest_width_m\":12,\"friction_angle_deg\":32,\"cohesion_kpa\":10,\"unit_weight_kn_m3\":19,\"pore_pressure_ratio_ru\":0.2,\"seismic_coeff_kh\":0.1,\"beach_width_m\":120,\"hydraulic_conductivity_m_s\":1e-6}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":76,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_mine_ventilation\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-MV\",\"airway_type\":\"shotcrete_main_drift\",\"airflow_m3_s\":120,\"airway_length_m\":800,\"cross_section_area_m2\":24,\"perimeter_m\":20,\"atkinson_k_kg_m3\":0.008,\"air_density_kg_m3\":1.25,\"shock_loss_factor_x\":1.5,\"fan_total_efficiency\":0.78,\"diesel_fleet_kw\":1200}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":77,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_ore_comminution\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-MC\",\"circuit_type\":\"ball_mill_closed\",\"throughput_tph\":850,\"bond_work_index_kwh_t\":14.5,\"feed_f80_um\":2500,\"product_p80_um\":106,\"mill_diameter_m\":7,\"mill_speed_rpm\":12,\"installed_motor_kw\":12000,\"drivetrain_efficiency\":0.94,\"circulating_load_pct\":250}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":78,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_cryogenic_tank\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":79,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_cryogenic_tank\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":80,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_pressure_vessel\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":81,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_pressure_vessel\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":82,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_flare_stack\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":83,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_flare_stack\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":84,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_cryogenic_tank\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-CT\",\"tank_type\":\"full_containment_lng\",\"inner_diameter_m\":80,\"liquid_height_m\":38,\"insulation_thickness_m\":1,\"insulation_k_w_mk\":0.032,\"ambient_temp_c\":25,\"design_pressure_kpa\":25}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":85,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_pressure_vessel\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-PV\",\"head_type\":\"ellipsoidal_2to1\",\"inside_diameter_m\":2.4,\"tangent_length_m\":8,\"design_pressure_mpa\":2.5,\"allowable_stress_mpa\":138,\"joint_efficiency\":1,\"corrosion_allowance_mm\":3,\"nominal_wall_mm\":30}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":86,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_flare_stack\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-FS\",\"tip_type\":\"pipe_flare\",\"mass_flow_kg_s\":25,\"molecular_weight_kg_kmol\":28,\"lower_heating_value_mj_kg\":46,\"gas_temp_k\":350,\"tip_diameter_m\":1.2,\"stack_height_m\":85,\"sterile_radius_m\":120,\"max_radiation_kw_m2\":4.73}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":87,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_nuclear_containment\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":88,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_nuclear_containment\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":89,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_spent_fuel_pool\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":90,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_spent_fuel_pool\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":91,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_radiation_shield\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":92,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_radiation_shield\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":93,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_nuclear_containment\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-NC\",\"containment_type\":\"prestressed_concrete_dry\",\"inside_diameter_m\":42,\"cylinder_height_m\":45,\"wall_thickness_m\":1.2,\"design_pressure_kpa\":415,\"prestress_compression_mpa\":9,\"liner_leak_rate_pct_day\":0.08,\"seismic_pga_g\":0.30}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":94,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_spent_fuel_pool\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-SF\",\"pool_type\":\"pwr_borated_pool\",\"pool_length_m\":14,\"pool_width_m\":10,\"water_depth_m\":12.5,\"decay_heat_mw\":6.5,\"cooling_capacity_mw\":10,\"bulk_water_temp_c\":38,\"submergence_above_fuel_m\":7.2}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":95,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_radiation_shield\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-RS\",\"shield_material\":\"ordinary_concrete\",\"source_activity_tbq\":50,\"gamma_energy_mev\":1.25,\"shield_thickness_cm\":135,\"standoff_distance_m\":4,\"occupancy_factor\":1,\"dose_limit_usv_hr\":2.5}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":96,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_launch_pad\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":97,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_launch_pad\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":98,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_wind_tunnel\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":99,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_wind_tunnel\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":100,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_thermal_vacuum_chamber\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":101,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_thermal_vacuum_chamber\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":102,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_launch_pad\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-LP\",\"pad_type\":\"orbital_heavy_lift\",\"engine_thrust_mn\":35,\"exhaust_velocity_m_s\":3100,\"nozzle_exit_area_m2\":22,\"trench_area_m2\":260,\"deluge_flow_m3_s\":22,\"standoff_distance_m\":1500,\"tnt_equiv_tonnes\":200}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":103,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_wind_tunnel\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-WT\",\"tunnel_type\":\"subsonic_closed_return\",\"test_width_m\":3,\"test_height_m\":2.5,\"mach_number\":0.3,\"stagnation_pressure_kpa\":101.325,\"stagnation_temp_k\":300,\"contraction_ratio\":9,\"diffuser_recovery\":0.8,\"model_frontal_area_m2\":0.25}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":104,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_thermal_vacuum_chamber\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-TV\",\"chamber_type\":\"large_spacecraft_tvac\",\"inside_diameter_m\":4,\"cylinder_length_m\":6,\"target_pressure_pa\":0.0001,\"shroud_temp_k\":80,\"wall_emissivity\":0.85,\"pumping_speed_l_s\":100000,\"outgassing_flux_pa_m3_s_m2\":0.000001,\"shell_thickness_mm\":16,\"stiffener_spacing_m\":1.5}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":105,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_upw_loop\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":106,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_upw_loop\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":107,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_lithography_pedestal\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":108,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_lithography_pedestal\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":109,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_fab_exhaust_scrubber\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":110,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_fab_exhaust_scrubber\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":111,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_upw_loop\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-UL\",\"piping_material\":\"pvdf_hp\",\"loop_flow_m3_h\":40,\"pipe_inner_diameter_mm\":80,\"loop_length_m\":300,\"water_temp_c\":22,\"max_dead_leg_mm\":12,\"branch_diameter_mm\":20,\"resistivity_mohm_cm\":18.24,\"toc_ppb\":0.45}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":112,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_lithography_pedestal\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-VF\",\"vc_class\":\"vc_g\",\"tool_mass_kg\":18000,\"isolator_stiffness_kn_m\":1200,\"damping_ratio\":0.08,\"floor_vibration_um_s\":12,\"disturbance_freq_hz\":12,\"waffle_slab_depth_m\":1.2,\"column_span_m\":7.2}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":113,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_fab_exhaust_scrubber\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-EX\",\"exhaust_stream\":\"solvent_voc\",\"gas_flow_m3_h\":36000,\"column_diameter_m\":2.6,\"packing_height_m\":4,\"htu_m\":0.65,\"liquid_recirc_l_min\":1200,\"inlet_conc_ppm\":1500,\"lfl_ppm\":20000}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":114,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_bioreactor_vessel\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":115,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_bioreactor_vessel\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":116,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_wfi_still_loop\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":117,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_wfi_still_loop\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":118,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_sterile_isolator\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":119,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_sterile_isolator\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":120,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_bioreactor_vessel\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-BG\",\"culture_type\":\"mammalian_cho\",\"working_volume_m3\":2.0,\"vessel_diameter_m\":1.25,\"impeller_diameter_m\":0.45,\"agitation_rpm\":110,\"power_number_np\":1.8,\"sparge_rate_vvm\":0.05,\"cooling_capacity_kw\":15}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":121,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_wfi_still_loop\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-WF\",\"sanitization_mode\":\"hot_self_sanitizing\",\"still_capacity_l_h\":1500,\"med_effects\":6,\"loop_flow_m3_h\":12,\"pipe_inner_diameter_mm\":50,\"loop_length_m\":250,\"loop_temp_c\":82,\"max_dead_leg_mm\":35,\"branch_diameter_mm\":25,\"conductivity_us_cm\":0.95,\"toc_ppb\":180,\"endotoxin_eu_ml\":0.05}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":122,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_sterile_isolator\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-SI\",\"isolator_mode\":\"positive_aseptic\",\"chamber_volume_m3\":8,\"hepa_face_area_m2\":4.5,\"supply_airflow_m3_h\":7290,\"diff_pressure_pa\":25,\"hourly_leak_rate_pct\":0.15,\"vhp_conc_ppm\":350,\"vhp_dwell_min\":35,\"chamber_temp_c\":22}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":123,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_ammonia_refrigeration_plant\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":124,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_ammonia_refrigeration_plant\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":125,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_blast_freezer_envelope\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":126,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_blast_freezer_envelope\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":127,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_cip_sanitary_skid\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":128,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_cip_sanitary_skid\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":129,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_ammonia_refrigeration_plant\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-AM\",\"refrigerant_type\":\"ammonia_r717\",\"cooling_capacity_kw\":1200,\"evaporating_temp_c\":-25,\"condensing_temp_c\":35,\"charge_kg\":1800,\"machine_room_volume_m3\":600,\"emergency_ventilation_ach\":35,\"nh3_detector_setpoint_ppm\":25,\"relief_discharge_height_m\":5}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":130,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_blast_freezer_envelope\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-BF\",\"insulation_type\":\"pir_panel\",\"floor_area_m2\":400,\"clear_height_m\":8,\"interior_temp_c\":-28,\"ambient_temp_c\":30,\"panel_thickness_mm\":180,\"product_throughput_kg_h\":2500,\"product_inlet_temp_c\":8,\"product_freezing_point_c\":-1.5,\"infiltration_ach\":0.6,\"underfloor_heating_w_m2\":20}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":131,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_cip_sanitary_skid\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-CP\",\"circuit_type\":\"dairy_pasteurizer\",\"largest_pipe_id_mm\":60,\"supply_flow_m3_h\":22,\"caustic_temp_c\":75,\"caustic_conc_pct\":2,\"acid_conc_pct\":1,\"spray_ball_pressure_bar\":2.4,\"surface_roughness_ra_um\":0.5,\"return_pump_head_m\":32}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":132,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_gigafactory_dry_room\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":133,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_gigafactory_dry_room\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":134,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_electrode_coating_line\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":135,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_electrode_coating_line\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":136,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_formation_aging_rack\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":137,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_formation_aging_rack\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":138,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_gigafactory_dry_room\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-DR\",\"room_class\":\"electrolyte_filling\",\"floor_area_m2\":1200,\"clear_height_m\":4.5,\"supply_dew_point_c\":-45,\"room_temp_c\":21,\"occupant_count\":12,\"air_changes_per_hour\":35,\"ambient_humidity_ratio_g_kg\":14,\"desiccant_regeneration_temp_c\":135,\"positive_pressure_pa\":22}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":139,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_electrode_coating_line\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-SC\",\"electrode_type\":\"nmc_cathode_nmp\",\"web_width_m\":1.2,\"line_speed_m_min\":60,\"wet_coating_thickness_um\":140,\"solvent_mass_fraction\":0.42,\"oven_exhaust_flow_nm3_h\":65000,\"oven_temp_c\":140,\"nmp_recovery_efficiency_pct\":99.2}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":140,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_formation_aging_rack\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-FC\",\"cell_format\":\"prismatic_nmc\",\"cells_per_rack\":256,\"cell_capacity_ah\":100,\"nominal_voltage_v\":3.65,\"charge_c_rate\":0.5,\"cycler_efficiency_pct\":92,\"regen_bus_enabled\":true,\"rack_exhaust_m3_h\":1500,\"fire_suppression_type\":\"water_mist_deluge\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":141,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_hydrogen_electrolyzer_bay\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":142,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_hydrogen_electrolyzer_bay\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":143,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_hydrogen_compression_storage\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":144,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_hydrogen_compression_storage\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":145,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_hydrogen_dispenser_pipeline\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":146,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_hydrogen_dispenser_pipeline\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":147,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_hydrogen_electrolyzer_bay\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-EL\",\"electrolyzer_type\":\"pem\",\"stack_power_mw\":20,\"specific_energy_kwh_kg\":52,\"operating_pressure_bar\":30,\"bay_volume_m3\":2400,\"ventilation_ach\":18,\"credible_leak_nm3_h\":120}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":148,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_hydrogen_compression_storage\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-HC\",\"compressor_type\":\"diaphragm_oil_free\",\"mass_flow_kg_h\":120,\"suction_pressure_bar\":30,\"discharge_pressure_bar\":900,\"stages\":4,\"suction_temp_c\":20,\"isentropic_efficiency_pct\":78,\"storage_volume_m3\":45,\"setback_distance_m\":20}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":149,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_hydrogen_dispenser_pipeline\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-HD\",\"fueling_protocol\":\"sae_j2601_h70_t40\",\"dispense_rate_kg_min\":3.6,\"precooling_temp_c\":-40,\"pipe_od_mm\":60.3,\"pipe_wall_mm\":8.74,\"design_pressure_bar\":950,\"smys_mpa\":450,\"material_performance_factor\":0.92,\"gas_velocity_m_s\":14}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":150,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_carbon_capture_unit\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":151,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_carbon_capture_unit\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":152,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_co2_pipeline_trunk\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":153,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_co2_pipeline_trunk\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":154,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_co2_injection_well\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":155,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_co2_injection_well\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":156,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_carbon_capture_unit\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-CC\",\"capture_technology\":\"amine_post_combustion\",\"co2_captured_t_day\":1200,\"capture_rate_pct\":92,\"specific_thermal_gj_t\":2.8,\"specific_elec_kwh_t\":220,\"grid_carbon_intensity_kg_mwh\":150,\"amine_slip_ppmv\":2}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":157,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_co2_pipeline_trunk\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-CO\",\"pipeline_class\":\"onshore_trunk\",\"mass_flow_t_h\":600,\"operating_pressure_bar\":120,\"operating_temp_c\":28,\"co2_density_kg_m3\":820,\"pipe_od_mm\":508,\"pipe_wall_mm\":19.05,\"smys_mpa\":450,\"water_content_ppmv\":25,\"charpy_cvn_j\":220}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":158,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_co2_injection_well\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-CS\",\"formation_type\":\"deep_saline_aquifer\",\"injection_rate_t_day\":2500,\"tvd_m\":1800,\"wellhead_pressure_bar\":95,\"co2_column_density_kg_m3\":780,\"tubing_friction_loss_bar\":12,\"fracture_gradient_bar_km\":170,\"caprock_thickness_m\":65,\"annulus_pressure_margin_bar\":15}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":159,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_district_energy_plant\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":160,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_district_energy_plant\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":161,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_thermal_energy_storage\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":162,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_thermal_energy_storage\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":163,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_district_piping_run\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":164,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_district_piping_run\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":165,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_district_energy_plant\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-DE\",\"plant_type\":\"chp_gas_turbine\",\"thermal_capacity_mw\":45,\"electrical_output_mw\":35,\"fuel_or_elec_input_mw\":96,\"supply_temp_c\":95,\"return_temp_c\":55,\"annual_load_factor_pct\":65,\"distribution_loss_pct\":7.5}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":166,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_thermal_energy_storage\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-TS\",\"tes_mode\":\"chilled_water_stratified\",\"tank_diameter_m\":20,\"water_height_m\":16,\"hot_temp_c\":14,\"cold_temp_c\":5,\"figure_of_merit\":0.92,\"charge_discharge_hours\":6,\"diffuser_inlet_velocity_m_s\":0.06,\"diffuser_slot_height_m\":0.15,\"standby_loss_pct_day\":0.5}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":167,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_district_piping_run\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-DP\",\"insulation_series\":\"series_2_reinforced\",\"mass_flow_kg_s\":120,\"pipe_id_mm\":300,\"pipe_length_m\":1500,\"roughness_mm\":0.05,\"fluid_temp_c\":90,\"ground_temp_c\":10,\"insulation_thickness_mm\":75,\"pu_foam_k_w_mk\":0.025,\"steel_smys_mpa\":265,\"operating_pressure_bar\":16}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":168,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_vertical_farm_grow_rack\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":169,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_vertical_farm_grow_rack\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":170,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_greenhouse_envelope_hvac\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":171,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_greenhouse_envelope_hvac\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":172,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_hydroponic_fertigation_loop\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":173,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_hydroponic_fertigation_loop\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":174,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_natatorium_dehumidification\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":175,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_natatorium_dehumidification\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":176,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_pool_filtration_circulation\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":177,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_pool_filtration_circulation\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":178,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_pool_thermal_chemical_balance\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":179,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_pool_thermal_chemical_balance\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":180,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_ice_rink_slab_piping\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":181,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_ice_rink_slab_piping\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":182,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_ice_arena_dehumidification\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":183,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_ice_arena_dehumidification\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":184,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_rink_subfloor_heat_recovery\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":185,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_rink_subfloor_heat_recovery\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":186,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_kitchen_exhaust_hood\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":187,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_kitchen_exhaust_hood\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":188,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_grease_interceptor\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":189,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_grease_interceptor\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":190,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_kitchen_fire_suppression\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":191,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_kitchen_fire_suppression\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":192,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_elevator_bank\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":193,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_elevator_bank\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":194,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_escalator_walkway\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":195,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_escalator_walkway\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":196,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_fire_service_hoistway\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":197,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_fire_service_hoistway\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":198,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_parking_ventilation\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":199,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_parking_ventilation\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":200,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_ev_charging_system\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":201,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_ev_charging_system\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":202,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_ev_fire_protection\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":203,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_ev_fire_protection\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":204,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_steam_boiler_plant\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":205,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_steam_boiler_plant\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-SB\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":206,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_steam_boiler_plant\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":207,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_condensate_return\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":208,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_condensate_return\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-CR\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":209,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_condensate_return\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":210,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_steam_piping_traps\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":211,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_steam_piping_traps\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-ST\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":212,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_steam_piping_traps\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":213,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_chilled_water_plant\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":214,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_chilled_water_plant\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-CW\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":215,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_chilled_water_plant\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":216,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_cooling_tower_system\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":217,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_cooling_tower_system\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-CT\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":218,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_cooling_tower_system\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":219,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_hydronic_distribution\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":220,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_hydronic_distribution\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-HP\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":221,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_hydronic_distribution\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":222,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_ahu_doas_erv\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":223,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_ahu_doas_erv\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-AHU\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":224,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_ahu_doas_erv\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":225,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_vav_duct_static\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":226,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_vav_duct_static\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-VAV\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":227,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_vav_duct_static\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":228,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_airside_economizer\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":229,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_airside_economizer\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-ECO\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":230,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_airside_economizer\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":231,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_vrf_heat_recovery\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":232,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_vrf_heat_recovery\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-VRF\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":233,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_vrf_heat_recovery\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":234,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_gshp_borefield\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":235,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_gshp_borefield\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-GSHP\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":236,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_gshp_borefield\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":237,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_radiant_chilled_beam\",\"arguments\":{\"action\":\"list\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":238,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_radiant_chilled_beam\",\"arguments\":{\"action\":\"create\",\"name\":\"RO-RAD\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":239,\"method\":\"tools/call\",\"params\":{\"name\":\"revcraft_manage_radiant_chilled_beam\",\"arguments\":{\"action\":\"delete\",\"id\":1}}}\n"
        );
        let mut reader = BufReader::new(input.as_bytes());
        let mut out = Vec::new();
        run_stdio_loop(&state, "mcp-test", true, &mut reader, &mut out).await.unwrap();

        let lines: Vec<Value> = String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        // Notification produces no output line, so 240 responses (231 prior + 3 Phase 117 read-only OK + 6 Phase 117 read-only blocked).
        assert_eq!(lines.len(), 240);
        assert_eq!(lines[0]["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(lines[1]["error"]["code"], -32700);
        let tools = lines[2]["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 360);
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_vrf_heat_recovery"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_gshp_borefield"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_radiant_chilled_beam"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_ahu_doas_erv"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_vav_duct_static"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_airside_economizer"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_chilled_water_plant"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_cooling_tower_system"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_hydronic_distribution"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_steam_boiler_plant"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_condensate_return"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_steam_piping_traps"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_parking_ventilation"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_ev_charging_system"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_ev_fire_protection"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_elevator_bank"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_escalator_walkway"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_fire_service_hoistway"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_kitchen_exhaust_hood"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_grease_interceptor"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_kitchen_fire_suppression"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_ice_rink_slab_piping"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_ice_arena_dehumidification"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_rink_subfloor_heat_recovery"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_natatorium_dehumidification"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_pool_filtration_circulation"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_pool_thermal_chemical_balance"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_vertical_farm_grow_rack"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_greenhouse_envelope_hvac"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_hydroponic_fertigation_loop"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_district_energy_plant"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_thermal_energy_storage"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_district_piping_run"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_carbon_capture_unit"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_co2_pipeline_trunk"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_co2_injection_well"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_hydrogen_electrolyzer_bay"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_hydrogen_compression_storage"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_hydrogen_dispenser_pipeline"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_gigafactory_dry_room"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_electrode_coating_line"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_formation_aging_rack"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_ammonia_refrigeration_plant"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_blast_freezer_envelope"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_cip_sanitary_skid"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_bioreactor_vessel"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_wfi_still_loop"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_sterile_isolator"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_upw_loop"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_lithography_pedestal"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_fab_exhaust_scrubber"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_launch_pad"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_wind_tunnel"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_thermal_vacuum_chamber"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_nuclear_containment"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_spent_fuel_pool"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_radiation_shield"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_cryogenic_tank"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_pressure_vessel"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_flare_stack"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_tailings_embankment"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_mine_ventilation"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_ore_comminution"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_offshore_monopile"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_subsea_pipeline"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_geothermal_plant"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_gravity_dam"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_tunnel_boring_lining"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_hydro_penstock_turbine"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_highway_alignment"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_bridge_girder_deck"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_pavement_subgrade"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_breakwater_revetment"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_quay_wall_berth"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_drydock_graving_pump"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_solar_pv_array"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_bess_storage"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_substation_transformer"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_water_clarifier_filtration"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_wastewater_aeration_bioreactor"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_desalination_ro_train"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_stadium_sightlines"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_arena_roof"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_venue_broadcast_acoustics"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_airport_terminal"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_tunnel_ventilation"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_pedestrian_bridge"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_data_center_cooling"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_compressed_air"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_ups_generator"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_audit_structural_foundation_geotech"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_audit_fire_life_safety_egress"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_audit_plumbing_sanitary_storm"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_audit_lighting_photometric_ashrae"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_audit_rvt_cfb_binary"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_audit_rvt_native_geometry"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_audit_electrical_panel_steel"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_audit_studio_viewport_csp"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_audit_mep_gga_duct"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_audit_parametric_constraints"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_audit_cloud_workshare_security"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_audit_openbim_fabrication"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_plan_wasmi_plugin_fuel_budget"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_audit_crdt_hlc_sync"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_audit_stair_curtainwall_detail"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_evaluate_bem_daylight_thermal"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_audit_structural_code_design_saf"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_audit_fea_solver_benchmark"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_audit_pointcloud_scan_to_bim"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_audit_bim_4d5d_cost_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_run_revit_quantity_takeoff"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_evaluate_room_rt60_sti"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_audit_ifc43_alignment_rebar"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_grade_rvt_stream_forensics"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_run_revit_model_audit"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_preview_parameter_bulk_edit"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_export_revit_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_plan_walls_from_description"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_validate_ifc_file"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_inspect_ifc_schema"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_simulate_crdt_merge"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_estimate_wasm_fuel_budget"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_parse_ifc_entity_graph"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_generate_ifc_swept_solid"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_build_ifc_spatial_tree"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_generate_ifc_opening_void"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_audit_ifc_step_fragment"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_compute_w_shape_section"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_size_ashrae_duct_tree"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_solve_pipe_network"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_generate_ifc_property_set"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_calculate_daylight_factor"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_solve_pdm_evm"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_intersect_lines_2d"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_generate_ifc_quantity_set"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_generate_ifc_guid"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_compute_grid_stations"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_analyze_mep_topology"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_compute_dimension_chain"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_downsample_point_cloud"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_simulate_monthly_energy"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_calculate_duct_equivalence"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_resolve_arc_3pt"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_solve_family_formulas"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_extract_saf_model"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_analyze_polygon_2d"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_transform_map_coordinates"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_design_rc_member"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_calculate_rebar_shape"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_calculate_pipe_headloss"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_analyze_envelope_transfer"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_generate_rebar_cage"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_check_obb_clash"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_size_mep_segment"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_compute_csi_qto"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_analyze_curved_wall"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_solve_wall_joins"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_generate_sheet_svg"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_inspect_rvt_forensics"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_analyze_iso6946_thermal"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_generate_hlr_section"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_generate_ifc43_alignment"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_analyze_parametric_solids"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_phase_filters"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_materials"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_model_warnings"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_run_structural_code_check"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_scope_boxes"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_shared_parameters"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_linked_models"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_audit_building_code"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_analytical_model"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_electrical_circuits"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_family_formulas"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_sheet_details"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_view_filters"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_color_fill_schemes"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_model_groups"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_2d_detailing"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_custom_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_export_custom_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_view_template"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_configure_shared_coordinates"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_wall_layout"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_keynote_tag"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_steel_connection"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_steel_connections"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_area_plan"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_assembly"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_quantity_takeoff"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_validate_ifc4"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_design_option"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_revision"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_audit_model_health"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_bulk_edit_parameters"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_register_point_cloud"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_fabrication_spool"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_fabrication_cut_lists"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_evaluate_renovation_delta"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_export_architectural_sheet"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_solve_parametric_constraints"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_datums"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_manage_level"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_place_hosted_opening"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_detect_rooms"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_room_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_analyze_wall_joins"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_curtain_wall"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_curtain_wall_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_stair"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_stair_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_framing_bay"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_structural_framing_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_roof"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_roof_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_mep_run"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_mep_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_sheet"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_sheet_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_rebar_cage"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_rebar_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_toposurface"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_building_pad"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_site_schedule"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_schedule_task_4d"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_create_cost_rate"));
        assert!(tools.iter().any(|t| t["name"] == "revcraft_list_4d5d_schedule"));
        assert_eq!(lines[3]["result"]["isError"], true);
        assert_eq!(lines[3]["result"]["structuredContent"]["error"]["code"], "READ_ONLY_BLOCKED");
        assert_eq!(lines[4]["result"]["isError"], true);
        assert_eq!(lines[4]["result"]["structuredContent"]["error"]["code"], "READ_ONLY_BLOCKED");
        assert_eq!(lines[5]["result"]["isError"], false);
        assert_eq!(lines[6]["result"]["isError"], true);
        assert_eq!(lines[6]["result"]["structuredContent"]["error"]["code"], "READ_ONLY_BLOCKED");
        assert_eq!(lines[7]["result"]["isError"], true);
        assert_eq!(lines[7]["result"]["structuredContent"]["error"]["code"], "READ_ONLY_BLOCKED");
        // Phase 29..115 read-only subactions (list/evaluate/audit/check) allowed; mutating subactions blocked with READ_ONLY_BLOCKED
        for ro_ok_idx in [
            8, 10, 12, 14, 16, 18, 20, 22, 23, 25, 27, 29, 30, 32, 34, 36, 38, 40, 42, 44, 46, 48, 50, 52, 54, 56, 58, 60, 62, 64, 69, 71,
            73, 78, 80, 82, 87, 89, 91, 96, 98, 100, 105, 107, 109, 114, 116, 118, 123, 125, 127, 132, 134, 136, 141, 143, 145, 150, 152,
            154, 159, 161, 163, 168, 170, 172, 174, 176, 178, 180, 182, 184, 186, 188, 190, 192, 194, 196, 198, 200, 202, 204, 207, 210,
            213, 216, 219, 222, 225, 228, 231, 234, 237,
        ] {
            assert_eq!(lines[ro_ok_idx]["result"]["isError"], false, "expected read-only OK at line {ro_ok_idx}");
        }
        for ro_blk_idx in [
            9, 11, 13, 15, 17, 19, 21, 24, 26, 28, 31, 33, 35, 37, 39, 41, 43, 45, 47, 49, 51, 53, 55, 57, 59, 61, 63, 65, 66, 67, 68, 70,
            72, 74, 75, 76, 77, 79, 81, 83, 84, 85, 86, 88, 90, 92, 93, 94, 95, 97, 99, 101, 102, 103, 104, 106, 108, 110, 111, 112, 113,
            115, 117, 119, 120, 121, 122, 124, 126, 128, 129, 130, 131, 133, 135, 137, 138, 139, 140, 142, 144, 146, 147, 148, 149, 151,
            153, 155, 156, 157, 158, 160, 162, 164, 165, 166, 167, 169, 171, 173, 175, 177, 179, 181, 183, 185, 187, 189, 191, 193, 195,
            197, 199, 201, 203, 205, 206, 208, 209, 211, 212, 214, 215, 217, 218, 220, 221, 223, 224, 226, 227, 229, 230, 232, 233, 235,
            236, 238, 239,
        ] {
            assert_eq!(lines[ro_blk_idx]["result"]["isError"], true, "expected read-only blocked at line {ro_blk_idx}");
            assert_eq!(lines[ro_blk_idx]["result"]["structuredContent"]["error"]["code"], "READ_ONLY_BLOCKED");
        }
    }

    #[tokio::test]
    async fn stdio_rejects_oversized_line_and_cli_call_executes_tool() {
        let dir = tempfile::tempdir().unwrap();
        let state = build_studio_state(dir.path(), "mcp-cli", None).unwrap();

        let oversized = format!("{}\n", "a".repeat(MAX_STUDIO_BODY_BYTES + 16));
        let mut reader = BufReader::new(oversized.as_bytes());
        let mut out = Vec::new();
        let err = run_stdio_loop(&state, "mcp-cli", false, &mut reader, &mut out).await.unwrap_err();
        assert!(err.contains("exceeds"));

        // Direct CLI call flow through handle_mcp_jsonrpc
        let req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "revcraft_get_scene", "arguments": { "limit": 5 } }
        });
        let resp = handle_mcp_jsonrpc(&state, "mcp-cli", Role::Admin, false, req).await.unwrap();
        assert_eq!(resp["result"]["isError"], false);
        assert!(resp["result"]["structuredContent"]["returned"].as_u64().unwrap() >= 1);
    }

    #[cfg(unix)]
    #[test]
    fn open_file_rejects_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("model.ifc");
        std::fs::write(&real, b"ISO-10303-21;\nEND-ISO-10303-21;\n").unwrap();
        let link = dir.path().join("link.ifc");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let err = open_regular_file_no_follow(&link).unwrap_err();
        assert!(err.contains("symlink"));
    }
}
