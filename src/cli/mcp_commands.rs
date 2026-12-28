use super::args::{
    Cli, Commands, McpAuditArgs, McpPolicyAction, McpProxyArgs, McpServeArgs, McpViewArgs,
};
use super::helpers::open_state_store;
use super::{mcp, mcp_auth, mcp_policy, mcp_proxy, mcp_tenant, mcp_view};

pub(crate) fn handle(cli: &Cli) -> anyhow::Result<()> {
    match &cli.command {
        Commands::McpServe(args) => {
            let McpServeArgs {
                mode,
                template,
                list_templates,
                baseline_json,
                bounds_json,
                state_dir,
                state_dir_backend,
                team,
                project,
                env,
                lease_backend,
                lease_endpoint,
                lease_key,
                lease_holder,
                lease_ttl_secs,
                encrypt_state,
                state_key,
            } = args.as_ref();
            let tenant = mcp_tenant::TenantContext::new(team, project, env)?;
            let state_vault = mcp_proxy::resolve_state_vault(*encrypt_state, state_key.as_deref())?;
            if *list_templates {
                print!("{}", mcp::format_mcp_templates_help()?);
                return Ok(());
            }
            let (baseline, bounds) = mcp::resolve_mcp_serve_params(
                template.as_deref(),
                baseline_json.as_deref(),
                bounds_json.as_deref(),
            )?;
            let mut server = match state_dir {
                Some(dir) => {
                    let effective_dir = if tenant.is_default() {
                        dir.clone()
                    } else {
                        tenant.state_dir_under(dir)
                    };
                    let lease_manager = build_mcp_lease_manager(
                        lease_backend,
                        lease_endpoint.as_deref(),
                        lease_key,
                        lease_holder.as_deref(),
                        *lease_ttl_secs,
                    )?;
                    mcp::NativeMcpServer::open_scoped_with_backend_and_lease(
                        Some(effective_dir),
                        state_dir_backend,
                        mode,
                        baseline,
                        bounds,
                        lease_manager,
                    )?
                }
                None => {
                    let store = open_state_store(cli)?;
                    mcp::NativeMcpServer::open(store, mode, baseline, bounds)?
                }
            };
            let stdin = std::io::stdin();
            let stdout = std::io::stdout();
            server.serve_stdio(stdin.lock(), stdout.lock())?;
            if let (Some(vault), Some(dir)) = (state_vault.as_ref(), state_dir.as_ref()) {
                let effective_dir = if tenant.is_default() {
                    dir.clone()
                } else {
                    tenant.state_dir_under(dir)
                };
                let marker = serde_json::json!({
                    "encrypted": true,
                    "tenant": tenant.key(),
                    "mode": mode,
                });
                vault
                    .save_sealed(
                        &effective_dir.join("gatekeeper_state.vault"),
                        marker.to_string().as_bytes(),
                    )
                    .map_err(|e| {
                        anyhow::anyhow!("failed to seal encrypted mcp-serve state: {e}")
                    })?;
            }
        }
        Commands::McpProxy(args) => {
            let McpProxyArgs {
                upstream,
                upstream_url,
                mode,
                policy,
                policy_name,
                policy_dir,
                auth_header,
                audit_log,
                team,
                project,
                env,
                tenant_max_calls_per_minute,
                metrics_out,
                auth_config,
                api_key,
                require_auth,
                adaptive_valve,
                encrypt_state,
                state_key,
            } = args.as_ref();
            let tenant = mcp_tenant::TenantContext::new(team, project, env)?;
            let loaded_policy = match (policy.as_deref(), policy_name.as_deref()) {
                (Some(_), Some(_)) => {
                    anyhow::bail!("specify either --policy or --policy-name, not both");
                }
                (None, Some(name)) => {
                    let store = mcp_policy::PolicyStore::new(policy_dir);
                    store.load_current(name)?.policy
                }
                (Some(path), None) => mcp_proxy::McpProxyPolicy::load(path)?,
                (None, None) => mcp_proxy::McpProxyPolicy::default(),
            };
            let mut auth_cfg = match auth_config {
                Some(path) => mcp_auth::AuthConfig::load(path)?,
                None => mcp_auth::AuthConfig::default(),
            };
            if let Some(inline_key) = api_key
                .as_deref()
                .map(str::to_string)
                .or_else(|| std::env::var("OMEGA_MCP_API_KEY").ok())
            {
                if !inline_key.trim().is_empty() {
                    auth_cfg.require_auth = true;
                    auth_cfg.api_keys.push(mcp_auth::ApiKeyEntry {
                        subject: "inline-api-key".to_string(),
                        key: Some(inline_key),
                        key_sha256: None,
                        team: None,
                        project: None,
                        env: None,
                    });
                }
            }
            if *require_auth {
                auth_cfg.require_auth = true;
            }
            let mut proxy = mcp_proxy::McpProxyServer::open_with_options(
                upstream.as_deref(),
                upstream_url.as_deref(),
                mode,
                loaded_policy,
                auth_header.clone(),
                audit_log.clone(),
                tenant,
                *tenant_max_calls_per_minute,
                metrics_out.clone(),
                auth_cfg,
                *adaptive_valve,
                *encrypt_state,
                state_key.as_deref(),
            )?;
            let stdin = std::io::stdin();
            let stdout = std::io::stdout();
            proxy.serve_stdio(stdin.lock(), stdout.lock())?;
        }
        Commands::McpAudit(args) => {
            let McpAuditArgs {
                file,
                team,
                project,
                env,
                tool,
                decision,
                since_ms,
                until_ms,
                limit,
                format,
                out,
            } = args.as_ref();
            let query = mcp_tenant::AuditQuery {
                team: team.clone(),
                project: project.clone(),
                env: env.clone(),
                tool: tool.clone(),
                decision: decision.clone(),
                since_ms: *since_ms,
                until_ms: *until_ms,
                limit: *limit,
            };
            let records = mcp_tenant::query_audit_file(file, &query)?;
            let rendered = mcp_tenant::export_audit_records(&records, format)?;
            match out {
                Some(path) => {
                    if let Some(parent) = path.parent() {
                        if !parent.as_os_str().is_empty() {
                            std::fs::create_dir_all(parent)?;
                        }
                    }
                    std::fs::write(path, &rendered)?;
                    println!(
                        "Exported {} audit record(s) to {}",
                        records.len(),
                        path.display()
                    );
                }
                None => print!("{rendered}"),
            }
        }
        Commands::McpView(args) => {
            let McpViewArgs {
                audit_log,
                audit_dir,
                policy_dir,
                state_dir,
                trace_log,
                recent_limit,
                listen,
                once_json,
                html_out,
            } = args.as_ref();
            if *once_json {
                let summary = mcp_view::build_unified_summary_with_traces(
                    audit_log,
                    audit_dir.as_deref(),
                    policy_dir.as_deref(),
                    state_dir.as_deref(),
                    trace_log.as_deref(),
                    *recent_limit,
                )?;
                println!("{}", serde_json::to_string_pretty(&summary)?);
            } else if let Some(out_path) = html_out {
                let summary = mcp_view::build_unified_summary_with_traces(
                    audit_log,
                    audit_dir.as_deref(),
                    policy_dir.as_deref(),
                    state_dir.as_deref(),
                    trace_log.as_deref(),
                    *recent_limit,
                )?;
                let html = mcp_view::render_summary_html(&summary);
                if let Some(parent) = out_path.parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent)?;
                    }
                }
                std::fs::write(out_path, html)?;
                println!(
                    "Wrote read-only Gatekeeper control plane HTML to {}",
                    out_path.display()
                );
            } else {
                mcp_view::serve_read_only_http_with_traces(
                    listen,
                    audit_log,
                    audit_dir.as_deref(),
                    policy_dir.as_deref(),
                    state_dir.as_deref(),
                    trace_log.as_deref(),
                    *recent_limit,
                )?;
            }
        }
        Commands::McpPolicy { action } => match action {
            McpPolicyAction::Import {
                name,
                file,
                policy_dir,
                actor,
                note,
            } => {
                let store = mcp_policy::PolicyStore::new(policy_dir);
                let rec = store.import_file(name, file, actor, note.as_deref())?;
                println!(
                    "Imported policy '{}' v{} (sha256: {})",
                    rec.policy_name,
                    rec.version,
                    &rec.sha256[..12]
                );
            }
            McpPolicyAction::Export {
                name,
                version,
                format,
                out,
                policy_dir,
            } => {
                let store = mcp_policy::PolicyStore::new(policy_dir);
                let rendered = store.export_policy(name, *version, format)?;
                match out {
                    Some(path) => {
                        if let Some(parent) = path.parent() {
                            if !parent.as_os_str().is_empty() {
                                std::fs::create_dir_all(parent)?;
                            }
                        }
                        std::fs::write(path, &rendered)?;
                        println!("Exported policy '{}' to {}", name, path.display());
                    }
                    None => print!("{rendered}"),
                }
            }
            McpPolicyAction::History {
                name,
                policy_dir,
                json,
            } => {
                let store = mcp_policy::PolicyStore::new(policy_dir);
                let (current, records) = store.history(name)?;
                if *json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "policy_name": name,
                            "current_version": current,
                            "versions": records,
                        }))?
                    );
                } else if records.is_empty() {
                    println!("No versions recorded for policy '{name}'.");
                } else {
                    for rec in &records {
                        let marker = if current == Some(rec.version) {
                            "* "
                        } else {
                            "  "
                        };
                        let restored = rec
                            .restored_from_version
                            .map(|v| format!(" (rollback from v{v})"))
                            .unwrap_or_default();
                        println!(
                            "{marker}v{} [{}] {} — {}{restored}",
                            rec.version,
                            &rec.sha256[..12],
                            rec.actor,
                            rec.note
                        );
                    }
                }
            }
            McpPolicyAction::Diff {
                name,
                from,
                to,
                policy_dir,
            } => {
                let store = mcp_policy::PolicyStore::new(policy_dir);
                print!("{}", store.diff_versions(name, *from, *to)?);
            }
            McpPolicyAction::Rollback {
                name,
                to,
                policy_dir,
                actor,
                note,
            } => {
                let store = mcp_policy::PolicyStore::new(policy_dir);
                let rec = store.rollback(name, *to, actor, note.as_deref())?;
                println!(
                    "Rolled back policy '{}' to v{} -> new active v{} (sha256: {})",
                    rec.policy_name,
                    to,
                    rec.version,
                    &rec.sha256[..12]
                );
            }
            McpPolicyAction::Audit {
                name,
                out,
                policy_dir,
            } => {
                let store = mcp_policy::PolicyStore::new(policy_dir);
                let events = store.read_audit_log(name.as_deref())?;
                let mut lines = String::new();
                for ev in &events {
                    lines.push_str(&serde_json::to_string(ev)?);
                    lines.push('\n');
                }
                match out {
                    Some(path) => {
                        if let Some(parent) = path.parent() {
                            if !parent.as_os_str().is_empty() {
                                std::fs::create_dir_all(parent)?;
                            }
                        }
                        std::fs::write(path, &lines)?;
                        println!(
                            "Exported {} audit event(s) to {}",
                            events.len(),
                            path.display()
                        );
                    }
                    None => print!("{lines}"),
                }
            }
        },
        _ => unreachable!("non-mcp command routed to mcp_commands"),
    }
    Ok(())
}

fn build_mcp_lease_manager(
    backend: &str,
    endpoint: Option<&str>,
    key: &str,
    holder: Option<&str>,
    ttl_secs: u64,
) -> anyhow::Result<Option<omega_cognitive_kernel::ha::LeaseManager>> {
    #[cfg(feature = "ureq")]
    use omega_cognitive_kernel::ha::{LeaseBackend, LeaseConfig, LeaseManager};
    #[cfg(feature = "ureq")]
    use std::sync::Arc;
    #[cfg(feature = "ureq")]
    use std::time::Duration;

    match backend.trim().to_ascii_lowercase().as_str() {
        "none" => Ok(None),
        "etcd" => {
            #[cfg(feature = "ureq")]
            {
                let ep = endpoint.ok_or_else(|| {
                    anyhow::anyhow!("--lease-endpoint is required when --lease-backend etcd")
                })?;
                let ttl = Duration::from_secs(ttl_secs.max(1));
                let holder_id = holder
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("mcp-serve-{}", std::process::id()));
                let b: Arc<dyn LeaseBackend> = Arc::new(
                    omega_cognitive_kernel::ha::EtcdLeaseBackend::new_with_ttl(ep, ttl)?,
                );
                let cfg = LeaseConfig::new(key, holder_id, ttl)?;
                let mgr = LeaseManager::new(b, cfg);
                let _ = mgr.try_acquire()?;
                Ok(Some(mgr))
            }
            #[cfg(not(feature = "ureq"))]
            {
                let _ = (endpoint, key, holder, ttl_secs);
                anyhow::bail!("etcd lease backend requires building with `--features ureq`");
            }
        }
        "consul" => {
            #[cfg(feature = "ureq")]
            {
                let ep = endpoint.ok_or_else(|| {
                    anyhow::anyhow!("--lease-endpoint is required when --lease-backend consul")
                })?;
                let ttl = Duration::from_secs(ttl_secs.max(1));
                let holder_id = holder
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("mcp-serve-{}", std::process::id()));
                let b: Arc<dyn LeaseBackend> = Arc::new(
                    omega_cognitive_kernel::ha::ConsulLeaseBackend::new_with_ttl(ep, ttl)?,
                );
                let cfg = LeaseConfig::new(key, holder_id, ttl)?;
                let mgr = LeaseManager::new(b, cfg);
                let _ = mgr.try_acquire()?;
                Ok(Some(mgr))
            }
            #[cfg(not(feature = "ureq"))]
            {
                let _ = (endpoint, key, holder, ttl_secs);
                anyhow::bail!("consul lease backend requires building with `--features ureq`");
            }
        }
        other => {
            anyhow::bail!("unsupported --lease-backend {other:?}; expected none, etcd, or consul")
        }
    }
}
