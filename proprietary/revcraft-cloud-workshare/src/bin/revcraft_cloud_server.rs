//! Standalone self-hosted RevCraft Cloud Worksharing server binary.
//!
//! Secrets are read strictly from environment variables (never CLI flags) so
//! credentials do not leak into process listings (`ps`). Non-loopback bindings
//! require explicit `--allow-non-loopback` acknowledgement (e.g. behind a TLS
//! reverse proxy).

#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use revcraft_cloud_workshare::auth::AuthConfig;
use revcraft_cloud_workshare::blob_store::SnapshotBlobStore;
use revcraft_cloud_workshare::oidc_discovery::{
    DEFAULT_OIDC_REFRESH_SECS, MAX_OIDC_REFRESH_SECS, MIN_OIDC_REFRESH_SECS, OidcJwksRefresher, RemoteOidcSource,
};
use revcraft_cloud_workshare::server::{WorkshareServerState, build_router};
use revcraft_cloud_workshare::sqlite_store::SqliteWorkshareStore;

struct CliConfig {
    bind: SocketAddr,
    db: PathBuf,
    blobs_dir: Option<PathBuf>,
    jwt_secret_env: String,
    api_key_env: Option<String>,
    api_key_user: String,
    allow_non_loopback: bool,
    issue_token_user: Option<String>,
    issue_token_ttl_s: u64,
    issue_token_projects: Vec<String>,
}

fn usage() -> &'static str {
    "revcraft-cloud-server — Self-hosted RevCraft Cloud Worksharing HTTP/WebSocket server\n\n\
     OPTIONS:\n\
       --bind <addr:port>          Listen address (default: 127.0.0.1:8790)\n\
       --db <path>                 SQLite WAL database path (default: ./revcraft-workshare.db)\n\
       --blobs-dir <dir>           Optional content-addressed SHA-256 snapshot blob directory\n\
       --jwt-secret-env <VAR>      Env var holding >=32-byte HS256 secret (default: REVCRAFT_JWT_SECRET)\n\
       --api-key-env <VAR>         Optional env var holding >=16-char bootstrap API key\n\
       --api-key-user <user>       Username bound to --api-key-env (default: service-admin)\n\
       --allow-non-loopback        Allow binding non-loopback address (use behind TLS proxy)\n\
       --issue-token <user>        Mint an HS256 JWT for <user>, print to stdout, and exit\n\
       --ttl-s <seconds>           Token TTL for --issue-token (default: 3600)\n\
       --project <project_id>      Optional project scope for --issue-token (repeatable)\n\
       -h, --help                  Show this help\n\n\
     OPTIONAL ENTERPRISE OIDC/JWKS ENV VARS (RS256 & ES256 SSO; REVCRAFT_JWT_SECRET remains mandatory;\n\
       set exactly ONE of JWKS_JSON, DISCOVERY_URL, or JWKS_URL):\n\
       REVCRAFT_OIDC_ISSUER        Expected OIDC `iss` claim (e.g. https://login.microsoftonline.com/.../v2.0)\n\
       REVCRAFT_OIDC_AUDIENCE      Expected OIDC `aud` claim (client/app ID)\n\
       REVCRAFT_OIDC_JWKS_JSON     Static JWKS JSON document\n\
       REVCRAFT_OIDC_DISCOVERY_URL Live HTTPS /.well-known/openid-configuration URL (auto-discovers jwks_uri)\n\
       REVCRAFT_OIDC_JWKS_URL      Live HTTPS JWKS endpoint URL (direct fetch without discovery)\n\
       REVCRAFT_OIDC_REFRESH_SECS  Optional background JWKS refresh interval (30..=86400, default: 300)\n\
       REVCRAFT_OIDC_USER_CLAIM    Optional claim mapped to username (sub|email|preferred_username, default: sub)\n"
}

fn parse_args(args: &[String]) -> Result<Option<CliConfig>, String> {
    let mut cfg = CliConfig {
        bind: "127.0.0.1:8790".parse().expect("valid default socket addr"),
        db: PathBuf::from("revcraft-workshare.db"),
        blobs_dir: None,
        jwt_secret_env: "REVCRAFT_JWT_SECRET".to_string(),
        api_key_env: None,
        api_key_user: "service-admin".to_string(),
        allow_non_loopback: false,
        issue_token_user: None,
        issue_token_ttl_s: 3600,
        issue_token_projects: Vec::new(),
    };

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => return Ok(None),
            "--allow-non-loopback" => {
                cfg.allow_non_loopback = true;
                i += 1;
            }
            "--bind" => {
                let v = args.get(i + 1).ok_or("--bind requires an address")?;
                cfg.bind = v.parse().map_err(|e| format!("invalid --bind address '{v}': {e}"))?;
                i += 2;
            }
            "--db" => {
                let v = args.get(i + 1).ok_or("--db requires a path")?;
                cfg.db = PathBuf::from(v);
                i += 2;
            }
            "--blobs-dir" => {
                let v = args.get(i + 1).ok_or("--blobs-dir requires a directory path")?;
                cfg.blobs_dir = Some(PathBuf::from(v));
                i += 2;
            }
            "--jwt-secret-env" => {
                let v = args.get(i + 1).ok_or("--jwt-secret-env requires an env var name")?;
                cfg.jwt_secret_env = v.clone();
                i += 2;
            }
            "--api-key-env" => {
                let v = args.get(i + 1).ok_or("--api-key-env requires an env var name")?;
                cfg.api_key_env = Some(v.clone());
                i += 2;
            }
            "--api-key-user" => {
                let v = args.get(i + 1).ok_or("--api-key-user requires a username")?;
                cfg.api_key_user = v.clone();
                i += 2;
            }
            "--issue-token" => {
                let v = args.get(i + 1).ok_or("--issue-token requires a username")?;
                cfg.issue_token_user = Some(v.clone());
                i += 2;
            }
            "--ttl-s" => {
                let v = args.get(i + 1).ok_or("--ttl-s requires seconds")?;
                cfg.issue_token_ttl_s = v.parse().map_err(|e| format!("invalid --ttl-s '{v}': {e}"))?;
                i += 2;
            }
            "--project" => {
                let v = args.get(i + 1).ok_or("--project requires a project_id")?;
                cfg.issue_token_projects.push(v.clone());
                i += 2;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(Some(cfg))
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cfg = match parse_args(&args) {
        Ok(Some(c)) => c,
        Ok(None) => {
            print!("{}", usage());
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("error: {e}\n\n{}", usage());
            return ExitCode::from(2);
        }
    };

    let jwt_secret = match std::env::var(&cfg.jwt_secret_env) {
        Ok(val) if !val.is_empty() => val,
        _ => {
            eprintln!("error: environment variable {} must be set to a >=32-byte HS256 JWT secret", cfg.jwt_secret_env);
            return ExitCode::from(2);
        }
    };

    let mut auth = match AuthConfig::new(jwt_secret.as_bytes().to_vec()) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: invalid JWT configuration: {e}");
            return ExitCode::from(2);
        }
    };

    if let Some(user) = &cfg.issue_token_user {
        let now_s = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let scopes = if cfg.issue_token_projects.is_empty() { None } else { Some(cfg.issue_token_projects.clone()) };
        match auth.issue_jwt(user, cfg.issue_token_ttl_s, now_s, scopes) {
            Ok(tok) => {
                println!("{tok}");
                return ExitCode::SUCCESS;
            }
            Err(e) => {
                eprintln!("error: failed to issue token: {e}");
                return ExitCode::from(1);
            }
        }
    }

    if !cfg.bind.ip().is_loopback() && !cfg.allow_non_loopback {
        eprintln!(
            "error: refusing to bind non-loopback address {} without --allow-non-loopback (terminate TLS at a reverse proxy)",
            cfg.bind
        );
        return ExitCode::from(2);
    }

    if let Some(api_env) = &cfg.api_key_env {
        let raw_key = match std::env::var(api_env) {
            Ok(val) if !val.is_empty() => val,
            _ => {
                eprintln!("error: --api-key-env specified {api_env}, but it is unset or empty");
                return ExitCode::from(2);
            }
        };
        if let Err(e) = auth.register_api_key(&raw_key, &cfg.api_key_user, None, None) {
            eprintln!("error: invalid bootstrap API key: {e}");
            return ExitCode::from(2);
        }
    }

    let oidc_iss = std::env::var("REVCRAFT_OIDC_ISSUER").ok().filter(|s| !s.trim().is_empty());
    let oidc_aud = std::env::var("REVCRAFT_OIDC_AUDIENCE").ok().filter(|s| !s.trim().is_empty());
    let oidc_jwks = std::env::var("REVCRAFT_OIDC_JWKS_JSON").ok().filter(|s| !s.trim().is_empty());
    let oidc_discovery_url = std::env::var("REVCRAFT_OIDC_DISCOVERY_URL").ok().filter(|s| !s.trim().is_empty());
    let oidc_jwks_url = std::env::var("REVCRAFT_OIDC_JWKS_URL").ok().filter(|s| !s.trim().is_empty());
    let oidc_refresh_secs = std::env::var("REVCRAFT_OIDC_REFRESH_SECS").ok().filter(|s| !s.trim().is_empty());
    let oidc_claim = std::env::var("REVCRAFT_OIDC_USER_CLAIM").ok().filter(|s| !s.trim().is_empty());
    let oidc_mode = match configure_oidc_from_env(
        &mut auth,
        OidcEnvVars {
            issuer: oidc_iss,
            audience: oidc_aud,
            jwks_json: oidc_jwks,
            discovery_url: oidc_discovery_url,
            jwks_url: oidc_jwks_url,
            refresh_secs: oidc_refresh_secs,
            user_claim: oidc_claim,
        },
    ) {
        Ok(mode) => mode,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    let store = match SqliteWorkshareStore::open(&cfg.db) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: failed to open SQLite WAL store {:?}: {e}", cfg.db);
            return ExitCode::from(1);
        }
    };

    let state = if let Some(blobs_dir) = &cfg.blobs_dir {
        let blobs = match SnapshotBlobStore::open(blobs_dir) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("error: failed to open snapshot blob store {:?}: {e}", blobs_dir);
                return ExitCode::from(1);
            }
        };
        WorkshareServerState::with_blob_store(store, auth, blobs)
    } else {
        WorkshareServerState::new(store, auth)
    };

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let oidc_refresh_handle = if let OidcEnvMode::Remote(remote_source) = oidc_mode {
        let mut refresher = match OidcJwksRefresher::new(remote_source, state.auth.clone()) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("error: invalid remote OIDC configuration: {e}");
                return ExitCode::from(2);
            }
        };
        if let Err(e) = refresher.bootstrap().await {
            eprintln!("error: initial OIDC discovery/JWKS bootstrap failed: {e}");
            return ExitCode::from(2);
        }
        Some(refresher.spawn_background_refresh(shutdown_rx))
    } else {
        None
    };

    let app = build_router(state);
    let listener = match tokio::net::TcpListener::bind(cfg.bind).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("error: failed to bind {}: {e}", cfg.bind);
            return ExitCode::from(1);
        }
    };

    let actual_addr = listener.local_addr().unwrap_or(cfg.bind);
    eprintln!("revcraft-cloud-server listening on http://{actual_addr} (db={:?}, blobs={:?})", cfg.db, cfg.blobs_dir);

    let shutdown = async move {
        #[cfg(unix)]
        {
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(mut sigterm) => {
                    tokio::select! {
                        _ = tokio::signal::ctrl_c() => {}
                        _ = sigterm.recv() => {}
                    }
                }
                Err(_) => {
                    let _ = tokio::signal::ctrl_c().await;
                }
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
        let _ = shutdown_tx.send(true);
        eprintln!("revcraft-cloud-server shutting down cleanly");
    };

    let serve_res = axum::serve(listener, app).with_graceful_shutdown(shutdown).await;
    if let Some(handle) = oidc_refresh_handle {
        let _ = handle.await;
    }
    if let Err(e) = serve_res {
        eprintln!("error: server exited with error: {e}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

#[derive(Default)]
struct OidcEnvVars {
    issuer: Option<String>,
    audience: Option<String>,
    jwks_json: Option<String>,
    discovery_url: Option<String>,
    jwks_url: Option<String>,
    refresh_secs: Option<String>,
    user_claim: Option<String>,
}

enum OidcEnvMode {
    Disabled,
    Static,
    Remote(RemoteOidcSource),
}

fn configure_oidc_from_env(auth: &mut AuthConfig, env: OidcEnvVars) -> Result<OidcEnvMode, String> {
    let any_set = env.issuer.is_some()
        || env.audience.is_some()
        || env.jwks_json.is_some()
        || env.discovery_url.is_some()
        || env.jwks_url.is_some()
        || env.refresh_secs.is_some()
        || env.user_claim.is_some();
    if !any_set {
        return Ok(OidcEnvMode::Disabled);
    }

    let Some(iss) = env.issuer else {
        return Err("partial OIDC configuration; REVCRAFT_OIDC_ISSUER is required".to_string());
    };
    let Some(aud) = env.audience else {
        return Err("partial OIDC configuration; REVCRAFT_OIDC_AUDIENCE is required".to_string());
    };

    let source_count =
        usize::from(env.jwks_json.is_some()) + usize::from(env.discovery_url.is_some()) + usize::from(env.jwks_url.is_some());
    if source_count == 0 {
        return Err(
            "partial OIDC configuration; set exactly one of REVCRAFT_OIDC_JWKS_JSON, REVCRAFT_OIDC_DISCOVERY_URL, or REVCRAFT_OIDC_JWKS_URL"
                .to_string(),
        );
    }
    if source_count > 1 {
        return Err(
            "conflicting OIDC configuration; set only one of REVCRAFT_OIDC_JWKS_JSON, REVCRAFT_OIDC_DISCOVERY_URL, or REVCRAFT_OIDC_JWKS_URL"
                .to_string(),
        );
    }

    if let Some(jwks) = env.jwks_json {
        if env.refresh_secs.is_some() {
            return Err("REVCRAFT_OIDC_REFRESH_SECS is only valid with REVCRAFT_OIDC_DISCOVERY_URL or REVCRAFT_OIDC_JWKS_URL".to_string());
        }
        auth.add_oidc_provider_jwks_json(iss, aud, env.user_claim.as_deref(), &jwks)
            .map_err(|e| format!("invalid OIDC/JWKS configuration: {e}"))?;
        return Ok(OidcEnvMode::Static);
    }

    let refresh_interval_s = match env.refresh_secs {
        Some(raw) => {
            let parsed =
                raw.trim().parse::<u64>().map_err(|_| format!("invalid REVCRAFT_OIDC_REFRESH_SECS `{raw}` (expected integer seconds)"))?;
            if !(MIN_OIDC_REFRESH_SECS..=MAX_OIDC_REFRESH_SECS).contains(&parsed) {
                return Err(format!("REVCRAFT_OIDC_REFRESH_SECS must be within {MIN_OIDC_REFRESH_SECS}..={MAX_OIDC_REFRESH_SECS}"));
            }
            parsed
        }
        None => DEFAULT_OIDC_REFRESH_SECS,
    };

    let remote = RemoteOidcSource {
        issuer: iss,
        audience: aud,
        user_claim: env.user_claim,
        discovery_url: env.discovery_url,
        jwks_url: env.jwks_url,
        refresh_interval_s,
        allow_loopback_http: false,
        tls_config: None,
    };
    // Validate syntax/SSRF eagerly before returning Remote mode.
    let probe_auth = std::sync::Arc::new(auth.clone());
    OidcJwksRefresher::new(remote.clone(), probe_auth).map_err(|e| format!("invalid remote OIDC configuration: {e}"))?;
    Ok(OidcEnvMode::Remote(remote))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configure_oidc_from_env_fails_closed_on_partial_or_invalid_config() {
        let mut auth = AuthConfig::new(b"0123456789abcdef0123456789abcdef".to_vec()).unwrap();
        assert!(matches!(configure_oidc_from_env(&mut auth, OidcEnvVars::default()).unwrap(), OidcEnvMode::Disabled));
        // Stray REVCRAFT_OIDC_USER_CLAIM or REFRESH_SECS without issuer/audience must fail closed.
        assert!(configure_oidc_from_env(&mut auth, OidcEnvVars { user_claim: Some("email".into()), ..Default::default() }).is_err());
        assert!(configure_oidc_from_env(&mut auth, OidcEnvVars { refresh_secs: Some("60".into()), ..Default::default() }).is_err());
        // Partial issuer+audience without JWKS/discovery source must fail closed.
        assert!(
            configure_oidc_from_env(
                &mut auth,
                OidcEnvVars { issuer: Some("https://idp.example".into()), audience: Some("app".into()), ..Default::default() }
            )
            .is_err()
        );
        // Conflicting static + remote sources must fail closed.
        assert!(
            configure_oidc_from_env(
                &mut auth,
                OidcEnvVars {
                    issuer: Some("https://idp.example".into()),
                    audience: Some("app".into()),
                    jwks_json: Some("{\"keys\":[]}".into()),
                    discovery_url: Some("https://idp.example/.well-known/openid-configuration".into()),
                    ..Default::default()
                }
            )
            .is_err()
        );
        // Conflicting discovery_url + jwks_url must fail closed.
        assert!(
            configure_oidc_from_env(
                &mut auth,
                OidcEnvVars {
                    issuer: Some("https://idp.example".into()),
                    audience: Some("app".into()),
                    discovery_url: Some("https://idp.example/.well-known/openid-configuration".into()),
                    jwks_url: Some("https://idp.example/keys".into()),
                    ..Default::default()
                }
            )
            .is_err()
        );
        // REFRESH_SECS paired with static JWKS_JSON must fail closed.
        assert!(
            configure_oidc_from_env(
                &mut auth,
                OidcEnvVars {
                    issuer: Some("https://idp.example".into()),
                    audience: Some("app".into()),
                    jwks_json: Some("{\"keys\":[]}".into()),
                    refresh_secs: Some("60".into()),
                    ..Default::default()
                }
            )
            .is_err()
        );
        // Out-of-range REFRESH_SECS (< 30, > 86400) and non-numeric must fail closed.
        for bad_refresh in ["5", "86401", "abc"] {
            assert!(
                configure_oidc_from_env(
                    &mut auth,
                    OidcEnvVars {
                        issuer: Some("https://idp.example".into()),
                        audience: Some("app".into()),
                        discovery_url: Some("https://idp.example/.well-known/openid-configuration".into()),
                        refresh_secs: Some(bad_refresh.into()),
                        ..Default::default()
                    }
                )
                .is_err(),
                "expected error for REVCRAFT_OIDC_REFRESH_SECS={bad_refresh}"
            );
        }
        // SSRF private/HTTP discovery URL must fail closed.
        assert!(
            configure_oidc_from_env(
                &mut auth,
                OidcEnvVars {
                    issuer: Some("https://idp.example".into()),
                    audience: Some("app".into()),
                    discovery_url: Some("http://169.254.169.254/latest/meta-data".into()),
                    ..Default::default()
                }
            )
            .is_err()
        );
        // Valid remote discovery config succeeds.
        assert!(matches!(
            configure_oidc_from_env(
                &mut auth,
                OidcEnvVars {
                    issuer: Some("https://idp.example".into()),
                    audience: Some("app".into()),
                    discovery_url: Some("https://idp.example/.well-known/openid-configuration".into()),
                    refresh_secs: Some("120".into()),
                    user_claim: Some("email".into()),
                    ..Default::default()
                }
            )
            .unwrap(),
            OidcEnvMode::Remote(_)
        ));
        // Valid direct remote JWKS URL config succeeds.
        assert!(matches!(
            configure_oidc_from_env(
                &mut auth,
                OidcEnvVars {
                    issuer: Some("https://idp.example".into()),
                    audience: Some("app".into()),
                    jwks_url: Some("https://idp.example/oauth2/v1/keys".into()),
                    refresh_secs: Some("86400".into()),
                    ..Default::default()
                }
            )
            .unwrap(),
            OidcEnvMode::Remote(_)
        ));
        // Valid static JWKS JSON config succeeds.
        let valid_static_jwks = r#"{"keys":[{"kty":"EC","crv":"P-256","use":"sig","alg":"ES256","kid":"s1","x":"f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU","y":"x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0"}]}"#;
        assert!(matches!(
            configure_oidc_from_env(
                &mut auth,
                OidcEnvVars {
                    issuer: Some("https://idp.example".into()),
                    audience: Some("app".into()),
                    jwks_json: Some(valid_static_jwks.into()),
                    ..Default::default()
                }
            )
            .unwrap(),
            OidcEnvMode::Static
        ));
    }
}
