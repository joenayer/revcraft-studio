#![forbid(unsafe_code)]
//! Standalone RevCraft Studio 3D Web/Desktop UI binary.
//!
//! Environment variables:
//! - `REVCRAFT_JWT_SECRET` (required, >= 32 bytes): HS256 signing secret
//! - `REVCRAFT_STUDIO_ADDR` (optional, default `127.0.0.1:8790`): bind address
//! - `REVCRAFT_STUDIO_DATA_DIR` (optional, default `./revcraft-studio-data`): SQLite WAL & blob storage directory
//! - `REVCRAFT_STUDIO_ADMIN` (optional, default `studio-admin`): initial admin actor name

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use revcraft_cloud_workshare::auth::AuthConfig;
use revcraft_cloud_workshare::blob_store::SnapshotBlobStore;
use revcraft_cloud_workshare::sqlite_store::SqliteWorkshareStore;
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioState, build_studio_router};

#[derive(Debug, Clone, PartialEq, Eq)]
struct CliOptions {
    show_help: bool,
    print_dev_token: bool,
}

fn parse_cli_args(args: &[String]) -> Result<CliOptions, String> {
    if args.iter().any(|a| a.starts_with("--secret") || a.starts_with("--token")) {
        return Err("secrets and tokens must be supplied via REVCRAFT_JWT_SECRET env var, never CLI flags".to_string());
    }
    let show_help = args.iter().any(|a| a == "--help" || a == "-h");
    let print_dev_token = args.iter().any(|a| a == "--print-dev-token");
    for a in args {
        if !matches!(a.as_str(), "--help" | "-h" | "--print-dev-token") {
            return Err(format!("unknown CLI flag '{a}' (use --help)"));
        }
    }
    Ok(CliOptions { show_help, print_dev_token })
}

fn build_auth_from_secret(secret: Option<String>) -> Result<AuthConfig, String> {
    let raw = secret.ok_or_else(|| "REVCRAFT_JWT_SECRET environment variable is required (>= 32 bytes)".to_string())?;
    AuthConfig::new(raw.into_bytes()).map_err(|e| format!("invalid REVCRAFT_JWT_SECRET: {e}"))
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opts = parse_cli_args(&args).unwrap_or_else(|e| {
        eprintln!("error: {e}");
        std::process::exit(2);
    });
    if opts.show_help {
        println!(
            "revcraft-studio-ui — Interactive 3D BIM Studio (revcraft-rvt-writer + revcraft-cloud-workshare)\n\
             ENV:\n\
               REVCRAFT_JWT_SECRET       Required HS256 secret (>= 32 bytes; never passed via CLI)\n\
               REVCRAFT_STUDIO_ADDR      Bind address (default: 127.0.0.1:8790)\n\
               REVCRAFT_STUDIO_DATA_DIR  SQLite WAL + blob directory (default: ./revcraft-studio-data)\n\
               REVCRAFT_STUDIO_ADMIN     Initial admin user (default: studio-admin)\n\
             FLAGS:\n\
               --print-dev-token         Print a 12-hour HS256 JWT for REVCRAFT_STUDIO_ADMIN on stdout (local dev only)"
        );
        return;
    }

    let auth = build_auth_from_secret(std::env::var("REVCRAFT_JWT_SECRET").ok()).unwrap_or_else(|e| {
        eprintln!("error: {e}");
        std::process::exit(2);
    });

    let addr = std::env::var("REVCRAFT_STUDIO_ADDR").unwrap_or_else(|_| "127.0.0.1:8790".to_string());
    let data_dir = PathBuf::from(std::env::var("REVCRAFT_STUDIO_DATA_DIR").unwrap_or_else(|_| "./revcraft-studio-data".to_string()));
    let admin = std::env::var("REVCRAFT_STUDIO_ADMIN").unwrap_or_else(|_| "studio-admin".to_string());

    let store = SqliteWorkshareStore::open(data_dir.join("workshare.db")).unwrap_or_else(|e| {
        eprintln!("error: failed to open SQLite WAL store: {e}");
        std::process::exit(1);
    });
    let blobs = SnapshotBlobStore::open(data_dir.join("blobs")).unwrap_or_else(|e| {
        eprintln!("error: failed to open snapshot blob store: {e}");
        std::process::exit(1);
    });

    if opts.print_dev_token {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        if let Ok(tok) = auth.issue_jwt(&admin, 12 * 3600, now, None) {
            println!("DEV_BEARER_TOKEN={tok}");
        }
    }

    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, admin, store, auth, blobs).unwrap_or_else(|e| {
        eprintln!("error: failed to initialize studio state: {e}");
        std::process::exit(1);
    });
    let router = build_studio_router(state);
    let listener = tokio::net::TcpListener::bind(&addr).await.unwrap_or_else(|e| {
        eprintln!("error: failed to bind {addr}: {e}");
        std::process::exit(1);
    });
    println!("RevCraft Studio UI listening on http://{addr}");
    if let Err(e) = axum::serve(listener, router).await {
        eprintln!("error: server exited: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn cli_rejects_secret_and_token_flags_and_parses_known_options() {
        assert_eq!(parse_cli_args(&s(&[])).unwrap(), CliOptions { show_help: false, print_dev_token: false });
        assert_eq!(parse_cli_args(&s(&["--help"])).unwrap(), CliOptions { show_help: true, print_dev_token: false });
        assert_eq!(parse_cli_args(&s(&["-h"])).unwrap(), CliOptions { show_help: true, print_dev_token: false });
        assert_eq!(parse_cli_args(&s(&["--print-dev-token"])).unwrap(), CliOptions { show_help: false, print_dev_token: true });

        assert!(parse_cli_args(&s(&["--secret", "abc"])).unwrap_err().contains("REVCRAFT_JWT_SECRET"));
        assert!(parse_cli_args(&s(&["--secret=abc"])).unwrap_err().contains("REVCRAFT_JWT_SECRET"));
        assert!(parse_cli_args(&s(&["--token", "xyz"])).unwrap_err().contains("REVCRAFT_JWT_SECRET"));
        assert!(parse_cli_args(&s(&["--token=xyz"])).unwrap_err().contains("REVCRAFT_JWT_SECRET"));
        assert!(parse_cli_args(&s(&["--unknown"])).unwrap_err().contains("unknown CLI flag"));
    }

    #[test]
    fn jwt_secret_env_validation_fails_closed_when_missing_or_short() {
        assert!(build_auth_from_secret(None).unwrap_err().contains("required"));
        assert!(build_auth_from_secret(Some("short-secret".to_string())).unwrap_err().contains("invalid REVCRAFT_JWT_SECRET"));
        assert!(build_auth_from_secret(Some("0123456789abcdef0123456789abcdef".to_string())).is_ok());
    }
}
