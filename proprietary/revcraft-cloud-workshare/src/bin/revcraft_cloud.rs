//! Standalone `revcraft-cloud` CLI for live self-hosted cloud worksharing operations.
//!
//! Security invariant: authentication tokens MUST come from `REVCRAFT_CLOUD_TOKEN` (environment
//! variable) and are rejected if passed on the command line (avoiding `/proc/<pid>/cmdline` leaks).

#![forbid(unsafe_code)]

use std::env;
use std::process::ExitCode;

use revcraft_cloud_workshare::bcf_zip::BcfVersion;
use revcraft_cloud_workshare::client::WorkshareClient;

#[derive(Debug, PartialEq, Eq)]
enum CliCommand {
    Help,
    Status { project_id: String },
    Borrow { project_id: String, workset: String, ttl_s: u64 },
    RelinquishAll { project_id: String },
    Pull { project_id: String, since_rev: u64 },
    History { project_id: String, limit: usize },
    Issues { project_id: String },
    Packages { project_id: String },
    Links { project_id: String },
    Artifacts { project_id: String },
    AuditVerify { project_id: String },
    Submittals { project_id: String },
    BcfExport { project_id: String, out_path: String, version: BcfVersion },
    WebhookDeliveries { project_id: String, limit: usize },
}

fn ensure_argc(args: &[String], min: usize, max: usize, usage: &str) -> Result<(), String> {
    if args.len() < min || args.len() > max {
        return Err(format!("usage: {usage}"));
    }
    Ok(())
}

fn parse_args(args: &[String]) -> Result<CliCommand, String> {
    if args.iter().any(|a| a == "--token" || a.starts_with("--token=")) {
        return Err("passing --token on the command line is forbidden; set REVCRAFT_CLOUD_TOKEN env var instead".to_string());
    }
    let Some(cmd) = args.first().map(String::as_str) else {
        return Ok(CliCommand::Help);
    };
    match cmd {
        "-h" | "--help" | "help" => Ok(CliCommand::Help),
        "status" => {
            ensure_argc(args, 2, 2, "revcraft-cloud status <project_id>")?;
            Ok(CliCommand::Status { project_id: args[1].clone() })
        }
        "borrow" => {
            ensure_argc(args, 3, 4, "revcraft-cloud borrow <project_id> <workset> [ttl_s]")?;
            let ttl_s = match args.get(3) {
                Some(raw) => raw.parse::<u64>().map_err(|_| format!("invalid ttl_s `{raw}`"))?,
                None => 3_600,
            };
            Ok(CliCommand::Borrow { project_id: args[1].clone(), workset: args[2].clone(), ttl_s })
        }
        "relinquish-all" => {
            ensure_argc(args, 2, 2, "revcraft-cloud relinquish-all <project_id>")?;
            Ok(CliCommand::RelinquishAll { project_id: args[1].clone() })
        }
        "pull" => {
            ensure_argc(args, 2, 3, "revcraft-cloud pull <project_id> [since_rev]")?;
            let since_rev = match args.get(2) {
                Some(raw) => raw.parse::<u64>().map_err(|_| format!("invalid since_rev `{raw}`"))?,
                None => 0,
            };
            Ok(CliCommand::Pull { project_id: args[1].clone(), since_rev })
        }
        "history" => {
            ensure_argc(args, 2, 3, "revcraft-cloud history <project_id> [limit]")?;
            let limit = match args.get(2) {
                Some(raw) => raw.parse::<usize>().map_err(|_| format!("invalid limit `{raw}`"))?,
                None => 50,
            };
            Ok(CliCommand::History { project_id: args[1].clone(), limit })
        }
        "issues" => {
            ensure_argc(args, 2, 2, "revcraft-cloud issues <project_id>")?;
            Ok(CliCommand::Issues { project_id: args[1].clone() })
        }
        "packages" => {
            ensure_argc(args, 2, 2, "revcraft-cloud packages <project_id>")?;
            Ok(CliCommand::Packages { project_id: args[1].clone() })
        }
        "links" => {
            ensure_argc(args, 2, 2, "revcraft-cloud links <project_id>")?;
            Ok(CliCommand::Links { project_id: args[1].clone() })
        }
        "artifacts" => {
            ensure_argc(args, 2, 2, "revcraft-cloud artifacts <project_id>")?;
            Ok(CliCommand::Artifacts { project_id: args[1].clone() })
        }
        "audit-verify" => {
            ensure_argc(args, 2, 2, "revcraft-cloud audit-verify <project_id>")?;
            Ok(CliCommand::AuditVerify { project_id: args[1].clone() })
        }
        "submittals" => {
            ensure_argc(args, 2, 2, "revcraft-cloud submittals <project_id>")?;
            Ok(CliCommand::Submittals { project_id: args[1].clone() })
        }
        "bcf-export" => {
            ensure_argc(args, 3, 5, "revcraft-cloud bcf-export <project_id> <out_path.bcfzip> [--version 2.1|3.0]")?;
            let version = match args.len() {
                3 => BcfVersion::V2_1,
                5 if args[3] == "--version" => BcfVersion::parse_str(&args[4]).map_err(|e| e.to_string())?,
                _ => return Err("usage: revcraft-cloud bcf-export <project_id> <out_path.bcfzip> [--version 2.1|3.0]".to_string()),
            };
            Ok(CliCommand::BcfExport { project_id: args[1].clone(), out_path: args[2].clone(), version })
        }
        "webhook-deliveries" => {
            ensure_argc(args, 2, 3, "revcraft-cloud webhook-deliveries <project_id> [limit]")?;
            let limit = match args.get(2) {
                Some(raw) => raw.parse::<usize>().map_err(|_| format!("invalid limit `{raw}`"))?,
                None => 50,
            };
            Ok(CliCommand::WebhookDeliveries { project_id: args[1].clone(), limit })
        }
        other => Err(format!("unknown subcommand `{other}` (run `revcraft-cloud --help`)")),
    }
}

fn to_json<T: serde::Serialize>(value: T) -> Result<serde_json::Value, revcraft_cloud_workshare::WorkshareError> {
    serde_json::to_value(value).map_err(|e| revcraft_cloud_workshare::WorkshareError::Persistence(e.to_string()))
}

fn print_help() {
    println!(
        "revcraft-cloud — Self-hosted RevCraft Cloud Worksharing CLI\n\n\
         ENVIRONMENT:\n\
         \x20 REVCRAFT_CLOUD_URL    Base server URL (default: http://127.0.0.1:8787)\n\
         \x20 REVCRAFT_CLOUD_TOKEN  Bearer token (HS256/OIDC JWT or API key; required for project commands)\n\n\
         COMMANDS:\n\
         \x20 status <project_id>\n\
         \x20 borrow <project_id> <workset> [ttl_s]\n\
         \x20 relinquish-all <project_id>\n\
         \x20 pull <project_id> [since_rev]\n\
         \x20 history <project_id> [limit]\n\
         \x20 issues <project_id>\n\
         \x20 packages <project_id>\n\
         \x20 links <project_id>\n\
         \x20 artifacts <project_id>\n\
         \x20 audit-verify <project_id>\n\
         \x20 submittals <project_id>\n\
         \x20 bcf-export <project_id> <out_path.bcfzip> [--version 2.1|3.0]\n\
         \x20 webhook-deliveries <project_id> [limit]"
    );
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let cmd = match parse_args(&args) {
        Ok(CliCommand::Help) => {
            print_help();
            return ExitCode::SUCCESS;
        }
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    let base_url = env::var("REVCRAFT_CLOUD_URL").unwrap_or_else(|_| "http://127.0.0.1:8787".to_string());
    let token = match env::var("REVCRAFT_CLOUD_TOKEN") {
        Ok(t) if !t.trim().is_empty() => t,
        _ => {
            eprintln!("error: REVCRAFT_CLOUD_TOKEN environment variable is required");
            return ExitCode::from(2);
        }
    };
    let client = match WorkshareClient::new(&base_url, token) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: invalid REVCRAFT_CLOUD_URL: {e}");
            return ExitCode::from(2);
        }
    };

    let mut exit_on_ok = ExitCode::SUCCESS;
    let output = match cmd {
        CliCommand::Help => unreachable!(),
        CliCommand::Status { project_id } => client
            .get_live_model(&project_id)
            .await
            .map(|(rev, elems)| serde_json::json!({ "project_id": project_id, "revision": rev, "element_count": elems.len() })),
        CliCommand::Borrow { project_id, workset, ttl_s } => client.borrow_workset(&project_id, &workset, ttl_s).await.and_then(to_json),
        CliCommand::RelinquishAll { project_id } => {
            client.relinquish_all_mine(&project_id).await.map(|ws| serde_json::json!({ "relinquished": ws }))
        }
        CliCommand::Pull { project_id, since_rev } => client.pull_delta_since(&project_id, since_rev).await.and_then(to_json),
        CliCommand::History { project_id, limit } => client.list_revisions(&project_id, None, limit).await.and_then(to_json),
        CliCommand::Issues { project_id } => client.list_issues(&project_id, None).await.and_then(to_json),
        CliCommand::Packages { project_id } => client.list_design_packages(&project_id).await.and_then(to_json),
        CliCommand::Links { project_id } => client.list_linked_models(&project_id).await.and_then(to_json),
        CliCommand::Artifacts { project_id } => client.list_artifacts(&project_id, None).await.and_then(to_json),
        CliCommand::AuditVerify { project_id } => client.verify_audit_chain(&project_id).await.and_then(|r| {
            if !r.valid {
                exit_on_ok = ExitCode::FAILURE;
            }
            to_json(r)
        }),
        CliCommand::Submittals { project_id } => client.list_submittals(&project_id, None).await.and_then(to_json),
        CliCommand::BcfExport { project_id, out_path, version } => match client.export_bcfzip_with_version(&project_id, version).await {
            Ok(bytes) => match std::fs::write(&out_path, &bytes) {
                Ok(()) => {
                    Ok(serde_json::json!({ "project_id": project_id, "path": out_path, "version": version.as_str(), "bytes": bytes.len() }))
                }
                Err(e) => Err(revcraft_cloud_workshare::WorkshareError::Persistence(format!("write `{out_path}` failed: {e}"))),
            },
            Err(e) => Err(e),
        },
        CliCommand::WebhookDeliveries { project_id, limit } => client.list_webhook_deliveries(&project_id, limit).await.and_then(to_json),
    };

    match output {
        Ok(val) => {
            println!("{}", serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string()));
            exit_on_ok
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|x| (*x).to_string()).collect()
    }

    #[test]
    fn cli_rejects_token_flag_and_parses_subcommands() {
        assert!(parse_args(&s(&["status", "p1", "--token", "secret"])).is_err());
        assert!(parse_args(&s(&["--token=secret", "status", "p1"])).is_err());
        assert!(parse_args(&s(&["status", "p1", "extra-arg"])).is_err());
        assert_eq!(parse_args(&s(&["status", "p1"])).unwrap(), CliCommand::Status { project_id: "p1".into() });
        assert_eq!(
            parse_args(&s(&["borrow", "p1", "MEP", "900"])).unwrap(),
            CliCommand::Borrow { project_id: "p1".into(), workset: "MEP".into(), ttl_s: 900 }
        );
        assert_eq!(parse_args(&s(&["relinquish-all", "p1"])).unwrap(), CliCommand::RelinquishAll { project_id: "p1".into() });
        assert_eq!(parse_args(&s(&["pull", "p1", "4"])).unwrap(), CliCommand::Pull { project_id: "p1".into(), since_rev: 4 });
        assert_eq!(parse_args(&s(&["history", "p1", "25"])).unwrap(), CliCommand::History { project_id: "p1".into(), limit: 25 });
        assert_eq!(parse_args(&s(&["issues", "p1"])).unwrap(), CliCommand::Issues { project_id: "p1".into() });
        assert_eq!(parse_args(&s(&["packages", "p1"])).unwrap(), CliCommand::Packages { project_id: "p1".into() });
        assert_eq!(parse_args(&s(&["links", "p1"])).unwrap(), CliCommand::Links { project_id: "p1".into() });
        assert_eq!(parse_args(&s(&["artifacts", "p1"])).unwrap(), CliCommand::Artifacts { project_id: "p1".into() });
        assert_eq!(parse_args(&s(&["audit-verify", "p1"])).unwrap(), CliCommand::AuditVerify { project_id: "p1".into() });
        assert_eq!(parse_args(&s(&["submittals", "p1"])).unwrap(), CliCommand::Submittals { project_id: "p1".into() });
        assert_eq!(
            parse_args(&s(&["bcf-export", "p1", "issues.bcfzip"])).unwrap(),
            CliCommand::BcfExport { project_id: "p1".into(), out_path: "issues.bcfzip".into(), version: BcfVersion::V2_1 }
        );
        assert_eq!(
            parse_args(&s(&["bcf-export", "p1", "issues3.bcfzip", "--version", "3.0"])).unwrap(),
            CliCommand::BcfExport { project_id: "p1".into(), out_path: "issues3.bcfzip".into(), version: BcfVersion::V3_0 }
        );
        assert!(parse_args(&s(&["bcf-export", "p1", "issues3.bcfzip", "--version", "4.0"])).is_err());
        assert_eq!(
            parse_args(&s(&["webhook-deliveries", "p1", "10"])).unwrap(),
            CliCommand::WebhookDeliveries { project_id: "p1".into(), limit: 10 }
        );
    }
}
