#![forbid(unsafe_code)]
//! Packaged native desktop window shell (`revcraft-studio-desktop`) for RevCraft Studio.
//!
//! Starts an ephemeral loopback-only (`127.0.0.1`) integrated `revcraft-studio-ui` server with
//! an auto-generated CSPRNG HS256 secret, optional startup `.ifc`/`.rvt` file preload (`--open-file`),
//! and opens either:
//! - a native OS WebView window (`tao` + `wry`) when built with `--features desktop-webview`, or
//! - a native OS app-mode browser window (`--app=http://127.0.0.1:<port>`) as the zero-dep fallback.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use revcraft_cloud_workshare::auth::AuthConfig;
use revcraft_cloud_workshare::blob_store::SnapshotBlobStore;
use revcraft_cloud_workshare::sqlite_store::SqliteWorkshareStore;
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, MAX_IMPORT_BYTES, StudioState, build_studio_router};
use ring::rand::{SecureRandom, SystemRandom};

const DEFAULT_WINDOW_TITLE: &str = "RevCraft Studio — Native 3D BIM & Cloud Workshare";

#[derive(Debug, Clone, PartialEq, Eq)]
struct DesktopCliOptions {
    show_help: bool,
    port: u16,
    data_dir: PathBuf,
    admin: String,
    title: String,
    open_file: Option<PathBuf>,
    headless: bool,
}

fn parse_desktop_args(args: &[String]) -> Result<DesktopCliOptions, String> {
    if args.iter().any(|a| a.starts_with("--secret") || a.starts_with("--token")) {
        return Err("secrets and tokens must never be passed via CLI flags (use REVCRAFT_JWT_SECRET env var)".to_string());
    }
    let mut opts = DesktopCliOptions {
        show_help: false,
        port: 0,
        data_dir: PathBuf::from("./revcraft-studio-desktop-data"),
        admin: "studio-desktop".to_string(),
        title: DEFAULT_WINDOW_TITLE.to_string(),
        open_file: None,
        headless: false,
    };

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => opts.show_help = true,
            "--headless" | "--no-window" => opts.headless = true,
            "--port" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| "--port requires a numeric value".to_string())?;
                opts.port = raw.parse::<u16>().map_err(|_| format!("invalid --port '{raw}'"))?;
            }
            "--data-dir" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| "--data-dir requires a path".to_string())?;
                opts.data_dir = PathBuf::from(raw);
            }
            "--admin" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| "--admin requires a username".to_string())?;
                let trimmed = raw.trim();
                if trimmed.is_empty() || trimmed.len() > 64 || trimmed.chars().any(char::is_control) {
                    return Err("invalid --admin username".to_string());
                }
                opts.admin = trimmed.to_string();
            }
            "--title" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| "--title requires a window title".to_string())?;
                if raw.trim().is_empty() || raw.len() > 160 || raw.chars().any(char::is_control) {
                    return Err("invalid --title".to_string());
                }
                opts.title = raw.trim().to_string();
            }
            "--open-file" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| "--open-file requires a .ifc or .rvt path".to_string())?;
                opts.open_file = Some(PathBuf::from(raw));
            }
            other => return Err(format!("unknown CLI flag '{other}' (use --help)")),
        }
        i += 1;
    }

    Ok(opts)
}

fn generate_ephemeral_auth(env_secret: Option<String>) -> Result<AuthConfig, String> {
    if let Some(raw) = env_secret {
        return AuthConfig::new(raw.into_bytes()).map_err(|e| format!("invalid REVCRAFT_JWT_SECRET: {e}"));
    }
    let rng = SystemRandom::new();
    let mut secret = [0u8; 32];
    rng.fill(&mut secret).map_err(|_| "CSPRNG failure generating desktop JWT secret".to_string())?;
    AuthConfig::new(secret.to_vec()).map_err(|e| format!("desktop auth init failed: {e}"))
}

fn detect_import_format(path: &Path) -> Result<&'static str, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "ifc" => Ok("ifc"),
        "rvt" => Ok("rvt"),
        other => Err(format!("unsupported startup file extension '.{other}' (expected .ifc or .rvt)")),
    }
}

fn preload_startup_file(state: &StudioState, path: &Path, actor: &str) -> Result<usize, String> {
    use std::io::Read;

    let fmt = detect_import_format(path)?;
    let meta = std::fs::metadata(path).map_err(|e| format!("failed to stat {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("startup import path is not a regular file: {}", path.display()));
    }
    if meta.len() > MAX_IMPORT_BYTES as u64 {
        return Err(format!("startup file exceeds {MAX_IMPORT_BYTES} byte limit ({} bytes)", meta.len()));
    }
    let file = std::fs::File::open(path).map_err(|e| format!("failed to open {}: {e}", path.display()))?;
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(MAX_IMPORT_BYTES));
    file.take((MAX_IMPORT_BYTES + 1) as u64).read_to_end(&mut bytes).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    if bytes.len() > MAX_IMPORT_BYTES {
        return Err(format!("startup file exceeds {MAX_IMPORT_BYTES} byte limit"));
    }
    let filename = path.file_name().and_then(|n| n.to_str()).unwrap_or("startup");
    let res = state
        .import_file_bytes(fmt, "replace", filename, actor, &bytes)
        .map_err(|(st, msg)| format!("startup import failed ({st}): {msg}"))?;
    Ok(res.imported_count)
}

/// Builds a strict, JSON-escaped WebView initialization script that seeds `sessionStorage`
/// with the loopback session JWT before `/app.js` loads (never exposing the token in URLs or argv),
/// pinned strictly to the exact loopback `http://127.0.0.1:<port>` origin.
fn build_webview_init_script(jwt: &str, origin: &str) -> Result<String, String> {
    if jwt.is_empty() || jwt.chars().any(char::is_control) {
        return Err("invalid session JWT for WebView bootstrap".to_string());
    }
    if !origin.starts_with("http://127.0.0.1:") || origin.chars().any(char::is_control) {
        return Err("invalid loopback origin for WebView bootstrap".to_string());
    }
    let quoted_jwt = serde_json::to_string(jwt).map_err(|e| format!("JWT JSON encoding failed: {e}"))?;
    let quoted_origin = serde_json::to_string(origin).map_err(|e| format!("origin JSON encoding failed: {e}"))?;
    Ok(format!(
        "try {{ if (window.location.origin === {quoted_origin}) {{ sessionStorage.setItem('revcraft_auth_mode', 'bearer'); sessionStorage.setItem('revcraft_token', {quoted_jwt}); }} }} catch (_e) {{}}"
    ))
}

fn loopback_url(addr: SocketAddr) -> String {
    format!("http://127.0.0.1:{}", addr.port())
}

#[cfg(feature = "desktop-webview")]
fn run_native_webview_window(title: &str, url: &str, init_script: &str) -> Result<(), String> {
    use tao::dpi::LogicalSize;
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoop};
    use tao::window::WindowBuilder;
    use wry::WebViewBuilder;

    let allowed_origin = url.trim_end_matches('/').to_string();
    let allowed_prefix = format!("{allowed_origin}/");

    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title(title)
        .with_inner_size(LogicalSize::new(1440.0, 900.0))
        .build(&event_loop)
        .map_err(|e| format!("native desktop window creation failed: {e}"))?;

    let _webview = WebViewBuilder::new()
        .with_url(url)
        .with_initialization_script(init_script)
        .with_navigation_handler(move |target| target == allowed_origin || target.starts_with(&allowed_prefix))
        .build(&window)
        .map_err(|e| format!("native WebView creation failed: {e}"))?;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        if let Event::WindowEvent { event: WindowEvent::CloseRequested, .. } = event {
            *control_flow = ControlFlow::Exit;
        }
    });
}

#[cfg(not(feature = "desktop-webview"))]
fn launch_os_app_window(url: &str) {
    #[cfg(target_os = "linux")]
    let candidates: &[(&str, &[&str])] =
        &[("google-chrome", &["--app="]), ("chromium", &["--app="]), ("chromium-browser", &["--app="]), ("xdg-open", &[""])];
    #[cfg(target_os = "macos")]
    let candidates: &[(&str, &[&str])] = &[("open", &[""])];
    #[cfg(target_os = "windows")]
    let candidates: &[(&str, &[&str])] = &[("cmd", &["/C", "start", ""])];

    for (bin, prefix) in candidates {
        let mut cmd = std::process::Command::new(bin);
        if prefix.len() == 1 && prefix[0] == "--app=" {
            cmd.arg(format!("--app={url}"));
        } else {
            for p in *prefix {
                if !p.is_empty() {
                    cmd.arg(p);
                }
            }
            cmd.arg(url);
        }
        if cmd.spawn().is_ok() {
            return;
        }
    }
    eprintln!("hint: open {url} in your browser (or rebuild with --features desktop-webview for embedded native Wry WebView)");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opts = parse_desktop_args(&args).unwrap_or_else(|e| {
        eprintln!("error: {e}");
        std::process::exit(2);
    });
    if opts.show_help {
        println!(
            "revcraft-studio-desktop — Packaged Native Desktop Shell for RevCraft Studio\n\
             FLAGS:\n\
               --port <u16>           Loopback port (default: 0 ephemeral)\n\
               --data-dir <path>      SQLite WAL + blob directory (default: ./revcraft-studio-desktop-data)\n\
               --admin <user>         Desktop session actor (default: studio-desktop)\n\
               --title <text>         Desktop window title\n\
               --open-file <path>     Preload a local .ifc or .rvt file on startup\n\
               --headless             Run loopback server without opening a desktop window\n\
             ENV:\n\
               REVCRAFT_JWT_SECRET    Optional HS256 secret (>= 32 bytes; auto-generated via CSPRNG if unset)"
        );
        return;
    }

    let auth = generate_ephemeral_auth(std::env::var("REVCRAFT_JWT_SECRET").ok()).unwrap_or_else(|e| {
        eprintln!("error: {e}");
        std::process::exit(2);
    });
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let session_jwt = auth.issue_jwt(&opts.admin, 12 * 3600, now, Some(vec![DEFAULT_STUDIO_PROJECT_ID.to_string()])).unwrap_or_else(|e| {
        eprintln!("error: failed to mint desktop session JWT: {e}");
        std::process::exit(1);
    });

    let store = SqliteWorkshareStore::open(opts.data_dir.join("workshare.db")).unwrap_or_else(|e| {
        eprintln!("error: failed to open SQLite WAL store: {e}");
        std::process::exit(1);
    });
    let blobs = SnapshotBlobStore::open(opts.data_dir.join("blobs")).unwrap_or_else(|e| {
        eprintln!("error: failed to open snapshot blob store: {e}");
        std::process::exit(1);
    });
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, &opts.admin, store, auth, blobs).unwrap_or_else(|e| {
        eprintln!("error: failed to initialize studio state: {e}");
        std::process::exit(1);
    });

    if let Some(ref open_path) = opts.open_file {
        match preload_startup_file(&state, open_path, &opts.admin) {
            Ok(n) => println!("Preloaded {n} 3D elements from {}", open_path.display()),
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
    }

    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap_or_else(|e| {
        eprintln!("error: tokio runtime failed: {e}");
        std::process::exit(1);
    });

    let bind_addr = format!("127.0.0.1:{}", opts.port);
    let (addr, server_handle) = rt.block_on(async {
        let listener = tokio::net::TcpListener::bind(&bind_addr).await.unwrap_or_else(|e| {
            eprintln!("error: failed to bind loopback {bind_addr}: {e}");
            std::process::exit(1);
        });
        let local_addr = listener.local_addr().unwrap();
        let router = build_studio_router(state);
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        (local_addr, handle)
    });

    let url = loopback_url(addr);
    let init_script = build_webview_init_script(&session_jwt, &url).unwrap_or_else(|e| {
        eprintln!("error: {e}");
        std::process::exit(1);
    });
    println!("RevCraft Studio Desktop listening on {url}");

    if opts.headless {
        let _ = init_script;
        let _ = rt.block_on(tokio::signal::ctrl_c());
        server_handle.abort();
        return;
    }

    #[cfg(feature = "desktop-webview")]
    {
        if let Err(e) = run_native_webview_window(&opts.title, &url, &init_script) {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        server_handle.abort();
    }

    #[cfg(not(feature = "desktop-webview"))]
    {
        let _ = init_script;
        launch_os_app_window(&url);
        let _ = rt.block_on(tokio::signal::ctrl_c());
        server_handle.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use revcraft_rvt_writer::{CategoryId, ElementSpec, FeetBox, LevelSpec, RvtWriter};

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn desktop_cli_parses_options_and_rejects_secret_flags() {
        let def = parse_desktop_args(&s(&[])).unwrap();
        assert_eq!(def.port, 0);
        assert!(!def.headless);
        assert!(def.open_file.is_none());

        let parsed = parse_desktop_args(&s(&[
            "--port",
            "8799",
            "--data-dir",
            "/tmp/studio-desk",
            "--admin",
            "architect-1",
            "--title",
            "My BIM Studio",
            "--open-file",
            "tower.rvt",
            "--headless",
        ]))
        .unwrap();
        assert_eq!(parsed.port, 8799);
        assert_eq!(parsed.admin, "architect-1");
        assert_eq!(parsed.title, "My BIM Studio");
        assert_eq!(parsed.open_file, Some(PathBuf::from("tower.rvt")));
        assert!(parsed.headless);

        assert!(parse_desktop_args(&s(&["--secret", "abc"])).unwrap_err().contains("REVCRAFT_JWT_SECRET"));
        assert!(parse_desktop_args(&s(&["--token=xyz"])).unwrap_err().contains("REVCRAFT_JWT_SECRET"));
        assert!(parse_desktop_args(&s(&["--port", "not-a-port"])).is_err());
        assert!(parse_desktop_args(&s(&["--open-file"])).is_err());
        assert!(parse_desktop_args(&s(&["--unknown"])).is_err());
    }

    #[test]
    fn desktop_ephemeral_auth_and_webview_bootstrap_script_are_loopback_scoped() {
        let auth = generate_ephemeral_auth(None).unwrap();
        let jwt = auth.issue_jwt("studio-desktop", 3600, 1_700_000_000, Some(vec![DEFAULT_STUDIO_PROJECT_ID.to_string()])).unwrap();
        let origin = loopback_url("127.0.0.1:9123".parse().unwrap());
        assert_eq!(origin, "http://127.0.0.1:9123");
        let script = build_webview_init_script(&jwt, &origin).unwrap();
        assert!(script.contains("window.location.origin === \"http://127.0.0.1:9123\""));
        assert!(script.contains("sessionStorage.setItem('revcraft_token'"));
        assert!(build_webview_init_script("bad\njwt", &origin).is_err());
        assert!(build_webview_init_script(&jwt, "https://evil.example").is_err());
    }

    #[test]
    fn desktop_startup_preload_imports_local_rvt_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = RvtWriter::new_project(2025, "preload.rvt");
        w.add_level(LevelSpec { id: 1001, name: "Level 1".to_string(), elevation_feet: 0.0, building_story: true });
        w.add_element(ElementSpec {
            id: 2001,
            category: CategoryId::Wall,
            placed: true,
            bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [10.0, 1.0, 10.0] },
            refs: vec![1001],
        });
        let rvt_path = dir.path().join("sample.rvt");
        std::fs::write(&rvt_path, w.to_bytes().unwrap()).unwrap();

        let auth = generate_ephemeral_auth(None).unwrap();
        let store = SqliteWorkshareStore::open(dir.path().join("ws.db")).unwrap();
        let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).unwrap();
        let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-desktop", store, auth, blobs).unwrap();

        let count = preload_startup_file(&state, &rvt_path, "studio-desktop").unwrap();
        assert_eq!(count, 1);

        // Case-insensitive extension detection + unsupported extension rejection
        assert_eq!(detect_import_format(Path::new("MODEL.IFC")).unwrap(), "ifc");
        assert_eq!(detect_import_format(Path::new("MODEL.RVT")).unwrap(), "rvt");
        assert!(detect_import_format(Path::new("bad.txt")).is_err());

        // Missing file, oversized (> 4 MiB) file, and corrupt .ifc/.rvt files fail closed
        assert!(preload_startup_file(&state, &dir.path().join("missing.rvt"), "studio-desktop").is_err());

        let big_path = dir.path().join("huge.ifc");
        std::fs::write(&big_path, vec![b'X'; MAX_IMPORT_BYTES + 1]).unwrap();
        assert!(preload_startup_file(&state, &big_path, "studio-desktop").unwrap_err().contains("byte limit"));

        let corrupt_ifc = dir.path().join("corrupt.ifc");
        std::fs::write(&corrupt_ifc, b"not-valid-ifc").unwrap();
        assert!(preload_startup_file(&state, &corrupt_ifc, "studio-desktop").is_err());

        let corrupt_rvt = dir.path().join("corrupt.rvt");
        std::fs::write(&corrupt_rvt, b"not-valid-rvt").unwrap();
        assert!(preload_startup_file(&state, &corrupt_rvt, "studio-desktop").is_err());
    }
}
